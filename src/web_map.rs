//! Local web map server, started and stopped from Settings → Debug.
//!
//! The page itself lives in `web-map/` at the repository root and is
//! embedded as UI code only. Every data response is built at runtime
//! from the already-imported map cache when the server starts (layer
//! images are baked lazily on first request and cached in memory);
//! no game data is compiled in, written to disk, or served from the
//! repository. Terrain textures, object models and save data are
//! never read here.
//!
//! Web parity exclusions (desktop-only, by design): themes,
//! terrain textures/models and Object Renders, save data, Small
//! Caves and Height Slice, brine pools, temperature, alien
//! arches, export, Mesh Depth, Biome Mesh and Depth Map Settings
//! controls (the shared applied depth state still renders here).
//! Trim Map Edge and Terrain LOD are not exclusions: both mirror
//! the desktop controls and defaults (Trim off, LOD on).
//!
//! The server binds loopback only on an ephemeral port and requires
//! a random token in the URL path, so other local processes and web
//! pages cannot casually read the imported map data.

use atlas_core::{
    CaveBatch, Kind, MapLayer, Metadata, Placement, REGION_NONE, Slot, assets, batch_at,
    classify_layer, display_name, inventory_for_regions, kind, map_index, placements,
    slots as parse_slots,
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
#[cfg(test)]
use std::sync::Condvar;
use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const INDEX_HTML: &str = include_str!("../web-map/index.html");
const APP_JS: &str = include_str!("../web-map/app.js");
const STYLE_CSS: &str = include_str!("../web-map/style.css");
/// Layer image resolutions the page may request. 1024 is the
/// default; 2048 and 4096 are opt-in for sharper deep zoom, at the
/// cost of larger bakes and downloads.
const IMAGE_SIDES: [usize; 3] = [1024, 2048, 4096];
const DEFAULT_IMAGE_SIDE: usize = 1024;
/// Bound the baked-image cache: a full set of 4096px layers would
/// otherwise grow without limit as the user browses.
const MAX_IMAGE_CACHE_BYTES: usize = 192 * 1024 * 1024;
const MAX_REQUEST_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_HEADER_LINE_BYTES: usize = 8 * 1024;
const MAX_HEADERS: usize = 64;
const MAX_HANDLERS: usize = 32;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Lock, recovering from poisoning: a panicked handler must not make
/// every later request panic on the same mutex.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Runtime snapshot built from the imported cache at server start.
/// Everything the page is served is validated and classified here,
/// once, so request handlers never index unchecked imported data.
struct Data {
    /// Map profile root the server snapshot was built from. The
    /// selected profile's rasters are served, not necessarily the
    /// core legacy map.
    root: std::path::PathBuf,
    profile: bool,
    meta: Metadata,
    meta_json: Arc<Vec<u8>>,
    objects_bin: Arc<Vec<u8>>,
    sites_json: Arc<Vec<u8>>,
    overlays_json: Arc<Vec<u8>>,
    all_slots_bin: Arc<Vec<u8>>,
    tech_info: serde_json::Value,
    batches: BTreeMap<[i32; 3], String>,
    layer_region_names: Vec<Vec<String>>,
    biome_inventories: Vec<[serde_json::Value; 2]>,
    images: Mutex<ImageCache>,
    bake_locks: Mutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

#[derive(Default)]
struct ImageCache {
    images: BTreeMap<String, Arc<Vec<u8>>>,
    order: VecDeque<String>,
    bytes: usize,
}
impl ImageCache {
    fn get(&self, key: &str) -> Option<Arc<Vec<u8>>> {
        self.images.get(key).cloned()
    }
    fn insert(&mut self, key: String, image: Arc<Vec<u8>>) {
        if let Some(old) = self.images.insert(key.clone(), image.clone()) {
            self.bytes -= old.len();
            self.order.retain(|existing| existing != &key);
        }
        self.bytes += image.len();
        self.order.push_back(key);
        // Evict least-recently-baked first, but always keep the
        // image just baked even if it alone exceeds the cap.
        while self.bytes > MAX_IMAGE_CACHE_BYTES && self.order.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.images.remove(&oldest) {
                self.bytes -= evicted.len();
            }
        }
    }
}

fn asset_bytes(name: &str) -> Result<&'static [u8], String> {
    assets::optional_bytes(name).ok_or_else(|| format!("Imported map data is missing {name}"))
}

fn asset_text(name: &str) -> Result<&'static str, String> {
    std::str::from_utf8(asset_bytes(name)?)
        .map_err(|_| format!("Imported {name} is not valid UTF-8"))
}

/// Read a map raster from the selected profile root, or the core
/// asset cache for the legacy map. Bounded by the caller checking
/// the length against metadata.
fn raster_bytes(
    root: &std::path::Path,
    profile: bool,
    name: &str,
) -> Result<std::borrow::Cow<'static, [u8]>, String> {
    if profile {
        let path = root.join(name);
        let len = std::fs::metadata(&path)
            .map_err(|e| format!("Imported map data is missing {name}: {e}"))?
            .len();
        if len > 256 * 1024 * 1024 {
            return Err(format!("Imported {name} is too large"));
        }
        std::fs::read(&path)
            .map(std::borrow::Cow::Owned)
            .map_err(|e| format!("Imported {name} is unreadable: {e}"))
    } else {
        asset_bytes(name).map(std::borrow::Cow::Borrowed)
    }
}

/// Validate imported metadata before anything indexes into it.
/// Returns the raster pixel count.
fn validate_meta(meta: &Metadata) -> Result<usize, String> {
    meta.game()
        .map_err(|error| format!("Imported metadata is unsupported: {error}"))?;
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .filter(|pixels| *pixels > 0 && *pixels <= 64 * 1024 * 1024)
        .ok_or("Imported map dimensions are invalid")?;
    if meta.width > 8192
        || meta.height > 8192
        || !meta.world_size.is_finite()
        || meta.world_size <= 0.0
        || !meta.origin.iter().all(|value| value.is_finite())
    {
        return Err("Imported map geometry is invalid".into());
    }
    if meta.biomes.is_empty()
        || meta.biomes.len() > 256
        || meta
            .biomes
            .iter()
            .any(|name| name.is_empty() || name.chars().count() > 128)
        || meta.types.is_empty()
        || meta.types.len() > 1_000_000
        || meta.types.iter().any(|entity| entity.id.is_empty())
        || meta.sources.is_empty()
        || meta.sources.len() > 100_000
    {
        return Err("Imported map catalogue is invalid".into());
    }
    for (biome, candidates) in &meta.candidates {
        if biome.parse::<u32>().is_err()
            || candidates.iter().any(|candidate| {
                candidate.entity >= meta.types.len()
                    || candidate.slot >= 32
                    || !candidate.weight.is_finite()
                    || candidate.weight <= 0.0
            })
        {
            return Err("Imported spawn candidates are invalid".into());
        }
    }
    if meta.slot_biomes.iter().any(|(biome, name)| {
        biome.parse::<u32>().is_err() || name.is_empty() || name.chars().count() > 128
    }) {
        return Err("Imported spawn biomes are invalid".into());
    }
    Ok(pixels)
}

#[derive(Deserialize)]
struct SiteFile {
    sites: Vec<SiteRecord>,
}

#[derive(Deserialize)]
struct SiteRecord {
    #[serde(default)]
    id: String,
    name: String,
    kind: String,
    position_xyz: [f32; 3],
    #[serde(default)]
    prefab: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    properties: BTreeMap<String, String>,
}

/// Parse and validate authored sites, trimmed to what the map draws
/// plus the desktop layer classification for filtering. Malformed
/// sites are an error, never silently served to the page.
fn sites_json(
    text: &str,
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
) -> Result<Vec<u8>, String> {
    let file: SiteFile = serde_json::from_str(text)
        .map_err(|error| format!("Imported overlay sites are unreadable: {error}"))?;
    if file.sites.len() > 100_000 {
        return Err("Imported overlay sites are invalid".into());
    }
    let mut trimmed = Vec::with_capacity(file.sites.len());
    for site in &file.sites {
        // Brine pools and alien arches are excluded from the web map.
        if matches!(site.kind.as_str(), "AlienArch" | "BrinePool") {
            continue;
        }
        if site.name.trim().is_empty()
            || site.name.chars().count() > 200
            || site.kind.trim().is_empty()
            || site.kind.chars().count() > 64
            || !site.position_xyz.iter().all(|value| value.is_finite())
        {
            return Err("Imported overlay sites are invalid".into());
        }
        if site.id.chars().count() > 200
            || site.prefab.chars().count() > 512
            || site.source.chars().count() > 512
            || site.properties.len() > 128
            || site
                .properties
                .iter()
                .any(|(key, value)| key.chars().count() > 200 || value.chars().count() > 2000)
        {
            return Err("Imported overlay sites are invalid".into());
        }
        trimmed.push(serde_json::json!({
            "id": site.id,
            "name": crate::overlays::site_display_name(&site.name),
            "kind": site.kind,
            "position_xyz": site.position_xyz,
            "prefab": site.prefab,
            "source": site.source,
            "properties": site.properties,
            "layer": classify_layer(meta, batches, site.position_xyz, None).index(),
        }));
    }
    serde_json::to_vec(&serde_json::json!({"sites": trimmed})).map_err(|error| error.to_string())
}

fn valid_cave_batches(batch_list: &[CaveBatch]) -> bool {
    batch_list.len() <= 1_000_000
        && batch_list
            .iter()
            .all(|batch| batch.biome.chars().count() <= 128)
}

fn finite_point(value: &serde_json::Value, len: usize) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() == len
            && items
                .iter()
                .all(|item| item.as_f64().is_some_and(f64::is_finite))
    })
}
fn bounded_number(value: &serde_json::Value, max: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|number| number.is_finite() && number.abs() <= max)
}

/// Overlay data for the page, built at runtime from imported files.
/// Brine pools, temperature and alien arches are excluded by
/// request and never read here. An optional overlay whose file is
/// missing or malformed is reported as null (unavailable) rather
/// than failing the whole map, matching the desktop toggles.
/// One imported section file for the overlays payload. Grid
/// rasters come from the selected profile root; everything else
/// is a core section file read from the game's data directory,
/// where the desktop reads it. The asset cache only holds the
/// required world files, so section files it never loads (for
/// example scanner-rules.json) must not read as "not imported"
/// here when the desktop import includes them. Mesh, texture and
/// Mesh Depth files are never served.
fn overlay_file_bytes(
    core: &std::path::Path,
    root: &std::path::Path,
    profile: bool,
    name: &str,
) -> Option<Vec<u8>> {
    if name.starts_with("mesh3d/")
        || name.starts_with("terrain-colours/")
        || name.starts_with("mesh-depth/")
        || name.contains('/')
        || name.contains('\\')
    {
        return None;
    }
    let read_capped = |path: &std::path::Path| {
        std::fs::metadata(path)
            .ok()
            .filter(|meta| meta.is_file() && meta.len() <= 256 * 1024 * 1024)
            .and_then(|_| std::fs::read(path).ok())
    };
    if profile && assets::GRID_FILES.contains(&name) {
        return read_capped(&root.join(name));
    }
    assets::optional_bytes(name)
        .map(<[u8]>::to_vec)
        .or_else(|| read_capped(&core.join(name)))
}

