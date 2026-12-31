//! Shared game-data models, binary decoders, coordinate conversion, and map queries.
pub mod assets;
pub mod map_artifacts;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A supported game. This is the one identity type both the GUI and the
/// imported-data validation use; per-game behaviour is read from
/// [`Game::capabilities`] instead of comparing game names at call sites,
/// so a feature that exists for one game cannot leak into the other by
/// forgetting a name check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Game {
    #[default]
    Subnautica,
    BelowZero,
}

/// What one game supports in Atlas, plus the authored names/paths that
/// differ between games. Every field is set explicitly for every game:
/// adding a game means answering every question here, and an unknown
/// game id gets [`Capabilities::NONE`] (fail closed) rather than
/// silently inheriting the original game's features.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// Save-slot reading (Saves tab, map Save Data section).
    pub save_files: bool,
    /// The experimental 3D world map.
    pub map_3d: bool,
    /// Experimental placed-object model renders.
    pub object_renders: bool,
    /// The renderable Floating Island landmass toggle.
    pub floating_island: bool,
    /// The Aurora wreck overlay and its models.
    pub aurora: bool,
    /// Lifepod 5 random-start area overlay.
    pub lifepod_start: bool,
    /// Mini2 Scanner terrain source (otherwise Full Terrain only).
    pub scanner_terrain: bool,
    /// Water temperatures below freezing need a sub-zero scale.
    pub subzero_temperatures: bool,
    /// Seed the example base plan on first use.
    pub example_plan: bool,
    /// World-boundary overlay label.
    pub world_edge_label: &'static str,
    /// Biome name marking outside-the-world cells.
    pub void_biome: &'static str,
    /// Authored world folder under SNUnmanagedData.
    pub world_folder: &'static str,
    /// Default Full Terrain map id for a fresh setup selection;
    /// the default grid and mesh are both this catalogue id.
    pub default_map_profile: &'static str,
    /// Fresh setup selections include the texture palette and
    /// mapping by default.
    pub default_map_textures: bool,
    /// Unversioned saved selections with no textures predate this
    /// game's texture default, so migrate them to textures on once.
    /// Where textures were always the default, an empty unversioned
    /// set was a deliberate choice and is respected.
    pub migrate_empty_texture_selection: bool,
    /// Default macOS Steam install path relative to the home folder.
    pub mac_steam_app: Option<&'static str>,
    /// Preferred executable names, most specific first.
    pub executables: [&'static str; 2],
    /// Imported files only this game produces; other games must not
    /// require (or be failed for missing) them.
    pub exclusive_files: &'static [&'static str],
}

impl Capabilities {
    /// No features at all: the answer for an unrecognised game id.
    pub const NONE: Self = Self {
        save_files: false,
        map_3d: false,
        object_renders: false,
        floating_island: false,
        aurora: false,
        lifepod_start: false,
        scanner_terrain: false,
        subzero_temperatures: false,
        example_plan: false,
        world_edge_label: "Outline World Edge",
        void_biome: "",
        world_folder: "",
        default_map_profile: "",
        default_map_textures: false,
        migrate_empty_texture_selection: false,
        mac_steam_app: None,
        executables: ["", ""],
        exclusive_files: &[],
    };

    /// Feature names deferred for this game, for status reporting.
    pub fn deferred_features(&self) -> Vec<&'static str> {
        let mut deferred = Vec::new();
        if !self.save_files {
            deferred.push("save files");
        }
        if !self.map_3d {
            deferred.push("3D world map");
        }
        if !self.object_renders {
            deferred.push("Map object renders");
        }
        deferred
    }
}

impl Game {
    pub const ALL: [Self; 2] = [Self::Subnautica, Self::BelowZero];

    pub fn label(self) -> &'static str {
        match self {
            Self::Subnautica => "Subnautica",
            Self::BelowZero => "Below Zero",
        }
    }
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Subnautica => "SN",
            Self::BelowZero => "BZ",
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Subnautica => "subnautica",
            Self::BelowZero => "below-zero",
        }
    }
    pub fn index(self) -> usize {
        match self {
            Self::Subnautica => 0,
            Self::BelowZero => 1,
        }
    }
    /// Parse a stored game id. Unknown ids are an error, never a
    /// fallback to the original game.
    pub fn from_id(id: &str) -> Result<Self, String> {
        Self::ALL
            .into_iter()
            .find(|game| game.id() == id)
            .ok_or_else(|| format!("Unknown game id {id:?}; import a supported game again"))
    }
    /// Parse a game id from data written before ids were recorded:
    /// a missing or empty id is the legacy original-game format, and
    /// only that. Any other unknown id fails closed.
    pub fn from_legacy_id(id: Option<&str>) -> Result<Self, String> {
        match id {
            None | Some("") => Ok(Self::Subnautica),
            Some(id) => Self::from_id(id),
        }
    }
    pub fn capabilities(self) -> Capabilities {
        match self {
            Self::Subnautica => Capabilities {
                save_files: true,
                map_3d: true,
                object_renders: true,
                floating_island: true,
                aurora: true,
                lifepod_start: true,
                scanner_terrain: true,
                subzero_temperatures: false,
                example_plan: true,
                world_edge_label: "Outline Crater",
                void_biome: "void",
                world_folder: "Build18",
                default_map_profile: "full-1m",
                default_map_textures: true,
                migrate_empty_texture_selection: false,
                mac_steam_app: None,
                executables: ["Subnautica.exe", "SubnauticaZero.exe"],
                exclusive_files: &[
                    "lifepod-start-mask.bin",
                    "aurora-shape.json",
                    "aurora-hazards.json",
                    "sea-treader-paths.json",
                    "mvb-placement.json",
                    "mvb-placement-mask.bin",
                ],
            },
            Self::BelowZero => Capabilities {
                save_files: false,
                map_3d: false,
                object_renders: false,
                floating_island: false,
                aurora: false,
                lifepod_start: false,
                scanner_terrain: false,
                subzero_temperatures: true,
                example_plan: false,
                world_edge_label: "Outline World Edge",
                void_biome: "waterVoid",
                world_folder: "Expansion",
                default_map_profile: "full-1m",
                default_map_textures: true,
                migrate_empty_texture_selection: true,
                mac_steam_app: Some(
                    "Library/Application Support/Steam/steamapps/common/SubnauticaZero/SubnauticaZero.app",
                ),
                executables: ["SubnauticaZero.exe", "Subnautica.exe"],
                exclusive_files: &[],
            },
        }
    }
    /// Whether imported data for this game must contain `name`: a file
    /// exclusive to another game is never required here.
    pub fn requires_file(self, name: &str) -> bool {
        !Self::ALL
            .into_iter()
            .any(|game| game != self && game.capabilities().exclusive_files.contains(&name))
    }
    pub fn state_at(self, home: &Path) -> PathBuf {
        match self {
            Self::Subnautica => home.to_owned(),
            Self::BelowZero => home.join("games/below-zero"),
        }
    }
    pub fn storage_file(self) -> &'static str {
        match self {
            Self::Subnautica => "storage.json",
            Self::BelowZero => "storage-below-zero.json",
        }
    }
}

/// One map layer. The six major layers are imported rasters in
/// storage order; HeightSlice and SmallCaves are derived views.
/// Semantics live here and in the importer-supplied
/// [`LayerDefinition`]s, not in bare indices spread across the GUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum MapLayer {
    Land,
    Surface,
    ShallowCaves,
    MidCaves,
    DeepCaves,
    DeepestCaves,
    HeightSlice,
    SmallCaves,
}

