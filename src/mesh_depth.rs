//! Debug-only prototype: render surface depth straight from imported
//! Full Mesh geometry instead of the capped height grid.
//!
//! Design notes (see docs/MESH_DEPTH_PROTOTYPE.md):
//! - Topmost hit per x/z column from the imported detail tiles,
//!   which contain underground geometry too. Opaque topmost
//!   selection occludes cave layers wherever surface triangles
//!   exist; hits far outside the imported surface height band
//!   (surface holes, spikes) are filled from the height grid and
//!   counted in metrics, because the clustered viewing mesh is not
//!   watertight. Shading uses edge-aware smoothed heights and the
//!   height grid's relief range, so mesh and grid tones compare.
//! - Memory is bounded by an explicit budget. Triangles are binned by
//!   row strip into cache files once (streaming mesh decode, no full
//!   mesh in memory), then each strip is rasterised with a halo for
//!   relief sampling and shaded straight into a streaming PNG. No
//!   full-resolution f32 raster is ever held unless a strip happens to
//!   cover the whole map under a large budget.
//! - Heights in the sidecar are quantised to whole millimetres
//!   (i32, sentinel for no-hit/void). That is a labelled precision
//!   tradeoff: maximum error 0.5 mm, far below shading sensitivity,
//!   in exchange for half the storage of f32 and exact integer
//!   compression behaviour. Shading itself uses f32 strip buffers.