fn overlays_payload(
    meta: &Metadata,
    biomes: &[u8],
    get: impl Fn(&str) -> Option<Vec<u8>>,
) -> serde_json::Value {
    let capabilities = meta.capabilities();
    let json =
        |name: &str| -> Option<serde_json::Value> { serde_json::from_slice(&get(name)?).ok() };
    let hazards = json("aurora-hazards.json").filter(|value| {
        finite_point(&value["radiation"]["center_xyz"], 3)
            && bounded_number(&value["radiation"]["start_radius"], 100_000.0)
            && bounded_number(&value["radiation"]["max_radius"], 100_000.0)
            && finite_point(&value["explosion"]["center_xyz"], 3)
            && bounded_number(&value["explosion"]["damage_radius"], 100_000.0)
            && bounded_number(&value["explosion"]["force_radius"], 100_000.0)
    });
    let treaders = json("sea-treader-paths.json").filter(|value| {
        value["paths"].as_array().is_some_and(|paths| {
            paths.len() <= 64
                && paths.iter().all(|path| {
                    path["points_xyz"].as_array().is_some_and(|points| {
                        points.len() <= 100_000 && points.iter().all(|point| finite_point(point, 3))
                    }) && ["grazing_ranges", "grazing_times"].iter().all(|key| {
                        path[key].as_array().is_none_or(|items| {
                            items.len() <= 100_000
                                && items.iter().all(|item| bounded_number(item, 100_000.0))
                        })
                    })
                })
        }) && bounded_number(&value["min_leash_distance"], 100_000.0)
    });
    let aurora = if capabilities.aurora {
        json("aurora-shape.json").filter(|value| {
            ["polygons", "intact_polygons"].iter().all(|key| {
                value[key].as_array().is_none_or(|rings| {
                    rings.len() <= 1024
                        && rings.iter().all(|ring| {
                            ring.as_array().is_some_and(|points| {
                                points.len() <= 100_000
                                    && points.iter().all(|point| finite_point(point, 2))
                            })
                        })
                })
            }) && value["polygons"]
                .as_array()
                .is_some_and(|rings| !rings.is_empty())
        })
    } else {
        None
    };
    let vehicle = json("mvb-placement.json").and_then(|value| {
        let width = value["width"].as_u64()?;
        let height = value["height"].as_u64()?;
        let pixels = width.checked_mul(height)?;
        if width == 0
            || height == 0
            || width > 8192
            || height > 8192
            || pixels > 64 * 1024 * 1024
            || !bounded_number(&value["world_size"], 1_000_000.0)
            || value["world_size"].as_f64()? <= 0.0
            || !finite_point(&value["origin_xz"], 2)
            || value["mask_orientation"].as_str() != Some("row0-maxZ")
            || get("mvb-placement-mask.bin")?.len() as u64 != pixels
        {
            return None;
        }
        Some(value)
    });
    let lifepod = capabilities.lifepod_start
        && get("lifepod-start-mask.bin").is_some_and(|mask| mask.len() == 512 * 512);
    let scanner = json("scanner-rules.json").and_then(|value| {
        let scanner = &value["scanner"];
        let triple = |key: &str| {
            scanner[key].as_array().is_some_and(|items| {
                items.len() == 3 && items.iter().all(|item| bounded_number(item, 100_000.0))
            })
        };
        (triple("range") && triple("interval")).then(|| {
            serde_json::json!({
                "range": scanner["range"],
                "interval": scanner["interval"],
                "upgrade_slots": scanner["upgrade_slots"].as_u64().unwrap_or(0).min(100),
            })
        })
    });
    // Grids section data, shared with the desktop map through
    // crate::grids. Cave batch cells and import tile footprints
    // come from imported data; batch and chunk strides are the
    // documented explicit references.
    let cave_batches: Vec<_> = get("cave-batches.json")
        .and_then(|bytes| serde_json::from_slice::<Vec<CaveBatch>>(&bytes).ok())
        .filter(|batches| valid_cave_batches(batches))
        .map(|batches| {
            crate::grids::cave_batch_cells(&batches)
                .into_iter()
                .map(|cell| {
                    serde_json::json!({
                        "batch": [cell.batch_x, cell.batch_z],
                        "biome": cell.biome,
                        "layer": cell.layer,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // Grids only: import tile footprints are mesh data and are
    // never served. The field stays null for the page.
    let import_tiles: Option<Vec<serde_json::Value>> = None;
    let derived_cells = |cells: Option<Vec<crate::grids::DerivedGridCell>>| {
        cells.map(|cells| {
            cells
                .into_iter()
                .map(|cell| {
                    serde_json::json!({
                        "bounds": cell.bounds,
                        "value": cell.value,
                        "share": cell.share,
                    })
                })
                .collect::<Vec<_>>()
        })
    };
    let surface_heights = get("depth-surface.bin").and_then(|bytes| {
        (bytes.len() % 4 == 0).then(|| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect::<Vec<_>>()
        })
    });
    let height_slice_cells = surface_heights
        .as_deref()
        .and_then(|heights| crate::grids::height_slice_cells(meta, biomes, heights));
    let grids = serde_json::json!({
        "batch_size": crate::grids::BATCH_GRID_SIZE,
        "chunk_size": crate::grids::CHUNK_GRID_SIZE,
        "coordinate_size": crate::grids::COORDINATE_GRID_SIZE,
        "optional_size": crate::grids::OPTIONAL_GRID_SIZE,
        "height_slice_band": crate::grids::HEIGHT_SLICE_BAND,
        "cave_batches": cave_batches,
        "import_tiles": import_tiles,
        "height_slice_cells": derived_cells(height_slice_cells),
        "world_edge_cells": derived_cells(crate::grids::world_edge_cells(meta, biomes)),
    });
    let crater: Vec<_> = crate::maps::crater_outline_from(meta, biomes)
        .iter()
        .map(|segment| {
            [
                crate::maps::contour_world(meta, segment[0]),
                crate::maps::contour_world(meta, segment[1]),
            ]
        })
        .collect();
    serde_json::json!({
        "world_edge_label": capabilities.world_edge_label,
        "floating_island": capabilities.floating_island,
        "aurora_available": capabilities.aurora,
        "lifepod_available": capabilities.lifepod_start,
        // Vehicle Bay placement files are Subnautica-only; other
        // games must not be told to import them.
        "vehicle_available": meta
            .game()
            .is_ok_and(|game| game.requires_file("mvb-placement.json")),
        "hazards": hazards,
        "treaders": treaders,
        "aurora": aurora,
        "vehicle": vehicle,
        "lifepod": lifepod,
        "scanner": scanner,
        "grids": grids,
        "crater": crater,
    })
}

fn bake_mask_png(
    width: usize,
    height: usize,
    mask: &[u8],
    colour: [u8; 4],
    filled: impl Fn(u8) -> bool,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || width.checked_mul(height) != Some(mask.len()) {
        return Err("Overlay mask does not match its metadata".into());
    }
    let mut rgba = vec![0u8; mask.len() * 4];
    for (index, value) in mask.iter().enumerate() {
        if filled(*value) {
            rgba[index * 4..index * 4 + 4].copy_from_slice(&colour);
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(
            &mut png,
            u32::try_from(width).map_err(|_| "Overlay mask overflow")?,
            u32::try_from(height).map_err(|_| "Overlay mask overflow")?,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(png)
}

/// Gold biome highlight mask at browser layer resolution. Output
/// row 0 is north, matching the layer images; the page applies the
/// desktop hover or selected alpha when drawing it. Only sampled
/// output pixels are classified, using the same region rules as
/// `layer_regions`, so hovering a new region does not rebuild a
/// full-resolution region raster.
#[allow(clippy::too_many_arguments)]
fn bake_highlight_png(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    layer: MapLayer,
    names: &[String],
    biomes: &[u8],
    depth: &[u8],
    region: usize,
    side: usize,
) -> Result<Vec<u8>, String> {
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Map dimensions overflow")?;
    if meta.width == 0
        || meta.height == 0
        || biomes.len() != pixels
        || depth.len() != pixels.checked_mul(4).ok_or("Map dimensions overflow")?
        || region >= names.len()
        || !IMAGE_SIDES.contains(&side)
    {
        return Err("Imported map geometry is invalid".into());
    }
    let height_at = |index: usize| {
        depth
            .get(index * 4..index * 4 + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .map_or(f32::NAN, f32::from_le_bytes)
    };
    let region_at = |x: usize, y: usize| -> Option<usize> {
        let index = y * meta.width + x;
        if layer == MapLayer::Surface {
            let height = height_at(index);
            if height.is_finite() {
                let world_x =
                    meta.origin[0] + ((x as f32 + 0.5) * (meta.world_size / meta.width as f32));
                let world_z =
                    meta.origin[2] + ((y as f32 + 0.5) * (meta.world_size / meta.height as f32));
                if let Some(biome) =
                    crate::surface_batch_biome(meta, batches, [world_x, height + 0.01, world_z])
                {
                    return Some(biome);
                }
            }
            return biomes
                .get(index)
                .map(|biome| *biome as usize)
                .filter(|biome| *biome < names.len());
        }
        let height = height_at(index);
        if !height.is_finite() {
            return None;
        }
        if layer == MapLayer::Land {
            return (height > 0.1).then_some(0);
        }
        let world_x = meta.origin[0] + ((x as f32 + 0.5) * (meta.world_size / meta.width as f32));
        let world_z = meta.origin[2] + ((y as f32 + 0.5) * (meta.world_size / meta.height as f32));
        let name = batches.get(&batch_at(meta, [world_x, height + 0.01, world_z]));
        Some(
            name.and_then(|name| names.iter().position(|value| value == name))
                .unwrap_or(names.len() - 1),
        )
    };
    let step = image_step(meta.width, meta.height, side);
    let out_w = meta.width.div_ceil(step);
    let out_h = meta.height.div_ceil(step);
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for out_y in 0..out_h {
        let y = meta.height - 1 - (out_y * step).min(meta.height - 1);
        for out_x in 0..out_w {
            let x = (out_x * step).min(meta.width - 1);
            if region_at(x, y) == Some(region) {
                let offset = (out_y * out_w + out_x) * 4;
                rgba[offset..offset + 4].copy_from_slice(&[248, 226, 160, 255]);
            }
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(
            &mut png,
            u32::try_from(out_w).map_err(|_| "Highlight mask overflow")?,
            u32::try_from(out_h).map_err(|_| "Highlight mask overflow")?,
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(png)
}

fn colour_hex(colour: eframe::egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", colour.r(), colour.g(), colour.b())
}

fn layer_region_names(meta: &Metadata, batches: &BTreeMap<[i32; 3], String>) -> Vec<Vec<String>> {
    MapLayer::MAJOR
        .into_iter()
        .map(|layer| {
            let mut names = if layer == MapLayer::Surface {
                meta.biomes.clone()
            } else if layer == MapLayer::Land {
                vec!["Land".into()]
            } else {
                batches
                    .values()
                    .filter(|name| meta.cave_layer(name) == Some(layer))
                    .cloned()
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            };
            if layer.is_deep() {
                names.push(meta.layer_name(layer));
            }
            names
        })
        .collect()
}

fn layer_regions(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    layer: MapLayer,
    names: &[String],
    biomes: &[u8],
    heights: &[f32],
) -> Vec<u16> {
    let mut regions = vec![REGION_NONE; heights.len()];
    for (index, height) in heights.iter().enumerate() {
        if layer == MapLayer::Surface {
            regions[index] = if height.is_finite() {
                let x = meta.origin[0]
                    + ((index % meta.width) as f32 + 0.5) * (meta.world_size / meta.width as f32);
                let z = meta.origin[2]
                    + ((index / meta.width) as f32 + 0.5) * (meta.world_size / meta.height as f32);
                crate::surface_batch_biome(meta, batches, [x, *height + 0.01, z])
                    .unwrap_or(biomes[index] as usize)
            } else {
                biomes[index] as usize
            } as u16;
            continue;
        }
        if !height.is_finite() {
            continue;
        }
        if layer == MapLayer::Land {
            // Desktop treats every finite land-raster sample as the
            // Land region, including shoreline samples at or below
            // water level; only non-finite samples are absent.
            regions[index] = 0;
            continue;
        }
        let x = meta.origin[0]
            + ((index % meta.width) as f32 + 0.5) * (meta.world_size / meta.width as f32);
        let z = meta.origin[2]
            + ((index / meta.width) as f32 + 0.5) * (meta.world_size / meta.height as f32);
        let name = batches.get(&batch_at(meta, [x, *height + 0.01, z]));
        regions[index] = name
            .and_then(|name| names.iter().position(|value| value == name))
            .unwrap_or(names.len() - 1) as u16;
    }
    regions
}

fn inventory_json(
    meta: &Metadata,
    names: &[String],
    regions: &[u16],
    objects: &[Placement],
    slots: &[Slot],
) -> serde_json::Value {
    let inventory = inventory_for_regions(
        meta,
        regions,
        names,
        objects,
        slots,
        crate::map_screen::MAP_DEPTH_MIN_Y,
        crate::map_screen::MAP_DEPTH_MAX_Y,
    );
    serde_json::Value::Array(
        inventory
            .into_iter()
            .map(|categories| {
                serde_json::Value::Array(
                    categories
                        .into_iter()
                        .map(|(kind, rows)| {
                            serde_json::json!({
                                "kind": kind.label(),
                                "colour": colour_hex(crate::map_screen::kind_color(kind)),
                                "rows": rows.into_iter().map(|(name, row)| {
                                    serde_json::json!({
                                        "name": name.replace(" · Variant ", ", Variant "),
                                        "ids": row.entities.into_iter().collect::<Vec<_>>(),
                                        "placed": row.placements,
                                        "slots": row.slots,
                                    })
                                }).collect::<Vec<_>>(),
                            })
                        })
                        .collect(),
                )
            })
            .collect(),
    )
}

fn object_groups_json(
    meta: &Metadata,
    objects: &[Placement],
    slots: &[Slot],
    names: &crate::identifiers::Names,
) -> serde_json::Value {
    let mut grouped: BTreeMap<(Kind, String), Vec<usize>> = BTreeMap::new();
    for (index, entity) in meta.types.iter().enumerate() {
        grouped
            .entry((kind(entity), display_name(entity).to_owned()))
            .or_default()
            .push(index);
    }
    let mut counts = vec![0usize; meta.types.len()];
    for object in objects {
        counts[object.entity] += 1;
    }
    let mut slot_counts: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for slot in slots {
        if slot.density > 0.0 {
            *slot_counts.entry((slot.biome, slot.mask)).or_default() += 1;
        }
    }
    let groups: Vec<_> = grouped
        .into_iter()
        .map(|((kind, name), ids)| {
            let placed: usize = ids.iter().map(|index| counts[*index]).sum();
            let possible: usize = slot_counts
                .iter()
                .filter(|((biome, mask), _)| {
                    meta.candidates.get(&biome.to_string()).is_some_and(|candidates| {
                        candidates.iter().any(|candidate| {
                            candidate.count > 0 && ids.contains(&candidate.entity) && candidate.slot < 32 && mask & (1u32 << candidate.slot) != 0
                        })
                    })
                })
                .map(|(_, count)| count)
                .sum();
            let haystack = crate::map_screen::group_haystack(
                kind.label(),
                &name,
                ids.iter().flat_map(|index| {
                    let entity = &meta.types[*index];
                    [
                        entity.name.clone(),
                        entity.tech.clone(),
                        names.internal(entity),
                    ]
                }),
            );
            serde_json::json!({
                "kind": kind.label(),
                "kind_index": Kind::ALL.iter().position(|value| *value == kind).unwrap_or(usize::MAX),
                "colour": colour_hex(crate::map_screen::kind_color(kind)),
                "name": name.replace(" · Variant ", ", Variant "),
                "ids": ids,
                "placed": placed,
                "slots": possible,
                "search": haystack,
            })
        })
        .collect();
    serde_json::Value::Array(groups)
}

impl Data {
    fn from_imported(root: std::path::PathBuf) -> Result<Self, String> {
        if !assets::is_loaded() {
            return Err(
                "No imported map data is loaded yet. Import a game and open the Map first.".into(),
            );
        }
        let core_meta: Metadata = serde_json::from_str(asset_text("metadata.json")?)
            .map_err(|e| format!("Imported metadata is unreadable: {e}"))?;
        // Same v2 gate as the desktop: legacy data is never
        // served, it reimports in Basic Setup.
        let game = core_meta.game()?;
        if crate::import_registry::dataset_gate(&crate::storage::data_dir_for(game), game)
            != crate::import_registry::DatasetGate::Ready
        {
            return Err("Imported data needs reimport in Basic Setup".into());
        }
        // Serve the selected map profile when one is chosen: its
        // metadata, biome and depth rasters belong together.
        // Catalogue, objects and slots stay core.
        let profile = assets::loaded_directory().is_none_or(|core| core != root)
            && root.join("metadata.json").is_file();
        // Fail closed without a complete Terrain Grid set.
        let grids_present = if profile {
            assets::GRID_FILES
                .iter()
                .all(|name| root.join(name).is_file())
        } else {
            assets::has_grids()
        };
        if !grids_present {
            return Err("No Terrain Grid".into());
        }
        let meta: Metadata = if profile {
            let bytes = std::fs::read(root.join("metadata.json"))
                .map_err(|e| format!("Imported metadata is unreadable: {e}"))?;
            if bytes.len() > 64 * 1024 * 1024 {
                return Err("Imported metadata is too large".into());
            }
            let meta: Metadata = serde_json::from_slice(&bytes)
                .map_err(|e| format!("Imported metadata is unreadable: {e}"))?;
            Metadata::merged_grid_metadata(&core_meta, &meta)?
        } else {
            core_meta
        };
        if meta.width == 0 || meta.height == 0 {
            return Err("No Terrain Grid".into());
        }
        let pixels = validate_meta(&meta)?;
        let depth_bytes = pixels
            .checked_mul(4)
            .ok_or("Imported map dimensions overflow")?;
        let biomes_owned = raster_bytes(&root, profile, "biomes.bin")?;
        let biomes: &[u8] = &biomes_owned;
        if biomes.len() != pixels
            || biomes
                .iter()
                .any(|index| *index as usize >= meta.biomes.len())
        {
            return Err("Imported biome raster does not match metadata".into());
        }
        for layer in MapLayer::MAJOR {
            let file = layer.storage_file().ok_or("Layer has no raster")?;
            let len = if profile {
                std::fs::metadata(root.join(file))
                    .map(|meta| meta.len() as usize)
                    .map_err(|e| format!("Imported map data is missing {file}: {e}"))?
            } else {
                asset_bytes(file)?.len()
            };
            if len != depth_bytes {
                return Err("Imported depth raster does not match metadata".into());
            }
        }
        let batch_text;
        let batch_list: Vec<CaveBatch> =
            serde_json::from_str(if profile && root.join("cave-batches.json").is_file() {
                batch_text = std::fs::read_to_string(root.join("cave-batches.json"))
                    .map_err(|e| format!("Imported cave batches are unreadable: {e}"))?;
                &batch_text
            } else {
                asset_text("cave-batches.json")?
            })
            .map_err(|e| format!("Imported cave batches are unreadable: {e}"))?;
        // Empty biome is the normal authored state for batches with
        // no cave classification (most of them); only bound the size.
        if !valid_cave_batches(&batch_list) {
            return Err("Imported cave batches are invalid".into());
        }
        let batches: BTreeMap<_, _> = batch_list.into_iter().map(|b| (b.batch, b.biome)).collect();
        // Placed objects, with the desktop layer classification
        // appended so the page can filter by layer without save data.
        let objects = placements(asset_bytes("objects.bin")?)?;
        let mut objects_bin = Vec::with_capacity(
            objects
                .len()
                .checked_mul(24)
                .ok_or("Imported objects overflow")?,
        );
        let mut object_layers = Vec::with_capacity(objects.len());
        for object in &objects {
            if object.entity >= meta.types.len()
                || object.source >= meta.sources.len()
                || !object.position.iter().all(|value| value.is_finite())
            {
                return Err("Imported object placements are invalid".into());
            }
            for value in object.position {
                objects_bin.extend_from_slice(&value.to_le_bytes());
            }
            objects_bin.extend_from_slice(&(object.entity as u32).to_le_bytes());
            objects_bin.extend_from_slice(&(object.source as u32).to_le_bytes());
            let layer = classify_layer(&meta, &batches, object.position, None);
            object_layers.push(layer);
            objects_bin.extend_from_slice(&(layer.index() as u32).to_le_bytes());
        }
        // Spawn slots are parsed and classified once, with the
        // authored slot biome tag the desktop map classifies by.
        let slots = parse_slots(asset_bytes("slots.bin")?)?;
        let mut slot_layers = Vec::with_capacity(slots.len());
        for slot in &slots {
            if slot.source >= meta.sources.len()
                || slot.mask == 0
                || slot.mask >= 32
                || !slot.density.is_finite()
                || slot.density < 0.0
                || !slot.position.iter().all(|value| value.is_finite())
            {
                return Err("Imported spawn slots are invalid".into());
            }
            let tag = meta.slot_biomes.get(&slot.biome.to_string());
            slot_layers.push(classify_layer(
                &meta,
                &batches,
                slot.position,
                tag.map(String::as_str),
            ));
        }
        // All slots in one binary response, so All Spawn Slots,
        // slot colours, picking and Possible contents use the same
        // records as desktop instead of per-entity duplicates.
        // Record: x, y, z, biome, mask, density, source, layer, index.
        let mut all_slots_bin = Vec::with_capacity(
            slots
                .len()
                .checked_mul(36)
                .ok_or("Imported slots overflow")?,
        );
        for (index, (slot, layer)) in slots.iter().zip(&slot_layers).enumerate() {
            for value in slot.position {
                all_slots_bin.extend_from_slice(&value.to_le_bytes());
            }
            all_slots_bin.extend_from_slice(&slot.biome.to_le_bytes());
            all_slots_bin.extend_from_slice(&slot.mask.to_le_bytes());
            all_slots_bin.extend_from_slice(&slot.density.to_le_bytes());
            all_slots_bin.extend_from_slice(&(slot.source as u32).to_le_bytes());
            all_slots_bin.extend_from_slice(&(layer.index() as u32).to_le_bytes());
            all_slots_bin.extend_from_slice(&(index as u32).to_le_bytes());
        }
        let names = crate::identifiers::Names::load();
        let filters = crate::filters::TypeFilters::load();
        let layer_region_names = layer_region_names(&meta, &batches);
        let mut biome_inventories = Vec::with_capacity(MapLayer::MAJOR.len());
        for layer in MapLayer::MAJOR {
            let depth_owned = raster_bytes(
                &root,
                profile,
                layer.storage_file().ok_or("Layer has no raster")?,
            )?;
            let depth: &[u8] = &depth_owned;
            let heights: Vec<f32> = depth
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect();
            let region_names = &layer_region_names[layer.index()];
            let regions = layer_regions(&meta, &batches, layer, region_names, biomes, &heights);
            let in_layer = |item_layer: MapLayer| {
                item_layer == layer || layer == MapLayer::Surface && item_layer == MapLayer::Land
            };
            let current_objects: Vec<_> = objects
                .iter()
                .zip(&object_layers)
                .filter(|(_, item_layer)| in_layer(**item_layer))
                .map(|(object, _)| *object)
                .collect();
            let current_slots: Vec<_> = slots
                .iter()
                .zip(&slot_layers)
                .filter(|(_, item_layer)| in_layer(**item_layer))
                .map(|(slot, _)| *slot)
                .collect();
            biome_inventories.push([
                inventory_json(&meta, region_names, &regions, &objects, &slots),
                inventory_json(
                    &meta,
                    region_names,
                    &regions,
                    &current_objects,
                    &current_slots,
                ),
            ]);
        }
        let layers: Vec<_> = MapLayer::MAJOR
            .into_iter()
            .map(|layer| {
                serde_json::json!({
                    "id": layer.id(),
                    "name": meta.layer_name(layer),
                    "regions": layer_region_names[layer.index()],
                    "region_colours": layer_region_names[layer.index()].iter().enumerate().map(|(index, _)| colour_hex(crate::map_screen::color(index))).collect::<Vec<_>>(),
                })
            })
            .collect();
        let types: Vec<_> = meta
            .types
            .iter()
            .map(|entity| {
                let entity_kind = kind(entity);
                let capabilities: Vec<_> = crate::filters::TypeFilters::options()
                    .into_iter()
                    .map(|(key, _)| key)
                    .filter(|key| {
                        filters.has(entity, key)
                    })
                    .collect();
                serde_json::json!({
                    "id": entity.id,
                    "name": entity.name,
                    "display": display_name(entity),
                    "tech": entity.tech,
                    "prefab": entity.prefab,
                    "kind": entity_kind.label(),
                    "kind_index": Kind::ALL.iter().position(|value| *value == entity_kind).unwrap_or(usize::MAX),
                    "colour": colour_hex(crate::map_screen::kind_color(entity_kind)),
                    "internal": names.internal(entity),
                    "preferred": names.preferred_label(entity),
                    "capabilities": capabilities,
                    "pickupable": filters.pickupable(entity),
                })
            })
            .collect();
        let candidates: BTreeMap<_, Vec<_>> = meta
            .candidates
            .iter()
            .map(|(biome, candidates)| {
                (
                    biome.clone(),
                    candidates
                        .iter()
                        .map(|candidate| {
                            serde_json::json!({
                                "entity": candidate.entity,
                                "count": candidate.count,
                                "weight": candidate.weight,
                                "slot": candidate.slot,
                            })
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect();
        let meta_json = serde_json::to_vec(&serde_json::json!({
            "game": meta.game().map(|g| g.label()).unwrap_or("Atlas"),
            "world_size": meta.world_size,
            "origin": meta.origin,
            "biomes": meta.biomes,
            "layers": layers,
            "types": types,
            "sources": meta.sources,
            "groups": object_groups_json(&meta, &objects, &slots, &names),
            "categories": Kind::ALL.into_iter().map(|kind| serde_json::json!({"label": kind.label(), "colour": colour_hex(crate::map_screen::kind_color(kind))})).collect::<Vec<_>>(),
            "filters": crate::filters::TypeFilters::options().into_iter().map(|(key, label)| serde_json::json!({"key": key, "label": label})).collect::<Vec<_>>(),
            "slot_biomes": meta.slot_biomes,
            "candidates": candidates,
            "object_total": objects.len(),
            "slot_total": slots.len(),
            "lifepod_start": meta.capabilities().lifepod_start,
        }))
        .map_err(|e| e.to_string())?;
        let tech_info: serde_json::Value = serde_json::from_str(asset_text("tech-info.json")?)
            .map_err(|e| format!("Imported tech info is unreadable: {e}"))?;
        let sites_json = sites_json(asset_text("overlay-sites.json")?, &meta, &batches)?;
        let core = crate::storage::data_dir_for(game);
        let overlays_json = serde_json::to_vec(&overlays_payload(&meta, biomes, |name| {
            overlay_file_bytes(&core, &root, profile, name)
        }))
        .map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            profile,
            meta,
            meta_json: Arc::new(meta_json),
            objects_bin: Arc::new(objects_bin),
            sites_json: Arc::new(sites_json),
            overlays_json: Arc::new(overlays_json),
            all_slots_bin: Arc::new(all_slots_bin),
            tech_info,
            batches,
            layer_region_names,
            biome_inventories,
            images: Mutex::new(ImageCache::default()),
            bake_locks: Mutex::new(BTreeMap::new()),
        })
    }

    fn layer_image(
        &self,
        layer: MapLayer,
        mode: &str,
        side: usize,
        island: bool,
        trim: bool,
    ) -> Result<Arc<Vec<u8>>, String> {
        if !matches!(
            mode,
            "biome" | "depth" | "neutral" | "colour" | "previous-depth" | "previous-neutral"
        ) || !IMAGE_SIDES.contains(&side)
        {
            return Err("Unknown layer image mode".into());
        }
        let file = layer.storage_file().ok_or("Layer has no raster")?;
        let island =
            island || layer != MapLayer::Surface || !self.meta.capabilities().floating_island;
        // The page's Colour Depth toggle is page-local: "colour"
        // bakes the Colour Depth preset, or the applied custom
        // colour parameters while desktop Colour Depth is on, with
        // Biome Map off. Turning it off, or Biome Map on, while
        // desktop Colour Depth is on bakes the previous parameters
        // the desktop would restore. Desktop state never changes.
        let params = if matches!(mode, "previous-depth" | "previous-neutral") {
            crate::maps::previous_depth_params()
        } else {
            crate::maps::depth_params()
        };
        let version = crate::maps::depth_version();
        // Mesh Depth and Biome Mesh are desktop-only exclusions.
        // The web map always shades from the height grid and draws
        // the biome raster, even when those desktop features are
        // enabled for this profile.
        // Biome Shading changes every mode's bake (flat biome
        // included), so it is part of every key; the shared
        // version also bumps, which is what the page polls.
        let shading = crate::maps::biome_shading();
        let key = if mode != "biome" {
            format!(
                "{}/{mode}/{side}/{island}/{trim}/{version}/{}/{shading}",
                layer.id(),
                params.cache_key()
            )
        } else {
            format!("{}/{mode}/{side}/{island}/{trim}/{shading}", layer.id())
        };
        self.cached_image(&key, || {
            let depth_owned = raster_bytes(&self.root, self.profile, file)?;
            let depth: &[u8] = &depth_owned;
            let alternate;
            let heights = if island {
                None
            } else {
                let parse = |bytes: &[u8]| -> Vec<f32> {
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|chunk| f32::from_le_bytes(*chunk))
                        .collect()
                };
                alternate = crate::maps::heights_without_floating_island(
                    &self.meta,
                    &parse(depth),
                    &parse(&raster_bytes(
                        &self.root,
                        self.profile,
                        "depth-islands.bin",
                    )?),
                    &crate::maps::CaveIntervals::load(),
                )
                .ok_or("Imported surface raster does not match metadata")?;
                Some(alternate.as_slice())
            };
            bake_png_with(
                &self.meta,
                &self.batches,
                &self.layer_region_names[layer.index()],
                layer,
                mode,
                side,
                &raster_bytes(&self.root, self.profile, "biomes.bin")?,
                depth,
                heights,
                params,
                trim,
                shading,
            )
        })
    }

    /// Biome border segments for one layer as JSON world-coordinate
    /// pairs, cached like the layer images. Vector segments let the
    /// page stroke borders at a constant screen-space width; the
    /// previous baked PNG shrank below one pixel when the whole
    /// world was fitted to the canvas and broke into dotted steps.
    fn layer_borders(&self, layer: MapLayer) -> Result<Arc<Vec<u8>>, String> {
        let file = layer.storage_file().ok_or("Layer has no raster")?;
        self.cached_image(&format!("{}/borders-json", layer.id()), || {
            border_segments_json(
                &self.meta,
                &self.batches,
                &self.layer_region_names[layer.index()],
                layer,
                &raster_bytes(&self.root, self.profile, "biomes.bin")?,
                &raster_bytes(&self.root, self.profile, file)?,
            )
        })
    }

    /// Highlight mask for one biome region on one layer, cached
    /// like the layer images. The page draws the same mask at the
    /// desktop hover and selected alphas, so one bake serves both.
    fn layer_highlight(
        &self,
        layer: MapLayer,
        region: usize,
        side: usize,
    ) -> Result<Arc<Vec<u8>>, String> {
        if region >= self.layer_region_names[layer.index()].len() || !IMAGE_SIDES.contains(&side) {
            return Err("Unknown biome highlight".into());
        }
        let file = layer.storage_file().ok_or("Layer has no raster")?;
        self.cached_image(&format!("{}/highlight/{region}/{side}", layer.id()), || {
            bake_highlight_png(
                &self.meta,
                &self.batches,
                layer,
                &self.layer_region_names[layer.index()],
                asset_bytes("biomes.bin")?,
                asset_bytes(file)?,
                region,
                side,
            )
        })
    }

    fn overlay_image(&self, name: &str) -> Option<Arc<Vec<u8>>> {
        self.cached_image(&format!("overlay/{name}"), || match name {
            "lifepod" if self.meta.capabilities().lifepod_start => bake_mask_png(
                512,
                512,
                asset_bytes("lifepod-start-mask.bin")?,
                [218, 122, 158, 145],
                |value| value > 0,
            ),
            "vehicle" => {
                let value: serde_json::Value =
                    serde_json::from_slice(asset_bytes("mvb-placement.json")?)
                        .map_err(|e| e.to_string())?;
                let width = value["width"].as_u64().ok_or("Invalid vehicle mask")? as usize;
                let height = value["height"].as_u64().ok_or("Invalid vehicle mask")? as usize;
                if value["mask_orientation"].as_str() != Some("row0-maxZ") {
                    return Err("Invalid vehicle mask".into());
                }
                bake_mask_png(
                    width,
                    height,
                    asset_bytes("mvb-placement-mask.bin")?,
                    [247, 124, 128, 90],
                    |value| value == 0,
                )
            }
            _ => Err("Unknown overlay".into()),
        })
        .ok()
    }

    /// Single-flight image cache: concurrent requests for one layer
    /// bake it once; the rest wait and share the result. Cache hits
    /// for other layers never wait on a bake.
    fn cached_image(
        &self,
        key: &str,
        bake: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<Arc<Vec<u8>>, String> {
        if let Some(image) = lock(&self.images).get(key) {
            return Ok(image.clone());
        }
        // Single-flight per key, not one global bake lock: a slow
        // occlusion-heavy depth bake for one layer must not block
        // borders or another layer. Waiters for the same key share
        // the first result through the cache recheck below.
        let key_lock = {
            let mut locks = lock(&self.bake_locks);
            locks
                .entry(key.to_owned())
                .or_insert_with(|| Arc::new(Mutex::new(())))
                .clone()
        };
        let result = {
            let _baking = lock(&key_lock);
            if let Some(image) = lock(&self.images).get(key) {
                Ok(image.clone())
            } else {
                let image = Arc::new(bake()?);
                lock(&self.images).insert(key.to_owned(), image.clone());
                Ok(image)
            }
        };
        // Drop the lock entry when nobody is waiting on it. If
        // waiters hold clones, the last one to finish cleans up;
        // keeping it meanwhile prevents a duplicate bake race.
        let mut locks = lock(&self.bake_locks);
        if Arc::strong_count(&key_lock) <= 2
            && locks
                .get(key)
                .is_some_and(|existing| Arc::ptr_eq(existing, &key_lock))
        {
            locks.remove(key);
        }
        result
    }

    fn point(
        &self,
        layer: MapLayer,
        only_current: bool,
        include_inventory: bool,
        x: f32,
        z: f32,
    ) -> Option<Vec<u8>> {
        let file = layer.storage_file()?;
        let biomes = raster_bytes(&self.root, self.profile, "biomes.bin").ok()?;
        let depth = raster_bytes(&self.root, self.profile, file).ok()?;
        Some(point_json(
            PointContext {
                meta: &self.meta,
                batches: &self.batches,
                region_names: &self.layer_region_names[layer.index()],
                inventory: include_inventory
                    .then(|| &self.biome_inventories[layer.index()][usize::from(only_current)]),
                layer,
                biomes: &biomes,
                depth: &depth,
            },
            x,
            z,
        ))
    }

    fn entity_json(&self, entity: usize) -> Option<Vec<u8>> {
        let record = self.meta.types.get(entity)?;
        let mut properties = BTreeMap::new();
        // Same Technical Details provenance rules as desktop:
        // raw Inspect keys never show, only scalar values show,
        // and prefab/path fields stay behind the desktop Object
        // Information display options (off by default; the web
        // map has no such toggles).
        let display = crate::identifiers::DisplayOptions::default();
        for source in [
            self.tech_info["by_tech"].get(&record.tech),
            self.tech_info["by_entity"].get(&record.id),
        ]
        .into_iter()
        .flatten()
        {
            if let Some(values) = source.as_object() {
                for (key, value) in values {
                    if crate::inspect::is_raw_inspect_key(key) {
                        continue;
                    }
                    let text = match value {
                        serde_json::Value::String(text) if !text.trim().is_empty() => text.clone(),
                        serde_json::Value::Number(number) => number.to_string(),
                        serde_json::Value::Bool(flag) => {
                            if *flag { "Yes" } else { "No" }.to_owned()
                        }
                        _ => continue,
                    };
                    if display.allows_field(key, &text) {
                        properties.insert(key.clone(), serde_json::Value::String(text));
                    }
                }
            }
        }
        serde_json::to_vec(&serde_json::json!({"properties": properties})).ok()
    }
}

/// Biome and height at a point on one layer's raster. A layer with
/// no surface at the point (a cave layer's empty space, land below
/// the shoreline) reports neither, rather than the surface height.
struct PointContext<'a> {
    meta: &'a Metadata,
    batches: &'a BTreeMap<[i32; 3], String>,
    region_names: &'a [String],
    inventory: Option<&'a serde_json::Value>,
    layer: MapLayer,
    biomes: &'a [u8],
    depth: &'a [u8],
}

fn point_json(context: PointContext<'_>, x: f32, z: f32) -> Vec<u8> {
    let PointContext {
        meta,
        batches,
        region_names,
        inventory,
        layer,
        biomes,
        depth,
    } = context;
    let (region, height) = match map_index(meta, x, z) {
        Some(index) => {
            let height = index
                .checked_mul(4)
                .and_then(|offset| depth.get(offset..offset + 4))
                .and_then(|bytes| bytes.try_into().ok())
                .map(f32::from_le_bytes)
                .filter(|height| height.is_finite());
            let region = height.and_then(|height| {
                if layer == MapLayer::Surface {
                    biomes.get(index).map(|index| *index as usize)
                } else if layer == MapLayer::Land {
                    Some(0)
                } else {
                    let name = batches.get(&batch_at(meta, [x, height + 0.01, z]));
                    Some(
                        name.and_then(|name| region_names.iter().position(|value| value == name))
                            .unwrap_or(region_names.len() - 1),
                    )
                }
            });
            (region, height)
        }
        None => (None, None),
    };
    let biome = region.and_then(|region| region_names.get(region).cloned());
    let categories = region
        .and_then(|region| inventory.and_then(|inventory| inventory.get(region).cloned()))
        .unwrap_or_else(|| serde_json::json!([]));
    serde_json::to_vec(&serde_json::json!({
        "biome": biome,
        "region": region,
        "height": height,
        "categories": categories,
    }))
    .unwrap_or_else(|_| {
        b"{\"biome\":null,\"region\":null,\"height\":null,\"categories\":[]}".to_vec()
    })
}

fn image_step(width: usize, height: usize, side: usize) -> usize {
    width.max(height).div_ceil(side).max(1)
}

/// Border segments for one layer, using exactly the desktop region
/// rules: surface biome raster, every finite land sample as Land,
/// and cave regions from the authored batch at each finite height.
/// Coordinates are world X/Z rounded to a tenth of a metre, far
/// below one screen pixel at any zoom the page allows, which keeps
/// the payload compact.
fn border_segments_json(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    names: &[String],
    layer: MapLayer,
    biomes: &[u8],
    depth: &[u8],
) -> Result<Vec<u8>, String> {
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Map dimensions overflow")?;
    if meta.width < 2
        || meta.height < 2
        || !meta.world_size.is_finite()
        || meta.world_size <= 0.0
        || biomes.len() != pixels
        || depth.len() != pixels.checked_mul(4).ok_or("Map dimensions overflow")?
    {
        return Err("Imported map rasters do not match metadata".into());
    }
    if names.is_empty()
        || biomes
            .iter()
            .any(|biome| *biome as usize >= meta.biomes.len())
    {
        return Err("Imported map rasters do not match metadata".into());
    }
    let heights: Vec<f32> = depth
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| f32::from_le_bytes(*chunk))
        .collect();
    let regions = layer_regions(meta, batches, layer, names, biomes, &heights);
    let round = |value: f32| (value * 10.0).round() / 10.0;
    let segments: Vec<_> = crate::maps::border_segments(&regions, meta.width, meta.height)
        .iter()
        .map(|segment| {
            segment.map(|point| {
                let world = crate::maps::contour_world(meta, point);
                [round(world[0]), round(world[1])]
            })
        })
        .collect();
    serde_json::to_vec(&segments).map_err(|e| e.to_string())
}

/// Bake one layer image from the imported rasters, mirroring the
/// desktop biome/depth colours at browser-friendly resolution.
/// Output row 0 is north so the page can draw it unflipped.
#[cfg(test)]
fn bake_png(
    meta: &Metadata,
    layer: MapLayer,
    mode: &str,
    side: usize,
    biomes: &[u8],
    depth: &[u8],
    heights: Option<&[f32]>,
) -> Result<Vec<u8>, String> {
    let batches = BTreeMap::new();
    let names = layer_region_names(meta, &batches);
    bake_png_with(
        meta,
        &batches,
        &names[layer.index()],
        layer,
        mode,
        side,
        biomes,
        depth,
        heights,
        crate::maps::DepthParams::default(),
        false,
        1.0,
    )
}
fn encode_png_rgba(width: usize, height: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut png = Vec::new();
    let width = u32::try_from(width).map_err(|_| "Map dimensions overflow")?;
    let height = u32::try_from(height).map_err(|_| "Map dimensions overflow")?;
    let mut encoder = png::Encoder::new(&mut png, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(rgba).map_err(|e| e.to_string())?;
    drop(writer);
    Ok(png)
}

#[allow(clippy::too_many_arguments)]
fn bake_png_with(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    names: &[String],
    layer: MapLayer,
    mode: &str,
    side: usize,
    biomes: &[u8],
    depth: &[u8],
    heights: Option<&[f32]>,
    params: crate::maps::DepthParams,
    trim: bool,
    biome_shading: f32,
) -> Result<Vec<u8>, String> {
    let biome_shading = crate::maps::sanitize_biome_shading(biome_shading);
    let params = params.sanitized();
    // Colour Depth is Depth Map with Biome Map off: the pure ramp,
    // from the applied colour parameters or the Colour Depth
    // preset. The previous modes bake the parameters Colour Depth
    // replaced, with Biome Map on or off; the caller passes those
    // parameters in.
    let (mode, params) = match mode {
        "colour" => (
            "neutral",
            if params.depth_colouring {
                params
            } else {
                crate::maps::DepthPreset::ColourDepth.params()
            },
        ),
        "previous-depth" => ("depth", params),
        "previous-neutral" => ("neutral", params),
        mode => (mode, params),
    };
    if meta.width == 0
        || meta.height == 0
        || !meta.world_size.is_finite()
        || meta.world_size <= 0.0
        || !matches!(mode, "biome" | "depth" | "neutral")
        || !IMAGE_SIDES.contains(&side)
    {
        return Err("Imported map geometry is invalid".into());
    }
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Map dimensions overflow")?;
    let depth_bytes = pixels.checked_mul(4).ok_or("Map dimensions overflow")?;
    if biomes.len() != pixels
        || depth.len() != depth_bytes
        || heights.is_some_and(|heights| heights.len() != pixels)
    {
        return Err("Imported map rasters do not match metadata".into());
    }
    let height_at = |index: usize| {
        if let Some(heights) = heights {
            return heights.get(index).copied().unwrap_or(f32::NAN);
        }
        index
            .checked_mul(4)
            .and_then(|offset| depth.get(offset..offset + 4))
            .and_then(|bytes| bytes.try_into().ok())
            .map_or(f32::NAN, f32::from_le_bytes)
    };
    let step = image_step(meta.width, meta.height, side);
    let out_w = meta.width.div_ceil(step);
    let out_h = meta.height.div_ceil(step);
    // Depth and neutral modes share the desktop relief calculation
    // exactly, including its void-excluding depth range. Decode the
    // height raster once when the caller did not supply heights.
    let decoded_heights;
    let relief_heights: &[f32] = match heights {
        Some(heights) => heights,
        None => {
            decoded_heights = depth
                .as_chunks::<4>()
                .0
                .iter()
                .map(|chunk| f32::from_le_bytes(*chunk))
                .collect::<Vec<_>>();
            &decoded_heights
        }
    };
    if names.is_empty()
        || biomes
            .iter()
            .any(|biome| *biome as usize >= meta.biomes.len())
    {
        return Err("Imported map rasters do not match metadata".into());
    }
    // One region definition for biome colour, pigment, void range
    // and borders, matching the desktop layer view. Cave colours
    // therefore come from authored batches, not the surface biome
    // above them, and finite shoreline land stays Land.
    let relief_regions = layer_regions(meta, batches, layer, names, biomes, relief_heights);
    let relief_range =
        crate::maps::terrain_range_with(relief_heights, &relief_regions, names, params);
    // Mode "depth" is Depth Map plus Biome Map, so biome tinting
    // wins over a neutral preset here exactly as on the desktop;
    // mode "neutral" is Depth Map with Biome Map off and stays
    // grey, or the pure Colour Depth ramp when colouring is on.
    let tint_params = crate::maps::biome_tinted_params(params, mode == "depth");
    let shader = crate::maps::ReliefShader::new(meta, relief_range, tint_params);
    let trim_inside = crate::maps::trim_inside(meta, biomes);
    let bake_row = |out_y: usize| -> Vec<u8> {
        let mut row = vec![0u8; out_w * 4];
        // Flip vertically: raster row 0 is the southern edge.
        let y = meta.height - 1 - (out_y * step).min(meta.height - 1);
        for out_x in 0..out_w {
            let x = (out_x * step).min(meta.width - 1);
            let index = y * meta.width + x;
            let out = out_x * 4;
            // Trim Map Edge mirrors desktop: the surface void-biome
            // mask cuts every mode to the map background. Off (the
            // desktop default) keeps finite void terrain visible.
            // Depth Colouring in a depth mode applies the same
            // trim-style mask without flipping the toggle, with
            // the flat void colour outside instead of background.
            let colour_depth = params.depth_colouring && mode != "biome";
            if !trim_inside[index] && (trim || colour_depth) {
                let outside = if colour_depth {
                    [
                        crate::maps::DEPTH_COLOUR_VOID[0],
                        crate::maps::DEPTH_COLOUR_VOID[1],
                        crate::maps::DEPTH_COLOUR_VOID[2],
                        255,
                    ]
                } else {
                    [6, 21, 33, 255]
                };
                row[out..out + 4].copy_from_slice(&outside);
                continue;
            }
            let region = relief_regions[index];
            if region == REGION_NONE {
                row[out..out + 4].copy_from_slice(&[6, 21, 33, 255]);
                continue;
            }
            let region = region as usize;
            let Some(region) = names.get(region).map(|_| region) else {
                row[out..out + 4].copy_from_slice(&[6, 21, 33, 255]);
                continue;
            };
            let colour = crate::map_screen::color(region);
            let [mut r, mut g, mut b, _] = colour.to_array();
            if mode == "depth" || mode == "neutral" {
                let h = height_at(index);
                if !h.is_finite() {
                    row[out..out + 4].copy_from_slice(&[6, 21, 33, 255]);
                    continue;
                }
                // Match the desktop depth raster: a void-biome
                // label does not mask finite imported terrain by
                // itself. Trim Map Edge above is the opt-in cut;
                // Void Exclusion still applies to the relief
                // range, not to pixel visibility. Depth Colouring
                // is the exception: void cells are flat void
                // colour, as on the desktop.
                if params.depth_colouring
                    && names
                        .get(region)
                        .is_some_and(|name| crate::maps::void_biome(name))
                {
                    row[out..out + 4].copy_from_slice(&[
                        crate::maps::DEPTH_COLOUR_VOID[0],
                        crate::maps::DEPTH_COLOUR_VOID[1],
                        crate::maps::DEPTH_COLOUR_VOID[2],
                        255,
                    ]);
                    continue;
                }
                let light = shader.value(relief_heights, meta, x, y);
                // Shared colour formula: grey/biome pigment
                // normally, ramp x shade with biome pigment
                // blended over it by Biome Shading when Depth
                // Colouring is on (pure ramp in neutral mode or
                // at 0%, full tint at 100%).
                let shaded = crate::maps::depth_colour(
                    h,
                    light,
                    [r as f32, g as f32, b as f32],
                    tint_params,
                    mode == "neutral",
                    biome_shading,
                );
                r = shaded.r();
                g = shaded.g();
                b = shaded.b();
            }
            if mode == "biome" && biome_shading < 1.0 {
                // Flat biome fill fades toward the map background,
                // matching the desktop alpha over its background.
                let fade = |channel: u8, background: u8| {
                    (background as f32 + biome_shading * (channel as f32 - background as f32))
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                r = fade(r, 6);
                g = fade(g, 21);
                b = fade(b, 33);
            }
            row[out..out + 4].copy_from_slice(&[r, g, b, 255]);
        }
        row
    };
    // Rows are independent and concatenated in fixed order, so a
    // parallel bake is deterministic and pixel-identical. Cap at
    // four workers: per-key single-flight already allows different
    // layers to bake concurrently, and unbounded nesting would
    // oversubscribe the machine during occlusion-heavy presets.
    let workers = if out_w.saturating_mul(out_h) >= 262_144 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 4)
    } else {
        1
    };
    let rows: Vec<usize> = (0..out_h).collect();
    let rgba: Vec<u8> = if workers == 1 {
        rows.into_iter().flat_map(bake_row).collect()
    } else {
        let chunk = rows.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let handles: Vec<_> = rows
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || chunk.iter().flat_map(|&y| bake_row(y)).collect::<Vec<_>>())
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("web layer bake worker"))
                .collect()
        })
    };
    encode_png_rgba(out_w, out_h, &rgba)
}

/// Response body without copying the large shared payloads
/// (objects, layer images, cached slots) on every request.
enum Body {
    Static(&'static [u8]),
    Shared(Arc<Vec<u8>>),
    Owned(Vec<u8>),
}

impl Body {
    fn as_slice(&self) -> &[u8] {
        match self {
            Body::Static(bytes) => bytes,
            Body::Shared(bytes) => bytes,
            Body::Owned(bytes) => bytes,
        }
    }
    fn len(&self) -> usize {
        self.as_slice().len()
    }
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: Body,
    location: Option<String>,
    allow_get: bool,
}

impl Response {
    fn new(status: &'static str, content_type: &'static str, body: Body) -> Self {
        Self {
            status,
            content_type,
            body,
            location: None,
            allow_get: false,
        }
    }
    fn ok_static(content_type: &'static str, body: &'static [u8]) -> Self {
        Self::new("200 OK", content_type, Body::Static(body))
    }
    fn ok_shared(content_type: &'static str, body: Arc<Vec<u8>>) -> Self {
        Self::new("200 OK", content_type, Body::Shared(body))
    }
    fn ok_owned(content_type: &'static str, body: Vec<u8>) -> Self {
        Self::new("200 OK", content_type, Body::Owned(body))
    }
    fn plain(status: &'static str, body: &str) -> Self {
        Self::new(
            status,
            "text/plain; charset=utf-8",
            Body::Owned(body.as_bytes().to_vec()),
        )
    }
    fn not_found() -> Self {
        Self::plain("404 Not Found", "Not found")
    }
    fn bad_request() -> Self {
        Self::plain("400 Bad Request", "Bad request")
    }
    fn internal_error() -> Self {
        Self::plain("500 Internal Server Error", "Internal server error")
    }
    fn forbidden() -> Self {
        Self::plain("403 Forbidden", "Forbidden")
    }
    fn method_not_allowed() -> Self {
        let mut response = Self::plain("405 Method Not Allowed", "GET only");
        response.allow_get = true;
        response
    }
    fn redirect(location: String) -> Self {
        let mut response = Self::plain("308 Permanent Redirect", "Redirect");
        response.location = Some(location);
        response
    }
}

fn query_value<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    let mut found = None;
    for pair in query.split('&') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        if name == key {
            if found.is_some() {
                return None;
            }
            found = Some(value);
        }
    }
    found
}

/// Depth state polled by the page. Depth Map Settings and Mesh
/// Depth are desktop-only, so this carries only the shared applied
/// depth version, Prefer IDs, whether desktop Colour Depth is on,
/// and the Colour Depth legend bar's stops for the colour
/// parameters the page would bake, so the page can draw the same
/// scale while its Colour Depth and Depth Map toggles are on; no
/// other parameters, presets or Mesh Depth state are served to
/// the browser. The page's own toggles stay page-local, as its
/// Biome Map and Depth Map toggles always have, and the server
/// stays read-only.
fn depth_payload() -> Vec<u8> {
    let params = crate::maps::depth_params();
    // The colour bake uses the applied parameters while desktop
    // Colour Depth is on, custom values included, and the Colour
    // Depth preset when the page turns Colour Depth on itself.
    let colour_params = if params.depth_colouring {
        params
    } else {
        crate::maps::DepthPreset::ColourDepth.params()
    };
    let legend = crate::maps::depth_legend_active(colour_params).then(|| {
        serde_json::json!({
            "min_y": colour_params.depth_colour_min_y,
            "max_y": colour_params.depth_colour_max_y,
            "stops": crate::maps::depth_colour_legend_stops(colour_params)
                .into_iter()
                .map(|(y, rgb)| serde_json::json!([y, rgb]))
                .collect::<Vec<_>>(),
        })
    });
    serde_json::to_vec(&serde_json::json!({
        "version": crate::maps::depth_version(),
        // Polled with the depth version so toggling Prefer IDs on the
        // desktop relabels an already-open web map without a reload.
        "prefer_ids": crate::identifiers::prefer_ids(),
        "colour_depth": params.depth_colouring,
        "depth_legend": legend,
    }))
    .unwrap_or_default()
}

/// Route one authenticated request path (token prefix stripped).
fn route(data: &Data, path: &str, query: &str) -> Response {
    match path {
        "" | "/" | "/index.html" => {
            Response::ok_static("text/html; charset=utf-8", INDEX_HTML.as_bytes())
        }
        "/app.js" => Response::ok_static("text/javascript; charset=utf-8", APP_JS.as_bytes()),
        "/style.css" => Response::ok_static("text/css; charset=utf-8", STYLE_CSS.as_bytes()),
        "/api/icon/biome-legend.png" => {
            Response::ok_static("image/png", include_bytes!("../assets/biome-legend.png"))
        }
        "/api/icon/marker-colours.png" => {
            Response::ok_static("image/png", include_bytes!("../assets/marker-colours.png"))
        }
        "/api/meta.json" => Response::ok_shared("application/json", data.meta_json.clone()),
        "/api/depth.json" => Response::ok_owned("application/json", depth_payload()),
        "/api/objects.bin" => {
            Response::ok_shared("application/octet-stream", data.objects_bin.clone())
        }
        "/api/slots.bin" => {
            Response::ok_shared("application/octet-stream", data.all_slots_bin.clone())
        }
        "/api/entity" => match query_value(query, "entity")
            .and_then(|value| value.parse().ok())
            .and_then(|entity| data.entity_json(entity))
        {
            Some(entity) => Response::ok_owned("application/json", entity),
            None => Response::not_found(),
        },
        "/api/sites.json" => Response::ok_shared("application/json", data.sites_json.clone()),
        "/api/overlays.json" => Response::ok_shared("application/json", data.overlays_json.clone()),
        "/api/overlay/lifepod.png" | "/api/overlay/vehicle.png" => {
            let name = path
                .trim_start_matches("/api/overlay/")
                .trim_end_matches(".png");
            match data.overlay_image(name) {
                Some(image) => Response::ok_shared("image/png", image),
                None => Response::not_found(),
            }
        }
        "/api/point" => {
            let parse = |key: &str| {
                query_value(query, key)
                    .and_then(|v| v.parse::<f32>().ok())
                    .filter(|value| value.is_finite())
            };
            let layer = if query.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| name == "layer")
            }) {
                query_value(query, "layer")
                    .and_then(MapLayer::from_id)
                    .filter(|layer| layer.is_major())
            } else {
                Some(MapLayer::Surface)
            };
            let only_current = if query.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| name == "only_current")
            }) {
                match query_value(query, "only_current") {
                    Some("1") => Some(true),
                    Some("0") => Some(false),
                    _ => None,
                }
            } else {
                Some(false)
            };
            let include_inventory = if query.split('&').any(|pair| {
                pair.split_once('=')
                    .is_some_and(|(name, _)| name == "inventory")
            }) {
                match query_value(query, "inventory") {
                    Some("1") => Some(true),
                    Some("0") => Some(false),
                    _ => None,
                }
            } else {
                Some(false)
            };
            match (
                layer,
                only_current,
                include_inventory,
                parse("x"),
                parse("z"),
            ) {
                (Some(layer), Some(only_current), Some(include_inventory), Some(x), Some(z)) => {
                    match data.point(layer, only_current, include_inventory, x, z) {
                        Some(point) => Response::ok_owned("application/json", point),
                        None => Response::internal_error(),
                    }
                }
                _ => Response::not_found(),
            }
        }
        _ => {
            // /api/layer/{id}/{biome|depth|neutral|colour|previous-depth|previous-neutral}.png,
            // /api/layer/{id}/borders.json and
            // /api/layer/{id}/highlight/{region}.png
            let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            if parts.len() == 5
                && parts[0] == "api"
                && parts[1] == "layer"
                && parts[3] == "highlight"
            {
                let has_size = query
                    .split('&')
                    .any(|pair| pair.split_once('=').is_some_and(|(name, _)| name == "size"));
                let side = if has_size {
                    query_value(query, "size")
                        .and_then(|value| value.parse::<usize>().ok())
                        .filter(|side| IMAGE_SIDES.contains(side))
                } else {
                    Some(DEFAULT_IMAGE_SIDE)
                };
                if let Some(layer) = MapLayer::from_id(parts[2])
                    && layer.is_major()
                    && let Some(region) = parts[4]
                        .strip_suffix(".png")
                        .and_then(|value| value.parse::<usize>().ok())
                        .filter(|region| *region < data.layer_region_names[layer.index()].len())
                    && let Some(side) = side
                {
                    return match data.layer_highlight(layer, region, side) {
                        Ok(image) => Response::ok_shared("image/png", image),
                        Err(_) => Response::internal_error(),
                    };
                }
                return Response::not_found();
            }
            if parts.len() == 4 && parts[0] == "api" && parts[1] == "layer" {
                if parts[3] == "borders.json"
                    && let Some(layer) = MapLayer::from_id(parts[2])
                    && layer.is_major()
                {
                    return match data.layer_borders(layer) {
                        Ok(segments) => Response::ok_shared("application/json", segments),
                        Err(_) => Response::internal_error(),
                    };
                }
                let mode = parts[3].strip_suffix(".png").unwrap_or("");
                let has = |key: &str| {
                    query
                        .split('&')
                        .any(|pair| pair.split_once('=').is_some_and(|(name, _)| name == key))
                };
                let side = if has("size") {
                    query_value(query, "size")
                        .and_then(|value| value.parse::<usize>().ok())
                        .filter(|side| IMAGE_SIDES.contains(side))
                } else {
                    Some(DEFAULT_IMAGE_SIDE)
                };
                let island = if has("island") {
                    match query_value(query, "island") {
                        Some("1") => Some(true),
                        Some("0") => Some(false),
                        _ => None,
                    }
                } else {
                    Some(true)
                };
                // Trim Map Edge defaults off, as on desktop.
                let trim = if has("trim") {
                    match query_value(query, "trim") {
                        Some("1") => Some(true),
                        Some("0") => Some(false),
                        _ => None,
                    }
                } else {
                    Some(false)
                };
                if let Some(layer) = MapLayer::from_id(parts[2])
                    && layer.is_major()
                    && matches!(
                        mode,
                        "biome"
                            | "depth"
                            | "neutral"
                            | "colour"
                            | "previous-depth"
                            | "previous-neutral"
                    )
                    && let Some(side) = side
                    && let Some(island) = island
                    && let Some(trim) = trim
                {
                    return match data.layer_image(layer, mode, side, island, trim) {
                        Ok(image) => Response::ok_shared("image/png", image),
                        Err(_) => Response::internal_error(),
                    };
                }
            }
            Response::not_found()
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Only a known loopback peer may be served; an unknown peer address
/// fails closed rather than being treated as local.
fn peer_allowed(peer: Option<SocketAddr>) -> bool {
    peer.is_some_and(|peer| peer.ip().is_loopback())
}

enum Line {
    Text(Vec<u8>),
    Eof,
    Incomplete,
    TooLong,
    Failed,
}

/// Read one CRLF/LF-terminated line without ever buffering more than
/// `max` bytes for it, under an overall request deadline so a slow
/// drip cannot hold a handler past the deadline.
fn read_bounded_line(reader: &mut BufReader<TcpStream>, deadline: Instant, max: usize) -> Line {
    let mut line = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Line::Failed;
        }
        let _ = reader.get_ref().set_read_timeout(Some(remaining));
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Line::Failed,
        };
        if buffer.is_empty() {
            return if line.is_empty() {
                Line::Eof
            } else {
                Line::Incomplete
            };
        }
        if let Some(end) = buffer.iter().position(|byte| *byte == b'\n') {
            if line.len() + end + 1 > max {
                return Line::TooLong;
            }
            line.extend_from_slice(&buffer[..end]);
            reader.consume(end + 1);
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Line::Text(line);
        }
        if line.len() + buffer.len() > max {
            return Line::TooLong;
        }
        let length = buffer.len();
        line.extend_from_slice(buffer);
        reader.consume(length);
    }
}

/// Validate the headers that matter for a loopback, token-in-URL page:
/// the authority must be this server (DNS-rebinding defence in depth),
/// cross-site fetches are refused, and a GET carries no body framing.
/// The web map is read-only; there is no write route.
fn validate_headers(lines: &[Vec<u8>], port: u16) -> Result<(), Response> {
    let mut host: Option<String> = None;
    let mut fetch_site: Option<String> = None;
    let mut content_length: Option<String> = None;
    for line in lines {
        if line
            .first()
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
        {
            return Err(Response::bad_request());
        }
        let Some(colon) = line.iter().position(|byte| *byte == b':') else {
            return Err(Response::bad_request());
        };
        let (name, value) = line.split_at(colon);
        let value = &value[1..];
        let token = |byte: &u8| {
            byte.is_ascii_alphanumeric()
                || matches!(
                    byte,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        };
        if name.is_empty() || !name.iter().all(token) {
            return Err(Response::bad_request());
        }
        if value
            .iter()
            .any(|byte| (*byte < 0x20 && *byte != b'\t') || *byte == 0x7f)
        {
            return Err(Response::bad_request());
        }
        let value = String::from_utf8_lossy(value).trim().to_owned();
        let slot = match name.to_ascii_lowercase().as_slice() {
            b"host" => &mut host,
            b"sec-fetch-site" => &mut fetch_site,
            b"content-length" => &mut content_length,
            b"transfer-encoding" | b"expect" => return Err(Response::bad_request()),
            _ => continue,
        };
        if slot.is_some() {
            return Err(Response::bad_request());
        }
        *slot = Some(value);
    }
    let Some(host) = host else {
        return Err(Response::bad_request());
    };
    if !host.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
        && !host.eq_ignore_ascii_case(&format!("localhost:{port}"))
    {
        return Err(Response::bad_request());
    }
    if let Some(site) = fetch_site
        && !matches!(site.to_ascii_lowercase().as_str(), "same-origin" | "none")
    {
        return Err(Response::forbidden());
    }
    let length = match content_length {
        Some(length) => length
            .parse::<usize>()
            .map_err(|_| Response::bad_request())?,
        None => 0,
    };
    if length != 0 {
        return Err(Response::bad_request());
    }
    Ok(())
}

/// Write under an overall deadline: a client reading a byte at a
/// time must not hold a handler past it, however often the
/// per-syscall timeout would reset.
fn write_all_deadline(stream: &mut TcpStream, bytes: &[u8], deadline: Instant) {
    for chunk in bytes.chunks(64 * 1024) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return;
        }
        let _ = stream.set_write_timeout(Some(remaining));
        if stream.write_all(chunk).is_err() {
            return;
        }
    }
}

fn write_response(stream: &mut TcpStream, response: &Response, head_only: bool) {
    let mut header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'\r\nX-Frame-Options: DENY\r\nCross-Origin-Resource-Policy: same-origin\r\n",
        response.status,
        response.content_type,
        response.body.len()
    );
    if let Some(location) = &response.location {
        header.push_str(&format!("Location: {location}\r\n"));
    }
    if response.allow_get {
        header.push_str("Allow: GET\r\n");
    }
    header.push_str("\r\n");
    let deadline = Instant::now() + Duration::from_secs(10);
    write_all_deadline(stream, header.as_bytes(), deadline);
    if !head_only {
        write_all_deadline(stream, response.body.as_slice(), deadline);
    }
    let _ = stream.flush();
}