impl MapLayer {
    pub const ALL: [Self; 8] = [
        Self::Land,
        Self::Surface,
        Self::ShallowCaves,
        Self::MidCaves,
        Self::DeepCaves,
        Self::DeepestCaves,
        Self::HeightSlice,
        Self::SmallCaves,
    ];
    /// Imported raster layers, in storage order.
    pub const MAJOR: [Self; 6] = [
        Self::Land,
        Self::Surface,
        Self::ShallowCaves,
        Self::MidCaves,
        Self::DeepCaves,
        Self::DeepestCaves,
    ];
    /// Layers the biome slider selects (land is part of surface).
    pub const BIOME: [Self; 5] = [
        Self::Surface,
        Self::ShallowCaves,
        Self::MidCaves,
        Self::DeepCaves,
        Self::DeepestCaves,
    ];

    pub fn index(self) -> usize {
        self as usize
    }
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }
    pub fn id(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::Surface => "surface",
            Self::ShallowCaves => "shallow-caves",
            Self::MidCaves => "mid-caves",
            Self::DeepCaves => "deep-caves",
            Self::DeepestCaves => "deepest-caves",
            Self::HeightSlice => "height-slice",
            Self::SmallCaves => "small-caves",
        }
    }
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|layer| layer.id() == id)
    }
    pub fn is_major(self) -> bool {
        Self::MAJOR.contains(&self)
    }
    pub fn is_biome(self) -> bool {
        Self::BIOME.contains(&self)
    }
    /// A major layer below the surface (cave systems).
    pub fn is_deep(self) -> bool {
        matches!(
            self,
            Self::ShallowCaves | Self::MidCaves | Self::DeepCaves | Self::DeepestCaves
        )
    }
    pub fn is_surface_or_land(self) -> bool {
        matches!(self, Self::Land | Self::Surface)
    }
    /// Raster filename for a major layer: a storage ABI shared by
    /// both games. Derived views have no raster file.
    pub fn storage_file(self) -> Option<&'static str> {
        Some(match self {
            Self::Land => "depth-islands.bin",
            Self::Surface => "depth-surface.bin",
            Self::ShallowCaves => "depth-jellyshroom.bin",
            Self::MidCaves => "depth-lost-river.bin",
            Self::DeepCaves => "depth-ilz.bin",
            Self::DeepestCaves => "depth-lava-lakes.bin",
            Self::HeightSlice | Self::SmallCaves => return None,
        })
    }
    /// Generic name for derived views; major layers are named by
    /// their importer-supplied definition.
    pub fn view_name(self) -> Option<&'static str> {
        match self {
            Self::HeightSlice => Some("Height Slice"),
            Self::SmallCaves => Some("Small Caves"),
            _ => None,
        }
    }
}

/// One major layer as supplied by the importer in metadata: this
/// game's name for the layer and the authored biome tags that belong
/// to it. The GUI must never label or classify a layer with another
/// game's vocabulary.
#[derive(Clone, Debug, Deserialize)]
pub struct LayerDefinition {
    pub id: String,
    pub name: String,
    pub storage: String,
    #[serde(default)]
    pub biome_prefixes: Vec<String>,
    #[serde(default)]
    pub biome_contains: Vec<String>,
}

impl LayerDefinition {
    pub fn matches(&self, biome_name: &str) -> bool {
        let name = biome_name.to_lowercase();
        self.biome_prefixes
            .iter()
            .any(|prefix| name.starts_with(prefix.as_str()))
            || self
                .biome_contains
                .iter()
                .any(|part| name.contains(part.as_str()))
    }
    fn generic(layer: MapLayer) -> Self {
        Self {
            id: layer.id().to_owned(),
            name: format!("Layer {}", layer.index()),
            storage: layer.storage_file().unwrap_or_default().to_owned(),
            biome_prefixes: Vec::new(),
            biome_contains: Vec::new(),
        }
    }
}

impl Game {
    /// This game's major-layer definitions, mirroring
    /// `tools/game_profile.py`. Used for legacy imports that predate
    /// importer-supplied definitions; new imports carry their own.
    pub fn layer_definitions(self) -> Vec<LayerDefinition> {
        type Spec = (
            &'static str,
            &'static [&'static str],
            &'static [&'static str],
        );
        let specs: [Spec; 6] = match self {
            Self::Subnautica => [
                ("Land", &[], &[]),
                ("Surface", &[], &[]),
                ("Jellyshroom caves", &[], &["jellyshroom"]),
                ("Lost River", &[], &["lostriver", "lost-river"]),
                ("Inactive Lava Zone", &["ilz"], &["inactivelava"]),
                (
                    "Lava Lakes",
                    &["lava", "alz", "emperor", "prison"],
                    &["activelava", "lava-lakes"],
                ),
            ],
            Self::BelowZero => [
                ("Land and ice", &[], &[]),
                ("Surface", &[], &[]),
                (
                    "Deep biomes",
                    &["twistybridges_deep", "purplevents_deep", "methaneicecave"],
                    &[],
                ),
                ("Deep Lilypads", &["lilypads_deep", "deeplilypads"], &[]),
                ("Crystal Caves", &["crystalcave"], &[]),
                ("Fabricator Caverns", &["fabricatorcav"], &[]),
            ],
        };
        MapLayer::MAJOR
            .into_iter()
            .zip(specs)
            .map(|(layer, (name, prefixes, contains))| LayerDefinition {
                id: layer.id().to_owned(),
                name: name.to_owned(),
                storage: layer.storage_file().unwrap_or_default().to_owned(),
                biome_prefixes: prefixes.iter().map(|s| s.to_string()).collect(),
                biome_contains: contains.iter().map(|s| s.to_string()).collect(),
            })
            .collect()
    }
    /// Named small-cave groups in group-id order, for legacy imports
    /// that did not record them.
    pub fn small_cave_names(self) -> &'static [&'static str] {
        match self {
            Self::Subnautica => &[
                "Grand Reef Deep",
                "Sparse Reef Deep",
                "Safe Shallows Caves",
                "Kelp Forest Caves",
                "Grassy Plateaus Caves",
                "Mushroom Forest Caves",
                "Bulb Zone Caves",
                "Underwater Islands Caves",
                "Grand Reef Caves",
                "Sparse Reef Caves",
                "Blood Kelp Caves",
                "Mountains Caves",
                "Mountain Island Caves",
                "Dunes Caves",
                "Sea Treader Caves",
            ],
            Self::BelowZero => &[
                "Arctic Kelp Caves",
                "Twisty Bridges Deep",
                "Purple Vents Deep",
                "Deep Lilypads",
                "Crystal Caves",
                "Fabricator Caverns",
                "Glacial Basin Caves",
                "Arctic Spires Caves",
                "Iceberg Caves",
                "Methane Ice Caves",
            ],
        }
    }
}

