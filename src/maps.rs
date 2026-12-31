//! Build terrain textures and exact biome boundaries from imported raster data.
use atlas_core::*;
use eframe::egui::{self, Color32};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
/// A biome naming the area outside the playable world: Subnautica's
/// Void, Below Zero's waterVoid/tundraVoid, and any future *Void
/// variant. Authored terrain mesh and biome rectangles both extend
/// into these cells; they are not part of the map proper.
pub(crate) fn void_biome(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    normalized.ends_with("void") || normalized == "worldedge"
}

/// Per-cell inside/outside mask for Trim Map Edge, from the surface
/// biome grid. A grid with no void biome trims nothing.
pub(crate) fn trim_inside(meta: &Metadata, biomes: &[u8]) -> Vec<bool> {
    if biomes.len() != meta.width.saturating_mul(meta.height)
        || !meta.biomes.iter().any(|name| void_biome(name))
    {
        return vec![true; biomes.len()];
    }
    biomes
        .iter()
        .map(|b| {
            !meta
                .biomes
                .get(*b as usize)
                .is_some_and(|name| void_biome(name))
        })
        .collect()
}

static DEPTH_RENDER_PASSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[cfg(test)]
pub(crate) fn depth_render_passes() -> usize {
    DEPTH_RENDER_PASSES.load(std::sync::atomic::Ordering::Relaxed)
}

