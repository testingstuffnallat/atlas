//! Modular map artifacts: terrain grids, terrain meshes, the shared
//! texture palette, per-mesh texture mappings and Mesh Depth sidecars
//! are imported, verified, deleted and reimported independently.
//!
//! Storage, under the game's data directory:
//!
//! ```text
//! map-artifacts/
//!   grids/<id>/            metadata, biomes, height/cave rasters
//!   meshes/<id>/           mesh3d/ overview and detail tiles
//!   palette/               index.json (materials only) + PNGs
//!   mappings/<id>/         index.json, vertex-types.bin, sampling, tiles/
//!   mesh-depth/<mesh>--<grid>/  manifest.json + strips
//!   views/<grid|none>--<mesh|none>/  composed runtime root
//! ```
//!
//! Every artifact folder carries an `artifact.json` manifest naming
//! its kind, id and every owned file with its size and SHA-256.
//! Readiness is verified against the files on disk (required files,
//! exact raster/geometry sizes and manifest file sizes), never taken
//! from a manifest claim alone. Hashes are checked on publish
//! paths only, so UI status never hashes gigabytes per frame.
//!
//! Grid ids are the catalogue ids with a distinct raster
//! (`mini2-4m`, `mini2-2m`, `mini2-1m`, `full-4m`, `full-2m`,
//! `full-1m`); mesh and mapping ids are every catalogue id, so a
//! 1/2 m mesh pairs with the 1 m grid. Below Zero has no Scanner Terrain
//! Scanner options.

use crate::Game;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const DEFAULT_GRID_ID: &str = "full-1m";
pub const DEFAULT_MESH_ID: &str = "full-1m";
pub const PALETTE_ID: &str = "palette";

/// Raster files a terrain grid owns, beside `metadata.json` and
/// `biomes.bin`.
pub const GRID_FILES: &[&str] = &[
    "metadata.json",
    "biomes.bin",
    "depth-islands.bin",
    "depth-surface.bin",
    "depth-jellyshroom.bin",
    "depth-lost-river.bin",
    "depth-ilz.bin",
    "depth-lava-lakes.bin",
    "cave-interval-offsets.bin",
    "cave-intervals.bin",
    "small-cave-groups.bin",
    "small-cave-surface-groups.bin",
    "small-cave-surface-ceilings.bin",
];

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct OptionRecord {
    pub id: String,
    pub source: String,
    pub label: String,
    pub detail_numerator: u32,
    pub detail_denominator: u32,
    pub cell_metres: f64,
    pub raster_resolution: u32,
}

fn catalogue() -> &'static [OptionRecord] {
    static OPTIONS: std::sync::OnceLock<Vec<OptionRecord>> = std::sync::OnceLock::new();
    OPTIONS.get_or_init(|| {
        serde_json::from_str(include_str!("../distribution/map-import-options.json"))
            .expect("Authored map options")
    })
}

/// Every authored map option, for either game.
pub fn options() -> Vec<OptionRecord> {
    catalogue().to_vec()
}

pub fn option(id: &str) -> Option<&'static OptionRecord> {
    catalogue().iter().find(|option| option.id == id)
}

fn game_options(game: Game) -> Vec<OptionRecord> {
    catalogue()
        .iter()
        .filter(|option| game.capabilities().scanner_terrain || option.source == "full")
        .cloned()
        .collect()
}

/// Terrain mesh options for one game. Below Zero has no Scanner Terrain
/// Scanner meshes.
pub fn mesh_options(game: Game) -> Vec<OptionRecord> {
    game_options(game)
}

/// Terrain grid options for one game: one per distinct raster, so
/// sub-metre meshes share the 1 m grid instead of duplicating it.
pub fn grid_options(game: Game) -> Vec<OptionRecord> {
    let mut seen = BTreeSet::new();
    game_options(game)
        .into_iter()
        .filter(|option| seen.insert((option.source.clone(), option.raster_resolution)))
        .collect()
}

pub fn is_grid_id(id: &str) -> bool {
    grid_options(Game::Subnautica)
        .iter()
        .any(|option| option.id == id)
}

/// The grid id carrying the same raster as a catalogue option:
/// `full-half` maps to `full-1m`, grid ids map to themselves.
pub fn grid_id_for(id: &str) -> Option<String> {
    let option = option(id)?;
    grid_options(Game::Subnautica)
        .into_iter()
        .find(|grid| {
            grid.source == option.source && grid.raster_resolution == option.raster_resolution
        })
        .map(|grid| grid.id)
}

/// Scanner Terrain texture mapping is no longer offered or usable:
/// existing mapping data is retained (and stays deletable), but
/// it never composes into a view, never counts as usable, and
/// saved or legacy selections naming it are stripped. Scanner Terrain
/// grids and meshes themselves are unaffected.
pub fn mapping_offered(id: &str) -> bool {
    option(id).is_some_and(|option| option.source != "mini2")
}

pub fn is_mini2_mapping(artifact: &ArtifactRef) -> bool {
    artifact.kind == ArtifactKind::Mapping && !mapping_offered(&artifact.id)
}

/// Source label: Full Terrain or Scanner Terrain.
pub fn source_label(option: &OptionRecord) -> &'static str {
    if option.source == "mini2" {
        "Scanner Terrain"
    } else {
        "Full Terrain"
    }
}

/// Mesh detail label: the exact spacing fraction, e.g. `1/2 m`.
pub fn detail_label(option: &OptionRecord) -> String {
    if option.detail_denominator == 1 {
        format!("{} m", option.detail_numerator)
    } else {
        format!(
            "{}/{} m",
            option.detail_numerator, option.detail_denominator
        )
    }
}

/// Grid raster label, e.g. `4096 × 4096`.
pub fn raster_label(option: &OptionRecord) -> String {
    format!(
        "{} × {}",
        option.raster_resolution, option.raster_resolution
    )
}

/// Grid cell label: metres per raster cell, e.g. `1 m`.
pub fn grid_cell_label(option: &OptionRecord) -> String {
    let metres = 4096.0 / option.raster_resolution.max(1) as f64;
    if metres.fract() == 0.0 {
        format!("{} m", metres as u32)
    } else {
        format!("{metres} m")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactKind {
    Grid,
    Mesh,
    Palette,
    Mapping,
    MeshDepth,
}

impl ArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Mesh => "mesh",
            Self::Palette => "palette",
            Self::Mapping => "mapping",
            Self::MeshDepth => "mesh-depth",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "grid" => Some(Self::Grid),
            "mesh" => Some(Self::Mesh),
            "palette" => Some(Self::Palette),
            "mapping" => Some(Self::Mapping),
            "mesh-depth" => Some(Self::MeshDepth),
            _ => None,
        }
    }
    /// Short Title Case label for rows and headings.
    pub fn label(self) -> &'static str {
        match self {
            Self::Grid => "Terrain Grid",
            Self::Mesh => "Terrain Mesh",
            Self::Palette => "Texture Palette",
            Self::Mapping => "Texture Mapping",
            Self::MeshDepth => "Mesh Depth",
        }
    }
}

/// One independently imported map artifact. `id` is a catalogue id
/// (the palette uses `palette`); Mesh Depth also names its grid in
/// `grid_id`, with the mesh id in `id`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ArtifactRef {
    pub kind: ArtifactKind,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_id: Option<String>,
}

impl ArtifactRef {
    pub fn grid(id: &str) -> Self {
        Self {
            kind: ArtifactKind::Grid,
            id: grid_id_for(id).unwrap_or_else(|| id.to_owned()),
            grid_id: None,
        }
    }
    pub fn mesh(id: &str) -> Self {
        Self {
            kind: ArtifactKind::Mesh,
            id: id.to_owned(),
            grid_id: None,
        }
    }
    pub fn palette() -> Self {
        Self {
            kind: ArtifactKind::Palette,
            id: PALETTE_ID.to_owned(),
            grid_id: None,
        }
    }
    pub fn mapping(id: &str) -> Self {
        Self {
            kind: ArtifactKind::Mapping,
            id: id.to_owned(),
            grid_id: None,
        }
    }
    pub fn mesh_depth(mesh_id: &str, grid_id: &str) -> Self {
        Self {
            kind: ArtifactKind::MeshDepth,
            id: mesh_id.to_owned(),
            grid_id: Some(grid_id_for(grid_id).unwrap_or_else(|| grid_id.to_owned())),
        }
    }
    /// Whether this reference names a real catalogue artifact, so a
    /// stored or requested id can never escape the artifact tree.
    pub fn is_valid(&self) -> bool {
        match self.kind {
            ArtifactKind::Grid => is_grid_id(&self.id),
            ArtifactKind::Mesh | ArtifactKind::Mapping => option(&self.id).is_some(),
            ArtifactKind::Palette => self.id == PALETTE_ID,
            ArtifactKind::MeshDepth => {
                option(&self.id).is_some() && self.grid_id.as_deref().is_some_and(is_grid_id)
            }
        }
    }
    /// Failed-import key, e.g. `map-artifact:grid:full-1m`.
    pub fn failure_key(&self) -> String {
        match self.kind {
            ArtifactKind::Palette => "map-artifact:palette".to_owned(),
            ArtifactKind::MeshDepth => format!(
                "map-artifact:mesh-depth:{}:{}",
                self.id,
                self.grid_id.as_deref().unwrap_or("none")
            ),
            kind => format!("map-artifact:{}:{}", kind.as_str(), self.id),
        }
    }
    /// Stable key, same shape as the failure key.
    pub fn key(&self) -> String {
        self.failure_key()
    }
    /// Human label, e.g. `Full Terrain Grid – 1 m`.
    pub fn label(&self) -> String {
        match self.kind {
            ArtifactKind::Palette => "Texture Palette".to_owned(),
            ArtifactKind::Grid => match option(&self.id) {
                Some(option) => format!(
                    "{} Grid – {}",
                    source_label(option),
                    grid_cell_label(option)
                ),
                None => "Terrain Grid".to_owned(),
            },
            ArtifactKind::Mesh => match option(&self.id) {
                Some(option) => {
                    format!("{} Mesh – {}", source_label(option), detail_label(option))
                }
                None => "Terrain Mesh".to_owned(),
            },
            ArtifactKind::Mapping => match option(&self.id) {
                Some(option) => format!(
                    "{} Mapping – {}",
                    source_label(option),
                    detail_label(option)
                ),
                None => "Texture Mapping".to_owned(),
            },
            ArtifactKind::MeshDepth => {
                let mesh = option(&self.id)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| "Terrain Mesh".to_owned());
                let grid = self
                    .grid_id
                    .as_deref()
                    .and_then(option)
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| "Terrain Grid".to_owned());
                format!("Mesh Depth – {mesh} Mesh, {grid} Grid")
            }
        }
    }
    pub fn dir(&self, root: &Path) -> PathBuf {
        artifact_dir(root, self)
    }
}

pub fn artifacts_root(root: &Path) -> PathBuf {
    root.join("map-artifacts")
}

pub fn artifact_dir(root: &Path, artifact: &ArtifactRef) -> PathBuf {
    let base = artifacts_root(root);
    match artifact.kind {
        ArtifactKind::Grid => base.join("grids").join(&artifact.id),
        ArtifactKind::Mesh => base.join("meshes").join(&artifact.id),
        ArtifactKind::Palette => base.join("palette"),
        ArtifactKind::Mapping => base.join("mappings").join(&artifact.id),
        ArtifactKind::MeshDepth => base.join("mesh-depth").join(format!(
            "{}--{}",
            artifact.id,
            artifact.grid_id.as_deref().unwrap_or("none")
        )),
    }
}

pub fn view_dir(root: &Path, grid: Option<&str>, mesh: Option<&str>) -> PathBuf {
    artifacts_root(root).join("views").join(format!(
        "{}--{}",
        grid.map(|id| grid_id_for(id).unwrap_or_else(|| id.to_owned()))
            .unwrap_or_else(|| "none".to_owned()),
        mesh.unwrap_or("none")
    ))
}

/// Fresh-setup default artifacts: Full Terrain 1 m grid and mesh,
/// the shared palette and its mapping.
pub fn fresh_default_artifacts(_game: Game) -> Vec<ArtifactRef> {
    vec![
        ArtifactRef::grid(DEFAULT_GRID_ID),
        ArtifactRef::mesh(DEFAULT_MESH_ID),
        ArtifactRef::palette(),
        ArtifactRef::mapping(DEFAULT_MESH_ID),
    ]
}

/// A modular selection, as chosen in setup. Mesh Depth pairs are
/// derived from the selected meshes and grids when a job starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub grids: BTreeSet<String>,
    pub meshes: BTreeSet<String>,
    pub palette: bool,
    pub mappings: BTreeSet<String>,
    /// Mesh ids with Mesh Depth opted in (Unfinished only).
    pub mesh_depth: BTreeSet<String>,
}

impl Selection {
    pub fn fresh(game: Game) -> Self {
        let _ = game;
        Self {
            grids: [DEFAULT_GRID_ID.to_owned()].into_iter().collect(),
            meshes: [DEFAULT_MESH_ID.to_owned()].into_iter().collect(),
            palette: true,
            mappings: [DEFAULT_MESH_ID.to_owned()].into_iter().collect(),
            mesh_depth: BTreeSet::new(),
        }
    }
    pub fn artifacts(&self) -> Vec<ArtifactRef> {
        let mut artifacts: Vec<_> = self.grids.iter().map(|id| ArtifactRef::grid(id)).collect();
        artifacts.extend(self.meshes.iter().map(|id| ArtifactRef::mesh(id)));
        if self.palette {
            artifacts.push(ArtifactRef::palette());
        }
        artifacts.extend(
            self.mappings
                .iter()
                .filter(|id| mapping_offered(id))
                .map(|id| ArtifactRef::mapping(id)),
        );
        artifacts
    }
    /// Mesh Depth pairs for the opted-in meshes: the selected grid
    /// with the same source and raster where possible, else any
    /// selected grid, else the mesh's own grid as a prerequisite.
    pub fn mesh_depth_pairs(&self) -> Vec<ArtifactRef> {
        self.mesh_depth
            .iter()
            .map(|mesh| {
                let own = grid_id_for(mesh).unwrap_or_else(|| DEFAULT_GRID_ID.to_owned());
                let grid = if self.grids.contains(&own) {
                    own
                } else if let Some(same_source) = self.grids.iter().find(|grid| {
                    option(grid).map(|o| o.source.as_str())
                        == option(mesh).map(|o| o.source.as_str())
                }) {
                    same_source.clone()
                } else if let Some(first) = self.grids.iter().next() {
                    first.clone()
                } else {
                    own
                };
                ArtifactRef::mesh_depth(mesh, &grid)
            })
            .collect()
    }
    pub fn is_empty(&self) -> bool {
        self.grids.is_empty()
            && self.meshes.is_empty()
            && !self.palette
            && self.mappings.is_empty()
            && self.mesh_depth.is_empty()
    }
}

