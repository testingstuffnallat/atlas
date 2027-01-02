//! Local, validated game-data cache. No game content is embedded in this crate.
use crate::{CatalogEntry, CaveBatch, Game, MapLayer, Metadata, placements, slots};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// World/catalogue files every install needs. Terrain grids, mesh
/// and textures are separate artifacts and never block world load.
pub const REQUIRED_FILES: &[&str] = &[
    "metadata.json",
    "catalog.json",
    "objects.bin",
    "slots.bin",
    "cave-batches.json",
    "tech-info.json",
    "overlay-sites.json",
    "entity-identifiers.json",
    "object-capabilities.json",
];
/// Independent feature files: each is loaded only when present,
/// and an absent or invalid one degrades its overlay alone and
/// never blocks the world load. The failed-import record is the
/// user-facing surface for a failed section. Core files whose
/// consumers parse unconditionally (tech-info, overlay-sites,
/// entity-identifiers, object-capabilities) stay required.
pub const OPTIONAL_FEATURE_FILES: &[&str] = &[
    "alien-arch-links.json",
    "brine-pools.json",
    "placement-ids.json",
    "lifepod-start-mask.bin",
    "aurora-shape.json",
    "aurora-hazards.json",
    "sea-treader-paths.json",
    "mvb-placement.json",
    "mvb-placement-mask.bin",
];
/// Core terrain-grid rasters. Loaded only as a complete set
/// for compatibility; the active grids come from the composed view.
pub const GRID_FILES: &[&str] = &[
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
#[cfg(test)]
const PIXELS: usize = 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_CACHE_BYTES: u64 = 3 * 1024 * 1024 * 1024;
struct Store {
    root: PathBuf,
    files: BTreeMap<String, Box<[u8]>>,
    catalog: BTreeMap<String, crate::CatalogEntry>,
}
// At most one immutable cache per supported game. References remain valid across
// screen replacement, and repeated toggles do not accumulate more copies.
static STORES: [OnceLock<Store>; 2] = [OnceLock::new(), OnceLock::new()];
static ACTIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub fn select_profile(game: Game) {
    ACTIVE.store(game.index(), std::sync::atomic::Ordering::Release);
}
fn store() -> &'static OnceLock<Store> {
    &STORES[ACTIVE.load(std::sync::atomic::Ordering::Acquire)]
}
static LOAD_LOCK: Mutex<()> = Mutex::new(());

pub fn is_loaded() -> bool {
    store().get().is_some()
}
pub fn loaded_directory() -> Option<&'static Path> {
    store().get().map(|s| s.root.as_path())
}

/// Validate and install a completed local cache. Replacing an installed cache requires restarting.
pub fn load_directory(directory: &Path) -> Result<(), String> {
    let _guard = LOAD_LOCK
        .lock()
        .map_err(|_| "Data loader lock failed".to_string())?;
    let root = directory
        .canonicalize()
        .map_err(|e| format!("Cannot open data folder {}: {e}", directory.display()))?;
    if let Some(store) = store().get() {
        return if store.root == root {
            Ok(())
        } else {
            Err("Another data cache is already open. Restart Atlas to change it.".into())
        };
    }
    let candidate = read_directory(&root)?;
    store()
        .set(candidate)
        .map_err(|_| "Data cache is already open".to_string())
}

/// Check a cache without changing the running application.
pub fn validate_directory(directory: &Path) -> Result<(), String> {
    read_directory(directory).map(|_| ())
}

/// Assets can only be requested after `load_directory` succeeds.
pub fn bytes(name: &str) -> &'static [u8] {
    store()
        .get()
        .expect("The local game-data cache must be loaded before opening Atlas")
        .files
        .get(name)
        .unwrap_or_else(|| panic!("Unregistered game-data file: {name}"))
        .as_ref()
}
/// Optional datasets extend an existing cache without making older imports invalid.
pub fn optional_bytes(name: &str) -> Option<&'static [u8]> {
    store().get()?.files.get(name).map(|b| b.as_ref())
}
/// Stable placement ids parallel to objects.bin/slots.bin records:
/// object ids first, slot ids second.
pub type PlacementIdPair = (Vec<String>, Vec<String>);

/// Stable placement ids parallel to objects.bin/slots.bin
/// records, when the world section published them.
pub fn placement_ids() -> Option<&'static PlacementIdPair> {
    #[derive(Deserialize)]
    struct PlacementIds {
        #[serde(default)]
        objects: Vec<String>,
        #[serde(default)]
        slots: Vec<String>,
    }
    static CACHE: [OnceLock<Option<PlacementIdPair>>; 2] = [OnceLock::new(), OnceLock::new()];
    let index = ACTIVE.load(std::sync::atomic::Ordering::Acquire);
    CACHE[index]
        .get_or_init(|| {
            let bytes = optional_bytes("placement-ids.json")?;
            let parsed: PlacementIds = serde_json::from_slice(bytes).ok()?;
            Some((parsed.objects, parsed.slots))
        })
        .as_ref()
}

/// Visited/marker key for one object record: the stable id when
/// present, positional only as a v2 fallback.
pub fn object_key(index: usize) -> String {
    placement_ids()
        .and_then(|(objects, _)| objects.get(index).cloned())
        .unwrap_or_else(|| format!("object:{index}"))
}

/// Visited/marker key for one slot record.
pub fn slot_key(index: usize) -> String {
    placement_ids()
        .and_then(|(_, slots)| slots.get(index).cloned())
        .unwrap_or_else(|| format!("slot:{index}"))
}

/// Whether a complete core grid set is loaded. Active grids
/// normally come from the composed view instead.
pub fn has_grids() -> bool {
    GRID_FILES.iter().all(|name| optional_bytes(name).is_some())
}
pub fn text(name: &str) -> &'static str {
    std::str::from_utf8(bytes(name)).expect("Validated UTF-8 game-data JSON")
}

/// Explicit opt-in integration fixtures; no game files are built into test executables.
pub fn test_ready() -> bool {
    let loaded = is_loaded();
    #[cfg(any(test, feature = "game-data-tests"))]
    {
        if loaded {
            return true;
        }
        let Some(path) = std::env::var_os("ATLAS_TEST_DATA") else {
            // With the feature on, missing data is a failure, not a pass.
            #[cfg(feature = "game-data-tests")]
            panic!("game-data-tests enabled but ATLAS_TEST_DATA is not set");
            #[cfg(not(feature = "game-data-tests"))]
            return false;
        };
        if let Err(error) = load_directory(Path::new(&path)) {
            panic!("ATLAS_TEST_DATA is invalid: {error}");
        }
        true
    }
    #[cfg(not(any(test, feature = "game-data-tests")))]
    {
        loaded
    }
}