pub struct MapView {
    pub names: Vec<String>,
    pub regions: Vec<u16>,
    pub heights: Vec<f32>,
    pub biome: egui::TextureHandle,
    pub borders: Vec<[[f32; 2]; 2]>,
    pub depth: egui::TextureHandle,
    neutral: Option<egui::TextureHandle>,
    depth_params: DepthParams,
    biome_shading: f32,
    /// Sampling the depth/neutral textures were uploaded with, so a
    /// debug toggle re-uploads once instead of leaving stale options
    /// (egui has no options-only texture update).
    nearest: bool,
}
impl MapView {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.heights
            .capacity()
            .saturating_mul(std::mem::size_of::<f32>() + std::mem::size_of::<u16>() + 8)
            .saturating_add(
                self.regions
                    .capacity()
                    .saturating_sub(self.heights.capacity())
                    .saturating_mul(std::mem::size_of::<u16>()),
            )
            .saturating_add(
                self.borders
                    .capacity()
                    .saturating_mul(std::mem::size_of::<[[f32; 2]; 2]>()),
            )
            .saturating_add(
                self.names.iter().map(String::capacity).fold(
                    self.names
                        .capacity()
                        .saturating_mul(std::mem::size_of::<String>()),
                    usize::saturating_add,
                ),
            )
            .saturating_add(
                self.neutral
                    .as_ref()
                    .map_or(0, |_| self.heights.capacity().saturating_mul(4)),
            )
    }
    // Allocate uncoloured terrain only when requested, avoiding another texture per layer at startup.
    /// Current depth texture, rerendering this view once if shared
    /// parameters changed since it was built. Other layers stay
    /// stale until shown, so Refresh never rebuilds every layer.
    pub fn depth_texture(&mut self, ctx: &egui::Context, meta: &Metadata) -> egui::TextureId {
        let params = depth_params();
        if self.depth_params != params
            || self.biome_shading != biome_shading()
            || self.nearest != nearest_neighbour_map()
        {
            self.rerender_depth(ctx, meta, params);
        }
        self.depth.id()
    }
    pub fn neutral_depth(&mut self, ctx: &egui::Context, meta: &Metadata) -> egui::TextureId {
        let params = depth_params();
        if self.depth_params != params
            || self.biome_shading != biome_shading()
            || self.nearest != nearest_neighbour_map()
        {
            self.rerender_depth(ctx, meta, params);
        }
        // The depth texture is the Biome Map render, tinted for
        // every preset, so it is never the neutral render even
        // when the preset itself is neutral. The grey raster is
        // built once and cached until parameters change.
        self.neutral
            .get_or_insert_with(|| {
                let pixels = depth_pixels(
                    meta,
                    &self.heights,
                    &self.regions,
                    &self.names,
                    params,
                    false,
                );
                ctx.load_texture(
                    "Neutral terrain",
                    egui::ColorImage::new([meta.width, meta.height], pixels),
                    map_texture_options(),
                )
            })
            .id()
    }
    /// Rebuild depth and neutral textures from stored rasters. This is
    /// the live debug-settings path, so it never reimports or touches
    /// biome borders.
    pub(crate) fn rerender_depth(
        &mut self,
        _ctx: &egui::Context,
        meta: &Metadata,
        params: DepthParams,
    ) {
        let params = params.sanitized();
        if self.depth_params == params
            && self.biome_shading == biome_shading()
            && self.nearest == nearest_neighbour_map()
        {
            return;
        }
        // Update in place rather than allocating a fresh full-map
        // texture on every parameter change.
        self.depth.set(
            egui::ColorImage::new(
                [meta.width, meta.height],
                depth_pixels(
                    meta,
                    &self.heights,
                    &self.regions,
                    &self.names,
                    params,
                    true,
                ),
            ),
            map_texture_options(),
        );
        self.neutral = None;
        self.depth_params = params;
        self.biome_shading = biome_shading();
        self.nearest = nearest_neighbour_map();
    }
}
fn profile_pixels(meta: &Metadata) -> Result<usize, String> {
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Map dimensions overflow")?;
    if meta.width < 2
        || meta.height < 2
        || pixels > 16_777_216
        || !meta.world_size.is_finite()
        || meta.world_size <= 0.
        || meta.origin.iter().any(|v| !v.is_finite())
        || meta.biomes.len() > 256
    {
        return Err("Invalid profile map dimensions or coordinates".into());
    }
    Ok(pixels)
}
pub fn load(
    ctx: &egui::Context,
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    caves: &CaveIntervals,
) -> Vec<MapView> {
    let datasets: Vec<&[u8]> = MapLayer::MAJOR
        .into_iter()
        .map(|layer| atlas_core::assets::bytes(layer.storage_file().unwrap_or_default()))
        .collect();
    load_datasets(
        ctx,
        meta,
        batches,
        caves,
        assets::bytes("biomes.bin"),
        &datasets,
    )
    .expect("Valid imported map rasters")
}
#[cfg(test)]
pub fn load_profile(
    ctx: &egui::Context,
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    caves: &CaveIntervals,
    biomes: &[u8],
    root: &Path,
) -> Result<Vec<MapView>, String> {
    let prepared = prepare_profile(meta, batches, caves, biomes, root)?;
    Ok(upload_views(ctx, meta, prepared))
}
pub(crate) fn prepare_profile(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    caves: &CaveIntervals,
    biomes: &[u8],
    root: &Path,
) -> Result<Vec<PreparedView>, String> {
    let pixels = profile_pixels(meta)?;
    let mut bytes = Vec::new();
    for name in MapLayer::MAJOR
        .into_iter()
        .filter_map(MapLayer::storage_file)
    {
        let path = root.join(name);
        if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() != pixels as u64 * 4 {
            return Err(format!(
                "Profile raster {name} does not match map dimensions"
            ));
        }
        bytes.push(std::fs::read(path).map_err(|e| format!("Profile raster {name}: {e}"))?);
    }
    let datasets: Vec<&[u8]> = bytes.iter().map(Vec::as_slice).collect();
    prepare_datasets(meta, batches, caves, biomes, &datasets)
}
fn load_datasets(
    ctx: &egui::Context,
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    caves: &CaveIntervals,
    biomes: &[u8],
    datasets: &[&[u8]],
) -> Result<Vec<MapView>, String> {
    let prepared = prepare_datasets(meta, batches, caves, biomes, datasets)?;
    Ok(upload_views(ctx, meta, prepared))
}
fn upload_views(ctx: &egui::Context, meta: &Metadata, prepared: Vec<PreparedView>) -> Vec<MapView> {
    prepared
        .into_iter()
        .map(|view| view.upload(ctx, meta))
        .collect()
}
fn prepare_datasets(
    meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
    caves: &CaveIntervals,
    biomes: &[u8],
    datasets: &[&[u8]],
) -> Result<Vec<PreparedView>, String> {
    let pixels = profile_pixels(meta)?;
    if biomes.len() != pixels || biomes.iter().any(|b| *b as usize >= meta.biomes.len()) {
        return Err("Profile biomes do not match map dimensions or biome names".into());
    }
    if datasets.len() != MapLayer::MAJOR.len() || datasets.iter().any(|b| b.len() != pixels * 4) {
        return Err("Profile depth rasters do not match map dimensions".into());
    }
    if datasets.iter().any(|b| {
        b.as_chunks::<4>()
            .0
            .iter()
            .any(|v| f32::from_le_bytes(*v).is_infinite())
    }) {
        return Err("Profile depth raster contains infinite heights".into());
    }
    if caves.offsets.len() != pixels + 1 {
        return Err("Profile cave intervals do not match map dimensions".into());
    }
    // Build the six layer rasters in parallel; only texture upload stays on
    // the UI thread. Serial rendering made profile switching stall for
    // seconds at 1 m detail.
    let prepared: Vec<PreparedView> = std::thread::scope(|scope| {
        datasets
            .iter()
            .zip(MapLayer::MAJOR)
            .map(|(bytes, layer)| {
                scope.spawn(move || {
                    let mut heights: Vec<f32> = bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .map(|b| f32::from_le_bytes(*b))
                        .collect();
                    assert_eq!(heights.len(), meta.width * meta.height);
                    if layer.is_deep() {
                        for (i, height) in heights.iter_mut().enumerate() {
                            if !height.is_finite() {
                                continue;
                            }
                            let x = meta.origin[0]
                                + (i % meta.width) as f32 * meta.world_size / meta.width as f32
                                + 0.5 * meta.world_size / meta.width as f32;
                            let z = meta.origin[2]
                                + (i / meta.width) as f32 * meta.world_size / meta.height as f32
                                + 0.5 * meta.world_size / meta.height as f32;
                            if let Some(pair) =
                                caves.major_floor(meta, batches, i, [x, z], *height, layer)
                            {
                                *height = pair[0];
                            }
                        }
                    }
                    let mut names: Vec<String> = if layer == MapLayer::Surface {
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
                    let mut regions = vec![REGION_NONE; heights.len()];
                    for (i, h) in heights.iter().enumerate() {
                        if layer == MapLayer::Surface {
                            // Batch override wins over the 2D biome
                            // map in the game, sampled at terrain
                            // height like the cave layers below.
                            regions[i] = if h.is_finite() {
                                let x = meta.origin[0]
                                    + ((i % meta.width) as f32 + 0.5)
                                        * (meta.world_size / meta.width as f32);
                                let z = meta.origin[2]
                                    + ((i / meta.width) as f32 + 0.5)
                                        * (meta.world_size / meta.height as f32);
                                atlas_core::surface_batch_biome(meta, batches, [x, *h + 0.01, z])
                                    .unwrap_or(biomes[i] as usize)
                            } else {
                                biomes[i] as usize
                            } as u16;
                            continue;
                        }
                        if !h.is_finite() {
                            continue;
                        }
                        if layer == MapLayer::Land {
                            regions[i] = 0;
                            continue;
                        }
                        let x = meta.origin[0]
                            + ((i % meta.width) as f32 + 0.5)
                                * (meta.world_size / meta.width as f32);
                        let z = meta.origin[2]
                            + ((i / meta.width) as f32 + 0.5)
                                * (meta.world_size / meta.height as f32);
                        let name = batches.get(&batch_at(meta, [x, *h + 0.01, z]));
                        regions[i] = name
                            .and_then(|n| names.iter().position(|v| v == n))
                            .unwrap_or(names.len() - 1) as u16;
                    }
                    prepare_view(meta, layer, names, regions, heights)
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|h| h.join().expect("map layer worker"))
            .collect()
    });
    Ok(prepared)
}

/// Shared outline style. Biome borders use one alpha now that
/// contour generation emits each shared boundary once; 247/255
/// preserves the near-opaque result desktop previously got by
/// stroking the same segment twice at alpha 210.
///
/// Widths are screen points, not world metres. At fit-to-world
/// zoom the exact staircase needs a heavier stroke to read as a
/// continuous border instead of thin dashes; as the user zooms in
/// it eases back so it does not cover the cells it outlines. The
/// same zoom curve is used by desktop and web. 3D has no directly
/// comparable map zoom, so it uses a constant width between the
/// fit and close values. Export is a full-map image, so it uses
/// the fit width scaled by the export sampling scale.
pub(crate) const BIOME_BORDER_WIDTH_FIT: f32 = 3.6;
pub(crate) const BIOME_BORDER_WIDTH_CLOSE: f32 = 2.9;
pub(crate) const BIOME_BORDER_WIDTH_3D: f32 = 3.4;
pub(crate) const BIOME_BORDER_ALPHA: u8 = 247;
pub(crate) const CRATER_OUTLINE_WIDTH_FIT: f32 = 2.0;
pub(crate) const CRATER_OUTLINE_WIDTH_CLOSE: f32 = 1.7;

fn outline_width(zoom: f32, fit: f32, close: f32) -> f32 {
    if !zoom.is_finite() || zoom <= 1.0 {
        return fit;
    }
    let t = (zoom.ln() / 8.0_f32.ln()).clamp(0.0, 1.0);
    fit + (close - fit) * t
}
pub(crate) fn biome_border_width(zoom: f32) -> f32 {
    outline_width(zoom, BIOME_BORDER_WIDTH_FIT, BIOME_BORDER_WIDTH_CLOSE)
}
pub(crate) fn crater_outline_width(zoom: f32) -> f32 {
    outline_width(zoom, CRATER_OUTLINE_WIDTH_FIT, CRATER_OUTLINE_WIDTH_CLOSE)
}

/// Exact region borders in raster coordinates.
///
/// Cell `(x, y)` spans `[x, x + 1] × [y, y + 1]`, matching the
/// Biome Map raster and `contour_world`. Every pair of horizontally
/// or vertically adjacent cells with different regions contributes
/// their one shared cell edge, including boundaries against
/// `REGION_NONE`. No outer raster perimeter is invented where a
/// region touches the edge of the raster; the crater/world outline
/// is separate.
///
/// This is deliberately not a blurred marching-squares trace. Each
/// region used to be traced from its own blurred mask, so branches
/// at a multi-biome junction crossed the threshold at slightly
/// different places and met with offsets, spurs and gaps, and the
/// supposedly unsmoothed lines were already diagonal curves. Cell
/// edges make borders the raster staircase itself and
/// give every branch at a junction the same integer grid vertex.
pub(crate) fn border_segments(regions: &[u16], w: usize, h: usize) -> Vec<[[f32; 2]; 2]> {
    if w == 0 || h == 0 || regions.len() != w.saturating_mul(h) {
        return Vec::new();
    }
    // Collect unit edges by the grid line they lie on, then merge
    // contiguous collinear edges into one segment. The geometry is
    // still exactly the raster staircase; merging only stops the
    // renderer stroking thousands of one-cell segments separately,
    // which read as thin dashes at fit-to-world zoom. A merged run
    // may pass through a junction where another branch meets it;
    // that branch still ends on the same grid vertex.
    let mut vertical: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut horizontal: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for y in 0..h {
        for x in 0..w {
            let region = regions[y * w + x];
            if x + 1 < w && regions[y * w + x + 1] != region {
                vertical.entry(x + 1).or_default().push(y);
            }
            if y + 1 < h && regions[(y + 1) * w + x] != region {
                horizontal.entry(y + 1).or_default().push(x);
            }
        }
    }
    let mut result = Vec::new();
    for (x, mut starts) in vertical {
        starts.sort_unstable();
        let mut run_start = None;
        let mut previous = None;
        for y in starts {
            match (run_start, previous) {
                (Some(_), Some(prev)) if y == prev + 1 => {}
                (Some(start), Some(prev)) => {
                    result.push([[x as f32, start as f32], [x as f32, (prev + 1) as f32]]);
                    run_start = Some(y);
                }
                _ => run_start = Some(y),
            }
            previous = Some(y);
        }
        if let (Some(start), Some(prev)) = (run_start, previous) {
            result.push([[x as f32, start as f32], [x as f32, (prev + 1) as f32]]);
        }
    }
    for (y, mut starts) in horizontal {
        starts.sort_unstable();
        let mut run_start = None;
        let mut previous = None;
        for x in starts {
            match (run_start, previous) {
                (Some(_), Some(prev)) if x == prev + 1 => {}
                (Some(start), Some(prev)) => {
                    result.push([[start as f32, y as f32], [(prev + 1) as f32, y as f32]]);
                    run_start = Some(x);
                }
                _ => run_start = Some(x),
            }
            previous = Some(x);
        }
        if let (Some(start), Some(prev)) = (run_start, previous) {
            result.push([[start as f32, y as f32], [(prev + 1) as f32, y as f32]]);
        }
    }
    result
}

/// Detailed depth-map shading controls shared by desktop, web and
/// export. The application default is the Desktop Classic preset.
/// Missing fields in an existing saved depth object fill from the
/// legacy values below. A complete saved depth object
/// (Desktop New, Reference, custom or any other preset) is preserved
/// exactly; only fresh installs, Reset and other default paths use
/// Desktop Classic. Those legacy
/// values no longer reproduce the original formula exactly at
/// discontinuities: every preset now shares the shaded-slope cap
/// and discontinuity-aware local relief that stop cliff and
/// floating-island halos, so Desktop Classic can shade those edges
/// differently from the pre-guard desktop map.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default = "DepthParams::legacy_default")]
pub(crate) struct DepthParams {
    pub(crate) relief_strength: f32,
    pub(crate) ambient_fill: f32,
    pub(crate) light_azimuth: f32,
    pub(crate) light_height: f32,
    pub(crate) fine_radius: f32,
    pub(crate) broad_radius: f32,
    pub(crate) fine_weight: f32,
    pub(crate) broad_weight: f32,
    pub(crate) local_radius: f32,
    pub(crate) local_strength: f32,
    pub(crate) local_min: f32,
    pub(crate) local_max: f32,
    pub(crate) occlusion_radius: f32,
    pub(crate) occlusion_strength: f32,
    pub(crate) occlusion_power: f32,
    pub(crate) depth_strength: f32,
    pub(crate) depth_curve: f32,
    pub(crate) min_brightness: f32,
    pub(crate) max_brightness: f32,
    pub(crate) contrast: f32,
    pub(crate) gamma: f32,
    pub(crate) highlight_rolloff: f32,
    pub(crate) pigment_strength: f32,
    pub(crate) contour_strength: f32,
    pub(crate) contour_interval: f32,
    pub(crate) edge_strength: f32,
    pub(crate) black_point: f32,
    pub(crate) white_point: f32,
    pub(crate) depth_exponent: f32,
    pub(crate) percentile_low: f32,
    pub(crate) percentile_high: f32,
    pub(crate) void_exclusion: bool,
    pub(crate) hillshade: bool,
    pub(crate) local_relief: bool,
    pub(crate) depth_tone: bool,
    pub(crate) invert_depth: bool,
    pub(crate) neutral: bool,
    /// Colour Depth mode: shade an absolute Coord Y colour ramp
    /// instead of grey/biome pigment alone. The Map Options Colour
    /// Depth toggle applies the Colour Depth preset; the Debug
    /// Depth Map Settings window exposes this flag and the ramp
    /// controls below for custom values.
    pub(crate) depth_colouring: bool,
    /// Ramp endpoints in Coord Y. The authored stops below are
    /// remapped proportionally between these endpoints, so the
    /// default +150..-1500 range reproduces them exactly.
    pub(crate) depth_colour_min_y: f32,
    pub(crate) depth_colour_max_y: f32,
    /// Show the Coord Y legend bar while Depth Colouring is the
    /// displayed depth shading.
    pub(crate) depth_legend: bool,
}
impl Default for DepthParams {
    fn default() -> Self {
        DepthPreset::DesktopClassic.params()
    }
}
impl DepthParams {
    /// Original desktop values. These remain the base every preset
    /// overrides, the fallback for invalid saved values, and the
    /// fill for fields missing from an older saved depth object.
    /// Desktop Classic overrides only its occlusion values below;
    /// fresh installs and Reset use that preset as the application
    /// default.
    fn legacy_default() -> Self {
        Self {
            relief_strength: 0.95,
            ambient_fill: 0.63,
            light_azimuth: -135.0,
            light_height: 0.707,
            fine_radius: 3.0,
            broad_radius: 12.0,
            fine_weight: 0.65,
            broad_weight: 0.35,
            local_radius: 12.0,
            local_strength: 1.0,
            local_min: -0.045,
            local_max: 0.04,
            occlusion_radius: 128.0,
            occlusion_strength: 0.0,
            occlusion_power: 1.0,
            depth_strength: 0.42,
            depth_curve: 60.0,
            min_brightness: 0.25,
            max_brightness: 0.98,
            contrast: 1.0,
            gamma: 1.0,
            highlight_rolloff: 0.0,
            pigment_strength: 1.0,
            contour_strength: 0.0,
            contour_interval: 10.0,
            edge_strength: 0.0,
            black_point: 0.0,
            white_point: 1.0,
            depth_exponent: 1.0,
            percentile_low: 2.0,
            percentile_high: 98.0,
            void_exclusion: true,
            hillshade: true,
            local_relief: true,
            depth_tone: true,
            invert_depth: false,
            neutral: false,
            depth_colouring: false,
            depth_colour_min_y: -1500.0,
            depth_colour_max_y: 150.0,
            // On by default so enabling Depth Colouring on a
            // custom setting shows its scale; it only renders
            // while colouring is active, so other presets are
            // unaffected and older saved objects keep matching
            // their preset when these fields are filled in.
            depth_legend: true,
        }
    }
}
impl DepthParams {
    pub(crate) fn sanitized(mut self) -> Self {
        let d = Self::legacy_default();
        let clamp = |v: &mut f32, fallback: f32, lo: f32, hi: f32| {
            *v = if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            };
        };
        clamp(&mut self.relief_strength, d.relief_strength, 0.0, 3.0);
        clamp(&mut self.ambient_fill, d.ambient_fill, 0.0, 1.0);
        clamp(&mut self.light_azimuth, d.light_azimuth, -180.0, 180.0);
        clamp(&mut self.light_height, d.light_height, 0.05, 0.99);
        clamp(&mut self.fine_radius, d.fine_radius, 0.5, 64.0);
        clamp(&mut self.broad_radius, d.broad_radius, 0.5, 128.0);
        clamp(&mut self.fine_weight, d.fine_weight, 0.0, 1.0);
        clamp(&mut self.broad_weight, d.broad_weight, 0.0, 1.0);
        clamp(&mut self.local_radius, d.local_radius, 0.5, 128.0);
        clamp(&mut self.local_strength, d.local_strength, 0.0, 4.0);
        clamp(&mut self.local_min, d.local_min, -0.5, 0.0);
        clamp(&mut self.local_max, d.local_max, 0.0, 0.5);
        clamp(&mut self.occlusion_radius, d.occlusion_radius, 8.0, 512.0);
        clamp(&mut self.occlusion_strength, d.occlusion_strength, 0.0, 1.5);
        clamp(&mut self.occlusion_power, d.occlusion_power, 0.25, 3.0);
        clamp(&mut self.depth_strength, d.depth_strength, 0.0, 1.0);
        clamp(&mut self.depth_curve, d.depth_curve, 1.0, 1000.0);
        clamp(&mut self.min_brightness, d.min_brightness, 0.0, 1.0);
        clamp(&mut self.max_brightness, d.max_brightness, 0.0, 1.0);
        if self.max_brightness < self.min_brightness {
            std::mem::swap(&mut self.min_brightness, &mut self.max_brightness);
        }
        clamp(&mut self.contrast, d.contrast, 0.1, 3.0);
        clamp(&mut self.gamma, d.gamma, 0.1, 3.0);
        clamp(&mut self.highlight_rolloff, d.highlight_rolloff, 0.0, 2.0);
        clamp(&mut self.pigment_strength, d.pigment_strength, 0.0, 2.0);
        clamp(&mut self.contour_strength, d.contour_strength, 0.0, 1.0);
        clamp(&mut self.contour_interval, d.contour_interval, 1.0, 200.0);
        clamp(&mut self.edge_strength, d.edge_strength, 0.0, 1.0);
        clamp(&mut self.black_point, d.black_point, 0.0, 0.9);
        clamp(&mut self.white_point, d.white_point, 0.1, 1.0);
        if self.white_point <= self.black_point {
            self.white_point = (self.black_point + 0.05).min(1.0);
            self.black_point = (self.white_point - 0.05).max(0.0);
        }
        clamp(&mut self.depth_exponent, d.depth_exponent, 0.2, 4.0);
        clamp(&mut self.percentile_low, d.percentile_low, 0.0, 49.0);
        clamp(&mut self.percentile_high, d.percentile_high, 51.0, 100.0);
        clamp(
            &mut self.depth_colour_min_y,
            d.depth_colour_min_y,
            -2500.0,
            0.0,
        );
        clamp(
            &mut self.depth_colour_max_y,
            d.depth_colour_max_y,
            0.0,
            500.0,
        );
        if self.depth_colour_max_y - self.depth_colour_min_y < 10.0 {
            self.depth_colour_max_y = (self.depth_colour_min_y + 10.0).min(500.0);
            self.depth_colour_min_y = self.depth_colour_max_y - 10.0;
        }
        self
    }
    pub(crate) fn preset(self) -> DepthPreset {
        [
            DepthPreset::DesktopClassic,
            DepthPreset::DesktopNew,
            DepthPreset::Soft,
            DepthPreset::Detailed,
            DepthPreset::HighContrast,
            DepthPreset::FlatDepth,
            DepthPreset::NoShadows,
            DepthPreset::Reference,
            DepthPreset::ColourDepth,
        ]
        .into_iter()
        .find(|preset| preset.params() == self.sanitized())
        .unwrap_or(DepthPreset::Custom)
    }
    /// Stable cache key material for web image invalidation.
    pub(crate) fn cache_key(self) -> String {
        serde_json::to_string(&self.sanitized()).unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DepthPreset {
    DesktopClassic,
    DesktopNew,
    Soft,
    Detailed,
    HighContrast,
    FlatDepth,
    NoShadows,
    Reference,
    ColourDepth,
    Custom,
}
impl DepthPreset {
    pub(crate) const ALL: [Self; 9] = [
        Self::DesktopClassic,
        Self::DesktopNew,
        Self::Soft,
        Self::Detailed,
        Self::HighContrast,
        Self::FlatDepth,
        Self::NoShadows,
        Self::Reference,
        Self::ColourDepth,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::DesktopClassic => "Desktop Classic",
            Self::DesktopNew => "Desktop New",
            Self::Soft => "Soft",
            Self::Detailed => "Detailed",
            Self::HighContrast => "High Contrast",
            Self::FlatDepth => "Flat Depth",
            Self::NoShadows => "No Shadows",
            Self::Reference => "Reference",
            Self::ColourDepth => "Colour Depth",
            Self::Custom => "Custom",
        }
    }
    pub(crate) fn params(self) -> DepthParams {
        let mut p = DepthParams::legacy_default();
        match self {
            // Legacy parameter values plus the approved occlusion
            // tweak; shared discontinuity guards in relief shading
            // still apply, as documented on DepthParams.
            Self::DesktopClassic => {
                p.occlusion_radius = 200.0;
                p.occlusion_strength = 0.20;
            }
            Self::Custom => {}
            Self::DesktopNew => {
                // Desktop Classic's pigment and gentle directional
                // shading, retuned so relative depth carries more
                // of the image than absolute depth. The first
                // version only copied Reference's halo-free
                // hillshade values and read pale: the centre
                // shallows sat near white as one plateau, mountain
                // peaks were no brighter than the centre, and the
                // Underwater Islands seabed was barely darker than
                // the islands. Absolute depth is therefore weaker
                // and slower (strength 0.36 over a 100 m curve),
                // highlight rolloff compresses the shallow plateau
                // before local terms are added, and broad
                // asymmetric local relief plus horizon occlusion
                // separate peaks, bases, caves and enclosed
                // seabed. Local radius stays at 48 m so the
                // discontinuity guard still excludes samples across
                // a floating-island rim; the darkening under the
                // islands comes from occlusion, not a saturated
                // hillshade band. On synthetic island geometry the
                // seabed ring beside the rim deviates from far
                // seabed by 0.25 under Desktop Classic, 0.41 under
                // Reference and 0.17 here, most of that being the
                // intended occlusion gradient.
                //
                // Simulated on the real 1 m height grid (1024
                // centre-sampled, void excluded, relief value
                // before pigment), percentiles p10/median/p90 move
                // from the first version to this one as follows:
                // global 0.57/0.66/0.85 to 0.48/0.68/0.84, safe
                // shallows 0.83/0.91/0.97 to 0.75/0.83/0.90,
                // mountains 0.56/0.63/0.75 to 0.47/0.63/0.82 and
                // underwater islands 0.55/0.66/0.81 to
                // 0.30/0.64/0.94. Mountain bases and the island
                // seabed darken, peaks and island tops whiten, and
                // the centre plateau stops clipping, while flat
                // terrain still darkens with depth well below
                // Reference's plateau. Pigment stays on and the
                // preset stays non-neutral, unlike Reference.
                p.relief_strength = 0.85;
                p.ambient_fill = 0.84;
                p.light_height = 0.90;
                p.broad_radius = 16.0;
                p.fine_weight = 0.5;
                p.broad_weight = 0.5;
                p.local_radius = 48.0;
                p.local_strength = 1.1;
                p.local_min = -0.22;
                p.local_max = 0.17;
                p.occlusion_radius = 80.0;
                p.occlusion_strength = 0.14;
                p.occlusion_power = 1.5;
                p.depth_strength = 0.36;
                p.depth_curve = 100.0;
                p.depth_exponent = 1.05;
                p.min_brightness = 0.12;
                p.contrast = 1.08;
                p.gamma = 1.08;
                p.highlight_rolloff = 1.0;
                p.black_point = 0.07;
            }
            Self::Soft => {
                p.relief_strength = 0.45;
                p.ambient_fill = 0.78;
                p.fine_radius = 5.0;
                p.broad_radius = 18.0;
                p.fine_weight = 0.5;
                p.broad_weight = 0.5;
                p.local_radius = 18.0;
                p.local_strength = 0.4;
                p.depth_strength = 0.3;
                p.contrast = 0.9;
                p.gamma = 1.05;
                p.pigment_strength = 0.8;
            }
            Self::Detailed => {
                p.relief_strength = 1.35;
                p.ambient_fill = 0.5;
                p.fine_radius = 2.0;
                p.broad_radius = 8.0;
                p.fine_weight = 0.8;
                p.broad_weight = 0.2;
                p.local_radius = 8.0;
                p.local_strength = 1.5;
                p.depth_strength = 0.5;
                p.contrast = 1.08;
                p.gamma = 0.95;
                p.pigment_strength = 1.1;
            }
            Self::HighContrast => {
                p.relief_strength = 1.2;
                p.ambient_fill = 0.45;
                p.local_strength = 1.2;
                p.depth_strength = 0.65;
                p.min_brightness = 0.12;
                p.max_brightness = 1.0;
                p.contrast = 1.35;
                p.gamma = 0.9;
                p.pigment_strength = 1.2;
            }
            Self::FlatDepth => {
                // Depth tone only: a plain shallow-to-deep gradient
                // with no slope, local-relief, contour or edge
                // shading. Depth tone must stay on, otherwise the
                // relief value is a constant and the whole map is
                // one white silhouette.
                p.relief_strength = 0.0;
                p.ambient_fill = 1.0;
                p.local_strength = 0.0;
                p.depth_strength = 0.75;
                p.depth_curve = 60.0;
                p.depth_exponent = 1.0;
                p.min_brightness = 0.08;
                p.max_brightness = 0.98;
                p.contrast = 1.0;
                p.gamma = 1.0;
                p.pigment_strength = 0.0;
                p.contour_strength = 0.0;
                p.edge_strength = 0.0;
                p.black_point = 0.0;
                p.white_point = 1.0;
                p.hillshade = false;
                p.local_relief = false;
                p.depth_tone = true;
                p.invert_depth = false;
                p.neutral = true;
            }
            Self::Reference => {
                // Restarted from the registered reference itself
                // rather than retuning the previous preset. Across
                // 2.3 million registered terrain pixels, median
                // brightness is almost flat with absolute depth
                // (0.82 at 0-50 m, 0.79 at 100-150 m, 0.77 at
                // 300-350 m, 0.74 at 450-500 m) while the tenth
                // percentile falls from 0.55 to 0.35: depth alone
                // does not make the reference dark. Enclosure
                // does. Horizon occlusion at 192 m correlates
                // -0.35 with brightness, broad local height at
                // 192 m +0.22, depth only -0.11, and directional
                // aspect is a smaller term again. The paired
                // close-ups say the same visually: trenches,
                // channels and the Underwater Islands seabed are
                // dark because they are enclosed, while open
                // slopes at similar depths stay light grey with
                // selected white faces.
                //
                // The model is therefore directional hillshade
                // at a low light height over broad radii, a weak
                // absolute-depth falloff, asymmetric broad local
                // relief, and horizon occlusion carrying the dark
                // tail. Simulated on the real mesh heights it
                // gives global p5/p10/p25/median/p75/p90 of
                // 0.36/0.48/0.64/0.75/0.83/0.88 against the
                // registered reference 0.40/0.51/0.66/0.78/0.85/
                // 0.90, centre tenth percentile 0.65 against
                // 0.58 with median matching at 0.80, and
                // Underwater Islands 0.26/0.66 against 0.23/0.63.
                // The previous preset simulated centre tenth
                // percentile 0.76 and islands 0.49/0.73, which is
                // the washed-out look in the rerun screenshot.
                // Highlights above 0.90 remain under the
                // reference (3% against 11%), because raising
                // them re-whitens the centre plateau; the
                // outlined Aurora is separate object rendering.
                // Maddy liked this state on the real map but
                // found the shadows a tad too strong, so the
                // shadow terms were softened only slightly:
                // occlusion 0.22 to 0.20, local strength 1.09
                // to 1.02 with its dark clamp -0.27 to -0.25,
                // and edge 0.064 to 0.060. On the real 2048
                // mesh heights that lifts global p10 0.488 to
                // 0.503 and median 0.751 to 0.756, centre p10
                // 0.641 to 0.650, Underwater Islands p10 0.276
                // to 0.316 and the south-west trench p10 0.386
                // to 0.415, preserving the separation she liked
                // while taking the hardest black out of enclosed
                // floors.
                // Contour shading stays off: the reference is
                // smooth tonal shading with no drawn lines.
                p.relief_strength = 1.17;
                p.ambient_fill = 0.68;
                p.light_azimuth = -41.0;
                p.light_height = 0.52;
                p.fine_radius = 4.0;
                p.broad_radius = 16.0;
                p.fine_weight = 0.11;
                p.broad_weight = 0.23;
                p.local_radius = 96.0;
                p.local_strength = 1.02;
                p.local_min = -0.25;
                p.local_max = 0.06;
                p.occlusion_radius = 64.0;
                p.occlusion_strength = 0.20;
                p.occlusion_power = 1.63;
                p.depth_strength = 0.18;
                p.depth_curve = 129.0;
                p.depth_exponent = 2.06;
                p.min_brightness = 0.03;
                p.max_brightness = 0.97;
                p.contrast = 0.99;
                p.gamma = 0.8;
                p.highlight_rolloff = 1.0;
                p.pigment_strength = 0.0;
                p.contour_strength = 0.0;
                p.contour_interval = 12.0;
                p.edge_strength = 0.060;
                p.black_point = 0.08;
                p.white_point = 0.92;
                p.percentile_low = 1.0;
                p.percentile_high = 99.0;
                p.neutral = true;
            }
            Self::ColourDepth => {
                // Desktop Classic relief shading over the absolute
                // Coord Y ramp. Depth Tone is off: the ramp itself
                // carries absolute depth, so tone would only wash
                // the authored colours toward grey-brown. Gentle
                // 50 m contours keep depth bands readable without
                // turning the ramp into a line drawing.
                p.occlusion_radius = 200.0;
                p.occlusion_strength = 0.20;
                p.depth_tone = false;
                p.contour_interval = 50.0;
                p.contour_strength = 0.18;
                p.depth_colouring = true;
                p.depth_colour_min_y = -1500.0;
                p.depth_colour_max_y = 150.0;
                p.depth_legend = true;
            }
            Self::NoShadows => {
                // The offset lobes come mainly from local relief at
                // 12 m, with broad hillshade adding a directional
                // component at the same distance. Remove both while
                // retaining gentle fine slope shading.
                p.relief_strength = 0.55;
                p.ambient_fill = 0.82;
                p.fine_weight = 1.0;
                p.broad_weight = 0.0;
                p.local_relief = false;
                p.local_strength = 0.0;
            }
        }
        p
    }
}

static DEPTH_PARAMS: std::sync::RwLock<Option<DepthParams>> = std::sync::RwLock::new(None);
static DEPTH_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub(crate) fn depth_params() -> DepthParams {
    DEPTH_PARAMS
        .read()
        .map(|v| v.unwrap_or_default())
        .unwrap_or_default()
}
pub(crate) fn depth_version() -> u64 {
    DEPTH_VERSION.load(std::sync::atomic::Ordering::Acquire)
}
/// Shared desktop and web state. Returns true when the value changed.
pub(crate) fn set_depth_params(params: DepthParams) -> bool {
    let params = params.sanitized();
    let Ok(mut current) = DEPTH_PARAMS.write() else {
        return false;
    };
    if *current == Some(params) {
        return false;
    }
    *current = Some(params);
    DEPTH_VERSION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    true
}

/// The non-Colour-Depth parameters restored when Colour Depth is
/// turned off, shared and persisted like the applied parameters.
/// Desktop Classic is only the initial default, for a fresh install
/// or a state with no recorded previous parameters.
static PREVIOUS_DEPTH_PARAMS: std::sync::RwLock<Option<DepthParams>> = std::sync::RwLock::new(None);
pub(crate) fn previous_depth_params() -> DepthParams {
    PREVIOUS_DEPTH_PARAMS
        .read()
        .map(|v| v.unwrap_or_default())
        .unwrap_or_default()
}
/// Returns true when the value changed. Bumps the shared depth
/// version so an open web map rebakes any previous-parameter layer.
pub(crate) fn set_previous_depth_params(params: DepthParams) -> bool {
    let params = ColourDepthState::restorable(params);
    let Ok(mut current) = PREVIOUS_DEPTH_PARAMS.write() else {
        return false;
    };
    if *current == Some(params) {
        return false;
    }
    *current = Some(params);
    DEPTH_VERSION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    true
}
/// Whether Colour Depth is on: the applied depth parameters carry
/// Depth Colouring, whether from the Colour Depth preset or a
/// custom Debug Depth Map Settings value.
pub(crate) fn colour_depth_enabled() -> bool {
    depth_params().depth_colouring
}

/// Biome Map, Colour Depth and the depth parameters as one state,
/// so every surface applies the same transitions. Colour Depth and
/// Biome Map are mutually exclusive: enabling either disables the
/// other. Enabling Colour Depth applies the Colour Depth preset
/// and remembers the parameters it replaced; disabling Colour
/// Depth, or enabling Biome Map, restores those previous
/// parameters, which are preserved across toggles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ColourDepthState {
    pub(crate) biome_map: bool,
    pub(crate) params: DepthParams,
    pub(crate) previous: DepthParams,
}
impl ColourDepthState {
    pub(crate) fn new(biome_map: bool, params: DepthParams, previous: DepthParams) -> Self {
        let params = params.sanitized();
        Self {
            // Colour Depth wins over a stored or default Biome Map,
            // so no surface can load with both on.
            biome_map: biome_map && !params.depth_colouring,
            params,
            previous: Self::restorable(previous),
        }
    }
    /// The shared desktop state for one map's Biome Map toggle.
    pub(crate) fn shared(biome_map: bool) -> Self {
        Self::new(biome_map, depth_params(), previous_depth_params())
    }
    /// Previous parameters must restore a non-colour state; a
    /// colour value recorded there falls back to Desktop Classic,
    /// the initial default.
    pub(crate) fn restorable(params: DepthParams) -> DepthParams {
        let params = params.sanitized();
        if params.depth_colouring {
            DepthParams::default()
        } else {
            params
        }
    }
    pub(crate) fn colour_depth(self) -> bool {
        self.params.depth_colouring
    }
    pub(crate) fn set_colour_depth(&mut self, enabled: bool) {
        if enabled {
            if !self.colour_depth() {
                self.previous = self.params;
                self.params = DepthPreset::ColourDepth.params();
            }
            self.biome_map = false;
        } else if self.colour_depth() {
            self.params = self.previous;
        }
    }
    pub(crate) fn set_biome_map(&mut self, enabled: bool) {
        if enabled && self.colour_depth() {
            self.params = self.previous;
        }
        self.biome_map = enabled;
    }
    /// Adopt parameters applied outside the toggles, from Debug
    /// Depth Map Settings Refresh. A colour value turns Colour
    /// Depth on and Biome Map off, remembering the non-colour
    /// parameters it replaced; colour tweaks while it is already on
    /// keep that memory. A non-colour value turns Colour Depth off
    /// without restoring anything over the explicit choice, leaves
    /// Biome Map as it is, and becomes the previous parameters the
    /// next Colour Depth cycle restores.
    pub(crate) fn apply_params(&mut self, params: DepthParams) {
        let params = params.sanitized();
        if params.depth_colouring {
            if !self.colour_depth() {
                self.previous = self.params;
            }
            self.biome_map = false;
        } else {
            self.previous = params;
        }
        self.params = params;
    }
    /// Write the shared desktop parameters and previous parameters.
    pub(crate) fn commit_shared(self) {
        set_previous_depth_params(self.previous);
        set_depth_params(self.params);
    }
}

/// Biome Shading strength, 0..=1: how strongly biome colour is
/// applied over depth shading and flat biome fill. 1 is the
/// original full strength; 0 leaves neutral depth shading (or no
/// flat fill). Shared desktop and web state like the depth
/// parameters, and changing it bumps the same version the web map
/// polls so an open web map rebakes its layer images.
/// Debug nearest-neighbour sampling for the desktop map viewport
/// terrain textures (depth, neutral depth, Mesh Depth). Off is the
/// original linear filtering. Viewport only: PNG export and the web
/// map keep their own sampling, so changing this never bumps the
/// depth version the web map polls.
static NEAREST_NEIGHBOUR_MAP: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
pub(crate) fn nearest_neighbour_map() -> bool {
    NEAREST_NEIGHBOUR_MAP.load(std::sync::atomic::Ordering::Relaxed)
}
pub(crate) fn set_nearest_neighbour_map(on: bool) {
    NEAREST_NEIGHBOUR_MAP.store(on, std::sync::atomic::Ordering::Relaxed);
}
/// Texture options for viewport terrain textures under the current
/// debug sampling choice.
pub(crate) fn map_texture_options() -> egui::TextureOptions {
    if nearest_neighbour_map() {
        egui::TextureOptions::NEAREST
    } else {
        egui::TextureOptions::LINEAR
    }
}

static BIOME_SHADING: std::sync::RwLock<f32> = std::sync::RwLock::new(1.0);
pub(crate) fn biome_shading() -> f32 {
    BIOME_SHADING
        .read()
        .map(|v| sanitize_biome_shading(*v))
        .unwrap_or(1.0)
}
pub(crate) fn sanitize_biome_shading(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        1.0
    }
}
/// Returns true when the value changed.
pub(crate) fn set_biome_shading(value: f32) -> bool {
    let value = sanitize_biome_shading(value);
    let Ok(mut current) = BIOME_SHADING.write() else {
        return false;
    };
    if *current == value {
        return false;
    }
    *current = value;
    DEPTH_VERSION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    true
}

/// Blend one biome-tinted channel toward the neutral grey channel
/// at the same relief value by the Biome Shading strength.
pub(crate) fn biome_shaded_channel(tinted: f32, light: f32, shading: f32) -> f32 {
    let grey = 255.0 * light;
    grey + sanitize_biome_shading(shading) * (tinted - grey)
}

// Percentiles keep isolated mesh spikes and abyss edges from flattening the useful depth range.
fn relief_range(heights: &[f32], params: DepthParams) -> [f32; 2] {
    let stride = (heights.len() / 65536).max(1);
    let mut samples: Vec<_> = heights
        .iter()
        .step_by(stride)
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    samples.sort_unstable_by(f32::total_cmp);
    if samples.is_empty() {
        return [0.0, 1.0];
    }
    let at = |percent: f32| {
        let index = ((samples.len() - 1) as f32 * percent / 100.0).floor() as usize;
        samples[index.min(samples.len() - 1)]
    };
    // Preserve the original integer percentile indices at defaults.
    if params.percentile_low == 2.0 && params.percentile_high == 98.0 {
        [
            samples[samples.len() / 50],
            samples[(samples.len() * 49 / 50).min(samples.len() - 1)],
        ]
    } else {
        [at(params.percentile_low), at(params.percentile_high)]
    }
}

// Exclude the outer void from the depth scale by default; its abyss
// would wash out the crater's relief.
#[cfg(test)]
pub(crate) fn terrain_range(heights: &[f32], regions: &[u16], names: &[String]) -> [f32; 2] {
    terrain_range_with(heights, regions, names, depth_params())
}
pub(crate) fn terrain_range_with(
    heights: &[f32],
    regions: &[u16],
    names: &[String],
    params: DepthParams,
) -> [f32; 2] {
    let params = params.sanitized();
    let stride = (heights.len() / 65536).max(1);
    let samples: Vec<_> = heights
        .iter()
        .enumerate()
        .step_by(stride)
        .filter(|(i, _)| {
            !params.void_exclusion
                || regions[*i] == REGION_NONE
                || names
                    .get(regions[*i] as usize)
                    .is_none_or(|name| !void_biome(name))
        })
        .map(|(_, h)| *h)
        .collect();
    relief_range(&samples, params)
}

// Balance fine hillshade and local relief independently from the overall depth ramp.
// Sampling distances are in metres so detail is consistent across import resolutions.
#[cfg(test)]
pub(crate) fn relief(heights: &[f32], meta: &Metadata, x: usize, y: usize, range: [f32; 2]) -> f32 {
    relief_with(heights, meta, x, y, range, depth_params())
}
pub(crate) fn relief_with(
    heights: &[f32],
    meta: &Metadata,
    x: usize,
    y: usize,
    range: [f32; 2],
    params: DepthParams,
) -> f32 {
    ReliefShader::new(meta, range, params).value(heights, meta, x, y)
}

/// Depth shading with every parameter-derived constant prepared
/// once per raster. Relief and especially horizon occlusion run
/// per pixel; sanitising parameters, light trigonometry, sampling
/// steps, local/occlusion radii and tone denominators there made
/// large desktop layers and web bakes repeat identical work
/// millions of times. Arithmetic and sample positions are the
/// same as the former per-pixel calculation.
#[derive(Clone, Copy)]
pub(crate) struct ReliefShader {
    params: DepthParams,
    range: [f32; 2],
    pixel: f32,
    light_x: f32,
    light_z: f32,
    fine_step: isize,
    broad_step: isize,
    local_radius_px: f32,
    local_limit: f32,
    occlusion_distances: [f32; 5],
    depth_denominator: f32,
    brightness_span: f32,
}
impl ReliefShader {
    pub(crate) fn new(meta: &Metadata, range: [f32; 2], params: DepthParams) -> Self {
        Self::new_with_pixel(meta.world_size / meta.width as f32, range, params)
    }
    /// Prepared shading at an explicit raster resolution. Mesh
    /// Depth shades the sidecar at its own pixel size through the
    /// same prepared constants and discontinuity guards as the
    /// height grid, rather than a second per-pixel formula.
    pub(crate) fn new_with_pixel(pixel: f32, range: [f32; 2], params: DepthParams) -> Self {
        let params = params.sanitized();
        let azimuth = params.light_azimuth.to_radians();
        let horizontal = (1.0 - params.light_height * params.light_height)
            .max(0.0)
            .sqrt();
        let step = |metres: f32| (metres / pixel).round().max(1.0) as isize;
        let span = (range[1] - range[0]).max(1.0);
        Self {
            params,
            range,
            pixel,
            light_x: horizontal * azimuth.cos(),
            light_z: -horizontal * azimuth.sin(),
            fine_step: step(params.fine_radius),
            broad_step: step(params.broad_radius),
            local_radius_px: params.local_radius / pixel,
            local_limit: (params.local_radius * 4.0).max(24.0),
            occlusion_distances: [1.0 / 16.0, 1.0 / 8.0, 1.0 / 4.0, 1.0 / 2.0, 1.0]
                .map(|fraction| (params.occlusion_radius * fraction).max(pixel)),
            depth_denominator: (span / params.depth_curve).ln_1p(),
            brightness_span: (params.max_brightness - params.min_brightness).max(f32::EPSILON),
        }
    }
    pub(crate) fn value(&self, heights: &[f32], meta: &Metadata, x: usize, y: usize) -> f32 {
        let h = heights[y * meta.width + x];
        let sample_cell = |dx: isize, dy: isize| {
            let xx = (x as isize + dx).clamp(0, meta.width as isize - 1) as usize;
            let yy = (y as isize + dy).clamp(0, meta.height as isize - 1) as usize;
            let v = heights[yy * meta.width + xx];
            if v.is_finite() { v } else { h }
        };
        let sample = |dx: f32, dy: f32| {
            let x0 = dx.floor() as isize;
            let y0 = dy.floor() as isize;
            let tx = dx - x0 as f32;
            let ty = dy - y0 as f32;
            let top = sample_cell(x0, y0) * (1. - tx) + sample_cell(x0 + 1, y0) * tx;
            let bottom = sample_cell(x0, y0 + 1) * (1. - tx) + sample_cell(x0 + 1, y0 + 1) * tx;
            top * (1. - ty) + bottom * ty
        };
        self.value_with_sampler(h, sample)
    }
    /// Shade one height through a sampler taking pixel offsets
    /// from the shaded pixel. The sampler must return the centre
    /// height for no-hit neighbours, so holes do not invent
    /// cliffs. Sampling distances stay in metres through the
    /// prepared pixel size, which is what makes every preset mean
    /// the same thing at grid, sidecar, web and export resolutions.
    pub(crate) fn value_with_sampler(&self, h: f32, sample: impl Fn(f32, f32) -> f32) -> f32 {
        let params = self.params;
        let gradient_at = |step: isize| {
            // Central differences on smooth terrain, exactly as
            // before. At a sharp discontinuity (a cliff face, a
            // narrow spire or iceberg wall, a floating-island rim)
            // the central difference samples across the edge, so
            // flat floor beside the feature shades as if it were
            // the cliff face for one sampling radius: a directional
            // halo band. There, use the gentler one-sided slope,
            // which is the slope of the surface this pixel is
            // actually on; the face itself still shades steep
            // because both one-sided slopes agree there. Opposite
            // signs mean this pixel is near a peak or valley, not
            // beside a discontinuity, so keep the central
            // difference: choosing either side would invent a
            // directional slope across a narrow feature top.
            let axis = |forward: f32, backward: f32| {
                let forward = (forward - h) / (step as f32 * self.pixel);
                let backward = (h - backward) / (step as f32 * self.pixel);
                let gentle = forward.abs().min(backward.abs());
                let steep = forward.abs().max(backward.abs());
                let sharp =
                    steep > 0.5 && forward * backward >= 0.0 && steep > 4.0 * gentle.max(0.05);
                if sharp {
                    if forward.abs() <= backward.abs() {
                        forward
                    } else {
                        backward
                    }
                } else {
                    (forward + backward) / 2.0
                }
            };
            let gradient = [
                axis(sample(step as f32, 0.0), sample(-step as f32, 0.0)),
                axis(sample(0.0, step as f32), sample(0.0, -step as f32)),
            ];
            // Cap the slope used for shading. Across a genuine
            // discontinuity (a floating island rim hundreds of
            // metres above the seabed) the sampled gradient is
            // enormous and hillshade saturates into a black or
            // white band one sampling radius wide on either side:
            // the shadow halo around the Underwater Islands in the
            // mesh-depth rerun. Slopes steeper than about 68
            // degrees are cliffs, and shading them as that cliff
            // keeps the edge readable without the band.
            const MAX_SHADED_SLOPE: f32 = 2.5;
            let magnitude = (gradient[0] * gradient[0] + gradient[1] * gradient[1]).sqrt();
            if magnitude > MAX_SHADED_SLOPE {
                let scale = MAX_SHADED_SLOPE / magnitude;
                [gradient[0] * scale, gradient[1] * scale]
            } else {
                gradient
            }
        };
        // Fine gradient is shared by hillshade and the edge term;
        // broad only by hillshade. Compute each at most once.
        let fine_gradient =
            (params.hillshade || params.edge_strength > 0.0).then(|| gradient_at(self.fine_step));
        let broad_gradient = params.hillshade.then(|| gradient_at(self.broad_step));
        let light_at = |[dx, dz]: [f32; 2]| {
            let exaggeration = params.relief_strength;
            (dx * exaggeration * self.light_x
                + params.light_height
                + dz * exaggeration * self.light_z)
                / (1.0 + exaggeration * exaggeration * (dx * dx + dz * dz)).sqrt()
        };
        let hillshade = if params.hillshade {
            let total = params.fine_weight + params.broad_weight;
            if total <= 0.0 {
                params.light_height
            } else {
                ((params.fine_weight * light_at(fine_gradient.unwrap())
                    + params.broad_weight * light_at(broad_gradient.unwrap()))
                    / total)
                    .clamp(-0.5, 1.0)
            }
        } else {
            params.light_height
        };
        let local_relief = if params.local_relief {
            local_height_relief(h, self.local_radius_px, self.local_limit, params, &sample)
        } else {
            0.0
        };
        let depth = (self.range[1] - h).max(0.0);
        let mut depth_fraction =
            ((depth / params.depth_curve).ln_1p() / self.depth_denominator).clamp(0.0, 1.0);
        if params.depth_exponent != 1.0 {
            depth_fraction = depth_fraction.powf(params.depth_exponent);
        }
        if params.invert_depth {
            depth_fraction = 1.0 - depth_fraction;
        }
        let depth_tone = if params.depth_tone {
            0.98 - params.depth_strength * depth_fraction
        } else {
            0.98
        };
        let mut base = (params.ambient_fill + (1.0 - params.ambient_fill) * hillshade) * depth_tone;
        if params.highlight_rolloff > 0.0 {
            // Soft highlight knee on the depth/hillshade base,
            // before local relief and edge terms are added. A hard
            // maximum brightness cap would flatten every shallow
            // slope to the same white; the rolloff instead
            // compresses the broad shallow plateau toward the knee
            // while local contrast added afterwards still separates
            // ridges and cracks, and genuinely bright faces can
            // still approach the maximum.
            let knee = params.min_brightness + self.brightness_span * 0.68;
            if base > knee {
                let above = (base - knee) / (self.brightness_span * 0.32);
                base = knee
                    + self.brightness_span * 0.32 * above
                        / (1.0 + params.highlight_rolloff * above);
            }
        }
        let occlusion = if params.occlusion_strength > 0.0 {
            horizon_occlusion(h, self.pixel, self.occlusion_distances, &sample)
        } else {
            0.0
        };
        let occlusion = if params.occlusion_power == 1.0 {
            occlusion
        } else {
            occlusion.powf(params.occlusion_power)
        };
        let mut value = (base + local_relief - params.occlusion_strength * occlusion)
            .clamp(params.min_brightness, params.max_brightness);
        if params.edge_strength > 0.0 {
            let [dx, dz] = fine_gradient.unwrap();
            let slope = (dx * dx + dz * dz).sqrt();
            value -= params.edge_strength * (slope / (1.0 + slope));
        }
        if params.contour_strength > 0.0 {
            let phase = (h / params.contour_interval).rem_euclid(1.0);
            let distance = phase.min(1.0 - phase) * params.contour_interval;
            let width = (params.contour_interval * 0.08).max(0.25);
            value *= 1.0 - params.contour_strength * (-(distance / width).powi(2)).exp();
        }
        value = value.clamp(params.min_brightness, params.max_brightness);
        if params.black_point > 0.0 || params.white_point < 1.0 {
            let normalized =
                ((value - params.min_brightness) / self.brightness_span).clamp(0.0, 1.0);
            let remapped = ((normalized - params.black_point)
                / (params.white_point - params.black_point).max(f32::EPSILON))
            .clamp(0.0, 1.0);
            value = params.min_brightness + self.brightness_span * remapped;
        }
        if params.contrast != 1.0 || params.gamma != 1.0 {
            let midpoint = (params.min_brightness + params.max_brightness) / 2.0;
            value = midpoint + (value - midpoint) * params.contrast;
            let normalized =
                ((value - params.min_brightness) / self.brightness_span).clamp(0.0, 1.0);
            value = params.min_brightness + self.brightness_span * normalized.powf(params.gamma);
        }
        value.clamp(params.min_brightness, params.max_brightness)
    }
}

/// Authored Colour Depth ramp stops at absolute Coord Y for the
/// default +150..-1500 range. The +150 endpoint repeats the +130
/// colour so land above +130 stays that red instead of extrapolating.
/// The +65 yellow-olive (184, 191, 38) and 0 cyan/mint
/// (52, 214, 190) stops were chosen to bridge the authored
/// orange-red and bright cyan stops.
pub(crate) const DEPTH_COLOUR_STOPS: [(f32, [u8; 3]); 11] = [
    (150.0, [239, 59, 17]),
    (130.0, [239, 59, 17]),
    (65.0, [184, 191, 38]),
    (0.0, [52, 214, 190]),
    (-60.0, [3, 195, 248]),
    (-250.0, [2, 95, 182]),
    (-500.0, [4, 23, 141]),
    (-650.0, [8, 3, 128]),
    (-1000.0, [100, 3, 127]),
    (-1200.0, [126, 3, 123]),
    (-1500.0, [84, 4, 125]),
];
/// Flat colour for void/world-edge cells while Depth Colouring is
/// displayed. Deliberately unshaded and distinct from the ramp's
/// deep purple stops.
pub(crate) const DEPTH_COLOUR_VOID: [u8; 3] = [0, 0, 127];

/// Ramp colour (0..=255 channels) at a Coord Y height. Custom
/// ramp endpoints remap the authored stops proportionally: a
/// height at the same fraction between max and min Y gets the
/// same colour as at that fraction of +150..-1500.
pub(crate) fn depth_colour_ramp(height: f32, params: DepthParams) -> [f32; 3] {
    let params = params.sanitized();
    if !height.is_finite() {
        return DEPTH_COLOUR_VOID.map(|v| v as f32);
    }
    let fraction = ((params.depth_colour_max_y - height)
        / (params.depth_colour_max_y - params.depth_colour_min_y))
        .clamp(0.0, 1.0);
    let y = 150.0 - fraction * 1650.0;
    for pair in DEPTH_COLOUR_STOPS.windows(2) {
        let (y0, c0) = pair[0];
        let (y1, c1) = pair[1];
        if y <= y0 && y >= y1 {
            let t = if y0 > y1 { (y0 - y) / (y0 - y1) } else { 0.0 };
            return std::array::from_fn(|i| c0[i] as f32 + (c1[i] as f32 - c0[i] as f32) * t);
        }
    }
    DEPTH_COLOUR_STOPS[DEPTH_COLOUR_STOPS.len() - 1]
        .1
        .map(|v| v as f32)
}

/// Legend stops as (Coord Y, RGB) under the current ramp
/// endpoints, top (max Y) first.
pub(crate) fn depth_colour_legend_stops(params: DepthParams) -> Vec<(f32, [u8; 3])> {
    let params = params.sanitized();
    DEPTH_COLOUR_STOPS
        .iter()
        .map(|(y, colour)| {
            let fraction = (150.0 - y) / 1650.0;
            (
                params.depth_colour_max_y
                    - fraction * (params.depth_colour_max_y - params.depth_colour_min_y),
                *colour,
            )
        })
        .collect()
}

/// Whether the legend bar should show for these parameters. The
/// caller still gates on depth shading actually being displayed
/// (Depth Map on, Terrain Textures not covering it).
pub(crate) fn depth_legend_active(params: DepthParams) -> bool {
    let params = params.sanitized();
    params.depth_colouring && params.depth_legend
}

fn depth_legend_label(y: f32) -> String {
    if y > 0.0 {
        format!("+{y:.0} m")
    } else {
        format!("{y:.0} m")
    }
}

/// Paint the Colour Depth legend bar centred at the bottom of
/// `rect`: gradient from ramp max Y (left) to min Y (right), with
/// max, zero (when in range) and min Coord Y labels above it.
/// Shared by the desktop 2D and 3D maps.
pub(crate) fn paint_depth_legend(
    painter: &egui::Painter,
    rect: egui::Rect,
    params: DepthParams,
    font: egui::FontId,
) {
    if !depth_legend_active(params) || rect.width() < 80.0 || rect.height() < 48.0 {
        return;
    }
    let params = params.sanitized();
    let width = (rect.width() * 0.45)
        .clamp(160.0, 360.0)
        .min(rect.width() - 24.0);
    let bar = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - width / 2.0, rect.bottom() - 30.0),
        egui::vec2(width, 12.0),
    );
    // Backing panel so labels and bar stay readable over terrain.
    painter.rect_filled(
        bar.expand2(egui::vec2(8.0, 22.0))
            .with_min_y(bar.top() - 24.0),
        4.0,
        Color32::from_rgba_unmultiplied(4, 18, 28, 205),
    );
    let segments = 72usize;
    for i in 0..segments {
        let t0 = i as f32 / segments as f32;
        let t1 = (i + 1) as f32 / segments as f32;
        let y = params.depth_colour_max_y
            - (t0 + t1) / 2.0 * (params.depth_colour_max_y - params.depth_colour_min_y);
        let c = depth_colour_ramp(y, params);
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(bar.left() + width * t0, bar.top()),
                egui::pos2(bar.left() + width * t1 + 0.5, bar.bottom()),
            ),
            0.0,
            Color32::from_rgb(
                c[0].clamp(0.0, 255.0) as u8,
                c[1].clamp(0.0, 255.0) as u8,
                c[2].clamp(0.0, 255.0) as u8,
            ),
        );
    }
    painter.rect_stroke(
        bar,
        0.0,
        egui::Stroke::new(1.0_f32, Color32::from_white_alpha(180)),
        egui::StrokeKind::Inside,
    );
    let label = |x: f32, anchor: egui::Align2, y: f32| {
        painter.text(
            egui::pos2(x, bar.top() - 4.0),
            anchor,
            depth_legend_label(y),
            font.clone(),
            Color32::WHITE,
        );
    };
    label(
        bar.left(),
        egui::Align2::LEFT_BOTTOM,
        params.depth_colour_max_y,
    );
    label(
        bar.right(),
        egui::Align2::RIGHT_BOTTOM,
        params.depth_colour_min_y,
    );
    if params.depth_colour_min_y < 0.0 && params.depth_colour_max_y > 0.0 {
        let zero_x = bar.left()
            + width * params.depth_colour_max_y
                / (params.depth_colour_max_y - params.depth_colour_min_y);
        // Keep the zero label clear of the endpoint labels.
        if zero_x > bar.left() + 52.0 && zero_x < bar.right() - 52.0 {
            label(zero_x, egui::Align2::CENTER_BOTTOM, 0.0);
        }
    }
}

