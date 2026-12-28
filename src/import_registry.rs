//! The import registry and format-v2 dataset status engine.
//!
//! `importer/registry.json` is the single catalogue: Rust embeds
//! the same file the Python orchestrator reads, so sections,
//! checkboxes, Basic presets/cards, dependencies and estimates
//! cannot drift between the UI and the importer. Dataset status
//! is derived here once (root manifest, per-section manifests,
//! failure records) and shared by Basic Setup, Advanced Setup,
//! Import Data, MCP and the web map gate.

use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, Default, Deserialize)]
pub struct Estimate {
    pub bytes: Option<u64>,
    pub seconds: Option<f64>,
}

/// One registry section (a published, independently importable
/// part). `requires` names other sections only; intermediate
/// prerequisites are script inputs, never sections.
#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct Part {
    pub key: String,
    pub group: String,
    pub label: String,
    pub files: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub games: Vec<String>,
    pub script: String,
    #[serde(default)]
    pub intermediates: Vec<String>,
    #[serde(default)]
    pub unfinished: bool,
    #[serde(default)]
    pub default: bool,
    #[serde(default)]
    pub estimate: Option<Estimate>,
}

impl Part {
    pub fn supports(&self, game: atlas_core::Game) -> bool {
        self.games.is_empty()
            || self
                .games
                .iter()
                .any(|id| atlas_core::Game::from_id(id) == Ok(game))
    }
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct Script {
    pub id: String,
    pub purpose: String,
    pub kind: String,
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub fingerprint_files: Vec<String>,
    #[serde(default)]
    pub estimate: Option<Estimate>,
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct Intermediate {
    pub id: String,
    pub label: String,
    pub script: String,
    #[serde(default)]
    pub inputs: Vec<String>,
}

/// One map artifact selection entry, in orchestrator plan shape.
/// `kind` is `grids`, `mesh`, `palette`, `mapping` or
/// `mesh-depth`; mesh-depth also carries `grid_id`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, serde::Serialize)]
pub struct ArtifactSelection {
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_id: Option<String>,
}

impl ArtifactSelection {
    pub fn new(kind: &str, id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            id: id.to_owned(),
            grid_id: None,
        }
    }
    pub fn mesh_depth(mesh_id: &str, grid_id: &str) -> Self {
        Self {
            kind: "mesh-depth".into(),
            id: mesh_id.to_owned(),
            grid_id: Some(grid_id.to_owned()),
        }
    }
    /// Canonical failure-record key, identical in Rust and the
    /// Python orchestrator: grids normalise to `grid`, the
    /// palette has no id suffix, Mesh Depth names its pair.
    pub fn failure_key(&self) -> String {
        match self.kind.as_str() {
            "palette" => "map-artifact:palette".into(),
            "grids" => format!("map-artifact:grid:{}", self.id),
            "mesh-depth" => match &self.grid_id {
                Some(grid_id) => {
                    format!("map-artifact:mesh-depth:{}:{grid_id}", self.id)
                }
                None => format!("map-artifact:mesh-depth:{}", self.id),
            },
            kind => format!("map-artifact:{kind}:{}", self.id),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[allow(dead_code)]
pub struct Checkbox {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub sections: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSelection>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct PresetSpec {
    #[serde(default)]
    pub sections: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSelection>,
}

#[derive(Debug, Deserialize)]
pub struct Registry {
    pub format_version: u32,
    pub sections: Vec<Part>,
    pub scripts: Vec<Script>,
    pub intermediates: Vec<Intermediate>,
    pub checkboxes: Vec<Checkbox>,
    /// `low` may carry per-game specs; other presets are flat.
    pub basic_presets: BTreeMap<String, serde_json::Value>,
    pub basic_cards: BTreeMap<String, Vec<String>>,
}

pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let registry: Registry = serde_json::from_str(include_str!("../importer/registry.json"))
            .expect("Embedded import registry");
        assert_eq!(registry.format_version, 2, "Import registry format");
        registry
    })
}

pub fn section(key: &str) -> Option<&'static Part> {
    registry().sections.iter().find(|part| part.key == key)
}

pub fn sections_for(game: atlas_core::Game) -> Vec<&'static Part> {
    registry()
        .sections
        .iter()
        .filter(|part| {
            part.games.is_empty()
                || part
                    .games
                    .iter()
                    .any(|id| atlas_core::Game::from_id(id) == Ok(game))
        })
        .collect()
}