use crate::map3d::{
    geometry::TileEntry,
    seams::{BoundaryWelder, tile_coordinate},
};
use crate::maps::{self, DepthParams, DepthPreset};
use atlas_core::{Metadata, REGION_NONE};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub(crate) const RESOLUTIONS: [usize; 4] = [4096, 8192, 12288, 16384];
const NO_HIT_MM: i32 = i32::MIN;
const MAX_STRIPS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MemoryBudget {
    pub(crate) megabytes: usize,
}
impl MemoryBudget {
    pub(crate) fn bytes(self) -> usize {
        self.megabytes.saturating_mul(1024 * 1024)
    }
    /// Workers scale with budget but never exceed cores; each worker
    /// owns a row band of the current strip, so more workers than the
    /// strip can feed only adds synchronisation.
    pub(crate) fn workers(self) -> usize {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (self.megabytes / 256).clamp(1, 8).min(cores.max(1))
    }
    /// Rows per strip so strip buffers (f32 heights + shade row +
    /// bin read buffer) stay inside roughly half the budget, leaving
    /// room for mesh decode and PNG encoding. Halo rows are added on
    /// top and accounted separately in the estimate.
    pub(crate) fn strip_rows(self, resolution: usize, halo_rows: usize) -> usize {
        let bytes_per_row = resolution.saturating_mul(4 + 1 + 8).max(1);
        let usable = self.bytes() / 2;
        let rows = usable / bytes_per_row;
        let rows = rows.saturating_sub(halo_rows * 2).max(16);
        // Cap strip count so bin files and writers stay bounded; a
        // small budget therefore raises the floor rather than
        // exploding file handles. The estimate reports the result.
        rows.max(resolution.div_ceil(MAX_STRIPS)).min(resolution)
    }
    pub(crate) fn estimated_peak_bytes(
        self,
        resolution: usize,
        strip_rows: usize,
        halo_rows: usize,
    ) -> usize {
        let strip = (strip_rows + halo_rows * 2) * resolution * 4;
        let shade = resolution * 4;
        let bin_buffer = 8 * 1024 * 1024;
        let mesh_decode = 32 * 1024 * 1024;
        strip + shade + bin_buffer + mesh_decode
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Triangle {
    pub(crate) v: [[f32; 3]; 3],
}

/// Rasterise triangles top-down into `heights` rows
/// `row_start..row_start + heights.len()/resolution`, keeping the
/// topmost (largest y) hit per column. World x maps to columns from
/// `origin_x`, world z maps to rows from `origin_z` (row 0 is the
/// southern edge, matching the height grid). Returns covered pixels.
pub(crate) fn rasterize_triangles(
    triangles: &[Triangle],
    heights: &mut [f32],
    resolution: usize,
    row_start: usize,
    origin: [f32; 2],
    world_size: f32,
) -> usize {
    let pixel = world_size / resolution as f32;
    let rows = heights.len() / resolution.max(1);
    let mut covered = 0usize;
    for tri in triangles {
        let [a, b, c] = tri.v;
        if [a, b, c].iter().any(|v| v.iter().any(|n| !n.is_finite())) {
            continue;
        }
        // Barycentric denominator in x/z; vertical triangles have no
        // top-down area and cannot be the topmost surface sample.
        let denom = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
        if denom.abs() < 1e-9 {
            continue;
        }
        let min_x = a[0].min(b[0]).min(c[0]);
        let max_x = a[0].max(b[0]).max(c[0]);
        let min_z = a[2].min(b[2]).min(c[2]);
        let max_z = a[2].max(b[2]).max(c[2]);
        let col0 = (((min_x - origin[0]) / pixel).floor() as isize).max(0);
        let col1 = (((max_x - origin[0]) / pixel).floor() as isize).min(resolution as isize - 1);
        let row0 = (((min_z - origin[1]) / pixel).floor() as isize).max(row_start as isize);
        let row1 =
            (((max_z - origin[1]) / pixel).floor() as isize).min((row_start + rows) as isize - 1);
        if col0 > col1 || row0 > row1 {
            continue;
        }
        for row in row0..=row1 {
            let z = origin[1] + (row as f32 + 0.5) * pixel;
            // Scanline x interval from the three edges.
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for (p, q) in [(a, b), (b, c), (c, a)] {
                if (p[2] <= z && q[2] > z) || (q[2] <= z && p[2] > z) {
                    let t = (z - p[2]) / (q[2] - p[2]);
                    let x = p[0] + t * (q[0] - p[0]);
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            }
            if !lo.is_finite() {
                continue;
            }
            // Pixel centres sit at origin + (col + 0.5) * pixel, so
            // the centre range inside [lo, hi] starts half a pixel
            // earlier than the edge range. Omitting the half pixel
            // dropped every triangle's left-edge centres: with
            // ~1 m clustered triangles at 0.5 m pixels, much of the
            // surface fell through onto cave roofs below, which is
            // the ghosting in the first real run.
            let start = (((lo - origin[0]) / pixel - 0.5).ceil() as isize).max(col0);
            let end = (((hi - origin[0]) / pixel - 0.5).floor() as isize).min(col1);
            for col in start..=end {
                let x = origin[0] + (col as f32 + 0.5) * pixel;
                let w0 = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / denom;
                let w1 = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / denom;
                let w2 = 1.0 - w0 - w1;
                if w0 < -1e-6 || w1 < -1e-6 || w2 < -1e-6 {
                    continue;
                }
                let y = w0 * a[1] + w1 * b[1] + w2 * c[1];
                let index = (row as usize - row_start) * resolution + col as usize;
                if !heights[index].is_finite() {
                    covered += 1;
                    heights[index] = y;
                } else if y > heights[index] {
                    heights[index] = y;
                }
            }
        }
    }
    covered
}

pub(crate) fn quantize_mm(height: f32) -> i32 {
    if height.is_finite() {
        (height * 1000.0)
            .round()
            .clamp(-2_000_000_000.0, 2_000_000_000.0) as i32
    } else {
        NO_HIT_MM
    }
}
pub(crate) fn dequantize_mm(value: i32) -> f32 {
    if value == NO_HIT_MM {
        f32::NAN
    } else {
        value as f32 / 1000.0
    }
}

/// Stream one ATLAS3D1 mesh file, emitting triangles without holding
/// normals or the index buffer. Vertices are held per tile only
/// (12 bytes each, tile cap 2M in the importer index validation).
/// Detail-tile boundary vertices are welded to the viewer's
/// canonical centroids first: raw independently clustered tiles
/// crack along source-batch boundaries, the faint regular grid
/// lines in the second real run. Returns triangles emitted and
/// boundary vertices welded.
fn stream_mesh_triangles(
    path: &Path,
    welder: Option<&mut BoundaryWelder>,
    mut emit: impl FnMut(Triangle) -> Result<(), String>,
) -> Result<(usize, usize), String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader: Box<dyn Read> = if path.extension().is_some_and(|e| e == "z") {
        Box::new(flate2::read::ZlibDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut header = [0u8; 40];
    reader
        .read_exact(&mut header)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if &header[..8] != b"ATLAS3D1" {
        return Err(format!("{}: not an ATLAS3D1 mesh", path.display()));
    }
    let nv = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    let ni = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    if nv == 0 || nv > 10_000_000 || ni == 0 || ni > 36_000_000 || !ni.is_multiple_of(3) {
        return Err(format!("{}: unsupported mesh size", path.display()));
    }
    let mut vertices = vec![[0f32; 3]; nv];
    let mut chunk = vec![0u8; 24 * 8192];
    let mut done = 0usize;
    while done < nv {
        let want = (nv - done).min(8192);
        reader
            .read_exact(&mut chunk[..want * 24])
            .map_err(|e| format!("{}: {e}", path.display()))?;
        for (record, vertex) in chunk[..want * 24]
            .as_chunks::<24>()
            .0
            .iter()
            .zip(&mut vertices[done..done + want])
        {
            for axis in 0..3 {
                vertex[axis] =
                    f32::from_le_bytes(record[axis * 4..axis * 4 + 4].try_into().unwrap());
            }
        }
        done += want;
    }
    let mut welded = 0usize;
    if let Some(welder) = welder {
        welder.prepare(&vertices)?;
        welded = welder.weld(&mut vertices);
    }
    let mut triangles = 0usize;
    let mut chunk = vec![0u8; 12 * 8192];
    let mut remaining = ni * 4;
    while remaining > 0 {
        let want = remaining.min(chunk.len());
        reader
            .read_exact(&mut chunk[..want])
            .map_err(|e| format!("{}: {e}", path.display()))?;
        for face in chunk[..want].as_chunks::<12>().0 {
            let ids = std::array::from_fn::<_, 3, _>(|i| {
                u32::from_le_bytes(face[i * 4..i * 4 + 4].try_into().unwrap()) as usize
            });
            if ids.iter().any(|id| *id >= nv) {
                return Err(format!(
                    "{}: face references missing vertex",
                    path.display()
                ));
            }
            emit(Triangle {
                v: ids.map(|id| vertices[id]),
            })?;
            triangles += 1;
        }
        remaining -= want;
    }
    Ok((triangles, welded))
}

fn mesh_files(root: &Path) -> Result<Vec<(PathBuf, Option<TileEntry>)>, String> {
    let index_path = root.join("mesh3d/index.json");
    if index_path.is_file() {
        let bytes = std::fs::read(&index_path).map_err(|e| e.to_string())?;
        let index: crate::map3d::geometry::TileIndex =
            serde_json::from_slice(&bytes).map_err(|e| format!("mesh3d/index.json: {e}"))?;
        let mut files = Vec::new();
        for tile in index.tiles {
            if !Path::new(&tile.file)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return Err(format!("unsafe tile path {}", tile.file));
            }
            files.push((root.join("mesh3d").join(&tile.file), Some(tile)));
        }
        if files.is_empty() {
            return Err("mesh3d/index.json lists no tiles".into());
        }
        return Ok(files);
    }
    let terrain = root.join("mesh3d/terrain.bin");
    if terrain.is_file() {
        return Ok(vec![(terrain, None)]);
    }
    Err(format!(
        "no mesh3d/index.json or mesh3d/terrain.bin under {}",
        root.display()
    ))
}

struct Options {
    root: PathBuf,
    output: PathBuf,
    resolution: usize,
    budget: MemoryBudget,
    preset: DepthPreset,
    compare_height_grid: bool,
    crop: Option<[f32; 3]>,
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut root = None;
    let mut output = None;
    let mut resolution = 8192usize;
    let mut megabytes = 1024usize;
    let mut preset = DepthPreset::Reference;
    let mut compare = true;
    let mut crop = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--resolution" => {
                i += 1;
                resolution = args
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .ok_or("--resolution needs a number")?;
                if !RESOLUTIONS.contains(&resolution) {
                    return Err(format!(
                        "resolution must be one of {RESOLUTIONS:?}, got {resolution}"
                    ));
                }
            }
            "--memory-mb" => {
                i += 1;
                megabytes = args
                    .get(i)
                    .and_then(|v| v.parse().ok())
                    .ok_or("--memory-mb needs a number")?;
                if !(128..=4096).contains(&megabytes) {
                    return Err("memory budget must be 128 to 4096 MB".into());
                }
            }
            "--preset" => {
                i += 1;
                let name = args.get(i).ok_or("--preset needs a name")?;
                let normalized = name.replace('-', " ");
                preset = DepthPreset::ALL
                    .into_iter()
                    .find(|p| p.label().eq_ignore_ascii_case(&normalized))
                    // Compatibility alias for scripts written before
                    // the preset was renamed to Desktop Classic.
                    .or_else(|| {
                        normalized
                            .eq_ignore_ascii_case("desktop default")
                            .then_some(DepthPreset::DesktopClassic)
                    })
                    .ok_or_else(|| format!("unknown preset {name}"))?;
            }
            "--no-compare" => compare = false,
            "--crop" => {
                i += 1;
                let parts: Vec<f32> = args
                    .get(i)
                    .ok_or("--crop needs x,z,size_m")?
                    .split(',')
                    .filter_map(|v| v.parse().ok())
                    .collect();
                if parts.len() != 3 || parts[2] <= 0.0 {
                    return Err("--crop needs x,z,size_m".into());
                }
                crop = Some([parts[0], parts[1], parts[2]]);
            }
            value if root.is_none() => root = Some(PathBuf::from(value)),
            value if output.is_none() => output = Some(PathBuf::from(value)),
            value => return Err(format!("unexpected argument {value}")),
        }
        i += 1;
    }
    Ok(Options {
        root: root.ok_or("usage: --mesh-depth-prototype <map-profile-root> <output-dir> [--resolution 4096|8192|12288|16384] [--memory-mb 128..4096] [--preset reference] [--crop x,z,size_m] [--no-compare]")?,
        output: output.ok_or("missing output directory")?,
        resolution,
        budget: MemoryBudget { megabytes },
        preset,
        compare_height_grid: compare,
        crop,
    })
}

fn halo_rows(params: DepthParams, resolution: usize, world_size: f32) -> usize {
    let pixel = world_size / resolution as f32;
    let radius = params
        .fine_radius
        .max(params.broad_radius)
        .max(params.local_radius);
    (radius / pixel).ceil() as usize + 2
}