/// Biome pigment at a given strength. Strength 1 is the original
/// desktop pigment channel formula, 0 is neutral grey at the same
/// relief value; the relief value itself includes the shared
/// discontinuity guards documented on DepthParams.
pub(crate) fn pigment_channel(channel: f32, light: f32, params: DepthParams) -> f32 {
    let original = 95.0 + 160.0 * channel / 255.0;
    (175.0 + params.sanitized().pigment_strength * (original - 175.0)) * light
}

/// Effective colourisation when the Biome Map toggle is on.
///
/// Biome Map is an explicit user toggle, so it wins over a
/// preset's neutral flag and zero pigment at render time: every
/// depth preset, including neutral Reference and Flat Depth,
/// shows biome tinting modulated by its own depth shading. The
/// stored preset values are not changed, preset detection still
/// sees them, and turning Biome Map off returns the preset's
/// neutral grey exactly as before. Pigment is floored at the
/// original desktop strength of 1 so the tint is clearly
/// visible; stronger preset or custom pigment above 1 is kept,
/// while a custom pigment below 1 is overridden while Biome
/// Map is on, because the toggle is the explicit request for
/// biome colour.
pub(crate) fn biome_tinted_params(params: DepthParams, biome_map: bool) -> DepthParams {
    let mut params = params.sanitized();
    if biome_map {
        params.neutral = false;
        params.pigment_strength = params.pigment_strength.max(1.0);
    }
    params
}

