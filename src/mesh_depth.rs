//! Mesh-depth import sidecar: surface depth rasterised from the
//! imported detail-tile mesh at import time, then shaded from the
//! stored heights on desktop, web and export.
//!
//! Design notes (see docs/MESH_DEPTH.md):
//! - Topmost hit per x/z column from the imported detail tiles,
//!   which contain underground geometry too. Opaque topmost
//!   selection occludes cave layers wherever surface triangles
//!   exist; hits far outside the imported surface height band
//!   (surface holes, spikes) are filled from the height grid and
//!   counted, because the clustered viewing mesh is not watertight.
//!   No-hit columns inside the world are likewise filled from the
//!   grid and counted. This is surface only: cave layers need
//!   ceiling/floor interval semantics, not a topmost raster.
//! - Finite terrain in void/world-edge biomes is preserved in the
//!   sidecar and shaded. Trim Map Edge is an opt-in display mask
//!   applied by desktop/export; it is never baked into the heights.
//!   The earlier prototype masked void cells to background, which
//!   is why the sidecar format version and void semantics are part
//!   of stale detection.
//! - Memory is bounded by an explicit budget. Triangles are binned
//!   by row strip into scratch files once (streaming mesh decode,
//!   no full mesh in memory), then each strip is rasterised and
//!   written as zlib-compressed i32 millimetre heights. Shading
//!   re-reads strips with a relief halo and edge-aware smoothing,
//!   so no full-resolution f32 raster is held.
//! - Heights are quantised to whole millimetres (i32, sentinel for
//!   no-hit). Maximum error is 0.5 mm, far below shading
//!   sensitivity. The sidecar keeps unsmoothed selected heights;
//!   smoothing is a shading step shared by every preset.
//! - Fresh/reset depth shading is Desktop Classic. Generating a
//!   sidecar never changes saved depth settings: a saved Reference,
//!   Desktop Classic or custom setting shades the mesh exactly as
//!   saved, and Reference remains an available preset.

use crate::map3d::{
    geometry::TileEntry,
    seams::{BoundaryWelder, tile_coordinate},
};
use crate::maps::{self, DepthParams, DepthPreset};
use atlas_core::{Metadata, REGION_NONE};
use eframe::egui::Color32;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

