//! Shared game-data models, binary decoders, coordinate conversion, and map queries.
pub mod assets;
use serde::Deserialize;
use std::collections::BTreeMap;
#[derive(Clone, Deserialize)]
pub struct Metadata {
    #[serde(default)]
    pub game_id: String,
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
    pub fn is_below_zero(&self) -> bool {
        self.game_id == "below-zero"
    }
    pub fn layer_name(&self, index: usize) -> &str {
        self.layer_names
            .get(index)
            .map(String::as_str)
            .unwrap_or_else(|| LAYER_NAMES.get(index).copied().unwrap_or("Map"))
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
/// CSVEntitySpawner.GetPrefabForSlot divides each compatible weight by density,
/// preserving an empty outcome below total 1 and normalizing above it. All
/// competitors must be supplied, even if the caller only displays resources.
pub fn spawn_probabilities<'a>(
    candidates: &'a [Candidate],
    slot: &Slot,
) -> Vec<(&'a Candidate, f64)> {
    if !slot.density.is_finite() || slot.density <= 0. {
        return vec![];
    }
    let eligible = |c: &&Candidate| {
        c.slot < 32 && slot.mask & (1u32 << c.slot) != 0 && c.weight.is_finite() && c.weight > 0.
    };
    let denominator = candidates
        .iter()
        .filter(eligible)
        .map(|c| c.weight as f64 / slot.density as f64)
        .sum::<f64>()
        .max(1.);
    candidates
        .iter()
        .filter(eligible)
        .map(|c| (c, c.weight as f64 / slot.density as f64 / denominator))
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
// A slot is a possible spawn: compatibility does not imply the object exists in a save.
pub fn eligible(candidate: &Candidate, slot: &Slot) -> bool {
    slot.mask & (1 << candidate.slot) != 0 && slot.density > 0.0 && candidate.weight > 0.0
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn bundled_data_integrity() {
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
            Self::Precursor => "Alien",
            Self::Tablets => "Tablets",
            Self::Terrain => "Terrain / Rock",
            Self::Equipment => "Equipment",
            Self::Food => "Food / Water",
            Self::Flora => "Flora / Coral",
            Self::Material => "Materials",
            Self::Outcrop => "Outcrops / Deposits",
            Self::Fragment => "Fragments",
            Self::Base => "Bases",
            Self::Lifepod => "Lifepods",
            Self::LargeWreck => "Large Wrecks",
            Self::Wreck => "Wrecks / Debris",
            Self::Landmark => "Landmarks",
            Self::Other => "Other / Scenery",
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
    if let Some(entry) = catalog().get(&e.id) {
        return entry.kind;
    }
    let p = e.prefab.to_lowercase();
    let t = e.tech.to_lowercase();
    if e.name.to_lowercase().contains("rudimentary") && e.name.to_lowercase().contains("tablet") {
        Kind::Precursor
    } else if e.name.to_lowercase().contains("tablet") || t.starts_with("precursorkey") {
        Kind::Tablets
    } else if format!("{} {} {}", p, t, e.name.to_lowercase()).contains("precursor") {
        Kind::Precursor
    } else if p.contains("/eggs/") || t.ends_with("egg") || t.ends_with("eggundiscovered") {
        Kind::Eggs
    } else if p.contains("escapepod") || p.contains("lifepod") {
        Kind::Lifepod
    } else if p.contains("/abandonedbases/")
        || p.contains("/environment/precursor/")
        || p.contains("lostriverbase")
        || p.contains("lavacastlebase")
        || p.contains("/lavabase/")
        || p.contains("submarine/build")
    {
        Kind::Base
    } else if p.contains("/environment/wrecks/explorablewreck_") {
        Kind::LargeWreck
    } else if p.contains("/fragments/") || t.ends_with("fragment") {
        Kind::Fragment
    } else if p.contains("/wrecks/") || p.contains("/debris/") {
        Kind::Wreck
    } else if p.contains("/creatures/") || p.contains("/eggs/") {
        Kind::Fauna
    } else if [
        "limestonechunk",
        "sandstonechunk",
        "shalechunk",
        "basaltchunk",
    ]
    .contains(&t.as_str())
        || t.starts_with("drillable")
        || ["limestone", "sandstone", "shale", "basalt", "obsidian"]
            .iter()
            .any(|s| p.contains(s))
    {
        Kind::Outcrop
    } else if p.contains("/fragments/") || t.ends_with("fragment") {
        Kind::Fragment
    } else if p.contains("/natural/") {
        Kind::Material
    } else if [
        "/doodads/coral_reef/",
        "/doodads/coral_reef_light/",
        "/doodads/land/",
    ]
    .iter()
    .any(|s| p.contains(s))
        && ![
            "rock",
            "boulder",
            "entrance",
            "lower_plate",
            "connector",
            "stalactite",
            "collision",
        ]
        .iter()
        .any(|s| p.contains(s))
    {
        Kind::Flora
    } else if [
        "wreck",
        "escapepod",
        "precursor",
        "aurora",
        "abandoned",
        "degas",
        "alien",
    ]
    .iter()
    .any(|s| p.contains(s))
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
pub fn inventory(
    meta: &Metadata,
    grid: &[u8],
    objects: &[Placement],
    slots: &[Slot],
    min_y: f32,
    max_y: f32,
) -> Inventory {
    let regions: Vec<u16> = grid.iter().map(|v| *v as u16).collect();
    inventory_for_regions(meta, &regions, &meta.biomes, objects, slots, min_y, max_y)
}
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
            for c in candidates
                .iter()
                .filter(|c| mask & (1 << c.slot) != 0 && c.weight > 0.0 && allowed(c.entity))
            {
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

/// AssetStudio exports the texture vertically flipped: PNG row 0 is maximum Z.
pub fn lifepod_start_allowed(mask: &[u8], x: f32, z: f32) -> bool {
    if !(-2048.0..2048.0).contains(&x) || !(-2048.0..2048.0).contains(&z) {
        return false;
    }
    let col = ((x + 2048.0) / 8.0).floor() as usize;
    let row = 511 - ((z + 2048.0) / 8.0).floor() as usize;
    mask.get(row * 512 + col).is_some_and(|v| *v != 0)
}
#[cfg(test)]
mod biome_tests {
    use super::*;
    #[test]
    fn shared_filters_remove_hidden_variants_from_biome_counts_and_selection_ids() {
        let meta = Metadata {
            game_id: String::new(),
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
        let rows = inventory(&m, g, &[p], &[], -50.0, 0.0);
        let b = biome_at(&m, g, 0.0, 0.0).unwrap();
        assert_eq!(rows[b][&Kind::Fauna][&m.types[entity].name].placements, 1);
        assert!(inventory(&m, g, &[p], &[], -10.0, 0.0)[b].is_empty());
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
        let rows = inventory(&m, grid, &[], &[slot], -100.0, 0.0);
        let entry = &rows[b][&Kind::Fauna][&m.types[entity].name];
        assert_eq!(entry.slots, 1);
        assert_eq!(entry.placements, 0);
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
    fn lifepod_mask_orientation_and_boundaries() {
        if !assets::test_ready() {
            return;
        }
        let mut mask = vec![0; 512 * 512];
        mask[0] = 1;
        assert!(lifepod_start_allowed(&mask, -2047.0, 2047.0));
        assert!(!lifepod_start_allowed(&mask, -2047.0, -2047.0));
        assert!(!lifepod_start_allowed(&mask, 2048.0, 2047.0));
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
pub const LAYER_NAMES: [&str; 6] = [
    "Land",
    "Surface",
    "Jellyshroom caves",
    "Lost River",
    "Inactive Lava Zone",
    "Lava Lakes",
];
#[derive(Deserialize)]
pub struct CaveBatch {
    pub batch: [i32; 3],
    pub biome: String,
    pub layer: Option<String>,
}
pub fn cave_layer(name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    if name.starts_with("fabricatorcav") {
        Some(5)
    } else if name.starts_with("crystalcave") {
        Some(4)
    } else if name.starts_with("lilypads_deep") || name.starts_with("deeplilypads") {
        Some(3)
    } else if name.starts_with("twistybridges_deep")
        || name.starts_with("purplevents_deep")
        || name.starts_with("methaneicecave")
        || name.contains("jellyshroom")
    {
        Some(2)
    } else if name.contains("lostriver") || name.contains("lost-river") {
        Some(3)
    } else if name.starts_with("ilz") || name.contains("inactivelava") {
        Some(4)
    } else if name.contains("lava-lakes")
        || name.starts_with("lava")
        || name.starts_with("alz")
        || name.contains("activelava")
        || name.starts_with("emperor")
        || name.starts_with("prison")
    {
        Some(5)
    } else {
        None
    }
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
) -> usize {
    if let Some(layer) = slot_biome.and_then(cave_layer) {
        return layer;
    }
    if let Some(layer) = batches
        .get(&batch_at(meta, pos))
        .and_then(|s| cave_layer(s))
    {
        return layer;
    }
    if pos[1] > 0.1 { 0 } else { 1 }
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
mod layer_tests {
    use super::*;
    #[test]
    fn below_zero_layer_labels_and_authored_tags_remain_game_specific() {
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "game_id":"below-zero", "layer_names":["Land and ice","Surface","Deep biomes","Deep Lilypads","Crystal Caves","Fabricator Caverns"],
            "width":2,"height":2,"world_size":4096.0,"origin":[-2048,-3040,-2048],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}
        })).unwrap();
        assert!(meta.is_below_zero());
        assert_eq!(meta.layer_name(4), "Crystal Caves");
        let point = [100.0, -500.0, 100.0];
        let batches = BTreeMap::from([(batch_at(&meta, point), "CrystalCave_Inner".into())]);
        assert_eq!(classify_layer(&meta, &batches, point, None), 4);
        assert_eq!(
            classify_layer(&meta, &batches, point, Some("FabricatorCavern_Ground")),
            5
        );
        assert_eq!(cave_layer("twistyBridges_Deep"), Some(2));
        assert_eq!(cave_layer("lilyPads_Deep"), Some(3));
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
        assert_eq!(classify_layer(&meta, &batches, p, None), 3);
        assert_eq!(classify_layer(&meta, &batches, p, Some("ILZCorridor")), 4);
        assert_eq!(
            classify_layer(&meta, &BTreeMap::new(), [0., 12., 0.], None),
            0
        );
        assert_eq!(cave_layer("JellyshroomCaves"), Some(2));
        assert_eq!(cave_layer("LavaLakes"), Some(5));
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
        let rows = inventory(&m, assets::bytes("biomes.bin"), &p, &[], -100.0, 0.0);
        let b = biome_at(&m, assets::bytes("biomes.bin"), 0.0, 0.0).unwrap();
        let row = &rows[b][&Kind::Flora][name];
        assert_eq!(row.placements, fern.len());
        assert_eq!(row.entities.len(), fern.len());
    }
}