/// One shaded depth pixel from a height, relief value and
/// averaged biome pigment channels. Neutral rendering ignores
/// pigment; every other preset, including a neutral preset shown
/// with Biome Map on in a caller that asks for pigment, goes
/// through the same formula.
///
/// With Depth Colouring on the subject is `ramp(height) * light`.
/// Neutral (Biome Map off) shows that pure ramp; with Biome Map
/// on, biome pigment blends over the ramp by the Biome Shading
/// strength, so 0% is the pure ramp and 100% is the full biome
/// tint at the same relief value.
pub(crate) fn depth_colour(
    height: f32,
    light: f32,
    pigment: [f32; 3],
    params: DepthParams,
    neutral: bool,
    shading: f32,
) -> Color32 {
    let params = params.sanitized();
    if params.depth_colouring {
        let ramp = depth_colour_ramp(height, params);
        let blend = if neutral {
            0.0
        } else {
            sanitize_biome_shading(shading)
        };
        // Biome Map on floors pigment strength, as on the grid.
        let tint_params = biome_tinted_params(params, !neutral);
        let channel = |i: usize| {
            let subject = ramp[i] * light;
            let tint = pigment_channel(pigment[i], light, tint_params);
            (subject + blend * (tint - subject)).clamp(0.0, 255.0) as u8
        };
        return Color32::from_rgb(channel(0), channel(1), channel(2));
    }
    if neutral {
        return Color32::from_gray((255.0 * light).clamp(0.0, 255.0) as u8);
    }
    let channel = |value: f32| {
        biome_shaded_channel(pigment_channel(value, light, params), light, shading)
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgb(
        channel(pigment[0]),
        channel(pigment[1]),
        channel(pigment[2]),
    )
}

/// Gentle local contrast, separate from directional slope lighting. This is
/// not a cast shadow: limit its reach and strength around tall formations.
fn local_height_relief(
    h: f32,
    radius: f32,
    limit: f32,
    params: DepthParams,
    sample: impl Fn(f32, f32) -> f32,
) -> f32 {
    const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const DIRECTIONS: [(f32, f32); 8] = [
        (1., 0.),
        (DIAGONAL, DIAGONAL),
        (0., 1.),
        (-DIAGONAL, DIAGONAL),
        (-1., 0.),
        (-DIAGONAL, -DIAGONAL),
        (0., -1.),
        (DIAGONAL, -DIAGONAL),
    ];
    // Discontinuity-aware surroundings: a sample across a cliff or
    // floating-island rim is not this surface's neighbourhood.
    // Averaging it in darkened seabed within one local radius of
    // the Underwater Islands to the clamp floor (and paled the
    // island rim), a shadow halo the reference does not have.
    // Samples further than a steep-but-continuous slope over the
    // local radius are excluded; if every direction crosses a
    // discontinuity there is no local contrast to report.
    let mut samples = [0.0f32; DIRECTIONS.len()];
    let mut included = 0usize;
    for &(x, y) in &DIRECTIONS {
        let sampled = sample(x * radius, y * radius);
        if (sampled - h).abs() <= limit {
            samples[included] = sampled;
            included += 1;
        }
    }
    if included == 0 {
        return 0.0;
    }
    let samples = &mut samples[..included];
    let mean = samples.iter().sum::<f32>() / included as f32;
    samples.sort_unstable_by(f32::total_cmp);
    let median = if included % 2 == 1 {
        samples[included / 2]
    } else {
        (samples[included / 2 - 1] + samples[included / 2]) / 2.0
    };
    // A minority of ring samples landing on a narrow feature
    // (a spire, iceberg or pillar narrower than the local
    // radius) drags the mean surroundings far above the typical
    // ring height, darkening flat floor around every such
    // feature into a halo ring. Cap how far the mean may sit
    // above the median, scaled with the radius. Enclosed
    // terrain is unaffected in kind: there the median ring
    // height is high too, so channels, caves and enclosed
    // seabed still darken. The cap is one-sided, so bright
    // feature tops keep their full local contrast. At 0.08 of
    // the radius, the synthetic narrow-spire test below keeps
    // mean floor deviation under 0.02 while its enclosed
    // channel still darkens; a looser cap left a visible mean
    // halo from local relief alone.
    let surroundings = mean.min(median + params.local_radius * 0.08);
    ((h - surroundings) / 240. * params.local_strength).clamp(params.local_min, params.local_max)
}

/// Broad horizon occlusion, separate from local relief. Local
/// relief compares a point with the mean height on one ring, so a
/// channel or seabed enclosed by higher terrain on every side can
/// still shade almost as brightly as an open plateau at the same
/// depth. This instead measures how much of the sky each of eight
/// directions hides: for the steepest horizon tangent `t` in a
/// direction the hidden fraction is `t*t / (1 + t*t)`, averaged
/// over directions. Open slopes stay near zero, while trenches,
/// channels and the floor beneath floating islands darken in
/// proportion to enclosure. Unlike local relief, samples across a
/// discontinuity are deliberately included, because an island
/// overhead really does occlude the seabed; the tangent form caps
/// the effect so the rim cannot saturate into a black halo ring.
/// Distances are log-spaced fractions of the radius so the cost is
/// fixed at forty samples per pixel at any radius.
fn horizon_occlusion(
    h: f32,
    pixel: f32,
    distances: [f32; 5],
    sample: impl Fn(f32, f32) -> f32,
) -> f32 {
    const DIAGONAL: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const DIRECTIONS: [(f32, f32); 8] = [
        (1., 0.),
        (DIAGONAL, DIAGONAL),
        (0., 1.),
        (-DIAGONAL, DIAGONAL),
        (-1., 0.),
        (-DIAGONAL, -DIAGONAL),
        (0., -1.),
        (DIAGONAL, -DIAGONAL),
    ];
    let mut total = 0.0f32;
    for &(x, y) in &DIRECTIONS {
        let mut tangent = 0.0f32;
        for distance in distances {
            let sampled = sample(x * distance / pixel, y * distance / pixel);
            tangent = tangent.max((sampled - h) / distance);
        }
        total += tangent * tangent / (1.0 + tangent * tangent);
    }
    total / DIRECTIONS.len() as f32
}

/// Contours use raster coordinates; their world extent stays fixed at every import detail.
pub fn contour_world(meta: &Metadata, point: [f32; 2]) -> [f32; 2] {
    [
        meta.origin[0] + point[0] * meta.world_size / meta.width as f32,
        meta.origin[2] + point[1] * meta.world_size / meta.height as f32,
    ]
}

// Bake biome color and terrain shading into one texture rather than stacking opaque maps.
/// Rebuild surface relief from the imported water-space floor beneath the island.
/// Keep the original raster cached by the caller so toggling is reversible.
/// Surface heights with the Floating Island replaced by the
/// water-space floor beneath it, as the desktop toggle renders.
/// Bounds are located from the southwest landmass in the land
/// raster, matching the desktop map. Returns None when the rasters
/// do not match the metadata.
pub(crate) fn heights_without_floating_island(
    meta: &Metadata,
    surface: &[f32],
    land: &[f32],
    caves: &CaveIntervals,
) -> Option<Vec<f32>> {
    let pixels = meta.width.checked_mul(meta.height)?;
    if surface.len() != pixels || land.len() != pixels || pixels == 0 {
        return None;
    }
    let step_x = meta.world_size / meta.width as f32;
    let step_z = meta.world_size / meta.height as f32;
    let mut bounds = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for (i, height) in land.iter().enumerate() {
        if !height.is_finite() || *height < 0.0 {
            continue;
        }
        let x = meta.origin[0] + (i % meta.width) as f32 * step_x;
        let z = meta.origin[2] + (i / meta.width) as f32 * step_z;
        if x < 0.0 && z < 0.0 {
            bounds[0] = bounds[0].min(x - 32.0);
            bounds[1] = bounds[1].min(z - 32.0);
            bounds[2] = bounds[2].max(x + step_x + 32.0);
            bounds[3] = bounds[3].max(z + step_z + 32.0);
        }
    }
    let mut heights = surface.to_vec();
    if !bounds[0].is_finite() {
        return Some(heights);
    }
    for (i, height) in heights.iter_mut().enumerate() {
        let x = meta.origin[0] + (i % meta.width) as f32 * step_x;
        let z = meta.origin[2] + (i / meta.width) as f32 * step_z;
        if x >= bounds[0] && x <= bounds[2] && z >= bounds[1] && z <= bounds[3] && *height > -100.0
        {
            *height = if caves.offsets.len() == pixels + 1 {
                caves.column(i)
            } else {
                &[]
            }
            .iter()
            .map(|pair| pair[0])
            .filter(|floor| floor.is_finite() && *floor <= -100.0)
            .max_by(f32::total_cmp)
            .unwrap_or(f32::NAN);
        }
    }
    Some(heights)
}

pub fn without_floating_island(
    ctx: &egui::Context,
    meta: &Metadata,
    surface: &MapView,
    caves: &CaveIntervals,
    bounds: [f32; 4],
) -> MapView {
    let mut heights = surface.heights.clone();
    for (i, height) in heights.iter_mut().enumerate() {
        let x = meta.origin[0] + (i % meta.width) as f32 * meta.world_size / meta.width as f32;
        let z = meta.origin[2] + (i / meta.width) as f32 * meta.world_size / meta.height as f32;
        if x >= bounds[0] && x <= bounds[2] && z >= bounds[1] && z <= bounds[3] && *height > -100.0
        {
            *height = caves
                .column(i)
                .iter()
                .map(|pair| pair[0])
                .filter(|floor| floor.is_finite() && *floor <= -100.0)
                .max_by(f32::total_cmp)
                .unwrap_or(f32::NAN);
        }
    }
    render(
        ctx,
        meta,
        MapLayer::Surface,
        surface.names.clone(),
        surface.regions.clone(),
        heights,
    )
}

pub(crate) struct PreparedView {
    layer: MapLayer,
    names: Vec<String>,
    regions: Vec<u16>,
    heights: Vec<f32>,
    borders: Vec<[[f32; 2]; 2]>,
    bio: Vec<Color32>,
    depth: Vec<Color32>,
}
impl PreparedView {
    pub(crate) fn upload(self, ctx: &egui::Context, meta: &Metadata) -> MapView {
        // Small-cave views share one layer; the group name keeps
        // their texture names distinct.
        let label = format!(
            "{} {}",
            self.layer.id(),
            self.names.first().map(String::as_str).unwrap_or_default()
        );
        MapView {
            depth_params: depth_params(),
            biome_shading: biome_shading(),
            nearest: nearest_neighbour_map(),
            neutral: None,
            borders: self.borders,
            names: self.names,
            regions: self.regions,
            heights: self.heights,
            biome: ctx.load_texture(
                format!("Biomes {label}"),
                egui::ColorImage::new([meta.width, meta.height], self.bio),
                // Exact raster cells, matching the border geometry.
                egui::TextureOptions::NEAREST,
            ),
            depth: ctx.load_texture(
                format!("Depth {label}"),
                egui::ColorImage::new([meta.width, meta.height], self.depth),
                map_texture_options(),
            ),
        }
    }
}
fn render(
    ctx: &egui::Context,
    meta: &Metadata,
    layer: MapLayer,
    names: Vec<String>,
    regions: Vec<u16>,
    heights: Vec<f32>,
) -> MapView {
    prepare_view(meta, layer, names, regions, heights).upload(ctx, meta)
}
fn depth_pixels(
    meta: &Metadata,
    heights: &[f32],
    regions: &[u16],
    names: &[String],
    params: DepthParams,
    biome_map: bool,
) -> Vec<Color32> {
    DEPTH_RENDER_PASSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let started = std::time::Instant::now();
    let params = params.sanitized();
    let tint_params = biome_tinted_params(params, biome_map);
    let range = terrain_range_with(heights, regions, names, params);
    let shader = ReliefShader::new(meta, range, tint_params);
    let row = |y: usize| {
        let mut depth = Vec::with_capacity(meta.width);
        for x in 0..meta.width {
            let i = y * meta.width + x;
            let h = heights[i];
            if !h.is_finite() {
                depth.push(Color32::from_rgb(6, 21, 33));
                continue;
            }
            // A void-biome label is not a geometry mask. Imported
            // terrain continues past the crater/world edge, and
            // Trim Map Edge is the opt-in cut: the map draws its
            // mask over this texture only when that toggle is on.
            // Baking the cut in here trimmed the depth map by
            // default even with the toggle off. Void Exclusion
            // still controls only the relief range above, so the
            // outer abyss does not flatten crater contrast.
            // Depth Colouring is the exception: void cells are
            // flat DEPTH_COLOUR_VOID in that mode, and the map
            // also applies its trim-style mask over this texture
            // without flipping the Trim Map Edge toggle.
            if params.depth_colouring
                && names
                    .get(regions[i] as usize)
                    .is_some_and(|name| void_biome(name))
            {
                depth.push(Color32::from_rgb(
                    DEPTH_COLOUR_VOID[0],
                    DEPTH_COLOUR_VOID[1],
                    DEPTH_COLOUR_VOID[2],
                ));
                continue;
            }
            let light = shader.value(heights, meta, x, y);
            if !biome_map {
                depth.push(depth_colour(h, light, [128.0; 3], params, true, 0.0));
                continue;
            }
            // Biome pigment is part of the terrain color, modulated by real height.
            let mut rgb = [0.0; 3];
            let mut total = 0.0;
            for oy in -2isize..=2 {
                for ox in -2isize..=2 {
                    let xx = (x as isize + ox).clamp(0, meta.width as isize - 1) as usize;
                    let yy = (y as isize + oy).clamp(0, meta.height as isize - 1) as usize;
                    let r = regions[yy * meta.width + xx];
                    if r == REGION_NONE {
                        continue;
                    }
                    let weight = ((3 - ox.abs()) * (3 - oy.abs())) as f32;
                    let c = super::color(r as usize);
                    for (v, channel) in rgb.iter_mut().zip([c.r(), c.g(), c.b()]) {
                        *v += channel as f32 * weight;
                    }
                    total += weight;
                }
            }
            for v in &mut rgb {
                *v /= total.max(1.0);
            }
            depth.push(depth_colour(
                h,
                light,
                rgb,
                tint_params,
                false,
                biome_shading(),
            ));
        }
        depth
    };
    // Rows are independent and output order is fixed, so parallel
    // rendering is deterministic and quality-identical. This was
    // the multi-second UI hang at 4096 detail when run serially
    // for every layer.
    let workers = if heights.len() >= 1_048_576 {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
            .clamp(1, 8)
    } else {
        1
    };
    let rows: Vec<usize> = (0..meta.height).rev().collect();
    let depth: Vec<Color32> = if workers == 1 {
        rows.into_iter().flat_map(row).collect()
    } else {
        let chunk = rows.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let handles: Vec<_> = rows
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || chunk.iter().flat_map(|&y| row(y)).collect::<Vec<_>>())
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|handle| handle.join().expect("depth render worker"))
                .collect()
        })
    };
    if std::env::var_os("ATLAS_DEPTH_TIMING").is_some() {
        eprintln!(
            "depth render {}x{} biome_map={} workers={} in {:?}",
            meta.width,
            meta.height,
            biome_map,
            workers,
            started.elapsed()
        );
    }
    depth
}