/// Import spec passed to the importer as JSON:
/// `{action, artifacts:[{kind,id,grid_id?}], regenerate_dependents}`.
pub fn spec_json(
    action: &str,
    artifacts: &[ArtifactRef],
    regenerate_dependents: bool,
) -> serde_json::Value {
    // Imports never build a Scanner Terrain mapping; deletes still name
    // it, so retained data stays removable.
    let offered: Vec<&ArtifactRef> = artifacts
        .iter()
        .filter(|artifact| action != "import" || !is_mini2_mapping(artifact))
        .collect();
    serde_json::json!({
        "action": action,
        "artifacts": offered.iter().map(|artifact| {
            let mut entry = serde_json::json!({
                "kind": if artifact.kind == ArtifactKind::Grid { "grids" } else { artifact.kind.as_str() },
                "id": artifact.id,
            });
            if let Some(grid_id) = &artifact.grid_id {
                entry["grid_id"] = serde_json::json!(grid_id);
            }
            entry
        }).collect::<Vec<_>>(),
        "regenerate_dependents": regenerate_dependents,
    })
}

pub fn spec_string(action: &str, artifacts: &[ArtifactRef], regenerate_dependents: bool) -> String {
    spec_json(action, artifacts, regenerate_dependents).to_string()
}

// ---- SHA-256 (no hashing crate in the dependency set) ----

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }
    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h) = (
            state[0], state[1], state[2], state[3], state[4], state[5], state[6], state[7],
        );
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                Self::compress(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            Self::compress(&mut self.state, &data[..64]);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }
    fn finish(mut self) -> String {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.buffer_len != 56 {
            self.update(&[0]);
        }
        // Append the length without counting it in total_len again:
        // feed it through the buffer directly.
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        Self::compress(&mut self.state, &block);
        self.state
            .iter()
            .map(|word| format!("{word:08x}"))
            .collect()
    }
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finish()
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut chunk = [0u8; 65536];
    loop {
        let read = file
            .read(&mut chunk)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&chunk[..read]);
    }
    Ok(hasher.finish())
}

/// Fingerprint of a palette's material id set. A mapping records
/// the fingerprint it was sampled against; if the palette's ids
/// change, the mapping is stale until regenerated.
pub fn material_fingerprint(material_ids: &[u64]) -> String {
    let mut ids: Vec<u64> = material_ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    let joined = ids
        .iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(",");
    sha256_hex(format!("atlas-material-ids/1:{joined}").as_bytes())
}

/// FNV-1a 64 geometry signature of `terrain.bin` only, matching
/// the importer's `geometry_signature`. This is a different
/// domain from the Mesh Depth sidecar manifest's
/// `mesh_signature`, which hashes the mesh index and detail
/// tiles; the two values are never comparable.
pub fn geometry_signature(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut value: u64 = 14695981039346656037;
    let mut chunk = [0u8; 65536];
    loop {
        let read = file
            .read(&mut chunk)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        for byte in &chunk[..read] {
            value = (value ^ *byte as u64).wrapping_mul(1099511628211);
        }
    }
    Ok(format!("{value:016x}"))
}

fn canonical_json(value: &serde_json::Value, out: &mut String) {
    match value {
        serde_json::Value::Null => out.push_str("null"),
        serde_json::Value::Bool(true) => out.push_str("true"),
        serde_json::Value::Bool(false) => out.push_str("false"),
        serde_json::Value::Number(number) => {
            // Cross-language canonical numbers: integral values as
            // integers, other floats as IEEE-754 bits. Python and
            // Rust format float exponents differently (1e-07 vs
            // 1e-7), which made fresh palettes fail verification.
            if let Some(value) = number.as_i64() {
                out.push_str(&value.to_string());
            } else if let Some(value) = number.as_u64() {
                out.push_str(&value.to_string());
            } else if let Some(value) = number.as_f64() {
                if value.is_finite() && value.fract() == 0.0 && value.abs() < 9.0e15 {
                    out.push_str(&(value as i64).to_string());
                } else {
                    out.push_str(&format!("f{:016x}", value.to_bits()));
                }
            }
        }
        serde_json::Value::String(text) => {
            out.push('"');
            for ch in text.chars() {
                match ch {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c if (c as u32) > 0x7e => {
                        let mut units = [0u16; 2];
                        for unit in c.encode_utf16(&mut units) {
                            out.push_str(&format!("\\u{unit:04x}"));
                        }
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        serde_json::Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (index, key) in keys.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                canonical_json(&serde_json::Value::String((*key).clone()), out);
                out.push(':');
                canonical_json(&map[*key], out);
            }
            out.push('}');
        }
    }
}

/// Palette texture names are exactly one plain filename component
/// (`name.png`), never a subpath, on every OS.
fn valid_palette_texture_name(name: &str) -> bool {
    !name.contains(['\\', '/', ':'])
        && name.to_lowercase().ends_with(".png")
        && matches!(
            Path::new(name).components().collect::<Vec<_>>().as_slice(),
            [Component::Normal(_)]
        )
}

/// Palette fingerprint matching the importer: SHA-256 of the
/// canonical material records with referenced PNG hashes folded in.
pub fn palette_fingerprint(materials: &[serde_json::Value], folder: Option<&Path>) -> String {
    // A PNG referenced by several materials/faces hashes once;
    // the fingerprint output is unchanged.
    let mut hashes: std::collections::HashMap<PathBuf, Option<String>> =
        std::collections::HashMap::new();
    let mut records = Vec::new();
    for material in materials {
        let Some(object) = material.as_object() else {
            continue;
        };
        let mut record = object.clone();
        if let Some(folder) = folder {
            for key in ["main", "side", "cap"] {
                let name = match record.get(key) {
                    Some(serde_json::Value::String(name)) => Some(name.clone()),
                    Some(serde_json::Value::Object(texture)) => texture
                        .get("texture")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned),
                    _ => None,
                };
                if let Some(name) = name.filter(|name| valid_palette_texture_name(name)) {
                    let path = folder.join(&name);
                    let hash = hashes
                        .entry(path.clone())
                        .or_insert_with(|| {
                            path.is_file().then(|| sha256_file(&path).ok()).flatten()
                        })
                        .clone();
                    if let Some(hash) = hash {
                        record.insert(format!("{key}_sha256"), serde_json::Value::String(hash));
                    }
                }
            }
        }
        records.push(serde_json::Value::Object(record));
    }
    let mut text = String::new();
    canonical_json(&serde_json::Value::Array(records), &mut text);
    sha256_hex(text.as_bytes())
}

// ---- Filesystem helpers ----

fn normal_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn read_json_capped(path: &Path, cap: u64) -> Option<serde_json::Value> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > cap {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn file_size(path: &Path) -> Option<u64> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    (metadata.is_file() && !metadata.file_type().is_symlink()).then_some(metadata.len())
}

/// Every regular file under `dir`, as (relative path, size), sorted.
/// Symlinks are reported as an error entry with size `u64::MAX` so
/// verification fails closed instead of following them.
fn collect_files(dir: &Path) -> Vec<(String, u64)> {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, u64)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                if let Ok(relative) = path.strip_prefix(base) {
                    out.push((relative.to_string_lossy().replace('\\', "/"), u64::MAX));
                }
            } else if metadata.is_dir() {
                walk(&path, base, out);
            } else if metadata.is_file()
                && let Ok(relative) = path.strip_prefix(base)
            {
                out.push((
                    relative.to_string_lossy().replace('\\', "/"),
                    metadata.len(),
                ));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    files.sort();
    files
}

fn link_or_copy(source: &Path, destination: &Path) -> Result<bool, String> {
    // symlink_metadata on both sides, consistently: a symlinked
    // source is never followed, and a broken-symlink destination
    // is present (exists() would miss it and copy would write
    // through it to its target).
    match std::fs::symlink_metadata(source) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(format!("{} is not a regular file", source.display()));
        }
        Err(error) => return Err(format!("{}: {error}", source.display())),
    }
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    if let Ok(metadata) = std::fs::symlink_metadata(destination) {
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            return Err(format!("{} is a directory", destination.display()));
        }
        std::fs::remove_file(destination)
            .map_err(|error| format!("{}: {error}", destination.display()))?;
    }
    match std::fs::hard_link(source, destination) {
        Ok(()) => Ok(true),
        Err(_) => {
            std::fs::copy(source, destination).map_err(|error| {
                format!("{} -> {}: {error}", source.display(), destination.display())
            })?;
            Ok(false)
        }
    }
}