pub fn checkbox(id: &str) -> Option<&'static Checkbox> {
    registry().checkboxes.iter().find(|box_| box_.id == id)
}

pub fn basic_preset(preset: &str, game: atlas_core::Game) -> Option<PresetSpec> {
    let value = registry().basic_presets.get(preset)?;
    let spec = value.get(game.id()).unwrap_or(value);
    serde_json::from_value(spec.clone()).ok()
}

/// Card ids in display order (the registry map is alphabetical;
/// the UI order is Crafting, Base Planning, Tools, Encyclopedia,
/// Events).
pub fn basic_card_sections(card: &str) -> &'static [String] {
    registry()
        .basic_cards
        .get(card)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Expand a selection exactly as the orchestrator does: exact
/// sections, checkbox ids, a Basic preset plus enabled cards,
/// and artifacts, then the registry `requires` closure and the
/// mapping/mesh-depth artifact prerequisites. Unknown ids and
/// explicitly named unsupported sections are errors; sections
/// arriving through a checkbox/preset/card that the game does
/// not support are dropped.
pub fn expand_selection(
    game: atlas_core::Game,
    sections: &[String],
    checkboxes: &[String],
    basic_preset_id: Option<&str>,
    basic_cards: &BTreeMap<String, bool>,
    artifacts: &[ArtifactSelection],
    exact_artifacts: bool,
) -> Result<(Vec<String>, Vec<ArtifactSelection>), String> {
    let mut out_sections: Vec<String> = Vec::new();
    let mut out_artifacts: Vec<ArtifactSelection> = Vec::new();
    let supported = |part: &Part| {
        part.games.is_empty()
            || part
                .games
                .iter()
                .any(|id| atlas_core::Game::from_id(id) == Ok(game))
    };
    let add_section = |key: &str, explicit: bool, out: &mut Vec<String>| {
        let Some(part) = section(key) else {
            return Err::<(), String>("Unknown import section.".into());
        };
        if !supported(part) {
            if explicit {
                return Err(format!(
                    "{} is not available for {}.",
                    part.label,
                    game.label()
                ));
            }
            return Ok(());
        }
        if !out.iter().any(|existing| existing == key) {
            out.push(key.to_owned());
        }
        Ok(())
    };
    let add_artifact = |entry: &ArtifactSelection, out: &mut Vec<ArtifactSelection>| {
        if !matches!(
            entry.kind.as_str(),
            "grids" | "mesh" | "palette" | "mapping" | "mesh-depth"
        ) {
            return Err::<(), String>("Unknown map data kind.".into());
        }
        if entry.kind == "mapping" && entry.id.starts_with("mini2") {
            return Err::<(), String>("Scanner Terrain Texture Mapping is not available.".into());
        }
        if game == atlas_core::Game::BelowZero && entry.id.starts_with("mini2") {
            return Err::<(), String>("Scanner Terrain is not available for Below Zero.".into());
        }
        if !out.contains(entry) {
            out.push(entry.clone());
        }
        Ok(())
    };
    for key in sections {
        add_section(key, true, &mut out_sections)?;
    }
    for id in checkboxes {
        let Some(box_) = checkbox(id) else {
            return Err("Unknown import option.".into());
        };
        for key in &box_.sections {
            add_section(key, false, &mut out_sections)?;
        }
        for entry in &box_.artifacts {
            add_artifact(entry, &mut out_artifacts)?;
        }
    }
    if let Some(preset_id) = basic_preset_id {
        let Some(spec) = basic_preset(preset_id, game) else {
            return Err("Unknown Basic Setup preset.".into());
        };
        for key in &spec.sections {
            add_section(key, false, &mut out_sections)?;
        }
        for entry in &spec.artifacts {
            add_artifact(entry, &mut out_artifacts)?;
        }
        for (card, enabled) in basic_cards {
            if !enabled {
                continue;
            }
            if !registry().basic_cards.contains_key(card) {
                return Err("Unknown Basic Setup card.".into());
            }
            for key in basic_card_sections(card) {
                add_section(key, false, &mut out_sections)?;
            }
        }
    }
    for entry in artifacts {
        add_artifact(entry, &mut out_artifacts)?;
    }
    // Registry `requires` closure: the only section-to-section
    // edges, declared in the registry, never inferred.
    let mut queue = out_sections.clone();
    while let Some(key) = queue.pop() {
        if let Some(part) = section(&key) {
            for dependency in &part.requires {
                if !out_sections.contains(dependency) {
                    add_section(dependency, false, &mut out_sections)?;
                    queue.push(dependency.clone());
                }
            }
        }
    }
    for entry in if exact_artifacts {
        Vec::new()
    } else {
        out_artifacts.clone()
    } {
        match entry.kind.as_str() {
            "mapping" => {
                add_artifact(
                    &ArtifactSelection::new("mesh", &entry.id),
                    &mut out_artifacts,
                )?;
                add_artifact(
                    &ArtifactSelection::new("palette", "palette"),
                    &mut out_artifacts,
                )?;
            }
            "mesh-depth" => {
                let Some(grid_id) = &entry.grid_id else {
                    return Err("Mesh Depth requires a Terrain Grid.".into());
                };
                add_artifact(
                    &ArtifactSelection::new("mesh", &entry.id),
                    &mut out_artifacts,
                )?;
                add_artifact(
                    &ArtifactSelection::new("grids", grid_id),
                    &mut out_artifacts,
                )?;
            }
            _ => {}
        }
    }
    Ok((out_sections, out_artifacts))
}

