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

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Estimate {
    pub bytes: Option<u64>,
    pub seconds: Option<f64>,
    #[serde(default)]
    pub basis: Option<String>,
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
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub resource: String,
    #[serde(default)]
    pub intermediate: Option<String>,
    #[serde(default)]
    pub code_fingerprint: String,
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

/// Current extractor code fingerprint for a section, for
/// fixtures that publish a section manifest.
#[cfg(test)]
pub fn section_code_fingerprint(key: &str) -> Option<&'static str> {
    let registry = registry();
    let part = registry.sections.iter().find(|part| part.key == key)?;
    registry
        .scripts
        .iter()
        .find(|script| script.id == part.script)
        .map(|script| script.code_fingerprint.as_str())
}

// Expected extractor code fingerprints derived by build.rs from
// `importer/code_fingerprint_files.json`; Python derives the
// same values at publish time. Neither side stores a maintained
// copy in the registry, so an extractor fix marks existing
// sections Out of Date instead of leaving them falsely Imported.
include!(concat!(env!("OUT_DIR"), "/code_fingerprints.rs"));

pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry: Registry =
            serde_json::from_str(include_str!("../importer/registry.json"))
                .expect("Embedded import registry");
        assert_eq!(registry.format_version, 2, "Import registry format");
        for script in &mut registry.scripts {
            script.code_fingerprint = CODE_FINGERPRINTS
                .iter()
                .find(|(id, _)| *id == script.id)
                .map(|(_, fingerprint)| (*fingerprint).to_owned())
                .unwrap_or_default();
        }
        validate_registry(&registry).expect("Embedded import registry is consistent");
        registry
    })
}