fn unique_sibling(dir: &Path, prefix: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    dir.join(format!(
        "{prefix}-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}

/// Serialises compose/activate in-process: two threads composing
/// (or publishing Mesh Depth) must not interleave staging,
/// activation and backup cleanup for the same target.
static COMPOSE_LOCK: Mutex<()> = Mutex::new(());

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            std::fs::remove_dir_all(path)
        }
        Ok(_) => std::fs::remove_file(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Replace `target` with the staged directory, restoring the old
/// tree if the swap fails. Callers hold [`COMPOSE_LOCK`]. A failed
/// restore or backup cleanup reports the backup path instead of
/// silently leaving the only copy of the previous tree unnamed.
fn activate_dir(stage: &Path, target: &Path) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let backup = if std::fs::symlink_metadata(target).is_ok() {
        let backup = unique_sibling(
            target.parent().unwrap_or(Path::new(".")),
            &format!(
                ".{}-previous",
                target.file_name().unwrap_or_default().to_string_lossy()
            ),
        );
        std::fs::rename(target, &backup)
            .map_err(|error| format!("{}: {error}", target.display()))?;
        Some(backup)
    } else {
        None
    };
    match std::fs::rename(stage, target) {
        Ok(()) => {
            if let Some(backup) = backup
                && let Err(error) = remove_path(&backup)
            {
                return Err(format!(
                    "{} was updated, but the previous copy at {} could not be removed: {error}",
                    target.display(),
                    backup.display()
                ));
            }
            Ok(())
        }
        Err(error) => {
            if let Some(backup) = backup
                && let Err(restore_error) = std::fs::rename(&backup, target)
            {
                return Err(format!(
                    "{}: {error}. The previous copy could not be restored ({restore_error}) and remains at {}",
                    target.display(),
                    backup.display()
                ));
            }
            Err(format!("{}: {error}", target.display()))
        }
    }
}

fn write_json(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
    std::fs::write(path, text + "\n").map_err(|error| format!("{}: {error}", path.display()))
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

// ---- Artifact manifest ----

#[derive(Clone, Debug, Default, Deserialize)]
struct ManifestFile {
    path: String,
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Manifest {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    grid_id: Option<String>,
    #[serde(default)]
    mesh_id: Option<String>,
    #[serde(default)]
    bytes: u64,
    #[serde(default)]
    game_id: Option<String>,
    #[serde(default)]
    source_fingerprint: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    detail_numerator: Option<u32>,
    #[serde(default)]
    detail_denominator: Option<u32>,
    #[serde(default)]
    raster_resolution: Option<u32>,
    #[serde(default)]
    files: Vec<ManifestFile>,
    #[serde(default)]
    geometry_signature: Option<String>,
    #[serde(default)]
    source_mesh_sha256: Option<String>,
    #[serde(default)]
    palette_fingerprint: Option<String>,
    #[serde(default, alias = "material_ids")]
    material_type_ids: Vec<u64>,
    #[serde(default)]
    mesh_signature: Option<String>,
    #[serde(default)]
    mesh_terrain_sha256: Option<String>,
    #[serde(default)]
    grid_depth_sha256: Option<String>,
}

fn read_manifest(dir: &Path) -> Option<Manifest> {
    let value = read_json_capped(&dir.join("artifact.json"), 64 * 1024 * 1024)?;
    serde_json::from_value(value).ok()
}

fn manifest_file_sha(manifest: &Manifest, path: &str) -> Option<String> {
    manifest
        .files
        .iter()
        .find(|file| file.path == path)
        .and_then(|file| file.sha256.clone())
}

/// Scan an artifact folder, hash every owned file and write its
/// `artifact.json`. Used by Mesh Depth publishing;
/// the importer writes the same schema for imported artifacts.
/// `extra` fields (geometry signatures, fingerprints, resolution)
/// are merged into the manifest.
pub fn refresh_artifact_manifest(
    dir: &Path,
    artifact: &ArtifactRef,
    extra: &serde_json::Value,
) -> Result<u64, String> {
    if !artifact.is_valid() {
        return Err(format!("Unknown Map Artifact {}", artifact.key()));
    }
    let existing_identity = read_json_capped(&dir.join("artifact.json"), 1024 * 1024);
    let mut files = Vec::new();
    let mut total = 0u64;
    for (relative, size) in collect_files(dir) {
        if relative == "artifact.json" {
            continue;
        }
        if size == u64::MAX {
            return Err(format!("{relative} is a symbolic link"));
        }
        let sha256 = sha256_file(&dir.join(&relative))?;
        total = total.saturating_add(size);
        files.push(serde_json::json!({
            "path": relative,
            "bytes": size,
            "sha256": sha256,
        }));
    }
    if files.is_empty() || total == 0 {
        return Err(format!("{} Staging Is Empty", artifact.label()));
    }
    let option = option(&artifact.id);
    let kind = if artifact.kind == ArtifactKind::Grid {
        "grids"
    } else {
        artifact.kind.as_str()
    };
    let id = if artifact.kind == ArtifactKind::MeshDepth {
        format!(
            "{}--{}",
            artifact.id,
            artifact.grid_id.as_deref().unwrap_or_default()
        )
    } else {
        artifact.id.clone()
    };
    let mut doc = serde_json::json!({
        "version": 1,
        "kind": kind,
        "id": id,
        "bytes": total,
        "files": files,
        "game_id": existing_identity
            .as_ref()
            .map(|doc| doc["game_id"].clone())
            .unwrap_or(serde_json::Value::Null),
        "source_fingerprint": existing_identity
            .as_ref()
            .map(|doc| doc["source_fingerprint"].clone())
            .unwrap_or(serde_json::Value::Null),
        "updated_at": now_unix() as f64,
    });
    if let Some(option) = option {
        doc["source"] = serde_json::json!(option.source);
        doc["label"] = serde_json::json!(option.label);
        doc["detail_numerator"] = serde_json::json!(option.detail_numerator);
        doc["detail_denominator"] = serde_json::json!(option.detail_denominator);
        doc["cell_metres"] = serde_json::json!(option.cell_metres);
        doc["raster_resolution"] = serde_json::json!(option.raster_resolution);
    }
    match artifact.kind {
        ArtifactKind::Grid => {
            doc["grid_id"] = serde_json::json!(artifact.id);
        }
        ArtifactKind::Mesh => {
            let terrain = dir.join("mesh3d/terrain.bin");
            if terrain.is_file() {
                if let Ok(signature) = geometry_signature(&terrain) {
                    doc["mesh_signature"] = serde_json::json!(signature);
                }
                if let Ok(hash) = sha256_file(&terrain) {
                    doc["source_mesh_sha256"] = serde_json::json!(hash);
                }
            }
            if let Some(index) = read_json_capped(&dir.join("mesh3d/index.json"), 64 * 1024 * 1024)
            {
                doc["vertex_count"] = index["vertices"].clone();
                doc["triangle_count"] = index["triangles"].clone();
            }
        }
        ArtifactKind::Palette => {
            if let Some(materials) = palette_materials(dir) {
                doc["palette_fingerprint"] =
                    serde_json::json!(palette_fingerprint(&materials, Some(dir)));
                doc["material_type_ids"] =
                    serde_json::json!(material_ids(&materials).unwrap_or_default());
            }
        }
        ArtifactKind::Mapping => {
            if let Some(index) = read_json_capped(&dir.join("index.json"), 16 * 1024 * 1024) {
                for key in [
                    "vertex_count",
                    "index_count",
                    "geometry_signature",
                    "source_mesh_sha256",
                    "palette_fingerprint",
                    "material_type_ids",
                ] {
                    if !index[key].is_null() {
                        doc[key] = index[key].clone();
                    }
                }
                doc["mesh_signature"] = index["geometry_signature"].clone();
            }
            doc["grid_id"] = serde_json::json!(grid_id_for(&artifact.id));
        }
        ArtifactKind::MeshDepth => {
            doc["mesh_id"] = serde_json::json!(artifact.id);
            doc["grid_id"] = serde_json::json!(artifact.grid_id);
            if let Some(manifest) = read_json_capped(&dir.join("manifest.json"), 1024 * 1024) {
                doc["mesh_signature"] = manifest["mesh_signature"].clone();
                doc["resolution"] = manifest["resolution"].clone();
            }
        }
    }
    if let (Some(doc), Some(extra)) = (doc.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            doc.insert(key.clone(), value.clone());
        }
    }
    write_json(&dir.join("artifact.json"), &doc)?;
    Ok(total)
}

// ---- Verification ----

struct Verified {
    present: bool,
    verified: bool,
    bytes: u64,
    detail: Option<String>,
    resolution: Option<usize>,
    manifest: Option<Manifest>,
}

impl Verified {
    fn absent() -> Self {
        Self {
            present: false,
            verified: false,
            bytes: 0,
            detail: None,
            resolution: None,
            manifest: None,
        }
    }
    fn failed(present: bool, detail: &str) -> Self {
        Self {
            present,
            verified: false,
            bytes: 0,
            detail: Some(detail.to_owned()),
            resolution: None,
            manifest: None,
        }
    }
}

/// Manifest file list check: every listed file exists with exactly
/// the recorded size, and the byte total is the sum of the list,
/// never the manifest's own claim. Returns the verified total.
fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
}

fn verify_manifest_files(dir: &Path, manifest: &Manifest) -> Result<u64, String> {
    if manifest.files.is_empty() {
        return Err("Artifact Manifest Lists No Files".into());
    }
    let mut total = 0u64;
    let mut seen = BTreeSet::new();
    for file in &manifest.files {
        let relative = Path::new(&file.path);
        if !normal_relative(relative)
            || file.path == "artifact.json"
            || !seen.insert(file.path.clone())
            || !file.sha256.as_deref().is_some_and(is_sha256)
        {
            return Err(format!("Invalid Artifact File {}", file.path));
        }
        match file_size(&dir.join(relative)) {
            Some(size) if size == file.bytes => total = total.saturating_add(size),
            Some(_) => return Err(format!("{} Has The Wrong Size", file.path)),
            None => return Err(format!("{} Is Missing", file.path)),
        }
    }
    if total == 0 || manifest.bytes != total {
        return Err("Artifact Manifest Size Does Not Match".into());
    }
    Ok(total)
}

fn verify_grid(dir: &Path, artifact: &ArtifactRef) -> Verified {
    let Some(option) = option(&artifact.id) else {
        return Verified::failed(false, "Unknown Grid");
    };
    let present = GRID_FILES.iter().any(|name| dir.join(name).exists());
    if !present {
        return Verified::absent();
    }
    let Some(metadata) = read_json_capped(&dir.join("metadata.json"), 64 * 1024 * 1024) else {
        return Verified::failed(true, "Metadata Is Missing Or Unreadable");
    };
    let width = metadata["width"].as_u64().unwrap_or(0);
    let height = metadata["height"].as_u64().unwrap_or(0);
    if width != option.raster_resolution as u64 || height != option.raster_resolution as u64 {
        return Verified::failed(true, "Grid Size Does Not Match Its Raster");
    }
    let pixels = width * height;
    let expected: [(&str, u64); 10] = [
        ("biomes.bin", pixels),
        ("depth-islands.bin", pixels * 4),
        ("depth-surface.bin", pixels * 4),
        ("depth-jellyshroom.bin", pixels * 4),
        ("depth-lost-river.bin", pixels * 4),
        ("depth-ilz.bin", pixels * 4),
        ("depth-lava-lakes.bin", pixels * 4),
        ("cave-interval-offsets.bin", (pixels + 1) * 4),
        ("small-cave-surface-groups.bin", pixels),
        ("small-cave-surface-ceilings.bin", pixels * 4),
    ];
    let mut bytes = file_size(&dir.join("metadata.json")).unwrap_or(0);
    for (name, size) in expected {
        match file_size(&dir.join(name)) {
            Some(actual) if actual == size => bytes = bytes.saturating_add(actual),
            Some(_) => return Verified::failed(true, "Grid Raster Has The Wrong Size"),
            None => return Verified::failed(true, "Grid Raster Is Missing"),
        }
    }
    let intervals = file_size(&dir.join("cave-intervals.bin"));
    let groups = file_size(&dir.join("small-cave-groups.bin"));
    match (intervals, groups) {
        (Some(intervals), Some(groups)) if intervals % 8 == 0 && groups == intervals / 8 => {
            bytes = bytes.saturating_add(intervals).saturating_add(groups);
        }
        (Some(_), Some(_)) => {
            return Verified::failed(true, "Cave Intervals Have The Wrong Size");
        }
        _ => return Verified::failed(true, "Cave Intervals Are Missing"),
    }
    Verified {
        present: true,
        verified: true,
        bytes,
        detail: None,
        resolution: None,
        manifest: None,
    }
}

/// Mesh header counts from `mesh3d/terrain.bin`, when valid.
fn mesh_header(dir: &Path) -> Option<(u64, u64)> {
    let path = dir.join("mesh3d/terrain.bin");
    let size = file_size(&path)?;
    let mut header = [0u8; 16];
    let mut file = std::fs::File::open(&path).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[..8] != b"ATLAS3D1" {
        return None;
    }
    let vertices = u32::from_le_bytes(header[8..12].try_into().ok()?) as u64;
    let indices = u32::from_le_bytes(header[12..16].try_into().ok()?) as u64;
    if vertices == 0 || indices == 0 || !indices.is_multiple_of(3) {
        return None;
    }
    (size == 40 + vertices * 24 + indices * 4).then_some((vertices, indices))
}

fn verify_mesh(dir: &Path) -> Verified {
    let present = dir.join("mesh3d").exists();
    if !present {
        return Verified::absent();
    }
    if mesh_header(dir).is_none() {
        return Verified::failed(true, "Terrain Mesh Is Missing Or Truncated");
    }
    let Some(index) = read_json_capped(&dir.join("mesh3d/index.json"), 64 * 1024 * 1024) else {
        return Verified::failed(true, "Terrain Mesh Index Is Missing");
    };
    if index["version"].as_u64() != Some(1) {
        return Verified::failed(true, "Terrain Mesh Index Is Unsupported");
    }
    let Some(tiles) = index["tiles"].as_array() else {
        return Verified::failed(true, "Terrain Mesh Index Has No Tiles");
    };
    if tiles.is_empty() || tiles.len() > 100_000 {
        return Verified::failed(true, "Terrain Mesh Index Has No Tiles");
    }
    let mut bytes = file_size(&dir.join("mesh3d/terrain.bin")).unwrap_or(0)
        + file_size(&dir.join("mesh3d/index.json")).unwrap_or(0);
    for tile in tiles {
        let Some(file) = tile["file"].as_str() else {
            return Verified::failed(true, "Terrain Mesh Tile Is Invalid");
        };
        let relative = Path::new(file);
        if !normal_relative(relative) {
            return Verified::failed(true, "Terrain Mesh Tile Is Invalid");
        }
        let Some(size) = file_size(&dir.join("mesh3d").join(relative)) else {
            return Verified::failed(true, "Terrain Mesh Tile Is Missing");
        };
        if tile["compression"].as_str() != Some("zlib") {
            let vertices = tile["vertices"].as_u64().unwrap_or(0);
            let indices = tile["indices"].as_u64().unwrap_or(0);
            if vertices == 0 || size != 40 + vertices * 24 + indices * 4 {
                return Verified::failed(true, "Terrain Mesh Tile Has The Wrong Size");
            }
        } else if size == 0 {
            return Verified::failed(true, "Terrain Mesh Tile Is Empty");
        }
        bytes = bytes.saturating_add(size);
    }
    Verified {
        present: true,
        verified: true,
        bytes,
        detail: None,
        resolution: None,
        manifest: None,
    }
}

/// Palette materials from the palette artifact's `index.json`
/// (materials only; bindings live in mappings).
fn palette_materials(dir: &Path) -> Option<Vec<serde_json::Value>> {
    let doc = read_json_capped(&dir.join("index.json"), 16 * 1024 * 1024)?;
    let materials = doc["materials"].as_array()?;
    (!materials.is_empty()).then(|| materials.clone())
}

/// Texture file name a material record references for one face,
/// as a plain string or a `{texture}` object.
fn material_texture(material: &serde_json::Value, key: &str) -> Option<String> {
    match &material[key] {
        serde_json::Value::String(name) if !name.is_empty() => Some(name.clone()),
        serde_json::Value::Object(texture) => texture
            .get("texture")
            .and_then(|value| value.as_str())
            .filter(|name| !name.is_empty())
            .map(str::to_owned),
        _ => None,
    }
}

fn material_ids(materials: &[serde_json::Value]) -> Option<Vec<u64>> {
    let mut ids = Vec::new();
    for material in materials {
        ids.push(material["type"].as_u64()?);
    }
    ids.sort_unstable();
    ids.dedup();
    (ids.len() == materials.len() && ids.iter().any(|id| *id != 0)).then_some(ids)
}

fn verify_palette(dir: &Path) -> Verified {
    let present = dir.join("index.json").exists();
    if !present {
        return Verified::absent();
    }
    // A palette must not claim bindings; those live in mappings.
    if let Some(doc) = read_json_capped(&dir.join("index.json"), 16 * 1024 * 1024)
        && (!doc["vertex_count"].is_null() || dir.join("vertex-types.bin").exists())
    {
        return Verified::failed(true, "Texture Palette Contains Mapping Data");
    }
    let Some(materials) = palette_materials(dir) else {
        return Verified::failed(true, "Texture Palette Materials Are Missing");
    };
    if materials.len() > 256 || material_ids(&materials).is_none() {
        return Verified::failed(true, "Texture Palette Materials Are Invalid");
    }
    let mut bytes = file_size(&dir.join("index.json")).unwrap_or(0);
    let mut textured = false;
    let mut seen = BTreeSet::new();
    for material in &materials {
        for key in ["main", "side", "cap"] {
            let Some(name) = material_texture(material, key) else {
                continue;
            };
            textured = true;
            if !seen.insert(name.to_owned()) {
                continue;
            }
            if !valid_palette_texture_name(&name) {
                return Verified::failed(true, "Texture Palette Image Is Invalid");
            }
            match file_size(&dir.join(&name)) {
                Some(size) if size > 0 => bytes = bytes.saturating_add(size),
                _ => return Verified::failed(true, "Texture Palette Image Is Missing"),
            }
        }
    }
    if !textured {
        return Verified::failed(true, "Texture Palette Has No Images");
    }
    Verified {
        present: true,
        verified: true,
        bytes,
        detail: None,
        resolution: None,
        manifest: None,
    }
}

fn verify_mapping(dir: &Path) -> Verified {
    let present = dir.join("index.json").exists() || dir.join("vertex-types.bin").exists();
    if !present {
        return Verified::absent();
    }
    let Some(index) = read_json_capped(&dir.join("index.json"), 16 * 1024 * 1024) else {
        return Verified::failed(true, "Texture Mapping Index Is Missing");
    };
    let vertices = index["vertex_count"].as_u64().unwrap_or(0);
    let indices = index["index_count"].as_u64().unwrap_or(0);
    if index["version"].as_u64() != Some(1)
        || vertices == 0
        || indices == 0
        || index["geometry_signature"]
            .as_str()
            .is_none_or(|s| s.is_empty())
    {
        return Verified::failed(true, "Texture Mapping Index Is Invalid");
    }
    let mut bytes = file_size(&dir.join("index.json")).unwrap_or(0);
    match file_size(&dir.join("material-sampling.json")) {
        Some(size) if size > 0 => bytes = bytes.saturating_add(size),
        _ => return Verified::failed(true, "Texture Mapping Sampling Is Missing"),
    }
    match file_size(&dir.join("vertex-types.bin")) {
        Some(size) if size == vertices => bytes = bytes.saturating_add(size),
        Some(_) => return Verified::failed(true, "Texture Mapping Has The Wrong Size"),
        None => return Verified::failed(true, "Texture Mapping Is Missing"),
    }
    // Detail-tile bindings, when present, must be complete.
    if let Some(sampling) =
        read_json_capped(&dir.join("material-sampling-index.json"), 64 * 1024 * 1024)
    {
        if sampling["version"].as_u64() != Some(1) {
            return Verified::failed(true, "Texture Mapping Tile Index Is Unsupported");
        }
        let Some(tiles) = sampling["tiles"].as_array() else {
            return Verified::failed(true, "Texture Mapping Tile Index Is Invalid");
        };
        bytes =
            bytes.saturating_add(file_size(&dir.join("material-sampling-index.json")).unwrap_or(0));
        for tile in tiles {
            let Some(file) = tile["file"].as_str() else {
                return Verified::failed(true, "Texture Mapping Tile Is Invalid");
            };
            let relative = Path::new(file);
            if !normal_relative(relative) {
                return Verified::failed(true, "Texture Mapping Tile Is Invalid");
            }
            let expected = tile["report"]["vertex_count"].as_u64().unwrap_or(0);
            match file_size(&dir.join(relative)) {
                Some(size) if expected > 0 && size == expected => {
                    bytes = bytes.saturating_add(size)
                }
                Some(_) => {
                    return Verified::failed(true, "Texture Mapping Tile Has The Wrong Size");
                }
                None => return Verified::failed(true, "Texture Mapping Tile Is Missing"),
            }
        }
    }
    Verified {
        present: true,
        verified: true,
        bytes,
        detail: None,
        resolution: None,
        manifest: None,
    }
}

fn verify_mesh_depth(dir: &Path) -> Verified {
    let present = dir.join("manifest.json").exists();
    if !present {
        return Verified::absent();
    }
    let Some(manifest) = read_json_capped(&dir.join("manifest.json"), 1024 * 1024) else {
        return Verified::failed(true, "Mesh Depth Manifest Is Missing");
    };
    let resolution = manifest["resolution"].as_u64().unwrap_or(0) as usize;
    let strip_rows = manifest["strip_rows"].as_u64().unwrap_or(0) as usize;
    let compressed = manifest["compressed_bytes"].as_u64().unwrap_or(0);
    let Some(strips) = manifest["strips"].as_array() else {
        return Verified::failed(true, "Mesh Depth Manifest Is Invalid");
    };
    if resolution == 0
        || strip_rows == 0
        || strip_rows > resolution
        || strips.len() != resolution.div_ceil(strip_rows)
    {
        return Verified::failed(true, "Mesh Depth Manifest Is Invalid");
    }
    let mut total = 0u64;
    for (index, strip) in strips.iter().enumerate() {
        let Some(file) = strip["file"].as_str() else {
            return Verified::failed(true, "Mesh Depth Strip Is Invalid");
        };
        let relative = Path::new(file);
        let rows = strip["rows"].as_u64().unwrap_or(0) as usize;
        let expected_rows = strip_rows.min(resolution - index * strip_rows);
        if !normal_relative(relative) || rows != expected_rows {
            return Verified::failed(true, "Mesh Depth Strip Is Invalid");
        }
        match file_size(&dir.join(relative)) {
            Some(size) if size == strip["bytes"].as_u64().unwrap_or(0) && size > 0 => {
                total = total.saturating_add(size)
            }
            Some(_) => return Verified::failed(true, "Mesh Depth Strip Has The Wrong Size"),
            None => return Verified::failed(true, "Mesh Depth Strip Is Missing"),
        }
    }
    if total != compressed {
        return Verified::failed(true, "Mesh Depth Size Does Not Match Its Manifest");
    }
    Verified {
        present: true,
        verified: true,
        bytes: total,
        detail: None,
        resolution: Some(resolution),
        manifest: None,
    }
}

/// Dataset identity an artifact manifest must carry: the root
/// manifest's game and source fingerprint. Checked against the
/// dataset itself, not the requesting game, so composing a Below
/// Zero view through the catalogue superset still verifies.
#[derive(Clone, Debug)]
struct RootIdentity {
    game_id: String,
    source_fingerprint: String,
}

fn root_identity(root: &Path) -> Option<RootIdentity> {
    let manifest = read_json_capped(&root.join("manifest.json"), 1024 * 1024)?;
    if manifest["format_version"].as_u64() != Some(2) {
        return None;
    }
    let game_id = manifest["game_id"].as_str().filter(|id| !id.is_empty())?;
    let source_fingerprint = manifest["source_fingerprint"]
        .as_str()
        .filter(|value| !value.is_empty())?;
    Some(RootIdentity {
        game_id: game_id.to_owned(),
        source_fingerprint: source_fingerprint.to_owned(),
    })
}

/// Verify one artifact folder: required files and geometry first,
/// then its required artifact.json manifest. A missing, invalid or
/// empty manifest, one naming another artifact/source/game, or
/// listing a missing/wrong-size file, fails closed.
fn verify_artifact_dir(
    dir: &Path,
    artifact: &ArtifactRef,
    identity: Option<&RootIdentity>,
) -> Verified {
    let mut verified = match artifact.kind {
        ArtifactKind::Grid => verify_grid(dir, artifact),
        ArtifactKind::Mesh => verify_mesh(dir),
        ArtifactKind::Palette => verify_palette(dir),
        ArtifactKind::Mapping => verify_mapping(dir),
        ArtifactKind::MeshDepth => verify_mesh_depth(dir),
    };
    if !verified.present {
        // A lone artifact.json is still present data with no
        // required content; it must not read as absent-and-fine.
        if dir.join("artifact.json").exists() {
            verified.present = true;
            verified.verified = false;
            verified.detail = Some("Artifact Content Is Missing".to_owned());
        }
        return verified;
    }
    let Some(manifest) = read_manifest(dir) else {
        verified.verified = false;
        verified.detail = Some("Artifact Manifest Is Missing Or Invalid".to_owned());
        return verified;
    };
    let expected_kind = if artifact.kind == ArtifactKind::Grid {
        "grids"
    } else {
        artifact.kind.as_str()
    };
    let expected_id = if artifact.kind == ArtifactKind::MeshDepth {
        format!(
            "{}--{}",
            artifact.id,
            artifact.grid_id.as_deref().unwrap_or_default()
        )
    } else {
        artifact.id.clone()
    };
    let grid_matches = match artifact.kind {
        ArtifactKind::Grid => manifest.grid_id.as_deref() == Some(artifact.id.as_str()),
        ArtifactKind::Mapping => manifest.grid_id == grid_id_for(&artifact.id),
        ArtifactKind::MeshDepth => {
            manifest.grid_id == artifact.grid_id
                && manifest.mesh_id.as_deref() == Some(artifact.id.as_str())
        }
        ArtifactKind::Mesh | ArtifactKind::Palette => manifest.grid_id.is_none(),
    };
    let source_matches = match option(&artifact.id) {
        Some(option) => {
            manifest.source.as_deref() == Some(option.source.as_str())
                && manifest.detail_numerator == Some(option.detail_numerator)
                && manifest.detail_denominator == Some(option.detail_denominator)
                && manifest.raster_resolution == Some(option.raster_resolution)
        }
        None => artifact.kind == ArtifactKind::Palette,
    };
    let identity_matches = identity.is_some_and(|identity| {
        manifest.game_id.as_deref() == Some(identity.game_id.as_str())
            && manifest.source_fingerprint.as_deref() == Some(identity.source_fingerprint.as_str())
    });
    if manifest.version != 1
        || manifest.kind != expected_kind
        || manifest.id != expected_id
        || !grid_matches
        || !source_matches
        || !identity_matches
    {
        verified.verified = false;
        verified.detail = Some("Artifact Manifest Does Not Match".to_owned());
        verified.manifest = Some(manifest);
        return verified;
    }
    match verify_manifest_files(dir, &manifest) {
        Ok(total) => {
            if verified.verified {
                verified.bytes = total;
            }
        }
        Err(detail) => {
            verified.verified = false;
            verified.detail = Some(detail);
        }
    }
    verified.manifest = Some(manifest);
    verified
}

// ---- Statuses ----

#[derive(Clone, Debug)]
pub struct Status {
    pub artifact: ArtifactRef,
    /// Verified on disk and not a failed import. A stale mapping or
    /// sidecar whose mesh/grid/palette changed is not ready.
    pub ready: bool,
    /// Ready and every dependency ready, so it can be used now.
    pub usable: bool,
    /// Something is on disk, ready or not.
    pub present: bool,
    pub bytes: u64,
    pub failed: bool,
    pub failure_key: String,
    /// Short reason it is not ready, when there is one.
    pub detail: Option<String>,
    pub mesh_depth_resolution: Option<usize>,
}

impl Status {
    pub fn label(&self) -> String {
        self.artifact.label()
    }
}

#[derive(Clone, Debug)]
pub struct Statuses {
    pub grids: Vec<Status>,
    pub meshes: Vec<Status>,
    pub palette: Status,
    pub mappings: Vec<Status>,
    pub mesh_depth: Vec<Status>,
}

impl Statuses {
    pub fn all(&self) -> Vec<&Status> {
        let mut all: Vec<&Status> = Vec::new();
        all.extend(&self.grids);
        all.extend(&self.meshes);
        all.push(&self.palette);
        all.extend(&self.mappings);
        all.extend(&self.mesh_depth);
        all
    }
    pub fn get(&self, artifact: &ArtifactRef) -> Option<&Status> {
        self.all()
            .into_iter()
            .find(|status| &status.artifact == artifact)
    }
    pub fn ready(&self, artifact: &ArtifactRef) -> bool {
        self.get(artifact).is_some_and(|status| status.ready)
    }
    pub fn usable(&self, artifact: &ArtifactRef) -> bool {
        self.get(artifact).is_some_and(|status| status.usable)
    }
    pub fn present(&self, artifact: &ArtifactRef) -> bool {
        self.get(artifact).is_some_and(|status| status.present)
    }
}

/// Failed-import keys for a dataset, read once. The record lives in
/// the game state directory (`<state>/data` datasets keep it in
/// `<state>`); a corrupt record fails closed, matching the GUI's
/// failure handling, without this read-only path rewriting it.
fn failed_keys(root: &Path) -> Option<BTreeSet<String>> {
    let state = if root.file_name().is_some_and(|name| name == "data") {
        root.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf())
    } else {
        root.to_path_buf()
    };
    let path = state.join("import-failures.json");
    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some(BTreeSet::new());
        }
        Err(_) => return None,
    };
    if !metadata.is_file() || metadata.len() > 1024 * 1024 {
        return None;
    }
    let doc = read_json_capped(&path, 1024 * 1024)?;
    if doc["version"].as_u64().unwrap_or(0) > 1 {
        return None;
    }
    // Flat orchestrator form, with the wrapped legacy form read
    // once; artifact keys normalised to the Rust form.
    let failures = doc["failures"].as_object().or_else(|| doc.as_object())?;
    Some(
        failures
            .keys()
            .map(|key| {
                if key == "map-artifact:palette:palette" {
                    "map-artifact:palette".to_owned()
                } else if let Some(rest) = key.strip_prefix("map-artifact:grids:") {
                    format!("map-artifact:grid:{rest}")
                } else {
                    key.clone()
                }
            })
            .collect(),
    )
}