// Build and validate a candidate store before exposing any of its files to callers.
fn read_directory(directory: &Path) -> Result<Store, String> {
    let mut total = 0u64;
    #[derive(Deserialize)]
    struct WorldIdentity {
        #[serde(default)]
        game_id: String,
    }
    // Identity decides which files are required, so it is
    // resolved before anything is read; an unknown id fails
    // closed instead of inheriting another game's files.
    let identity = std::fs::File::open(directory.join("metadata.json"))
        .ok()
        .and_then(|f| serde_json::from_reader::<_, WorldIdentity>(std::io::BufReader::new(f)).ok())
        .map(|m| m.game_id);
    let game = Game::from_legacy_id(identity.as_deref())?;
    let mut paths = Vec::new();
    let mut catalog_path = None;
    for &name in REQUIRED_FILES.iter().chain(OPTIONAL_FEATURE_FILES.iter()) {
        if !game.requires_file(name) {
            continue;
        }
        if OPTIONAL_FEATURE_FILES.contains(&name) && !directory.join(name).exists() {
            continue;
        }
        let path = directory.join(name);
        let metadata = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("Missing or unreadable imported file {name}: {e}"))?;
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            return Err(format!("Imported file {name} must be a regular file"));
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(format!("Imported file {name} exceeds the supported size"));
        }
        total += metadata.len();
        if total > MAX_CACHE_BYTES {
            return Err("Imported data exceeds the supported cache size".into());
        }
        if name == "catalog.json" {
            catalog_path = Some(path);
        } else {
            paths.push((name.to_string(), path, metadata.len()));
        }
    }
    // A complete core grid set may ride along; a partial set is
    // ignored rather than blocking the world load.
    if GRID_FILES.iter().all(|name| {
        std::fs::symlink_metadata(directory.join(name))
            .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
    }) {
        for &name in GRID_FILES {
            let path = directory.join(name);
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|e| format!("Missing or unreadable imported file {name}: {e}"))?;
            if metadata.len() > MAX_FILE_BYTES {
                return Err(format!("Imported file {name} exceeds the supported size"));
            }
            total += metadata.len();
            if total > MAX_CACHE_BYTES {
                return Err("Imported data exceeds the supported cache size".into());
            }
            paths.push((name.to_string(), path, metadata.len()));
        }
    }
    let catalog_path = catalog_path.ok_or("Missing imported file catalog.json")?;
    let mut files = read_files_parallel(&paths)?;
    // An invalid optional feature file degrades its overlay
    // alone: drop it from the store instead of failing the
    // whole world load. The failed-import record is the
    // user-facing surface for the bad section; this log line is
    // the trace.
    // Per-file (arch ids, brine ids) for the files that passed.
    let mut feature_ids: BTreeMap<&str, (BTreeSet<String>, BTreeSet<String>)> = BTreeMap::new();
    // The vehicle-bay pair is one feature: half a pair disables
    // the overlay instead of failing validation on the missing
    // half.
    if files.contains_key("mvb-placement.json") != files.contains_key("mvb-placement-mask.bin") {
        eprintln!("Ignoring incomplete vehicle bay placement pair");
        files.remove("mvb-placement.json");
        files.remove("mvb-placement-mask.bin");
    }
    for &name in OPTIONAL_FEATURE_FILES {
        if name == "placement-ids.json" {
            continue;
        }
        if !files.contains_key(name) {
            continue;
        }
        if !matches!(name, "alien-arch-links.json" | "brine-pools.json") {
            if let Err(error) = validate_map_feature_file(name, &files) {
                eprintln!("Ignoring invalid optional {name}: {error}");
                files.remove(name);
                if name.starts_with("mvb-placement") {
                    files.remove("mvb-placement.json");
                    files.remove("mvb-placement-mask.bin");
                }
            }
            continue;
        }
        let Some(bytes) = files.get(name) else {
            continue;
        };
        let parsed = serde_json::from_slice::<Value>(bytes)
            .map_err(|error| error.to_string())
            .and_then(|value| validate_feature_file(name, &value).map(|_| value));
        match parsed {
            Ok(value) => {
                let ids = |key: &str| {
                    value[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|row| row["id"].as_str().map(str::to_owned))
                        .collect()
                };
                feature_ids.insert(name, (ids("arches"), ids("brine_pools")));
            }
            Err(error) => {
                eprintln!("Ignoring invalid optional {name}: {error}");
                files.remove(name);
            }
        }
    }
    // Arch/brine ids must stay unique across the pair; a clash
    // drops the brine source.
    let arch_ids = feature_ids
        .get("alien-arch-links.json")
        .map(|(arches, _)| arches);
    if let (Some(arch_ids), Some((_, brine_ids))) = (arch_ids, feature_ids.get("brine-pools.json"))
        && brine_ids.iter().any(|id| arch_ids.contains(id))
    {
        eprintln!("Ignoring brine-pools.json: duplicate world feature ID");
        files.remove("brine-pools.json");
    }
    let manifest = directory.join("manifest.json");
    if manifest.exists() {
        validate_manifest(&manifest)?;
    }
    let catalog = read_catalog(&catalog_path)?;
    validate_files_with_catalog(&files, &catalog)?;
    Ok(Store {
        catalog,
        root: directory.to_path_buf(),
        files,
    })
}
fn read_files_parallel(
    paths: &[(String, PathBuf, u64)],
) -> Result<BTreeMap<String, Box<[u8]>>, String> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .clamp(1, 4)
        .min(paths.len());
    let chunk_size = paths.len().div_ceil(workers);
    std::thread::scope(|scope| {
        let handles: Vec<_> = paths
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|(name, path, expected_len)| {
                            let bytes = std::fs::read(path).map_err(|error| {
                                format!("Cannot read imported file {name}: {error}")
                            })?;
                            if bytes.len() as u64 != *expected_len {
                                return Err(format!("Imported file {name} changed while loading"));
                            }
                            Ok((name.clone(), bytes.into_boxed_slice()))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
            })
            .collect();
        let mut files = BTreeMap::new();
        for handle in handles {
            let loaded = handle
                .join()
                .map_err(|_| "Imported file reader stopped unexpectedly".to_string())??;
            files.extend(loaded);
        }
        Ok(files)
    })
}
fn read_catalog(path: &Path) -> Result<BTreeMap<String, crate::CatalogEntry>, String> {
    let file =
        std::fs::File::open(path).map_err(|e| format!("Cannot read imported catalog.json: {e}"))?;
    serde_json::from_reader(std::io::BufReader::new(file))
        .map_err(|e| format!("Invalid imported catalog.json: {e}"))
}
/// Only the schema is needed here. Ignore file hashes while streaming rather than
/// allocating tens of thousands of JSON values for large texture/tile imports.
fn validate_manifest(path: &Path) -> Result<(), String> {
    use std::io::{BufReader, Read};
    let file =
        std::fs::File::open(path).map_err(|e| format!("Cannot read import manifest: {e}"))?;
    if file
        .metadata()
        .map_err(|e| format!("Cannot inspect import manifest: {e}"))?
        .len()
        > MAX_MANIFEST_BYTES
    {
        return Err("Import manifest exceeds the supported size".into());
    }
    #[derive(Deserialize)]
    struct Header {
        format_version: Option<u64>,
    }
    let header: Header = serde_json::from_reader(BufReader::new(file.take(MAX_MANIFEST_BYTES + 1)))
        .map_err(|e| format!("Invalid import manifest: {e}"))?;
    if header.format_version != Some(2) {
        return Err("Unsupported import format; reimport in Basic Setup".into());
    }
    Ok(())
}
fn fail(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}
fn json<T: serde::de::DeserializeOwned>(
    files: &BTreeMap<String, Box<[u8]>>,
    name: &str,
) -> Result<T, String> {
    serde_json::from_slice(&files[name]).map_err(|e| format!("Invalid imported {name}: {e}"))
}
fn length(files: &BTreeMap<String, Box<[u8]>>, name: &str, expected: usize) -> Result<(), String> {
    fail(
        files[name].len() == expected,
        format!("Invalid size for imported {name}; expected {expected} bytes"),
    )
}
fn floats<'a>(data: &'a [u8], name: &str) -> Result<impl Iterator<Item = f32> + 'a, String> {
    fail(
        data.len().is_multiple_of(4),
        format!("Truncated float data in {name}"),
    )?;
    Ok(data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b)))
}
fn coordinates(values: impl IntoIterator<Item = f32>, label: &str) -> Result<(), String> {
    fail(
        values.into_iter().all(f32::is_finite),
        format!("Non-finite coordinates in {label}"),
    )
}
/// Validate one split feature file (`alien-arch-links.json` or
/// `brine-pools.json`). Returns the record ids, for cross-file
/// duplicate checks.
fn validate_feature_file(name: &str, value: &Value) -> Result<BTreeSet<String>, String> {
    match name {
        "alien-arch-links.json" => validate_feature_records(value, &["arches"]),
        "brine-pools.json" => validate_feature_records(value, &["brine_pools"]),
        _ => Err("Unknown optional feature file".into()),
    }
}