#[derive(Clone, Deserialize)]
pub struct Metadata {
    #[serde(default)]
    pub game_id: String,
    #[serde(default)]
    pub layers: Vec<LayerDefinition>,
    #[serde(default)]
    pub layer_names: Vec<String>,
    #[serde(default)]
    pub small_cave_names: Vec<String>,
    pub width: usize,
    pub height: usize,
    pub world_size: f32,
    pub origin: [f32; 3],
    pub biomes: Vec<String>,
    pub types: Vec<Entity>,
    pub sources: Vec<String>,
    pub slot_biomes: BTreeMap<String, String>,
    pub candidates: BTreeMap<String, Vec<Candidate>>,
}
impl Metadata {
    /// The game this data belongs to. Legacy data with no recorded id
    /// is the original game; an unknown id is an error.
    pub fn game(&self) -> Result<Game, String> {
        Game::from_legacy_id(Some(&self.game_id))
    }
    /// Capabilities of the game this data belongs to. Unknown ids get
    /// no features (fail closed); validation rejects them at load.
    pub fn capabilities(&self) -> Capabilities {
        self.game()
            .map(Game::capabilities)
            .unwrap_or(Capabilities::NONE)
    }
    /// Major-layer definitions for this data: the importer-supplied
    /// ones when present, otherwise this game's own definitions with
    /// any legacy recorded names. An unknown game gets generic
    /// definitions with no biome tags – never another game's names.
    pub fn layer_definitions(&self) -> Vec<LayerDefinition> {
        if self.layers.len() == MapLayer::MAJOR.len() {
            return self.layers.clone();
        }
        let mut definitions = match self.game() {
            Ok(game) => game.layer_definitions(),
            Err(_) => MapLayer::MAJOR
                .into_iter()
                .map(LayerDefinition::generic)
                .collect(),
        };
        if self.layer_names.len() == MapLayer::MAJOR.len() {
            for (definition, name) in definitions.iter_mut().zip(&self.layer_names) {
                if !name.is_empty() {
                    definition.name.clone_from(name);
                }
            }
        }
        definitions
    }
    pub fn layer_name(&self, layer: MapLayer) -> String {
        if let Some(name) = layer.view_name() {
            return name.to_owned();
        }
        self.layer_definitions()
            .get(layer.index())
            .map(|definition| definition.name.clone())
            .unwrap_or_else(|| format!("Layer {}", layer.index()))
    }
    /// Major layer an authored biome tag belongs to, using only this
    /// game's layer definitions.
    pub fn cave_layer(&self, biome_name: &str) -> Option<MapLayer> {
        self.layer_definitions()
            .iter()
            .position(|definition| definition.matches(biome_name))
            .and_then(MapLayer::from_index)
    }
    /// Named small-cave groups: recorded names when present, else
    /// this game's own list (never the other game's).
    pub fn small_cave_names(&self) -> Vec<String> {
        if !self.small_cave_names.is_empty() {
            return self.small_cave_names.clone();
        }
        match self.game() {
            Ok(game) => game
                .small_cave_names()
                .iter()
                .map(|name| name.to_string())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
    /// Merge grid dimensions into core metadata after proving both
    /// describe the same world. Entity types and the rest of the
    /// catalogue are core-owned: full setup snapshots grid seed
    /// metadata before catalog augmentation appends types to core,
    /// so a grid type list that is a prefix of core is the same
    /// catalogue at an earlier stage, not different game data.
    pub fn merged_grid_metadata(core: &Metadata, grid: &Metadata) -> Result<Metadata, String> {
        let pixels = grid
            .width
            .checked_mul(grid.height)
            .filter(|pixels| *pixels > 0 && *pixels <= 4096 * 4096)
            .ok_or("Unsupported map dimensions")?;
        let _ = pixels;
        if grid.game() != core.game()
            || grid.origin != core.origin
            || grid.world_size != core.world_size
            || grid.biomes != core.biomes
            || grid.types.len() > core.types.len()
            || grid
                .types
                .iter()
                .zip(&core.types)
                .any(|(grid_type, core_type)| grid_type.id != core_type.id)
        {
            return Err("This map import belongs to different game data".into());
        }
        let mut merged = core.clone();
        merged.width = grid.width;
        merged.height = grid.height;
        Ok(merged)
    }
}
#[derive(Clone, Deserialize)]
pub struct Entity {
    pub id: String,
    pub name: String,
    pub prefab: String,
    pub tech: String,
}
#[derive(Deserialize, Clone)]
pub struct Candidate {
    pub entity: usize,
    pub count: u32,
    pub weight: f32,
    pub slot: u32,
}
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub position: [f32; 3],
    pub entity: usize,
    pub source: usize,
}
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub position: [f32; 3],
    pub biome: u32,
    pub mask: u32,
    pub density: f32,
    pub source: usize,
}
fn float(b: &[u8], p: usize) -> f32 {
    f32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
fn uint(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}
// Decode the fixed-width little-endian placement records emitted by the Python importer.
pub fn placements(b: &[u8]) -> Result<Vec<Placement>, String> {
    if !b.len().is_multiple_of(20) {
        return Err("Truncated placement records".into());
    }
    Ok(b.as_chunks::<20>()
        .0
        .iter()
        .map(|b| Placement {
            position: [float(b, 0), float(b, 4), float(b, 8)],
            entity: uint(b, 12) as usize,
            source: uint(b, 16) as usize,
        })
        .collect())
}
pub fn slots(b: &[u8]) -> Result<Vec<Slot>, String> {
    if !b.len().is_multiple_of(28) {
        return Err("Truncated slot records".into());
    }
    Ok(b.as_chunks::<28>()
        .0
        .iter()
        .map(|b| Slot {
            position: [float(b, 0), float(b, 4), float(b, 8)],
            biome: uint(b, 12),
            mask: uint(b, 16),
            density: float(b, 20),
            source: uint(b, 24) as usize,
        })
        .collect())
}
// Map horizontal world X/Z to screen X/Y; positive world Z points up on the map.
pub fn project(world: [f32; 2], center: [f32; 2], scale: f32) -> [f32; 2] {
    [
        (world[0] - center[0]) * scale,
        -(world[1] - center[1]) * scale,
    ]
}
pub fn unproject(screen: [f32; 2], center: [f32; 2], scale: f32) -> [f32; 2] {
    [
        screen[0] / scale + center[0],
        -screen[1] / scale + center[1],
    ]
}
/// Fragment state for `CSVEntitySpawner.GetPrefabForSlot(filterKnown: true)`:
/// a complete fragment is removed and its weight is redistributed over the
/// remaining fragments, conserving total fragment mass while any remain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FragmentState {
    NotFragment,
    Fragment,
    CompleteFragment,
}
/// CSVEntitySpawner.GetPrefabForSlot divides each compatible weight by density,
/// preserving an empty outcome below total 1 and normalizing above it. All
/// competitors must be supplied, even if the caller only displays resources.
/// Count-zero entries still consume roll weight and yield an empty slot, so
/// they stay in the denominator; callers displaying contents filter them out.
/// Spawn-restriction thinning is not modelled: these are unrestricted amounts.
pub fn spawn_probabilities<'a>(
    candidates: &'a [Candidate],
    slot: &Slot,
) -> Vec<(&'a Candidate, f64)> {
    spawn_probabilities_filtered(candidates, slot, |_| FragmentState::NotFragment)
}
pub fn spawn_probabilities_filtered<'a>(
    candidates: &'a [Candidate],
    slot: &Slot,
    fragment_state: impl Fn(&Candidate) -> FragmentState,
) -> Vec<(&'a Candidate, f64)> {
    if !slot.density.is_finite() || slot.density <= 0. {
        return vec![];
    }
    let compatible = |c: &&Candidate| {
        c.slot < 32 && slot.mask & (1u32 << c.slot) != 0 && c.weight.is_finite() && c.weight > 0.
    };
    let weight = |c: &Candidate| c.weight as f64 / slot.density as f64;
    let removed: f64 = candidates
        .iter()
        .filter(compatible)
        .filter(|c| fragment_state(c) == FragmentState::CompleteFragment)
        .map(weight)
        .sum();
    let remaining_fragments: f64 = candidates
        .iter()
        .filter(compatible)
        .filter(|c| fragment_state(c) == FragmentState::Fragment)
        .map(weight)
        .sum();
    let boost = if removed > 0. && remaining_fragments > 0. {
        (removed + remaining_fragments) / remaining_fragments
    } else {
        1.
    };
    let adjusted = |c: &Candidate| {
        weight(c)
            * if fragment_state(c) == FragmentState::Fragment {
                boost
            } else {
                1.
            }
    };
    let denominator = candidates
        .iter()
        .filter(compatible)
        .filter(|c| fragment_state(c) != FragmentState::CompleteFragment)
        .map(adjusted)
        .sum::<f64>()
        .max(1.);
    candidates
        .iter()
        .filter(compatible)
        .filter(|c| fragment_state(c) != FragmentState::CompleteFragment)
        .map(|c| (c, adjusted(c) / denominator))
        .collect()
}
pub fn expected_candidates<'a>(
    candidates: &'a [Candidate],
    slot: &Slot,
) -> Vec<(&'a Candidate, f64)> {
    spawn_probabilities(candidates, slot)
        .into_iter()
        .map(|(c, p)| (c, p * c.count as f64))
        .collect()
}
pub fn expected_candidates_filtered<'a>(
    candidates: &'a [Candidate],
    slot: &Slot,
    fragment_state: impl Fn(&Candidate) -> FragmentState,
) -> Vec<(&'a Candidate, f64)> {
    spawn_probabilities_filtered(candidates, slot, fragment_state)
        .into_iter()
        .map(|(c, p)| (c, p * c.count as f64))
        .collect()
}
// A slot is a possible spawn: compatibility does not imply the object exists
// in a save. Count-zero candidates can be picked but spawn nothing, so they
// are not possible contents.
pub fn eligible(candidate: &Candidate, slot: &Slot) -> bool {
    candidate.slot < 32
        && candidate.count > 0
        && slot.mask & (1u32 << candidate.slot) != 0
        && slot.density.is_finite()
        && slot.density > 0.0
        && candidate.weight.is_finite()
        && candidate.weight > 0.0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grid_metadata_prefix_types_merge_core_catalogue() {
        let core: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"subnautica","width":0,"height":0,"world_size":4096.0,
            "origin":[-2048.0,0.0,-2048.0],"biomes":["void","safeShallows"],
            "types":[
                {"id":"first","name":"First","prefab":"First","tech":""},
                {"id":"appended","name":"Appended","prefab":"Appended","tech":""}
            ],
            "sources":["core"],"slot_biomes":{"1":"safeShallows"},
            "candidates":{"1":[{"entity":1,"count":1,"weight":1.0,"slot":0}]}
        }))
        .unwrap();
        let mut grid = core.clone();
        grid.width = 1024;
        grid.height = 1024;
        grid.types.truncate(1);
        grid.sources = vec!["stale".into()];
        grid.slot_biomes.clear();
        grid.candidates.clear();
        let merged = Metadata::merged_grid_metadata(&core, &grid).unwrap();
        assert_eq!((merged.width, merged.height), (1024, 1024));
        assert_eq!(merged.types.len(), 2);
        assert_eq!(merged.types[1].id, "appended");
        assert_eq!(merged.sources, ["core"]);
        assert_eq!(merged.candidates["1"][0].entity, 1);

        let mut non_prefix = grid.clone();
        non_prefix.types[0].id = "other".into();
        assert!(Metadata::merged_grid_metadata(&core, &non_prefix).is_err());
        let mut different_game = grid.clone();
        different_game.game_id = "below-zero".into();
        assert!(Metadata::merged_grid_metadata(&core, &different_game).is_err());
        let mut different_origin = grid.clone();
        different_origin.origin[0] += 1.0;
        assert!(Metadata::merged_grid_metadata(&core, &different_origin).is_err());
        let mut different_biomes = grid;
        different_biomes.biomes.push("extra".into());
        assert!(Metadata::merged_grid_metadata(&core, &different_biomes).is_err());
    }
    #[test]
    fn missing_layer_names_never_fall_back_to_subnautica() {
        // A BZ import without recorded layer names must still label
        // Crystal Caves correctly, not "Inactive Lava Zone".
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"below-zero",
            "width":2,"height":2,"world_size":4096.0,"origin":[0,0,0],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert_eq!(meta.layer_name(MapLayer::DeepCaves), "Crystal Caves");
        assert_eq!(meta.layer_name(MapLayer::Land), "Land and ice");
        assert_eq!(meta.small_cave_names()[0], "Arctic Kelp Caves");
        // Importer-supplied definitions win over the built-in ones.
        let supplied: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"below-zero",
            "layers":[
                {"id":"land","name":"Ice","storage":"depth-islands.bin"},
                {"id":"surface","name":"Sea","storage":"depth-surface.bin"},
                {"id":"shallow-caves","name":"A","storage":"depth-jellyshroom.bin","biome_prefixes":["alpha"]},
                {"id":"mid-caves","name":"B","storage":"depth-lost-river.bin"},
                {"id":"deep-caves","name":"C","storage":"depth-ilz.bin"},
                {"id":"deepest-caves","name":"D","storage":"depth-lava-lakes.bin"}
            ],
            "width":2,"height":2,"world_size":4096.0,"origin":[0,0,0],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert_eq!(supplied.layer_name(MapLayer::Land), "Ice");
        assert_eq!(
            supplied.cave_layer("AlphaCave"),
            Some(MapLayer::ShallowCaves)
        );
        assert_eq!(supplied.cave_layer("CrystalCave"), None);
        // Unknown game: generic labels, no tags.
        let unknown: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"unknown",
            "width":2,"height":2,"world_size":4096.0,"origin":[0,0,0],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert_eq!(unknown.layer_name(MapLayer::DeepCaves), "Layer 4");
        assert_eq!(unknown.cave_layer("CrystalCave"), None);
        assert!(unknown.small_cave_names().is_empty());
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_data_integrity() {
        if !assets::test_ready() {
            return;
        }
        let m: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        assert_eq!(assets::bytes("biomes.bin").len(), m.width * m.height);
        assert!(
            assets::bytes("biomes.bin")
                .iter()
                .all(|i| (*i as usize) < m.biomes.len())
        );
        for candidates in m.candidates.values() {
            for c in candidates {
                assert!(c.entity < m.types.len() && c.slot < 5);
                assert!(c.weight.is_finite() && c.weight > 0.0);
            }
        }
        for p in placements(assets::bytes("objects.bin")).unwrap() {
            assert!(p.entity < m.types.len() && p.source < m.sources.len());
            assert!(p.position.iter().all(|f| f.is_finite()));
        }
        for s in slots(assets::bytes("slots.bin")).unwrap() {
            assert!(s.source < m.sources.len());
            assert!(s.position.iter().all(|f| f.is_finite()));
            assert!(s.mask > 0 && s.mask < 32);
        }
    }
    #[test]
    fn map_coordinates_roundtrip_and_north() {
        let p = [123.4, -855.2];
        let center = [52.0, -77.0];
        let q = project(p, center, 2.3);
        let r = unproject(q, center, 2.3);
        assert!((p[0] - r[0]).abs() < 0.001 && (p[1] - r[1]).abs() < 0.001);
        assert!(project([0.0, 100.0], [0.0, 0.0], 1.0)[1] < 0.0);
    }
    #[test]
    fn slot_types_are_filtered() {
        let c = Candidate {
            entity: 0,
            count: 1,
            weight: 0.5,
            slot: 4,
        };
        let mut s = Slot {
            position: [0.0; 3],
            biome: 1,
            mask: 1,
            density: 1.0,
            source: 0,
        };
        assert!(!eligible(&c, &s));
        s.mask = 16;
        assert!(eligible(&c, &s));
        s.density = 0.0;
        assert!(!eligible(&c, &s));
        // Out-of-range slot types must not shift-overflow, and a
        // count-zero candidate is never a possible content.
        s.density = 1.0;
        let wide = Candidate { slot: 32, ..c };
        assert!(!eligible(&wide, &s));
        let empty = Candidate { count: 0, ..c };
        assert!(!eligible(&empty, &s));
    }
    #[test]
    fn kind_fallback_mirrors_catalog_order() {
        let entity = |prefab: &str, tech: &str, name: &str| Entity {
            id: "not-in-catalog".into(),
            name: name.into(),
            prefab: prefab.into(),
            tech: tech.into(),
        };
        // Specific kinds win over the precursor theme.
        assert_eq!(
            kind(&entity(
                "WorldEntities/Precursor/PDA/PrecursorPDA",
                "PDA",
                "PDA"
            )),
            Kind::PDA
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Doodads/Precursor/DataBox",
                "DataBox",
                "Data box"
            )),
            Kind::DataBox
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Eggs/EmperorEgg",
                "EmperorEgg",
                "Egg"
            )),
            Kind::Eggs
        );
        assert_eq!(
            kind(&entity("WorldEntities/Floater", "Floater", "Floater")),
            Kind::Fauna
        );
        assert_eq!(
            kind(&entity("WorldEntities/Tools/Scanner", "Scanner", "Scanner")),
            Kind::Equipment
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Food/NutrientBlock",
                "NutrientBlock",
                "Food"
            )),
            Kind::Food
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Doodads/Coral_Reef/Rock_01",
                "",
                "Rock"
            )),
            Kind::Terrain
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Doodads/Coral_Reef/Coral_01",
                "",
                "Coral"
            )),
            Kind::Flora
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Environment/Aurora/Panel",
                "",
                "Panel"
            )),
            Kind::Wreck
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/MembrainTree",
                "MembrainTree",
                "Membrain tree"
            )),
            Kind::Flora
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/ReaperSkeleton",
                "ReaperSkeleton",
                "Skeleton"
            )),
            Kind::Landmark
        );
    }
    #[test]
    fn spawn_count_zero_consumes_weight_and_complete_fragments_boost() {
        let slot = Slot {
            position: [0.0; 3],
            biome: 1,
            mask: 1,
            density: 1.0,
            source: 0,
        };
        let candidate = |entity, count, weight| Candidate {
            entity,
            count,
            weight,
            slot: 0,
        };
        // The count-zero entry takes half the roll mass, so the real
        // candidate is 0.5, not certain.
        let candidates = [candidate(0, 0, 1.0), candidate(1, 2, 1.0)];
        let probabilities = spawn_probabilities(&candidates, &slot);
        assert_eq!(probabilities.len(), 2);
        assert!((probabilities[1].1 - 0.5).abs() < 1e-12);
        // Complete fragment (weight 1) removed, remaining fragment
        // (weight 1) boosted to carry both; non-fragment unchanged.
        // Total adjusted weight 3, so each outcome is 2/3 and 1/3.
        let candidates = [
            candidate(0, 1, 1.0),
            candidate(1, 1, 1.0),
            candidate(2, 1, 1.0),
        ];
        let probabilities = spawn_probabilities_filtered(&candidates, &slot, |c| match c.entity {
            0 => FragmentState::CompleteFragment,
            1 => FragmentState::Fragment,
            _ => FragmentState::NotFragment,
        });
        assert_eq!(probabilities.len(), 2);
        assert!((probabilities[0].1 - 2.0 / 3.0).abs() < 1e-12);
        assert!((probabilities[1].1 - 1.0 / 3.0).abs() < 1e-12);
        // No fragment remains: removed mass becomes empty outcome.
        let probabilities = spawn_probabilities_filtered(&candidates[..1], &slot, |_| {
            FragmentState::CompleteFragment
        });
        assert!(probabilities.is_empty());
    }
    #[test]
    fn reject_truncated_records() {
        assert!(slots(&[0; 27]).is_err());
        assert!(placements(&[0; 19]).is_err());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
pub enum Kind {
    PDA,
    DataBox,
    TimeCapsule,
    Geyser,
    ThermalVent,
    Fauna,
    Eggs,
    Precursor,
    Tablets,
    Terrain,
    Equipment,
    Food,
    Flora,
    Material,
    Outcrop,
    Fragment,
    Base,
    Lifepod,
    LargeWreck,
    Wreck,
    Landmark,
    Other,
}
impl Kind {
    pub const ALL: [Self; 22] = [
        Self::PDA,
        Self::DataBox,
        Self::TimeCapsule,
        Self::Geyser,
        Self::ThermalVent,
        Self::Fauna,
        Self::Eggs,
        Self::Flora,
        Self::Material,
        Self::Outcrop,
        Self::Fragment,
        Self::Tablets,
        Self::Precursor,
        Self::Base,
        Self::Lifepod,
        Self::LargeWreck,
        Self::Wreck,
        Self::Terrain,
        Self::Equipment,
        Self::Food,
        Self::Landmark,
        Self::Other,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::PDA => "PDAs",
            Self::DataBox => "Data Boxes",
            Self::Geyser => "Geysers",
            Self::ThermalVent => "Thermal Vents",
            Self::TimeCapsule => "Time Capsules",
            Self::Fauna => "Fauna",
            Self::Eggs => "Eggs",
            Self::Precursor => "Precursor",
            Self::Tablets => "Tablets",
            Self::Terrain => "Terrain, Rock",
            Self::Equipment => "Equipment",
            Self::Food => "Food, Water",
            Self::Flora => "Flora, Coral",
            Self::Material => "Materials",
            Self::Outcrop => "Outcrops, Deposits",
            Self::Fragment => "Fragments",
            Self::Base => "Bases",
            Self::Lifepod => "Lifepods",
            Self::LargeWreck => "Large Wrecks",
            Self::Wreck => "Wrecks, Debris",
            Self::Landmark => "Landmarks",
            Self::Other => "Other",
        }
    }
}
#[derive(Deserialize)]
pub struct CatalogEntry {
    pub name: String,
    pub kind: Kind,
    pub original_name: String,
}
pub fn catalog() -> &'static BTreeMap<String, CatalogEntry> {
    if !assets::is_loaded() {
        static EMPTY: std::sync::OnceLock<BTreeMap<String, CatalogEntry>> =
            std::sync::OnceLock::new();
        return EMPTY.get_or_init(BTreeMap::new);
    }
    assets::catalog()
}
pub fn display_name(e: &Entity) -> &str {
    catalog()
        .get(&e.id)
        .map(|v| v.name.as_str())
        .unwrap_or(&e.name)
}
pub fn kind(e: &Entity) -> Kind {
    // Classify actual vent prefabs, excluding atmosphere volumes and decorative lights.
    let prefab = e.prefab.to_lowercase();
    if prefab.contains("/environment/") {
        let stem = prefab.rsplit('/').next().unwrap_or_default();
        if stem.starts_with("thermalvent") {
            return Kind::ThermalVent;
        }
        if stem.starts_with("geyser") {
            return Kind::Geyser;
        }
    }
    if e.tech.eq_ignore_ascii_case("TimeCapsule")
        || e.prefab
            .to_lowercase()
            .replace([' ', '_'], "")
            .contains("timecapsule")
    {
        return Kind::TimeCapsule;
    }
    // Structural sites classify from their prefab path even when an older
    // imported catalog labelled them Landmark or Other. Below Zero keeps
    // its large wrecks and small bases under different folders from the
    // original game: ShipWreck1-3 are the explorable wreck sections,
    // crashed ship chunks are debris, and the Alterra abandoned and
    // research bases are bases. Wreck props sharing those folders keep
    // their catalog kind.
    {
        let p = e.prefab.to_lowercase();
        let stem = p.rsplit('/').next().unwrap_or_default();
        let stem = stem.strip_suffix(".prefab").unwrap_or(stem);
        if p.contains("/environment/wrecks/explorablewreck_")
            || (p.contains("/shipwreck/")
                && stem.starts_with("shipwreck")
                && stem[9..].chars().all(|c| c.is_ascii_digit())
                && stem.len() > 9)
        {
            return Kind::LargeWreck;
        }
        if stem.starts_with("crashed_ship_chunk") || stem == "explodedwreckage" {
            return Kind::Wreck;
        }
        if p.contains("/abandonedbases/")
            || (p.contains("/researchbase/") && stem.starts_with("base_"))
            || stem.starts_with("alterra_base_")
        {
            return Kind::Base;
        }
    }
    if let Some(entry) = catalog().get(&e.id) {
        return entry.kind;
    }
    // Fallback mirrors tools/build_catalog.py category() in the
    // same order, so an entity missing from the catalog classifies
    // exactly as the catalog would have labelled it. Specific
    // object kinds win over the precursor theme.
    let p = e.prefab.to_lowercase();
    let t = e.tech.to_lowercase();
    let n = e.name.to_lowercase();
    let stem_full = p.rsplit('/').next().unwrap_or_default();
    let stem = stem_full
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(stem_full);
    let stem_has = |needles: &[&str]| needles.iter().any(|needle| stem.contains(needle));
    // Doodads that match nothing fall through to the Base and
    // Landmark checks below, as in the catalog: a plant's parent
    // folder can contain a base.
    let doodad_kind = if !p.contains("/doodads/") {
        None
    } else if stem_has(&[
        "entrance",
        "lower_plate",
        "connector",
        "collision",
        "stalactite",
        "skeleton",
        "skeletal",
        "_bone",
        "_rib",
        "rock",
        "cliff",
        "lava_plate",
        "lava_leak",
    ]) {
        Some(if stem_has(&["skeleton", "skeletal", "_bone", "_rib"]) {
            Kind::Landmark
        } else {
            Kind::Terrain
        })
    } else if ["/coral_reef/", "/coral_reef_light/", "/land/"]
        .iter()
        .any(|needle| p.contains(needle))
    {
        Some(Kind::Flora)
    } else if p.contains("/lost_river/")
        && stem_has(&["plant", "tree", "root", "coral", "lilly", "amoeboid"])
    {
        Some(Kind::Flora)
    } else if p.contains("/lava/") || p.contains("/geometry/") {
        Some(Kind::Terrain)
    } else {
        None
    };
    if n.contains("rudimentary") && n.contains("tablet") {
        Kind::Precursor
    } else if n.contains("tablet") || t.starts_with("precursorkey") {
        Kind::Tablets
    } else if t == "pda" || p.contains("/pda/") || stem.contains("pda") {
        Kind::PDA
    } else if p.contains("databox") || t.contains("databox") {
        Kind::DataBox
    } else if p.contains("/eggs/") || t.ends_with("egg") || t.ends_with("eggundiscovered") {
        Kind::Eggs
    } else if p.contains("/fragments/") || t.ends_with("fragment") {
        Kind::Fragment
    } else if p.contains("/creatures/") || matches!(t.as_str(), "floater" | "largefloater") {
        Kind::Fauna
    } else if format!("{p} {t} {n}").contains("precursor") {
        Kind::Precursor
    } else if p.contains("escapepod") || p.contains("lifepod") {
        Kind::Lifepod
    } else if matches!(
        t.as_str(),
        "floatingstone" | "membraintree" | "purplebraincoral" | "crashhome" | "redtiprockthings"
    ) {
        Kind::Flora
    } else if t.contains("skeleton") {
        Kind::Landmark
    } else if p.contains("/tools/") {
        Kind::Equipment
    } else if p.contains("/food/") {
        Kind::Food
    } else if matches!(
        t.as_str(),
        "limestonechunk" | "sandstonechunk" | "shalechunk" | "basaltchunk"
    ) || t.starts_with("drillable")
        || stem_has(&["limestone", "sandstone", "shale", "basalt", "obsidian"])
    {
        Kind::Outcrop
    } else if p.contains("/natural/") {
        Kind::Material
    } else if p.contains("/debris/") || p.contains("/wrecks/") || p.contains("/environment/aurora/")
    {
        Kind::Wreck
    } else if let Some(kind) = doodad_kind {
        kind
    } else if p.contains("/abandonedbases/")
        || p.contains("submarine/build")
        || (p.contains("/researchbase/") && stem.starts_with("base_"))
        || stem.starts_with("alterra_base_")
        || stem_has(&["lostriverbase", "lavacastlebase"])
    {
        Kind::Base
    } else if ["aurora", "abandoned", "degas", "alien"]
        .iter()
        .any(|needle| p.contains(needle))
    {
        Kind::Landmark
    } else {
        Kind::Other
    }
}
pub fn biome_at(meta: &Metadata, grid: &[u8], x: f32, z: f32) -> Option<usize> {
    let u = (x - meta.origin[0]) / meta.world_size;
    let v = (z - meta.origin[2]) / meta.world_size;
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return None;
    }
    let i = (v * meta.height as f32) as usize * meta.width + (u * meta.width as f32) as usize;
    grid.get(i)
        .map(|i| *i as usize)
        .filter(|i| *i < meta.biomes.len())
}
#[derive(Default)]
pub struct InventoryEntry {
    pub entities: std::collections::BTreeSet<usize>,
    pub placements: usize,
    pub slots: usize,
}
pub type Inventory = Vec<BTreeMap<Kind, BTreeMap<String, InventoryEntry>>>;
fn biome_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
// Match the game's own region vocabulary to its authored spawn habitat. Prefer
// the longest prefix so e.g. a deep/shallow subregion keeps its specific name.
pub fn authored_region<'a>(raw: &str, names: &'a [String]) -> Option<&'a String> {
    let raw = biome_key(raw);
    names
        .iter()
        .filter(|name| {
            let key = biome_key(name);
            !key.is_empty() && key != "unassigned" && raw.starts_with(&key)
        })
        .max_by_key(|name| biome_key(name).len())
}
pub fn inventory_for_regions(
    meta: &Metadata,
    regions: &[u16],
    region_names: &[String],
    objects: &[Placement],
    slots: &[Slot],
    min_y: f32,
    max_y: f32,
) -> Inventory {
    inventory_for_regions_matching(
        meta,
        regions,
        region_names,
        objects,
        slots,
        [min_y, max_y],
        |_| true,
    )
}
pub fn inventory_for_regions_matching(
    meta: &Metadata,
    regions: &[u16],
    region_names: &[String],
    objects: &[Placement],
    slots: &[Slot],
    range: [f32; 2],
    allowed: impl Fn(usize) -> bool,
) -> Inventory {
    let [min_y, max_y] = range;
    let mut out: Inventory = (0..region_names.len()).map(|_| BTreeMap::new()).collect();
    for p in objects {
        if p.position[1] < min_y || p.position[1] > max_y || !allowed(p.entity) {
            continue;
        }
        if let Some(b) = region_at(meta, regions, p.position[0], p.position[2]) {
            let e = &meta.types[p.entity];
            let row = out[b]
                .entry(kind(e))
                .or_default()
                .entry(display_name(e).to_owned())
                .or_default();
            row.entities.insert(p.entity);
            row.placements += 1;
        }
    }
    let mut slot_counts: BTreeMap<(usize, u32, u32), usize> = BTreeMap::new();
    let authored: BTreeMap<u32, usize> = meta
        .slot_biomes
        .iter()
        .filter_map(|(id, raw)| {
            let name = authored_region(raw, region_names)?;
            Some((
                id.parse().ok()?,
                region_names.iter().position(|n| n == name)?,
            ))
        })
        .collect();
    for s in slots {
        if s.position[1] < min_y || s.position[1] > max_y || s.density <= 0.0 {
            continue;
        }
        if let Some(b) = authored
            .get(&s.biome)
            .copied()
            .or_else(|| region_at(meta, regions, s.position[0], s.position[2]))
        {
            *slot_counts.entry((b, s.biome, s.mask)).or_default() += 1;
        }
    }
    for ((b, biome, mask), n) in slot_counts {
        if let Some(candidates) = meta.candidates.get(&biome.to_string()) {
            let mut names: BTreeMap<(Kind, String), std::collections::BTreeSet<usize>> =
                BTreeMap::new();
            for c in candidates.iter().filter(|c| {
                c.count > 0
                    && c.slot < 32
                    && mask & (1u32 << c.slot) != 0
                    && c.weight > 0.0
                    && allowed(c.entity)
            }) {
                let e = &meta.types[c.entity];
                names
                    .entry((kind(e), display_name(e).to_owned()))
                    .or_default()
                    .insert(c.entity);
            }
            for ((kind, name), ids) in names {
                let row = out[b].entry(kind).or_default().entry(name).or_default();
                row.entities.extend(ids);
                row.slots += n;
            }
        }
    }
    out
}