fn status_from(
    artifact: ArtifactRef,
    verified: Verified,
    failures: &Option<BTreeSet<String>>,
) -> Status {
    let failure_key = artifact.failure_key();
    let failed = match failures {
        Some(keys) => {
            keys.contains(&failure_key)
                || (artifact.kind == ArtifactKind::MeshDepth
                    && keys.contains(&format!("map-artifact:mesh-depth:{}", artifact.id)))
        }
        None => true,
    };
    let ready = verified.verified && !failed;
    Status {
        artifact,
        ready,
        usable: ready,
        present: verified.present,
        bytes: verified.bytes,
        failed,
        failure_key,
        detail: if failed && verified.verified {
            Some("Failed Import".to_owned())
        } else {
            verified.detail
        },
        mesh_depth_resolution: verified.resolution,
    }
}

/// Verified statuses for every artifact of one game. Mesh Depth
/// statuses cover every mesh/grid pair that exists on disk, plus
/// the same-raster pair for each mesh so the UI can offer it.
#[cfg(test)]
static STATUS_VERIFICATIONS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

pub fn statuses_for(game: Game, root: &Path) -> Statuses {
    #[cfg(test)]
    STATUS_VERIFICATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let failures = failed_keys(root);
    let identity = root_identity(root);
    // Keep the manifests verification already parsed; mapping and
    // Mesh Depth cross-checks reuse them instead of re-reading and
    // re-parsing every artifact.json a second time per refresh.
    let mut grid_manifests: BTreeMap<String, Option<Manifest>> = BTreeMap::new();
    let grids: Vec<Status> = grid_options(game)
        .iter()
        .map(|option| {
            let artifact = ArtifactRef::grid(&option.id);
            let verified = verify_artifact_dir(&artifact.dir(root), &artifact, identity.as_ref());
            grid_manifests.insert(option.id.clone(), verified.manifest.clone());
            status_from(artifact, verified, &failures)
        })
        .collect();
    let mut mesh_manifests: BTreeMap<String, Option<Manifest>> = BTreeMap::new();
    let meshes: Vec<Status> = mesh_options(game)
        .iter()
        .map(|option| {
            let artifact = ArtifactRef::mesh(&option.id);
            let verified = verify_artifact_dir(&artifact.dir(root), &artifact, identity.as_ref());
            mesh_manifests.insert(option.id.clone(), verified.manifest.clone());
            status_from(artifact, verified, &failures)
        })
        .collect();
    let palette_artifact = ArtifactRef::palette();
    let palette_verified = verify_artifact_dir(
        &palette_artifact.dir(root),
        &palette_artifact,
        identity.as_ref(),
    );
    let palette_manifest = palette_verified.manifest.clone();
    let mut palette = status_from(palette_artifact, palette_verified, &failures);
    // The palette fingerprint is computed from its materials and
    // PNGs, not trusted from the manifest claim.
    let palette_dir = ArtifactRef::palette().dir(root);
    let palette_material_list = palette_materials(&palette_dir);
    let palette_ids = palette_material_list
        .as_ref()
        .and_then(|materials| material_ids(materials));
    let palette_fingerprint = palette_material_list
        .as_ref()
        .map(|materials| palette_fingerprint(materials, Some(&palette_dir)));
    if palette.ready
        && palette_manifest
            .as_ref()
            .and_then(|manifest| manifest.palette_fingerprint.as_deref())
            != palette_fingerprint.as_deref()
    {
        palette.ready = false;
        palette.usable = false;
        palette.detail = Some("Reimport Texture Palette".to_owned());
    }
    let mut mappings: Vec<Status> = mesh_options(game)
        .iter()
        .map(|option| {
            let artifact = ArtifactRef::mapping(&option.id);
            let dir = artifact.dir(root);
            let verified = verify_artifact_dir(&dir, &artifact, identity.as_ref());
            let manifest = verified.manifest.clone();
            let mut status = status_from(artifact, verified, &failures);
            if status.ready {
                // Geometry: the mapping is bound to one exact mesh.
                let index = read_json_capped(&dir.join("index.json"), 16 * 1024 * 1024);
                let mapping_signature = index
                    .as_ref()
                    .and_then(|index| index["geometry_signature"].as_str())
                    .map(str::to_owned)
                    .or_else(|| manifest.as_ref().and_then(|m| m.geometry_signature.clone()));
                let mapping_mesh_sha = index
                    .as_ref()
                    .and_then(|index| index["source_mesh_sha256"].as_str())
                    .map(str::to_owned)
                    .or_else(|| manifest.as_ref().and_then(|m| m.source_mesh_sha256.clone()));
                let mesh_ready = meshes
                    .iter()
                    .any(|mesh| mesh.artifact.id == option.id && mesh.ready);
                if mesh_ready {
                    let mesh_manifest = mesh_manifests.get(&option.id).cloned().flatten();
                    let mesh_signature = mesh_manifest.as_ref().and_then(|m| {
                        m.mesh_signature
                            .clone()
                            .or_else(|| m.geometry_signature.clone())
                    });
                    let mesh_sha = mesh_manifest.as_ref().and_then(|m| {
                        m.source_mesh_sha256
                            .clone()
                            .or_else(|| manifest_file_sha(m, "mesh3d/terrain.bin"))
                    });
                    let signature_mismatch = mapping_signature.is_none()
                        || mesh_signature.is_none()
                        || mapping_signature != mesh_signature;
                    let sha_mismatch = mapping_mesh_sha
                        .as_deref()
                        .is_none_or(|sha| !is_sha256(sha))
                        || mesh_sha.as_deref().is_none_or(|sha| !is_sha256(sha))
                        || mapping_mesh_sha != mesh_sha;
                    if signature_mismatch || sha_mismatch {
                        status.ready = false;
                        status.detail = Some("Texture Mapping Does Not Match Its Mesh".to_owned());
                    }
                }
                // Palette: the material id set the mapping was
                // sampled against must still match the palette.
                let recorded_ids: Vec<u64> = manifest
                    .as_ref()
                    .map(|m| m.material_type_ids.clone())
                    .filter(|ids| !ids.is_empty())
                    .or_else(|| {
                        index.as_ref().and_then(|index| {
                            index["material_type_ids"]
                                .as_array()
                                .map(|ids| ids.iter().filter_map(|id| id.as_u64()).collect())
                        })
                    })
                    .unwrap_or_default();
                let ids_mismatch = recorded_ids.is_empty()
                    || palette_ids.as_ref().is_none_or(|ids| {
                        material_fingerprint(ids) != material_fingerprint(&recorded_ids)
                    });
                let recorded_fingerprint = manifest
                    .as_ref()
                    .and_then(|m| m.palette_fingerprint.clone())
                    .or_else(|| {
                        index
                            .as_ref()
                            .and_then(|index| index["palette_fingerprint"].as_str())
                            .map(str::to_owned)
                    });
                let fingerprint_mismatch = recorded_fingerprint.is_none()
                    || palette_fingerprint.as_deref() != recorded_fingerprint.as_deref();
                if status.ready && palette.ready && (ids_mismatch || fingerprint_mismatch) {
                    status.ready = false;
                    status.detail = Some("Texture Mapping Does Not Match The Palette".to_owned());
                }
            }
            status.usable = mapping_offered(&option.id)
                && status.ready
                && palette.ready
                && meshes
                    .iter()
                    .any(|mesh| mesh.artifact.id == option.id && mesh.ready);
            if status.ready && !mapping_offered(&option.id) {
                // Retained but not usable or offered.
                status.detail = Some("Scanner Terrain Texture Mapping Is Not Available".to_owned());
            } else if status.ready && !status.usable && status.detail.is_none() {
                status.detail = Some(if !palette.ready {
                    "Texture Palette Is Not Imported".to_owned()
                } else {
                    "Terrain Mesh Is Not Imported".to_owned()
                });
            }
            status
        })
        .collect();
    // Mesh Depth pairs: every pair on disk, plus each mesh's
    // same-raster pair as the offerable default.
    let mut pairs: BTreeSet<(String, String)> = BTreeSet::new();
    for option in mesh_options(game) {
        if let Some(grid) = grid_id_for(&option.id) {
            pairs.insert((option.id.clone(), grid));
        }
    }
    let depth_root = artifacts_root(root).join("mesh-depth");
    if let Ok(entries) = std::fs::read_dir(&depth_root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((mesh, grid)) = name.split_once("--")
                && option(mesh).is_some()
                && is_grid_id(grid)
                && (game.capabilities().scanner_terrain
                    || option(mesh).is_some_and(|o| o.source == "full"))
            {
                pairs.insert((mesh.to_owned(), grid.to_owned()));
            }
        }
    }
    let mesh_depth: Vec<Status> = pairs
        .into_iter()
        .map(|(mesh_id, grid_id)| {
            let artifact = ArtifactRef::mesh_depth(&mesh_id, &grid_id);
            let verified = verify_artifact_dir(&artifact.dir(root), &artifact, identity.as_ref());
            let manifest = verified.manifest.clone();
            let mut status = status_from(artifact, verified, &failures);
            if status.ready
                && let Some(manifest) = &manifest
            {
                let mesh_sha = mesh_manifests
                    .get(&mesh_id)
                    .cloned()
                    .flatten()
                    .and_then(|m| manifest_file_sha(&m, "mesh3d/terrain.bin"));
                let grid_sha = grid_manifests
                    .get(&grid_id)
                    .cloned()
                    .flatten()
                    .and_then(|m| manifest_file_sha(&m, "depth-surface.bin"));
                // No signature comparison here: the sidecar
                // manifest's `mesh_signature` hashes the mesh
                // index and detail tiles, while the mesh
                // artifact's hashes `terrain.bin` only, so they
                // never match. The SHA-256 bindings below tie
                // the sidecar to its exact mesh and grid, and
                // `mesh_depth::discover` enforces the real
                // generator signature at shade time.
                let mesh_mismatch = manifest
                    .mesh_terrain_sha256
                    .as_deref()
                    .is_none_or(|sha| !is_sha256(sha))
                    || mesh_sha.as_deref().is_none_or(|sha| !is_sha256(sha))
                    || manifest.mesh_terrain_sha256 != mesh_sha;
                let grid_mismatch = manifest
                    .grid_depth_sha256
                    .as_deref()
                    .is_none_or(|sha| !is_sha256(sha))
                    || grid_sha.as_deref().is_none_or(|sha| !is_sha256(sha))
                    || manifest.grid_depth_sha256 != grid_sha;
                if mesh_mismatch || grid_mismatch {
                    status.ready = false;
                    status.detail = Some("Mesh Depth Does Not Match Its Mesh Or Grid".to_owned());
                }
            }
            status.usable = status.ready
                && meshes
                    .iter()
                    .any(|mesh| mesh.artifact.id == mesh_id && mesh.ready)
                && grids
                    .iter()
                    .any(|grid| grid.artifact.id == grid_id && grid.ready);
            status
        })
        .collect();
    for mapping in &mut mappings {
        if !mapping.ready {
            mapping.usable = false;
        }
    }
    Statuses {
        grids,
        meshes,
        palette,
        mappings,
        mesh_depth,
    }
}