/// Resolutions the prototype CLI accepts. The in-app import option
/// offers only `PRODUCT_RESOLUTIONS`.
pub(crate) const RESOLUTIONS: [usize; 4] = [4096, 8192, 12288, 16384];
pub(crate) const PRODUCT_RESOLUTIONS: [usize; 3] = [4096, 8192, 12288];
pub(crate) const DEFAULT_RESOLUTION: usize = 8192;
pub(crate) const DEFAULT_MEMORY_MB: usize = 1024;
const SIDECAR_VERSION: u32 = 1;
const VOID_SEMANTICS: &str = "preserve-finite";
const NO_HIT_MM: i32 = i32::MIN;
const MAX_STRIPS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GenerateOptions {
    pub(crate) resolution: usize,
    pub(crate) memory_mb: usize,
}
impl Default for GenerateOptions {
    fn default() -> Self {
        Self {
            resolution: DEFAULT_RESOLUTION,
            memory_mb: DEFAULT_MEMORY_MB,
        }
    }
}
impl GenerateOptions {
    pub(crate) fn sanitized(self) -> Self {
        Self {
            resolution: if PRODUCT_RESOLUTIONS.contains(&self.resolution) {
                self.resolution
            } else {
                DEFAULT_RESOLUTION
            },
            memory_mb: self.memory_mb.clamp(128, 4096),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct MemoryBudget {
    pub(crate) megabytes: usize,
}
impl MemoryBudget {
    pub(crate) fn bytes(self) -> usize {
        self.megabytes.saturating_mul(1024 * 1024)
    }
    /// Workers scale with budget but never exceed cores; each worker
    /// owns a row band of the current strip, so more workers than
    /// the strip can feed only adds synchronisation.
    pub(crate) fn workers(self) -> usize {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (self.megabytes / 256).clamp(1, 8).min(cores.max(1))
    }
    /// Rows per strip. The cap keeps strip heights, the smoothed
    /// shading copy and triangle bins from growing with resolution:
    /// at 12288 a 1024-row strip is 48 MiB of f32 heights. A smaller
    /// budget shrinks strips further; it never reduces quality,
    /// only strip size, worker count and re-read behaviour.
    pub(crate) fn strip_rows(self, resolution: usize, halo_rows: usize) -> usize {
        let by_budget = self.bytes() / resolution.max(1).saturating_mul(32);
        let rows = by_budget
            .clamp(128, 1024)
            .saturating_sub(halo_rows.min(256))
            .max(64);
        rows.max(resolution.div_ceil(MAX_STRIPS)).min(resolution)
    }
    pub(crate) fn estimated_peak_bytes(
        self,
        resolution: usize,
        strip_rows: usize,
        halo_rows: usize,
    ) -> usize {
        let strip = (strip_rows + halo_rows * 2) * resolution * 4;
        let smoothed = strip;
        let shade_row = resolution * 4;
        let bin_buffer = 8 * 1024 * 1024;
        let mesh_decode = 32 * 1024 * 1024;
        strip + smoothed + shade_row + bin_buffer + mesh_decode
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct StripRecord {
    pub(crate) file: String,
    pub(crate) rows: usize,
    pub(crate) bytes: u64,
}

/// Sidecar manifest, stored as `mesh-depth/manifest.json` inside the
/// chosen Atlas data directory (inside the map profile folder, or
/// the data root for the legacy map). It keys the heights to the
/// mesh and surface-grid signatures, profile cell size, resolution
/// and format version so stale sidecars are detected instead of
/// silently shading old geometry.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct Manifest {
    pub(crate) version: u32,
    pub(crate) resolution: usize,
    pub(crate) strip_rows: usize,
    pub(crate) strips: Vec<StripRecord>,
    pub(crate) memory_mb: usize,
    pub(crate) world_size: f32,
    pub(crate) origin: [f32; 3],
    pub(crate) profile_width: usize,
    pub(crate) profile_height: usize,
    pub(crate) cell_metres: f32,
    pub(crate) mesh_signature: String,
    pub(crate) surface_signature: String,
    /// Preset fresh/reset shading uses. Saved depth settings are
    /// preserved and shade the sidecar as saved; this records the
    /// default a future import starts from, not a baked shading.
    pub(crate) initial_preset: String,
    pub(crate) void_semantics: String,
    pub(crate) coverage_pixels: usize,
    pub(crate) void_coverage_pixels: usize,
    pub(crate) filled_below_pixels: usize,
    pub(crate) filled_above_pixels: usize,
    pub(crate) filled_no_hit_pixels: usize,
    pub(crate) compressed_bytes: u64,
    pub(crate) triangles: usize,
    pub(crate) seam_welded_vertices: usize,
    pub(crate) seam_welded_tiles: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct Sidecar {
    pub(crate) profile_root: PathBuf,
    pub(crate) dir: PathBuf,
    pub(crate) manifest: Manifest,
}
impl Sidecar {
    pub(crate) fn resolution(&self) -> usize {
        self.manifest.resolution
    }
    pub(crate) fn cache_key(&self) -> String {
        format!(
            "mesh-depth-v{}-{}-{}-{}",
            self.manifest.version,
            self.manifest.resolution,
            self.manifest.mesh_signature,
            self.manifest.surface_signature
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Missing,
    Available { resolution: usize, bytes: u64 },
    Stale(String),
    Invalid(String),
}
impl Status {
    pub(crate) fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
    /// Short user-facing note. Detailed reasons stay in logs.
    pub(crate) fn note(&self) -> String {
        match self {
            Self::Available { resolution, bytes } => format!(
                "Mesh Depth Ready – {resolution} × {resolution}, {}",
                crate::format::size_bytes(*bytes)
            ),
            Self::Missing => "No Mesh Depth Sidecar".into(),
            Self::Stale(_) => "Mesh Depth Stale".into(),
            Self::Invalid(_) => "Mesh Depth Invalid".into(),
        }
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
            if !crate::common::all_components_normal(Path::new(&tile.file)) {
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

/// FNV-1a signature builder. This is a stale-detection key, not a
/// security hash: it covers the tile index bytes, every tile's key,
/// file, bounds, vertex/index counts, cell size and file size, plus
/// sampled surface-grid and biome bytes. Rehashing gigabytes of
/// tile contents on every profile load would make switching maps
/// crawl, and a reimport that changes geometry changes the index,
/// counts, bounds or file sizes it is keyed on.
struct Signature(u64);
impl Signature {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    fn text(&mut self, text: &str) {
        self.bytes(text.as_bytes());
        self.bytes(&[0xff]);
    }
    fn u64(&mut self, value: u64) {
        self.bytes(&value.to_le_bytes());
    }
    fn f32(&mut self, value: f32) {
        self.bytes(&value.to_bits().to_le_bytes());
    }
    fn finish(self) -> String {
        format!("{:016x}", self.0)
    }
}

/// Hash a file's size plus evenly sampled chunks, so a 64 MiB
/// height grid can be keyed without reading it whole on load.
fn sampled_file_signature(sig: &mut Signature, path: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    sig.u64(size);
    const CHUNK: u64 = 16 * 1024;
    const SAMPLES: u64 = 64;
    if size <= CHUNK * SAMPLES {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        sig.bytes(&bytes);
        return Ok(());
    }
    let mut buffer = vec![0u8; CHUNK as usize];
    for sample in 0..SAMPLES {
        let offset = sample * (size - CHUNK) / (SAMPLES - 1);
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| e.to_string())?;
        file.read_exact(&mut buffer).map_err(|e| e.to_string())?;
        sig.u64(offset);
        sig.bytes(&buffer);
    }
    Ok(())
}

struct Signatures {
    mesh: String,
    surface: String,
}

fn signatures(root: &Path, meta: &Metadata) -> Result<Signatures, String> {
    let mut mesh = Signature::new();
    let index_path = root.join("mesh3d/index.json");
    if index_path.is_file() {
        let bytes = std::fs::read(&index_path).map_err(|e| e.to_string())?;
        if bytes.len() > 64 * 1024 * 1024 {
            return Err("mesh3d/index.json is too large".into());
        }
        mesh.bytes(&bytes);
        let mut files = mesh_files(root)?;
        files.sort_by(|a, b| a.0.cmp(&b.0));
        for (file, entry) in &files {
            // Relative name only: generation may run on the artifact
            // root while discovery runs on the composed view.
            mesh.text(
                entry
                    .as_ref()
                    .map(|entry| entry.file.as_str())
                    .unwrap_or("mesh3d/terrain.bin"),
            );
            mesh.u64(
                std::fs::metadata(file)
                    .map_err(|e| format!("{}: {e}", file.display()))?
                    .len(),
            );
            if let Some(entry) = entry {
                mesh.text(&entry.key);
                mesh.text(&entry.file);
                for bound in entry.bounds {
                    mesh.f32(bound);
                }
                mesh.u64(entry.vertices as u64);
                mesh.u64(entry.indices as u64);
                mesh.f32(entry.cell_metres);
            }
        }
    } else {
        sampled_file_signature(&mut mesh, &root.join("mesh3d/terrain.bin"))?;
    }
    let mut surface = Signature::new();
    surface.u64(meta.width as u64);
    surface.u64(meta.height as u64);
    surface.f32(meta.world_size);
    for origin in meta.origin {
        surface.f32(origin);
    }
    for biome in &meta.biomes {
        surface.text(biome);
    }
    sampled_file_signature(&mut surface, &root.join("depth-surface.bin"))?;
    sampled_file_signature(&mut surface, &root.join("biomes.bin"))?;
    Ok(Signatures {
        mesh: mesh.finish(),
        surface: surface.finish(),
    })
}

pub(crate) fn sidecar_dir(root: &Path) -> PathBuf {
    root.join("mesh-depth")
}

/// Discover and validate the sidecar for a map profile. Validation
/// is deliberately cheap: manifest fields, signatures and strip
/// file sizes. Strip contents are validated when shaded.
pub(crate) fn discover(root: &Path, meta: &Metadata) -> (Option<Arc<Sidecar>>, Status) {
    let dir = sidecar_dir(root);
    let manifest_path = dir.join("manifest.json");
    if !manifest_path.is_file() {
        return (None, Status::Missing);
    }
    let invalid = |reason: String| (None, Status::Invalid(reason));
    let bytes = match std::fs::read(&manifest_path) {
        Ok(bytes) if bytes.len() <= 1024 * 1024 => bytes,
        Ok(_) => return invalid("manifest is too large".into()),
        Err(error) => return invalid(error.to_string()),
    };
    let manifest: Manifest = match serde_json::from_slice(&bytes) {
        Ok(manifest) => manifest,
        Err(error) => return invalid(format!("manifest is unreadable: {error}")),
    };
    if manifest.version != SIDECAR_VERSION {
        return (
            None,
            Status::Stale(format!(
                "format version {} is not version {SIDECAR_VERSION}",
                manifest.version
            )),
        );
    }
    if manifest.void_semantics != VOID_SEMANTICS {
        return (
            None,
            Status::Stale("it was generated with void terrain masked instead of preserved".into()),
        );
    }
    if !PRODUCT_RESOLUTIONS.contains(&manifest.resolution)
        || manifest.strip_rows < 16
        || manifest.strip_rows > manifest.resolution
        || manifest.strips.len() != manifest.resolution.div_ceil(manifest.strip_rows)
    {
        return invalid("manifest dimensions are invalid".into());
    }
    let cell_metres = meta.world_size / meta.width.max(1) as f32;
    if manifest.world_size != meta.world_size
        || manifest.origin != meta.origin
        || manifest.profile_width != meta.width
        || manifest.profile_height != meta.height
        || (manifest.cell_metres - cell_metres).abs() > 0.001
    {
        return (
            None,
            Status::Stale("the map profile geometry changed".into()),
        );
    }
    let current = match signatures(root, meta) {
        Ok(current) => current,
        Err(error) => return (None, Status::Stale(error)),
    };
    if current.mesh != manifest.mesh_signature {
        return (None, Status::Stale("the imported mesh changed".into()));
    }
    if current.surface != manifest.surface_signature {
        return (
            None,
            Status::Stale("the imported surface grid changed".into()),
        );
    }
    let mut total = 0u64;
    for (index, strip) in manifest.strips.iter().enumerate() {
        let expected_rows = manifest
            .strip_rows
            .min(manifest.resolution - index * manifest.strip_rows);
        if strip.rows != expected_rows
            || !crate::common::all_components_normal(Path::new(&strip.file))
        {
            return invalid("manifest strip table is invalid".into());
        }
        match std::fs::metadata(dir.join(&strip.file)) {
            Ok(metadata) if metadata.len() == strip.bytes => total += strip.bytes,
            Ok(_) => return invalid(format!("strip {} has the wrong size", strip.file)),
            Err(error) => return invalid(format!("strip {}: {error}", strip.file)),
        }
    }
    if total != manifest.compressed_bytes {
        return invalid("manifest size does not match its strips".into());
    }
    let status = Status::Available {
        resolution: manifest.resolution,
        bytes: manifest.compressed_bytes,
    };
    (
        Some(Arc::new(Sidecar {
            profile_root: root.to_path_buf(),
            dir,
            manifest,
        })),
        status,
    )
}

fn halo_rows(params: DepthParams, resolution: usize, world_size: f32) -> usize {
    let pixel = world_size / resolution as f32;
    // Horizon occlusion samples further than local relief in
    // Desktop New and Reference; omitting it would clamp occlusion
    // at strip boundaries and seam the shading.
    let occlusion = if params.occlusion_strength > 0.0 {
        params.occlusion_radius
    } else {
        0.0
    };
    let radius = params
        .fine_radius
        .max(params.broad_radius)
        .max(params.local_radius)
        .max(occlusion);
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

#[derive(Default)]
struct GenerationMetrics {
    triangles: usize,
    binned_records: usize,
    bin_bytes: u64,
    covered: usize,
    void_covered: usize,
    filled_below: usize,
    filled_above: usize,
    filled_no_hit: usize,
    kept_no_grid: usize,
    seam_welded_vertices: usize,
    seam_welded_tiles: usize,
    samples: Vec<f32>,
    bin_seconds: f64,
    raster_seconds: f64,
}

fn load_profile(root: &Path) -> Result<(Metadata, Vec<u8>, SurfaceGrid), String> {
    let metadata_bytes = std::fs::read(root.join("metadata.json"))
        .map_err(|e| format!("cannot read {}/metadata.json: {e}", root.display()))?;
    if metadata_bytes.len() > 64 * 1024 * 1024 {
        return Err("metadata.json is too large".into());
    }
    let meta: Metadata =
        serde_json::from_slice(&metadata_bytes).map_err(|e| format!("metadata.json: {e}"))?;
    if meta.width < 2
        || meta.height < 2
        || meta
            .width
            .checked_mul(meta.height)
            .is_none_or(|n| n > 16_777_216)
        || !meta.world_size.is_finite()
        || meta.world_size <= 0.0
        || meta.origin.iter().any(|v| !v.is_finite())
        || meta.biomes.is_empty()
        || meta.biomes.len() > 256
    {
        return Err("map profile metadata is invalid".into());
    }
    let biomes = std::fs::read(root.join("biomes.bin"))
        .map_err(|e| format!("cannot read biomes.bin: {e}"))?;
    if biomes.len() != meta.width * meta.height
        || biomes.iter().any(|b| *b as usize >= meta.biomes.len())
    {
        return Err("biomes.bin does not match map metadata".into());
    }
    let grid = SurfaceGrid::load(root, &meta).ok_or(
        "depth-surface.bin is missing or does not match map metadata; import the map mesh first",
    )?;
    Ok((meta, biomes, grid))
}

/// Rasterise the sidecar into `dest` (strip files plus manifest),
/// binning triangles under `scratch`. The caller owns publishing:
/// product generation builds in a temporary folder inside the data
/// directory and swaps it into place only on success, so a failed
/// or cancelled generation never replaces a usable sidecar and
/// never fails the map import that requested it.
#[allow(clippy::too_many_arguments)]
fn generate_into(
    root: &Path,
    meta: &Metadata,
    biomes: &[u8],
    grid: &SurfaceGrid,
    dest: &Path,
    scratch: &Path,
    resolution: usize,
    budget: MemoryBudget,
    progress: &mut dyn FnMut(f32, &str),
    cancelled: &AtomicBool,
) -> Result<(Manifest, GenerationMetrics), String> {
    if !RESOLUTIONS.contains(&resolution) && resolution < 16 {
        return Err(format!("unsupported mesh-depth resolution {resolution}"));
    }
    if !(128..=4096).contains(&budget.megabytes) {
        return Err("memory budget must be 128 to 4096 MB".into());
    }
    let signatures = signatures(root, meta)?;
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
    let strip_rows = budget.strip_rows(resolution, 0);
    let strips = resolution.div_ceil(strip_rows);
    let workers = budget.workers();
    let pixel = meta.world_size / resolution as f32;
    let mut metrics = GenerationMetrics::default();

    // Phase 1: stream-decode every tile once and bin triangles by
    // core strip into scratch files. Binning by core strip only
    // (no halo overlap) keeps scratch volume down; shading loads
    // neighbouring strips for its relief halo instead.
    let bin_started = Instant::now();
    let mut writers: Vec<std::io::BufWriter<std::fs::File>> = Vec::new();
    for strip in 0..strips {
        let file = std::fs::File::create(scratch.join(format!("bin-{strip:03}.bin")))
            .map_err(|e| e.to_string())?;
        writers.push(std::io::BufWriter::with_capacity(256 * 1024, file));
    }
    let mut files = mesh_files(root)?;
    // Neighbour locality: row-major tile order keeps each tile's
    // neighbours recent in the boundary cache. Bin record order
    // does not affect the raster, which keeps the topmost hit.
    files.sort_by(|(file_a, entry_a), (file_b, entry_b)| {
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
    let tile_count = files.len().max(1);
    let seam_cache_bytes = (budget.bytes() / 4).min(256 * 1024 * 1024);
    for (tile_index, (file, entry)) in files.into_iter().enumerate() {
        if cancelled.load(Ordering::Acquire) {
            return Err("Mesh Depth generation cancelled.".into());
        }
        progress(
            0.45 * tile_index as f32 / tile_count as f32,
            "Mesh Depth: reading terrain mesh",
        );
        let mut welder = match &entry {
            Some(entry) => BoundaryWelder::new(root, entry, seam_cache_bytes)?,
            None => None,
        };
        let (_, welded) = stream_mesh_triangles(&file, welder.as_mut(), |tri| {
            metrics.triangles += 1;
            let min_z = tri.v.iter().map(|v| v[2]).fold(f32::INFINITY, f32::min);
            let max_z = tri.v.iter().map(|v| v[2]).fold(f32::NEG_INFINITY, f32::max);
            let row0 = (((min_z - meta.origin[2]) / pixel).floor() as isize).max(0) as usize;
            let row1 = (((max_z - meta.origin[2]) / pixel).floor() as isize)
                .min(resolution as isize - 1)
                .max(0) as usize;
            if row0 >= resolution {
                return Ok(());
            }
            let mut record = [0u8; 36];
            for (i, vertex) in tri.v.iter().enumerate() {
                for axis in 0..3 {
                    record[(i * 3 + axis) * 4..(i * 3 + axis) * 4 + 4]
                        .copy_from_slice(&vertex[axis].to_le_bytes());
                }
            }
            for writer in writers
                .iter_mut()
                .take(row1 / strip_rows + 1)
                .skip(row0 / strip_rows)
            {
                writer.write_all(&record).map_err(|e| e.to_string())?;
                metrics.binned_records += 1;
            }
            Ok(())
        })?;
        metrics.seam_welded_vertices += welded;
        if welded > 0 {
            metrics.seam_welded_tiles += 1;
        }
    }
    for writer in &mut writers {
        writer.flush().map_err(|e| e.to_string())?;
    }
    drop(writers);
    metrics.bin_bytes = (0..strips)
        .map(|strip| {
            std::fs::metadata(scratch.join(format!("bin-{strip:03}.bin")))
                .map(|m| m.len())
                .unwrap_or(0)
        })
        .sum();
    metrics.bin_seconds = bin_started.elapsed().as_secs_f64();

    // Phase 2: rasterise strips, apply surface selection, and
    // write quantised compressed height strips. Finite void
    // terrain is kept exactly as hit; only non-void pixels use the
    // height-grid band and no-hit fill.
    let raster_started = Instant::now();
    let sample_stride = (resolution * resolution / 65536).max(1);
    let mut strip_records = Vec::with_capacity(strips);
    let mut compressed_bytes = 0u64;
    for strip in 0..strips {
        if cancelled.load(Ordering::Acquire) {
            return Err("Mesh Depth generation cancelled.".into());
        }
        progress(
            0.45 + 0.55 * strip as f32 / strips as f32,
            "Mesh Depth: rasterising surface",
        );
        let row_start = strip * strip_rows;
        let core_rows = strip_rows.min(resolution - row_start);
        let mut heights = vec![f32::NAN; core_rows * resolution];
        let triangles: Vec<Triangle> = {
            let bin = std::fs::read(scratch.join(format!("bin-{strip:03}.bin")))
                .map_err(|e| e.to_string())?;
            if !bin.len().is_multiple_of(36) {
                return Err("mesh-depth triangle bin is corrupt".into());
            }
            bin.as_chunks::<36>()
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
                .collect()
        };
        let band_rows = core_rows.div_ceil(workers.max(1));
        let mut bands: Vec<&mut [f32]> = heights.chunks_mut(band_rows * resolution).collect();
        std::thread::scope(|scope| {
            for (band, chunk) in bands.iter_mut().enumerate() {
                let triangles = &triangles;
                let origin = [meta.origin[0], meta.origin[2]];
                let world = meta.world_size;
                scope.spawn(move || {
                    rasterize_triangles(
                        triangles,
                        chunk,
                        resolution,
                        row_start + band * band_rows,
                        origin,
                        world,
                    );
                });
            }
        });
        drop(triangles);
        for local_row in 0..core_rows {
            let global_row = row_start + local_row;
            let biome_row = global_row * meta.height / resolution;
            for col in 0..resolution {
                let index = local_row * resolution + col;
                let biome = biomes[biome_row * meta.width + col * meta.width / resolution] as usize;
                let void = meta
                    .biomes
                    .get(biome)
                    .is_some_and(|name| maps::void_biome(name));
                let hit = heights[index];
                if hit.is_finite() {
                    metrics.covered += 1;
                    if void {
                        metrics.void_covered += 1;
                    } else {
                        let expected = grid.expected(col, global_row, resolution);
                        let (selected, selection) = select_surface_height(hit, expected);
                        heights[index] = selected;
                        match selection {
                            SurfaceSelection::FillBelow => metrics.filled_below += 1,
                            SurfaceSelection::FillAbove => metrics.filled_above += 1,
                            SurfaceSelection::KeepNoGrid => metrics.kept_no_grid += 1,
                            SurfaceSelection::Keep => {}
                        }
                    }
                } else if !void
                    && let Some((centre, _)) = grid.expected(col, global_row, resolution)
                {
                    heights[index] = centre;
                    metrics.covered += 1;
                    metrics.filled_no_hit += 1;
                }
                let selected = heights[index];
                if selected.is_finite()
                    && range_sample(global_row * resolution + col, sample_stride)
                {
                    metrics.samples.push(selected);
                }
            }
        }
        let file_name = format!("heights-{strip:03}.bin.z");
        let strip_path = dest.join(&file_name);
        if heights.iter().all(|h| !h.is_finite()) {
            std::fs::write(&strip_path, []).map_err(|e| e.to_string())?;
        } else {
            let mut encoder = flate2::write::ZlibEncoder::new(
                std::io::BufWriter::new(
                    std::fs::File::create(&strip_path).map_err(|e| e.to_string())?,
                ),
                flate2::Compression::fast(),
            );
            let mut row_bytes = Vec::with_capacity(resolution * 4);
            for row in heights.chunks(resolution) {
                row_bytes.clear();
                for height in row {
                    row_bytes.extend_from_slice(&quantize_mm(*height).to_le_bytes());
                }
                encoder.write_all(&row_bytes).map_err(|e| e.to_string())?;
            }
            encoder.finish().map_err(|e| e.to_string())?;
        }
        let bytes = std::fs::metadata(&strip_path).map(|m| m.len()).unwrap_or(0);
        compressed_bytes += bytes;
        strip_records.push(StripRecord {
            file: file_name,
            rows: core_rows,
            bytes,
        });
    }
    metrics.raster_seconds = raster_started.elapsed().as_secs_f64();
    if metrics.covered == 0 {
        return Err("the imported mesh produced no surface heights".into());
    }
    let manifest = Manifest {
        version: SIDECAR_VERSION,
        resolution,
        strip_rows,
        strips: strip_records,
        memory_mb: budget.megabytes,
        world_size: meta.world_size,
        origin: meta.origin,
        profile_width: meta.width,
        profile_height: meta.height,
        cell_metres: meta.world_size / meta.width as f32,
        mesh_signature: signatures.mesh,
        surface_signature: signatures.surface,
        initial_preset: DepthPreset::DesktopClassic.label().into(),
        void_semantics: VOID_SEMANTICS.into(),
        coverage_pixels: metrics.covered,
        void_coverage_pixels: metrics.void_covered,
        filled_below_pixels: metrics.filled_below,
        filled_above_pixels: metrics.filled_above,
        filled_no_hit_pixels: metrics.filled_no_hit,
        compressed_bytes,
        triangles: metrics.triangles,
        seam_welded_vertices: metrics.seam_welded_vertices,
        seam_welded_tiles: metrics.seam_welded_tiles,
    };
    std::fs::write(
        dest.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    progress(1.0, "Mesh Depth: sidecar ready");
    Ok((manifest, metrics))
}

/// Generate and publish the sidecar for one map profile inside the
/// chosen data directory. Failure leaves any previous sidecar in
/// place; the caller decides whether that fails its operation
/// (explicit generation) or only warns (map import).
#[cfg(test)]
pub(crate) fn generate(
    root: &Path,
    options: GenerateOptions,
    progress: &mut dyn FnMut(f32, &str),
    cancelled: &AtomicBool,
) -> Result<Manifest, String> {
    let options = options.sanitized();
    if !root.join("mesh3d/terrain.bin").is_file() && !root.join("mesh3d/index.json").is_file() {
        return Err("No Terrain Mesh".into());
    }
    if !root.join("biomes.bin").is_file() || !root.join("depth-surface.bin").is_file() {
        return Err("No Terrain Grid".into());
    }
    let (meta, biomes, grid) = load_profile(root)?;
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let temporary = root.join(format!(
        ".mesh-depth.tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&temporary);
    let result = (|| {
        let dest = temporary.join("sidecar");
        let scratch = temporary.join("bin");
        let (manifest, _) = generate_into(
            root,
            &meta,
            &biomes,
            &grid,
            &dest,
            &scratch,
            options.resolution,
            MemoryBudget {
                megabytes: options.memory_mb,
            },
            progress,
            cancelled,
        )?;
        let current = signatures(root, &meta)?;
        if current.mesh != manifest.mesh_signature || current.surface != manifest.surface_signature
        {
            return Err("map import changed during Mesh Depth generation".into());
        }
        // A composed view links mesh-depth to the pair artifact;
        // publish through the link so the artifact is updated.
        let target = sidecar_dir(root);
        let target =
            if std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.file_type().is_symlink()) {
                target.canonicalize().unwrap_or(target)
            } else {
                target
            };
        let backup = temporary.join("previous");
        if target.is_dir() {
            std::fs::rename(&target, &backup).map_err(|e| e.to_string())?;
        }
        if let Err(error) = std::fs::rename(&dest, &target) {
            if backup.is_dir() {
                let _ = std::fs::rename(&backup, &target);
            }
            return Err(error.to_string());
        }
        Ok(manifest)
    })();
    let _ = std::fs::remove_dir_all(&temporary);
    result
}

/// One shading request against a sidecar. `rect` is
/// `[x, y, width, height]` in north-up output pixels of an
/// `output_side` square image, so desktop (full sidecar side, or
/// the GPU texture cap), web (1024/2048/4096) and export blocks all
/// shade through the same code and preset maths. Relief is always
/// sampled from the full-resolution sidecar heights, never from a
/// downsampled raster.
pub(crate) struct ShadeRequest<'a> {
    pub(crate) meta: &'a Metadata,
    pub(crate) surface_heights: &'a [f32],
    pub(crate) regions: &'a [u16],
    pub(crate) names: &'a [String],
    pub(crate) params: DepthParams,
    pub(crate) neutral: bool,
    /// Biome Shading strength frozen by the caller.
    pub(crate) biome_shading: f32,
    pub(crate) output_side: usize,
    pub(crate) rect: [usize; 4],
    /// Transparent no-hit background instead of the map background
    /// colour. Export uses this to keep GPU terrain where the
    /// sidecar has no height; desktop and web use opaque.
    pub(crate) background_alpha: bool,
}

fn load_rows(sidecar: &Sidecar, row_start: usize, row_end: usize) -> Result<Vec<f32>, String> {
    let resolution = sidecar.manifest.resolution;
    let mut heights = vec![f32::NAN; (row_end - row_start) * resolution];
    for (strip, record) in sidecar.manifest.strips.iter().enumerate() {
        let strip_start = strip * sidecar.manifest.strip_rows;
        let strip_end = strip_start + record.rows;
        let overlap_start = strip_start.max(row_start);
        let overlap_end = strip_end.min(row_end);
        if overlap_start >= overlap_end || record.bytes == 0 {
            continue;
        }
        let bytes = std::fs::read(sidecar.dir.join(&record.file))
            .map_err(|e| format!("Mesh Depth strip {}: {e}", record.file))?;
        if bytes.len() as u64 != record.bytes {
            return Err(format!(
                "Mesh Depth strip {} has the wrong size",
                record.file
            ));
        }
        let mut raw = Vec::with_capacity(record.rows * resolution * 4);
        flate2::read::ZlibDecoder::new(&bytes[..])
            .read_to_end(&mut raw)
            .map_err(|e| format!("Mesh Depth strip {}: {e}", record.file))?;
        if raw.len() != record.rows * resolution * 4 {
            return Err(format!(
                "Mesh Depth strip {} does not match the manifest",
                record.file
            ));
        }
        for row in overlap_start..overlap_end {
            let src = (row - strip_start) * resolution * 4;
            let dst = (row - row_start) * resolution;
            for col in 0..resolution {
                let value =
                    i32::from_le_bytes(raw[src + col * 4..src + col * 4 + 4].try_into().unwrap());
                heights[dst + col] = dequantize_mm(value);
            }
        }
    }
    Ok(heights)
}

/// Averaged biome pigment channels at profile resolution, using the
/// same 5 × 5 triangular kernel as the height-grid renderer.
fn pigment_channels(meta: &Metadata, regions: &[u16], workers: usize) -> Vec<[u8; 3]> {
    let mut out = vec![[128u8; 3]; meta.width * meta.height];
    let band_rows = meta.height.div_ceil(workers.max(1));
    let mut bands: Vec<&mut [[u8; 3]]> = out.chunks_mut(band_rows * meta.width).collect();
    std::thread::scope(|scope| {
        for (band, chunk) in bands.iter_mut().enumerate() {
            scope.spawn(move || {
                for (local_row, row) in chunk.chunks_mut(meta.width).enumerate() {
                    let y = band * band_rows + local_row;
                    for (x, pixel) in row.iter_mut().enumerate() {
                        let mut rgb = [0.0f32; 3];
                        let mut total = 0.0f32;
                        for oy in -2isize..=2 {
                            for ox in -2isize..=2 {
                                let xx =
                                    (x as isize + ox).clamp(0, meta.width as isize - 1) as usize;
                                let yy =
                                    (y as isize + oy).clamp(0, meta.height as isize - 1) as usize;
                                let region = regions[yy * meta.width + xx];
                                if region == REGION_NONE {
                                    continue;
                                }
                                let weight = ((3 - ox.abs()) * (3 - oy.abs())) as f32;
                                let colour = crate::map_screen::color(region as usize);
                                rgb[0] += colour.r() as f32 * weight;
                                rgb[1] += colour.g() as f32 * weight;
                                rgb[2] += colour.b() as f32 * weight;
                                total += weight;
                            }
                        }
                        if total > 0.0 {
                            *pixel = [
                                (rgb[0] / total).clamp(0.0, 255.0) as u8,
                                (rgb[1] / total).clamp(0.0, 255.0) as u8,
                                (rgb[2] / total).clamp(0.0, 255.0) as u8,
                            ];
                        }
                    }
                }
            });
        }
    });
    out
}

pub(crate) fn shade_block(
    sidecar: &Sidecar,
    request: &ShadeRequest<'_>,
) -> Result<Vec<Color32>, String> {
    let meta = request.meta;
    let params = request.params.sanitized();
    let resolution = sidecar.manifest.resolution;
    let [rect_x, rect_y, rect_w, rect_h] = request.rect;
    if request.output_side == 0
        || rect_w == 0
        || rect_h == 0
        || rect_x + rect_w > request.output_side
        || rect_y + rect_h > request.output_side
        || request.surface_heights.len() != meta.width * meta.height
        || request.regions.len() != meta.width * meta.height
        || sidecar.manifest.world_size != meta.world_size
        || sidecar.manifest.origin != meta.origin
        || sidecar.manifest.profile_width != meta.width
        || sidecar.manifest.profile_height != meta.height
    {
        return Err("Mesh Depth shading request does not match the sidecar".into());
    }
    // Relief range from the height grid, as in the prototype, so
    // mesh and grid tones compare and presets keep the range they
    // were tuned against. Void exclusion in the parameters controls
    // the range only; finite void terrain still shades.
    let range = maps::terrain_range_with(
        request.surface_heights,
        request.regions,
        request.names,
        params,
    );
    let budget = MemoryBudget {
        megabytes: sidecar.manifest.memory_mb.clamp(128, 4096),
    };
    let workers = budget.workers();
    let pigment = (!request.neutral && rect_w * rect_h > 1_000_000)
        .then(|| pigment_channels(meta, request.regions, workers));
    let pixel = meta.world_size / resolution as f32;
    let shader = maps::ReliefShader::new_with_pixel(pixel, range, params);
    let smooth_radius = smooth_radius_px(pixel);
    let halo = halo_rows(params, resolution, meta.world_size) + smooth_radius;
    let background = if request.background_alpha {
        Color32::TRANSPARENT
    } else {
        Color32::from_rgb(6, 21, 33)
    };
    let mut output = vec![background; rect_w * rect_h];
    // Partition output rows so each loaded sidecar strip stays near
    // the generation strip height, whatever the output side is.
    let core_rows_target = budget.strip_rows(resolution, 0).max(64);
    let output_rows_per_strip =
        ((core_rows_target * request.output_side) / resolution).clamp(1, rect_h);
    let mut output_y = 0usize;
    while output_y < rect_h {
        let rows_here = output_rows_per_strip.min(rect_h - output_y);
        let sidecar_row = |top: usize| -> usize {
            let south = request.output_side - 1 - top;
            ((south as f64 + 0.5) * resolution as f64 / request.output_side as f64) as usize
        };
        let first_top = rect_y + output_y;
        let last_top = rect_y + output_y + rows_here - 1;
        let core_start = sidecar_row(last_top).min(resolution - 1);
        let core_end = (sidecar_row(first_top) + 1).min(resolution);
        let ext_start = core_start.saturating_sub(halo);
        let ext_end = (core_end + halo).min(resolution);
        let heights = load_rows(sidecar, ext_start, ext_end)?;
        let heights = smooth_heights(
            &heights,
            resolution,
            ext_end - ext_start,
            smooth_radius,
            workers,
        );
        let band_rows = rows_here.div_ceil(workers.max(1));
        let mut bands: Vec<&mut [Color32]> = output
            [output_y * rect_w..(output_y + rows_here) * rect_w]
            .chunks_mut(band_rows * rect_w)
            .collect();
        std::thread::scope(|scope| {
            for (band, chunk) in bands.iter_mut().enumerate() {
                let heights = &heights;
                let pigment = &pigment;
                scope.spawn(move || {
                    for (local_row, row) in chunk.chunks_mut(rect_w).enumerate() {
                        let top = rect_y + output_y + band * band_rows + local_row;
                        let south = request.output_side - 1 - top;
                        let centre_row = (((south as f64 + 0.5) * resolution as f64
                            / request.output_side as f64)
                            as usize)
                            .min(resolution - 1);
                        let profile_y = south * meta.height / request.output_side;
                        for (local_x, pixel_out) in row.iter_mut().enumerate() {
                            let out_x = rect_x + local_x;
                            let centre_col = (((out_x as f64 + 0.5) * resolution as f64
                                / request.output_side as f64)
                                as usize)
                                .min(resolution - 1);
                            if centre_row < ext_start || centre_row >= ext_end {
                                continue;
                            }
                            let h = heights[(centre_row - ext_start) * resolution + centre_col];
                            if !h.is_finite() {
                                continue;
                            }
                            let sample = |dx: f32, dy: f32| {
                                let x =
                                    (centre_col as f32 + dx).clamp(0.0, resolution as f32 - 1.0);
                                let y = (centre_row as f32 + dy)
                                    .clamp(ext_start as f32, ext_end as f32 - 1.0);
                                let x0 = x.floor() as usize;
                                let y0 = y.floor() as usize;
                                let x1 = (x0 + 1).min(resolution - 1);
                                let y1 = (y0 + 1).min(ext_end - 1);
                                let tx = x - x0 as f32;
                                let ty = y - y0 as f32;
                                let at = |col: usize, row: usize| {
                                    let value = heights[(row - ext_start) * resolution + col];
                                    if value.is_finite() { value } else { h }
                                };
                                let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
                                let bottom = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
                                top * (1.0 - ty) + bottom * ty
                            };
                            let profile_x = out_x * meta.width / request.output_side;
                            // Depth Colouring void cells are flat,
                            // matching the height-grid raster; the
                            // trim-style mask is applied by the
                            // desktop/web/export caller as well.
                            if params.depth_colouring
                                && request
                                    .names
                                    .get(
                                        request.regions[profile_y * meta.width + profile_x]
                                            as usize,
                                    )
                                    .is_some_and(|name| maps::void_biome(name))
                            {
                                *pixel_out = Color32::from_rgb(
                                    maps::DEPTH_COLOUR_VOID[0],
                                    maps::DEPTH_COLOUR_VOID[1],
                                    maps::DEPTH_COLOUR_VOID[2],
                                );
                                continue;
                            }
                            let light = shader.value_with_sampler(h, sample);
                            if request.neutral {
                                *pixel_out = maps::depth_colour(
                                    h,
                                    light,
                                    [128.0; 3],
                                    params,
                                    true,
                                    request.biome_shading,
                                );
                                continue;
                            }
                            let channels = if let Some(pigment) = pigment {
                                let c = pigment[profile_y * meta.width + profile_x];
                                [c[0] as f32, c[1] as f32, c[2] as f32]
                            } else {
                                let mut rgb = [0.0f32; 3];
                                let mut total = 0.0f32;
                                for oy in -2isize..=2 {
                                    for ox in -2isize..=2 {
                                        let xx = (profile_x as isize + ox)
                                            .clamp(0, meta.width as isize - 1)
                                            as usize;
                                        let yy = (profile_y as isize + oy)
                                            .clamp(0, meta.height as isize - 1)
                                            as usize;
                                        let region = request.regions[yy * meta.width + xx];
                                        if region == REGION_NONE {
                                            continue;
                                        }
                                        let weight = ((3 - ox.abs()) * (3 - oy.abs())) as f32;
                                        let colour = crate::map_screen::color(region as usize);
                                        rgb[0] += colour.r() as f32 * weight;
                                        rgb[1] += colour.g() as f32 * weight;
                                        rgb[2] += colour.b() as f32 * weight;
                                        total += weight;
                                    }
                                }
                                if total > 0.0 {
                                    [rgb[0] / total, rgb[1] / total, rgb[2] / total]
                                } else {
                                    [128.0; 3]
                                }
                            };
                            *pixel_out = maps::depth_colour(
                                h,
                                light,
                                channels,
                                params,
                                false,
                                request.biome_shading,
                            );
                        }
                    }
                });
            }
        });
        output_y += rows_here;
    }
    Ok(output)
}

/// Full-image shading reading the surface grid and biomes from the
/// profile folder. Desktop background shading uses this so the UI
/// thread never clones the profile rasters into the worker.
pub(crate) fn shade_full_from_root(
    sidecar: &Sidecar,
    meta: &Metadata,
    params: DepthParams,
    neutral: bool,
    output_side: usize,
) -> Result<Vec<Color32>, String> {
    let root = &sidecar.profile_root;
    let grid = SurfaceGrid::load(root, meta)
        .ok_or("depth-surface.bin is missing or does not match map metadata")?;
    let biomes = std::fs::read(root.join("biomes.bin"))
        .map_err(|e| format!("cannot read biomes.bin: {e}"))?;
    if biomes.len() != meta.width * meta.height {
        return Err("biomes.bin does not match map metadata".into());
    }
    let regions: Vec<u16> = biomes.iter().map(|b| *b as u16).collect();
    shade_block(
        sidecar,
        &ShadeRequest {
            meta,
            surface_heights: &grid.heights,
            regions: &regions,
            names: &meta.biomes,
            params,
            neutral,
            biome_shading: maps::biome_shading(),
            output_side,
            rect: [0, 0, output_side, output_side],
            background_alpha: false,
        },
    )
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
    let mut preset = DepthPreset::DesktopClassic;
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
        root: root.ok_or("usage: --mesh-depth-prototype <map-profile-root> <output-dir> [--resolution 4096|8192|12288|16384] [--memory-mb 128..4096] [--preset desktop-new] [--crop x,z,size_m] [--no-compare]")?,
        output: output.ok_or("missing output directory")?,
        resolution,
        budget: MemoryBudget { megabytes },
        preset,
        compare_height_grid: compare,
        crop,
    })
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

/// Debug prototype CLI. It runs the same generation and shading
/// code as the in-app sidecar, writing the sidecar, triangle bins,
/// shaded PNG, height-grid comparison and metrics into the chosen
/// output folder. The default preset is Desktop Classic; Reference is
/// available with `--preset reference`.
pub(crate) fn run(args: &[String]) -> Result<String, String> {
    let options = parse_args(args)?;
    let started = Instant::now();
    let (meta, biomes, grid) = load_profile(&options.root)?;
    let params = options.preset.params();
    let resolution = options.resolution;
    std::fs::create_dir_all(&options.output).map_err(|e| e.to_string())?;
    let cache = options.output.join("mesh-depth-cache");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let cancelled = AtomicBool::new(false);
    let (manifest, metrics) = generate_into(
        &options.root,
        &meta,
        &biomes,
        &grid,
        &cache,
        &cache.join("bin"),
        resolution,
        options.budget,
        &mut |_, _| {},
        &cancelled,
    )?;
    let sidecar = Sidecar {
        profile_root: options.root.clone(),
        dir: cache.clone(),
        manifest: manifest.clone(),
    };
    let regions: Vec<u16> = biomes.iter().map(|b| *b as u16).collect();
    let range = maps::terrain_range_with(&grid.heights, &regions, &meta.biomes, params);
    let shade_started = Instant::now();
    let pixels = shade_block(
        &sidecar,
        &ShadeRequest {
            meta: &meta,
            surface_heights: &grid.heights,
            regions: &regions,
            names: &meta.biomes,
            params,
            neutral: true,
            biome_shading: 1.0,
            output_side: resolution,
            rect: [0, 0, resolution, resolution],
            background_alpha: true,
        },
    )?;
    let mut metric = DetailMetric::default();
    for row in pixels.chunks(resolution) {
        let grey: Vec<u8> = row.iter().map(|pixel| pixel.r()).collect();
        metric.add_row(&grey);
    }
    let png_path = options.output.join(format!(
        "mesh-depth-{resolution}-{}.png",
        options.preset.label().replace(' ', "-").to_lowercase()
    ));
    let png_bytes = write_png_rows(&png_path, resolution, |row, out| {
        // write_png_rows asks for southern rows; shade_block
        // returns north-up rows.
        let north = resolution - 1 - row;
        for (col, value) in out.iter_mut().enumerate() {
            *value = pixels[north * resolution + col].r();
        }
        Ok(())
    })?;
    let shade_seconds = shade_started.elapsed().as_secs_f64();
    let pixel = meta.world_size / resolution as f32;
    let mut crop_path = None;
    if let Some([cx, cz, size]) = options.crop {
        let side = ((size / pixel) as usize).clamp(16, resolution);
        let centre_col =
            (((cx - meta.origin[0]) / pixel) as isize).clamp(0, resolution as isize - 1) as usize;
        let centre_row_south =
            (((cz - meta.origin[2]) / pixel) as isize).clamp(0, resolution as isize - 1) as usize;
        let col0 = centre_col.saturating_sub(side / 2).min(resolution - side);
        let row0_south = centre_row_south
            .saturating_sub(side / 2)
            .min(resolution - side);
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
            let south = row0_south + (side - 1 - out_row);
            let north = resolution - 1 - south;
            let row: Vec<u8> = pixels[north * resolution + col0..north * resolution + col0 + side]
                .iter()
                .map(|pixel| pixel.r())
                .collect();
            writer.write_all(&row).map_err(|e| e.to_string())?;
        }
        writer.finish().map_err(|e| e.to_string())?;
        crop_path = Some(path);
    }
    let mut comparison = serde_json::Value::Null;
    if options.compare_height_grid {
        let mut grid_metric = DetailMetric::default();
        let grid_png = options.output.join(format!(
            "height-grid-{}-{}.png",
            meta.width,
            options.preset.label().replace(' ', "-").to_lowercase()
        ));
        let grid_bytes = write_png_rows(&grid_png, meta.width, |row, out| {
            for (col, pixel_out) in out.iter_mut().enumerate() {
                let h = grid.heights[row * meta.width + col];
                *pixel_out = if h.is_finite() {
                    let light = maps::relief_with(&grid.heights, &meta, col, row, range, params);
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
    let smooth_radius = smooth_radius_px(pixel);
    let mut metrics_json = serde_json::json!({
        "prototype": "mesh-depth topmost hit, grid-guided surface selection, finite void terrain preserved",
        "excluded": ["hits outside the imported surface band in non-void biomes (cave roofs, seabed under islands, spikes)"],
        "included_flag": "detail-tile terrain mesh as imported, including underground geometry where it falls inside the surface band and finite void terrain; island geometry in the terrain mesh is included",
        "resolution": resolution,
        "pixel_metres": pixel,
        "preset": options.preset.label(),
        "initial_preset": manifest.initial_preset,
        "void_semantics": manifest.void_semantics,
        "memory_budget_mb": options.budget.megabytes,
        "workers": options.budget.workers(),
        "strip_rows": manifest.strip_rows,
        "strips": manifest.strips.len(),
        "estimated_peak_bytes": options.budget.estimated_peak_bytes(resolution, manifest.strip_rows, halo_rows(params, resolution, meta.world_size) + smooth_radius),
        "triangles": metrics.triangles,
        "binned_triangle_records": metrics.binned_records,
        "bin_cache_bytes": metrics.bin_bytes,
        "coverage_pixels": metrics.covered,
        "coverage_fraction": metrics.covered as f64 / (resolution * resolution) as f64,
        "void_coverage_pixels": metrics.void_covered,
        "sidecar_raw_bytes": resolution * resolution * 4,
        "sidecar_compressed_bytes": manifest.compressed_bytes,
        "sidecar_quantization": "i32 millimetres, max error 0.5 mm, sentinel no-hit",
        "mesh_signature": manifest.mesh_signature,
        "surface_signature": manifest.surface_signature,
        "png": png_path.display().to_string(),
        "png_bytes": png_bytes,
        "crop_png": crop_path.map(|p| p.display().to_string()),
        "seconds": {
            "bin_decode_and_write": metrics.bin_seconds,
            "rasterize_and_sidecar": metrics.raster_seconds,
            "shade_and_png": shade_seconds,
            "total": started.elapsed().as_secs_f64()
        },
        "comparison": comparison
    });
    metrics_json["surface_grid_used"] = serde_json::json!(true);
    metrics_json["surface_band_margin_m"] = serde_json::json!(SURFACE_BAND_MARGIN_M);
    metrics_json["filled_below_pixels"] = serde_json::json!(metrics.filled_below);
    metrics_json["filled_above_pixels"] = serde_json::json!(metrics.filled_above);
    metrics_json["filled_no_hit_pixels"] = serde_json::json!(metrics.filled_no_hit);
    metrics_json["filled_fraction"] = serde_json::json!(
        (metrics.filled_below + metrics.filled_above + metrics.filled_no_hit) as f64
            / metrics.covered.max(1) as f64
    );
    metrics_json["kept_without_grid_pixels"] = serde_json::json!(metrics.kept_no_grid);
    metrics_json["relief_range_used"] = serde_json::json!(range);
    metrics_json["relief_range_source"] = serde_json::json!("height-grid");
    metrics_json["mesh_height_percentiles"] =
        serde_json::json!(height_percentiles(&metrics.samples));
    metrics_json["smoothing_radius_px"] = serde_json::json!(smooth_radius);
    metrics_json["smoothing_radius_m"] = serde_json::json!(smooth_radius as f32 * pixel);
    metrics_json["smoothing_height_sigma_m"] = serde_json::json!(SMOOTH_HEIGHT_SIGMA_M);
    metrics_json["seam_welded_vertices"] = serde_json::json!(metrics.seam_welded_vertices);
    metrics_json["seam_welded_tiles"] = serde_json::json!(metrics.seam_welded_tiles);
    if let Some((loads, hits)) = BoundaryWelder::cache_stats(&options.root) {
        metrics_json["seam_boundary_loads"] = serde_json::json!(loads);
        metrics_json["seam_boundary_hits"] = serde_json::json!(hits);
    }
    let metrics_path = options.output.join("mesh-depth-metrics.json");
    std::fs::write(
        &metrics_path,
        serde_json::to_string_pretty(&metrics_json).unwrap(),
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
            let halo = halo_rows(DepthPreset::DesktopNew.params(), resolution, 4096.0);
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

    #[test]
    fn status_notes_are_short() {
        assert_eq!(Status::Missing.note(), "No Mesh Depth Sidecar");
        assert_eq!(Status::Stale("x".into()).note(), "Mesh Depth Stale");
        assert_eq!(Status::Invalid("x".into()).note(), "Mesh Depth Invalid");
        assert!(
            Status::Available {
                resolution: 8192,
                bytes: 1024
            }
            .note()
            .starts_with("Mesh Depth Ready – 8192 × 8192")
        );
    }

    #[test]
    fn signatures_do_not_depend_on_root_path() {
        // Generation on the artifact root and discovery on the
        // composed view must agree.
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "width": 2, "height": 2, "world_size": 4096.0,
            "origin": [-2048.0, 0.0, -2048.0],
            "biomes": ["void"], "types": [], "sources": [],
            "slot_biomes": {}, "candidates": {}
        }))
        .unwrap();
        let mut roots = Vec::new();
        for name in ["artifact", "view"] {
            let root = std::env::temp_dir().join(format!(
                "atlas-mesh-depth-sig-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("mesh3d")).unwrap();
            std::fs::write(
                root.join("mesh3d/index.json"),
                serde_json::json!({"version":1,"tiles":[{
                    "key":"batch-0","file":"tile.bin","bounds":[0,0,0,1,1,1],
                    "vertices":3,"indices":3,"cell_metres":1.0
                }]})
                .to_string(),
            )
            .unwrap();
            std::fs::write(root.join("mesh3d/tile.bin"), b"tile").unwrap();
            std::fs::write(root.join("depth-surface.bin"), vec![0u8; 16]).unwrap();
            std::fs::write(root.join("biomes.bin"), vec![0u8; 4]).unwrap();
            roots.push(root);
        }
        let a = signatures(&roots[0], &meta).unwrap();
        let b = signatures(&roots[1], &meta).unwrap();
        assert_eq!(a.mesh, b.mesh);
        assert_eq!(a.surface, b.surface);
        // No mesh or no grids: generation fails short, discovery
        // reports missing rather than crashing.
        let empty =
            std::env::temp_dir().join(format!("atlas-mesh-depth-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(
            generate(
                &empty,
                GenerateOptions::default(),
                &mut |_, _| {},
                &AtomicBool::new(false),
            )
            .unwrap_err(),
            "No Terrain Mesh"
        );
        assert_eq!(discover(&empty, &meta).1, Status::Missing);
        for root in roots {
            std::fs::remove_dir_all(root).unwrap();
        }
        std::fs::remove_dir_all(empty).unwrap();
    }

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
                let halo = halo_rows(DepthPreset::DesktopNew.params(), resolution, 4096.0);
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

    fn synthetic_profile(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("atlas-mesh-depth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        std::fs::write(
            root.join("metadata.json"),
            r#"{"width":64,"height":64,"world_size":64.0,"origin":[-32,0,-32],"biomes":["safe","void"],"types":[],"sources":[],"slot_biomes":{},"candidates":{}}"#,
        )
        .unwrap();
        let biomes: Vec<u8> = (0..64 * 64)
            .map(|i| if i % 64 >= 32 { 1 } else { 0 })
            .collect();
        std::fs::write(root.join("biomes.bin"), biomes).unwrap();
        let grid: Vec<u8> = vec![-100.0f32; 64 * 64]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        std::fs::write(root.join("depth-surface.bin"), grid).unwrap();
        // One sloped plane over the whole world at about -10 m,
        // far above the -100 m grid: non-void pixels must fill
        // from the grid band, void pixels must keep the mesh.
        let vertices: [[f32; 3]; 4] = [
            [-32.0, -20.0, -32.0],
            [32.0, 0.0, -32.0],
            [32.0, 0.0, 32.0],
            [-32.0, -20.0, 32.0],
        ];
        let mut mesh = Vec::new();
        mesh.extend_from_slice(b"ATLAS3D1");
        mesh.extend_from_slice(&4u32.to_le_bytes());
        mesh.extend_from_slice(&6u32.to_le_bytes());
        mesh.extend_from_slice(&[0u8; 24]);
        for vertex in vertices {
            for value in vertex {
                mesh.extend_from_slice(&value.to_le_bytes());
            }
            for value in [0.0f32, 1.0, 0.0] {
                mesh.extend_from_slice(&value.to_le_bytes());
            }
        }
        for index in [0u32, 1, 2, 0, 2, 3] {
            mesh.extend_from_slice(&index.to_le_bytes());
        }
        std::fs::write(root.join("mesh3d/tile.bin"), mesh).unwrap();
        std::fs::write(
            root.join("mesh3d/index.json"),
            r#"{"version":1,"tiles":[{"key":"test","file":"tile.bin","bounds":[-32,-20,-32,32,0,32],"vertices":4,"indices":6,"cell_metres":1.0}]}"#,
        )
        .unwrap();
        root
    }

    #[test]
    fn sidecar_preserves_void_detects_stale_and_shades_presets() {
        let root = synthetic_profile("sidecar");
        let (meta, _, _) = load_profile(&root).unwrap();
        let (sidecar, status) = discover(&root, &meta);
        assert!(sidecar.is_none());
        assert_eq!(status, Status::Missing);
        assert_eq!(status.note(), "No Mesh Depth Sidecar");

        let cancelled = AtomicBool::new(false);
        let mut progress = Vec::new();
        let manifest = generate(
            &root,
            GenerateOptions {
                resolution: 4096,
                memory_mb: 128,
            },
            &mut |fraction, _| progress.push(fraction),
            &cancelled,
        )
        .unwrap();
        assert_eq!(manifest.initial_preset, "Desktop Classic");
        assert_eq!(manifest.void_semantics, "preserve-finite");
        assert!(manifest.void_coverage_pixels > 0);
        assert!(manifest.filled_above_pixels > 0);
        assert_eq!(progress.last(), Some(&1.0));

        let (sidecar, status) = discover(&root, &meta);
        assert!(status.is_available(), "{}", status.note());
        let sidecar = sidecar.unwrap();
        let regions: Vec<u16> = (0..64 * 64)
            .map(|i| if i % 64 >= 32 { 1 } else { 0 })
            .collect();
        let heights = vec![-100.0f32; 64 * 64];
        let shade = |params| {
            shade_block(
                &sidecar,
                &ShadeRequest {
                    meta: &meta,
                    surface_heights: &heights,
                    regions: &regions,
                    names: &meta.biomes,
                    params,
                    neutral: true,
                    biome_shading: 1.0,
                    output_side: 64,
                    rect: [0, 0, 64, 64],
                    background_alpha: true,
                },
            )
            .unwrap()
        };
        let desktop_new = shade(DepthPreset::DesktopNew.params());
        let reference = shade(DepthPreset::Reference.params());
        // Finite void terrain shades instead of becoming
        // background; Trim Map Edge, not the sidecar, hides it.
        let void_pixel = desktop_new[32 * 64 + 56];
        assert_ne!(void_pixel, Color32::TRANSPARENT);
        assert_ne!(desktop_new, reference);

        // A changed tile index makes the sidecar stale and the
        // caller falls back to the height grid.
        std::fs::write(
            root.join("mesh3d/index.json"),
            r#"{"version":1,"tiles":[{"key":"test","file":"tile.bin","bounds":[-32,-21,-32,32,0,32],"vertices":4,"indices":6,"cell_metres":1.0}]}"#,
        )
        .unwrap();
        let (sidecar, status) = discover(&root, &meta);
        assert!(sidecar.is_none());
        assert!(matches!(status, Status::Stale(_)), "{}", status.note());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn generation_failure_publishes_no_sidecar() {
        let root = synthetic_profile("failure");
        std::fs::remove_dir_all(root.join("mesh3d")).unwrap();
        let cancelled = AtomicBool::new(false);
        let result = generate(
            &root,
            GenerateOptions::default(),
            &mut |_, _| {},
            &cancelled,
        );
        assert!(result.is_err());
        assert!(!sidecar_dir(&root).exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prototype_defaults_to_desktop_classic() {
        let options = parse_args(&["root".into(), "out".into()]).unwrap();
        assert_eq!(options.preset, DepthPreset::DesktopClassic);
        assert_eq!(options.resolution, 8192);
        let reference = parse_args(&[
            "root".into(),
            "out".into(),
            "--preset".into(),
            "reference".into(),
        ])
        .unwrap();
        assert_eq!(reference.preset, DepthPreset::Reference);
    }
}