/// The imported detail tiles are a vertex-clustered viewing mesh,
/// not a watertight surface: clustering drops small triangles, so a
/// topmost-hit raster falls through surface holes onto cave roofs
/// and seabed far below (the ghost underground biomes in the first
/// real run), and occasional authored/spike geometry sits far above
/// the surface. The imported surface height grid was rasterised
/// from the original triangles, so it is the principled envelope:
/// a mesh hit is kept only inside the local grid height band,
/// expanded by this margin for clustering/grid misregistration on
/// steep slopes. Outside the band the grid height fills the pixel,
/// labelled in metrics. Floating islands survive because the grid
/// surface is itself topmost and contains the island top; the
/// seabed beneath it is far below the band and is rejected.
const SURFACE_BAND_MARGIN_M: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceSelection {
    Keep,
    FillBelow,
    FillAbove,
    KeepNoGrid,
}

struct SurfaceGrid {
    width: usize,
    height: usize,
    heights: Vec<f32>,
}
impl SurfaceGrid {
    fn load(root: &Path, meta: &Metadata) -> Option<Self> {
        let bytes = std::fs::read(root.join("depth-surface.bin")).ok()?;
        if bytes.len() != meta.width * meta.height * 4 {
            return None;
        }
        let heights = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        Some(Self {
            width: meta.width,
            height: meta.height,
            heights,
        })
    }
    /// Expected surface height and the finite 3x3 neighbourhood band
    /// at a mesh pixel. The band, not the centre alone, is what
    /// keeps steep slopes and island rims: a pixel near a cliff edge
    /// legitimately matches either side of the step.
    fn expected(&self, col: usize, row: usize, resolution: usize) -> Option<(f32, [f32; 2])> {
        let gx = (col * self.width / resolution).min(self.width - 1);
        let gy = (row * self.height / resolution).min(self.height - 1);
        let centre = self.heights[gy * self.width + gx];
        if !centre.is_finite() {
            return None;
        }
        let mut band = [centre, centre];
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let x = (gx as isize + dx).clamp(0, self.width as isize - 1) as usize;
                let y = (gy as isize + dy).clamp(0, self.height as isize - 1) as usize;
                let h = self.heights[y * self.width + x];
                if h.is_finite() {
                    band[0] = band[0].min(h);
                    band[1] = band[1].max(h);
                }
            }
        }
        Some((centre, band))
    }
}

fn select_surface_height(hit: f32, expected: Option<(f32, [f32; 2])>) -> (f32, SurfaceSelection) {
    let Some((centre, band)) = expected else {
        return (hit, SurfaceSelection::KeepNoGrid);
    };
    if hit < band[0] - SURFACE_BAND_MARGIN_M {
        (centre, SurfaceSelection::FillBelow)
    } else if hit > band[1] + SURFACE_BAND_MARGIN_M {
        (centre, SurfaceSelection::FillAbove)
    } else {
        (hit, SurfaceSelection::Keep)
    }
}

/// Deterministic uniform sampling for the relief range. The first
/// real run sampled every 97th pixel until a 65536 cap, which the
/// cap reached after roughly the southern tenth of the map, so the
/// range described one edge of the world. Hashing the pixel index
/// spreads the same budget over the whole raster without aliasing
/// against tile or strip periodicity.
fn range_sample(index: usize, stride: usize) -> bool {
    if stride <= 1 {
        return true;
    }
    let mut z = (index as u64).wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)).is_multiple_of(stride as u64)
}

/// Edge-aware smoothing of selected heights before shading. Raw
/// clustered-mesh heights carry facet noise at the clustering scale;
/// relief sampling at fixed metre radii, contour phase and edge
/// slope all amplify it into grain. Averaging neighbours within
/// about a metre, weighted down sharply when their height differs
/// by more than a few metres, removes facet grain without blurring
/// real steps: a floating island rim differs from the seabed by
/// hundreds of metres and contributes nothing across the edge.
/// No-hit centres stay no-hit and no-hit neighbours are ignored, so
/// void edges are not filled by smoothing.
const SMOOTH_HEIGHT_SIGMA_M: f32 = 4.0;

fn smooth_radius_px(pixel_metres: f32) -> usize {
    (1.0 / pixel_metres).round().clamp(1.0, 4.0) as usize
}

fn smooth_heights(
    heights: &[f32],
    width: usize,
    rows: usize,
    radius: usize,
    workers: usize,
) -> Vec<f32> {
    let mut out = heights.to_vec();
    if radius == 0 || width == 0 || rows == 0 {
        return out;
    }
    let band_rows = rows.div_ceil(workers.max(1));
    let mut bands: Vec<&mut [f32]> = out.chunks_mut(band_rows * width).collect();
    std::thread::scope(|scope| {
        for (band, chunk) in bands.iter_mut().enumerate() {
            scope.spawn(move || {
                let row_start = band * band_rows;
                for (local_row, out_row) in chunk.chunks_mut(width).enumerate() {
                    let row = row_start + local_row;
                    for (col, out) in out_row.iter_mut().enumerate() {
                        let centre = heights[row * width + col];
                        if !centre.is_finite() {
                            continue;
                        }
                        let mut sum = 0.0f32;
                        let mut weight_sum = 0.0f32;
                        for dy in -(radius as isize)..=(radius as isize) {
                            let y = row as isize + dy;
                            if y < 0 || y >= rows as isize {
                                continue;
                            }
                            for dx in -(radius as isize)..=(radius as isize) {
                                let x = col as isize + dx;
                                if x < 0 || x >= width as isize {
                                    continue;
                                }
                                let h = heights[y as usize * width + x as usize];
                                if !h.is_finite() {
                                    continue;
                                }
                                let spatial = 1.0
                                    / (1.0 + (dx * dx + dy * dy) as f32 / (radius * radius) as f32);
                                let dh = (h - centre) / SMOOTH_HEIGHT_SIGMA_M;
                                let weight = spatial / (1.0 + dh * dh);
                                sum += h * weight;
                                weight_sum += weight;
                            }
                        }
                        if weight_sum > 0.0 {
                            *out = sum / weight_sum;
                        }
                    }
                }
            });
        }
    });
    out
}

fn height_percentiles(samples: &[f32]) -> serde_json::Value {
    let mut sorted: Vec<f32> = samples.iter().copied().filter(|h| h.is_finite()).collect();
    sorted.sort_unstable_by(f32::total_cmp);
    if sorted.is_empty() {
        return serde_json::Value::Null;
    }
    let at = |percent: f32| sorted[((sorted.len() - 1) as f32 * percent / 100.0).floor() as usize];
    serde_json::json!({
        "samples": sorted.len(),
        "p1": at(1.0), "p5": at(5.0), "p50": at(50.0),
        "p95": at(95.0), "p99": at(99.0),
        "min": sorted[0], "max": sorted[sorted.len() - 1]
    })
}

fn write_png_rows(
    path: &Path,
    resolution: usize,
    mut rows: impl FnMut(usize, &mut Vec<u8>) -> Result<(), String>,
) -> Result<u64, String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(file),
        resolution as u32,
        resolution as u32,
    );
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder
        .write_header()
        .and_then(|w| w.into_stream_writer())
        .map_err(|e| e.to_string())?;
    let mut row = vec![0u8; resolution];
    // PNG row 0 is the northern edge; raster row 0 is southern.
    for out_row in 0..resolution {
        rows(resolution - 1 - out_row, &mut row)?;
        writer.write_all(&row).map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())?;
    Ok(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
}