#[cfg(test)]
mod biome_tests {
    use super::*;
    #[test]
    fn shared_filters_remove_hidden_variants_from_biome_counts_and_selection_ids() {
        let meta = Metadata {
            game_id: String::new(),
            layers: Vec::new(),
            layer_names: Vec::new(),
            small_cave_names: Vec::new(),
            width: 2,
            height: 2,
            world_size: 8.0,
            origin: [0.0; 3],
            biomes: vec!["Test".into()],
            sources: vec![],
            slot_biomes: BTreeMap::new(),
            types: ["a", "b"]
                .into_iter()
                .map(|id| Entity {
                    id: id.into(),
                    name: "Shared".into(),
                    tech: "".into(),
                    prefab: "".into(),
                })
                .collect(),
            candidates: BTreeMap::from([(
                "1".into(),
                vec![
                    Candidate {
                        entity: 0,
                        count: 1,
                        weight: 1.0,
                        slot: 0,
                    },
                    Candidate {
                        entity: 1,
                        count: 1,
                        weight: 1.0,
                        slot: 0,
                    },
                ],
            )]),
        };
        let objects = [
            Placement {
                position: [1.0, 0.0, 1.0],
                entity: 0,
                source: 0,
            },
            Placement {
                position: [1.0, 0.0, 1.0],
                entity: 1,
                source: 0,
            },
        ];
        let slots = [Slot {
            position: [1.0, 0.0, 1.0],
            biome: 1,
            mask: 1,
            density: 1.0,
            source: 0,
        }];
        let filtered = inventory_for_regions_matching(
            &meta,
            &[0; 4],
            &["Test".into()],
            &objects,
            &slots,
            [-1.0, 1.0],
            |i| i == 0,
        );
        let row = &filtered[0][&Kind::Other]["Shared"];
        assert_eq!(row.placements, 1);
        assert_eq!(row.slots, 1);
        assert_eq!(row.entities, std::collections::BTreeSet::from([0]));
        let all = inventory_for_regions(
            &meta,
            &[0; 4],
            &["Test".into()],
            &objects,
            &slots,
            -1.0,
            1.0,
        );
        let row = &all[0][&Kind::Other]["Shared"];
        assert_eq!(row.placements, 2);
        assert_eq!(row.slots, 1);
        assert_eq!(row.entities.len(), 2);
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn biome_orientation_and_inventory() {
        if !assets::test_ready() {
            return;
        }
        let m: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        let g = assets::bytes("biomes.bin");
        assert_eq!(biome_at(&m, g, -2047.0, -2047.0), Some(g[0] as usize));
        assert_eq!(
            biome_at(&m, g, -2047.0, 2047.0),
            Some(g[(m.height - 1) * m.width] as usize)
        );
        assert_eq!(biome_at(&m, g, 2048.0, 0.0), None);
        let entity = m.types.iter().position(|e| e.tech == "Peeper").unwrap();
        let p = Placement {
            position: [0.0, -20.0, 0.0],
            entity,
            source: 0,
        };
        let regions: Vec<u16> = g.iter().map(|v| *v as u16).collect();
        let rows = inventory_for_regions(&m, &regions, &m.biomes, &[p], &[], -50.0, 0.0);
        let b = biome_at(&m, g, 0.0, 0.0).unwrap();
        assert_eq!(rows[b][&Kind::Fauna][&m.types[entity].name].placements, 1);
        assert!(
            inventory_for_regions(&m, &regions, &m.biomes, &[p], &[], -10.0, 0.0)[b].is_empty()
        );
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn biome_inventory_merges_candidate_variants_per_slot() {
        if !assets::test_ready() {
            return;
        }
        let mut m: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        let entity = m.types.iter().position(|e| e.tech == "Peeper").unwrap();
        m.candidates.insert(
            "99999".into(),
            vec![
                Candidate {
                    entity,
                    count: 1,
                    weight: 0.2,
                    slot: 4,
                },
                Candidate {
                    entity,
                    count: 1,
                    weight: 0.3,
                    slot: 4,
                },
            ],
        );
        let slot = Slot {
            position: [0.0, -20.0, 0.0],
            biome: 99999,
            mask: 16,
            density: 1.0,
            source: 0,
        };
        let grid = assets::bytes("biomes.bin");
        let b = biome_at(&m, grid, 0.0, 0.0).unwrap();
        let regions: Vec<u16> = grid.iter().map(|v| *v as u16).collect();
        let rows = inventory_for_regions(&m, &regions, &m.biomes, &[], &[slot], -100.0, 0.0);
        let entry = &rows[b][&Kind::Fauna][&m.types[entity].name];
        assert_eq!(entry.slots, 1);
        assert_eq!(entry.placements, 0);
    }
    #[test]
    fn below_zero_wrecks_and_bases_classify_structurally() {
        let entity = |prefab: &str| Entity {
            id: String::new(),
            name: String::new(),
            tech: String::new(),
            prefab: prefab.into(),
        };
        for (prefab, expected) in [
            (
                "WorldEntities/ShipWreck/ShipWreck1.prefab",
                Kind::LargeWreck,
            ),
            (
                "WorldEntities/ShipWreck/ShipWreck3.prefab",
                Kind::LargeWreck,
            ),
            (
                "WorldEntities/ShipWreck/crashed_ship_chunk_01.prefab",
                Kind::Wreck,
            ),
            (
                "WorldEntities/Alterra/AbandonedBases/AlterraBase1/Alterra_Base_1.prefab",
                Kind::Base,
            ),
            (
                "WorldEntities/Alterra/ResearchBase/Base_ResearchBase_03.prefab",
                Kind::Base,
            ),
        ] {
            assert_eq!(kind(&entity(prefab)), expected, "{prefab}");
        }
        assert_ne!(
            kind(&entity("WorldEntities/ShipWreck/ShipWreck_bed_wide.prefab")),
            Kind::LargeWreck
        );
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn game_prefab_groups() {
        if !assets::test_ready() {
            return;
        }
        let entity = |prefab: &str| Entity {
            id: String::new(),
            name: String::new(),
            tech: String::new(),
            prefab: prefab.into(),
        };
        assert_eq!(
            kind(&entity(
                "WorldEntities/Environment/Wrecks/ExplorableWreck_Grassy_14.prefab"
            )),
            Kind::LargeWreck
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Doodads/Debris/Wrecks/ExplorableWreckHull01.prefab"
            )),
            Kind::Wreck
        );
        assert_eq!(
            kind(&entity(
                "WorldEntities/Environment/Wrecks/EscapePod_2_BloodKelp.prefab"
            )),
            Kind::Lifepod
        );
        let m: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        for (tech, expected) in [
            ("Peeper", Kind::Fauna),
            ("PrecursorKey_Blue", Kind::Tablets),
            ("PrecursorKey_PurpleFragment", Kind::Tablets),
            ("Creepvine", Kind::Flora),
            ("Lithium", Kind::Material),
            ("LimestoneChunk", Kind::Outcrop),
            ("DrillableCopper", Kind::Outcrop),
        ] {
            assert!(
                m.types
                    .iter()
                    .filter(|e| e.tech == tech)
                    .all(|e| kind(e) == expected)
            );
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn lifepod_mask_cell_count() {
        if !assets::test_ready() {
            return;
        }
        assert_eq!(
            assets::bytes("lifepod-start-mask.bin")
                .iter()
                .filter(|p| **p != 0)
                .count(),
            1557
        );
    }
}

pub const REGION_NONE: u16 = u16::MAX;
pub fn region_at(meta: &Metadata, grid: &[u16], x: f32, z: f32) -> Option<usize> {
    let index = map_index(meta, x, z)?;
    grid.get(index)
        .copied()
        .filter(|v| *v != REGION_NONE)
        .map(|v| v as usize)
}
pub fn map_index(meta: &Metadata, x: f32, z: f32) -> Option<usize> {
    let u = (x - meta.origin[0]) / meta.world_size;
    let v = (z - meta.origin[2]) / meta.world_size;
    if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
        return None;
    }
    Some((v * meta.height as f32) as usize * meta.width + (u * meta.width as f32) as usize)
}
#[derive(Clone, Deserialize)]
pub struct CaveBatch {
    pub batch: [i32; 3],
    pub biome: String,
    pub layer: Option<String>,
}
/// Batch override biome at a point, when the override names a
/// surface biome. The game checks the batch override before the 2D
/// biome map; an override naming a cave biome is not a surface
/// region, so the raster stays authoritative there.
pub fn surface_batch_biome(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    pos: [f32; 3],
) -> Option<usize> {
    let name = batches.get(&batch_at(meta, pos))?;
    meta.biomes.iter().position(|biome| biome == name)
}
pub fn batch_at(meta: &Metadata, pos: [f32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| ((pos[i] - meta.origin[i]) / 160.0).floor() as i32)
}
// Prefer authored cave/batch membership when assigning objects to named map layers.
pub fn classify_layer(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    pos: [f32; 3],
    slot_biome: Option<&str>,
) -> MapLayer {
    if let Some(layer) = slot_biome.and_then(|name| meta.cave_layer(name)) {
        return layer;
    }
    if let Some(layer) = batches
        .get(&batch_at(meta, pos))
        .and_then(|name| meta.cave_layer(name))
    {
        return layer;
    }
    if pos[1] > 0.1 {
        MapLayer::Land
    } else {
        MapLayer::Surface
    }
}
// Choose stable representatives for dense cells without modifying the underlying placements.
pub fn stable_markers(
    indices: &[usize],
    position: impl Fn(usize) -> [f32; 3],
    cell_size: f32,
) -> Vec<usize> {
    let mut occupied = std::collections::HashSet::new();
    indices
        .iter()
        .copied()
        .filter(|i| {
            let p = position(*i);
            occupied.insert((
                (p[0] / cell_size).floor() as i32,
                (p[2] / cell_size).floor() as i32,
            ))
        })
        .collect()
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    #[test]
    fn unknown_game_id_fails_closed() {
        assert!(Game::from_id("subnautica-2").is_err());
        assert!(Game::from_id("").is_err());
        // Legacy unlabelled data is the original game, and only that.
        assert_eq!(Game::from_legacy_id(None), Ok(Game::Subnautica));
        assert_eq!(Game::from_legacy_id(Some("")), Ok(Game::Subnautica));
        assert!(Game::from_legacy_id(Some("below-zero-2")).is_err());
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"unknown",
            "width":2,"height":2,"world_size":4096.0,"origin":[0,0,0],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert!(meta.game().is_err());
        assert_eq!(meta.capabilities(), Capabilities::NONE);
    }
    #[test]
    fn capabilities_differ_per_game() {
        let sn = Game::Subnautica.capabilities();
        let bz = Game::BelowZero.capabilities();
        assert!(sn.save_files && sn.map_3d && sn.object_renders && sn.scanner_terrain);
        assert!(sn.example_plan && !bz.example_plan);
        // Fresh setup selections include textures for both games;
        // only Below Zero migrates an unversioned empty texture set,
        // because its texture default arrived after selections were
        // first saved.
        assert_eq!(sn.default_map_profile, "full-1m");
        assert_eq!(bz.default_map_profile, "full-1m");
        assert!(sn.default_map_textures && bz.default_map_textures);
        assert!(!sn.migrate_empty_texture_selection);
        assert!(bz.migrate_empty_texture_selection);
        assert!(!bz.save_files && !bz.map_3d && !bz.object_renders && !bz.scanner_terrain);
        assert!(Game::Subnautica.requires_file("aurora-shape.json"));
        assert!(!Game::BelowZero.requires_file("aurora-shape.json"));
        assert!(Game::BelowZero.requires_file("metadata.json"));
        assert_eq!(
            bz.deferred_features(),
            ["save files", "3D world map", "Map object renders"]
        );
        assert!(sn.deferred_features().is_empty());
    }
}

#[cfg(test)]
mod layer_tests {
    use super::*;
    #[test]
    fn below_zero_layer_labels_and_authored_tags_remain_game_specific() {
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"below-zero", "layer_names":["Land and ice","Surface","Deep biomes","Deep Lilypads","Crystal Caves","Fabricator Caverns"],
            "width":2,"height":2,"world_size":4096.0,"origin":[-2048,-3040,-2048],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert_eq!(meta.game(), Ok(Game::BelowZero));
        assert_eq!(meta.layer_name(MapLayer::DeepCaves), "Crystal Caves");
        let point = [100.0, -500.0, 100.0];
        let batches = BTreeMap::from([(batch_at(&meta, point), "CrystalCave_Inner".into())]);
        assert_eq!(
            classify_layer(&meta, &batches, point, None),
            MapLayer::DeepCaves
        );
        assert_eq!(
            classify_layer(&meta, &batches, point, Some("FabricatorCavern_Ground")),
            MapLayer::DeepestCaves
        );
        assert_eq!(
            meta.cave_layer("twistyBridges_Deep"),
            Some(MapLayer::ShallowCaves)
        );
        assert_eq!(meta.cave_layer("lilyPads_Deep"), Some(MapLayer::MidCaves));
        // The other game's tags never classify here.
        assert_eq!(meta.cave_layer("LostRiver_BonesField"), None);
        assert_eq!(meta.cave_layer("ILZCorridor"), None);
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn cave_tags_and_slot_override_route_to_layers() {
        if !assets::test_ready() {
            return;
        }
        let meta: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        let p = [0., -800., 0.];
        let batches = BTreeMap::from([(batch_at(&meta, p), "LostRiver_BonesField".into())]);
        assert_eq!(classify_layer(&meta, &batches, p, None), MapLayer::MidCaves);
        assert_eq!(
            classify_layer(&meta, &batches, p, Some("ILZCorridor")),
            MapLayer::DeepCaves
        );
        assert_eq!(
            classify_layer(&meta, &BTreeMap::new(), [0., 12., 0.], None),
            MapLayer::Land
        );
        assert_eq!(
            meta.cave_layer("JellyshroomCaves"),
            Some(MapLayer::ShallowCaves)
        );
        assert_eq!(meta.cave_layer("LavaLakes"), Some(MapLayer::DeepestCaves));
    }
    #[test]
    fn world_cells_keep_representatives_and_handle_negative_coordinates() {
        let points = [[1., 0., 1.], [2., 0., 2.], [-1., 0., -1.], [11., 0., 1.]];
        assert_eq!(
            stable_markers(&[0, 1, 2, 3], |i| points[i], 10.),
            vec![0, 2, 3]
        );
        assert_eq!(
            stable_markers(&[0, 1, 2, 3], |i| points[i], 10.),
            stable_markers(&[0, 1, 2, 3], |i| points[i], 10.)
        );
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn merged_numbered_prefabs_share_inventory_counts() {
        if !assets::test_ready() {
            return;
        }
        let m: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
        let fern: Vec<_> = m
            .types
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name.starts_with("Fern 0"))
            .map(|(i, _)| i)
            .collect();
        assert!(fern.len() > 1);
        let name = display_name(&m.types[fern[0]]);
        assert!(fern.iter().all(|i| display_name(&m.types[*i]) == name));
        let p: Vec<_> = fern
            .iter()
            .map(|i| Placement {
                position: [0.0, -10.0, 0.0],
                entity: *i,
                source: 0,
            })
            .collect();
        let regions: Vec<u16> = assets::bytes("biomes.bin")
            .iter()
            .map(|v| *v as u16)
            .collect();
        let rows = inventory_for_regions(&m, &regions, &m.biomes, &p, &[], -100.0, 0.0);
        let b = biome_at(&m, assets::bytes("biomes.bin"), 0.0, 0.0).unwrap();
        let row = &rows[b][&Kind::Flora][name];
        assert_eq!(row.placements, fern.len());
        assert_eq!(row.entities.len(), fern.len());
    }
}