/// Answer before the request headers have been read (unauthenticated,
/// redirect, wrong method), then briefly drain a bounded amount so
/// closing with unread bytes does not reset the response away. The
/// decision itself never waits for those headers.
fn respond_early(
    stream: &mut TcpStream,
    reader: &mut BufReader<TcpStream>,
    response: &Response,
    head_only: bool,
) {
    write_response(stream, response, head_only);
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + Duration::from_millis(100);
    let mut drained = 0usize;
    let mut buffer = [0u8; 4096];
    while drained <= MAX_HEADER_BYTES {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = reader.get_ref().set_read_timeout(Some(remaining));
        match reader.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => drained += count,
        }
    }
}

/// State shared between the accept loop, handlers and the owner.
struct Shared {
    stop: AtomicBool,
    active: Mutex<BTreeMap<u64, TcpStream>>,
    failure: Mutex<Option<String>>,
    #[cfg(test)]
    active_changed: Condvar,
    #[cfg(test)]
    request_timeout: Mutex<Duration>,
}

impl Shared {
    fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            active: Mutex::new(BTreeMap::new()),
            failure: Mutex::new(None),
            #[cfg(test)]
            active_changed: Condvar::new(),
            #[cfg(test)]
            request_timeout: Mutex::new(REQUEST_TIMEOUT),
        }
    }
    /// Register a handler's socket, enforcing the handler cap.
    fn register(&self, id: u64, stream: TcpStream) -> bool {
        let mut active = lock(&self.active);
        if active.len() >= MAX_HANDLERS {
            return false;
        }
        active.insert(id, stream);
        #[cfg(test)]
        self.active_changed.notify_all();
        true
    }
    fn unregister(&self, id: u64) {
        lock(&self.active).remove(&id);
        #[cfg(test)]
        self.active_changed.notify_all();
    }
    #[cfg(test)]
    fn set_request_timeout(&self, timeout: Duration) {
        *lock(&self.request_timeout) = timeout;
    }
    #[cfg(test)]
    fn wait_for_active_count(&self, expected: usize) {
        let started = Instant::now();
        let deadline = started + Duration::from_secs(30);
        let mut active = lock(&self.active);
        while active.len() != expected {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "web handlers did not reach {expected} after {:?}; active={}",
                started.elapsed(),
                active.len()
            );
            let (next, _) = self
                .active_changed
                .wait_timeout(active, remaining)
                .unwrap_or_else(|error| error.into_inner());
            active = next;
        }
    }
    fn fail(&self, message: String) {
        let mut failure = lock(&self.failure);
        if failure.is_none() {
            *failure = Some(message);
        }
    }
    fn failure(&self) -> Option<String> {
        lock(&self.failure).clone()
    }
    /// Shut down every in-flight handler socket so stopping the
    /// server does not leave requests being served behind it.
    fn shutdown_active(&self) {
        for stream in lock(&self.active).values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Consecutive accept errors tolerated (with backoff) before the
/// accept loop gives up and surfaces the failure to the owner.
const MAX_ACCEPT_ERRORS: u32 = 20;

fn note_accept_error(shared: &Shared, consecutive: u32, error: &std::io::Error) -> bool {
    if consecutive < MAX_ACCEPT_ERRORS {
        return true;
    }
    shared.fail(format!("the server stopped accepting connections: {error}"));
    false
}

struct ActiveGuard {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.shared.unregister(self.id);
    }
}