fn validate_feature_records(value: &Value, keys: &[&str]) -> Result<BTreeSet<String>, String> {
    fail(
        value["schema_version"].as_u64() == Some(1),
        "Unsupported world features schema",
    )?;
    let coords = |v: &Value| {
        v.as_array().is_some_and(|a| {
            a.len() == 3
                && a.iter().all(|v| {
                    v.as_f64()
                        .is_some_and(|n| n.is_finite() && n.abs() < 20000.0)
                })
        })
    };
    let mut ids = BTreeSet::new();
    for &key in keys {
        let rows = value[key]
            .as_array()
            .ok_or("Missing world feature records")?;
        fail(rows.len() <= 100000, "Too many world features")?;
        for row in rows {
            let id = row["id"].as_str().ok_or("Missing world feature ID")?;
            fail(
                !id.is_empty() && ids.insert(id.to_owned()),
                "Duplicate world feature ID",
            )?;
            for field in ["name", "prefab", "source"] {
                fail(row[field].is_string(), "Missing world feature description")?;
            }
            if key == "arches" {
                fail(coords(&row["position_xyz"]), "Invalid arch position")?;
                fail(
                    row.get("destination_xyz").is_none_or(coords),
                    "Invalid arch destination",
                )?;
                fail(row["identifier"].is_string(), "Missing arch identifier")?;
            } else {
                fail(
                    row["acidic"].is_boolean() && row["bounds_source"].is_string(),
                    "Missing brine volume information",
                )?;
                fail(
                    row["corners_xyz"]
                        .as_array()
                        .is_some_and(|a| a.len() == 8 && a.iter().all(coords)),
                    "Invalid brine volume corners",
                )?;
            }
        }
    }
    Ok(ids)
}
/// Validate one optional map feature file in isolation, so an
/// absent or invalid one degrades its overlay alone. The
/// vehicle-bay JSON and mask are one feature: either half alone
/// is invalid here (read_directory drops the pair), never a
/// panic on the missing half.
fn validate_map_feature_file(
    name: &str,
    files: &BTreeMap<String, Box<[u8]>>,
) -> Result<(), String> {
    match name {
        "lifepod-start-mask.bin" => {
            length(files, name, 512 * 512)?;
            fail(
                files[name].iter().all(|v| *v <= 1),
                format!("Invalid binary mask in {name}"),
            )
        }
        "mvb-placement.json" | "mvb-placement-mask.bin" => {
            #[derive(Deserialize)]
            struct Mask {
                width: usize,
                height: usize,
                world_size: f32,
                origin_xz: [f32; 2],
                mask_orientation: String,
            }
            fail(
                files.contains_key("mvb-placement.json")
                    && files.contains_key("mvb-placement-mask.bin"),
                "Incomplete vehicle bay placement pair",
            )?;
            fail(
                files["mvb-placement-mask.bin"].iter().all(|v| *v <= 1),
                "Invalid binary mask in mvb-placement-mask.bin",
            )?;
            let mask: Mask = json(files, "mvb-placement.json")?;
            fail(
                mask.width > 0
                    && mask.height > 0
                    && mask.width <= 4096
                    && mask.height <= 4096
                    && mask.world_size.is_finite()
                    && mask.world_size > 0.0
                    && mask.mask_orientation == "row0-maxZ",
                "Invalid vehicle bay map metadata",
            )?;
            coordinates(mask.origin_xz, "vehicle bay map")?;
            length(files, "mvb-placement-mask.bin", mask.width * mask.height)
        }
        "aurora-shape.json" => {
            #[derive(Deserialize)]
            struct Footprint {
                polygons: Vec<Vec<[f32; 2]>>,
                intact_polygons: Vec<Vec<[f32; 2]>>,
            }
            let shape: Footprint = json(files, name)?;
            fail(
                !shape.polygons.is_empty() && !shape.intact_polygons.is_empty(),
                "Missing Aurora outline",
            )?;
            for ring in shape.polygons.iter().chain(&shape.intact_polygons) {
                fail(ring.len() >= 3, "Invalid Aurora outline ring")?;
                coordinates(ring.iter().flatten().copied(), "Aurora outline")?;
            }
            Ok(())
        }
        "aurora-hazards.json" => {
            #[derive(Deserialize)]
            struct Radius {
                center_xyz: [f32; 3],
                start_radius: f32,
                max_radius: f32,
            }
            #[derive(Deserialize)]
            struct Explosion {
                center_xyz: [f32; 3],
                damage_radius: f32,
                force_radius: f32,
            }
            #[derive(Deserialize)]
            struct Hazards {
                radiation: Radius,
                explosion: Explosion,
            }
            let hazards: Hazards = json(files, name)?;
            coordinates(hazards.radiation.center_xyz, "radiation center")?;
            coordinates(hazards.explosion.center_xyz, "explosion center")?;
            fail(
                [
                    hazards.radiation.start_radius,
                    hazards.radiation.max_radius,
                    hazards.explosion.damage_radius,
                    hazards.explosion.force_radius,
                ]
                .into_iter()
                .all(|r| r.is_finite() && r >= 0.0)
                    && hazards.radiation.max_radius >= hazards.radiation.start_radius,
                "Invalid hazard radius",
            )
        }
        "sea-treader-paths.json" => {
            #[derive(Deserialize)]
            struct Route {
                name: String,
                points_xyz: Vec<[f32; 3]>,
                #[serde(default)]
                grazing_ranges: Vec<f32>,
                #[serde(default)]
                grazing_times: Vec<f32>,
            }
            #[derive(Deserialize)]
            struct Routes {
                paths: Vec<Route>,
                #[serde(default)]
                min_leash_distance: f32,
            }
            let routes: Routes = json(files, name)?;
            fail(
                routes.min_leash_distance.is_finite() && routes.min_leash_distance >= 0.0,
                "Invalid Sea Treader route",
            )?;
            for route in routes.paths {
                fail(
                    !route.name.is_empty()
                        && route.points_xyz.len() >= 2
                        && (route.grazing_ranges.is_empty()
                            || route.grazing_ranges.len() == route.points_xyz.len())
                        && (route.grazing_times.is_empty()
                            || route.grazing_times.len() == route.points_xyz.len())
                        && route
                            .grazing_ranges
                            .iter()
                            .chain(&route.grazing_times)
                            .all(|v| v.is_finite() && *v >= 0.0),
                    "Invalid Sea Treader route",
                )?;
                coordinates(route.points_xyz.into_iter().flatten(), "Sea Treader route")?;
            }
            Ok(())
        }
        _ => Err("Unknown optional feature file".into()),
    }
}
// Check cross-file indexes and binary shapes before map code assumes they are trustworthy.
#[cfg(test)]
fn validate_files(files: &BTreeMap<String, Box<[u8]>>) -> Result<(), String> {
    let catalog: BTreeMap<String, CatalogEntry> = json(files, "catalog.json")?;
    validate_files_with_catalog(files, &catalog)
}
fn validate_files_with_catalog(
    files: &BTreeMap<String, Box<[u8]>>,
    catalog: &BTreeMap<String, CatalogEntry>,
) -> Result<(), String> {
    // Optional alien-arch/brine files are validated and dropped
    // individually in read_directory; they never gate core load.
    let meta: Metadata = json(files, "metadata.json")?;
    meta.game()?;
    fail(
        meta.layer_names.is_empty()
            || meta.layer_names.len() == MapLayer::MAJOR.len()
                && meta.layer_names.iter().all(|n| !n.is_empty()),
        "Invalid imported map layer names",
    )?;
    // Importer-supplied layer definitions, when present, must be the
    // six major layers in storage order with bounded tag matchers.
    fail(
        meta.layers.is_empty()
            || meta.layers.len() == MapLayer::MAJOR.len()
                && meta
                    .layers
                    .iter()
                    .zip(MapLayer::MAJOR)
                    .all(|(definition, layer)| {
                        definition.id == layer.id()
                            && definition.storage == layer.storage_file().unwrap_or_default()
                            && !definition.name.is_empty()
                            && definition.name.len() <= 128
                            && definition.biome_prefixes.len() <= 16
                            && definition.biome_contains.len() <= 16
                            && definition
                                .biome_prefixes
                                .iter()
                                .chain(&definition.biome_contains)
                                .all(|tag| !tag.is_empty() && tag.len() <= 64)
                    }),
        "Invalid imported map layer definitions",
    )?;
    fail(
        meta.small_cave_names.len() <= 15 && meta.small_cave_names.iter().all(|n| !n.is_empty()),
        "Invalid imported cave group names",
    )?;
    // Terrain grids are optional at world load. A partial grid set
    // in the file map is an error here; read_directory strips a
    // partial on-disk set before validation.
    let grid_count = GRID_FILES
        .iter()
        .filter(|name| files.contains_key(**name))
        .count();
    fail(
        grid_count == 0 || grid_count == GRID_FILES.len(),
        "Incomplete Terrain Grid",
    )?;
    let grids_present = grid_count == GRID_FILES.len();
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Terrain dimensions overflow")?;
    fail(
        meta.world_size == 4096.0
            && if grids_present {
                [1024, 2048, 4096].contains(&meta.width) && meta.height == meta.width
            } else {
                (meta.width == 0 && meta.height == 0)
                    || [1024, 2048, 4096].contains(&meta.width) && meta.height == meta.width
            },
        "Unsupported imported map dimensions; import a supported game version",
    )?;
    coordinates(meta.origin, "metadata origin")?;
    fail(
        !meta.types.is_empty()
            && !meta.sources.is_empty()
            && !meta.biomes.is_empty()
            && meta.biomes.len() <= 256
            && meta
                .biomes
                .iter()
                .any(|s| s == meta.capabilities().void_biome),
        "Incomplete imported metadata",
    )?;
    let ids: BTreeSet<_> = meta.types.iter().map(|e| e.id.as_str()).collect();
    fail(
        ids.len() == meta.types.len() && !ids.contains(""),
        "Duplicate or empty prefab identifiers in metadata",
    )?;
    if grids_present {
        length(files, "biomes.bin", pixels)?;
        fail(
            files["biomes.bin"]
                .iter()
                .all(|i| (*i as usize) < meta.biomes.len()),
            "Invalid biome index",
        )?;
    }
    fail(
        catalog.len() == ids.len() && ids.iter().all(|id| catalog.contains_key(*id)),
        "Catalogue does not match imported object identifiers",
    )?;
    // Capabilities describe exactly the imported map object types.
    // Entity identifiers are a superset: Item Properties also merges
    // prefab classId -> TechType identities for inventory-only
    // prefabs (seeds and other items that never appear as map object
    // types) so save inventories can resolve them. Every map object
    // id must still be present, and extra entries are shape-checked
    // below like the rest; requiring exact equality here made a
    // correct Item Properties reimport break map loading.
    for (name, fields, exact) in [
        (
            "object-capabilities.json",
            &[
                "Pickupable",
                "Scannable",
                "Interactive",
                "Item",
                "PDA",
                "DataBox",
                "Fragment",
                "Fauna",
                "Flora",
                "Scenery",
                "Technical",
            ][..],
            true,
        ),
        (
            "entity-identifiers.json",
            &["tech_name", "tech_id"][..],
            false,
        ),
    ] {
        let entries: BTreeMap<String, Value> = json(files, name)?;
        fail(
            (!exact || entries.len() == ids.len())
                && ids.iter().all(|id| entries.contains_key(*id)),
            format!("{name} does not match imported object identifiers"),
        )?;
        for value in entries.values() {
            let entry = value
                .as_object()
                .ok_or_else(|| format!("Invalid object entry in {name}"))?;
            for field in fields {
                fail(
                    entry.contains_key(*field),
                    format!("Missing {field} in {name}"),
                )?;
            }
            if name == "object-capabilities.json" {
                fail(
                    fields
                        .iter()
                        .all(|field| entry[*field].is_boolean() || entry[*field].is_null()),
                    "Invalid capability flag",
                )?;
            } else {
                fail(
                    (entry["tech_name"].is_string() || entry["tech_name"].is_null())
                        && (entry["tech_id"]
                            .as_u64()
                            .is_some_and(|id| id <= u32::MAX as u64)
                            || entry["tech_id"].is_null()),
                    "Invalid TechType identifier",
                )?;
            }
        }
    }
    for candidates in meta.candidates.values() {
        for c in candidates {
            fail(
                c.entity < meta.types.len() && c.slot < 5 && c.weight.is_finite() && c.weight > 0.0,
                "Invalid spawn candidate reference",
            )?;
        }
    }
    for object in placements(&files["objects.bin"])? {
        fail(
            object.entity < meta.types.len() && object.source < meta.sources.len(),
            "Invalid placement reference",
        )?;
        coordinates(object.position, "object placement")?;
    }
    for slot in slots(&files["slots.bin"])? {
        fail(
            slot.source < meta.sources.len()
                && slot.mask > 0
                && slot.mask < 32
                && slot.density.is_finite()
                && slot.density >= 0.0,
            "Invalid spawn slot",
        )?;
        coordinates(slot.position, "spawn slot")?;
    }
    let batches: Vec<CaveBatch> = json(files, "cave-batches.json")?;
    fail(!batches.is_empty(), "Missing cave batch classifications")?;
    if grids_present {
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            length(files, name, pixels * 4)?;
            fail(
                floats(&files[name], name)?.all(|h| !h.is_infinite()),
                format!("Infinite height in {name}"),
            )?;
        }
        let offsets_data = &files["cave-interval-offsets.bin"];
        length(files, "cave-interval-offsets.bin", (pixels + 1) * 4)?;
        let offsets: Vec<_> = offsets_data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b) as usize)
            .collect();
        let pairs_data = &files["cave-intervals.bin"];
        fail(
            pairs_data.len().is_multiple_of(8),
            "Truncated cave interval pair",
        )?;
        let pairs_count = pairs_data.len() / 8;
        fail(
            offsets[0] == 0
                && *offsets.last().unwrap() == pairs_count
                && offsets.windows(2).all(|p| p[0] <= p[1]),
            "Invalid cave interval offsets",
        )?;
        for pair in pairs_data.as_chunks::<8>().0 {
            let floor = f32::from_le_bytes(pair[..4].try_into().unwrap());
            let ceiling = f32::from_le_bytes(pair[4..].try_into().unwrap());
            fail(
                floor.is_finite() && ceiling.is_finite() && ceiling > floor,
                "Invalid cave floor/ceiling interval",
            )?;
        }
        length(files, "small-cave-groups.bin", pairs_count)?;
        length(files, "small-cave-surface-groups.bin", pixels)?;
        for name in ["small-cave-groups.bin", "small-cave-surface-groups.bin"] {
            fail(
                files[name].iter().all(|g| *g <= 15),
                "Invalid small cave group",
            )?;
        }
        let surface = &files["depth-surface.bin"];
        let ceilings = &files["small-cave-surface-ceilings.bin"];
        for (i, group) in files["small-cave-surface-groups.bin"].iter().enumerate() {
            if *group > 0 {
                let floor = f32::from_le_bytes(surface[i * 4..i * 4 + 4].try_into().unwrap());
                let ceiling = f32::from_le_bytes(ceilings[i * 4..i * 4 + 4].try_into().unwrap());
                fail(
                    floor.is_finite() && ceiling.is_finite() && ceiling >= floor,
                    "Invalid open-floor cave heights",
                )?;
            }
        }
    }
    // Optional map feature files validate only when present;
    // read_directory drops an invalid one instead of gating the
    // world load on it.
    for name in [
        "lifepod-start-mask.bin",
        "aurora-shape.json",
        "aurora-hazards.json",
        "sea-treader-paths.json",
        "mvb-placement.json",
        "mvb-placement-mask.bin",
    ] {
        if files.contains_key(name) {
            validate_map_feature_file(name, files)?;
        }
    }
    #[derive(Deserialize)]
    struct Site {
        id: String,
        kind: String,
        name: String,
        position_xyz: [f32; 3],
        prefab: String,
        source: String,
        properties: BTreeMap<String, String>,
    }
    #[derive(Deserialize)]
    struct Sites {
        sites: Vec<Site>,
    }
    let sites: Sites = json(files, "overlay-sites.json")?;
    for site in sites.sites {
        coordinates(site.position_xyz, "overlay site")?;
        fail(
            !site.id.is_empty()
                && matches!(
                    site.kind.as_str(),
                    "ThermalVent" | "Geyser" | "PDA" | "DataBox"
                ),
            "Invalid overlay site identifier",
        )?;
        let _ = (site.name, site.prefab, site.source, site.properties);
    }
    let stats: Value = json(files, "tech-info.json")?;
    fail(
        stats["by_entity"].is_object() && stats["by_tech"].is_object(),
        "Invalid TechType information tables",
    )?;
    Ok(())
}