fn prepare_view(
    meta: &Metadata,
    layer: MapLayer,
    names: Vec<String>,
    regions: Vec<u16>,
    heights: Vec<f32>,
) -> PreparedView {
    let mut bio = Vec::with_capacity(heights.len());
    for y in (0..meta.height).rev() {
        for x in 0..meta.width {
            let r = regions[y * meta.width + x];
            bio.push(if r == REGION_NONE {
                Color32::TRANSPARENT
            } else {
                super::color(r as usize)
            });
        }
    }
    let params = depth_params();
    // The stored depth texture is the Biome Map render, which is
    // the default map state; the grey render is built lazily by
    // neutral_depth when Biome Map is turned off.
    let depth = depth_pixels(meta, &heights, &regions, &names, params, true);
    let borders = border_segments(&regions, meta.width, meta.height);
    PreparedView {
        layer,
        borders,
        names,
        regions,
        heights,
        bio,
        depth,
    }
}

pub fn crater_outline(meta: &Metadata) -> Vec<[[f32; 2]; 2]> {
    crater_outline_from(meta, assets::bytes("biomes.bin"))
}
pub fn crater_outline_from(meta: &Metadata, biomes: &[u8]) -> Vec<[[f32; 2]; 2]> {
    if meta.width < 2 || meta.height < 2 || biomes.len() != meta.width.saturating_mul(meta.height) {
        return Vec::new();
    }
    if !meta.biomes.iter().any(|v| void_biome(v)) {
        return Vec::new();
    }
    let regions: Vec<_> = biomes
        .iter()
        .map(|b| {
            if meta.biomes.get(*b as usize).is_some_and(|v| void_biome(v)) {
                REGION_NONE
            } else {
                0
            }
        })
        .collect();
    border_segments(&regions, meta.width, meta.height)
}
#[derive(Default)]
pub struct CaveIntervals {
    small_groups: Vec<u8>,
    surface_groups: Vec<u8>,
    surface_floor: Vec<f32>,
    surface_ceiling: Vec<f32>,
    offsets: Vec<u32>,
    pairs: Vec<[f32; 2]>,
}
/// Roof tops can bound small cracks above the main chamber. Prefer the enclosed
/// air space with the greatest clearance below the raster's upper surface, rather
/// than treating that surface as the floor. Biome/group membership is checked by
/// the caller so a deeper, unrelated cave cannot win this comparison.
fn chamber_floor(
    pairs: &[[f32; 2]],
    upper_surface: f32,
    belongs: impl Fn(&[f32; 2]) -> bool,
) -> Option<[f32; 2]> {
    pairs
        .iter()
        .filter(|p| p[0] <= upper_surface + 1.0 && belongs(p))
        .max_by(|a, b| {
            (a[1] - a[0])
                .total_cmp(&(b[1] - b[0]))
                .then(a[0].total_cmp(&b[0]))
        })
        .copied()
}
impl CaveIntervals {
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.small_groups
            .capacity()
            .saturating_add(self.surface_groups.capacity())
            .saturating_add(
                self.surface_floor
                    .capacity()
                    .saturating_mul(std::mem::size_of::<f32>()),
            )
            .saturating_add(
                self.surface_ceiling
                    .capacity()
                    .saturating_mul(std::mem::size_of::<f32>()),
            )
            .saturating_add(
                self.offsets
                    .capacity()
                    .saturating_mul(std::mem::size_of::<u32>()),
            )
            .saturating_add(
                self.pairs
                    .capacity()
                    .saturating_mul(std::mem::size_of::<[f32; 2]>()),
            )
    }
    fn column(&self, index: usize) -> &[[f32; 2]] {
        &self.pairs[self.offsets[index] as usize..self.offsets[index + 1] as usize]
    }
    fn major_floor(
        &self,
        meta: &Metadata,
        batches: &BTreeMap<[i32; 3], String>,
        index: usize,
        xz: [f32; 2],
        upper_surface: f32,
        layer: MapLayer,
    ) -> Option<[f32; 2]> {
        chamber_floor(self.column(index), upper_surface, |p| {
            [p[0] + 1.0, (p[0] + p[1]) * 0.5, p[1] - 1.0]
                .iter()
                .any(|y| {
                    batches
                        .get(&batch_at(meta, [xz[0], *y, xz[1]]))
                        .and_then(|name| meta.cave_layer(name))
                        == Some(layer)
                })
        })
    }
    /// A cut inside the selected air space excludes both the ceiling's underside
    /// and its upward-facing rock surface. Open cave entrances have no ceiling.
    pub fn floor_cut(&self, index: usize, floor: f32) -> f32 {
        if !floor.is_finite() {
            return f32::NAN;
        }
        self.column(index)
            .iter()
            .filter(|p| (p[0] - floor).abs() < 0.5)
            .max_by(|a, b| (a[1] - a[0]).total_cmp(&(b[1] - b[0])))
            .map(|p| (p[0] + p[1]) * 0.5)
            .unwrap_or(floor + 8.0)
    }
    pub fn load() -> Self {
        let offsets = assets::bytes("cave-interval-offsets.bin");
        if offsets.is_empty() {
            return Self::default();
        }
        Self::from_files(
            offsets,
            assets::bytes("cave-intervals.bin"),
            assets::bytes("small-cave-groups.bin"),
            assets::bytes("small-cave-surface-groups.bin"),
            assets::bytes("depth-surface.bin"),
            assets::bytes("small-cave-surface-ceilings.bin"),
            offsets.len() / 4 - 1,
        )
        .expect("Valid imported cave intervals")
    }
    pub fn load_from(root: &Path, meta: &Metadata) -> Result<Self, String> {
        let pixels = profile_pixels(meta)?;
        let mut files = Vec::new();
        for (name, max) in [
            ("cave-interval-offsets.bin", (pixels + 1) * 4),
            ("cave-intervals.bin", 512 * 1024 * 1024),
            ("small-cave-groups.bin", 64 * 1024 * 1024),
            ("small-cave-surface-groups.bin", pixels),
            ("depth-surface.bin", pixels * 4),
            ("small-cave-surface-ceilings.bin", pixels * 4),
        ] {
            let path = root.join(name);
            let size = std::fs::metadata(&path)
                .map_err(|e| format!("Profile cave file {name}: {e}"))?
                .len();
            if size > max as u64 {
                return Err(format!("Profile cave file {name} exceeds its size budget"));
            }
            files.push(std::fs::read(path).map_err(|e| e.to_string())?);
        }
        Self::from_files(
            &files[0], &files[1], &files[2], &files[3], &files[4], &files[5], pixels,
        )
    }
    fn from_files(
        offsets: &[u8],
        pairs: &[u8],
        groups: &[u8],
        surface_groups: &[u8],
        floor: &[u8],
        ceiling: &[u8],
        pixels: usize,
    ) -> Result<Self, String> {
        if offsets.len() != (pixels + 1) * 4
            || !pairs.len().is_multiple_of(8)
            || groups.len() != pairs.len() / 8
            || surface_groups.len() != pixels
            || floor.len() != pixels * 4
            || ceiling.len() != pixels * 4
        {
            return Err("Profile cave array dimensions do not match".into());
        }
        let offsets: Vec<u32> = offsets
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| u32::from_le_bytes(*b))
            .collect();
        let pairs: Vec<[f32; 2]> = pairs
            .as_chunks::<8>()
            .0
            .iter()
            .map(|p| {
                [
                    f32::from_le_bytes(p[..4].try_into().unwrap()),
                    f32::from_le_bytes(p[4..].try_into().unwrap()),
                ]
            })
            .collect();
        if offsets.first() != Some(&0)
            || offsets.last().copied() != Some(pairs.len() as u32)
            || offsets.windows(2).any(|p| p[0] > p[1])
            || pairs
                .iter()
                .any(|p| !p[0].is_finite() || !p[1].is_finite() || p[0] > p[1])
        {
            return Err("Invalid profile cave offsets or interval pairs".into());
        }
        if groups
            .iter()
            .chain(surface_groups)
            .any(|g| *g as usize > MAX_SMALL_CAVE_GROUPS)
        {
            return Err("Invalid profile small cave group".into());
        }
        let decode = |b: &[u8]| {
            b.as_chunks::<4>()
                .0
                .iter()
                .map(|p| f32::from_le_bytes(*p))
                .collect::<Vec<_>>()
        };
        let surface_floor = decode(floor);
        let surface_ceiling = decode(ceiling);
        if surface_floor
            .iter()
            .chain(&surface_ceiling)
            .any(|v| v.is_infinite())
            || surface_groups.iter().enumerate().any(|(i, g)| {
                *g != 0
                    && (!surface_floor[i].is_finite()
                        || !surface_ceiling[i].is_finite()
                        || surface_floor[i] > surface_ceiling[i])
            })
        {
            return Err("Invalid profile shallow cave floor or ceiling".into());
        }
        Ok(Self {
            offsets,
            pairs,
            small_groups: groups.to_vec(),
            surface_groups: surface_groups.to_vec(),
            surface_floor,
            surface_ceiling,
        })
    }
    /// Mesh clipping uses a small tolerance for the optimized viewer's displaced vertices.
    pub fn near_floor_contains(
        &self,
        meta: &Metadata,
        p: [f32; 3],
        floor: f32,
        tolerance: f32,
    ) -> bool {
        let Some(i) = map_index(meta, p[0], p[2]) else {
            return false;
        };
        self.pairs[self.offsets[i] as usize..self.offsets[i + 1] as usize]
            .iter()
            .filter(|v| (v[0] - floor).abs() < 35.0)
            .min_by(|a, b| (a[0] - floor).abs().total_cmp(&(b[0] - floor).abs()))
            .is_some_and(|v| p[1] >= v[0] - tolerance && p[1] <= v[1] + tolerance)
    }
    pub fn slice_contains(
        &self,
        meta: &Metadata,
        p: [f32; 3],
        height: f32,
        tolerance: f32,
    ) -> bool {
        let Some(i) = map_index(meta, p[0], p[2]) else {
            return false;
        };
        self.pairs[self.offsets[i] as usize..self.offsets[i + 1] as usize]
            .iter()
            .any(|v| {
                v[0] <= height
                    && v[1] >= height
                    && p[1] >= v[0] - tolerance
                    && p[1] <= v[1] + tolerance
            })
    }
    pub fn small_contains_mesh(
        &self,
        meta: &Metadata,
        p: [f32; 3],
        group: usize,
        tolerance: f32,
    ) -> bool {
        let Some(i) = map_index(meta, p[0], p[2]) else {
            return false;
        };
        let range = self.offsets[i] as usize..self.offsets[i + 1] as usize;
        let groups = &self.small_groups;
        if groups[range.clone()]
            .iter()
            .zip(&self.pairs[range])
            .any(|(g, v)| {
                *g as usize == group + 1 && p[1] >= v[0] - tolerance && p[1] <= v[1] + tolerance
            })
        {
            return true;
        }
        if self.surface_groups[i] as usize != group + 1 {
            return false;
        }
        let f = &self.surface_floor;
        let c = &self.surface_ceiling;
        let floor = f[i];
        let ceiling = c[i];
        p[1] >= floor - tolerance && p[1] <= ceiling + tolerance
    }
    /// Find an open interval near a selected cave floor, avoiding camera starts in its roof.
    pub fn interior_near(&self, meta: &Metadata, position: [f32; 3]) -> Option<([f32; 3], f32)> {
        let i = map_index(meta, position[0], position[2])?;
        self.pairs[self.offsets[i] as usize..self.offsets[i + 1] as usize]
            .iter()
            .filter(|p| (p[0] - position[1]).abs() < 35.0 && p[1] - p[0] > 12.0)
            .min_by(|a, b| {
                (a[0] - position[1])
                    .abs()
                    .total_cmp(&(b[0] - position[1]).abs())
            })
            .map(|p| ([position[0], (p[0] + p[1]) * 0.5, position[2]], p[1] - p[0]))
    }
    /// Camera occupancy includes enclosed intervals and the separately stored shallow cave ceilings.
    /// Strict vertical bounds avoid treating solid floor/roof voxels as open cave space.
    pub fn encloses(&self, meta: &Metadata, position: [f32; 3]) -> bool {
        let Some(i) = map_index(meta, position[0], position[2]) else {
            return false;
        };
        if self.pairs[self.offsets[i] as usize..self.offsets[i + 1] as usize]
            .iter()
            .any(|p| position[1] > p[0] + 1.0 && position[1] < p[1] - 1.0)
        {
            return true;
        }
        let groups = &self.surface_groups;
        if groups[i] == 0 {
            return false;
        }
        let floor = &self.surface_floor;
        let ceilings = &self.surface_ceiling;
        let floor = floor[i];
        let ceiling = ceilings[i];
        position[1] > floor + 1.0 && position[1] < ceiling - 1.0
    }
    pub fn contains(&self, meta: &Metadata, position: [f32; 3], height: f32) -> bool {
        map_index(meta, position[0], position[2]).is_some_and(|i| {
            self.pairs[self.offsets[i] as usize..self.offsets[i + 1] as usize]
                .iter()
                .any(|p| {
                    p[0] <= height
                        && p[1] >= height
                        && position[1] >= p[0] - 2.0
                        && position[1] <= p[1] + 2.0
                })
        })
    }
    pub fn view(
        &self,
        ctx: &egui::Context,
        meta: &Metadata,
        batches: &BTreeMap<[i32; 3], String>,
        height: f32,
    ) -> MapView {
        let mut names: Vec<String> = batches
            .values()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        names.push("Cave".into());
        let mut heights = vec![f32::NAN; meta.width * meta.height];
        let mut regions = vec![REGION_NONE; heights.len()];
        for z in 0..meta.height {
            for x in 0..meta.width {
                let j = z * meta.width + x;
                let floor = self.pairs[self.offsets[j] as usize..self.offsets[j + 1] as usize]
                    .iter()
                    .find(|p| p[0] <= height && p[1] >= height)
                    .map(|p| p[0]);
                if let Some(floor) = floor {
                    let world = [
                        meta.origin[0] + (x as f32 + 0.5) * (meta.world_size / meta.width as f32),
                        height,
                        meta.origin[2] + (z as f32 + 0.5) * (meta.world_size / meta.height as f32),
                    ];
                    let region = batches
                        .get(&batch_at(meta, world))
                        .and_then(|n| names.iter().position(|v| v == n))
                        .unwrap_or(names.len() - 1) as u16;
                    heights[j] = floor;
                    regions[j] = region;
                }
            }
        }
        render(ctx, meta, MapLayer::HeightSlice, names, regions, heights)
    }
}