fn handle(stream: &mut TcpStream, data: &Data, token: &str, port: u16, shared: &Shared) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::with_capacity(8192, clone);
    #[cfg(test)]
    let request_timeout = *lock(&shared.request_timeout);
    #[cfg(not(test))]
    let request_timeout = REQUEST_TIMEOUT;
    let deadline = Instant::now() + request_timeout;
    let request_line = match read_bounded_line(&mut reader, deadline, MAX_REQUEST_LINE_BYTES) {
        Line::Text(line) => line,
        Line::TooLong => {
            respond_early(
                stream,
                &mut reader,
                &Response::plain("414 URI Too Long", "URI too long"),
                false,
            );
            return;
        }
        _ => return,
    };
    let Ok(request_line) = std::str::from_utf8(&request_line) else {
        respond_early(stream, &mut reader, &Response::bad_request(), false);
        return;
    };
    let parts: Vec<&str> = request_line.split(' ').collect();
    if parts.len() != 3
        || parts.iter().any(|part| part.is_empty())
        || !matches!(parts[2], "HTTP/1.0" | "HTTP/1.1")
        || !parts[1].starts_with('/')
        || parts[1].bytes().any(|byte| byte < 0x21 || byte == 0x7f)
    {
        respond_early(stream, &mut reader, &Response::bad_request(), false);
        return;
    }
    let (method, target) = (parts[0], parts[1]);
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    // Authenticate from the request line alone, before reading any
    // header an unauthenticated sender chooses to drip-feed.
    let segment = path[1..].split('/').next().unwrap_or("");
    if !constant_time_eq(segment.as_bytes(), token.as_bytes()) {
        respond_early(
            stream,
            &mut reader,
            &Response::not_found(),
            method == "HEAD",
        );
        return;
    }
    if path.len() == token.len() + 1 {
        // /token without the slash would resolve the page's relative
        // assets outside the token prefix; send it to /token/ first.
        let location = if query.is_empty() {
            format!("/{token}/")
        } else {
            format!("/{token}/?{query}")
        };
        respond_early(
            stream,
            &mut reader,
            &Response::redirect(location),
            method == "HEAD",
        );
        return;
    }
    let inner_path = &path[token.len() + 1..];
    if method != "GET" {
        respond_early(
            stream,
            &mut reader,
            &Response::method_not_allowed(),
            method == "HEAD",
        );
        return;
    }
    let mut headers = Vec::new();
    let mut header_bytes = 0usize;
    loop {
        match read_bounded_line(&mut reader, deadline, MAX_HEADER_LINE_BYTES) {
            Line::Text(line) if line.is_empty() => break,
            Line::Text(line) => {
                header_bytes += line.len() + 2;
                if header_bytes > MAX_HEADER_BYTES || headers.len() >= MAX_HEADERS {
                    respond_early(
                        stream,
                        &mut reader,
                        &Response::plain(
                            "431 Request Header Fields Too Large",
                            "Headers too large",
                        ),
                        false,
                    );
                    return;
                }
                headers.push(line);
            }
            Line::TooLong => {
                respond_early(
                    stream,
                    &mut reader,
                    &Response::plain("431 Request Header Fields Too Large", "Headers too large"),
                    false,
                );
                return;
            }
            _ => return,
        }
    }
    if let Err(response) = validate_headers(&headers, port) {
        respond_early(stream, &mut reader, &response, false);
        return;
    }
    if shared.stop.load(Ordering::Acquire) {
        return;
    }
    // Imported data is validated at start, but a handler must still
    // answer rather than die if anything unexpected panics.
    let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        route(data, inner_path, query)
    }))
    .unwrap_or_else(|_| Response::internal_error());
    // A stop that landed while routing or baking wins over the
    // response: nothing is served after the server is stopped.
    if shared.stop.load(Ordering::Acquire) {
        return;
    }
    write_response(stream, &response, false);
}