pub fn catalog() -> &'static BTreeMap<String, crate::CatalogEntry> {
    &store().get().expect("Loaded game catalog").catalog
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parallel_file_loading_checks_the_expected_size() {
        let root =
            std::env::temp_dir().join(format!("atlas-assets-parallel-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let mut paths = Vec::new();
        for index in 0..5 {
            let name = format!("file-{index}.bin");
            let path = root.join(&name);
            let bytes = vec![index as u8; index + 1];
            std::fs::write(&path, &bytes).unwrap();
            paths.push((name, path, bytes.len() as u64));
        }
        let files = read_files_parallel(&paths).unwrap();
        assert_eq!(files.len(), paths.len());
        assert!(paths.iter().all(|(name, _, _)| files.contains_key(name)));

        paths[0].2 += 1;
        assert!(
            read_files_parallel(&paths)
                .unwrap_err()
                .contains("changed while loading")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[ignore = "requires a local manifest in ATLAS_TEST_MANIFEST"]
    fn explicit_local_manifest_is_read_without_loading_or_mutating_cache() {
        if let Some(path) = std::env::var_os("ATLAS_TEST_MANIFEST") {
            validate_manifest(Path::new(&path)).unwrap();
        }
    }
    fn fixture() -> BTreeMap<String, Box<[u8]>> {
        let mut files = BTreeMap::new();
        let mut put = |name: &str, value: Value| {
            files.insert(
                name.to_string(),
                serde_json::to_vec(&value).unwrap().into_boxed_slice(),
            );
        };
        put(
            "metadata.json",
            serde_json::json!({"width":1024,"height":1024,"world_size":4096.0,"origin":[0,0,0],"biomes":["void"],"types":[{"id":"fixture","name":"Fixture","tech":"","prefab":"Fixture.prefab"}],"sources":["fixture"],"slot_biomes":{},"candidates":{}}),
        );
        put(
            "catalog.json",
            serde_json::json!({"fixture":{"name":"Fixture","kind":"Other","original_name":"Fixture"}}),
        );
        put(
            "object-capabilities.json",
            serde_json::json!({"fixture":{"Pickupable":null,"Scannable":null,"Interactive":null,"Item":null,"PDA":false,"DataBox":false,"Fragment":false,"Fauna":false,"Flora":false,"Scenery":true,"Technical":false}}),
        );
        put(
            "entity-identifiers.json",
            serde_json::json!({"fixture":{"tech_name":null,"tech_id":null}}),
        );
        put(
            "cave-batches.json",
            serde_json::json!([{"batch":[0,0,0],"biome":"fixture","layer":null}]),
        );
        put(
            "tech-info.json",
            serde_json::json!({"by_entity":{},"by_tech":{}}),
        );
        put(
            "aurora-shape.json",
            serde_json::json!({"polygons":[[[0,0],[1,0],[0,1]]],"intact_polygons":[[[0,0],[1,0],[0,1]]]}),
        );
        put("overlay-sites.json", serde_json::json!({"sites":[]}));
        put(
            "aurora-hazards.json",
            serde_json::json!({"radiation":{"center_xyz":[0,0,0],"start_radius":1,"max_radius":2},"explosion":{"center_xyz":[0,0,0],"damage_radius":1,"force_radius":2}}),
        );
        put("sea-treader-paths.json", serde_json::json!({"paths":[]}));
        put(
            "mvb-placement.json",
            serde_json::json!({"width":2,"height":2,"world_size":4096,"origin_xz":[0,0],"mask_orientation":"row0-maxZ"}),
        );
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            files.insert(name.into(), vec![0; PIXELS * 4].into_boxed_slice());
        }
        for (name, size) in [
            ("objects.bin", 0),
            ("slots.bin", 0),
            ("biomes.bin", PIXELS),
            ("small-cave-surface-groups.bin", PIXELS),
            ("lifepod-start-mask.bin", 512 * 512),
            ("mvb-placement-mask.bin", 4),
            ("small-cave-groups.bin", 1),
        ] {
            files.insert(name.into(), vec![0; size].into_boxed_slice());
        }
        let mut offsets = vec![0; (PIXELS + 1) * 4];
        for b in offsets[4..].as_chunks_mut::<4>().0 {
            b.copy_from_slice(&1u32.to_le_bytes());
        }
        files.insert(
            "cave-interval-offsets.bin".into(),
            offsets.into_boxed_slice(),
        );
        files.insert(
            "cave-intervals.bin".into(),
            [-10.0f32, 0.0]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        files
    }
    #[test]
    fn world_loads_without_terrain_grids() {
        let mut files = fixture();
        for name in GRID_FILES {
            files.remove(*name);
        }
        validate_files(&files).unwrap();
        // Zero grid dimensions are valid with no grids.
        let mut meta: Value = serde_json::from_slice(&files["metadata.json"]).unwrap();
        meta["width"] = 0.into();
        meta["height"] = 0.into();
        files.insert(
            "metadata.json".into(),
            serde_json::to_vec(&meta).unwrap().into_boxed_slice(),
        );
        validate_files(&files).unwrap();
        // A partial grid set in the file map is rejected; the
        // on-disk loader strips partial sets instead.
        files.insert("biomes.bin".into(), vec![0; PIXELS].into_boxed_slice());
        assert!(
            validate_files(&files)
                .unwrap_err()
                .contains("Incomplete Terrain Grid")
        );
        // On disk, no grids and partial grids both validate.
        let root =
            std::env::temp_dir().join(format!("atlas-assets-no-grids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        for (name, data) in fixture() {
            if !GRID_FILES.contains(&name.as_str()) {
                std::fs::write(root.join(name), data).unwrap();
            }
        }
        assert!(validate_directory(&root).is_ok());
        std::fs::write(root.join("biomes.bin"), vec![0; PIXELS]).unwrap();
        assert!(validate_directory(&root).is_ok());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn entity_identifiers_may_carry_extra_prefab_identities() {
        // Item Properties merges prefab identities for inventory-only
        // prefabs that are not map object types; that superset must
        // load, while a missing map object id still fails and
        // capabilities stay exact.
        let mut files = fixture();
        let mut identifiers: Value =
            serde_json::from_slice(&files["entity-identifiers.json"]).unwrap();
        identifiers["seed-prefab"] = serde_json::json!({
            "tech_name": "FixtureSeed",
            "tech_id": null,
            "prefab_id": "seed-prefab",
            "source": "prefab_data"
        });
        files.insert(
            "entity-identifiers.json".into(),
            serde_json::to_vec(&identifiers).unwrap().into_boxed_slice(),
        );
        validate_files(&files).unwrap();

        identifiers.as_object_mut().unwrap().remove("fixture");
        files.insert(
            "entity-identifiers.json".into(),
            serde_json::to_vec(&identifiers).unwrap().into_boxed_slice(),
        );
        assert!(
            validate_files(&files)
                .unwrap_err()
                .contains("entity-identifiers.json does not match")
        );

        let mut files = fixture();
        let mut capabilities: Value =
            serde_json::from_slice(&files["object-capabilities.json"]).unwrap();
        capabilities["seed-prefab"] = capabilities["fixture"].clone();
        files.insert(
            "object-capabilities.json".into(),
            serde_json::to_vec(&capabilities)
                .unwrap()
                .into_boxed_slice(),
        );
        assert!(
            validate_files(&files)
                .unwrap_err()
                .contains("object-capabilities.json does not match")
        );
    }
    #[test]
    fn below_zero_cache_does_not_require_original_game_overlay_files() {
        let mut files = fixture();
        let mut metadata: Value = serde_json::from_slice(&files["metadata.json"]).unwrap();
        metadata["game_id"] = Value::String("below-zero".into());
        metadata["biomes"] = serde_json::json!(["waterVoid"]);
        metadata["layer_names"] = serde_json::json!([
            "Land and ice",
            "Surface",
            "Deep biomes",
            "Deep Lilypads",
            "Crystal Caves",
            "Fabricator Caverns"
        ]);
        files.insert(
            "metadata.json".into(),
            serde_json::to_vec(&metadata).unwrap().into_boxed_slice(),
        );
        for name in [
            "lifepod-start-mask.bin",
            "aurora-shape.json",
            "aurora-hazards.json",
            "sea-treader-paths.json",
            "mvb-placement.json",
            "mvb-placement-mask.bin",
        ] {
            files.remove(name);
        }
        validate_files(&files).unwrap();
    }
    #[test]
    fn map_loads_without_each_optional_feature_file() {
        // A failed small section (Aurora Hazards and friends)
        // degrades its overlay alone: absent, half-present and
        // present-but-invalid optional files must not block the
        // on-disk world load, while validate_files still rejects
        // invalid content handed to it directly.
        const OPTIONAL: [&str; 6] = [
            "lifepod-start-mask.bin",
            "aurora-shape.json",
            "aurora-hazards.json",
            "sea-treader-paths.json",
            "mvb-placement.json",
            "mvb-placement-mask.bin",
        ];
        let write_fixture = |root: &Path, omit: &[&str], corrupt: Option<&str>| {
            let _ = std::fs::remove_dir_all(root);
            std::fs::create_dir_all(root).unwrap();
            for (name, data) in fixture() {
                if omit.contains(&name.as_str()) {
                    continue;
                }
                let data = if corrupt == Some(name.as_str()) {
                    b"not valid".to_vec()
                } else {
                    data.to_vec()
                };
                std::fs::write(root.join(name), data).unwrap();
            }
        };
        let root = std::env::temp_dir().join(format!(
            "atlas-assets-optional-features-{}",
            std::process::id()
        ));
        for name in OPTIONAL {
            write_fixture(&root, &[name], None);
            assert!(
                validate_directory(&root).is_ok(),
                "absent {name} blocked the world load"
            );
        }
        write_fixture(&root, &OPTIONAL, None);
        assert!(validate_directory(&root).is_ok());
        // Half a vehicle-bay pair, either way round.
        for omit in [["mvb-placement-mask.bin"], ["mvb-placement.json"]] {
            write_fixture(&root, &omit, None);
            assert!(validate_directory(&root).is_ok(), "half pair {omit:?}");
            let mut files = fixture();
            files.remove(omit[0]);
            assert!(
                validate_files(&files).is_err(),
                "half pair {omit:?} validated directly"
            );
        }
        for name in OPTIONAL {
            write_fixture(&root, &[], Some(name));
            assert!(
                validate_directory(&root).is_ok(),
                "invalid {name} blocked the world load"
            );
            let mut files = fixture();
            files.insert(name.into(), b"not valid".to_vec().into_boxed_slice());
            assert!(
                validate_files(&files).is_err(),
                "invalid {name} validated directly"
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn optional_world_features_validate_coordinates_and_identity() {
        let mut data = serde_json::json!({"schema_version":1,"arches":[{"id":"arch","name":"Arch","identifier":"portal","position_xyz":[1,2,3],"prefab":"arch.prefab","source":"fixture"}]});
        // Split files validate only their own records.
        let arches = serde_json::json!({"schema_version":1,"arches":data["arches"]});
        assert!(validate_feature_file("alien-arch-links.json", &arches).is_ok());
        let brine = serde_json::json!({"schema_version":1,"brine_pools":[]});
        assert!(validate_feature_file("brine-pools.json", &brine).is_ok());
        assert!(validate_feature_file("brine-pools.json", &arches).is_err());
        data["arches"][0]["position_xyz"] = serde_json::json!([1, 2]);
        assert!(validate_feature_file("alien-arch-links.json", &data).is_err());
        data["arches"][0]["position_xyz"] = serde_json::json!([1, 2, 3]);
        let duplicate = data["arches"][0].clone();
        data["arches"].as_array_mut().unwrap().push(duplicate);
        assert!(validate_feature_file("alien-arch-links.json", &data).is_err());
    }
    #[test]
    fn accepts_high_resolution_cache_and_rejects_mixed_grid_sizes() {
        let mut files = fixture();
        let pixels = 2048 * 2048;
        let mut meta: serde_json::Value = serde_json::from_slice(&files["metadata.json"]).unwrap();
        meta["width"] = 2048.into();
        meta["height"] = 2048.into();
        files.insert(
            "metadata.json".into(),
            serde_json::to_vec(&meta).unwrap().into_boxed_slice(),
        );
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            files.insert(name.into(), vec![0; pixels * 4].into_boxed_slice());
        }
        for name in ["biomes.bin", "small-cave-surface-groups.bin"] {
            files.insert(name.into(), vec![0; pixels].into_boxed_slice());
        }
        let mut offsets = vec![0; (pixels + 1) * 4];
        for bytes in offsets[4..].as_chunks_mut::<4>().0 {
            bytes.copy_from_slice(&1u32.to_le_bytes());
        }
        files.insert(
            "cave-interval-offsets.bin".into(),
            offsets.into_boxed_slice(),
        );
        validate_files(&files).unwrap();
        files.insert("biomes.bin".into(), vec![0; PIXELS].into_boxed_slice());
        assert!(validate_files(&files).is_err());
    }
    #[test]
    fn rejects_malformed_indexes_and_cave_offsets_before_installing_cache() {
        let mut files = fixture();
        assert!(validate_files(&files).is_ok());
        files.get_mut("cave-interval-offsets.bin").unwrap()[0] = 1;
        assert!(validate_files(&files).unwrap_err().contains("offsets"));
        files.get_mut("cave-interval-offsets.bin").unwrap()[0] = 0;
        files.get_mut("biomes.bin").unwrap()[0] = 2;
        assert!(validate_files(&files).unwrap_err().contains("biome index"));
    }
    #[test]
    fn rejects_invalid_shapes_coordinates_flags_and_masks() {
        let mut files = fixture();
        for (name, replacement, expected) in [
            ("metadata.json", br#"{"width":1}"#.to_vec(), "metadata.json"),
            ("catalog.json", b"{}".to_vec(), "Catalog"),
            (
                "entity-identifiers.json",
                br#"{"fixture":{"tech_name":null,"tech_id":-1}}"#.to_vec(),
                "identifier",
            ),
            ("object-capabilities.json", b"[]".to_vec(), "capabilities"),
            (
                "depth-surface.bin",
                f32::INFINITY.to_le_bytes().repeat(PIXELS),
                "Infinite height",
            ),
            (
                "cave-intervals.bin",
                [0.0f32, -10.0]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .collect(),
                "floor/ceiling",
            ),
            ("small-cave-groups.bin", vec![16], "cave group"),
            ("lifepod-start-mask.bin", vec![2; 512 * 512], "binary mask"),
            ("mvb-placement-mask.bin", vec![0; 3], "size"),
            (
                "aurora-shape.json",
                br#"{"polygons":[[[0,0]]],"intact_polygons":[[[0,0],[1,0],[0,1]]]}"#.to_vec(),
                "outline ring",
            ),
            (
                "sea-treader-paths.json",
                br#"{"paths":[{"name":"Test","points_xyz":[]}]}"#.to_vec(),
                "route",
            ),
            (
                "tech-info.json",
                br#"{"by_entity":[],"by_tech":{}}"#.to_vec(),
                "information",
            ),
            ("objects.bin", vec![0], "record"),
            ("slots.bin", vec![0], "record"),
        ] {
            let previous = files
                .insert(name.into(), replacement.into_boxed_slice())
                .unwrap();
            let error = validate_files(&files).unwrap_err();
            assert!(
                error.to_lowercase().contains(&expected.to_lowercase()),
                "{name}: {error}"
            );
            files.insert(name.into(), previous);
        }
        files.get_mut("small-cave-surface-groups.bin").unwrap()[0] = 1;
        files.get_mut("small-cave-surface-ceilings.bin").unwrap()[..4]
            .copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(validate_files(&files).unwrap_err().contains("open-floor"));
    }
    #[test]
    fn cache_validation_reports_missing_file_and_preserves_global_state() {
        let _guard = LOAD_LOCK.lock().unwrap();
        let root =
            std::env::temp_dir().join(format!("atlas-distribution-missing-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let before = loaded_directory().map(Path::to_path_buf);
        assert!(
            validate_directory(&root)
                .unwrap_err()
                .contains("metadata.json")
        );
        assert_eq!(loaded_directory().map(Path::to_path_buf), before);
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn validates_synthetic_cache_without_any_game_install_or_exports() {
        let root =
            std::env::temp_dir().join(format!("atlas-distribution-fixture-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for (name, data) in fixture() {
            std::fs::write(root.join(name), data).unwrap();
        }
        assert!(validate_directory(&root).is_ok());
        // Large valid indexes from terrain/material imports must remain readable.
        let large = serde_json::json!({"format_version":2,"files":{"unused":{"sha256":"x".repeat(2*1024*1024)}}});
        std::fs::write(
            root.join("manifest.json"),
            serde_json::to_vec(&large).unwrap(),
        )
        .unwrap();
        assert!(validate_directory(&root).is_ok());
        let file = std::fs::File::create(root.join("manifest.json")).unwrap();
        file.set_len(MAX_MANIFEST_BYTES + 1).unwrap();
        assert!(
            validate_directory(&root)
                .unwrap_err()
                .contains("manifest exceeds")
        );
        std::fs::write(root.join("manifest.json"), br#"{"format_version":999}"#).unwrap();
        assert!(
            validate_directory(&root)
                .unwrap_err()
                .contains("Unsupported import format")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