/// Fail closed on registry inconsistency, mirroring
/// `importer/lib/registry.py::validate`: every referenced id
/// exists, script paths/kinds/resources/estimates are known, and
/// section/intermediate inputs match their scripts. A registry typo
/// is a load-time error in both languages, never a dropped edge.
fn validate_registry(registry: &Registry) -> Result<(), String> {
    use std::collections::BTreeSet;
    let section_keys: BTreeSet<&str> = registry.sections.iter().map(|p| p.key.as_str()).collect();
    let script_ids: BTreeSet<&str> = registry.scripts.iter().map(|s| s.id.as_str()).collect();
    let intermediate_ids: BTreeSet<&str> = registry
        .intermediates
        .iter()
        .map(|i| i.id.as_str())
        .collect();
    if section_keys.len() != registry.sections.len()
        || script_ids.len() != registry.scripts.len()
        || intermediate_ids.len() != registry.intermediates.len()
    {
        return Err("Duplicate id in import registry".into());
    }
    let script_by_id = |id: &str| registry.scripts.iter().find(|s| s.id == id);
    let valid_estimate = |estimate: &Option<Estimate>| {
        estimate.as_ref().is_some_and(|e| {
            e.bytes.is_some()
                && e.seconds.is_some_and(|v| v.is_finite() && v >= 0.0)
                && matches!(
                    e.basis.as_deref(),
                    Some("measured" | "estimated" | "cold-estimated")
                )
        })
    };
    let mut owned = BTreeSet::new();
    for part in &registry.sections {
        if part.files.is_empty() || !valid_estimate(&part.estimate) {
            return Err(format!("Section {} is invalid", part.key));
        }
        for name in &part.files {
            if name.is_empty() || name.contains('/') || name.contains("..") || !owned.insert(name) {
                return Err(format!(
                    "Section {} file {name} is invalid or duplicated",
                    part.key
                ));
            }
        }
        if part
            .games
            .iter()
            .any(|g| !matches!(g.as_str(), "subnautica" | "below-zero"))
        {
            return Err(format!("Section {} games are invalid", part.key));
        }
        let Some(script) = script_by_id(&part.script) else {
            return Err(format!("Section {} has no script", part.key));
        };
        if script.kind != "section" || script.section.as_deref() != Some(part.key.as_str()) {
            return Err(format!("Section {} script does not name it back", part.key));
        }
        let mut a = part.intermediates.clone();
        let mut b = script.inputs.clone();
        a.sort();
        b.sort();
        if a != b {
            return Err(format!(
                "Section {} intermediates do not match its script inputs",
                part.key
            ));
        }
        for dep in &part.requires {
            if !section_keys.contains(dep.as_str()) || dep == &part.key {
                return Err(format!("Section {} requires unknown {dep}", part.key));
            }
        }
        for input in &part.intermediates {
            if !intermediate_ids.contains(input.as_str()) {
                return Err(format!(
                    "Section {} needs unknown intermediate {input}",
                    part.key
                ));
            }
        }
    }
    // Requires graph acyclic.
    fn visit<'a>(
        node: &'a str,
        graph: &BTreeMap<&'a str, Vec<&'a str>>,
        visiting: &mut BTreeSet<&'a str>,
        visited: &mut BTreeSet<&'a str>,
    ) -> Result<(), String> {
        if visited.contains(node) {
            return Ok(());
        }
        if !visiting.insert(node) {
            return Err(format!("Dependency cycle at {node}"));
        }
        for dep in graph.get(node).into_iter().flatten() {
            visit(dep, graph, visiting, visited)?;
        }
        visiting.remove(node);
        visited.insert(node);
        Ok(())
    }
    let requires_graph: BTreeMap<&str, Vec<&str>> = registry
        .sections
        .iter()
        .map(|p| {
            (
                p.key.as_str(),
                p.requires.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    let (mut visiting, mut visited) = (BTreeSet::new(), BTreeSet::new());
    for node in requires_graph.keys() {
        visit(node, &requires_graph, &mut visiting, &mut visited)?;
    }
    for script in &registry.scripts {
        if !matches!(
            script.kind.as_str(),
            "section" | "intermediate" | "artifact"
        ) || !matches!(
            script.resource.as_str(),
            "cpu" | "assetstudio" | "terrain" | "io"
        ) || script.path != format!("importer/scripts/{}.py", script.id)
            || script.code_fingerprint.len() != 64
            || !script
                .code_fingerprint
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            || !valid_estimate(&script.estimate)
        {
            return Err(format!("Script {} is invalid", script.id));
        }
        for input in &script.inputs {
            if input != "terrain-stream" && !intermediate_ids.contains(input.as_str()) {
                return Err(format!("Script {} needs unknown {input}", script.id));
            }
        }
        match script.kind.as_str() {
            "section"
                if script
                    .section
                    .as_deref()
                    .is_none_or(|k| !section_keys.contains(k)) =>
            {
                return Err(format!("Script {} names an unknown section", script.id));
            }
            "intermediate"
                if script
                    .intermediate
                    .as_deref()
                    .is_none_or(|k| !intermediate_ids.contains(k)) =>
            {
                return Err(format!(
                    "Script {} names an unknown intermediate",
                    script.id
                ));
            }
            _ => {}
        }
    }
    for intermediate in &registry.intermediates {
        let Some(script) = script_by_id(&intermediate.script) else {
            return Err(format!("Intermediate {} has no script", intermediate.id));
        };
        if script.kind != "intermediate"
            || script.intermediate.as_deref() != Some(intermediate.id.as_str())
        {
            return Err(format!(
                "Intermediate {} script does not name it back",
                intermediate.id
            ));
        }
        let mut a = intermediate.inputs.clone();
        let mut b = script.inputs.clone();
        a.sort();
        b.sort();
        if a != b {
            return Err(format!(
                "Intermediate {} inputs do not match its script inputs",
                intermediate.id
            ));
        }
        for dep in &intermediate.inputs {
            if !intermediate_ids.contains(dep.as_str()) {
                return Err(format!(
                    "Intermediate {} needs unknown {dep}",
                    intermediate.id
                ));
            }
        }
    }
    let intermediate_graph: BTreeMap<&str, Vec<&str>> = registry
        .intermediates
        .iter()
        .map(|i| (i.id.as_str(), i.inputs.iter().map(String::as_str).collect()))
        .collect();
    let (mut visiting, mut visited) = (BTreeSet::new(), BTreeSet::new());
    for node in intermediate_graph.keys() {
        visit(node, &intermediate_graph, &mut visiting, &mut visited)?;
    }
    let valid_artifacts = |entries: &[ArtifactSelection]| {
        entries.iter().all(|entry| {
            matches!(
                entry.kind.as_str(),
                "palette" | "grids" | "mesh" | "mapping" | "mesh-depth"
            ) && !entry.id.is_empty()
                && !entry.id.contains(['/', '\\'])
                && !entry.id.contains("..")
                && (entry.kind != "mesh-depth" || entry.grid_id.is_some())
                && (entry.kind == "mesh-depth" || entry.grid_id.is_none())
        })
    };
    for checkbox in &registry.checkboxes {
        if checkbox
            .sections
            .iter()
            .any(|k| !section_keys.contains(k.as_str()))
            || !valid_artifacts(&checkbox.artifacts)
        {
            return Err(format!("Checkbox {} is invalid", checkbox.id));
        }
    }
    for (card, sections) in &registry.basic_cards {
        if sections.iter().any(|k| !section_keys.contains(k.as_str())) {
            return Err(format!("Basic card {card} is invalid"));
        }
    }
    for (preset, value) in &registry.basic_presets {
        let specs: Vec<PresetSpec> = ["subnautica", "below-zero"]
            .iter()
            .filter_map(|game| value.get(game))
            .filter_map(|spec| serde_json::from_value(spec.clone()).ok())
            .collect();
        let specs = if specs.is_empty() {
            serde_json::from_value::<PresetSpec>(value.clone())
                .map(|spec| vec![spec])
                .unwrap_or_default()
        } else {
            specs
        };
        if specs.is_empty()
            || specs.iter().any(|spec| {
                spec.sections
                    .iter()
                    .any(|k| !section_keys.contains(k.as_str()))
                    || !valid_artifacts(&spec.artifacts)
            })
        {
            return Err(format!("Basic preset {preset} is invalid"));
        }
    }
    Ok(())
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
        basis: estimate.basis.clone(),
    })
}