/// Registry estimate for an expanded selection: bytes sum over
/// script nodes, time is the critical path through the script
/// DAG (intermediates deduplicated). Every node carries a rough
/// estimate (measured where the 2026-12-27 cold Standard import
/// log identifies it, scaled otherwise), so totals never show
/// Unknown; already-imported current sections estimate zero.
/// Returns (bytes, seconds, unknown).
/// Rough per-detail scaling for map artifacts. Registry artifact
/// estimates are the measured Full Terrain 1 m values; other
/// details scale by expected data volume, and the Scanner Terrain
/// source is a small fraction of Full Terrain.
/// Registry Mesh Depth estimate basis resolution (the product
/// default); other resolutions scale by raster area.
pub const MESH_DEPTH_BASE_RESOLUTION: usize = 8192;

fn scaled_artifact_estimate(
    kind: &str,
    id: &str,
    estimate: Option<Estimate>,
    mesh_depth_resolution: Option<usize>,
) -> Option<Estimate> {
    let estimate = estimate?;
    let mini2 = id.starts_with("mini2");
    let detail = id.rsplit('-').next().unwrap_or("");
    let factor = match (kind, detail) {
        ("palette", _) => 1.0,
        ("grids", "4m") => 0.08,
        ("grids", "2m") => 0.3,
        ("grids", _) => 1.0,
        ("mesh" | "mapping" | "mesh-depth", "4m") => 0.07,
        ("mesh" | "mapping" | "mesh-depth", "2m") => 0.28,
        ("mesh" | "mapping" | "mesh-depth", "1m") => 1.0,
        ("mesh" | "mapping" | "mesh-depth", "half") => 3.2,
        ("mesh" | "mapping" | "mesh-depth", "third") => 6.0,
        ("mesh" | "mapping" | "mesh-depth", "quarter") => 10.0,
        _ => 1.0,
    } * if mini2 { 0.05 } else { 1.0 }
        * if kind == "mesh-depth" {
            let resolution = mesh_depth_resolution
                .filter(|resolution| *resolution > 0)
                .unwrap_or(MESH_DEPTH_BASE_RESOLUTION) as f64;
            (resolution / MESH_DEPTH_BASE_RESOLUTION as f64).powi(2)
        } else {
            1.0
        };
    Some(Estimate {
        bytes: estimate
            .bytes
            .map(|bytes| (bytes as f64 * factor).round() as u64),
        seconds: estimate.seconds.map(|seconds| seconds * factor.max(0.1)),
    })
}