// ---- UI status cache ----
//
// Full verification parses mesh/mapping indexes and hashes every
// palette PNG for its fingerprint. That is the right readiness
// check, but running it synchronously every second made Import
// Data hitch. The cache below keeps the verified result keyed by
// game and data root, checks only cheap file metadata (existence,
// size, modification time) at most four times a second, and
// re-verifies in the background when that stamp changes: import,
// delete and Failed Import changes all move a manifest,
// index or failure-record stamp. The first load for a game/root
// verifies synchronously so the panel never offers actions from
// unverified placeholder statuses.

type StatusStamp = Vec<(String, u64, u128, bool)>;

fn stamp_path(stamp: &mut StatusStamp, label: &str, path: &Path) {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            let modified = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            stamp.push((
                label.to_owned(),
                metadata.len(),
                modified,
                metadata.is_dir(),
            ));
        }
        Err(_) => stamp.push((label.to_owned(), 0, 0, false)),
    }
}

fn status_stamp(game: Game, root: &Path) -> StatusStamp {
    let mut stamp = Vec::new();
    let state = if root.file_name().is_some_and(|name| name == "data") {
        root.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| root.to_path_buf())
    } else {
        root.to_path_buf()
    };
    stamp_path(
        &mut stamp,
        "import-failures",
        &state.join("import-failures.json"),
    );
    let artifacts = artifacts_root(root);
    stamp_path(&mut stamp, "artifacts", &artifacts);
    fn artifact_stamp(stamp: &mut StatusStamp, root: &Path, artifact: &ArtifactRef) {
        let dir = artifact.dir(root);
        let prefix = format!("{}:{}", artifact.kind.as_str(), artifact.id);
        stamp_path(stamp, &prefix, &dir);
        stamp_path(
            stamp,
            &format!("{prefix}/artifact.json"),
            &dir.join("artifact.json"),
        );
        match artifact.kind {
            ArtifactKind::Grid => stamp_path(
                stamp,
                &format!("{prefix}/metadata.json"),
                &dir.join("metadata.json"),
            ),
            ArtifactKind::Mesh => {
                stamp_path(stamp, &format!("{prefix}/mesh3d"), &dir.join("mesh3d"));
                stamp_path(
                    stamp,
                    &format!("{prefix}/mesh3d/index.json"),
                    &dir.join("mesh3d/index.json"),
                );
                stamp_path(
                    stamp,
                    &format!("{prefix}/mesh3d/terrain.bin"),
                    &dir.join("mesh3d/terrain.bin"),
                );
            }
            ArtifactKind::Palette => stamp_path(
                stamp,
                &format!("{prefix}/index.json"),
                &dir.join("index.json"),
            ),
            ArtifactKind::Mapping => {
                stamp_path(
                    stamp,
                    &format!("{prefix}/index.json"),
                    &dir.join("index.json"),
                );
                stamp_path(
                    stamp,
                    &format!("{prefix}/material-sampling-index.json"),
                    &dir.join("material-sampling-index.json"),
                );
                stamp_path(stamp, &format!("{prefix}/tiles"), &dir.join("tiles"));
            }
            ArtifactKind::MeshDepth => stamp_path(
                stamp,
                &format!("{prefix}/manifest.json"),
                &dir.join("manifest.json"),
            ),
        }
    }
    for option in grid_options(game) {
        artifact_stamp(&mut stamp, root, &ArtifactRef::grid(&option.id));
    }
    for option in mesh_options(game) {
        artifact_stamp(&mut stamp, root, &ArtifactRef::mesh(&option.id));
        artifact_stamp(&mut stamp, root, &ArtifactRef::mapping(&option.id));
    }
    artifact_stamp(&mut stamp, root, &ArtifactRef::palette());
    let depth_root = artifacts.join("mesh-depth");
    stamp_path(&mut stamp, "mesh-depth", &depth_root);
    if let Ok(entries) = std::fs::read_dir(&depth_root) {
        let mut names: Vec<String> = entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        for name in names {
            if let Some((mesh, grid)) = name.split_once("--") {
                artifact_stamp(&mut stamp, root, &ArtifactRef::mesh_depth(mesh, grid));
            } else {
                stamp_path(
                    &mut stamp,
                    &format!("mesh-depth/{name}"),
                    &depth_root.join(&name),
                );
            }
        }
    }
    stamp
}

struct CachedStatuses {
    stamp: StatusStamp,
    checked_at: std::time::Instant,
    statuses: Arc<Statuses>,
    refreshing: bool,
}

fn status_cache() -> &'static Mutex<HashMap<(Game, PathBuf), CachedStatuses>> {
    static CACHE: OnceLock<Mutex<HashMap<(Game, PathBuf), CachedStatuses>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Verified statuses for UI rendering, plus whether a background
/// re-verification is in flight (callers request a repaint while
/// it is, so the refreshed statuses appear without interaction).
/// Authoritative callers that plan imports use `statuses_for`.
pub fn statuses_cached(game: Game, root: &Path) -> (Statuses, bool) {
    let key = (game, root.to_path_buf());
    {
        let cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.get(&key)
            && (entry.refreshing
                || entry.checked_at.elapsed() < std::time::Duration::from_millis(250))
        {
            return ((*entry.statuses).clone(), entry.refreshing);
        }
    }
    let stamp = status_stamp(game, root);
    let mut cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
    match cache.get_mut(&key) {
        Some(entry) if entry.stamp == stamp => {
            entry.checked_at = std::time::Instant::now();
            ((*entry.statuses).clone(), entry.refreshing)
        }
        Some(entry) => {
            if !entry.refreshing {
                entry.refreshing = true;
                let root = root.to_path_buf();
                std::thread::spawn(move || {
                    let statuses = statuses_for(game, &root);
                    let stamp = status_stamp(game, &root);
                    let mut cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
                    cache.insert(
                        (game, root),
                        CachedStatuses {
                            stamp,
                            checked_at: std::time::Instant::now(),
                            statuses: Arc::new(statuses),
                            refreshing: false,
                        },
                    );
                });
            }
            ((*entry.statuses).clone(), true)
        }
        None => {
            drop(cache);
            let statuses = statuses_for(game, root);
            let stamp = status_stamp(game, root);
            let mut cache = status_cache().lock().unwrap_or_else(|e| e.into_inner());
            let entry = cache.entry(key).or_insert_with(|| CachedStatuses {
                stamp,
                checked_at: std::time::Instant::now(),
                statuses: Arc::new(statuses),
                refreshing: false,
            });
            ((*entry.statuses).clone(), entry.refreshing)
        }
    }
}

/// Drop cached UI statuses for one game/root, forcing the next
/// render to verify synchronously. Used by explicit refresh.
pub fn invalidate_status_cache(game: Game, root: &Path) {
    status_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(game, root.to_path_buf()));
}

/// Ready grid and mesh ids from one verification snapshot, so
/// callers never verify every artifact twice for the two lists.
pub fn choices_from(statuses: &Statuses) -> (Vec<String>, Vec<String>) {
    (
        statuses
            .grids
            .iter()
            .filter(|status| status.ready)
            .map(|status| status.artifact.id.clone())
            .collect(),
        statuses
            .meshes
            .iter()
            .filter(|status| status.ready)
            .map(|status| status.artifact.id.clone())
            .collect(),
    )
}

pub fn available_grids(game: Game, root: &Path) -> Vec<String> {
    choices_from(&statuses_for(game, root)).0
}

pub fn available_meshes(game: Game, root: &Path) -> Vec<String> {
    choices_from(&statuses_for(game, root)).1
}

/// Mappings usable now: mapping, palette and mesh all ready.
pub fn available_mappings(game: Game, root: &Path) -> Vec<String> {
    statuses_for(game, root)
        .mappings
        .into_iter()
        .filter(|status| status.usable)
        .map(|status| status.artifact.id)
        .collect()
}

/// Default grid choice: the stored grid when available, else the
/// Full Terrain 1 m grid, else the first available Full Terrain
/// grid, else the first available grid.
pub fn default_grid(available: &[String], stored: Option<&str>) -> Option<String> {
    if let Some(stored) = stored
        && let Some(grid) = grid_id_for(stored)
        && available.contains(&grid)
    {
        return Some(grid);
    }
    if available.iter().any(|id| id == DEFAULT_GRID_ID) {
        return Some(DEFAULT_GRID_ID.to_owned());
    }
    available
        .iter()
        .find(|id| option(id).is_some_and(|o| o.source == "full"))
        .cloned()
        .or_else(|| available.first().cloned())
}