fn script_estimate(id: &str) -> Option<Estimate> {
    registry()
        .scripts
        .iter()
        .find(|script| script.id == id)
        .and_then(|script| script.estimate.clone())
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
    type EstimateNode = (Option<Estimate>, Vec<String>, Option<String>, String);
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
        nodes.insert(node_id.clone(), (None, Vec::new(), None, "cpu".into()));
        let dependencies: Vec<String> = row
            .inputs
            .iter()
            .map(|input| add_intermediate(input, nodes))
            .collect();
        let script = registry()
            .scripts
            .iter()
            .find(|script| script.id == row.script);
        let estimate = script.and_then(|script| script.estimate.clone());
        let resource = script.map_or_else(|| "cpu".into(), |script| script.resource.clone());
        nodes.insert(node_id.clone(), (estimate, dependencies, None, resource));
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
        let resource = registry()
            .scripts
            .iter()
            .find(|script| script.id == part.script)
            .map_or_else(|| "cpu".into(), |script| script.resource.clone());
        nodes.insert(
            format!("section:{key}"),
            (
                part.estimate.clone(),
                dependencies,
                Some(key.clone()),
                resource,
            ),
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
                    basis: e.basis.clone(),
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
                    (stream_estimate, vec![world_decode], None, "terrain".into()),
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
                        "terrain".into(),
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
                    script.and_then(|script| script.estimate.clone()),
                    mesh_depth_resolution,
                ),
                dependencies,
                None,
                script.map_or_else(|| "cpu".into(), |script| script.resource.clone()),
            ),
        );
    }
    let _ = game;
    let mut bytes = 0.0_f64;
    let mut unknown = false;
    for (estimate, _, section_key, _) in nodes.values() {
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
    // Resource-capped list schedule, mirroring
    // lib.registry.simulate_schedule_seconds: priority is longest
    // downstream path, caps cpu 4 / assetstudio 2 / terrain 1 / io 1.
    let seconds = {
        let mut durations: BTreeMap<String, f64> = nodes
            .iter()
            .map(|(id, (estimate, _, _, _))| {
                (
                    id.clone(),
                    estimate.as_ref().and_then(|e| e.seconds).unwrap_or(0.0),
                )
            })
            .collect();
        // Split-extractor siblings share one combined run when at
        // least two are selected; charge the longest sibling once
        // (mirrors lib.registry.estimate).
        for group in [
            &[
                "blueprint-rules",
                "scanner-rules",
                "temperature-rules",
                "fuel-power-rules",
            ][..],
            &["food-rules", "garden-rules", "renewable-rules"][..],
            &[
                "encyclopedia-statistics",
                "encyclopedia-acquisition",
                "encyclopedia-game-reference",
            ][..],
            &["alien-arch-links", "brine-pools"][..],
            &["builder-catalogue", "placement-rules", "builder-models"][..],
        ] {
            let siblings: Vec<String> = nodes
                .iter()
                .filter(|(_, (_, _, section_key, _))| {
                    section_key
                        .as_deref()
                        .is_some_and(|key| group.contains(&key))
                })
                .map(|(id, _)| id.clone())
                .collect();
            if siblings.len() >= 2 {
                let longest = siblings
                    .iter()
                    .max_by(|a, b| durations[*a].partial_cmp(&durations[*b]).unwrap())
                    .cloned();
                for sibling in siblings {
                    if Some(&sibling) != longest.as_ref() {
                        durations.insert(sibling, 0.0);
                    }
                }
            }
        }
        let mut dependents: BTreeMap<String, Vec<String>> =
            nodes.keys().map(|id| (id.clone(), Vec::new())).collect();
        for (id, (_, dependencies, _, _)) in &nodes {
            for dep in dependencies {
                if let Some(children) = dependents.get_mut(dep) {
                    children.push(id.clone());
                }
            }
        }
        fn critical_path(
            node_id: &str,
            durations: &BTreeMap<String, f64>,
            dependents: &BTreeMap<String, Vec<String>>,
            memo: &mut BTreeMap<String, f64>,
            visiting: &mut BTreeSet<String>,
        ) -> f64 {
            if let Some(value) = memo.get(node_id) {
                return *value;
            }
            if !visiting.insert(node_id.to_owned()) {
                return durations.get(node_id).copied().unwrap_or(0.0);
            }
            let downstream = dependents
                .get(node_id)
                .into_iter()
                .flatten()
                .map(|child| critical_path(child, durations, dependents, memo, visiting))
                .fold(0.0_f64, f64::max);
            visiting.remove(node_id);
            let total = durations.get(node_id).copied().unwrap_or(0.0) + downstream;
            memo.insert(node_id.to_owned(), total);
            total
        }
        let mut critical = BTreeMap::new();
        for id in nodes.keys() {
            critical_path(
                id,
                &durations,
                &dependents,
                &mut critical,
                &mut BTreeSet::new(),
            );
        }
        let caps: BTreeMap<&str, usize> =
            [("cpu", 4), ("assetstudio", 2), ("terrain", 1), ("io", 1)]
                .into_iter()
                .collect();
        let mut completed = BTreeSet::new();
        let mut started = BTreeSet::new();
        let mut active: Vec<(f64, String, String)> = Vec::new();
        let mut usage: BTreeMap<String, usize> = BTreeMap::new();
        let mut finishes: BTreeMap<String, f64> = BTreeMap::new();
        let mut current = 0.0_f64;
        while completed.len() < nodes.len() {
            let mut ready: Vec<String> = nodes
                .iter()
                .filter(|(id, (_, dependencies, _, _))| {
                    !started.contains(*id)
                        && dependencies
                            .iter()
                            .filter(|dep| nodes.contains_key(*dep))
                            .all(|dep| completed.contains(dep))
                })
                .map(|(id, _)| id.clone())
                .collect();
            ready.sort_by(|a, b| {
                critical[b]
                    .partial_cmp(&critical[a])
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.cmp(b))
            });
            let mut progressed = false;
            let mut completed_zero = false;
            for node_id in ready {
                let resource = nodes[&node_id].3.clone();
                let resource = if caps.contains_key(resource.as_str()) {
                    resource
                } else {
                    "cpu".into()
                };
                if usage.get(&resource).copied().unwrap_or(0) >= caps[resource.as_str()] {
                    continue;
                }
                let finish = current + durations[&node_id];
                finishes.insert(node_id.clone(), finish);
                started.insert(node_id.clone());
                progressed = true;
                if durations[&node_id] <= 0.0 {
                    completed.insert(node_id);
                    completed_zero = true;
                } else {
                    *usage.entry(resource.clone()).or_default() += 1;
                    active.push((finish, node_id, resource));
                }
            }
            if completed.len() >= nodes.len() {
                break;
            }
            if completed_zero {
                // Newly ready nodes start at the current time, not
                // after the next active finish.
                continue;
            }
            if !active.is_empty() {
                current = active
                    .iter()
                    .map(|(finish, _, _)| *finish)
                    .fold(f64::INFINITY, f64::min);
                let (finishing, remaining): (Vec<_>, Vec<_>) = active
                    .into_iter()
                    .partition(|(finish, _, _)| *finish <= current);
                active = remaining;
                for (_, node_id, resource) in finishing {
                    completed.insert(node_id);
                    if let Some(count) = usage.get_mut(&resource) {
                        *count = count.saturating_sub(1);
                    }
                }
            } else if !progressed {
                break;
            }
        }
        finishes.values().copied().fold(0.0_f64, f64::max)
    };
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
        // Any non-metadata file is old flat data, not just JSON:
        // a legacy folder holding only .bin/model data must not be
        // treated as missing and composed over.
        // Empty skeleton folders (e.g. map-artifacts/) hold no
        // data to protect and do not make a fresh dataset legacy.
        // Atlas-owned state/cache files and the v2 section/artifact
        // folders are not legacy flat data: a fresh install (or a
        // fresh import that failed before its root manifest landed)
        // can hold them with no old import to protect, and must not
        // be gated Legacy / shown Reimport Required.
        fn has_data_file(root: &Path, dir: &Path) -> bool {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return false;
            };
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if matches!(
                    name.as_str(),
                    ".ds_store"
                        | ".localized"
                        | "icon\r"
                        | ".fseventsd"
                        | ".spotlight-v100"
                        | ".trashes"
                        | ".temporaryitems"
                        | "thumbs.db"
                        | "ehthumbs.db"
                        | "desktop.ini"
                        | "$recycle.bin"
                        | "system volume information"
                ) || name.starts_with("._")
                {
                    return false;
                }
                let path = entry.path();
                let top_level = dir == root;
                if top_level
                    && matches!(name.as_str(), "sections" | "map-artifacts" | "map-imports")
                {
                    return false;
                }
                if path.is_dir() {
                    return has_data_file(root, &path);
                }
                !(top_level
                    && (matches!(
                        name.as_str(),
                        "game-icon.png"
                            | "import-failures.json"
                            | ".import-failures.lock"
                            | "setup-selection.json"
                            | "import-path.json"
                            | "appearance.json"
                            | "preferences.json"
                            | "storage.json"
                            | "storage-below-zero.json"
                    ) || name.starts_with(".atlas-write-check-")
                        || name.starts_with(".compose-backup-")))
            })
        }
        let has_flat = has_data_file(root, root);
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
                        game,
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