fn script_estimate(id: &str) -> Option<Estimate> {
    registry()
        .scripts
        .iter()
        .find(|script| script.id == id)
        .and_then(|script| script.estimate)
}

/// Per-mesh Mesh Depth estimate at a resolution, from the
/// registry script estimate scaled by raster area.
pub fn mesh_depth_estimate(resolution: usize) -> (f64, f64) {
    let estimate = scaled_artifact_estimate(
        "mesh-depth",
        "full-1m",
        script_estimate("build_mesh_depth"),
        Some(resolution),
    );
    match estimate {
        Some(estimate) => (
            estimate.bytes.map_or(0.0, |bytes| bytes as f64),
            estimate.seconds.unwrap_or(0.0),
        ),
        None => (0.0, 0.0),
    }
}

pub fn estimate(
    game: atlas_core::Game,
    sections: &[String],
    artifacts: &[ArtifactSelection],
    imported_current: &BTreeSet<String>,
) -> (f64, f64, bool) {
    estimate_with_resolution(game, sections, artifacts, imported_current, None)
}

/// As `estimate`, with Mesh Depth scaled by the selected
/// resolution (area scaling from the 8192 registry basis).
pub fn estimate_with_resolution(
    game: atlas_core::Game,
    sections: &[String],
    artifacts: &[ArtifactSelection],
    imported_current: &BTreeSet<String>,
    mesh_depth_resolution: Option<usize>,
) -> (f64, f64, bool) {
    // Node id -> (estimate, dependencies, section key).
    type EstimateNode = (Option<Estimate>, Vec<String>, Option<String>);
    type EstimateNodes = BTreeMap<String, EstimateNode>;
    let mut nodes: EstimateNodes = BTreeMap::new();
    fn add_intermediate(id: &str, nodes: &mut EstimateNodes) -> String {
        let node_id = format!("intermediate:{id}");
        if nodes.contains_key(&node_id) {
            return node_id;
        }
        let Some(row) = registry().intermediates.iter().find(|row| row.id == id) else {
            return node_id;
        };
        // Insert before recursing so a malformed cycle terminates.
        nodes.insert(node_id.clone(), (None, Vec::new(), None));
        let dependencies: Vec<String> = row
            .inputs
            .iter()
            .map(|input| add_intermediate(input, nodes))
            .collect();
        let estimate = registry()
            .scripts
            .iter()
            .find(|script| script.id == row.script)
            .and_then(|script| script.estimate);
        nodes.insert(node_id.clone(), (estimate, dependencies, None));
        node_id
    }
    for key in sections {
        // Imported-current sections do not run, so they pull in
        // no intermediates and estimate exactly zero.
        if imported_current.contains(key) {
            continue;
        }
        let Some(part) = section(key) else { continue };
        let mut dependencies: Vec<String> = part
            .intermediates
            .iter()
            .map(|name| add_intermediate(name, &mut nodes))
            .collect();
        dependencies.extend(part.requires.iter().map(|dep| format!("section:{dep}")));
        nodes.insert(
            format!("section:{key}"),
            (part.estimate, dependencies, Some(key.clone())),
        );
    }
    let artifact_scripts = [
        ("palette", "extract_palette"),
        ("grids", "build_grid"),
        ("mesh", "build_mesh"),
        ("mapping", "sample_mapping"),
        ("mesh-depth", "build_mesh_depth"),
    ];
    for entry in artifacts {
        let Some((_, script_id)) = artifact_scripts
            .iter()
            .find(|(kind, _)| *kind == entry.kind)
        else {
            continue;
        };
        let script = registry()
            .scripts
            .iter()
            .find(|script| script.id == *script_id);
        let mut dependencies: Vec<String> = Vec::new();
        if matches!(entry.kind.as_str(), "grids" | "mesh") {
            let source = if entry.id.starts_with("mini2") {
                "mini2"
            } else {
                "full"
            };
            let stream_id = format!("intermediate:terrain-stream:{source}");
            if !nodes.contains_key(&stream_id) {
                let world_decode = add_intermediate("world-decode", &mut nodes);
                let stream_estimate = script_estimate("prepare_terrain_stream").map(|e| Estimate {
                    bytes: e.bytes,
                    seconds: e.seconds.map(|seconds| {
                        if source == "mini2" {
                            seconds * 0.08
                        } else {
                            seconds
                        }
                    }),
                });
                nodes.insert(
                    stream_id.clone(),
                    (stream_estimate, vec![world_decode], None),
                );
            }
            dependencies.push(stream_id.clone());
            if entry.kind == "grids" {
                let cave_id = format!("artifact:small-caves:{}", entry.id);
                nodes.insert(
                    cave_id.clone(),
                    (
                        scaled_artifact_estimate(
                            "grids",
                            &entry.id,
                            script_estimate("build_small_caves"),
                            None,
                        ),
                        vec![stream_id],
                        None,
                    ),
                );
                dependencies.push(cave_id);
            }
        } else if let Some(script) = script {
            for input in &script.inputs {
                if input != "terrain-stream" {
                    dependencies.push(add_intermediate(input, &mut nodes));
                }
            }
        }
        if entry.kind == "mapping" {
            dependencies.push(format!("artifact:mesh:{}", entry.id));
            dependencies.push("artifact:palette:palette".into());
        }
        if entry.kind == "mesh-depth" {
            dependencies.push(format!("artifact:mesh:{}", entry.id));
            if let Some(grid_id) = &entry.grid_id {
                dependencies.push(format!("artifact:grids:{grid_id}"));
            }
        }
        nodes.insert(
            format!("artifact:{}:{}", entry.kind, entry.id),
            (
                scaled_artifact_estimate(
                    &entry.kind,
                    &entry.id,
                    script.and_then(|script| script.estimate),
                    mesh_depth_resolution,
                ),
                dependencies,
                None,
            ),
        );
    }
    let _ = game;
    let mut bytes = 0.0_f64;
    let mut unknown = false;
    for (estimate, _, section_key) in nodes.values() {
        if section_key
            .as_ref()
            .is_some_and(|key| imported_current.contains(key))
        {
            continue;
        }
        match estimate {
            Some(estimate) => match estimate.bytes {
                Some(value) => bytes += value as f64,
                None => unknown = true,
            },
            None => unknown = true,
        }
    }
    fn critical(
        node_id: &str,
        nodes: &EstimateNodes,
        imported_current: &BTreeSet<String>,
        memo: &mut BTreeMap<String, f64>,
        visiting: &mut BTreeSet<String>,
    ) -> f64 {
        if let Some(value) = memo.get(node_id) {
            return *value;
        }
        let Some((estimate, dependencies, section_key)) = nodes.get(node_id) else {
            return 0.0;
        };
        if !visiting.insert(node_id.to_owned()) {
            return 0.0;
        }
        let own = if section_key
            .as_ref()
            .is_some_and(|key| imported_current.contains(key))
        {
            0.0
        } else {
            estimate
                .and_then(|estimate| estimate.seconds)
                .unwrap_or(0.0)
        };
        let longest = dependencies
            .iter()
            .map(|dep| critical(dep, nodes, imported_current, memo, visiting))
            .fold(0.0_f64, f64::max);
        visiting.remove(node_id);
        let total = own + longest;
        memo.insert(node_id.to_owned(), total);
        total
    }
    let mut memo = BTreeMap::new();
    let seconds = nodes
        .keys()
        .map(|id| {
            critical(
                id,
                &nodes,
                imported_current,
                &mut memo,
                &mut BTreeSet::new(),
            )
        })
        .fold(0.0_f64, f64::max);
    (bytes, seconds, unknown)
}