/// Default mesh choice, same preference order as grids.
pub fn default_mesh(available: &[String], stored: Option<&str>) -> Option<String> {
    if let Some(stored) = stored
        && available.iter().any(|id| id == stored)
    {
        return Some(stored.to_owned());
    }
    if available.iter().any(|id| id == DEFAULT_MESH_ID) {
        return Some(DEFAULT_MESH_ID.to_owned());
    }
    available
        .iter()
        .find(|id| option(id).is_some_and(|o| o.source == "full"))
        .cloned()
        .or_else(|| available.first().cloned())
}

// ---- Dependency planning ----

/// Artifacts that must exist before `artifact` can be used, whether
/// or not they are currently ready.
pub fn dependencies(artifact: &ArtifactRef) -> Vec<ArtifactRef> {
    match artifact.kind {
        ArtifactKind::Mapping => vec![ArtifactRef::mesh(&artifact.id), ArtifactRef::palette()],
        ArtifactKind::MeshDepth => vec![
            ArtifactRef::mesh(&artifact.id),
            ArtifactRef::grid(artifact.grid_id.as_deref().unwrap_or(DEFAULT_GRID_ID)),
        ],
        _ => Vec::new(),
    }
}

/// Missing prerequisites for a requested set, in import order
/// (grids, meshes, palette, mappings, Mesh Depth), excluding
/// anything already requested or ready.
pub fn prerequisites(requested: &[ArtifactRef], statuses: &Statuses) -> Vec<ArtifactRef> {
    let mut missing: Vec<ArtifactRef> = Vec::new();
    let mut queue: Vec<ArtifactRef> = requested.to_vec();
    let mut seen: BTreeSet<ArtifactRef> = requested.iter().cloned().collect();
    while let Some(artifact) = queue.pop() {
        for dependency in dependencies(&artifact) {
            if seen.insert(dependency.clone()) {
                if !statuses.ready(&dependency) {
                    missing.push(dependency.clone());
                }
                queue.push(dependency);
            }
        }
    }
    missing.sort_by_key(|artifact| artifact.kind);
    missing
}

/// Ready or present artifacts that depend on `artifact`, so delete
/// and reimport confirmations can name the consequences. Deleting
/// is surgical: dependents are retained but become unavailable or
/// stale, never silently deleted with their dependency.
pub fn dependents(artifact: &ArtifactRef, statuses: &Statuses) -> Vec<ArtifactRef> {
    statuses
        .all()
        .into_iter()
        .filter(|status| {
            status.present
                && &status.artifact != artifact
                && dependencies(&status.artifact).contains(artifact)
        })
        .map(|status| status.artifact.clone())
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct ImportPlan {
    /// Exactly what was asked for.
    pub requested: Vec<ArtifactRef>,
    /// Missing prerequisites imported automatically first.
    pub prerequisites: Vec<ArtifactRef>,
    /// Existing dependents regenerated after a reimport, when the
    /// user kept regeneration on.
    pub regenerate: Vec<ArtifactRef>,
    /// Dependents that become unavailable or stale if regeneration
    /// is off (or after a delete).
    pub affected: Vec<ArtifactRef>,
}

impl ImportPlan {
    /// Every artifact the importer is asked to build, in order.
    pub fn artifacts(&self) -> Vec<ArtifactRef> {
        let mut artifacts = self.prerequisites.clone();
        for artifact in self.requested.iter().chain(&self.regenerate) {
            if !artifacts.contains(artifact) {
                artifacts.push(artifact.clone());
            }
        }
        artifacts.sort_by_key(|artifact| artifact.kind);
        artifacts
    }
}

/// Plan an import or reimport. Mesh reimports regenerate existing
/// mappings and Mesh Depth sidecars by default; the same applies
/// to grid and palette reimports for their dependents. Turning
/// regeneration off lists those dependents as affected instead.
pub fn plan_import(
    requested: &[ArtifactRef],
    statuses: &Statuses,
    regenerate_dependents: bool,
) -> ImportPlan {
    // A Scanner Terrain mapping is never imported or regenerated, and is
    // not listed affected either: it is already unavailable.
    let requested: Vec<ArtifactRef> = requested
        .iter()
        .filter(|artifact| !is_mini2_mapping(artifact))
        .cloned()
        .collect();
    let requested = &requested[..];
    let mut regenerate: Vec<ArtifactRef> = Vec::new();
    let mut affected: Vec<ArtifactRef> = Vec::new();
    for artifact in requested {
        for dependent in dependents(artifact, statuses) {
            if is_mini2_mapping(&dependent) {
                continue;
            }
            if requested.contains(&dependent) {
                continue;
            }
            if regenerate_dependents {
                if !regenerate.contains(&dependent) {
                    regenerate.push(dependent);
                }
            } else if !affected.contains(&dependent) {
                affected.push(dependent);
            }
        }
    }
    // Regenerated dependents may themselves need prerequisites
    // (a regenerated mapping needs the palette).
    let mut with_regenerate = requested.to_vec();
    with_regenerate.extend(regenerate.iter().cloned());
    ImportPlan {
        requested: requested.to_vec(),
        prerequisites: prerequisites(&with_regenerate, statuses),
        regenerate,
        affected,
    }
}

/// Plan a surgical delete: only the named artifacts are removed;
/// dependents are listed as affected, not deleted.
pub fn plan_delete(requested: &[ArtifactRef], statuses: &Statuses) -> ImportPlan {
    let mut affected: Vec<ArtifactRef> = Vec::new();
    for artifact in requested {
        for dependent in dependents(artifact, statuses) {
            if !requested.contains(&dependent) && !affected.contains(&dependent) {
                affected.push(dependent);
            }
        }
    }
    ImportPlan {
        requested: requested.to_vec(),
        prerequisites: Vec::new(),
        regenerate: Vec::new(),
        affected,
    }
}

// ---- Composed views ----

fn link_tree(source_dir: &Path, destination_dir: &Path, prefix: &str) -> Result<u64, String> {
    let mut bytes = 0u64;
    for (relative, size) in collect_files(source_dir) {
        if relative == "artifact.json" {
            continue;
        }
        if size == u64::MAX {
            return Err(format!("{relative} is a symbolic link"));
        }
        if !prefix.is_empty() && !relative.starts_with(prefix) {
            continue;
        }
        link_or_copy(
            &source_dir.join(&relative),
            &destination_dir.join(&relative),
        )?;
        bytes = bytes.saturating_add(size);
    }
    Ok(bytes)
}

fn view_signature(
    root: &Path,
    grid: Option<&str>,
    mesh: Option<&str>,
    include_colours: bool,
    include_mesh_depth: bool,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    let push_manifest = |parts: &mut Vec<String>, artifact: &ArtifactRef| {
        let path = artifact.dir(root).join("artifact.json");
        let digest = std::fs::read(&path)
            .map(|bytes| sha256_hex(&bytes))
            .unwrap_or_default();
        parts.push(format!("{}:{digest}", artifact.key()));
    };
    if let Some(grid) = grid {
        push_manifest(&mut parts, &ArtifactRef::grid(grid));
    } else {
        // World metadata/biomes come from the core dataset. Hash
        // contents, not just sizes: a same-size replacement must
        // not reuse a composed view hardlinked to the old files.
        for name in ["metadata.json", "biomes.bin"] {
            let digest = std::fs::read(root.join(name))
                .map(|bytes| sha256_hex(&bytes))
                .unwrap_or_default();
            parts.push(format!("core:{name}:{digest}"));
        }
    }
    if let Some(mesh) = mesh {
        push_manifest(&mut parts, &ArtifactRef::mesh(mesh));
        if include_colours {
            push_manifest(&mut parts, &ArtifactRef::palette());
            push_manifest(&mut parts, &ArtifactRef::mapping(mesh));
        }
        if include_mesh_depth && let Some(grid) = grid {
            push_manifest(&mut parts, &ArtifactRef::mesh_depth(mesh, grid));
        }
    }
    sha256_hex(parts.join("\n").as_bytes())
}

/// Whether an existing composed view may be reused: manifest
/// identity/signature match, profile flags match, and the exact
/// expected file set (paths and sizes from `view.json`) is present
/// with no missing, resized, extra or symlinked files. Anything
/// else recomposes instead of reusing an incomplete view.
fn view_is_complete(
    target: &Path,
    signature: &str,
    grid: Option<&str>,
    mesh: Option<&str>,
    include_colours: bool,
    include_mesh_depth: bool,
) -> bool {
    let Some(existing) = read_json_capped(&target.join("view.json"), 16 * 1024 * 1024) else {
        return false;
    };
    if existing["version"].as_u64() != Some(1)
        || existing["signature"].as_str() != Some(signature)
        || existing["grid_id"].as_str() != grid
        || existing["mesh_id"].as_str() != mesh
    {
        return false;
    }
    let Some(profile) = read_json_capped(&target.join("profile.json"), 1024 * 1024) else {
        return false;
    };
    if profile["grid_id"].as_str() != grid
        || profile["mesh_id"].as_str() != mesh
        || profile["mesh_ready"].as_bool() != Some(mesh.is_some())
        || profile["textures_ready"].as_bool() != Some(include_colours)
        || profile["mesh_depth_ready"].as_bool() != Some(include_mesh_depth)
    {
        return false;
    }
    let Some(files) = existing["files"].as_array() else {
        return false;
    };
    let mut expected: Vec<(String, u64)> = Vec::with_capacity(files.len());
    for file in files {
        let (Some(path), Some(bytes)) = (file["path"].as_str(), file["bytes"].as_u64()) else {
            return false;
        };
        if path == "view.json" || !normal_relative(Path::new(path)) {
            return false;
        }
        expected.push((path.to_owned(), bytes));
    }
    expected.sort();
    if expected.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return false;
    }
    let actual: Vec<(String, u64)> = collect_files(target)
        .into_iter()
        .filter(|(path, _)| path != "view.json")
        .collect();
    actual == expected
}

/// Compose (or reuse) the runtime view for a grid/mesh pair under
/// `map-artifacts/views/<grid|none>--<mesh|none>`, hardlinking
/// artifact files with a copy fallback. The merged
/// `terrain-colours/` appears only when the palette and the mesh's
/// mapping are both ready; Mesh Depth only for the matching pair.
/// A synthetic `profile.json` records the pair. Selected artifacts
/// that are not ready are an error, never silently omitted.
pub fn compose_view(
    root: &Path,
    grid: Option<&str>,
    mesh: Option<&str>,
) -> Result<PathBuf, String> {
    // Verification is game-agnostic here: the catalogue superset
    // covers Scanner Terrain pairs a Below Zero status list would hide.
    let statuses = statuses_for(Game::Subnautica, root);
    compose_view_with_statuses(root, grid, mesh, &statuses)
}