/// A running web map server. Dropping it stops the server.
pub(crate) struct Server {
    url: String,
    port: u16,
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub(crate) fn start(root: std::path::PathBuf) -> Result<Self, String> {
        Self::start_with(Data::from_imported(root)?)
    }

    fn start_with(data: Data) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let token = crate::common::random_hex(16)?;
        let url = format!("http://127.0.0.1:{port}/{token}/");
        let shared = Arc::new(Shared::new());
        let accept_shared = shared.clone();
        let data = Arc::new(data);
        let thread = std::thread::Builder::new()
            .name("atlas-web-map".into())
            .spawn(move || {
                let mut next_id = 0u64;
                let mut accept_errors = 0u32;
                loop {
                    let mut stream = match listener.accept() {
                        Ok((stream, _)) => {
                            accept_errors = 0;
                            stream
                        }
                        Err(error) => {
                            if accept_shared.stop.load(Ordering::Acquire) {
                                break;
                            }
                            accept_errors += 1;
                            if !note_accept_error(&accept_shared, accept_errors, &error) {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(
                                (10 * u64::from(accept_errors)).min(100),
                            ));
                            continue;
                        }
                    };
                    if accept_shared.stop.load(Ordering::Acquire) {
                        break;
                    }
                    if !peer_allowed(stream.peer_addr().ok()) {
                        continue;
                    }
                    next_id += 1;
                    let id = next_id;
                    let Ok(registered) = stream.try_clone() else {
                        continue;
                    };
                    if !accept_shared.register(id, registered) {
                        // Handler cap reached: drop the connection
                        // rather than spawn unbounded threads.
                        continue;
                    }
                    let guard = ActiveGuard {
                        shared: accept_shared.clone(),
                        id,
                    };
                    let data = data.clone();
                    let token = token.clone();
                    let handler_shared = accept_shared.clone();
                    let spawned = std::thread::Builder::new()
                        .name("atlas-web-map-handler".into())
                        .spawn(move || {
                            let _guard = guard;
                            handle(&mut stream, &data, &token, port, &handler_shared);
                        });
                    if let Err(error) = spawned {
                        // The guard in the dropped closure has already
                        // unregistered the socket. A server that
                        // cannot start handlers is dead; say so.
                        accept_shared.fail(format!(
                            "the server could not start a request handler: {error}"
                        ));
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url,
            port,
            shared,
            thread: Some(thread),
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    /// Why the accept loop died, if it has. The owner surfaces this
    /// instead of leaving a dead URL looking live.
    pub(crate) fn failure(&self) -> Option<String> {
        self.shared.failure()
    }

    pub(crate) fn open_in_browser(&self) {
        crate::common::open_external(&self.url);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Wake the blocking accept so the thread can observe the stop.
        let _ = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.shared.shutdown_active();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cave_batches_with_empty_biome_are_valid() {
        // Fresh imports: most batches have no cave classification.
        let batches: Vec<CaveBatch> = serde_json::from_str(
            r#"[{"batch":[6,14,2],"biome":"","layer":null},{"batch":[13,10,15],"biome":"LavaFalls","layer":"lava-lakes"}]"#,
        )
        .unwrap();
        assert!(valid_cave_batches(&batches));
        assert!(!valid_cave_batches(&[CaveBatch {
            batch: [0, 0, 0],
            biome: "x".repeat(129),
            layer: None,
        }]));
    }

    fn synthetic_meta() -> Metadata {
        serde_json::from_value(serde_json::json!({
            "game_id": "subnautica",
            "width": 4, "height": 4, "world_size": 4096.0,
            "origin": [-2048, -500, -2048],
            "biomes": ["safe", "void"],
            "types": [], "sources": [], "slot_biomes": {}, "candidates": {}
        }))
        .unwrap()
    }

    fn synthetic_data() -> Data {
        Data {
            root: std::env::temp_dir(),
            profile: false,
            meta: synthetic_meta(),
            meta_json: Arc::new(b"{}".to_vec()),
            objects_bin: Arc::new(Vec::new()),
            sites_json: Arc::new(b"{\"sites\":[]}".to_vec()),
            overlays_json: Arc::new(b"{}".to_vec()),
            all_slots_bin: Arc::new(Vec::new()),
            tech_info: serde_json::json!({}),
            batches: BTreeMap::new(),
            layer_region_names: vec![vec!["safe".into(), "void".into()]; MapLayer::MAJOR.len()],
            biome_inventories: vec![
                [serde_json::json!([[], []]), serde_json::json!([[], []])];
                MapLayer::MAJOR.len()
            ],
            images: Mutex::new(ImageCache::default()),
            bake_locks: Mutex::new(BTreeMap::new()),
        }
    }

    fn raw(server: &Server, request: &str) -> String {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response
    }

    fn token(server: &Server) -> String {
        server
            .url()
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn bake_png_flips_rows_and_border_segments_follow_regions() {
        let meta = synthetic_meta();
        // Southern row biome 0, northern row biome 1.
        let mut biomes = vec![0u8; 16];
        biomes[12..16].fill(1);
        let depth: Vec<u8> = [-100.0f32; 16]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        let png = bake_png(
            &meta,
            MapLayer::Surface,
            "biome",
            1024,
            &biomes,
            &depth,
            None,
        )
        .unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (4, 4));
        // First output row is north (biome 1), last is south (biome 0).
        let north = crate::map_screen::color(1).to_array();
        let south = crate::map_screen::color(0).to_array();
        assert_eq!(&buffer[0..4], &north);
        assert_eq!(&buffer[48..52], &south);
        // Depth modes also bake; bad rasters are rejected.
        assert!(
            bake_png(
                &meta,
                MapLayer::Surface,
                "depth",
                1024,
                &biomes,
                &depth,
                None
            )
            .is_ok()
        );
        assert!(
            bake_png(
                &meta,
                MapLayer::Surface,
                "neutral",
                1024,
                &biomes,
                &depth,
                None
            )
            .is_ok()
        );
        // Border segments are vectors in world coordinates along
        // the biome boundary, not a baked raster.
        let batches = BTreeMap::new();
        let segments: Vec<[[f32; 2]; 2]> = serde_json::from_slice(
            &border_segments_json(
                &meta,
                &batches,
                &meta.biomes,
                MapLayer::Surface,
                &biomes,
                &depth,
            )
            .unwrap(),
        )
        .unwrap();
        assert!(!segments.is_empty());
        assert!(segments.iter().flatten().all(|point| {
            point[0] >= -2048.0 && point[0] <= 2048.0 && point[1] >= -2048.0 && point[1] <= 2048.0
        }));
        assert!(
            border_segments_json(
                &meta,
                &batches,
                &meta.biomes,
                MapLayer::Surface,
                &[0],
                &depth
            )
            .is_err()
        );
        // Four quadrants meeting at the world origin: collinear
        // exact branches merge into one vertical and one horizontal
        // segment crossing at the origin.
        let quadrants = [
            0, 0, 1, 1, //
            0, 0, 1, 1, //
            1, 1, 0, 0, //
            1, 1, 0, 0,
        ];
        let segments: Vec<[[f32; 2]; 2]> = serde_json::from_slice(
            &border_segments_json(
                &meta,
                &batches,
                &meta.biomes,
                MapLayer::Surface,
                &quadrants,
                &depth,
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(segments.len(), 2, "{segments:?}");
        assert!(
            segments
                .iter()
                .all(|segment| segment[0][0] == segment[1][0] || segment[0][1] == segment[1][1]),
            "not axis-aligned: {segments:?}"
        );
        assert!(
            segments.iter().any(|segment| segment[0][0] == 0.0
                && segment[1][0] == 0.0
                && segment[0][1] < 0.0
                && segment[1][1] > 0.0),
            "no vertical segment through origin: {segments:?}"
        );
        assert!(
            segments.iter().any(|segment| segment[0][1] == 0.0
                && segment[1][1] == 0.0
                && segment[0][0] < 0.0
                && segment[1][0] > 0.0),
            "no horizontal segment through origin: {segments:?}"
        );
        assert!(bake_png(&meta, MapLayer::Surface, "biome", 1024, &[0], &depth, None).is_err());
        // Highlight masks use the desktop gold, flip rows north-first,
        // and leave other regions transparent.
        let highlight = bake_highlight_png(
            &meta,
            &BTreeMap::new(),
            MapLayer::Surface,
            &meta.biomes,
            &biomes,
            &depth,
            1,
            1024,
        )
        .unwrap();
        let decoder = png::Decoder::new(std::io::Cursor::new(&highlight));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (4, 4));
        assert_eq!(&buffer[0..4], &[248, 226, 160, 255]);
        assert_eq!(&buffer[48..52], &[0, 0, 0, 0]);
        assert!(
            bake_highlight_png(
                &meta,
                &BTreeMap::new(),
                MapLayer::Surface,
                &meta.biomes,
                &biomes,
                &depth,
                1,
                512
            )
            .is_err()
        );
        assert!(
            bake_highlight_png(
                &meta,
                &BTreeMap::new(),
                MapLayer::Surface,
                &meta.biomes,
                &[0],
                &depth,
                1,
                1024
            )
            .is_err()
        );
    }

    #[test]
    fn web_trim_map_edge_mirrors_desktop_default_off_and_cut_on() {
        let meta = synthetic_meta();
        // Northern row is void biome. Finite imported terrain
        // there must shade in both depth modes; only the missing
        // height is background with Trim Map Edge off (the desktop
        // default); with it on, the void row cuts to background in
        // every mode, biome included.
        let mut biomes = vec![0u8; 16];
        biomes[12..16].fill(1);
        let mut heights = [-100.0f32; 16];
        heights[15] = f32::NAN;
        let depth: Vec<u8> = heights.iter().flat_map(|h| h.to_le_bytes()).collect();
        for mode in ["depth", "neutral"] {
            let png =
                bake_png(&meta, MapLayer::Surface, mode, 1024, &biomes, &depth, None).unwrap();
            let decoder = png::Decoder::new(std::io::Cursor::new(&png));
            let mut reader = decoder.read_info().unwrap();
            let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut buffer).unwrap();
            assert_ne!(&buffer[0..4], &[6, 21, 33, 255], "{mode}");
            assert_eq!(&buffer[12..16], &[6, 21, 33, 255], "{mode}");
        }
        for mode in ["biome", "depth", "neutral"] {
            let png = bake_png_with(
                &meta,
                &BTreeMap::new(),
                &meta.biomes,
                MapLayer::Surface,
                mode,
                1024,
                &biomes,
                &depth,
                None,
                crate::maps::DepthParams::default(),
                true,
                1.0,
            )
            .unwrap();
            let decoder = png::Decoder::new(std::io::Cursor::new(&png));
            let mut reader = decoder.read_info().unwrap();
            let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut buffer).unwrap();
            assert_eq!(&buffer[0..4], &[6, 21, 33, 255], "trim {mode}");
            assert_ne!(&buffer[48..52], &[6, 21, 33, 255], "trim {mode} inside");
        }
        // The page mirrors the desktop defaults and controls.
        assert!(INDEX_HTML.contains("id=\"opt-trim-map-edge\"> Trim Map Edge"));
        assert!(INDEX_HTML.contains("id=\"opt-terrain-lod\" checked> Terrain LOD"));
        assert!(APP_JS.contains("trim=${trim}"));
        assert!(APP_JS.contains("effectiveLayerResolution"));
    }

    #[test]
    fn web_relief_matches_desktop_at_sampled_pixels_and_resolutions() {
        let size = 1024usize;
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "game_id": "subnautica",
            "width": size, "height": size, "world_size": 4096.0,
            "origin": [-2048, -500, -2048],
            "biomes": ["safe", "void"],
            "types": [], "sources": [], "slot_biomes": {}, "candidates": {}
        }))
        .unwrap();
        let heights: Vec<f32> = (0..size * size)
            .map(|i| {
                let x = (i % size) as f32;
                let y = (i / size) as f32;
                let pit = if (x - 512.0).powi(2) + (y - 512.0).powi(2) < 50.0_f32.powi(2) {
                    -120.0
                } else {
                    0.0
                };
                -300.0 + x * 0.05 + y * 0.02 + pit
            })
            .collect();
        let biomes = vec![0u8; size * size];
        let depth: Vec<u8> = heights.iter().flat_map(|h| h.to_le_bytes()).collect();
        let regions = vec![0u16; size * size];
        let range = crate::maps::terrain_range(&heights, &regions, &meta.biomes);
        for side in IMAGE_SIDES {
            let png = bake_png(
                &meta,
                MapLayer::Surface,
                "neutral",
                side,
                &biomes,
                &depth,
                None,
            )
            .unwrap();
            let decoder = png::Decoder::new(std::io::Cursor::new(&png));
            let mut reader = decoder.read_info().unwrap();
            let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
            let info = reader.next_frame(&mut buffer).unwrap();
            let step = image_step(size, size, side);
            for (out_x, out_y) in [(10, 10), (512, 512), (700, 300)] {
                if out_x >= info.width as usize || out_y >= info.height as usize {
                    continue;
                }
                let x = (out_x * step).min(size - 1);
                let y = size - 1 - (out_y * step).min(size - 1);
                let expected = (255.0 * crate::maps::relief(&heights, &meta, x, y, range)) as u8;
                let pixel = &buffer[(out_y * info.width as usize + out_x) * 4..][..4];
                assert_eq!(pixel, &[expected, expected, expected, 255], "side {side}");
            }
        }
    }

    #[test]
    fn depth_params_change_bake_and_cache_key() {
        let meta = synthetic_meta();
        let biomes = vec![0u8; 16];
        let depth: Vec<u8> = [-100.0f32; 16]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        let default = crate::maps::DepthParams::default();
        let reference = crate::maps::DepthPreset::Reference.params();
        assert_ne!(default.cache_key(), reference.cache_key());
        let batches = BTreeMap::new();
        let a = bake_png_with(
            &meta,
            &batches,
            &meta.biomes,
            MapLayer::Surface,
            "neutral",
            1024,
            &biomes,
            &depth,
            None,
            default,
            false,
            1.0,
        )
        .unwrap();
        let b = bake_png_with(
            &meta,
            &batches,
            &meta.biomes,
            MapLayer::Surface,
            "neutral",
            1024,
            &biomes,
            &depth,
            None,
            reference,
            false,
            1.0,
        )
        .unwrap();
        assert_ne!(a, b);
        // Mode "depth" is Depth Map plus Biome Map: even neutral
        // Reference and Flat Depth bake biome-tinted, while mode
        // "neutral" (Biome Map off) stays grey for the same
        // preset values.
        for preset in [
            crate::maps::DepthPreset::Reference,
            crate::maps::DepthPreset::FlatDepth,
            crate::maps::DepthPreset::DesktopNew,
        ] {
            let params = preset.params();
            let decode = |png: &[u8]| {
                let decoder = png::Decoder::new(std::io::Cursor::new(png));
                let mut reader = decoder.read_info().unwrap();
                let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
                reader.next_frame(&mut buffer).unwrap();
                buffer
            };
            let tinted = decode(
                &bake_png_with(
                    &meta,
                    &batches,
                    &meta.biomes,
                    MapLayer::Surface,
                    "depth",
                    1024,
                    &biomes,
                    &depth,
                    None,
                    params,
                    false,
                    1.0,
                )
                .unwrap(),
            );
            let grey = decode(
                &bake_png_with(
                    &meta,
                    &batches,
                    &meta.biomes,
                    MapLayer::Surface,
                    "neutral",
                    1024,
                    &biomes,
                    &depth,
                    None,
                    params,
                    false,
                    1.0,
                )
                .unwrap(),
            );
            assert!(
                tinted[0] != tinted[1] || tinted[1] != tinted[2],
                "{} with Biome Map on should not bake grey: {:?}",
                preset.label(),
                &tinted[..4]
            );
            assert_eq!(grey[0], grey[1], "{}", preset.label());
            assert_eq!(grey[1], grey[2], "{}", preset.label());
            assert_ne!(tinted, grey, "{}", preset.label());
        }
        let payload: serde_json::Value = serde_json::from_slice(&depth_payload()).unwrap();
        assert_eq!(
            payload
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect::<BTreeSet<_>>(),
            BTreeSet::from(["version", "prefer_ids", "colour_depth", "depth_legend"]),
            "web depth payload must not expose desktop settings"
        );
        assert!(payload["version"].is_u64());
        // The page must bust the browser image cache with the shared
        // version and poll it, or desktop Refresh changes only
        // appear after a page reload. Settings controls themselves
        // are desktop-only and must not return to the web map.
        assert!(APP_JS.contains("&v=${version}"));
        assert!(APP_JS.contains("setInterval(pollDepthVersion, 1500)"));
        assert!(!APP_JS.contains("depth-debug"));
        assert!(!APP_JS.contains("depth-presets"));
        // The web map is read-only and Mesh Depth is desktop-only:
        // no POST or depth parameters. Its Biome Map, Depth Map
        // and Colour Depth toggles are page-local bake choices.
        assert_eq!(APP_JS.matches("method: \"POST\"").count(), 0);
        assert!(!APP_JS.contains("meshDepth"));
        assert!(!APP_JS.contains("mesh_depth"));
        assert!(!APP_JS.contains("params: depth"));
        assert!(!INDEX_HTML.contains("mesh-depth"));
        assert!(!INDEX_HTML.contains("Mesh Depth"));
        assert!(!INDEX_HTML.contains("Depth Map Settings"));
        assert!(!INDEX_HTML.contains("depth-debug"));
        assert!(!STYLE_CSS.contains("#depth-debug"));
        // Prefer IDs rides the same poll so an open web map relabels
        // when the desktop debug option toggles.
        assert!(payload["prefer_ids"].is_boolean());
        assert!(APP_JS.contains("applyPreferIds(payload)"));
        // Colour Depth rides the same poll: the desktop state, so
        // the page follows it, and the legend stops for the colour
        // bake. The page checkbox sits beneath Depth Map, and its
        // handlers keep Biome Map and Colour Depth exclusive.
        assert!(payload["colour_depth"].is_boolean());
        assert!(payload["depth_legend"].is_null() || payload["depth_legend"].is_object());
        assert!(APP_JS.contains("applyColourDepth(payload)"));
        assert!(APP_JS.contains("applyDepthLegend(payload)"));
        assert!(INDEX_HTML.contains("id=\"depth-legend\""));
        assert!(STYLE_CSS.contains("#depth-legend-bar"));
        let biome = INDEX_HTML.find("id=\"mode-biome\"").unwrap();
        let depth = INDEX_HTML.find("id=\"mode-depth\"").unwrap();
        let colour = INDEX_HTML.find("id=\"mode-colour-depth\"").unwrap();
        assert!(biome < depth && depth < colour, "web toggle order");
        assert!(APP_JS.contains("$(\"mode-colour-depth\").checked = false"));
        assert!(APP_JS.contains("$(\"mode-biome\").checked = false"));
        assert!(APP_JS.contains("return \"colour\""));
        assert!(APP_JS.contains("\"previous-depth\""));
        assert!(APP_JS.contains("\"previous-neutral\""));
        assert!(!APP_JS.contains("objects, sites"));
        assert!(!APP_JS.contains("sites`"));
        // Picking shares the cached selection with drawing; a
        // draw-local suppressed set here broke every map click.
        assert!(!APP_JS.contains("suppressedObjects"));
        assert!(APP_JS.contains("data.suppressed.has(index)"));
        // Biome Highlights is first in Overlays, checked by default,
        // and uses the desktop hover and selected alphas.
        let highlights = INDEX_HTML.find("Biome Highlights").unwrap();
        let borders = INDEX_HTML.find("Biome Borders").unwrap();
        assert!(highlights < borders);
        assert!(INDEX_HTML.contains("id=\"opt-biome-highlights\" checked"));
        assert!(APP_JS.contains("drawRegion(state.hoverBiomeRegion, 22 / 255)"));
        assert!(APP_JS.contains("drawRegion(state.selectedBiome?.region, 55 / 255)"));
    }
    #[test]
    fn web_colour_depth_bake_blends_and_masks_void() {
        let meta = synthetic_meta();
        // Northern row void, subject at the -60 m ramp stop.
        let mut biomes = vec![0u8; 16];
        biomes[12..16].fill(1);
        let heights = [-60.0f32; 16];
        let depth: Vec<u8> = heights.iter().flat_map(|h| h.to_le_bytes()).collect();
        let params = crate::maps::DepthPreset::ColourDepth.params();
        let decode = |png: &[u8]| {
            let decoder = png::Decoder::new(std::io::Cursor::new(png));
            let mut reader = decoder.read_info().unwrap();
            let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut buffer).unwrap();
            buffer
        };
        for mode in ["depth", "neutral"] {
            // Trim off: colour mode still masks void flat, without
            // flipping the Trim Map Edge toggle.
            let buffer = decode(
                &bake_png_with(
                    &meta,
                    &BTreeMap::new(),
                    &meta.biomes,
                    MapLayer::Surface,
                    mode,
                    1024,
                    &biomes,
                    &depth,
                    None,
                    params,
                    false,
                    0.0,
                )
                .unwrap(),
            );
            assert_eq!(&buffer[0..4], &[0, 0, 127, 255], "{mode} void");
            // Subject at Biome Shading 0% is the pure ramp x shade:
            // blue-dominant cyan, not grey and not background.
            let subject = &buffer[48..52];
            assert!(
                subject[2] > subject[1] && subject[1] > subject[0],
                "{mode} {subject:?}"
            );
        }
        // Biome Shading 100% in depth mode is the full biome tint,
        // different from the pure ramp at 0%.
        let pure = decode(
            &bake_png_with(
                &meta,
                &BTreeMap::new(),
                &meta.biomes,
                MapLayer::Surface,
                "depth",
                1024,
                &biomes,
                &depth,
                None,
                params,
                false,
                0.0,
            )
            .unwrap(),
        );
        let full = decode(
            &bake_png_with(
                &meta,
                &BTreeMap::new(),
                &meta.biomes,
                MapLayer::Surface,
                "depth",
                1024,
                &biomes,
                &depth,
                None,
                params,
                false,
                1.0,
            )
            .unwrap(),
        );
        assert_ne!(&pure[48..52], &full[48..52]);
        // Flat biome mode is not depth shading: no void mask from
        // colouring, void row keeps its biome fill.
        let flat = decode(
            &bake_png_with(
                &meta,
                &BTreeMap::new(),
                &meta.biomes,
                MapLayer::Surface,
                "biome",
                1024,
                &biomes,
                &depth,
                None,
                params,
                false,
                1.0,
            )
            .unwrap(),
        );
        assert_ne!(&flat[0..4], &[0, 0, 127, 255]);
        // Page-local Colour Depth from a non-colour desktop state
        // bakes the Colour Depth preset with Biome Map off, and
        // the previous modes bake the restored parameters with
        // Biome Map on or off, exactly as the plain modes do.
        let reference = crate::maps::DepthPreset::Reference.params();
        let bake = |mode: &str, bake_params: crate::maps::DepthParams| {
            bake_png_with(
                &meta,
                &BTreeMap::new(),
                &meta.biomes,
                MapLayer::Surface,
                mode,
                1024,
                &biomes,
                &depth,
                None,
                bake_params,
                false,
                1.0,
            )
            .unwrap()
        };
        assert_eq!(bake("colour", reference), bake("neutral", params));
        assert_eq!(bake("colour", params), bake("neutral", params));
        assert_eq!(bake("previous-depth", reference), bake("depth", reference));
        assert_eq!(
            bake("previous-neutral", reference),
            bake("neutral", reference)
        );
    }
    #[test]
    fn layer_resolution_scales_bake_step() {
        assert_eq!(image_step(4096, 4096, 1024), 4);
        assert_eq!(image_step(4096, 4096, 2048), 2);
        assert_eq!(image_step(4096, 4096, 4096), 1);
        assert_eq!(image_step(512, 512, 4096), 1);
    }