/// SHA-256 facts matching Python `dataset._file_facts`: a file
/// hashes its bytes; a directory hashes relative path + bytes per
/// file in sorted order, OS metadata excluded. Streamed, and
/// memoised by (path, size, mtime) so repeated status derivations
/// do not rehash gigabytes; a same-size swap changes mtime.
fn owned_file_digest(path: &Path) -> Option<(u64, u64, String)> {
    use sha2::Digest;
    use std::io::Read;
    fn is_os_metadata(path: &Path) -> bool {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        matches!(
            name.as_str(),
            ".ds_store"
                | ".localized"
                | "thumbs.db"
                | "ehthumbs.db"
                | "desktop.ini"
                | "$recycle.bin"
                | "system volume information"
        ) || name.starts_with("._")
    }
    fn collect(path: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            let child = entry.path();
            if is_os_metadata(&child) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&child) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                collect(&child, out);
            } else if meta.is_file() {
                out.push(child);
            }
        }
    }
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        return None;
    }
    let cache_key = {
        let modified = meta.modified().ok()?;
        let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
        format!(
            "{}|{}|{}|{}",
            path.display(),
            meta.len(),
            duration.as_secs(),
            duration.subsec_nanos()
        )
    };
    type FingerprintCache = BTreeMap<String, (u64, u64, String)>;
    static CACHE: std::sync::Mutex<Option<FingerprintCache>> = std::sync::Mutex::new(None);
    if meta.is_file()
        && let Ok(guard) = CACHE.lock()
        && let Some(cached) = guard.as_ref().and_then(|map| map.get(&cache_key))
    {
        return Some(cached.clone());
    }
    let mut hasher = sha2::Sha256::new();
    let (mut total, mut count) = (0_u64, 0_u64);
    let hash_file = |file_path: &Path, hasher: &mut sha2::Sha256| -> Option<u64> {
        let mut file = std::fs::File::open(file_path).ok()?;
        let mut size = 0_u64;
        let mut chunk = [0_u8; 64 * 1024];
        loop {
            let read = file.read(&mut chunk).ok()?;
            if read == 0 {
                break;
            }
            size += read as u64;
            hasher.update(&chunk[..read]);
        }
        Some(size)
    };
    if meta.is_file() {
        total = hash_file(path, &mut hasher)?;
        count = 1;
    } else if meta.is_dir() {
        let mut children = Vec::new();
        collect(path, &mut children);
        children.sort();
        for child in &children {
            let relative = child.strip_prefix(path).ok()?;
            // Python str(Path) uses the OS separator; on Windows the
            // recorded digest was made with backslashes there too.
            hasher.update(relative.to_string_lossy().as_bytes());
            let size = hash_file(child, &mut hasher)?;
            if size == 0 {
                return Some((0, children.len() as u64, String::new()));
            }
            total += size;
            count += 1;
        }
    } else {
        return None;
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let result = (total, count, digest);
    if meta.is_file()
        && let Ok(mut guard) = CACHE.lock()
    {
        let map = guard.get_or_insert_with(BTreeMap::new);
        if map.len() > 4096 {
            map.clear();
        }
        map.insert(cache_key, result.clone());
    }
    Some(result)
}