/// Compose reusing a verification snapshot the caller already
/// paid for, instead of verifying every artifact again.
pub fn compose_view_with_statuses(
    root: &Path,
    grid: Option<&str>,
    mesh: Option<&str>,
    statuses: &Statuses,
) -> Result<PathBuf, String> {
    let _compose_guard = COMPOSE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let grid_id = grid
        .map(|id| grid_id_for(id).ok_or_else(|| "Unknown Terrain Grid".to_owned()))
        .transpose()?;
    if let Some(mesh) = mesh
        && option(mesh).is_none()
    {
        return Err("Unknown Terrain Mesh".into());
    }
    if let Some(grid) = &grid_id
        && !statuses.ready(&ArtifactRef::grid(grid))
    {
        return Err(format!(
            "{} Is Not Imported",
            ArtifactRef::grid(grid).label()
        ));
    }
    if let Some(mesh) = mesh
        && !statuses.ready(&ArtifactRef::mesh(mesh))
    {
        return Err(format!(
            "{} Is Not Imported",
            ArtifactRef::mesh(mesh).label()
        ));
    }
    let include_colours = mesh.is_some_and(|mesh| {
        mapping_offered(mesh)
            && statuses.ready(&ArtifactRef::palette())
            && statuses.usable(&ArtifactRef::mapping(mesh))
    });
    let include_mesh_depth = match (&grid_id, mesh) {
        (Some(grid), Some(mesh)) => statuses.usable(&ArtifactRef::mesh_depth(mesh, grid)),
        _ => false,
    };
    let target = view_dir(root, grid_id.as_deref(), mesh);
    let signature = view_signature(
        root,
        grid_id.as_deref(),
        mesh,
        include_colours,
        include_mesh_depth,
    );
    if view_is_complete(
        &target,
        &signature,
        grid_id.as_deref(),
        mesh,
        include_colours,
        include_mesh_depth,
    ) {
        return Ok(target);
    }
    let views = artifacts_root(root).join("views");
    std::fs::create_dir_all(&views).map_err(|error| format!("{}: {error}", views.display()))?;
    let stage = unique_sibling(&views, ".view-staging");
    let build = |stage: &Path| -> Result<u64, String> {
        std::fs::create_dir_all(stage).map_err(|error| format!("{}: {error}", stage.display()))?;
        let mut bytes = 0u64;
        if let Some(grid) = &grid_id {
            let dir = ArtifactRef::grid(grid).dir(root);
            for name in GRID_FILES {
                link_or_copy(&dir.join(name), &stage.join(name))?;
                bytes = bytes.saturating_add(file_size(&dir.join(name)).unwrap_or(0));
            }
        } else {
            for name in ["metadata.json", "biomes.bin"] {
                let source = root.join(name);
                if source.is_file() {
                    link_or_copy(&source, &stage.join(name))?;
                    bytes = bytes.saturating_add(file_size(&source).unwrap_or(0));
                }
            }
        }
        if let Some(mesh) = mesh {
            bytes = bytes.saturating_add(link_tree(
                &ArtifactRef::mesh(mesh).dir(root),
                stage,
                "mesh3d/",
            )?);
            if include_colours {
                // Palette materials and PNGs, mapping bindings and
                // index geometry, merged into one terrain-colours.
                let palette_dir = ArtifactRef::palette().dir(root);
                let mapping_dir = ArtifactRef::mapping(mesh).dir(root);
                let materials = palette_materials(&palette_dir)
                    .ok_or("Texture Palette Materials Are Missing")?;
                let mut pngs = BTreeSet::new();
                for material in &materials {
                    for key in ["main", "side", "cap"] {
                        if let Some(name) = material_texture(material, key) {
                            pngs.insert(name);
                        }
                    }
                }
                for name in &pngs {
                    if !valid_palette_texture_name(name) {
                        return Err(format!("Texture Palette Image Is Invalid: {name}"));
                    }
                    let source = palette_dir.join(name);
                    link_or_copy(&source, &stage.join("terrain-colours").join(name))?;
                    bytes = bytes.saturating_add(file_size(&source).unwrap_or(0));
                }
                // Mapping bindings/sampling/tiles land in the
                // view's terrain-colours beside the palette PNGs.
                for (relative, size) in collect_files(&mapping_dir) {
                    if relative == "artifact.json" || relative == "index.json" {
                        continue;
                    }
                    if size == u64::MAX {
                        return Err(format!("{relative} is a symbolic link"));
                    }
                    link_or_copy(
                        &mapping_dir.join(&relative),
                        &stage.join("terrain-colours").join(&relative),
                    )?;
                    bytes = bytes.saturating_add(size);
                }
                // The mapping index carries geometry only; merge in
                // the palette materials for the runtime loader.
                let mut index = read_json_capped(&mapping_dir.join("index.json"), 16 * 1024 * 1024)
                    .ok_or("Texture Mapping Index Is Missing")?;
                index["materials"] = serde_json::json!(materials);
                index["palette_fingerprint"] =
                    serde_json::json!(palette_fingerprint(&materials, Some(&palette_dir)));
                index["material_type_ids"] =
                    serde_json::json!(material_ids(&materials).unwrap_or_default());
                write_json(&stage.join("terrain-colours/index.json"), &index)?;
            }
            if include_mesh_depth && let Some(grid) = &grid_id {
                let depth_dir = ArtifactRef::mesh_depth(mesh, grid).dir(root);
                for (relative, size) in collect_files(&depth_dir) {
                    if relative == "artifact.json" {
                        continue;
                    }
                    if size == u64::MAX {
                        return Err(format!("{relative} is a symbolic link"));
                    }
                    link_or_copy(
                        &depth_dir.join(&relative),
                        &stage.join("mesh-depth").join(&relative),
                    )?;
                    bytes = bytes.saturating_add(size);
                }
            }
        }
        let mesh_option = mesh.and_then(option);
        let grid_option = grid_id.as_deref().and_then(option);
        let label = mesh_option
            .map(|o| o.label.clone())
            .or_else(|| grid_option.map(|o| o.label.clone()))
            .unwrap_or_else(|| "No Map".to_owned());
        let profile = serde_json::json!({
            "id": format!(
                "{}--{}",
                grid_id.as_deref().unwrap_or("none"),
                mesh.unwrap_or("none")
            ),
            "label": label,
            "source": mesh_option
                .map(|o| o.source.clone())
                .or_else(|| grid_option.map(|o| o.source.clone())),
            "cell_metres": mesh_option
                .map(|o| o.cell_metres)
                .or_else(|| grid_option.map(|o| 4096.0 / o.raster_resolution as f64)),
            "raster_resolution": grid_option
                .map(|o| o.raster_resolution)
                .or_else(|| mesh_option.map(|o| o.raster_resolution)),
            "grid_id": grid_id,
            "mesh_id": mesh,
            "mesh_ready": mesh.is_some(),
            "textures_ready": include_colours,
            "mesh_depth_ready": include_mesh_depth,
            "bytes": bytes,
        });
        write_json(&stage.join("profile.json"), &profile)?;
        Ok(bytes)
    };
    let result = build(&stage).and_then(|_| {
        // Record the exact expected file set for reuse checks.
        let files: Vec<serde_json::Value> = collect_files(&stage)
            .into_iter()
            .map(|(path, bytes)| {
                if bytes == u64::MAX {
                    Err(format!("{path} is a symbolic link"))
                } else {
                    Ok(serde_json::json!({"path": path, "bytes": bytes}))
                }
            })
            .collect::<Result<_, _>>()?;
        write_json(
            &stage.join("view.json"),
            &serde_json::json!({
                "version": 1,
                "grid_id": grid_id,
                "mesh_id": mesh,
                "signature": signature,
                "files": files,
            }),
        )?;
        activate_dir(&stage, &target)?;
        Ok(target.clone())
    });
    if result.is_err() {
        let _ = remove_path(&stage);
    }
    result
}