    #[test]
    fn routes_serve_page_and_reject_unknown_paths() {
        let data = synthetic_data();
        assert_eq!(route(&data, "/", "").status, "200 OK");
        assert_eq!(route(&data, "/app.js", "").status, "200 OK");
        assert_eq!(route(&data, "/api/meta.json", "").body.as_slice(), b"{}");
        // Only 1024 (default), 2048 and 4096 layer images exist.
        assert_eq!(
            route(&data, "/api/layer/surface/biome.png", "size=512").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/layer/surface/biome.png", "size=4096&size=1024").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/layer/surface/biome.png", "trim=yes").status,
            "404 Not Found"
        );
        // Highlight masks only exist for known regions and sizes.
        assert_eq!(
            route(&data, "/api/layer/surface/highlight/2.png", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/layer/surface/highlight/0.png", "size=512").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/layer/nope/highlight/0.png", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/terrain-colours.bin", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/mesh3d/terrain.bin", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/mesh3d/index.json", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/terrain-colours/index.json", "").status,
            "404 Not Found"
        );
        assert_eq!(route(&data, "/save.json", "").status, "404 Not Found");
        // Mesh Depth data is never served to the web map.
        assert_eq!(
            route(&data, "/mesh-depth/manifest.json", "").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/mesh-depth/heights-000.bin.z", "").status,
            "404 Not Found"
        );
        // Malformed point queries are 404s.
        assert_eq!(
            route(&data, "/api/point", "x=NaN&z=0").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/point", "x=0&z=0&layer=nope").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/point", "x=0&x=1&z=0").status,
            "404 Not Found"
        );
        assert_eq!(
            route(&data, "/api/point", "x=0&z=0&layer=land&layer=surface").status,
            "404 Not Found"
        );
    }

    #[test]
    fn imported_data_is_validated_without_panicking() {
        let meta = synthetic_meta();
        // Synthetic metadata has no catalogue, so it is rejected
        // rather than indexed into.
        assert!(validate_meta(&meta).is_err());
        let mut zero = synthetic_meta();
        zero.width = 0;
        assert!(validate_meta(&zero).is_err());
        assert!(bake_png(&zero, MapLayer::Surface, "biome", 1024, &[], &[], None).is_err());
        let mut huge = synthetic_meta();
        huge.width = usize::MAX;
        huge.height = 2;
        assert!(validate_meta(&huge).is_err());
        assert!(bake_png(&huge, MapLayer::Surface, "biome", 1024, &[], &[], None).is_err());
        // Sites: typed, finite, named, and classified by layer.
        let batches = BTreeMap::new();
        let valid = sites_json(
            r#"{"sites":[{"id":"object:3","name":"Wreck","kind":"DataBox","position_xyz":[0,10,0],"prefab":"x","source":"batch","properties":{"Depth":"10"}}]}"#,
            &meta,
            &batches,
        )
        .unwrap();
        let valid: serde_json::Value = serde_json::from_slice(&valid).unwrap();
        assert_eq!(valid["sites"][0]["layer"], MapLayer::Land.index());
        assert_eq!(valid["sites"][0]["id"], "object:3");
        assert_eq!(valid["sites"][0]["prefab"], "x");
        assert_eq!(valid["sites"][0]["properties"]["Depth"], "10");
        let excluded = sites_json(
            r#"{"sites":[{"name":"Arch","kind":"AlienArch","position_xyz":[0,0,0]},{"name":"Brine","kind":"BrinePool","position_xyz":[0,0,0]}]}"#,
            &meta,
            &batches,
        )
        .unwrap();
        let excluded: serde_json::Value = serde_json::from_slice(&excluded).unwrap();
        assert_eq!(excluded["sites"].as_array().unwrap().len(), 0);
        for invalid in [
            "not json",
            r#"{"sites":{}}"#,
            r#"{"sites":[{"name":"Wreck","kind":"DataBox","position_xyz":[0,10]}]}"#,
            r#"{"sites":[{"name":"","kind":"DataBox","position_xyz":[0,10,0]}]}"#,
            r#"{"sites":[{"name":"Wreck","kind":"DataBox","position_xyz":["0",10,0]}]}"#,
            r#"{"sites":[{"kind":"DataBox","position_xyz":[0,10,0]}]}"#,
        ] {
            assert!(sites_json(invalid, &meta, &batches).is_err(), "{invalid}");
        }
    }

    #[test]
    fn object_groups_merge_variants_and_count_possible_slots_once() {
        let mut meta = synthetic_meta();
        meta.types = vec![
            atlas_core::Entity {
                id: "a".into(),
                name: "Shared · Variant 1".into(),
                prefab: "A.prefab".into(),
                tech: "Shared".into(),
            },
            atlas_core::Entity {
                id: "b".into(),
                name: "Shared · Variant 1".into(),
                prefab: "B.prefab".into(),
                tech: "Shared".into(),
            },
            atlas_core::Entity {
                id: "c".into(),
                name: "Zero".into(),
                prefab: "C.prefab".into(),
                tech: String::new(),
            },
        ];
        meta.candidates.insert(
            "1".into(),
            vec![
                atlas_core::Candidate {
                    entity: 0,
                    count: 1,
                    weight: 1.0,
                    slot: 0,
                },
                atlas_core::Candidate {
                    entity: 1,
                    count: 1,
                    weight: 1.0,
                    slot: 0,
                },
                atlas_core::Candidate {
                    entity: 2,
                    count: 1,
                    weight: 1.0,
                    slot: 1,
                },
            ],
        );
        let objects = vec![Placement {
            position: [0.0, -10.0, 0.0],
            entity: 0,
            source: 0,
        }];
        let slots = vec![
            Slot {
                position: [0.0, -10.0, 0.0],
                biome: 1,
                mask: 1,
                density: 1.0,
                source: 0,
            },
            Slot {
                position: [1.0, -10.0, 0.0],
                biome: 1,
                mask: 1,
                density: 0.0,
                source: 0,
            },
            Slot {
                position: [2.0, -10.0, 0.0],
                biome: 1,
                mask: 2,
                density: 1.0,
                source: 0,
            },
        ];
        let names = crate::identifiers::Names {
            show_techtype: false,
            show_techtype_id: false,
            show_prefab: false,
            show_paths: false,
            entries: BTreeMap::new(),
        };
        let groups = object_groups_json(&meta, &objects, &slots, &names);
        let shared = groups
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["name"] == "Shared, Variant 1")
            .unwrap();
        assert_eq!(shared["ids"], serde_json::json!([0, 1]));
        assert_eq!(shared["placed"], 1);
        assert_eq!(shared["slots"], 1);
        assert!(shared["search"].as_str().unwrap().contains("shared"));
        let zero = groups
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["name"] == "Zero")
            .unwrap();
        assert_eq!(zero["placed"], 0);
        assert_eq!(zero["slots"], 1);
        let inventory = inventory_json(&meta, &meta.biomes, &[0; 16], &objects, &slots);
        assert!(inventory[0].as_array().unwrap().iter().any(|category| {
            category["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["name"] == "Shared, Variant 1" && row["placed"] == 1)
        }));
    }

    #[test]
    fn overlays_payload_includes_rest_and_excludes_brine_temp_arches() {
        let meta = synthetic_meta();
        let files: BTreeMap<&str, Vec<u8>> = BTreeMap::from([
            ("aurora-hazards.json", br#"{"radiation":{"center_xyz":[1,2,3],"start_radius":10,"max_radius":20},"explosion":{"center_xyz":[1,2,3],"damage_radius":5,"force_radius":9}}"#.to_vec()),
            ("sea-treader-paths.json", br#"{"paths":[{"points_xyz":[[0,0,0],[1,1,1]],"grazing_ranges":[5],"grazing_times":[7]}],"min_leash_distance":3}"#.to_vec()),
            ("aurora-shape.json", br#"{"polygons":[[[0,0],[1,0],[0,1]]],"intact_polygons":[]}"#.to_vec()),
            ("mvb-placement.json", br#"{"width":2,"height":2,"world_size":4096,"origin_xz":[-2048,-2048],"mask_orientation":"row0-maxZ"}"#.to_vec()),
            ("mvb-placement-mask.bin", vec![1, 0, 1, 1]),
            ("lifepod-start-mask.bin", vec![1; 512 * 512]),
            ("scanner-rules.json", br#"{"schema_version":1,"scanner":{"range":[500,100,10],"interval":[10,30,1],"upgrade_slots":4}}"#.to_vec()),
            ("alien-arch-links.json", br#"{"schema_version":1,"arches":[]}"#.to_vec()),
            ("brine-pools.json", br#"{"schema_version":1,"brine_pools":[]}"#.to_vec()),
        ]);
        let payload = overlays_payload(&meta, &[0; 16], |name| files.get(name).cloned());
        assert_eq!(payload["world_edge_label"], "Outline Crater");
        assert_eq!(payload["hazards"]["radiation"]["max_radius"], 20);
        assert_eq!(payload["treaders"]["paths"][0]["grazing_ranges"][0], 5);
        assert!(payload["aurora"]["polygons"].is_array());
        assert_eq!(payload["grids"]["batch_size"], 160.0);
        assert_eq!(payload["grids"]["chunk_size"], 128.0);
        assert!(payload["grids"]["cave_batches"].is_array());
        assert!(payload["grids"]["import_tiles"].is_null());
        assert_eq!(payload["grids"]["optional_size"], 128.0);
        assert!(payload["grids"]["height_slice_cells"].is_null());
        assert!(payload["grids"]["world_edge_cells"].is_array());
        assert_eq!(payload["vehicle"]["width"], 2);
        assert_eq!(payload["lifepod"], true);
        assert_eq!(payload["scanner"]["upgrade_slots"], 4);
        // Scanner Coverage parity: web geometry mirrors the desktop
        // clipped-disc cells and count, percentage labels, rather
        // than filling cells whose centre is covered.
        assert!(APP_JS.contains("function scannerCoverageCells"));
        assert!(APP_JS.contains("function scannerUnionShare"));
        assert!(APP_JS.contains("function scannerCoverageLabel"));
        assert!(APP_JS.contains("Fill the actual horizontal discs, clipped to the world"));
        assert!(INDEX_HTML.contains("percentage covered by at least one disc"));
        assert!(!INDEX_HTML.contains("cover the cell centre"));
        let text = payload.to_string();
        assert!(!text.contains("brine") && !text.contains("temperature") && !text.contains("arch"));
        assert_eq!(payload["vehicle_available"], true);
        // Section files the asset cache never loads (scanner
        // rules) still read from the core data directory, so an
        // imported Scanner section is not gated as missing; mesh
        // and texture paths stay unserved.
        let core =
            std::env::temp_dir().join(format!("atlas-web-overlay-core-{}", std::process::id()));
        std::fs::create_dir_all(&core).unwrap();
        std::fs::write(
            core.join("scanner-rules.json"),
            br#"{"schema_version":1,"scanner":{"range":[500,100,10],"interval":[10,30,1],"upgrade_slots":4}}"#,
        )
        .unwrap();
        let payload = overlays_payload(&meta, &[0; 16], |name| {
            overlay_file_bytes(&core, &core, true, name)
        });
        assert_eq!(payload["scanner"]["upgrade_slots"], 4);
        assert!(overlay_file_bytes(&core, &core, true, "mesh3d/terrain.bin").is_none());
        assert!(overlay_file_bytes(&core, &core, true, "../scanner-rules.json").is_none());
        std::fs::remove_dir_all(&core).unwrap();
        // Malformed optional overlays are unavailable, not fatal.
        let payload = overlays_payload(&meta, &[0; 16], |_| Some(b"nope".to_vec()));
        assert!(payload["hazards"].is_null() && payload["scanner"].is_null());
        // Mask bake rejects mismatched dimensions.
        assert!(bake_mask_png(2, 2, &[1], [0; 4], |v| v > 0).is_err());
        assert!(bake_mask_png(2, 2, &[1, 0, 0, 0], [9, 9, 9, 9], |v| v > 0).is_ok());
    }

    #[test]
    fn point_readout_uses_the_requested_layer() {
        let meta = synthetic_meta();
        let biomes = vec![0u8; 16];
        let surface: Vec<u8> = [-100.0f32; 16]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        let cave: Vec<u8> = [f32::NAN; 16]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        let batches = BTreeMap::new();
        let inventory = serde_json::json!([[], []]);
        let point: serde_json::Value = serde_json::from_slice(&point_json(
            PointContext {
                meta: &meta,
                batches: &batches,
                region_names: &meta.biomes,
                inventory: Some(&inventory),
                layer: MapLayer::Surface,
                biomes: &biomes,
                depth: &surface,
            },
            -2048.0,
            -2048.0,
        ))
        .unwrap();
        assert_eq!(point["height"], -100.0);
        assert_eq!(point["biome"], "safe");
        // The cave layer has no surface here: no height, no biome,
        // rather than the surface readout.
        let point: serde_json::Value = serde_json::from_slice(&point_json(
            PointContext {
                meta: &meta,
                batches: &batches,
                region_names: &meta.biomes,
                inventory: Some(&inventory),
                layer: MapLayer::MidCaves,
                biomes: &biomes,
                depth: &cave,
            },
            -2048.0,
            -2048.0,
        ))
        .unwrap();
        assert_eq!(point["height"], serde_json::Value::Null);
        assert_eq!(point["biome"], serde_json::Value::Null);
        // Finite land-raster samples below the shoreline still
        // report Land, matching the desktop region definition.
        let land_names = ["Land".to_owned()];
        let land_inventory = serde_json::json!([[]]);
        let point: serde_json::Value = serde_json::from_slice(&point_json(
            PointContext {
                meta: &meta,
                batches: &batches,
                region_names: &land_names,
                inventory: Some(&land_inventory),
                layer: MapLayer::Land,
                biomes: &biomes,
                depth: &surface,
            },
            -2048.0,
            -2048.0,
        ))
        .unwrap();
        assert_eq!(point["height"], -100.0);
        assert_eq!(point["biome"], "Land");
    }

    #[test]
    fn layer_regions_match_desktop_land_and_cave_rules() {
        let meta = synthetic_meta();
        let biomes = vec![0u8; 16];
        let land_names = ["Land".to_owned()];
        let land = layer_regions(
            &meta,
            &BTreeMap::new(),
            MapLayer::Land,
            &land_names,
            &biomes,
            &[-1.0, 0.0, 0.05, f32::NAN]
                .into_iter()
                .chain([f32::NAN; 12])
                .collect::<Vec<_>>(),
        );
        assert_eq!(&land[..4], &[0, 0, 0, REGION_NONE]);

        let mut batches = BTreeMap::new();
        batches.insert([3, 2, 3], "JellyshroomCaves".to_owned());
        let names = layer_region_names(&meta, &batches);
        // Jellyshroom belongs to the shallow-cave layer, not the
        // Lost River layer below it.
        let cave_names = &names[MapLayer::ShallowCaves.index()];
        let cave = layer_regions(
            &meta,
            &batches,
            MapLayer::ShallowCaves,
            cave_names,
            &biomes,
            &[-100.0; 16],
        );
        assert_eq!(cave_names[cave[0] as usize], "JellyshroomCaves");
        assert_eq!(
            cave_names[cave[1] as usize],
            meta.layer_name(MapLayer::ShallowCaves)
        );
    }

    #[test]
    fn server_requires_token_and_stops_on_drop() {
        let server = Server::start_with(synthetic_data()).unwrap();
        let address = format!("127.0.0.1:{}", server.port);
        let get = |path: &str| {
            raw(
                &server,
                &format!("GET {path} HTTP/1.1\r\nHost: {address}\r\n\r\n"),
            )
        };
        let token = token(&server);
        let page = get(&format!("/{token}/"));
        assert!(page.contains("200 OK"), "{page}");
        assert!(page.contains("Content-Security-Policy:"), "{page}");
        assert!(page.contains("X-Content-Type-Options: nosniff"), "{page}");
        assert!(page.contains("Referrer-Policy: no-referrer"), "{page}");
        assert!(get("/").contains("404"));
        assert!(get("/wrong-token/").contains("404"));
        // The bare token redirects to the slash form (relative assets
        // resolve inside the token prefix), preserving the query.
        let redirect = get(&format!("/{token}?x=1"));
        assert!(redirect.contains("308"), "{redirect}");
        assert!(
            redirect.contains(&format!("Location: /{token}/?x=1")),
            "{redirect}"
        );
        // Wrong method is only revealed to the token holder.
        let post = raw(
            &server,
            &format!("POST /{token}/ HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(post.contains("405"), "{post}");
        assert!(post.contains("Allow: GET"), "{post}");
        assert!(!post.contains("Allow: GET, POST"), "{post}");
        let unauth_post = raw(
            &server,
            &format!("POST /nope/ HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(unauth_post.contains("404"), "{unauth_post}");
        drop(server);
        assert!(TcpStream::connect(&address).is_err());
    }

    #[test]
    fn unauthenticated_requests_are_answered_before_headers() {
        let server = Server::start_with(synthetic_data()).unwrap();
        // No header terminator is ever sent: authentication must not
        // wait for headers an unauthenticated sender drip-feeds.
        let response = raw(&server, "GET /wrong-token/ HTTP/1.1\r\nHost: drip");
        assert!(response.contains("404"), "{response}");
        // An oversized request line is rejected, not buffered.
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(9000));
        assert!(raw(&server, &long).contains("414"));
    }

    #[test]
    fn authenticated_headers_are_bounded_and_validated() {
        let server = Server::start_with(synthetic_data()).unwrap();
        let token = token(&server);
        let address = format!("127.0.0.1:{}", server.port);
        // Oversized header line.
        let huge = format!(
            "GET /{token}/ HTTP/1.1\r\nHost: {address}\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(9000)
        );
        assert!(raw(&server, &huge).contains("431"));
        // Many headers past the total bound.
        let mut many = format!("GET /{token}/ HTTP/1.1\r\nHost: {address}\r\n");
        for index in 0..MAX_HEADERS {
            many.push_str(&format!("X-H{index}: v\r\n"));
        }
        many.push_str("\r\n");
        assert!(raw(&server, &many).contains("431"));
        // Wrong authority and cross-site fetch are refused.
        let bad_host = format!("GET /{token}/ HTTP/1.1\r\nHost: example.com\r\n\r\n");
        assert!(raw(&server, &bad_host).contains("400"));
        let cross_site = format!(
            "GET /{token}/api/meta.json HTTP/1.1\r\nHost: {address}\r\nSec-Fetch-Site: cross-site\r\n\r\n"
        );
        assert!(raw(&server, &cross_site).contains("403"));
        let same_origin = format!(
            "GET /{token}/api/meta.json HTTP/1.1\r\nHost: localhost:{}\r\nSec-Fetch-Site: same-origin\r\n\r\n",
            server.port
        );
        assert!(raw(&server, &same_origin).contains("200 OK"));
        // Body framing on a GET is refused.
        let body =
            format!("GET /{token}/ HTTP/1.1\r\nHost: {address}\r\nContent-Length: 3\r\n\r\nabc");
        assert!(raw(&server, &body).contains("400"));
    }

    #[test]
    fn layer_bake_is_single_flight_and_bodies_are_shared() {
        let data = Arc::new(synthetic_data());
        // Large payloads are shared, not copied per request.
        match route(&data, "/api/objects.bin", "").body {
            Body::Shared(body) => assert!(Arc::ptr_eq(&body, &data.objects_bin)),
            _ => panic!("objects body must be shared"),
        }
        let bakes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut threads = Vec::new();
        for _ in 0..8 {
            let data = data.clone();
            let bakes = bakes.clone();
            threads.push(std::thread::spawn(move || {
                data.cached_image("surface/biome", || {
                    bakes.fetch_add(1, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(50));
                    Ok(vec![1, 2, 3])
                })
                .unwrap()
            }));
        }
        let images: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        assert_eq!(bakes.load(Ordering::SeqCst), 1);
        assert!(images.iter().all(|image| Arc::ptr_eq(image, &images[0])));
    }

    #[test]
    fn peer_check_fails_closed() {
        assert!(!peer_allowed(None));
        assert!(peer_allowed(Some("127.0.0.1:1234".parse().unwrap())));
        assert!(!peer_allowed(Some("192.168.1.2:1234".parse().unwrap())));
    }

    #[test]
    fn stopping_shuts_down_in_flight_handlers() {
        let server = Server::start_with(synthetic_data()).unwrap();
        server.shared.set_request_timeout(Duration::from_secs(60));
        let token = token(&server);
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        // Authenticated but headers never finish: the handler is
        // in flight when the server stops.
        stream
            .write_all(
                format!(
                    "GET /{token}/ HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n",
                    server.port
                )
                .as_bytes(),
            )
            .unwrap();
        server.shared.wait_for_active_count(1);
        let started = Instant::now();
        drop(server);
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        assert!(response.is_empty(), "{response}");
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "stopping web server took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn accept_death_is_surfaced() {
        let server = Server::start_with(synthetic_data()).unwrap();
        assert_eq!(server.failure(), None);
        let error = std::io::Error::from(std::io::ErrorKind::ConnectionAborted);
        assert!(note_accept_error(&server.shared, 1, &error));
        assert_eq!(server.failure(), None);
        assert!(!note_accept_error(
            &server.shared,
            MAX_ACCEPT_ERRORS,
            &error
        ));
        let failure = server.failure().expect("failure surfaced");
        assert!(failure.contains("stopped accepting"), "{failure}");
    }

    #[test]
    fn handler_cap_drops_excess_connections() {
        let server = Server::start_with(synthetic_data()).unwrap();
        server.shared.set_request_timeout(Duration::from_secs(60));
        let token = token(&server);
        // Hold every handler with a partial request line.
        let mut holders = Vec::new();
        for _ in 0..MAX_HANDLERS {
            let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port)).unwrap();
            stream.write_all(b"GET /partial").unwrap();
            holders.push(stream);
        }
        // Wait until the accept loop has registered them all.
        server.shared.wait_for_active_count(MAX_HANDLERS);
        let address = format!("127.0.0.1:{}", server.port);
        let refused = raw(
            &server,
            &format!("GET /{token}/ HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(!refused.contains("200 OK"), "{refused}");
        drop(holders);
        // Once handlers drain, the server serves again.
        server.shared.wait_for_active_count(0);
        let served = raw(
            &server,
            &format!("GET /{token}/ HTTP/1.1\r\nHost: {address}\r\n\r\n"),
        );
        assert!(served.contains("200 OK"), "{served}");
    }
}