// ---- Format-v2 dataset gate and section status ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatasetGate {
    Missing,
    Legacy,
    Ready,
    Repair,
    Future,
}

fn read_json(path: &Path) -> Option<serde_json::Value> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 4 * 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Gate a dataset folder for one game, mirroring the Python
/// `dataset.gate`: a v2 root manifest for this game is Ready;
/// a pre-v2 manifest or flat data without one is Legacy (left
/// untouched until a v2 import succeeds); an unreadable or
/// wrong-game manifest is Repair; a newer format is Future.
pub fn dataset_gate(root: &Path, game: atlas_core::Game) -> DatasetGate {
    let manifest_path = root.join("manifest.json");
    let Some(manifest) = read_json(&manifest_path) else {
        if manifest_path.exists() {
            return DatasetGate::Repair;
        }
        let has_flat = std::fs::read_dir(root).is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        });
        return if has_flat {
            DatasetGate::Legacy
        } else {
            DatasetGate::Missing
        };
    };
    let Some(object) = manifest.as_object() else {
        return DatasetGate::Repair;
    };
    match object.get("format_version") {
        None => DatasetGate::Legacy,
        Some(value) => match value.as_u64() {
            None => DatasetGate::Repair,
            Some(version) if version > 2 => DatasetGate::Future,
            Some(2) => {
                if object.get("game_id").and_then(|v| v.as_str()) == Some(game.id()) {
                    DatasetGate::Ready
                } else {
                    DatasetGate::Repair
                }
            }
            Some(_) => DatasetGate::Legacy,
        },
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SectionStatus {
    Imported,
    Partial,
    NotImported,
    FailedImport,
    Stale,
}

impl SectionStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Imported => "Imported",
            Self::Partial => "Partial",
            Self::NotImported => "Not Imported",
            Self::FailedImport => "Failed Import",
            Self::Stale => "Out of Date",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SectionState {
    pub status: SectionStatus,
    pub bytes: u64,
    pub completed_unix: Option<u64>,
}

impl SectionState {
    pub fn new(status: SectionStatus, bytes: u64) -> Self {
        Self {
            status,
            bytes,
            completed_unix: None,
        }
    }
}

/// (files, bytes) under a path; symlinks count as absent.
pub fn tree_size(path: &Path) -> (u64, u64) {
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
        .map(|entry| tree_size(&entry.path()))
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// Status of every section for one game from the v2 manifests.
/// One derivation for Basic, Advanced, Import Data and MCP:
/// legacy flat data is Stale, a missing section manifest with
/// files present is Partial (Failed with a failure record), a
/// failure at or after completion is Failed, missing outputs
/// are Partial, size/count mismatch or a source-fingerprint
/// mismatch against the root manifest is Stale. Builder Catalogue
/// is also Stale when its floorplan version is old or any structural
/// piece with usable geometry lacks a valid footprint, so Basic,
/// Advanced and Import Data
/// all prompt the same Builder Catalogue-only reimport.
pub fn section_statuses(root: &Path, game: atlas_core::Game) -> BTreeMap<String, SectionState> {
    let gate = dataset_gate(root, game);
    let failures = crate::import_failures::failures_for_data(root);
    let root_manifest = read_json(&root.join("manifest.json")).unwrap_or_default();
    let root_fingerprint = root_manifest
        .get("source_fingerprint")
        .and_then(|value| value.as_str())
        .map(str::to_owned);
    let mut statuses = BTreeMap::new();
    for part in sections_for(game) {
        let failure = failures.get(&part.key);
        let flat_bytes: u64 = part
            .files
            .iter()
            .map(|name| tree_size(&root.join(name)).1)
            .sum();
        let flat_present = part
            .files
            .iter()
            .any(|name| tree_size(&root.join(name)).0 > 0);
        let state = match gate {
            DatasetGate::Legacy => {
                if flat_present {
                    SectionState::new(SectionStatus::Stale, flat_bytes)
                } else {
                    SectionState::new(SectionStatus::NotImported, 0)
                }
            }
            DatasetGate::Missing | DatasetGate::Repair | DatasetGate::Future => {
                if failure.is_some() {
                    SectionState::new(SectionStatus::FailedImport, flat_bytes)
                } else {
                    SectionState::new(SectionStatus::NotImported, 0)
                }
            }
            DatasetGate::Ready => {
                let folder = root.join("sections").join(&part.key);
                match read_json(&folder.join("section.json")).filter(|value| value.is_object()) {
                    Some(manifest) => ready_section_state(
                        part,
                        &folder,
                        &manifest,
                        failure,
                        root_fingerprint.as_deref(),
                    ),
                    None => {
                        let present = flat_present
                            || part
                                .files
                                .iter()
                                .any(|name| tree_size(&folder.join(name)).0 > 0);
                        if failure.is_some() {
                            SectionState::new(SectionStatus::FailedImport, flat_bytes)
                        } else if present {
                            SectionState::new(SectionStatus::Partial, flat_bytes)
                        } else {
                            SectionState::new(SectionStatus::NotImported, 0)
                        }
                    }
                }
            }
        };
        statuses.insert(part.key.clone(), state);
    }
    statuses
}

fn builder_catalogue_current(folder: &Path) -> bool {
    let path = folder.join("builder-catalogue.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    if bytes.len() > 32 * 1024 * 1024 {
        return false;
    }
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    if document["floorplan_version"].as_u64() != Some(crate::base_planner_rules::FLOORPLAN_VERSION)
    {
        return false;
    }
    let Ok(prepared) = crate::base_planner_rules::prepare_catalogue_documents(&document, None)
    else {
        return false;
    };
    if prepared.schema_version != 1 || prepared.pieces.is_empty() {
        return false;
    }
    let mut structural = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    for piece in prepared.pieces.iter() {
        if !seen.insert(piece.tech.clone()) {
            return false;
        }
        if piece.is_floorplan_piece() {
            structural += 1;
        }
        if piece.has_usable_geometry()
            && (piece.floorplan.polygons.is_empty() || !piece.floorplan.is_valid())
        {
            return false;
        }
        let mesh_variant_keys: std::collections::BTreeSet<&str> = piece
            .extra
            .get("mesh_variants")
            .and_then(|value| value.as_object())
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let floorplan_variant_keys: std::collections::BTreeSet<&str> = piece
            .floorplan_variants
            .keys()
            .map(String::as_str)
            .collect();
        if mesh_variant_keys != floorplan_variant_keys
            || piece
                .floorplan_variants
                .values()
                .any(|record| record.polygons.is_empty() || !record.is_valid())
        {
            return false;
        }
        let partition_mesh_keys: std::collections::BTreeSet<&str> = piece
            .extra
            .get("partition_meshes")
            .and_then(|value| value.as_object())
            .map(|object| object.keys().map(String::as_str).collect())
            .unwrap_or_default();
        let partition_floorplan_keys: std::collections::BTreeSet<&str> = piece
            .partition_floorplans
            .keys()
            .map(String::as_str)
            .collect();
        if partition_mesh_keys != partition_floorplan_keys
            || piece
                .partition_floorplans
                .values()
                .any(|record| record.polygons.is_empty() || !record.is_valid())
        {
            return false;
        }
        if (!piece.opening_connection_floorplan.polygons.is_empty()
            && !piece.opening_connection_floorplan.is_valid())
            || piece
                .extra
                .get("mesh_parts")
                .and_then(|value| value.as_array())
                .into_iter()
                .flatten()
                .filter_map(|part| part.get("connection_floorplan"))
                .any(|record| {
                    serde_json::from_value::<crate::base_planner_rules::Floorplan>(record.clone())
                        .map_or(true, |record| {
                            record.polygons.is_empty() || !record.is_valid()
                        })
                })
        {
            return false;
        }
    }
    structural > 0
}

fn ready_section_state(
    part: &Part,
    folder: &Path,
    manifest: &serde_json::Value,
    failure: Option<&crate::import_failures::Failure>,
    root_fingerprint: Option<&str>,
) -> SectionState {
    let bytes = manifest
        .get("bytes")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    let completed_unix = manifest
        .get("completed_unix")
        .and_then(|value| value.as_u64());
    let state = |status| SectionState {
        status,
        bytes,
        completed_unix,
    };
    if manifest.get("format_version").and_then(|v| v.as_u64()) != Some(2)
        || manifest.get("section").and_then(|v| v.as_str()) != Some(part.key.as_str())
    {
        return state(SectionStatus::Stale);
    }
    if let Some(failure) = failure
        && failure.failed_at_unix >= completed_unix.unwrap_or(0)
    {
        return state(SectionStatus::FailedImport);
    }
    let recorded: BTreeMap<&str, &serde_json::Value> = manifest
        .get("files")
        .and_then(|value| value.as_array())
        .map(|files| {
            files
                .iter()
                .filter_map(|fact| Some((fact.get("path")?.as_str()?, fact)))
                .collect()
        })
        .unwrap_or_default();
    let mut missing = false;
    let mut mismatched = false;
    for name in &part.files {
        let (count, size) = tree_size(&folder.join(name));
        if count == 0 {
            missing = true;
            continue;
        }
        if let Some(fact) = recorded.get(name.as_str()) {
            let recorded_bytes = fact.get("bytes").and_then(|v| v.as_u64());
            let recorded_files = fact.get("files").and_then(|v| v.as_u64());
            if recorded_bytes.is_some_and(|value| value != size)
                || recorded_files.is_some_and(|value| value != count)
            {
                mismatched = true;
            }
        }
    }
    if missing {
        return state(SectionStatus::Partial);
    }
    if mismatched {
        return state(SectionStatus::Stale);
    }
    let section_fingerprint = manifest
        .get("source_fingerprint")
        .and_then(|value| value.as_str());
    if let (Some(root), Some(section)) = (root_fingerprint, section_fingerprint)
        && root != section
    {
        return state(SectionStatus::Stale);
    }
    if part.key == "builder-catalogue" && !builder_catalogue_current(folder) {
        return state(SectionStatus::Stale);
    }
    state(SectionStatus::Imported)
}

/// Aggregate state over exact section keys: Failed first, then
/// Stale, Imported only when every key is imported, Partial
/// when some data is present, `None` when nothing is.
pub fn aggregate_state(
    statuses: &BTreeMap<String, SectionState>,
    keys: &[&str],
) -> Option<SectionState> {
    let mut bytes = 0_u64;
    let mut present = 0_usize;
    let mut imported = 0_usize;
    let mut stale = false;
    let mut completed_unix: Option<u64> = None;
    for key in keys {
        let Some(state) = statuses.get(*key) else {
            continue;
        };
        if state.status == SectionStatus::FailedImport {
            return Some(SectionState {
                status: SectionStatus::FailedImport,
                bytes: bytes + state.bytes,
                completed_unix: state.completed_unix,
            });
        }
        if state.status == SectionStatus::NotImported {
            continue;
        }
        present += 1;
        bytes += state.bytes;
        completed_unix = match (completed_unix, state.completed_unix) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        match state.status {
            SectionStatus::Imported => imported += 1,
            SectionStatus::Stale => stale = true,
            _ => {}
        }
    }
    if present == 0 {
        None
    } else if imported == keys.len() && !keys.is_empty() {
        Some(SectionState {
            status: SectionStatus::Imported,
            bytes,
            completed_unix,
        })
    } else if stale {
        Some(SectionState {
            status: SectionStatus::Stale,
            bytes,
            completed_unix,
        })
    } else {
        Some(SectionState {
            status: SectionStatus::Partial,
            bytes,
            completed_unix,
        })
    }
}