/// Publish a generated Mesh Depth sidecar into its artifact folder.
/// `generated` is the composed view root (or the sidecar folder
/// itself) the generator wrote `mesh-depth/` into.
pub fn publish_mesh_depth(
    root: &Path,
    mesh_id: &str,
    grid_id: &str,
    generated: &Path,
) -> Result<PathBuf, String> {
    let _compose_guard = COMPOSE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let artifact = ArtifactRef::mesh_depth(mesh_id, grid_id);
    if !artifact.is_valid() {
        return Err("Unknown Mesh Depth Pair".to_owned());
    }
    let source = if generated.join("mesh-depth/manifest.json").is_file() {
        generated.join("mesh-depth")
    } else {
        generated.to_path_buf()
    };
    let base = artifacts_root(root).join("mesh-depth");
    std::fs::create_dir_all(&base).map_err(|error| format!("{}: {error}", base.display()))?;
    let stage = unique_sibling(&base, ".mesh-depth-staging");
    let result = (|| -> Result<PathBuf, String> {
        std::fs::create_dir_all(&stage).map_err(|error| format!("{}: {error}", stage.display()))?;
        for (relative, size) in collect_files(&source) {
            if relative == "artifact.json" {
                continue;
            }
            if size == u64::MAX {
                return Err(format!("{relative} is a symbolic link"));
            }
            link_or_copy(&source.join(&relative), &stage.join(&relative))?;
        }
        let verified = verify_mesh_depth(&stage);
        if !verified.verified {
            return Err(verified
                .detail
                .unwrap_or_else(|| "Mesh Depth Sidecar Is Invalid".to_owned()));
        }
        let mesh_sha = read_manifest(&ArtifactRef::mesh(mesh_id).dir(root))
            .and_then(|m| manifest_file_sha(&m, "mesh3d/terrain.bin"))
            .filter(|sha| is_sha256(sha))
            .ok_or_else(|| "Mesh Depth Requires The Published Terrain Mesh".to_owned())?;
        let grid_sha = read_manifest(&ArtifactRef::grid(grid_id).dir(root))
            .and_then(|m| manifest_file_sha(&m, "depth-surface.bin"))
            .filter(|sha| is_sha256(sha))
            .ok_or_else(|| "Mesh Depth Requires The Published Terrain Grid".to_owned())?;
        let identity =
            root_identity(root).ok_or("Mesh Depth Requires An Imported Dataset Manifest")?;
        refresh_artifact_manifest(
            &stage,
            &artifact,
            &serde_json::json!({
                "mesh_depth_resolution": verified.resolution,
                "mesh_terrain_sha256": mesh_sha,
                "grid_depth_sha256": grid_sha,
                "game_id": identity.game_id,
                "source_fingerprint": identity.source_fingerprint,
            }),
        )?;
        let target = artifact.dir(root);
        activate_dir(&stage, &target)?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&stage);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "atlas-map-artifacts-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn sparse(path: &Path, size: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::File::create(path).unwrap();
        file.set_len(size).unwrap();
    }

    /// Legacy mini2-4m profile folder: grid rasters, mesh, merged
    /// terrain-colours and a Mesh Depth sidecar.
    fn write_profile_files(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("metadata.json"),
            r#"{"width":1024,"height":1024,"world_size":4096.0,"origin":[0,0,0],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}}"#,
        )
        .unwrap();
        let pixels = 1024u64 * 1024;
        sparse(&dir.join("biomes.bin"), pixels);
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            sparse(&dir.join(name), pixels * 4);
        }
        sparse(&dir.join("cave-interval-offsets.bin"), (pixels + 1) * 4);
        sparse(&dir.join("cave-intervals.bin"), 16);
        sparse(&dir.join("small-cave-groups.bin"), 2);
        sparse(&dir.join("small-cave-surface-groups.bin"), pixels);
        // Overview mesh: 3 vertices, 3 indices.
        let mut mesh = vec![0u8; 40 + 3 * 24 + 3 * 4];
        mesh[..8].copy_from_slice(b"ATLAS3D1");
        mesh[8..12].copy_from_slice(&3u32.to_le_bytes());
        mesh[12..16].copy_from_slice(&3u32.to_le_bytes());
        std::fs::create_dir_all(dir.join("mesh3d/tiles")).unwrap();
        std::fs::write(dir.join("mesh3d/terrain.bin"), &mesh).unwrap();
        std::fs::write(dir.join("mesh3d/tiles/a.bin"), &mesh).unwrap();
        std::fs::write(
            dir.join("mesh3d/index.json"),
            r#"{"version":1,"tiles":[{"key":"a","file":"tiles/a.bin","vertices":3,"indices":3,"bounds":[0,0,0,1,1,1],"cell_metres":4.0}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("terrain-colours/tiles")).unwrap();
        std::fs::write(dir.join("terrain-colours/albedo.png"), b"png").unwrap();
        std::fs::write(dir.join("terrain-colours/vertex-types.bin"), [1u8, 1, 1]).unwrap();
        std::fs::write(dir.join("terrain-colours/tiles/types.bin"), [1u8, 1, 1]).unwrap();
        std::fs::write(
            dir.join("terrain-colours/material-sampling.json"),
            r#"{"version":1}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("terrain-colours/material-sampling-index.json"),
            r#"{"version":1,"tiles":[{"key":"a","file":"tiles/types.bin","report":{"vertex_count":3,"index_count":3,"geometry_signature":"6375acc15fb92f3e"}}]}"#,
        )
        .unwrap();
        std::fs::write(
            dir.join("terrain-colours/index.json"),
            r#"{"version":1,"vertex_count":3,"index_count":3,"geometry_signature":"6375acc15fb92f3e","source_mesh_sha256":"420a9d801990bb815e7b9e351a50f33d0992449acea2082aa3a9c5d53aed7d34","materials":[{"type":1,"main":"albedo.png"}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("mesh-depth")).unwrap();
        std::fs::write(dir.join("mesh-depth/strip-0.bin"), b"strip").unwrap();
        std::fs::write(
            dir.join("mesh-depth/manifest.json"),
            r#"{"version":1,"resolution":16,"strip_rows":16,"strips":[{"file":"strip-0.bin","rows":16,"bytes":5}],"compressed_bytes":5}"#,
        )
        .unwrap();
    }

    /// Direct v2 artifact folders for mini2-4m: grid, mesh,
    /// palette, mapping and Mesh Depth, no legacy profile.
    fn write_artifacts(root: &Path) {
        let staging = root.join("staging-profile");
        write_profile_files(&staging);
        fn copy_tree(from: &Path, to: &Path) {
            std::fs::create_dir_all(to).unwrap();
            for entry in std::fs::read_dir(from).unwrap() {
                let entry = entry.unwrap();
                let target = to.join(entry.file_name());
                if entry.path().is_dir() {
                    copy_tree(&entry.path(), &target);
                } else {
                    std::fs::copy(entry.path(), target).unwrap();
                }
            }
        }
        let grid = ArtifactRef::grid("mini2-4m").dir(root);
        std::fs::create_dir_all(&grid).unwrap();
        for entry in std::fs::read_dir(&staging).unwrap() {
            let entry = entry.unwrap();
            if entry.path().is_file() {
                std::fs::copy(entry.path(), grid.join(entry.file_name())).unwrap();
            }
        }
        copy_tree(
            &staging.join("mesh3d"),
            &ArtifactRef::mesh("mini2-4m").dir(root).join("mesh3d"),
        );
        let palette = ArtifactRef::palette().dir(root);
        std::fs::create_dir_all(&palette).unwrap();
        std::fs::copy(
            staging.join("terrain-colours/albedo.png"),
            palette.join("albedo.png"),
        )
        .unwrap();
        std::fs::write(
            palette.join("index.json"),
            r#"{"version":1,"materials":[{"type":1,"main":"albedo.png"}]}"#,
        )
        .unwrap();
        copy_tree(
            &staging.join("terrain-colours"),
            &ArtifactRef::mapping("mini2-4m").dir(root),
        );
        copy_tree(
            &staging.join("mesh-depth"),
            &ArtifactRef::mesh_depth("mini2-4m", "mini2-4m").dir(root),
        );
        let _ = std::fs::remove_dir_all(staging);
        // Required artifact manifests carrying the dataset identity.
        std::fs::write(
            root.join("manifest.json"),
            r#"{"format_version":2,"game_id":"subnautica","source_fingerprint":"fp"}"#,
        )
        .unwrap();
        let identity = serde_json::json!({
            "game_id": "subnautica",
            "source_fingerprint": "fp",
        });
        for artifact in [
            ArtifactRef::grid("mini2-4m"),
            ArtifactRef::mesh("mini2-4m"),
            ArtifactRef::palette(),
            ArtifactRef::mapping("mini2-4m"),
        ] {
            refresh_artifact_manifest(&artifact.dir(root), &artifact, &identity).unwrap();
        }
        let mesh_manifest = read_manifest(&ArtifactRef::mesh("mini2-4m").dir(root)).unwrap();
        let depth = ArtifactRef::mesh_depth("mini2-4m", "mini2-4m");
        let depth_manifest_path = depth.dir(root).join("manifest.json");
        let mut depth_manifest = read_json_capped(&depth_manifest_path, 1024 * 1024).unwrap();
        // Generator-domain signature (mesh index + detail tiles):
        // deliberately distinct from the mesh artifact's
        // terrain.bin-only signature, as in real imports.
        depth_manifest["mesh_signature"] = serde_json::json!("0123456789abcdef");
        assert_ne!(
            depth_manifest["mesh_signature"].as_str(),
            mesh_manifest.mesh_signature.as_deref()
        );
        write_json(&depth_manifest_path, &depth_manifest).unwrap();
        let grid_manifest = read_manifest(&ArtifactRef::grid("mini2-4m").dir(root)).unwrap();
        refresh_artifact_manifest(
            &depth.dir(root),
            &depth,
            &serde_json::json!({
                "game_id": "subnautica",
                "source_fingerprint": "fp",
                "mesh_terrain_sha256": manifest_file_sha(&mesh_manifest, "mesh3d/terrain.bin"),
                "grid_depth_sha256": manifest_file_sha(&grid_manifest, "depth-surface.bin"),
            }),
        )
        .unwrap();
    }

    #[test]
    fn catalogue_labels_and_below_zero_has_no_mini2() {
        assert_eq!(mesh_options(Game::Subnautica).len(), 9);
        assert_eq!(grid_options(Game::Subnautica).len(), 6);
        let bz_meshes = mesh_options(Game::BelowZero);
        assert_eq!(bz_meshes.len(), 6);
        assert!(bz_meshes.iter().all(|o| o.source == "full"));
        assert_eq!(grid_options(Game::BelowZero).len(), 3);
        let full = option("full-1m").unwrap();
        assert_eq!(full.label, "Full Terrain – 1 m");
        assert_eq!(source_label(full), "Full Terrain");
        assert_eq!(detail_label(option("full-half").unwrap()), "1/2 m");
        assert_eq!(raster_label(full), "4096 × 4096");
        let mini2 = option("mini2-2m").unwrap();
        assert_eq!(mini2.label, "Scanner Terrain – 2 m");
        assert_eq!(source_label(mini2), "Scanner Terrain");
        assert_eq!(grid_id_for("full-quarter").as_deref(), Some("full-1m"));
        assert_eq!(grid_id_for("mini2-1m").as_deref(), Some("mini2-1m"));
        assert_eq!(grid_id_for("nope"), None);
        assert_eq!(
            fresh_default_artifacts(Game::BelowZero),
            vec![
                ArtifactRef::grid("full-1m"),
                ArtifactRef::mesh("full-1m"),
                ArtifactRef::palette(),
                ArtifactRef::mapping("full-1m"),
            ]
        );
    }

    #[test]
    fn sha256_and_material_fingerprint_are_stable() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            material_fingerprint(&[3, 1, 3]),
            material_fingerprint(&[1, 3])
        );
        assert_ne!(material_fingerprint(&[1]), material_fingerprint(&[2]));
    }

    #[test]
    fn palette_fingerprint_cross_language_fixture() {
        // Same fixture and hash as the Python test.
        let materials: Vec<serde_json::Value> = serde_json::from_str(
            r#"[{"type":7,"main":"café-🧪.png","color":[1e-07,1.0,-0.0,0.30000000000000004,0.23000000417232513],"nested":{"b":null,"a":[true,123456789012345]}},{"type":3,"cap":{"texture":"x.png","scale":2.5}}]"#,
        )
        .unwrap();
        assert_eq!(
            palette_fingerprint(&materials, None),
            "b11224ba827c6cd08add325c9e2ed033ff5f1b782f40417b1bc95251fa69c4dc"
        );
    }

    #[test]
    fn cached_statuses_reuse_verification_until_metadata_changes() {
        let root = temp_root("status-cache");
        let (first, refreshing) = statuses_cached(Game::Subnautica, &root);
        assert!(!refreshing);
        assert!(!first.palette.failed);
        // Unchanged metadata: served from cache, no re-verification
        // scheduled, however often the UI asks.
        for _ in 0..20 {
            let (cached, refreshing) = statuses_cached(Game::Subnautica, &root);
            assert!(!refreshing);
            assert_eq!(cached.palette.failed, first.palette.failed);
            assert_eq!(cached.grids.len(), first.grids.len());
        }
        // A Failed Import record change moves the stamp; the next
        // check past the throttle re-verifies in the background and
        // the refreshed statuses replace the stale ones.
        std::fs::write(
            root.join("import-failures.json"),
            r#"{"map-artifact:palette":{"message":"boom","failed_at_unix":1}}"#,
        )
        .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let (statuses, refreshing) = statuses_cached(Game::Subnautica, &root);
            if statuses.palette.failed && !refreshing {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "background refresh did not publish updated statuses"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        invalidate_status_cache(Game::Subnautica, &root);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn palette_texture_names_are_single_components() {
        assert!(valid_palette_texture_name("sand.png"));
        for invalid in [
            "sub/sand.png",
            "../sand.png",
            "..\\sand.png",
            "/sand.png",
            "C:sand.png",
            "sand.jpg",
            ".png",
            "",
        ] {
            // ".png" is a single Normal component on unix; only
            // assert the traversal/subpath cases universally.
            if invalid != ".png" {
                assert!(!valid_palette_texture_name(invalid), "{invalid}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn link_or_copy_never_follows_symlinks() {
        let root = temp_root("link-or-copy");
        let source = root.join("source.bin");
        std::fs::write(&source, b"data").unwrap();
        // Broken-symlink destination: replaced, not written through.
        let outside = root.join("outside.bin");
        let destination = root.join("dest.bin");
        std::os::unix::fs::symlink(&outside, &destination).unwrap();
        link_or_copy(&source, &destination).unwrap();
        assert!(!destination.is_symlink());
        assert_eq!(std::fs::read(&destination).unwrap(), b"data");
        assert!(!outside.exists(), "copy wrote through the broken link");
        // Symlinked source: rejected, not followed.
        let linked = root.join("linked.bin");
        std::os::unix::fs::symlink(&source, &linked).unwrap();
        assert!(link_or_copy(&linked, &root.join("other.bin")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn compose_view_excludes_mini2_colours_and_keeps_mesh_depth() {
        let root = temp_root("compose");
        write_artifacts(&root);
        let view = compose_view(&root, Some("mini2-4m"), Some("mini2-4m")).unwrap();
        assert!(view.ends_with("views/mini2-4m--mini2-4m"));
        assert!(view.join("depth-surface.bin").is_file());
        assert!(view.join("mesh3d/terrain.bin").is_file());
        assert!(view.join("mesh-depth/manifest.json").is_file());
        // Scanner Terrain mapping never composes colours into the view.
        assert!(!view.join("terrain-colours").exists());
        let profile = read_json_capped(&view.join("profile.json"), 1024 * 1024).unwrap();
        assert_eq!(profile["grid_id"], "mini2-4m");
        assert_eq!(profile["mesh_id"], "mini2-4m");
        assert_eq!(profile["source"], "mini2");
        assert_eq!(profile["textures_ready"], false);
        assert_eq!(profile["mesh_depth_ready"], true);
        assert!(
            statuses_for(Game::Subnautica, &root)
                .usable(&ArtifactRef::mesh_depth("mini2-4m", "mini2-4m")),
            "sidecar with a generator-domain signature is usable"
        );
        // Reuse: same view, no rebuild error.
        assert_eq!(
            compose_view(&root, Some("mini2-4m"), Some("mini2-4m")).unwrap(),
            view
        );
        // Grid alone: no mesh, colours or Mesh Depth.
        let grid_only = compose_view(&root, Some("mini2-4m"), None).unwrap();
        assert!(grid_only.join("depth-surface.bin").is_file());
        assert!(!grid_only.join("mesh3d").exists());
        assert!(!grid_only.join("terrain-colours").exists());
        assert!(!grid_only.join("mesh-depth").exists());
        // Missing artifacts are errors, not silent omissions.
        assert!(compose_view(&root, Some("full-1m"), None).is_err());
        assert!(compose_view(&root, None, Some("full-1m")).is_err());
        assert!(compose_view(&root, Some("../../escape"), None).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn incomplete_composed_view_recomposes_instead_of_reusing() {
        let root = temp_root("compose-incomplete");
        write_artifacts(&root);
        let view = compose_view(&root, Some("mini2-4m"), Some("mini2-4m")).unwrap();
        // Delete a non-headline grid file and add a stray file:
        // signature still matches, but reuse must not happen.
        std::fs::remove_file(view.join("biomes.bin")).unwrap();
        std::fs::write(view.join("stray.bin"), b"stray").unwrap();
        let recomposed = compose_view(&root, Some("mini2-4m"), Some("mini2-4m")).unwrap();
        assert_eq!(recomposed, view);
        assert!(view.join("biomes.bin").is_file(), "missing file restored");
        assert!(!view.join("stray.bin").exists(), "stray file removed");
        // Replace a mesh tile with a wrong-size file (remove first:
        // view files are hardlinks, writing through would edit the
        // source artifact): size mismatch also recomposes.
        std::fs::remove_file(view.join("mesh3d/tiles/a.bin")).unwrap();
        std::fs::write(view.join("mesh3d/tiles/a.bin"), b"tiny").unwrap();
        compose_view(&root, Some("mini2-4m"), Some("mini2-4m")).unwrap();
        assert!(
            std::fs::metadata(view.join("mesh3d/tiles/a.bin"))
                .unwrap()
                .len()
                > 4
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn no_grid_view_signature_hashes_core_contents() {
        let root = temp_root("view-signature");
        std::fs::write(root.join("metadata.json"), b"{\"a\":1}").unwrap();
        std::fs::write(root.join("biomes.bin"), [1u8, 2, 3, 4]).unwrap();
        let first = view_signature(&root, None, None, false, false);
        std::fs::write(root.join("metadata.json"), b"{\"a\":2}").unwrap();
        assert_ne!(first, view_signature(&root, None, None, false, false));
        let second = view_signature(&root, None, None, false, false);
        std::fs::write(root.join("biomes.bin"), [4u8, 3, 2, 1]).unwrap();
        assert_ne!(second, view_signature(&root, None, None, false, false));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn status_verifies_files_not_manifest_claims() {
        let root = temp_root("verify");
        write_artifacts(&root);
        // Truncate a grid raster: readiness must fall.
        let grid = ArtifactRef::grid("mini2-4m").dir(&root);
        sparse(&grid.join("depth-surface.bin"), 12);
        let statuses = statuses_for(Game::Subnautica, &root);
        let grid_status = statuses.get(&ArtifactRef::grid("mini2-4m")).unwrap();
        assert!(!grid_status.ready);
        assert!(grid_status.present);
        // A failed-import record gates a verified artifact.
        std::fs::write(
            root.join("import-failures.json"),
            r#"{"map-artifact:mesh:mini2-4m":{"message":"boom","failed_at_unix":1}}"#,
        )
        .unwrap();
        let statuses = statuses_for(Game::Subnautica, &root);
        let mesh_status = statuses.get(&ArtifactRef::mesh("mini2-4m")).unwrap();
        assert!(mesh_status.failed);
        assert!(!mesh_status.ready);
        assert_eq!(mesh_status.failure_key, "map-artifact:mesh:mini2-4m");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn artifact_manifest_is_required_and_identity_checked() {
        let root = temp_root("manifest-identity");
        write_artifacts(&root);
        let mesh = ArtifactRef::mesh("mini2-4m");
        assert!(statuses_for(Game::Subnautica, &root).ready(&mesh));
        // Missing manifest: present but never ready.
        std::fs::remove_file(mesh.dir(&root).join("artifact.json")).unwrap();
        let status = statuses_for(Game::Subnautica, &root);
        let mesh_status = status.get(&mesh).unwrap();
        assert!(mesh_status.present && !mesh_status.ready);
        // Wrong game/source identity: also never ready.
        write_artifacts(&root);
        let manifest_path = mesh.dir(&root).join("artifact.json");
        let mut doc = read_json_capped(&manifest_path, 1024 * 1024).unwrap();
        doc["game_id"] = serde_json::json!("below-zero");
        write_json(&manifest_path, &doc).unwrap();
        assert!(!statuses_for(Game::Subnautica, &root).ready(&mesh));
        doc["game_id"] = serde_json::json!("subnautica");
        doc["source_fingerprint"] = serde_json::json!("other-game-build");
        write_json(&manifest_path, &doc).unwrap();
        assert!(!statuses_for(Game::Subnautica, &root).ready(&mesh));
        // Empty file list is invalid even with matching identity.
        doc["source_fingerprint"] = serde_json::json!("fp");
        doc["files"] = serde_json::json!([]);
        doc["bytes"] = serde_json::json!(0);
        write_json(&manifest_path, &doc).unwrap();
        assert!(!statuses_for(Game::Subnautica, &root).ready(&mesh));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn mesh_depth_sha_bindings_gate_readiness() {
        for key in ["mesh_terrain_sha256", "grid_depth_sha256"] {
            let root = temp_root("mesh-depth-sha");
            write_artifacts(&root);
            let depth = ArtifactRef::mesh_depth("mini2-4m", "mini2-4m");
            assert!(statuses_for(Game::Subnautica, &root).usable(&depth));
            let manifest_path = depth.dir(&root).join("artifact.json");
            let mut doc = read_json_capped(&manifest_path, 1024 * 1024).unwrap();
            doc[key] = serde_json::json!("0".repeat(64));
            write_json(&manifest_path, &doc).unwrap();
            let statuses = statuses_for(Game::Subnautica, &root);
            assert!(!statuses.ready(&depth), "tampered {key} stays ready");
            assert!(!statuses.usable(&depth), "tampered {key} stays usable");
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[test]
    fn planning_names_prerequisites_and_dependents() {
        let root = temp_root("plan");
        write_artifacts(&root);
        let statuses = statuses_for(Game::Subnautica, &root);
        // Mesh reimport regenerates Mesh Depth, never the
        // retained Scanner Terrain mapping.
        let plan = plan_import(&[ArtifactRef::mesh("mini2-4m")], &statuses, true);
        assert!(plan.prerequisites.is_empty());
        assert!(!plan.regenerate.contains(&ArtifactRef::mapping("mini2-4m")));
        assert!(
            plan.regenerate
                .contains(&ArtifactRef::mesh_depth("mini2-4m", "mini2-4m"))
        );
        // Without regeneration Mesh Depth is affected; the
        // Scanner Terrain mapping is already unavailable, so unlisted.
        let plan = plan_import(&[ArtifactRef::mesh("mini2-4m")], &statuses, false);
        assert!(plan.regenerate.is_empty());
        assert_eq!(
            plan.affected,
            vec![ArtifactRef::mesh_depth("mini2-4m", "mini2-4m")]
        );
        // Requesting a Scanner Terrain mapping import plans nothing.
        let plan = plan_import(&[ArtifactRef::mapping("mini2-4m")], &statuses, true);
        assert!(plan.artifacts().is_empty());
        let spec = spec_json("import", &[ArtifactRef::mapping("mini2-4m")], true);
        assert_eq!(spec["artifacts"].as_array().unwrap().len(), 0);
        // Deleting it stays possible.
        let spec = spec_json("delete", &[ArtifactRef::mapping("mini2-4m")], false);
        assert_eq!(spec["artifacts"].as_array().unwrap().len(), 1);
        let delete = plan_delete(&[ArtifactRef::palette()], &statuses);
        assert_eq!(delete.affected, vec![ArtifactRef::mapping("mini2-4m")]);
        // Missing prerequisites are auto-imported for a mapping.
        let empty = statuses_for(Game::Subnautica, &temp_root("plan-empty"));
        let plan = plan_import(&[ArtifactRef::mapping("full-1m")], &empty, true);
        assert_eq!(
            plan.prerequisites,
            vec![ArtifactRef::mesh("full-1m"), ArtifactRef::palette()]
        );
        let spec = spec_json("import", &plan.artifacts(), true);
        assert_eq!(spec["action"], "import");
        assert_eq!(spec["regenerate_dependents"], true);
        assert_eq!(spec["artifacts"][0]["kind"], "mesh");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn fresh_selection_is_the_default_artifacts() {
        let fresh = Selection::fresh(Game::BelowZero);
        assert_eq!(fresh.artifacts(), fresh_default_artifacts(Game::BelowZero));
    }
}