/// Mean absolute gradient of shaded rows sampled during rendering:
/// a crude detail metric for mesh versus height-grid comparison.
#[derive(Default)]
struct DetailMetric {
    total: f64,
    count: u64,
}
impl DetailMetric {
    fn add_row(&mut self, row: &[u8]) {
        for pair in row.windows(2) {
            self.total += (pair[0] as f64 - pair[1] as f64).abs();
            self.count += 1;
        }
    }
    fn mean(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.total / self.count as f64
        }
    }
}

pub(crate) fn run(args: &[String]) -> Result<String, String> {
    let options = parse_args(args)?;
    let started = Instant::now();
    let metadata_bytes =
        std::fs::read(options.root.join("metadata.json")).map_err(|e| {
            format!(
                "cannot read {}/metadata.json: {e} (pass a map profile root, e.g. .../map-imports/full-1m)",
                options.root.display()
            )
        })?;
    let meta: Metadata =
        serde_json::from_slice(&metadata_bytes).map_err(|e| format!("metadata.json: {e}"))?;
    if meta.world_size <= 0.0 || !meta.world_size.is_finite() {
        return Err("metadata world_size is invalid".into());
    }
    let biomes = std::fs::read(options.root.join("biomes.bin")).ok();
    let surface_grid = SurfaceGrid::load(&options.root, &meta);
    let params = options.preset.params();
    let resolution = options.resolution;
    let smooth_radius = smooth_radius_px(meta.world_size / resolution as f32);
    let halo = halo_rows(params, resolution, meta.world_size) + smooth_radius;
    let strip_rows = options.budget.strip_rows(resolution, halo);
    let workers = options.budget.workers();
    let strips = resolution.div_ceil(strip_rows);
    std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
    let cache = options.output.join("mesh-depth-cache");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;

    // Phase 1: stream-decode every tile once and bin triangles by
    // strip (including halo overlap) into cache files. This is the
    // import-like pass; repeated decode per strip is avoided.
    let bin_started = Instant::now();
    let mut writers: Vec<std::io::BufWriter<std::fs::File>> = Vec::new();
    for strip in 0..strips {
        let file = std::fs::File::create(cache.join(format!("bin-{strip:03}.bin")))
            .map_err(|e| e.to_string())?;
        writers.push(std::io::BufWriter::with_capacity(256 * 1024, file));
    }
    let pixel = meta.world_size / resolution as f32;
    let mut triangles = 0usize;
    let mut binned = 0usize;
    let mut mesh_files = mesh_files(&options.root)?;
    // Neighbour locality: row-major tile order keeps each tile's
    // neighbours recent in the boundary cache. Bin record order
    // does not affect the raster, which keeps the topmost hit.
    mesh_files.sort_by(|(file_a, entry_a), (file_b, entry_b)| {
        let key = |entry: &Option<TileEntry>| {
            entry
                .as_ref()
                .and_then(|entry| tile_coordinate(&entry.key))
                .map(|[x, y, z]| (0, z, y, x))
                .unwrap_or((1, 0, 0, 0))
        };
        key(entry_a)
            .cmp(&key(entry_b))
            .then_with(|| file_a.cmp(file_b))
    });
    let mesh_tile_files = mesh_files.len();
    let seam_cache_bytes = (options.budget.bytes() / 4).min(256 * 1024 * 1024);
    let mut seam_welded_vertices = 0usize;
    let mut seam_welded_tiles = 0usize;
    for (file, entry) in mesh_files {
        let mut welder = match &entry {
            Some(entry) => BoundaryWelder::new(&options.root, entry, seam_cache_bytes)?,
            None => None,
        };
        let (_, welded) = stream_mesh_triangles(&file, welder.as_mut(), |tri| {
            triangles += 1;
            let min_z = tri.v.iter().map(|v| v[2]).fold(f32::INFINITY, f32::min);
            let max_z = tri.v.iter().map(|v| v[2]).fold(f32::NEG_INFINITY, f32::max);
            let row0 = (((min_z - meta.origin[2]) / pixel).floor() as isize)
                .saturating_sub(halo as isize)
                .max(0) as usize;
            let row1 = (((max_z - meta.origin[2]) / pixel).floor() as isize)
                .saturating_add(halo as isize)
                .min(resolution as isize - 1)
                .max(0) as usize;
            for strip in row0 / strip_rows..=row1 / strip_rows {
                let mut record = [0u8; 36];
                for (i, vertex) in tri.v.iter().enumerate() {
                    for axis in 0..3 {
                        record[(i * 3 + axis) * 4..(i * 3 + axis) * 4 + 4]
                            .copy_from_slice(&vertex[axis].to_le_bytes());
                    }
                }
                writers[strip]
                    .write_all(&record)
                    .map_err(|e| e.to_string())?;
                binned += 1;
            }
            Ok(())
        })?;
        seam_welded_vertices += welded;
        if welded > 0 {
            seam_welded_tiles += 1;
        }
    }
    for writer in &mut writers {
        writer.flush().map_err(|e| e.to_string())?;
    }
    drop(writers);
    let bin_seconds = bin_started.elapsed().as_secs_f64();
    let bin_bytes: u64 = (0..strips)
        .map(|s| {
            std::fs::metadata(cache.join(format!("bin-{s:03}.bin")))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum();

    // Phase 2: rasterise strips (parallel row bands inside a strip),
    // mask void, sample heights for the relief range, and write the
    // quantised sidecar strip by strip, zlib-compressed, sparse for
    // all-void strips.
    let raster_started = Instant::now();
    let mut samples: Vec<f32> = Vec::new();
    let sample_stride = (resolution * resolution / 65536).max(1);
    let mut covered = 0usize;
    let mut filled_below = 0usize;
    let mut filled_above = 0usize;
    let mut kept_no_grid = 0usize;
    let mut sidecar_bytes = 0u64;
    let mut strip_heights: Vec<Vec<f32>> = Vec::new();
    // Strips are kept only when the budget clearly allows; otherwise
    // shading re-reads the sidecar strip by strip in phase 3.
    let keep_in_memory = options.budget.bytes() >= resolution * resolution * 4 * 3;
    for strip in 0..strips {
        let row_start = strip * strip_rows;
        let core_rows = strip_rows.min(resolution - row_start);
        let ext_start = row_start.saturating_sub(halo);
        let ext_end = (row_start + core_rows + halo).min(resolution);
        let ext_rows = ext_end - ext_start;
        let mut heights = vec![f32::NAN; ext_rows * resolution];
        let bin =
            std::fs::read(cache.join(format!("bin-{strip:03}.bin"))).map_err(|e| e.to_string())?;
        let tris: Vec<Triangle> = bin
            .as_chunks::<36>()
            .0
            .iter()
            .map(|record| Triangle {
                v: std::array::from_fn(|i| {
                    std::array::from_fn(|axis| {
                        f32::from_le_bytes(
                            record[(i * 3 + axis) * 4..(i * 3 + axis) * 4 + 4]
                                .try_into()
                                .unwrap(),
                        )
                    })
                }),
            })
            .collect();
        // Parallel row bands, bounded by the budget's worker count.
        let band_rows = ext_rows.div_ceil(workers.max(1));
        let mut bands: Vec<&mut [f32]> = heights.chunks_mut(band_rows * resolution).collect();
        std::thread::scope(|scope| {
            for (band, chunk) in bands.iter_mut().enumerate() {
                let tris = &tris;
                let origin = [meta.origin[0], meta.origin[2]];
                let world = meta.world_size;
                scope.spawn(move || {
                    rasterize_triangles(
                        tris,
                        chunk,
                        resolution,
                        ext_start + band * band_rows,
                        origin,
                        world,
                    );
                });
            }
        });
        // Void mask and surface selection over the extended strip,
        // halo included, so relief and smoothing samples across a
        // strip boundary see the same surface as core pixels.
        // Coverage, fill counts and range samples count core rows
        // only, so strips never double-count.
        let core_offset = row_start - ext_start;
        for ext_row in 0..ext_rows {
            let global_row = ext_start + ext_row;
            let is_core = (core_offset..core_offset + core_rows).contains(&ext_row);
            for col in 0..resolution {
                let index = ext_row * resolution + col;
                if let Some(biomes) = &biomes {
                    if biomes.len() == meta.width * meta.height {
                        let bx = col * meta.width / resolution;
                        let by = global_row * meta.height / resolution;
                        let biome = biomes[by * meta.width + bx] as usize;
                        if meta
                            .biomes
                            .get(biome)
                            .is_some_and(|name| maps::void_biome(name))
                        {
                            heights[index] = f32::NAN;
                        }
                    }
                }
                let h = heights[index];
                if !h.is_finite() {
                    continue;
                }
                let expected = surface_grid
                    .as_ref()
                    .and_then(|grid| grid.expected(col, global_row, resolution));
                let (selected, selection) = select_surface_height(h, expected);
                heights[index] = selected;
                if is_core {
                    covered += 1;
                    match selection {
                        SurfaceSelection::FillBelow => filled_below += 1,
                        SurfaceSelection::FillAbove => filled_above += 1,
                        SurfaceSelection::KeepNoGrid => kept_no_grid += 1,
                        SurfaceSelection::Keep => {}
                    }
                    if range_sample(global_row * resolution + col, sample_stride) {
                        samples.push(selected);
                    }
                }
            }
        }
        // Sidecar strip: quantised core rows only.
        let core = &heights[core_offset * resolution..(core_offset + core_rows) * resolution];
        let sidecar_path = cache.join(format!("heights-{strip:03}.bin.z"));
        if core.iter().all(|h| !h.is_finite()) {
            std::fs::write(&sidecar_path, []).map_err(|e| e.to_string())?;
        } else {
            let mut encoder = flate2::write::ZlibEncoder::new(
                std::io::BufWriter::new(
                    std::fs::File::create(&sidecar_path).map_err(|e| e.to_string())?,
                ),
                flate2::Compression::fast(),
            );
            let mut row_bytes = Vec::with_capacity(resolution * 4);
            for row in core.chunks(resolution) {
                row_bytes.clear();
                for h in row {
                    row_bytes.extend_from_slice(&quantize_mm(*h).to_le_bytes());
                }
                encoder.write_all(&row_bytes).map_err(|e| e.to_string())?;
            }
            encoder.finish().map_err(|e| e.to_string())?;
        }
        sidecar_bytes += std::fs::metadata(&sidecar_path)
            .map(|m| m.len())
            .unwrap_or(0);
        if keep_in_memory {
            strip_heights.push(heights);
        }
    }
    let raster_seconds = raster_started.elapsed().as_secs_f64();

    // Relief range: the preset was tuned against the height grid,
    // so mesh and grid must shade through the same range or tone
    // differences say nothing about geometry. Use the grid range
    // (void-excluded like the desktop renderer) when the grid is
    // present, and record the mesh's own sampled range alongside.
    let regions = vec![REGION_NONE; samples.len()];
    let names: Vec<String> = Vec::new();
    let mesh_range = maps::terrain_range_with(&samples, &regions, &names, params);
    let grid_range = surface_grid.as_ref().map(|grid| {
        let grid_regions: Vec<u16> = match &biomes {
            Some(biomes) if biomes.len() == grid.width * grid.height => {
                biomes.iter().map(|b| *b as u16).collect()
            }
            _ => vec![REGION_NONE; grid.heights.len()],
        };
        maps::terrain_range_with(&grid.heights, &grid_regions, &meta.biomes, params)
    });
    let (range, range_source) = match grid_range {
        Some(grid_range) => (grid_range, "height-grid"),
        None => (mesh_range, "mesh-samples"),
    };
    let mut shade_meta = meta.clone();
    shade_meta.width = resolution;
    shade_meta.height = resolution;

    // Phase 3: shade strips into a streaming PNG. Heights come from
    // memory when kept, otherwise the sidecar is re-read and halo
    // rows are re-rasterised from bins, which is the memory/time
    // tradeoff the budget controls.
    let shade_started = Instant::now();
    let mut metric = DetailMetric::default();
    let png_path = options.output.join(format!(
        "mesh-depth-{resolution}-{}.png",
        options.preset.label().replace(' ', "-").to_lowercase()
    ));
    // Build shaded rows strip by strip into a temporary row file so
    // PNG writing stays streaming and ordered north-first.
    let rows_path = cache.join("shaded-rows.bin");
    {
        let mut rows_file =
            std::io::BufWriter::new(std::fs::File::create(&rows_path).map_err(|e| e.to_string())?);
        for strip in 0..strips {
            let row_start = strip * strip_rows;
            let core_rows = strip_rows.min(resolution - row_start);
            let ext_start = row_start.saturating_sub(halo);
            let ext_end = (row_start + core_rows + halo).min(resolution);
            let heights: Vec<f32> = if keep_in_memory {
                strip_heights[strip].clone()
            } else {
                // Rebuild extended strip from sidecar core plus
                // neighbouring sidecar strips for halo rows.
                let mut ext = vec![f32::NAN; (ext_end - ext_start) * resolution];
                for source in 0..strips {
                    let s_start = source * strip_rows;
                    let s_rows = strip_rows.min(resolution - s_start);
                    let overlap_start = s_start.max(ext_start);
                    let overlap_end = (s_start + s_rows).min(ext_end);
                    if overlap_start >= overlap_end {
                        continue;
                    }
                    let path = cache.join(format!("heights-{source:03}.bin.z"));
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    if bytes.is_empty() {
                        continue;
                    }
                    let mut raw = Vec::new();
                    flate2::read::ZlibDecoder::new(&bytes[..])
                        .read_to_end(&mut raw)
                        .map_err(|e| e.to_string())?;
                    for row in overlap_start..overlap_end {
                        let src = (row - s_start) * resolution * 4;
                        let dst = (row - ext_start) * resolution;
                        for col in 0..resolution {
                            let value = i32::from_le_bytes(
                                raw[src + col * 4..src + col * 4 + 4].try_into().unwrap(),
                            );
                            ext[dst + col] = dequantize_mm(value);
                        }
                    }
                }
                ext
            };
            // Shade from edge-aware smoothed heights; the sidecar
            // keeps the selected unsmoothed heights.
            let heights = smooth_heights(
                &heights,
                resolution,
                ext_end - ext_start,
                smooth_radius,
                workers,
            );
            // relief_with indexes a full raster; present the strip as
            // a raster whose height is the extended strip and offset
            // rows accordingly. Sampling distances use world_size /
            // width, which is resolution-correct.
            let mut strip_meta = shade_meta.clone();
            strip_meta.height = ext_end - ext_start;
            let core_offset = row_start - ext_start;
            // Shade row bands in parallel, bounded by the same
            // worker count as rasterisation, then write in order.
            let band_rows = core_rows.div_ceil(workers.max(1));
            let mut bands: Vec<Vec<u8>> = (0..core_rows.div_ceil(band_rows))
                .map(|band| vec![0u8; band_rows.min(core_rows - band * band_rows) * resolution])
                .collect();
            std::thread::scope(|scope| {
                for (band, chunk) in bands.iter_mut().enumerate() {
                    let heights = &heights;
                    let strip_meta = &strip_meta;
                    scope.spawn(move || {
                        for (local_row, shaded) in chunk.chunks_mut(resolution).enumerate() {
                            let row = band * band_rows + local_row;
                            for (col, out) in shaded.iter_mut().enumerate() {
                                let h = heights[(core_offset + row) * resolution + col];
                                *out = if h.is_finite() {
                                    let light = maps::relief_with(
                                        heights,
                                        strip_meta,
                                        col,
                                        core_offset + row,
                                        range,
                                        params,
                                    );
                                    (255.0 * light).clamp(0.0, 255.0) as u8
                                } else {
                                    0
                                };
                            }
                        }
                    });
                }
            });
            for chunk in &bands {
                for shaded in chunk.chunks(resolution) {
                    metric.add_row(shaded);
                    rows_file.write_all(shaded).map_err(|e| e.to_string())?;
                }
            }
        }
        rows_file.flush().map_err(|e| e.to_string())?;
    }
    let rows_bytes = std::fs::read(&rows_path).map_err(|e| e.to_string())?;
    let png_bytes = write_png_rows(&png_path, resolution, |row, out| {
        out.copy_from_slice(&rows_bytes[row * resolution..(row + 1) * resolution]);
        Ok(())
    })?;
    let shade_seconds = shade_started.elapsed().as_secs_f64();

    // Optional crop PNG from the shaded rows (world x/z centre).
    let mut crop_path = None;
    if let Some([cx, cz, size]) = options.crop {
        let side = ((size / pixel) as usize).clamp(16, resolution);
        let centre_col =
            (((cx - meta.origin[0]) / pixel) as isize).clamp(0, resolution as isize - 1) as usize;
        let centre_row =
            (((cz - meta.origin[2]) / pixel) as isize).clamp(0, resolution as isize - 1) as usize;
        let col0 = centre_col.saturating_sub(side / 2).min(resolution - side);
        let row0 = centre_row.saturating_sub(side / 2).min(resolution - side);
        let path = options.output.join(format!("mesh-depth-crop-{side}.png"));
        let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
        let mut encoder =
            png::Encoder::new(std::io::BufWriter::new(file), side as u32, side as u32);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .and_then(|w| w.into_stream_writer())
            .map_err(|e| e.to_string())?;
        for out_row in 0..side {
            let row = row0 + (side - 1 - out_row);
            writer
                .write_all(&rows_bytes[row * resolution + col0..row * resolution + col0 + side])
                .map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
        crop_path = Some(path);
    }

    // Height-grid comparison at native grid resolution, same preset
    // and the same relief range the mesh shaded through.
    let mut comparison = serde_json::Value::Null;
    if options.compare_height_grid {
        if let Some(grid) = &surface_grid {
            let heights = &grid.heights;
            let mut grid_metric = DetailMetric::default();
            let grid_png = options.output.join(format!(
                "height-grid-{}-{}.png",
                meta.width,
                options.preset.label().replace(' ', "-").to_lowercase()
            ));
            let grid_bytes = write_png_rows(&grid_png, meta.width, |row, out| {
                for (col, pixel_out) in out.iter_mut().enumerate() {
                    let h = heights[row * meta.width + col];
                    *pixel_out = if h.is_finite() {
                        let light = maps::relief_with(heights, &meta, col, row, range, params);
                        (255.0 * light).clamp(0.0, 255.0) as u8
                    } else {
                        0
                    };
                }
                grid_metric.add_row(out);
                Ok(())
            })?;
            comparison = serde_json::json!({
                "height_grid_resolution": meta.width,
                "height_grid_png": grid_png.display().to_string(),
                "height_grid_png_bytes": grid_bytes,
                "height_grid_mean_abs_gradient": grid_metric.mean(),
                "mesh_mean_abs_gradient": metric.mean(),
                "note": "Gradient metric is resolution-dependent; compare crops visually at matched scale."
            });
        }
    }

    let mut metrics = serde_json::json!({
        "prototype": "mesh-depth topmost hit, grid-guided surface selection",
        "excluded": ["hits outside the imported surface band (cave roofs, seabed under islands, spikes)"],
        "included_flag": "detail-tile terrain mesh as imported, including underground geometry where it falls inside the surface band; island geometry in the terrain mesh is included",
        "resolution": resolution,
        "pixel_metres": pixel,
        "preset": options.preset.label(),
        "memory_budget_mb": options.budget.megabytes,
        "workers": workers,
        "strip_rows": strip_rows,
        "halo_rows": halo,
        "strips": strips,
        "kept_strips_in_memory": keep_in_memory,
        "estimated_peak_bytes": options.budget.estimated_peak_bytes(resolution, strip_rows, halo) + (strip_rows + halo * 2) * resolution * 4,
        "triangles": triangles,
        "binned_triangle_records": binned,
        "bin_cache_bytes": bin_bytes,
        "coverage_pixels": covered,
        "coverage_fraction": covered as f64 / (resolution * resolution) as f64,
        "sidecar_raw_bytes": resolution * resolution * 4,
        "sidecar_compressed_bytes": sidecar_bytes,
        "sidecar_quantization": "i32 millimetres, max error 0.5 mm, sentinel no-hit",
        "png": png_path.display().to_string(),
        "png_bytes": png_bytes,
        "crop_png": crop_path.map(|p| p.display().to_string()),
        "seconds": {
            "bin_decode_and_write": bin_seconds,
            "rasterize_and_sidecar": raster_seconds,
            "shade_and_png": shade_seconds,
            "total": started.elapsed().as_secs_f64()
        },
        "comparison": comparison
    });
    metrics["surface_grid_used"] = serde_json::json!(surface_grid.is_some());
    metrics["surface_band_margin_m"] = serde_json::json!(SURFACE_BAND_MARGIN_M);
    metrics["filled_below_pixels"] = serde_json::json!(filled_below);
    metrics["filled_above_pixels"] = serde_json::json!(filled_above);
    metrics["filled_fraction"] =
        serde_json::json!((filled_below + filled_above) as f64 / covered.max(1) as f64);
    metrics["kept_without_grid_pixels"] = serde_json::json!(kept_no_grid);
    metrics["relief_range_used"] = serde_json::json!(range);
    metrics["relief_range_source"] = serde_json::json!(range_source);
    metrics["mesh_sampled_range"] = serde_json::json!(mesh_range);
    metrics["height_grid_range"] = serde_json::json!(grid_range);
    metrics["mesh_height_percentiles"] = serde_json::json!(height_percentiles(&samples));
    metrics["smoothing_radius_px"] = serde_json::json!(smooth_radius);
    metrics["smoothing_radius_m"] = serde_json::json!(smooth_radius as f32 * pixel);
    metrics["smoothing_height_sigma_m"] = serde_json::json!(SMOOTH_HEIGHT_SIGMA_M);
    metrics["mesh_tile_files"] = serde_json::json!(mesh_tile_files);
    metrics["seam_welded_vertices"] = serde_json::json!(seam_welded_vertices);
    metrics["seam_welded_tiles"] = serde_json::json!(seam_welded_tiles);
    if let Some((loads, hits)) = BoundaryWelder::cache_stats(&options.root) {
        metrics["seam_boundary_loads"] = serde_json::json!(loads);
        metrics["seam_boundary_hits"] = serde_json::json!(hits);
    }
    let metrics_path = options.output.join("mesh-depth-metrics.json");
    std::fs::write(
        &metrics_path,
        serde_json::to_string_pretty(&metrics).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    Ok(format!(
        "Mesh-depth prototype written to {} (metrics {})",
        png_path.display(),
        metrics_path.display()
    ))
}

/// Synthetic benchmark: procedural ridge mesh rasterised at several
/// resolutions and budgets. Distinguishes strip/worker effects from
/// real import IO, which this cannot measure.
pub(crate) fn benchmark() -> Result<String, String> {
    let mut lines = vec!["resolution budget_mb workers strip_rows seconds covered".to_string()];
    for resolution in [1024usize, 2048, 4096] {
        // Grid mesh over 4096 m, 8 m cells, sinusoidal ridges.
        let cells = 512usize;
        let mut triangles = Vec::with_capacity(cells * cells * 2);
        let height = |x: f32, z: f32| {
            -200.0 + 120.0 * (x / 300.0).sin() * (z / 260.0).cos() + 40.0 * ((x + z) / 90.0).sin()
        };
        for cz in 0..cells {
            for cx in 0..cells {
                let x0 = -2048.0 + cx as f32 * 8.0;
                let z0 = -2048.0 + cz as f32 * 8.0;
                let p = |x: f32, z: f32| [x, height(x, z), z];
                triangles.push(Triangle {
                    v: [p(x0, z0), p(x0 + 8.0, z0), p(x0, z0 + 8.0)],
                });
                triangles.push(Triangle {
                    v: [p(x0 + 8.0, z0), p(x0 + 8.0, z0 + 8.0), p(x0, z0 + 8.0)],
                });
            }
        }
        for megabytes in [128usize, 512, 2048] {
            let budget = MemoryBudget { megabytes };
            let halo = halo_rows(DepthPreset::Reference.params(), resolution, 4096.0);
            let strip_rows = budget.strip_rows(resolution, halo);
            let workers = budget.workers();
            let started = Instant::now();
            let mut covered = 0usize;
            let mut row_start = 0;
            while row_start < resolution {
                let rows = strip_rows.min(resolution - row_start);
                let mut heights = vec![f32::NAN; rows * resolution];
                let band_rows = rows.div_ceil(workers.max(1));
                let mut bands: Vec<&mut [f32]> =
                    heights.chunks_mut(band_rows * resolution).collect();
                let mut band_covered = vec![0usize; bands.len()];
                std::thread::scope(|scope| {
                    for (band, (chunk, count)) in
                        bands.iter_mut().zip(band_covered.iter_mut()).enumerate()
                    {
                        let triangles = &triangles;
                        scope.spawn(move || {
                            *count = rasterize_triangles(
                                triangles,
                                chunk,
                                resolution,
                                row_start + band * band_rows,
                                [-2048.0, -2048.0],
                                4096.0,
                            );
                        });
                    }
                });
                covered += band_covered.iter().sum::<usize>();
                row_start += rows;
            }
            lines.push(format!(
                "{resolution} {megabytes} {workers} {strip_rows} {:.3} {covered}",
                started.elapsed().as_secs_f64()
            ));
        }
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tri(v: [[f32; 3]; 3]) -> Triangle {
        Triangle { v }
    }

    #[test]
    fn preset_argument_accepts_desktop_classic_and_legacy_alias() {
        for name in ["desktop-classic", "desktop-default"] {
            let options = parse_args(&[
                "profile".to_string(),
                "output".to_string(),
                "--preset".to_string(),
                name.to_string(),
            ])
            .unwrap();
            assert_eq!(options.preset, DepthPreset::DesktopClassic);
        }
    }

    #[test]
    fn topmost_triangle_wins_overhang() {
        // Two overlapping sheets: lower at y=-100, upper at y=-20.
        let lower = tri([
            [-10.0, -100.0, -10.0],
            [10.0, -100.0, -10.0],
            [0.0, -100.0, 10.0],
        ]);
        let upper = tri([
            [-10.0, -20.0, -10.0],
            [10.0, -20.0, -10.0],
            [0.0, -20.0, 10.0],
        ]);
        let mut heights = vec![f32::NAN; 16 * 16];
        rasterize_triangles(&[lower, upper], &mut heights, 16, 0, [-10.0, -10.0], 20.0);
        assert!(
            heights
                .iter()
                .filter(|h| h.is_finite())
                .all(|h| *h == -20.0)
        );
        // Order must not matter for topmost semantics.
        let mut reversed = vec![f32::NAN; 16 * 16];
        rasterize_triangles(&[upper, lower], &mut reversed, 16, 0, [-10.0, -10.0], 20.0);
        assert_eq!(
            heights.iter().filter(|h| h.is_finite()).count(),
            reversed.iter().filter(|h| h.is_finite()).count()
        );
    }

    #[test]
    fn tiled_surface_occludes_lower_sheet_without_pinholes() {
        // A surface sheet tiled from small triangles offset from the
        // pixel grid, over a lower sheet (cave roof / seabed). Every
        // interior pixel centre must hit the surface: a scanline
        // half-pixel error here is what let underground geometry
        // ghost through the first real run.
        let mut triangles = vec![
            tri([
                [-16.0, -300.0, -16.0],
                [16.0, -300.0, -16.0],
                [16.0, -300.0, 16.0],
            ]),
            tri([
                [-16.0, -300.0, -16.0],
                [16.0, -300.0, 16.0],
                [-16.0, -300.0, 16.0],
            ]),
        ];
        let cell = 2.0f32;
        let offset = 0.3f32;
        for cz in 0..16 {
            for cx in 0..16 {
                let x0 = -16.0 + cx as f32 * cell + offset;
                let z0 = -16.0 + cz as f32 * cell + offset;
                let p = |x: f32, z: f32| [x, -20.0, z];
                triangles.push(tri([p(x0, z0), p(x0 + cell, z0), p(x0, z0 + cell)]));
                triangles.push(tri([
                    p(x0 + cell, z0),
                    p(x0 + cell, z0 + cell),
                    p(x0, z0 + cell),
                ]));
            }
        }
        let mut heights = vec![f32::NAN; 32 * 32];
        rasterize_triangles(&triangles, &mut heights, 32, 0, [-16.0, -16.0], 32.0);
        // Interior only: the offset sheet does not cover the rim.
        for row in 2..30 {
            for col in 2..30 {
                assert!(
                    (heights[row * 32 + col] + 20.0).abs() < 0.01,
                    "pinhole at {col},{row}: {}",
                    heights[row * 32 + col]
                );
            }
        }
    }

    #[test]
    fn void_and_bounds_are_no_hit() {
        let outside = tri([
            [100.0, 0.0, 100.0],
            [120.0, 0.0, 100.0],
            [100.0, 0.0, 120.0],
        ]);
        let mut heights = vec![f32::NAN; 8 * 8];
        let covered = rasterize_triangles(&[outside], &mut heights, 8, 0, [-10.0, -10.0], 20.0);
        assert_eq!(covered, 0);
        assert!(heights.iter().all(|h| !h.is_finite()));
        // Vertical triangle has no top-down area.
        let vertical = tri([[0.0, 0.0, 0.0], [0.0, 10.0, 0.0], [0.0, 0.0, 10.0]]);
        let covered = rasterize_triangles(&[vertical], &mut heights, 8, 0, [-10.0, -10.0], 20.0);
        assert_eq!(covered, 0);
    }

    #[test]
    fn resolution_scaling_preserves_height() {
        let slope = tri([
            [-10.0, -50.0, -10.0],
            [10.0, -30.0, -10.0],
            [-10.0, -50.0, 10.0],
        ]);
        for resolution in [16usize, 64, 256] {
            let mut heights = vec![f32::NAN; resolution * resolution];
            rasterize_triangles(&[slope], &mut heights, resolution, 0, [-10.0, -10.0], 20.0);
            let centre = heights[(resolution / 4) * resolution + resolution / 4];
            assert!(centre.is_finite() && centre > -50.0 && centre < -30.0);
        }
    }

    #[test]
    fn strip_offset_matches_full_raster() {
        let sheet = tri([
            [-10.0, -80.0, -10.0],
            [10.0, -60.0, -10.0],
            [0.0, -70.0, 10.0],
        ]);
        let mut full = vec![f32::NAN; 32 * 32];
        rasterize_triangles(&[sheet], &mut full, 32, 0, [-10.0, -10.0], 20.0);
        let mut strip = vec![f32::NAN; 8 * 32];
        rasterize_triangles(&[sheet], &mut strip, 32, 12, [-10.0, -10.0], 20.0);
        for row in 0..8 {
            for col in 0..32 {
                let a = full[(12 + row) * 32 + col];
                let b = strip[row * 32 + col];
                assert_eq!(a.is_finite(), b.is_finite());
                if a.is_finite() {
                    assert!((a - b).abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn quantization_error_is_half_millimetre() {
        for h in [-1234.5678f32, -0.0004, 0.0, 42.4242] {
            let back = dequantize_mm(quantize_mm(h));
            assert!((back - h).abs() <= 0.0005 + 1e-6);
        }
        assert_eq!(quantize_mm(f32::NAN), NO_HIT_MM);
        assert!(dequantize_mm(NO_HIT_MM).is_nan());
    }

    #[test]
    fn budget_bounds_strips_and_workers() {
        for megabytes in [128usize, 512, 1024, 4096] {
            let budget = MemoryBudget { megabytes };
            for resolution in RESOLUTIONS {
                let halo = halo_rows(DepthPreset::Reference.params(), resolution, 4096.0);
                let rows = budget.strip_rows(resolution, halo);
                assert!(rows >= 16 && rows <= resolution);
                assert!(resolution.div_ceil(rows) <= MAX_STRIPS);
            }
            assert!(budget.workers() >= 1 && budget.workers() <= 8);
        }
        // Larger budget never shrinks strips or workers.
        let small = MemoryBudget { megabytes: 128 };
        let large = MemoryBudget { megabytes: 4096 };
        assert!(large.strip_rows(16384, 24) >= small.strip_rows(16384, 24));
        assert!(large.workers() >= small.workers());
    }

    #[test]
    fn surface_selection_fills_cave_ghost_and_preserves_island() {
        // Surface at -100 with a cave roof at -180 showing through a
        // hole: filled from the grid, not kept as a ghost.
        assert_eq!(
            select_surface_height(-180.0, Some((-100.0, [-102.0, -98.0]))),
            (-100.0, SurfaceSelection::FillBelow)
        );
        // Floating island top at -125 over -385 seabed: the island
        // hit is inside its own band and kept; a seabed hit through
        // an island hole is filled back to the island.
        assert_eq!(
            select_surface_height(-126.0, Some((-125.0, [-130.0, -120.0]))),
            (-126.0, SurfaceSelection::Keep)
        );
        assert_eq!(
            select_surface_height(-385.0, Some((-125.0, [-130.0, -120.0]))),
            (-125.0, SurfaceSelection::FillBelow)
        );
        // Steep rim: neighbourhood band spans the step, so either
        // side is a legitimate surface hit.
        assert_eq!(
            select_surface_height(-380.0, Some((-125.0, [-385.0, -120.0]))),
            (-380.0, SurfaceSelection::Keep)
        );
        // Spike/authored geometry far above the surface is filled.
        assert_eq!(
            select_surface_height(40.0, Some((-100.0, [-102.0, -98.0]))),
            (-100.0, SurfaceSelection::FillAbove)
        );
        // No grid surface: keep the mesh hit rather than inventing.
        assert_eq!(
            select_surface_height(-180.0, None),
            (-180.0, SurfaceSelection::KeepNoGrid)
        );
    }

    #[test]
    fn range_sampling_spreads_over_whole_raster() {
        let resolution = 8192usize;
        let stride = resolution * resolution / 65536;
        let mut per_quarter = [0usize; 4];
        for row in (0..resolution).step_by(7) {
            for col in (0..resolution).step_by(7) {
                if range_sample(row * resolution + col, stride) {
                    per_quarter[row * 4 / resolution] += 1;
                }
            }
        }
        // Every quarter of the map contributes comparably; the old
        // capped sequential sample stopped in the first quarter.
        let min = *per_quarter.iter().min().unwrap();
        let max = *per_quarter.iter().max().unwrap();
        assert!(min > 0 && max < min * 2, "quarters {per_quarter:?}");
    }

    #[test]
    fn smoothing_reduces_facet_noise_but_preserves_step() {
        // Noisy plateau at -100 beside a deep plateau at -385,
        // like an island top beside seabed.
        let width = 32usize;
        let mut heights = vec![0.0f32; width * width];
        for row in 0..width {
            for col in 0..width {
                let base = if col < 16 { -100.0 } else { -385.0 };
                let noise = if (row + col) % 2 == 0 { 2.0 } else { -2.0 };
                heights[row * width + col] = base + noise;
            }
        }
        heights[0] = f32::NAN;
        let smoothed = smooth_heights(&heights, width, width, 2, 2);
        assert!(smoothed[0].is_nan(), "no-hit centre stays no-hit");
        let centre = smoothed[16 * width + 8];
        assert!((centre + 100.0).abs() < 0.8, "noise reduced: {centre}");
        // Rim pixels stay on their own side of the step.
        assert!(smoothed[16 * width + 15] > -110.0);
        assert!(smoothed[16 * width + 16] < -375.0);
    }

    #[test]
    fn reference_preset_shades_mesh_heights() {
        let params = DepthPreset::Reference.params();
        let mut meta: Metadata = serde_json::from_str(
            r#"{"width":64,"height":64,"world_size":4096.0,"origin":[-2048,0,-2048],"biomes":[],"types":[],"sources":[],"slot_biomes":{},"candidates":{}}"#,
        )
        .unwrap();
        meta.width = 64;
        meta.height = 64;
        let heights: Vec<f32> = (0..64 * 64)
            .map(|i| -300.0 + (i % 64) as f32 * 4.0)
            .collect();
        let shallow = maps::relief_with(&heights, &meta, 60, 32, [-300.0, -48.0], params);
        let deep = maps::relief_with(&heights, &meta, 4, 32, [-300.0, -48.0], params);
        assert!(shallow > deep);
    }
}