/// Most small-cave groups any game defines (group ids are 1-based).
const MAX_SMALL_CAVE_GROUPS: usize = 15;
/// This game's small-cave group names: recorded names when present,
/// otherwise the game's own list, never another game's.
pub fn small_cave_names_for(meta: &Metadata) -> Vec<&str> {
    if !meta.small_cave_names.is_empty() {
        return meta.small_cave_names.iter().map(String::as_str).collect();
    }
    match meta.game() {
        Ok(game) => game.small_cave_names().to_vec(),
        Err(_) => Vec::new(),
    }
}
fn small_slot_group(name: &str) -> usize {
    let n = name.to_ascii_lowercase();
    let compact = n.replace('_', "");
    for (matches, id) in [
        (
            compact.starts_with("arctickelp")
                && (compact.contains("cave") || compact.contains("seamonkeynest")),
            1,
        ),
        (compact.starts_with("twistybridgesdeep"), 2),
        (compact.starts_with("purpleventsdeep"), 3),
        (
            compact.starts_with("lilypadsdeep") || compact.starts_with("deeplilypads"),
            4,
        ),
        (compact.starts_with("crystalcave"), 5),
        (compact.starts_with("fabricatorcav"), 6),
        (
            compact.starts_with("glacialbasin")
                && (compact.contains("cave") || compact.contains("spypenguin")),
            7,
        ),
        (
            compact.starts_with("arcticspires") && compact.contains("cave"),
            8,
        ),
        (
            (compact.starts_with("eastarctic") || compact.starts_with("westarctic"))
                && compact.contains("cave"),
            9,
        ),
        (compact.starts_with("methaneicecave"), 10),
    ] {
        if matches {
            return id;
        }
    }
    if n.starts_with("deepgrandreef_") {
        return 1;
    }
    if n.starts_with("sparsereef_deep") {
        return 2;
    }
    if !n.contains("cave") && !n.contains("shelltunnel") {
        return 0;
    }
    for (prefix, group) in [
        ("safeshallows_", 3),
        ("kelp_", 4),
        ("grassyplateaus_", 5),
        ("mushroomforest_", 6),
        ("kooshzone_", 7),
        ("underwaterislands_", 8),
        ("grandreef_", 9),
        ("sparsereef_", 10),
        ("bloodkelp_", 11),
        ("mountains_island", 13),
        ("mountains_", 12),
        ("dunes_", 14),
        ("seatreaderpath_", 15),
    ] {
        if n.starts_with(prefix) {
            return group;
        }
    }
    0
}
impl CaveIntervals {
    pub fn small_view(
        &self,
        ctx: &egui::Context,
        meta: &Metadata,
        _batches: &BTreeMap<[i32; 3], String>,
        index: usize,
    ) -> MapView {
        let names = small_cave_names_for(meta);
        assert!(index < names.len());
        let groups = &self.small_groups;
        let surface_groups = &self.surface_groups;
        let surface = &self.surface_floor;
        let mut heights = vec![f32::NAN; meta.width * meta.height];
        let mut regions = vec![REGION_NONE; heights.len()];
        for i in 0..heights.len() {
            let range = self.offsets[i] as usize..self.offsets[i + 1] as usize;
            let mut clearance = -1.0;
            for (group, pair) in groups[range.clone()].iter().zip(&self.pairs[range]) {
                if *group as usize == index + 1 && pair[1] - pair[0] > clearance {
                    heights[i] = pair[0];
                    clearance = pair[1] - pair[0];
                }
            }
            if surface_groups[i] as usize == index + 1 {
                let value = surface[i];
                if !heights[i].is_finite() {
                    heights[i] = value;
                }
            }
            if heights[i].is_finite() {
                regions[i] = 0;
            }
        }
        render(
            ctx,
            meta,
            MapLayer::SmallCaves,
            vec![names[index].into()],
            regions,
            heights,
        )
    }
    pub fn contains_small(
        &self,
        meta: &Metadata,
        _batches: &BTreeMap<[i32; 3], String>,
        position: [f32; 3],
        index: usize,
        slot_tag: Option<&str>,
    ) -> bool {
        self.small_group(meta, position, slot_tag) == Some(index)
    }
    pub fn small_group(
        &self,
        meta: &Metadata,
        position: [f32; 3],
        slot_tag: Option<&str>,
    ) -> Option<usize> {
        let i = map_index(meta, position[0], position[2])?;
        if let Some(tag) = slot_tag {
            let group = small_slot_group(tag);
            if group != 0 {
                return Some(group - 1);
            }
        }
        let groups = &self.small_groups;
        let range = self.offsets[i] as usize..self.offsets[i + 1] as usize;
        for (group, pair) in groups[range.clone()].iter().zip(&self.pairs[range]) {
            if *group > 0 && position[1] >= pair[0] - 2.0 && position[1] <= pair[1] + 2.0 {
                return Some(*group as usize - 1);
            }
        }
        let group = self.surface_groups[i];
        if group == 0 {
            return None;
        }
        let floor = &self.surface_floor;
        let ceilings = &self.surface_ceiling;
        let floor = floor[i];
        let ceiling = ceilings[i];
        (position[1] >= floor - 4.0 && position[1] <= ceiling).then_some(group as usize - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires an explicitly imported local profile fixture"]
    fn local_profile_arrays_load() {
        let root = std::path::PathBuf::from(
            std::env::var_os("ATLAS_PROFILE_TEST_DATA").expect("Set ATLAS_PROFILE_TEST_DATA"),
        );
        let meta: Metadata =
            serde_json::from_slice(&std::fs::read(root.join("metadata.json")).unwrap()).unwrap();
        let biomes = std::fs::read(root.join("biomes.bin")).unwrap();
        let caves = CaveIntervals::load_from(&root, &meta).unwrap();
        let ctx = egui::Context::default();
        let views = load_profile(&ctx, &meta, &BTreeMap::new(), &caves, &biomes, &root).unwrap();
        assert_eq!(views.len(), 6);
        assert!(
            views
                .iter()
                .all(|v| v.heights.len() == meta.width * meta.height)
        );
        let slice = caves.view(&ctx, &meta, &BTreeMap::new(), -100.);
        assert_eq!(slice.heights.len(), meta.width * meta.height);
        let small = caves.small_view(&ctx, &meta, &BTreeMap::new(), 2);
        assert_eq!(small.heights.len(), meta.width * meta.height);
        let _outline = crater_outline_from(&meta, &biomes);
        eprintln!(
            "Profile grid {}x{}, {} intervals, {} surface groups",
            meta.width,
            meta.height,
            caves.pairs.len(),
            caves.surface_groups.iter().filter(|g| **g > 0).count()
        );
    }
    #[test]
    fn profile_caves_and_rasters_own_their_data_and_reject_bad_offsets() {
        let root =
            std::env::temp_dir().join(format!("atlas-map-profile-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut meta = Metadata {
            game_id: String::new(),
            layers: Vec::new(),
            layer_names: Vec::new(),
            small_cave_names: Vec::new(),
            width: 2,
            height: 2,
            world_size: 2.,
            origin: [-1., 0., -1.],
            biomes: Vec::new(),
            types: Vec::new(),
            sources: Vec::new(),
            slot_biomes: BTreeMap::new(),
            candidates: BTreeMap::new(),
        };
        meta.width = 2;
        meta.height = 2;
        meta.world_size = 2.;
        meta.origin = [-1., 0., -1.];
        meta.biomes = vec!["safeShallows".into(), "void".into()];
        let offsets: Vec<u8> = [0u32, 1, 1, 1, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        std::fs::write(root.join("cave-interval-offsets.bin"), &offsets).unwrap();
        std::fs::write(
            root.join("cave-intervals.bin"),
            [-20f32, -10.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        std::fs::write(root.join("small-cave-groups.bin"), [3]).unwrap();
        std::fs::write(root.join("small-cave-surface-groups.bin"), [0; 4]).unwrap();
        let surface: Vec<u8> = [0f32; 4].into_iter().flat_map(f32::to_le_bytes).collect();
        std::fs::write(
            root.join("small-cave-surface-ceilings.bin"),
            [f32::NAN; 4]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
        ] {
            std::fs::write(root.join(name), &surface).unwrap();
        }
        let caves = CaveIntervals::load_from(&root, &meta).unwrap();
        let p = [-0.5, -15., -0.5];
        assert!(caves.encloses(&meta, p));
        assert_eq!(caves.small_group(&meta, p, None), Some(2));
        std::fs::write(root.join("small-cave-groups.bin"), [1]).unwrap();
        assert_eq!(caves.small_group(&meta, p, None), Some(2));
        let biomes = [0u8, 1, 0, 1];
        let ctx = egui::Context::default();
        assert_eq!(
            load_profile(&ctx, &meta, &BTreeMap::new(), &caves, &biomes, &root)
                .unwrap()
                .len(),
            6
        );
        assert!(!crater_outline_from(&meta, &biomes).is_empty());
        assert!(load_profile(&ctx, &meta, &BTreeMap::new(), &caves, &[255; 4], &root).is_err());
        std::fs::write(
            root.join("cave-interval-offsets.bin"),
            [0u32, 1, 0, 1, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(CaveIntervals::load_from(&root, &meta).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn contours_are_exact_raster_cell_edges() {
        // Deterministic pseudo-random regions, including isolated
        // pixels and REGION_NONE, so junctions of every degree occur.
        let (w, h) = (37, 29);
        let mut state = 0x12345678u32;
        let regions: Vec<u16> = (0..w * h)
            .map(|i| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                if i % 97 == 0 {
                    REGION_NONE
                } else {
                    ((state >> 24) % 3) as u16
                }
            })
            .collect();
        let lines = border_segments(&regions, w, h);
        // Every differing adjacent pair contributes exactly its one
        // shared cell edge, and nothing else is emitted.
        let mut expected = BTreeSet::new();
        for y in 0..h {
            for x in 0..w {
                if x + 1 < w && regions[y * w + x + 1] != regions[y * w + x] {
                    expected.insert([[x + 1, y], [x + 1, y + 1]]);
                }
                if y + 1 < h && regions[(y + 1) * w + x] != regions[y * w + x] {
                    expected.insert([[x, y + 1], [x + 1, y + 1]]);
                }
            }
        }
        // Contiguous collinear unit edges merge into one segment,
        // so expand each merged run back to unit edges to compare
        // against the exact expected set.
        let mut actual = BTreeSet::new();
        for segment in &lines {
            let [a, b] = segment.map(|point| {
                assert_eq!(point[0].fract(), 0.0, "non-integer x in {segment:?}");
                assert_eq!(point[1].fract(), 0.0, "non-integer y in {segment:?}");
                [point[0] as usize, point[1] as usize]
            });
            assert!(
                a[0] == b[0] || a[1] == b[1],
                "not axis-aligned: {segment:?}"
            );
            let steps = a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1]));
            assert!(steps > 0, "zero-length segment: {segment:?}");
            let direction = [
                (b[0] as isize - a[0] as isize).signum(),
                (b[1] as isize - a[1] as isize).signum(),
            ];
            for step in 0..steps {
                let start = [
                    (a[0] as isize + direction[0] * step as isize) as usize,
                    (a[1] as isize + direction[1] * step as isize) as usize,
                ];
                let end = [
                    (start[0] as isize + direction[0]) as usize,
                    (start[1] as isize + direction[1]) as usize,
                ];
                assert!(
                    actual.insert([start, end]),
                    "duplicate unit edge in {segment:?}"
                );
            }
        }
        assert_eq!(actual, expected);
        // Merging must actually happen somewhere in this fixture,
        // otherwise full-map borders return to one-cell dashes.
        assert!(
            lines.iter().any(|segment| {
                (segment[1][0] - segment[0][0]).abs() + (segment[1][1] - segment[0][1]).abs() > 1.0
            }),
            "no collinear edges merged"
        );
    }
    #[test]
    fn multi_biome_junctions_meet_at_one_point() {
        let endpoints_at = |segments: &[[[f32; 2]; 2]], point: [f32; 2]| {
            segments
                .iter()
                .flatten()
                .filter(|endpoint| **endpoint == point)
                .count()
        };
        // Four biomes in four quadrants: collinear branches merge
        // into one vertical and one horizontal segment crossing at
        // the centre grid vertex.
        let four = border_segments(&[0, 1, 2, 3], 2, 2);
        assert_eq!(four.len(), 2, "{four:?}");
        assert!(four.contains(&[[1.0, 0.0], [1.0, 2.0]]));
        assert!(four.contains(&[[0.0, 1.0], [2.0, 1.0]]));
        // Three biomes at a T-junction: the horizontal run passes
        // through the junction and the vertical branch ends on it.
        let tee = border_segments(&[0, 0, 1, 2], 2, 2);
        assert_eq!(tee.len(), 2, "{tee:?}");
        assert!(tee.contains(&[[0.0, 1.0], [2.0, 1.0]]));
        assert_eq!(endpoints_at(&tee, [1.0, 1.0]), 1);
    }
    #[test]
    fn roof_and_upper_cracks_do_not_replace_the_chamber_floor() {
        let pairs = [[-900.0, -500.0], [-280.0, -190.0], [-180.0, -174.0]];
        // A larger unrelated cavern below must not steal this biome's floor.
        assert_eq!(
            chamber_floor(&pairs, -180.0, |p| p[0] > -400.0),
            Some(pairs[1])
        );
        // A raster that already contains the proper floor remains unchanged.
        assert_eq!(
            chamber_floor(&pairs, -280.0, |p| p[0] > -400.0),
            Some(pairs[1])
        );
        let cave = CaveIntervals {
            offsets: vec![0, 3],
            pairs: pairs.to_vec(),
            ..Default::default()
        };
        assert_eq!(cave.floor_cut(0, -280.0), -235.0);
        assert_eq!(cave.floor_cut(0, -180.0), -177.0);
        assert!(cave.floor_cut(0, f32::NAN).is_nan());
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn small_caves_have_distinct_authored_regions_and_vertical_membership() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let ctx = egui::Context::default();
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let batches = BTreeMap::new();
        let cave = CaveIntervals::load();
        let groups = atlas_core::assets::bytes("small-cave-groups.bin");
        assert_eq!(groups.len(), cave.pairs.len());
        assert_eq!(meta.small_cave_names()[0], "Grand Reef Deep");
        assert_eq!(meta.small_cave_names()[1], "Sparse Reef Deep");
        for index in 0..meta.small_cave_names().len() {
            let j = groups
                .iter()
                .position(|g| *g as usize == index + 1)
                .expect("Nonempty game cave family");
            let i = cave.offsets.partition_point(|offset| *offset as usize <= j) - 1;
            let position = [
                meta.origin[0] + (i % meta.width) as f32 * 4.0 + 2.0,
                cave.pairs[j][0] + 1.0,
                meta.origin[2] + (i / meta.width) as f32 * 4.0 + 2.0,
            ];
            assert!(cave.contains_small(&meta, &batches, position, index, None));
            assert!(!cave.contains_small(
                &meta,
                &batches,
                [position[0], 10000.0, position[2]],
                index,
                None
            ));
        }
        assert_eq!(small_slot_group("DeepGrandReef_Ground"), 1);
        assert_eq!(small_slot_group("SparseReef_DeepWall"), 2);
        assert_ne!(small_slot_group("SparseReef_CaveWall"), 2);
        assert_eq!(small_slot_group("LostRiver_Corridor_Ground"), 0);
        for index in [0, 1, 3] {
            let view = cave.small_view(&ctx, &meta, &batches, index);
            assert!(view.heights.iter().any(|h| h.is_finite()));
            assert_eq!(view.names, vec![meta.small_cave_names()[index].clone()]);
            assert!(!view.borders.is_empty());
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn cave_slices_preserve_overlaps_and_crater_outline() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let cave = CaveIntervals::load();
        assert_eq!(cave.offsets.len(), 1024 * 1024 + 1);
        assert_eq!(*cave.offsets.last().unwrap() as usize, cave.pairs.len());
        assert!(cave.offsets.windows(2).all(|v| v[0] <= v[1]));
        assert!(cave.offsets.windows(2).any(|v| v[1] - v[0] >= 3));
        assert!(
            cave.pairs
                .iter()
                .all(|p| p[0].is_finite() && p[1].is_finite() && p[1] - p[0] >= 2.0)
        );
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let batches: Vec<CaveBatch> =
            serde_json::from_str(atlas_core::assets::text("cave-batches.json")).unwrap();
        let batches = batches.into_iter().map(|b| (b.batch, b.biome)).collect();
        let ctx = egui::Context::default();
        for height in [-100.0, -500.0, -1200.0] {
            let view = cave.view(&ctx, &meta, &batches, height);
            assert!(view.heights.iter().filter(|h| h.is_finite()).count() > 100);
            assert!(
                view.heights
                    .iter()
                    .filter(|h| h.is_finite())
                    .all(|h| *h <= height)
            );
            assert!(!view.borders.is_empty());
        }
        assert!(!crater_outline(&meta).is_empty());
    }
    fn relief_metadata(size: usize) -> Metadata {
        serde_json::from_value(serde_json::json!({
            "width": size, "height": size, "world_size": 128.0,
            "origin": [0.0, 0.0, 0.0], "biomes": [], "types": [],
            "sources": [], "slot_biomes": {}, "candidates": {}
        }))
        .unwrap()
    }
    #[test]
    fn outer_void_does_not_flatten_crater_depth_contrast() {
        let heights = [-3000.0, -2000.0, -400.0, -200.0, -20.0];
        let regions = [0, 0, 1, 1, 1];
        let names = vec!["void".into(), "safeShallows".into()];
        assert_eq!(terrain_range(&heights, &regions, &names), [-400.0, -20.0]);
    }
    #[test]
    fn shallow_depth_and_small_depressions_keep_visible_contrast() {
        let meta = relief_metadata(128);
        let shallow = vec![-10.0; 128 * 128];
        let deeper = vec![-60.0; 128 * 128];
        let range = [-800.0, 0.0];
        assert!(
            relief_with(
                &shallow,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) - relief_with(
                &deeper,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) > 0.06
        );
        let mut pool = shallow.clone();
        pool[64 * 128 + 64] -= 10.0;
        assert!(
            relief_with(
                &shallow,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) - relief_with(
                &pool,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) > 0.03
        );
    }
    #[test]
    fn terrain_relief_separates_depth_and_depressions_without_nan_edges() {
        let meta = relief_metadata(128);
        let shallow = vec![-20.0; 128 * 128];
        let deep = vec![-400.0; 128 * 128];
        let range = [-500.0, 0.0];
        assert!(
            relief_with(
                &shallow,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) > relief_with(
                &deep,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) + 0.12
        );
        let mut pit = shallow.clone();
        pit[64 * 128 + 64] = -100.0;
        assert!(
            relief_with(
                &pit,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) < relief_with(
                &shallow,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            ) * 0.92
        );
        pit[64 * 128 + 65] = f32::NAN;
        assert!(
            relief_with(
                &pit,
                &meta,
                64,
                64,
                range,
                DepthPreset::DesktopClassic.params()
            )
            .is_finite()
        );
        assert!(
            relief_with(
                &pit,
                &meta,
                0,
                0,
                range,
                DepthPreset::DesktopClassic.params()
            )
            .is_finite()
        );
    }
    #[test]
    fn relief_uses_world_distances_at_different_resolutions() {
        let mut values = vec![];
        for size in [64, 128, 256] {
            let meta = relief_metadata(size);
            let heights: Vec<_> = (0..size * size)
                .map(|i| {
                    let x = (i % size) as f32 * 128.0 / size as f32;
                    let z = (i / size) as f32 * 128.0 / size as f32;
                    -200.0 + x * 0.4 + z * 0.2
                })
                .collect();
            values.push(relief_with(
                &heights,
                &meta,
                size / 2,
                size / 2,
                [-300.0, 0.0],
                DepthPreset::DesktopClassic.params(),
            ));
        }
        assert!((values[0] - values[1]).abs() < 0.001);
        assert!((values[1] - values[2]).abs() < 0.001);
    }
    #[test]
    fn raised_terrain_does_not_cast_a_distant_cross_shaped_halo() {
        let meta = relief_metadata(128);
        let flat = vec![-100.; 128 * 128];
        let raised: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.;
                let y = (i / 128) as f32 - 64.;
                if x * x + y * y <= 8. * 8. { 0. } else { -100. }
            })
            .collect();
        // Isolate the discontinuity guards from Desktop Classic's
        // intentional horizon occlusion, which darkens these points.
        let mut classic_without_occlusion = DepthPreset::DesktopClassic.params();
        classic_without_occlusion.occlusion_strength = 0.0;
        for (x, y) in [(96, 64), (32, 64), (64, 96), (64, 32)] {
            assert!(
                (relief_with(&raised, &meta, x, y, [-200., 0.], classic_without_occlusion)
                    - relief_with(&flat, &meta, x, y, [-200., 0.], classic_without_occlusion))
                .abs()
                    < 0.001
            );
        }
        // Across an extreme cliff there is no same-surface
        // neighbourhood, so local relief reports no contrast
        // rather than clamping to a dark halo.
        assert_eq!(
            local_height_relief(
                -100.,
                1.,
                48.,
                DepthPreset::DesktopClassic.params(),
                |_, _| { 1000. }
            ),
            0.0
        );
        assert!(
            local_height_relief(0., 1., 48., DepthPreset::DesktopClassic.params(), |x, y| x
                * 2.
                + y * 3.)
            .abs()
                < 0.00001
        );
    }
    // Optional visual fixture: render imported heights directly without building every map texture.
    #[test]
    #[ignore = "requires ATLAS_RELIEF_DATA and ATLAS_RELIEF_PREVIEW with imported game data"]
    fn terrain_relief_game_preview() {
        let (Ok(data), Ok(output)) = (
            std::env::var("ATLAS_RELIEF_DATA"),
            std::env::var("ATLAS_RELIEF_PREVIEW"),
        ) else {
            return;
        };
        let root = std::path::Path::new(&data);
        let meta: Metadata =
            serde_json::from_slice(&std::fs::read(root.join("metadata.json")).unwrap()).unwrap();
        let bytes = std::fs::read(root.join("depth-surface.bin")).unwrap();
        let heights: Vec<_> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let biomes = std::fs::read(root.join("biomes.bin")).unwrap();
        let regions: Vec<_> = biomes.iter().map(|v| *v as u16).collect();
        let range = terrain_range(&heights, &regions, &meta.biomes);
        let width = 1024;
        let mut image = format!("P6\n{width} {width}\n255\n").into_bytes();
        for z in (0..width).rev() {
            for x in 0..width {
                let xx = x * meta.width / width;
                let zz = z * meta.height / width;
                let h = heights[zz * meta.width + xx];
                let c = if h.is_finite()
                    && !void_biome(&meta.biomes[biomes[zz * meta.width + xx] as usize])
                {
                    (255.0 * relief(&heights, &meta, xx, zz, range)) as u8
                } else {
                    18
                };
                image.extend_from_slice(&[c; 3]);
            }
        }
        std::fs::write(output, image).unwrap();
    }
    #[test]
    fn depth_presets_defaults_and_custom_detection() {
        assert_eq!(DepthParams::default(), DepthPreset::DesktopClassic.params());
        assert_eq!(DepthParams::default().preset(), DepthPreset::DesktopClassic);
        assert_eq!(DepthParams::default().occlusion_radius, 200.0);
        assert_eq!(DepthParams::default().occlusion_strength, 0.20);
        for preset in [
            DepthPreset::Soft,
            DepthPreset::Detailed,
            DepthPreset::HighContrast,
            DepthPreset::FlatDepth,
            DepthPreset::NoShadows,
        ] {
            assert_eq!(
                preset.params().occlusion_radius,
                128.0,
                "{}",
                preset.label()
            );
            assert_eq!(
                preset.params().occlusion_strength,
                0.0,
                "{}",
                preset.label()
            );
        }
        assert_ne!(DepthPreset::DesktopNew.params(), DepthParams::default());
        for preset in DepthPreset::ALL {
            assert_eq!(preset.params().preset(), preset, "{}", preset.label());
        }
        let mut custom = DepthPreset::NoShadows.params();
        custom.ambient_fill += 0.01;
        assert_eq!(custom.preset(), DepthPreset::Custom);
        let reference = DepthPreset::Reference.params();
        assert!(reference.neutral);
        // Pin Desktop New literally so later Reference or
        // Desktop Classic retunes do not silently change it.
        let mut expected = DepthPreset::DesktopClassic.params();
        expected.relief_strength = 0.85;
        expected.ambient_fill = 0.84;
        expected.light_height = 0.90;
        expected.broad_radius = 16.0;
        expected.fine_weight = 0.5;
        expected.broad_weight = 0.5;
        expected.local_radius = 48.0;
        expected.local_strength = 1.1;
        expected.local_min = -0.22;
        expected.local_max = 0.17;
        expected.occlusion_radius = 80.0;
        expected.occlusion_strength = 0.14;
        expected.occlusion_power = 1.5;
        expected.depth_strength = 0.36;
        expected.depth_curve = 100.0;
        expected.depth_exponent = 1.05;
        expected.min_brightness = 0.12;
        expected.contrast = 1.08;
        expected.gamma = 1.08;
        expected.highlight_rolloff = 1.0;
        expected.black_point = 0.07;
        assert_eq!(DepthPreset::DesktopNew.params(), expected);
        assert_eq!(DepthPreset::DesktopClassic.label(), "Desktop Classic");
        assert_eq!(DepthPreset::ALL[0], DepthPreset::DesktopClassic);
        assert_eq!(DepthPreset::DesktopNew.label(), "Desktop New");
        assert_eq!(DepthPreset::ALL[1], DepthPreset::DesktopNew);
        // The reference is smooth tonal shading. Any contour
        // strength reads as drawn elevation lines on smooth
        // slopes, so the preset keeps contour shading off.
        assert_eq!(reference.contour_strength, 0.0);
        assert!(reference.edge_strength > 0.0);
        assert!(reference.occlusion_strength > 0.0);
        // Pin the softened shadow terms Maddy approved from the
        // real-map screenshot, so a later retune cannot silently
        // restore the harder enclosed-floor blacks.
        assert_eq!(reference.local_strength, 1.02);
        assert_eq!(reference.local_min, -0.25);
        assert_eq!(reference.occlusion_strength, 0.20);
        assert_eq!(reference.edge_strength, 0.060);
        let round_trip: DepthParams =
            serde_json::from_str(&serde_json::to_string(&reference).unwrap()).unwrap();
        assert_eq!(round_trip, reference);
        // A partial saved object keeps the legacy fill for missing
        // fields instead of silently becoming another preset, while a
        // complete saved Desktop Classic or custom value round-trips
        // unchanged.
        let partial: DepthParams = serde_json::from_str(r#"{"ambient_fill":0.5}"#).unwrap();
        assert_eq!(partial.ambient_fill, 0.5);
        assert_eq!(
            partial.relief_strength,
            DepthPreset::DesktopClassic.params().relief_strength
        );
        assert_ne!(partial, DepthParams::default());
        let saved_classic: DepthParams = serde_json::from_str(
            &serde_json::to_string(&DepthPreset::DesktopClassic.params()).unwrap(),
        )
        .unwrap();
        assert_eq!(saved_classic, DepthPreset::DesktopClassic.params());
        assert_eq!(saved_classic.preset(), DepthPreset::DesktopClassic);
    }
    #[test]
    fn biome_shading_blends_toward_neutral_grey() {
        // 100% is the original tint exactly, 0% is neutral grey at
        // the same relief value, and out-of-range or non-finite
        // stored values sanitize instead of breaking the render.
        assert_eq!(biome_shaded_channel(200.0, 0.5, 1.0), 200.0);
        assert_eq!(biome_shaded_channel(200.0, 0.5, 0.0), 127.5);
        assert_eq!(biome_shaded_channel(200.0, 0.5, 0.5), 163.75);
        assert_eq!(sanitize_biome_shading(-1.0), 0.0);
        assert_eq!(sanitize_biome_shading(2.0), 1.0);
        assert_eq!(sanitize_biome_shading(f32::NAN), 1.0);
        let colour = depth_colour(
            -100.0,
            0.5,
            [255.0, 0.0, 0.0],
            DepthParams::default(),
            false,
            0.0,
        );
        assert_eq!(colour.r(), colour.g());
        assert_eq!(colour.g(), colour.b());
    }
    #[test]
    fn colour_depth_ramp_stops_blend_and_void() {
        let params = DepthPreset::ColourDepth.params();
        assert_eq!(params.preset(), DepthPreset::ColourDepth);
        assert!(params.depth_colouring && params.depth_legend);
        assert!(!params.depth_tone, "ramp carries absolute depth");
        assert_eq!(params.depth_colour_min_y, -1500.0);
        assert_eq!(params.depth_colour_max_y, 150.0);
        assert_eq!(params.contour_interval, 50.0);
        assert!(params.contour_strength > 0.0);
        // Authored stops reproduce exactly at default endpoints,
        // including the chosen +65 yellow-olive and 0 cyan/mint.
        for (y, rgb) in [
            (150.0, [239, 59, 17]),
            (130.0, [239, 59, 17]),
            (65.0, [184, 191, 38]),
            (0.0, [52, 214, 190]),
            (-60.0, [3, 195, 248]),
            (-250.0, [2, 95, 182]),
            (-500.0, [4, 23, 141]),
            (-650.0, [8, 3, 128]),
            (-1000.0, [100, 3, 127]),
            (-1200.0, [126, 3, 123]),
            (-1500.0, [84, 4, 125]),
        ] {
            assert_eq!(
                depth_colour_ramp(y, params),
                rgb.map(|v| v as f32),
                "stop {y}"
            );
        }
        // Above/below the range clamps to the endpoint colours.
        assert_eq!(depth_colour_ramp(400.0, params), [239.0, 59.0, 17.0]);
        assert_eq!(depth_colour_ramp(-2000.0, params), [84.0, 4.0, 125.0]);
        // Custom endpoints remap stops proportionally: the midpoint
        // of a 0..-1000 ramp is the authored midpoint colour.
        let mut custom = params;
        custom.depth_colour_max_y = 0.0;
        custom.depth_colour_min_y = -1000.0;
        assert_eq!(
            depth_colour_ramp(-500.0, custom),
            depth_colour_ramp(150.0 - 825.0, params)
        );
        let legend = depth_colour_legend_stops(custom);
        assert_eq!(legend.first().unwrap().0, 0.0);
        assert_eq!(legend.last().unwrap().0, -1000.0);
        assert!(depth_legend_active(params));
        let mut no_legend = params;
        no_legend.depth_legend = false;
        assert!(!depth_legend_active(no_legend));
        // colour = ramp(h) x shade with Biome Map off or Biome
        // Shading at 0%; 100% is the full biome tint.
        let pigment = [255.0, 0.0, 0.0];
        let pure = depth_colour(-60.0, 0.5, pigment, params, true, 1.0);
        assert_eq!(pure, Color32::from_rgb(1, 97, 124));
        assert_eq!(depth_colour(-60.0, 0.5, pigment, params, false, 0.0), pure);
        let full = depth_colour(-60.0, 0.5, pigment, params, false, 1.0);
        let tint = |v: f32| pigment_channel(v, 0.5, params).clamp(0.0, 255.0) as u8;
        assert_eq!(full, Color32::from_rgb(tint(255.0), tint(0.0), tint(0.0)));
        let half = depth_colour(-60.0, 0.5, pigment, params, false, 0.5);
        assert!(half.r() > pure.r() && half.r() < full.r());
        // Raster: void cells are flat void colour, subject cells
        // are ramp-shaded, in both Biome Map states. Biome
        // Shading is shared state; this test only checks the
        // void/subject distinction, not the blend amount.
        let meta = relief_metadata(4);
        let names = vec!["safeShallows".into(), "void".into()];
        let regions = vec![0u16, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1];
        let heights = vec![-60.0; 16];
        for biome_map in [false, true] {
            let pixels = depth_pixels(&meta, &heights, &regions, &names, params, biome_map);
            // North-first output: raster (1, 3) void is pixel 1.
            assert_eq!(
                pixels[1],
                Color32::from_rgb(0, 0, 127),
                "biome_map={biome_map}"
            );
            assert_ne!(pixels[0], Color32::from_rgb(0, 0, 127));
            assert_ne!(pixels[0], Color32::from_rgb(6, 21, 33));
        }
        // Older saved objects without the new fields fill colour
        // off and keep matching their preset.
        let partial: DepthParams = serde_json::from_str(r#"{"ambient_fill":0.63}"#).unwrap();
        assert!(!partial.depth_colouring);
        assert_eq!(partial.depth_colour_min_y, -1500.0);
        assert_eq!(partial.depth_colour_max_y, 150.0);
    }
    #[test]
    fn colour_depth_and_biome_map_are_mutually_exclusive_and_restore_previous() {
        // Guardrail: every surface drives this one state, so
        // enabling either toggle disables the other, enabling
        // Colour Depth applies its preset, and disabling Colour
        // Depth or enabling Biome Map restores the previous
        // parameters, never a forced Desktop Classic.
        let reference = DepthPreset::Reference.params();
        let mut custom = DepthPreset::Soft.params();
        custom.ambient_fill += 0.01;
        let mut state = ColourDepthState::new(true, custom, DepthParams::default());
        state.set_colour_depth(true);
        assert!(state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.params, DepthPreset::ColourDepth.params());
        assert_eq!(state.previous, custom);
        // Disabling restores the custom previous parameters and
        // leaves Biome Map off; the previous value is preserved
        // across the next cycle.
        state.set_colour_depth(false);
        assert!(!state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.params, custom);
        assert_eq!(state.previous, custom);
        state.set_colour_depth(true);
        state.set_biome_map(true);
        assert!(state.biome_map);
        assert!(!state.colour_depth());
        assert_eq!(state.params, custom);
        // Disabling Biome Map alone changes no parameters.
        state.set_biome_map(false);
        assert_eq!(state.params, custom);
        // A non-colour preset applied in Debug while Colour Depth
        // is on is kept, Biome Map stays off, and it becomes the
        // previous parameters for the next cycle.
        state.set_colour_depth(true);
        state.apply_params(reference);
        assert!(!state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.params, reference);
        assert_eq!(state.previous, reference);
        state.set_colour_depth(true);
        state.set_colour_depth(false);
        assert_eq!(state.params, reference);
        // Colour tweaks applied in Debug while Colour Depth is on
        // keep it on and preserve the previous parameters; turning
        // Colour Depth off then restores them.
        state.set_colour_depth(true);
        let mut tweaked = DepthPreset::ColourDepth.params();
        tweaked.depth_colour_min_y = -1000.0;
        state.apply_params(tweaked);
        assert!(state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.params, tweaked);
        assert_eq!(state.previous, reference);
        state.set_colour_depth(false);
        assert_eq!(state.params, reference);
        // A custom colour value applied in Debug from a non-colour
        // state turns Colour Depth on and remembers what it
        // replaced; unchecking Depth Colouring there keeps the
        // explicit custom value as the new previous parameters.
        state.set_biome_map(true);
        state.apply_params(tweaked);
        assert!(state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.previous, reference);
        let mut uncoloured = tweaked;
        uncoloured.depth_colouring = false;
        state.apply_params(uncoloured);
        assert!(!state.colour_depth());
        assert!(!state.biome_map);
        assert_eq!(state.params, uncoloured);
        assert_eq!(state.previous, uncoloured);
        // Loaded state can never hold both on, and a colour value
        // recorded as previous falls back to Desktop Classic, the
        // initial default only.
        let loaded = ColourDepthState::new(
            true,
            DepthPreset::ColourDepth.params(),
            DepthPreset::ColourDepth.params(),
        );
        assert!(loaded.colour_depth());
        assert!(!loaded.biome_map);
        assert_eq!(loaded.previous, DepthParams::default());
    }
    #[test]
    fn biome_map_tints_every_preset_without_changing_preset_values() {
        for preset in DepthPreset::ALL {
            let params = preset.params();
            let tinted = biome_tinted_params(params, true);
            assert!(!tinted.neutral, "{}", preset.label());
            assert!(tinted.pigment_strength >= 1.0, "{}", preset.label());
            // Only colourisation changes; depth shading and the
            // stored preset values are untouched, so preset
            // detection still recognises the original params.
            assert_eq!(tinted.relief_strength, params.relief_strength);
            assert_eq!(tinted.occlusion_strength, params.occlusion_strength);
            assert_eq!(params.preset(), preset);
            // Biome Map off preserves the preset exactly,
            // including neutral Reference and Flat Depth grey.
            assert_eq!(biome_tinted_params(params, false), params);
        }
        // Stronger custom pigment is kept; weaker is floored so
        // the explicit Biome Map toggle is clearly visible.
        let mut custom = DepthParams {
            pigment_strength: 1.6,
            ..DepthParams::default()
        };
        assert_eq!(biome_tinted_params(custom, true).pigment_strength, 1.6);
        custom.pigment_strength = 0.2;
        assert_eq!(biome_tinted_params(custom, true).pigment_strength, 1.0);

        // The raster itself: neutral Reference with Biome Map on
        // is tinted and biome regions differ, while Biome Map
        // off is the same grey depth shading as before.
        let meta = relief_metadata(128);
        let heights = vec![-100.0; 128 * 128];
        let regions: Vec<u16> = (0..128 * 128)
            .map(|i| if i % 128 < 64 { 0 } else { 1 })
            .collect();
        let names = vec!["safeShallows".to_string(), "kelpForest".to_string()];
        let reference = DepthPreset::Reference.params();
        let tinted = depth_pixels(&meta, &heights, &regions, &names, reference, true);
        let grey = depth_pixels(&meta, &heights, &regions, &names, reference, false);
        let left = tinted[64 * 128 + 32];
        let right = tinted[64 * 128 + 96];
        assert_ne!(left, right, "biome regions should tint differently");
        assert!(
            left.r() != left.g() || left.g() != left.b(),
            "Reference with Biome Map on should not be grey: {left:?}"
        );
        let grey_pixel = grey[64 * 128 + 32];
        assert_eq!(grey_pixel.r(), grey_pixel.g());
        assert_eq!(grey_pixel.g(), grey_pixel.b());
    }
    #[test]
    fn highlight_rolloff_compresses_plateau_not_local_contrast() {
        let meta = relief_metadata(128);
        let flat = vec![-50.0; 128 * 128];
        let mut plain = DepthPreset::Reference.params();
        plain.highlight_rolloff = 0.0;
        let mut rolled = plain;
        rolled.highlight_rolloff = 1.25;
        let plain_value = relief_with(&flat, &meta, 64, 64, [-600.0, 100.0], plain);
        let rolled_value = relief_with(&flat, &meta, 64, 64, [-600.0, 100.0], rolled);
        assert!(
            rolled_value < plain_value - 0.03,
            "rolloff should pull the shallow plateau down: {plain_value} -> {rolled_value}"
        );
        // Local relief is added after the knee, so a raised patch
        // still separates from its surroundings instead of being
        // flattened into the plateau.
        let raised: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.0;
                let y = (i / 128) as f32 - 64.0;
                if x * x + y * y <= 8.0 * 8.0 {
                    -20.0
                } else {
                    -50.0
                }
            })
            .collect();
        let patch = relief_with(&raised, &meta, 64, 64, [-600.0, 100.0], rolled);
        assert!(
            patch > rolled_value + 0.02,
            "local contrast flattened by rolloff: patch {patch}, flat {rolled_value}"
        );
        // Open deep terrain sits only just above the knee in
        // the occlusion-led preset, so the rolloff barely
        // touches it compared with the shallow plateau.
        let deep = vec![-500.0; 128 * 128];
        let deep_plain = relief_with(&deep, &meta, 64, 64, [-600.0, 100.0], plain);
        let deep_rolled = relief_with(&deep, &meta, 64, 64, [-600.0, 100.0], rolled);
        assert!(
            deep_plain - deep_rolled < 0.01,
            "deep rolloff too strong: {deep_plain} -> {deep_rolled}"
        );
    }
    #[test]
    fn horizon_occlusion_darkens_enclosed_floor_not_open_terrain() {
        let meta = relief_metadata(256);
        // A flat floor at -400 m. In the enclosed version a ring
        // 60 m out rises to -100 m, like a trench wall or the
        // terrain around the Underwater Islands seabed; the centre
        // height and depth tone are identical either way.
        let open = vec![-400.0; 256 * 256];
        let enclosed: Vec<_> = (0..256 * 256)
            .map(|i| {
                let x = (i % 256) as f32 - 128.0;
                let y = (i / 256) as f32 - 128.0;
                if x * x + y * y >= 60.0 * 60.0 {
                    -100.0
                } else {
                    -400.0
                }
            })
            .collect();
        let mut params = DepthParams {
            local_relief: false,
            occlusion_radius: 128.0,
            occlusion_strength: 0.6,
            ..DepthParams::default()
        };
        let open_value = relief_with(&open, &meta, 128, 128, [-700.0, 0.0], params);
        let enclosed_value = relief_with(&enclosed, &meta, 128, 128, [-700.0, 0.0], params);
        assert!(
            enclosed_value < open_value - 0.15,
            "enclosed floor should darken: open {open_value}, enclosed {enclosed_value}"
        );
        // Strength zero is the old shading exactly, so every other
        // preset and saved setting is unchanged.
        params.occlusion_strength = 0.0;
        assert_eq!(
            relief_with(&enclosed, &meta, 128, 128, [-700.0, 0.0], params),
            open_value
        );
        // Out-of-range values from saved settings are clamped.
        params.occlusion_radius = 10_000.0;
        params.occlusion_strength = 99.0;
        params.occlusion_power = -1.0;
        let sanitized = params.sanitized();
        assert_eq!(sanitized.occlusion_radius, 512.0);
        assert_eq!(sanitized.occlusion_strength, 1.5);
        assert_eq!(sanitized.occlusion_power, 0.25);
    }
    #[test]
    fn cliff_offset_points_do_not_halo_the_floor() {
        let meta = relief_metadata(128);
        let flat = vec![-100.0; 128 * 128];
        let raised: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.0;
                let y = (i / 128) as f32 - 64.0;
                if x * x + y * y <= 64.0 { 0.0 } else { -100.0 }
            })
            .collect();
        // Points just outside the raised circle, at the 12 m local
        // and broad sampling distance, on four sides.
        let points = [(84, 64), (44, 64), (64, 84), (64, 44)];
        let lobe = |params: DepthParams| {
            points
                .iter()
                .map(|&(x, y)| {
                    (relief_with(&raised, &meta, x, y, [-200.0, 0.0], params)
                        - relief_with(&flat, &meta, x, y, [-200.0, 0.0], params))
                    .abs()
                })
                .sum::<f32>()
        };
        // Isolate the discontinuity guards from Desktop Classic's
        // intentional horizon occlusion, which darkens these points.
        let mut classic_without_occlusion = DepthPreset::DesktopClassic.params();
        classic_without_occlusion.occlusion_strength = 0.0;
        let default = lobe(classic_without_occlusion);
        let mut no_local = classic_without_occlusion;
        no_local.local_relief = false;
        let mut no_broad = DepthPreset::DesktopClassic.params();
        no_broad.fine_weight = 1.0;
        no_broad.broad_weight = 0.0;
        // The raised circle is a 100 m cliff. Discontinuity-aware
        // local relief excludes samples across it and the
        // edge-aware gradient uses the flat floor slope, so the
        // offset points shade like flat floor in every variant.
        // No Shadows is no longer needed to remove a lobe here.
        assert!(
            default < 0.001,
            "Desktop Classic cliff lobe should be gone: {default}"
        );
        assert!(
            lobe(no_local) < 0.001,
            "broad hillshade cliff lobe should be gone: {}",
            lobe(no_local)
        );
        assert!(
            lobe(DepthPreset::NoShadows.params()) < 0.001,
            "No Shadows cliff lobe should be gone: {}",
            lobe(DepthPreset::NoShadows.params())
        );
        assert!(no_broad.local_relief);
    }
    #[test]
    fn desktop_new_keeps_island_halo_bounded_without_reference_tone() {
        // Floating island over deep seabed, as in the Reference
        // test. The halo is the seabed ring beside the rim
        // shading far from far seabed at the same height. The
        // discontinuity guards remove Desktop Classic's old
        // saturated hillshade band entirely; Desktop Classic,
        // Desktop New and Reference retain only bounded
        // enclosed-seabed darkening from local relief and horizon
        // occlusion.
        let meta = relief_metadata(128);
        let island: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.0;
                let y = (i / 128) as f32 - 64.0;
                if x * x + y * y <= 28.0 * 28.0 {
                    -125.0
                } else {
                    -385.0
                }
            })
            .collect();
        let ring_deviation = |params: DepthParams| {
            let far = relief_with(&island, &meta, 16, 64, [-600.0, 100.0], params);
            (0..128)
                .flat_map(|y| (0..128).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    let distance = ((x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2)).sqrt();
                    (29.0..=45.0).contains(&distance)
                })
                .map(|(x, y)| {
                    (relief_with(&island, &meta, x, y, [-600.0, 100.0], params) - far).abs()
                })
                .fold(0.0f32, f32::max)
        };
        let default = ring_deviation(DepthPreset::DesktopClassic.params());
        let desktop_new = ring_deviation(DepthPreset::DesktopNew.params());
        let reference = ring_deviation(DepthPreset::Reference.params());
        assert!(
            default < 0.08 && desktop_new < 0.065 && reference < 0.07 && desktop_new <= reference,
            "halo deviation default {default}, desktop new {desktop_new}, reference {reference}"
        );
        // Relative depth separates the island top from the
        // seabed around it even though both are far below the
        // centre shallows in absolute terms.
        let new = DepthPreset::DesktopNew.params();
        let island_top = relief_with(&island, &meta, 64, 64, [-600.0, 100.0], new);
        let far_seabed = relief_with(&island, &meta, 16, 64, [-600.0, 100.0], new);
        assert!(
            island_top > far_seabed + 0.08,
            "island top {island_top} should separate from seabed {far_seabed}"
        );
        // Flat terrain still darkens with depth, far from
        // Reference's near-flat shallow plateau, and the shallow
        // plateau itself no longer sits near white.
        let flat_at = |params: DepthParams, height: f32| {
            relief_with(
                &vec![height; 128 * 128],
                &meta,
                64,
                64,
                [-600.0, 100.0],
                params,
            )
        };
        assert!(flat_at(new, 0.0) > flat_at(new, -250.0) + 0.1);
        assert!(
            flat_at(new, -30.0) < 0.85,
            "shallow plateau still near white: {}",
            flat_at(new, -30.0)
        );
        assert!(
            flat_at(new, -250.0) < flat_at(DepthPreset::Reference.params(), -250.0) - 0.05,
            "desktop new imported reference tone"
        );
        assert!(!new.neutral && new.pigment_strength == 1.0);
    }
    #[test]
    fn narrow_steep_features_do_not_halo_the_floor_around_them() {
        // Below Zero's surface is dense with narrow steep-sided
        // features (spires, icebergs, pillars) far narrower
        // than Desktop New's 48 m local-relief radius. The ring
        // mean and the central-difference gradient both sampled
        // across them, darkening flat floor into a halo ring
        // around every feature. The median-capped surroundings
        // and edge-aware gradient must keep the floor close to
        // flat-floor shading while the feature top stays bright
        // and genuinely enclosed floor still darkens.
        let meta = relief_metadata(128);
        let new = DepthPreset::DesktopNew.params();
        let spire: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.0;
                let y = (i / 128) as f32 - 64.0;
                if x * x + y * y <= 16.0 * 16.0 {
                    -70.0
                } else {
                    -150.0
                }
            })
            .collect();
        let flat = vec![-150.0; 128 * 128];
        let mut deviations = Vec::new();
        for y in 0..128 {
            for x in 0..128 {
                let distance = ((x as f32 - 64.0).powi(2) + (y as f32 - 64.0).powi(2)).sqrt();
                if (18.0..=60.0).contains(&distance) {
                    deviations.push(
                        (relief_with(&spire, &meta, x, y, [-400.0, 50.0], new)
                            - relief_with(&flat, &meta, x, y, [-400.0, 50.0], new))
                        .abs(),
                    );
                }
            }
        }
        deviations.sort_unstable_by(f32::total_cmp);
        let mean = deviations.iter().sum::<f32>() / deviations.len() as f32;
        let p95 = deviations[deviations.len() * 95 / 100];
        assert!(
            mean < 0.02 && p95 < 0.07,
            "spire halo mean {mean}, p95 {p95}"
        );
        let top = relief_with(&spire, &meta, 64, 64, [-400.0, 50.0], new);
        let floor = relief_with(&flat, &meta, 64, 64, [-400.0, 50.0], new);
        assert!(top > floor + 0.15, "spire top {top}, floor {floor}");

        // Enclosed channel floor: walls on both sides within
        // the local radius, so the median ring height is high
        // and the darkening must survive the cap.
        let channel: Vec<_> = (0..128 * 128)
            .map(|i| {
                if (48..80).contains(&(i % 128)) {
                    -150.0
                } else {
                    -70.0
                }
            })
            .collect();
        let enclosed = relief_with(&channel, &meta, 64, 64, [-400.0, 50.0], new);
        assert!(
            enclosed < floor - 0.05,
            "enclosed floor {enclosed}, open floor {floor}"
        );

        // Smooth slopes keep central-difference shading: a
        // gentle ramp shades monotonically with no steps.
        let ramp: Vec<_> = (0..128 * 128)
            .map(|i| -150.0 + (i % 128) as f32 * 0.3)
            .collect();
        let values: Vec<_> = (16..112)
            .step_by(8)
            .map(|x| relief_with(&ramp, &meta, x, 64, [-400.0, 50.0], new))
            .collect();
        assert!(
            values.windows(2).all(|pair| pair[1] >= pair[0] - 0.001),
            "smooth ramp not monotonic: {values:?}"
        );
    }
    #[test]
    fn reference_preset_expands_depth_range_smoothly() {
        let meta = relief_metadata(128);
        let reference = DepthPreset::Reference.params();
        // Representative surface heights, weighted like a full map:
        // most terrain is shallow to mid-depth and only a minority
        // is truly deep. The first Reference tuning passed
        // shallow/deep endpoint checks while crushing this majority
        // to near black; the next kept the deep seabed too light.
        let bands = [
            (50.0, 4),
            (0.0, 10),
            (-50.0, 18),
            (-100.0, 24),
            (-150.0, 18),
            (-200.0, 12),
            (-300.0, 8),
            (-400.0, 4),
            (-500.0, 2),
        ];
        let mut values = Vec::new();
        for (height, weight) in bands {
            let flat = vec![height; 128 * 128];
            let value = relief_with(&flat, &meta, 64, 64, [-600.0, 100.0], reference);
            values.extend(std::iter::repeat_n(value, weight));
        }
        values.sort_unstable_by(f32::total_cmp);
        let median = values[values.len() / 2];
        let light_fraction =
            values.iter().filter(|value| **value > 0.6).count() as f32 / values.len() as f32;
        // Registered reference medians are almost flat with
        // depth, so open flat terrain stays light grey even when
        // deep; the dark tail comes from enclosure, checked
        // below. These bands guard that shape: no white plateau,
        // no depth-only crush to black.
        assert!(
            (0.7..0.88).contains(&median),
            "median {median}, values {values:?}"
        );
        assert!(light_fraction > 0.8, "light fraction {light_fraction}");
        assert!(
            (0.8..0.9).contains(&values[values.len() - 1]),
            "shallow {values:?}"
        );
        assert!(values[0] > 0.7, "open deep terrain {values:?}");

        // Underwater Islands geometry: a broad floating island top
        // at -125 m over seabed at -385 m. Enclosure and broad
        // local relief, not depth alone, must separate the
        // light-grey island from dark, readable seabed, without
        // a pale rim or a black halo just outside the island.
        let island: Vec<_> = (0..128 * 128)
            .map(|i| {
                let x = (i % 128) as f32 - 64.0;
                let y = (i / 128) as f32 - 64.0;
                if x * x + y * y <= 28.0 * 28.0 {
                    -125.0
                } else {
                    -385.0
                }
            })
            .collect();
        let island_value = relief_with(&island, &meta, 64, 64, [-600.0, 100.0], reference);
        let rim_value = relief_with(&island, &meta, 89, 64, [-600.0, 100.0], reference);
        let near_seabed = relief_with(&island, &meta, 100, 64, [-600.0, 100.0], reference);
        let seabed_value = relief_with(&island, &meta, 16, 64, [-600.0, 100.0], reference);
        assert!(
            (0.75..0.90).contains(&island_value),
            "island {island_value}"
        );
        // One island alone does not enclose the far seabed, so
        // it stays light like open deep terrain in the
        // reference; the dark Underwater Islands floor is
        // enclosed on several sides. Near one island, local
        // relief and occlusion darken modestly, while the
        // median cap and edge-aware gradient stop that becoming
        // the broad black apron the halo fix removed.
        assert!(seabed_value > 0.7, "open seabed {seabed_value}");
        assert!(
            island_value > seabed_value,
            "separation island {island_value}, seabed {seabed_value}"
        );
        assert!(
            near_seabed < seabed_value - 0.025,
            "near seabed {near_seabed}, far {seabed_value}"
        );
        assert!(
            rim_value < island_value + 0.05,
            "rim {rim_value}, island {island_value}"
        );
        assert!(
            near_seabed > seabed_value - 0.1,
            "near seabed {near_seabed}, seabed {seabed_value}"
        );
        // No black shadow halo hugging the rim on any side: seabed
        // one metre outside the island shades like far seabed at
        // the same height, within directional hillshade variation.
        for (x, y) in [(93, 64), (35, 64), (64, 93), (64, 35)] {
            let halo = relief_with(&island, &meta, x, y, [-600.0, 100.0], reference);
            assert!(
                halo > seabed_value - 0.45,
                "halo at {x},{y}: {halo}, seabed {seabed_value}"
            );
        }

        // A smooth slope crossing several former 12 m contour
        // intervals must shade as a smooth tonal ramp. With
        // contour shading on, heights on each interval dipped
        // below their neighbours and read as drawn lines across
        // the mountain in the real-import close-up.
        let slope_values: Vec<_> = (-120..=-72)
            .step_by(4)
            .map(|height| {
                relief_with(
                    &vec![height as f32; 128 * 128],
                    &meta,
                    64,
                    64,
                    [-600.0, 100.0],
                    reference,
                )
            })
            .collect();
        assert!(
            slope_values.windows(2).all(|pair| pair[1] >= pair[0]),
            "smooth slope has contour dips: {slope_values:?}"
        );
        assert!(
            slope_values.windows(2).all(|pair| pair[1] - pair[0] < 0.02),
            "smooth slope steps too sharply: {slope_values:?}"
        );

        // Detail contrast must survive the retune. Directional
        // slope contrast is deliberately gentler than the
        // previous tuning, because stronger hillshade recreates
        // the dark halo beside floating-island rims; the fitted
        // preset carries most detail contrast in local relief
        // instead, and simulated mean gradient rises from 0.011
        // to 0.014 against the reference's 0.021. Opposite faces
        // of the same slope must still shade apart.
        let ramp = |sign: f32| {
            (0..128 * 128)
                .map(|i| -150.0 + sign * ((i % 128) as f32 - 64.0) * 0.8)
                .collect::<Vec<_>>()
        };
        let facing = relief_with(&ramp(1.0), &meta, 64, 64, [-600.0, 100.0], reference);
        let away = relief_with(&ramp(-1.0), &meta, 64, 64, [-600.0, 100.0], reference);
        assert!(
            (facing - away).abs() > 0.01,
            "slope contrast too flat: facing {facing}, away {away}"
        );
    }
    #[test]
    fn flat_depth_preset_is_a_visible_depth_gradient() {
        let meta = relief_metadata(128);
        let flat = DepthPreset::FlatDepth.params();
        assert!(flat.depth_tone);
        assert!(!flat.hillshade);
        assert!(!flat.local_relief);
        assert_eq!(flat.contour_strength, 0.0);
        assert_eq!(flat.edge_strength, 0.0);
        // Representative heights: shallow terrain stays light,
        // mid-depths sit in the middle, deep basins go dark, and
        // the values strictly decrease with depth rather than
        // collapsing to one white silhouette.
        let heights = [50.0, 0.0, -100.0, -250.0, -500.0];
        let values: Vec<_> = heights
            .iter()
            .map(|height| {
                relief_with(
                    &vec![*height; 128 * 128],
                    &meta,
                    64,
                    64,
                    [-600.0, 100.0],
                    flat,
                )
            })
            .collect();
        assert!(values[0] > 0.8, "shallow {values:?}");
        assert!((0.45..0.75).contains(&values[2]), "mid {values:?}");
        assert!(values[4] < 0.35, "deep {values:?}");
        assert!(
            values.windows(2).all(|pair| pair[0] > pair[1] + 0.03),
            "gradient {values:?}"
        );
        // Slope must not matter: a steep ramp at the same centre
        // height shades identically to flat ground.
        let ramp: Vec<_> = (0..128 * 128)
            .map(|i| -100.0 + (i % 128) as f32 - 64.0)
            .collect();
        let ramp_value = relief_with(&ramp, &meta, 64, 64, [-600.0, 100.0], flat);
        assert!(
            (ramp_value - values[2]).abs() < 0.001,
            "ramp {ramp_value} vs flat {}",
            values[2]
        );
    }
    #[test]
    fn depth_rerender_same_params_is_one_pass() {
        let ctx = egui::Context::default();
        let meta = relief_metadata(128);
        let mut view = render(
            &ctx,
            &meta,
            MapLayer::Surface,
            vec!["safeShallows".into()],
            vec![0; 128 * 128],
            vec![-100.0; 128 * 128],
        );
        let reference = DepthPreset::Reference.params();
        view.rerender_depth(&ctx, &meta, reference);
        let id = view.depth.id();
        let passes = depth_render_passes();
        view.rerender_depth(&ctx, &meta, reference);
        assert_eq!(view.depth.id(), id);
        assert!(depth_render_passes() >= passes);
    }
    #[test]
    fn borders_align_with_terrain_at_every_import_resolution() {
        for resolution in [1024, 2048, 4096] {
            let meta: Metadata = serde_json::from_value(serde_json::json!({
                "width": resolution, "height": resolution, "world_size": 4096.0,
                "origin": [-2048.0, 0.0, -2048.0], "biomes": [], "types": [],
                "sources": [], "slot_biomes": {}, "candidates": {}
            }))
            .unwrap();
            for (fraction, expected) in [(0.0, -2048.0), (0.25, -1024.0), (0.5, 0.0), (1.0, 2048.0)]
            {
                let point = [resolution as f32 * fraction; 2];
                assert_eq!(contour_world(&meta, point), [expected; 2]);
            }
        }
    }
    #[test]
    fn border_width_is_heavier_at_fit_and_eases_with_zoom() {
        assert_eq!(biome_border_width(0.4), BIOME_BORDER_WIDTH_FIT);
        assert_eq!(biome_border_width(1.0), BIOME_BORDER_WIDTH_FIT);
        assert_eq!(biome_border_width(f32::NAN), BIOME_BORDER_WIDTH_FIT);
        let mid = biome_border_width(2.828);
        assert!(mid < BIOME_BORDER_WIDTH_FIT && mid > BIOME_BORDER_WIDTH_CLOSE);
        assert!((biome_border_width(8.0) - BIOME_BORDER_WIDTH_CLOSE).abs() < 0.001);
        assert_eq!(biome_border_width(150.0), BIOME_BORDER_WIDTH_CLOSE);
        assert_eq!(crater_outline_width(1.0), CRATER_OUTLINE_WIDTH_FIT);
        assert_eq!(crater_outline_width(150.0), CRATER_OUTLINE_WIDTH_CLOSE);
        // The fit width is a real increase over the previous
        // constant 2.65 that read as thin dashes at full map.
        const { assert!(BIOME_BORDER_WIDTH_FIT > 2.65) };
        const { assert!(BIOME_BORDER_WIDTH_CLOSE > 2.65) };
    }
    #[test]
    fn raw_borders_follow_the_raster() {
        let mut regions = vec![REGION_NONE; 16 * 16];
        for y in 4..12 {
            for x in 4..12 {
                regions[y * 16 + x] = 0;
            }
        }
        let lines = border_segments(&regions, 16, 16);
        // The border is the exact cell-edge perimeter of the 8x8
        // block, merged into four runs on x/y = 4 and x/y = 12.
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().flatten().all(|point| {
            point.iter().all(|value| value.fract() == 0.0)
                && point.iter().all(|value| (4.0..=12.0).contains(value))
                && point.iter().any(|value| *value == 4.0 || *value == 12.0)
        }));
        assert!(border_segments(&vec![0; 256], 16, 16).is_empty());
        // No outer raster perimeter is invented at the raster edge.
        assert!(border_segments(&[0, 0, 0, 0], 2, 2).is_empty());
    }
    #[test]
    fn contours_emit_shared_region_boundaries_once() {
        let mut regions = vec![0; 16 * 16];
        for y in 0..16 {
            for x in 8..16 {
                regions[y * 16 + x] = 1;
            }
        }
        let lines = border_segments(&regions, 16, 16);
        // The shared boundary on x = 8 merges into one segment,
        // emitted once.
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], [[8.0, 0.0], [8.0, 16.0]]);
        assert!(
            lines
                .iter()
                .all(|segment| { segment[0][0] == 8.0 && segment[1][0] == 8.0 })
        );
        let mut seen = BTreeSet::new();
        for segment in &lines {
            let key = |point: [f32; 2]| [point[0] as i64, point[1] as i64];
            let (a, b) = (key(segment[0]), key(segment[1]));
            assert!(seen.insert(if a <= b { [a, b] } else { [b, a] }));
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn all_layers_load_with_valid_regions_and_geometry() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let batches: Vec<CaveBatch> =
            serde_json::from_str(atlas_core::assets::text("cave-batches.json")).unwrap();
        let batches = batches.into_iter().map(|b| (b.batch, b.biome)).collect();
        let maps = load(
            &egui::Context::default(),
            &meta,
            &batches,
            &CaveIntervals::load(),
        );
        assert_eq!(maps.len(), 6);
        for map in maps {
            assert_eq!(map.heights.len(), meta.width * meta.height);
            assert!(map.heights.iter().any(|h| h.is_finite()));
            assert!(
                map.regions
                    .iter()
                    .all(|r| *r == REGION_NONE || (*r as usize) < map.names.len())
            );
        }
    }

    #[test]
    fn trim_inside_cuts_void_biomes_for_both_games() {
        for void in ["void", "waterVoid", "tundraVoid", "arcticVoid"] {
            let mut meta = relief_metadata(2);
            meta.biomes = vec!["safeShallows".into(), void.into()];
            assert_eq!(
                trim_inside(&meta, &[0, 1, 1, 0]),
                vec![true, false, false, true],
                "{void}"
            );
        }
        // No void biome in the grid: nothing is trimmed.
        let mut meta = relief_metadata(2);
        meta.biomes = vec!["safeShallows".into()];
        assert_eq!(trim_inside(&meta, &[0, 0, 0, 0]), vec![true; 4]);
        assert!(void_biome("waterVoid") && !void_biome("voidShallows"));
    }
    #[test]
    fn depth_pixels_keep_finite_void_terrain_until_trim_mask_applies() {
        let meta = relief_metadata(4);
        let names = vec!["safeShallows".into(), "void".into()];
        let regions = vec![
            0,
            0,
            1,
            1, //
            0,
            0,
            1,
            1, //
            0,
            0,
            1,
            1, //
            0,
            0,
            REGION_NONE,
            1,
        ];
        let mut heights = vec![-100.0; 16];
        heights[14] = f32::NAN;
        // Void Exclusion is on in the default parameters: it may
        // exclude void heights from the relief range, but it must
        // not cut finite imported terrain out of the depth raster.
        // Trim Map Edge applies trim_inside as a separate mask.
        for neutral in [false, true] {
            let pixels = depth_pixels(
                &meta,
                &heights,
                &regions,
                &names,
                DepthParams::default(),
                neutral,
            );
            // Output rows are north-first, so the finite void cell
            // at raster (3, 3) is output pixel 3 and the missing
            // height at (2, 3) is output pixel 2.
            assert_ne!(pixels[3], Color32::from_rgb(6, 21, 33), "neutral={neutral}");
            assert_eq!(pixels[2], Color32::from_rgb(6, 21, 33), "neutral={neutral}");
        }
        let mut trim_meta = meta;
        trim_meta.width = 2;
        trim_meta.height = 2;
        trim_meta.biomes = names;
        assert_eq!(
            trim_inside(&trim_meta, &[0, 1, 1, 0]),
            vec![true, false, false, true]
        );
    }
}