/// SHA-256 digest recorded for one owned section file, for
/// fixtures that publish a section manifest.
#[cfg(test)]
pub fn owned_file_sha256(path: &Path) -> Option<String> {
    owned_file_digest(path).map(|(_, _, digest)| digest)
}

fn ready_section_state(
    game: atlas_core::Game,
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
        || manifest.get("game_id").and_then(|v| v.as_str()) != Some(game.id())
    {
        return state(SectionStatus::Stale);
    }
    // Extractor code fingerprint: a manifest produced by older
    // extractor code (or predating fingerprinting) is Out of Date.
    let expected_code = registry()
        .scripts
        .iter()
        .find(|script| script.id == part.script)
        .map(|script| script.code_fingerprint.as_str());
    if manifest.get("code_fingerprint").and_then(|v| v.as_str()) != expected_code {
        return state(SectionStatus::Stale);
    }
    if let Some(failure) = failure
        && failure.failed_at_unix >= completed_unix.unwrap_or(0)
    {
        return state(SectionStatus::FailedImport);
    }
    // The recorded facts must name exactly the section's files:
    // an extra, duplicated or missing fact is a manifest this
    // code did not publish, never Imported.
    let facts = manifest.get("files").and_then(|value| value.as_array());
    let recorded: BTreeMap<&str, &serde_json::Value> = facts
        .map(|files| {
            files
                .iter()
                .filter_map(|fact| Some((fact.get("path")?.as_str()?, fact)))
                .collect()
        })
        .unwrap_or_default();
    if facts.is_none_or(|files| files.len() != part.files.len())
        || recorded.len() != part.files.len()
        || part
            .files
            .iter()
            .any(|name| !recorded.contains_key(name.as_str()))
    {
        return state(SectionStatus::Stale);
    }
    let mut missing = false;
    let mut mismatched = false;
    for name in &part.files {
        let Some((size, count, digest)) = owned_file_digest(&folder.join(name)) else {
            missing = true;
            continue;
        };
        if count == 0 {
            missing = true;
            continue;
        }
        if size == 0 {
            mismatched = true;
            continue;
        }
        let fact = recorded[name.as_str()];
        if fact.get("bytes").and_then(|v| v.as_u64()) != Some(size)
            || fact.get("files").and_then(|v| v.as_u64()) != Some(count)
            || fact.get("sha256").and_then(|v| v.as_str()) != Some(digest.as_str())
        {
            mismatched = true;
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
    // A missing root source fingerprint cannot prove this section
    // came from the current game generation: fail closed.
    if root_fingerprint.is_none_or(|root| root.is_empty())
        || section_fingerprint != root_fingerprint
    {
        return state(SectionStatus::Stale);
    }
    if part.key == "builder-catalogue" && !builder_catalogue_current(folder) {
        return state(SectionStatus::Stale);
    }
    state(SectionStatus::Imported)
}

/// Aggregate state over section keys plus their transitive
/// registry `requires`: a card reads Imported only when its
/// members and every declared prerequisite are imported, and a
/// Failed or Out of Date prerequisite stays visible on the card
/// whose Reimport would remedy it. Size and completion still
/// describe the exact member keys, so a prerequisite shared with
/// another card is never double-counted. Failed first, then
/// Stale, Partial when some member data is present, `None` when
/// no member data is.
pub fn aggregate_state(
    statuses: &BTreeMap<String, SectionState>,
    keys: &[&str],
) -> Option<SectionState> {
    // Transitive requires closure, deduplicated.
    let mut expanded: Vec<&str> = Vec::new();
    let mut queue: Vec<&str> = keys.to_vec();
    while let Some(key) = queue.pop() {
        if expanded.contains(&key) {
            continue;
        }
        expanded.push(key);
        if let Some(part) = section(key) {
            queue.extend(part.requires.iter().map(String::as_str));
        }
    }
    let mut bytes = 0_u64;
    let mut present = 0_usize;
    let mut completed_unix: Option<u64> = None;
    for key in keys {
        let Some(state) = statuses.get(*key) else {
            continue;
        };
        if state.status == SectionStatus::NotImported {
            continue;
        }
        present += 1;
        bytes += state.bytes;
        completed_unix = match (completed_unix, state.completed_unix) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
    let mut imported = 0_usize;
    let mut stale = false;
    for key in &expanded {
        let Some(state) = statuses.get(*key) else {
            continue;
        };
        match state.status {
            SectionStatus::FailedImport => {
                return Some(SectionState {
                    status: SectionStatus::FailedImport,
                    bytes,
                    completed_unix: state.completed_unix,
                });
            }
            SectionStatus::Imported => imported += 1,
            SectionStatus::Stale => stale = true,
            _ => {}
        }
    }
    if present == 0 {
        None
    } else if imported == expanded.len() && !expanded.is_empty() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_validates_and_estimate_matches_python_golden() {
        validate_registry(registry()).unwrap();
        let cards: BTreeMap<String, bool> = [
            "crafting",
            "base-planning",
            "tools",
            "encyclopedia",
            "events",
        ]
        .into_iter()
        .map(|card| (card.to_owned(), true))
        .collect();
        let (sections, artifacts) = expand_selection(
            atlas_core::Game::Subnautica,
            &[],
            &[],
            Some("standard"),
            &cards,
            &[],
            false,
        )
        .unwrap();
        let (bytes, seconds, unknown) = estimate(
            atlas_core::Game::Subnautica,
            &sections,
            &artifacts,
            &BTreeSet::new(),
        );
        // Golden values from importer/lib/registry.py estimate().
        assert_eq!(bytes, 5_177_709_955.0);
        assert_eq!(seconds, 400.0);
        assert!(!unknown);
    }

    #[test]
    fn ui_key_lists_match_registry() {
        // data_manager key lists are UI groupings of registry
        // checkboxes/cards; they must never drift from the registry.
        let checkbox = |id: &str| {
            registry()
                .checkboxes
                .iter()
                .find(|row| row.id == id)
                .unwrap()
                .sections
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            checkbox("map-objects"),
            crate::data_manager::MAP_OBJECTS_KEYS
        );
        assert_eq!(
            checkbox("map-overlays"),
            crate::data_manager::MAP_OVERLAYS_KEYS
        );
        assert_eq!(checkbox("crafting"), crate::data_manager::CRAFTING_KEYS);
        assert_eq!(checkbox("base-planning"), crate::data_manager::BASE_KEYS);
        assert_eq!(checkbox("tools"), crate::data_manager::TOOLS_KEYS);
        assert_eq!(
            checkbox("encyclopedia"),
            crate::data_manager::ENCYCLOPEDIA_KEYS
        );
        assert_eq!(checkbox("events"), crate::data_manager::EVENTS_KEYS);
        assert_eq!(checkbox("unfinished"), crate::data_manager::UNFINISHED_KEYS);
        for (card, keys) in [
            ("crafting", &crate::data_manager::CRAFTING_KEYS[..]),
            ("base-planning", &crate::data_manager::BASE_KEYS[..]),
            ("tools", &crate::data_manager::TOOLS_KEYS[..]),
            ("encyclopedia", &crate::data_manager::ENCYCLOPEDIA_KEYS[..]),
            ("events", &crate::data_manager::EVENTS_KEYS[..]),
        ] {
            assert_eq!(
                basic_card_sections(card)
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                keys,
                "{card}"
            );
        }
    }

    #[test]
    fn aggregate_includes_transitive_requires_and_map_objects_flags_item_data() {
        let state = |status| SectionState::new(status, 10);
        let mut statuses: BTreeMap<String, SectionState> = registry()
            .sections
            .iter()
            .map(|part| (part.key.clone(), state(SectionStatus::Imported)))
            .collect();
        // Item-data stale: Map Objects (its Import Data row)
        // flags Out of Date. Crafting aggregates Recipes and
        // Item Icons only, so it still reads Imported; the
        // remedy is Map Features → Map Objects, not Crafting.
        statuses.insert("item-data".into(), state(SectionStatus::Stale));
        assert_eq!(
            aggregate_state(&statuses, &crate::data_manager::MAP_OBJECTS_KEYS)
                .unwrap()
                .status,
            SectionStatus::Stale
        );
        assert_eq!(
            aggregate_state(&statuses, &crate::data_manager::CRAFTING_KEYS)
                .unwrap()
                .status,
            SectionStatus::Imported
        );
        // A declared prerequisite outside the exact keys counts:
        // Item Icons requires Recipes, so stale Recipes makes an
        // Item Icons aggregate Out of Date, and failed Recipes
        // makes it Failed Import.
        statuses.insert("item-data".into(), state(SectionStatus::Imported));
        statuses.insert("recipes".into(), state(SectionStatus::Stale));
        assert_eq!(
            aggregate_state(&statuses, &["icons"]).unwrap().status,
            SectionStatus::Stale
        );
        statuses.insert("recipes".into(), state(SectionStatus::FailedImport));
        assert_eq!(
            aggregate_state(&statuses, &["icons"]).unwrap().status,
            SectionStatus::FailedImport
        );
        // Size stays the exact members' size, never the
        // prerequisite's as well.
        assert_eq!(aggregate_state(&statuses, &["icons"]).unwrap().bytes, 10);
    }

    #[test]
    fn derived_code_fingerprints_match_closure_list() {
        // build.rs hashes importer/code_fingerprint_files.json
        // live; recomputing here from the same list and algorithm
        // (mirroring compute_code_fingerprint in registry.py)
        // proves the embedded expected values are the derived
        // ones, not a maintained copy.
        use sha2::Digest;
        let document: serde_json::Value =
            serde_json::from_str(include_str!("../importer/code_fingerprint_files.json")).unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let scripts = document["scripts"].as_object().unwrap();
        assert_eq!(scripts.len(), registry().scripts.len());
        for script in &registry().scripts {
            let files = scripts[&script.id].as_array().unwrap();
            let mut digest = sha2::Sha256::new();
            digest.update(b"atlas-code-fingerprint-v1\0");
            digest.update(script.id.as_bytes());
            for file in files {
                let relative = file.as_str().unwrap();
                let bytes = std::fs::read(root.join(relative)).unwrap();
                let file_digest: String = sha2::Sha256::digest(&bytes)
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect();
                digest.update(b"\0");
                digest.update(relative.as_bytes());
                digest.update(b"\0");
                digest.update(file_digest.as_bytes());
            }
            let expected: String = digest
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            assert_eq!(script.code_fingerprint, expected, "{}", script.id);
        }
    }

    #[test]
    fn section_status_fails_closed_without_root_fingerprint_or_exact_facts() {
        let root = std::env::temp_dir().join(format!(
            "atlas-registry-fail-closed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let folder = root.join("sections/recipes");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("recipes.json"), b"[]").unwrap();
        let fact = serde_json::json!({
            "path": "recipes.json",
            "bytes": 2,
            "files": 1,
            "sha256": owned_file_sha256(&folder.join("recipes.json")),
        });
        let write_manifests = |root_manifest: serde_json::Value, facts: serde_json::Value| {
            std::fs::write(root.join("manifest.json"), root_manifest.to_string()).unwrap();
            std::fs::write(
                folder.join("section.json"),
                serde_json::json!({
                    "format_version": 2,
                    "section": "recipes",
                    "game_id": "subnautica",
                    "code_fingerprint": section_code_fingerprint("recipes"),
                    "source_fingerprint": "fp",
                    "bytes": 2,
                    "completed_unix": 1,
                    "files": facts,
                })
                .to_string(),
            )
            .unwrap();
        };
        let status = || section_statuses(&root, atlas_core::Game::Subnautica)["recipes"].status;
        // Complete and current: Imported.
        write_manifests(
            serde_json::json!({
                "format_version": 2, "game_id": "subnautica",
                "source_fingerprint": "fp",
            }),
            serde_json::json!([fact.clone()]),
        );
        assert_eq!(status(), SectionStatus::Imported);
        // Missing root source fingerprint: Stale, never Imported.
        write_manifests(
            serde_json::json!({"format_version": 2, "game_id": "subnautica"}),
            serde_json::json!([fact.clone()]),
        );
        assert_eq!(status(), SectionStatus::Stale);
        // Extra or duplicated recorded facts: Stale.
        for facts in [
            serde_json::json!([fact.clone(), fact.clone()]),
            serde_json::json!([fact.clone(), {"path": "extra.json"}]),
            serde_json::json!([]),
        ] {
            write_manifests(
                serde_json::json!({
                    "format_version": 2, "game_id": "subnautica",
                    "source_fingerprint": "fp",
                }),
                facts,
            );
            assert_eq!(status(), SectionStatus::Stale);
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
