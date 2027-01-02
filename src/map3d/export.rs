//! Bounded, progressive orthographic export. Render one source mesh at a time,
//! preserve depth between meshes, and stream north-up strips into a PNG.
use super::*;
use crate::maps;
use std::{
    fs::File,
    io::{BufWriter, Write},
};

/// Frozen independently of the visible map so navigation cannot alter an export.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct Options {
    /// Legacy queued profile id; new exports use grids/mesh.
    #[serde(default)]
    profile: String,
    #[serde(default)]
    grids: Option<String>,
    #[serde(default)]
    mesh: Option<String>,
    grid: bool,
    subgrid: bool,
    biome: bool,
    borders: bool,
    texture: bool,
    aurora: bool,
    model: bool,
    alien: bool,
    degasi: bool,
    wrecks: bool,
    lifepods: bool,
    props: bool,
    object_textures: bool,
    alien_texture: bool,
    degasi_texture: bool,
    only_current_layer: bool,
    floating_island: bool,
    trim_map_edge: bool,
    depth: bool,
    /// Biome Shading strength frozen when the export is queued.
    #[serde(default = "default_biome_shading")]
    biome_shading: f32,
    /// Depth shading frozen when the export is queued or started.
    /// The 3D shader applies relief, ambient, light, neutral and
    /// tone controls, with the export's Biome Map option winning
    /// over a neutral preset so biome tinting shows for every
    /// preset; raster-only sample, local, contour, edge, pigment,
    /// percentile and void controls cannot affect a mesh export
    /// equally and are retained here for the frozen record.
    depth_params: maps::DepthParams,
    /// Colour Depth for this export, mutually exclusive with the
    /// export's Biome Map option. Kept in step with
    /// `depth_params.depth_colouring` by the dialog toggles.
    colour_depth: bool,
    /// Non-Colour-Depth parameters the export restores when its
    /// Colour Depth is turned off or its Biome Map is turned on.
    previous_depth_params: maps::DepthParams,
    /// The dialog's Biome Map or Colour Depth toggle was used, so
    /// starting the export keeps the dialog's depth parameters
    /// instead of refreshing them from the shared desktop state.
    depth_params_edited: bool,
    /// Mesh Depth height source, frozen with its sidecar identity
    /// when queued. The worker revalidates the signature and fails
    /// rather than silently shading a different source.
    mesh_depth: bool,
    mesh_depth_key: String,
    mesh_depth_resolution: usize,
    exploded: bool,
    fast_png: bool,
    /// Render in smaller sections so completed parts appear in the
    /// export preview sooner and in finer pieces, at the cost of
    /// re-rendering overlapping terrain meshes more often. Set from
    /// Settings → Debug when the export is requested, then frozen.
    small_sections: bool,
    /// Maintain the live preview composite at Full debug resolution
    /// (1024) instead of the default 384. Set from Settings → Debug
    /// when the export is requested, then frozen: completed sections
    /// are streamed to the PNG and cannot be re-sampled later.
    full_preview: bool,
    /// Output pixels per source map pixel, one of `SAMPLING_SCALES`.
    /// Rendering is per-output-pixel (mesh + triplanar texture
    /// sampling in the shader), so above 1 this genuinely resolves
    /// finer texture and edge detail until the source texture and
    /// mesh resolution become the limit, rather than upscaling a
    /// finished raster.
    sampling_scale: f32,
    /// Explicit acknowledgement for very large outputs; reset
    /// whenever the scale or profile changes.
    large_acknowledged: bool,
}

/// Sampling scales offered in the export dialog.
pub(super) const SAMPLING_SCALES: [(f32, &str); 7] = [
    (0.25, "1/4×"),
    (0.5, "1/2×"),
    (1., "1×"),
    (2., "2×"),
    (4., "4×"),
    (8., "8×"),
    (16., "16×"),
];

/// Largest supported PNG side. 16× on a 4096-pixel 1 m mesh lands
/// exactly here; anything beyond is rejected rather than attempted.
const MAX_EXPORT_SIDE: usize = 65536;
/// Above this side (268 megapixels) an export needs explicit
/// acknowledgement: raw RGBA alone exceeds a gigabyte and encoding
/// can take hours.
const LARGE_EXPORT_SIDE: usize = 16384;

/// Output side for a source side at a sampling scale, or `None`
/// when the scale is not offered or the result exceeds the cap.
fn scaled_size(source_side: f64, scale: f32) -> Option<usize> {
    if !SAMPLING_SCALES.iter().any(|(v, _)| *v == scale)
        || !source_side.is_finite()
        || source_side <= 0.
    {
        return None;
    }
    let side = (source_side * scale as f64).ceil();
    if side < 1. || side > MAX_EXPORT_SIDE as f64 {
        return None;
    }
    Some(side as usize)
}

fn scale_label(scale: f32) -> &'static str {
    SAMPLING_SCALES
        .iter()
        .find(|(v, _)| *v == scale)
        .map(|(_, label)| *label)
        .unwrap_or("1×")
}

/// Inline warning shown in the export popout for extreme scales.
fn scale_warning(scale: f32) -> Option<&'static str> {
    if scale < 1. {
        Some("Low quality: below one pixel per map pixel, terrain texture detail will be lost.")
    } else if scale >= 8. {
        Some(
            "Very large export: rendering and PNG encoding can take a long time and produce a very large file.",
        )
    } else {
        None
    }
}

/// Strip height keeping the in-memory RGBA strip near 64 MiB
/// however wide the output is, so a 65536-pixel export does not
/// allocate a quarter-gigabyte strip.
fn strip_height(size: usize) -> usize {
    (64 * 1024 * 1024 / (size.max(1) * 4)).clamp(32, 1024)
}

/// Section (block) size rendered at a time. The default streams
/// wide strips; smaller sections finish sooner and in finer pieces
/// for the live preview, but every section re-renders the terrain
/// meshes overlapping it, so total export time can grow.
fn block_size(size: usize, small_sections: bool) -> [usize; 2] {
    if small_sections {
        [1024, strip_height(size).min(512)]
    } else {
        [4096, strip_height(size)]
    }
}
/// End (exclusive) of the next tile batch rendered in one paint pass.
/// One paint per tile paid full uniform/state setup per mesh and, with
/// immediate buffer destruction, could serialise CPU and GPU; batching
/// keeps the same draw order and accumulation semantics.
type DecodedTile = Result<(Mesh, Option<Vec<u8>>), String>;

fn batch_end(candidates: &[TileEntry], next: usize) -> usize {
    let mut end = next;
    let mut indices = 0usize;
    while end < candidates.len() && end - next < 16 {
        indices += candidates[end].indices;
        end += 1;
        if indices >= 3_000_000 {
            break;
        }
    }
    end
}

/// Side of the live preview composite the export worker maintains:
/// completed sections downsampled into one small image, so the queue
/// can show the actual finished parts without holding the full PNG.
const PREVIEW_SIDE: usize = 384;
/// Preview composite side under Export Progress View: Full. Still a
/// downsample of the finished image, never the full PNG in memory.
const PREVIEW_SIDE_FULL: usize = 1024;

fn preview_side(size: usize, full: bool) -> usize {
    size.clamp(
        1,
        if full {
            PREVIEW_SIDE_FULL
        } else {
            PREVIEW_SIDE
        },
    )
}

/// Loading label while an export prepares. Terrain texture data is
/// only decoded when the export actually uses it, so naming it when
/// textures are off misleads: the wait then is the terrain mesh and
/// GPU setup alone.
fn preparing_label(texture: bool) -> &'static str {
    if texture {
        "Preparing Terrain Textures…"
    } else {
        "Preparing Terrain…"
    }
}

/// Downsample one completed section into the preview composite.
/// `pixels` is the section's RGBA in GL row order (bottom row
/// first); the section sits at (`x`, `y`) in north-up output
/// pixels. Preview pixels whose centre falls in the section take
/// the nearest source pixel, composited over the not-started
/// colour so completed-but-transparent areas stay visible.
/// Untouched preview pixels keep alpha 0: not completed yet.
#[allow(clippy::too_many_arguments)]
fn paint_preview(
    preview: &mut [u8],
    side: usize,
    size: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    pixels: &[u8],
) {
    if side == 0 || size == 0 || width == 0 || height == 0 {
        return;
    }
    let range = |start: usize, len: usize| {
        let lo = ((start as f64 * side as f64 / size as f64) - 0.5).ceil();
        let hi = (((start + len) as f64 * side as f64 / size as f64) - 0.5).ceil();
        (lo.clamp(0., side as f64) as usize)..(hi.clamp(0., side as f64) as usize)
    };
    for py in range(y, height) {
        let src_top = (((py as f64 + 0.5) * size as f64 / side as f64) as usize)
            .saturating_sub(y)
            .min(height - 1);
        for px in range(x, width) {
            let src_x = (((px as f64 + 0.5) * size as f64 / side as f64) as usize)
                .saturating_sub(x)
                .min(width - 1);
            let src = ((height - 1 - src_top) * width + src_x) * 4;
            let dst = (py * side + px) * 4;
            if src + 4 > pixels.len() || dst + 4 > preview.len() {
                continue;
            }
            let alpha = pixels[src + 3] as f32 / 255.;
            for (c, base) in [16., 34., 48.].iter().enumerate() {
                preview[dst + c] =
                    (pixels[src + c] as f32 * alpha + base * (1. - alpha)).round() as u8;
            }
            preview[dst + 3] = 255;
        }
    }
}

fn default_biome_shading() -> f32 {
    1.0
}
impl Default for Options {
    fn default() -> Self {
        Self {
            profile: String::new(),
            grids: None,
            mesh: None,
            grid: false,
            subgrid: false,
            biome: true,
            borders: false,
            texture: true,
            aurora: false,
            model: false,
            alien: false,
            degasi: false,
            wrecks: false,
            lifepods: false,
            props: false,
            object_textures: false,
            alien_texture: false,
            degasi_texture: false,
            only_current_layer: false,
            floating_island: true,
            trim_map_edge: false,
            depth: true,
            biome_shading: 1.0,
            depth_params: maps::DepthParams::default(),
            colour_depth: false,
            previous_depth_params: maps::DepthParams::default(),
            depth_params_edited: false,
            mesh_depth: false,
            mesh_depth_key: String::new(),
            mesh_depth_resolution: 0,
            exploded: true,
            fast_png: true,
            small_sections: false,
            full_preview: false,
            sampling_scale: 1.,
            large_acknowledged: false,
        }
    }
}
impl Options {
    /// Selected Terrain Grid + Terrain Mesh, deriving both from a
    /// legacy queued profile id when needed.
    fn pair(&self) -> (Option<String>, Option<String>) {
        if self.grids.is_some() || self.mesh.is_some() {
            return (self.grids.clone(), self.mesh.clone());
        }
        if self.profile.is_empty() || self.profile == "legacy" {
            return (None, None);
        }
        (
            crate::map_artifacts::grid_id_for(&self.profile),
            crate::map_artifacts::option(&self.profile).map(|_| self.profile.clone()),
        )
    }
    /// The export's Biome Map, Colour Depth and depth parameters
    /// as one state, with the same transitions as the desktop map.
    /// Dialog toggles change only this export, never the desktop.
    fn colour_depth_state(&self) -> maps::ColourDepthState {
        maps::ColourDepthState::new(self.biome, self.depth_params, self.previous_depth_params)
    }
    fn apply_colour_depth_state(&mut self, state: maps::ColourDepthState) {
        self.biome = state.biome_map;
        self.depth_params = state.params;
        self.colour_depth = state.colour_depth();
        self.previous_depth_params = state.previous;
        self.depth_params_edited = true;
    }
    fn set_biome(&mut self, enabled: bool) {
        let mut state = self.colour_depth_state();
        state.set_biome_map(enabled);
        self.apply_colour_depth_state(state);
    }
    fn set_colour_depth(&mut self, enabled: bool) {
        let mut state = self.colour_depth_state();
        state.set_colour_depth(enabled);
        self.apply_colour_depth_state(state);
        if enabled {
            self.depth = true;
        }
    }
    /// Whether any object-render option is on. The export worker uses
    /// this to re-enable object renders for the frozen configuration,
    /// whose options were already gated when it was queued.
    fn object_renders(&self) -> bool {
        self.model
            || self.alien
            || self.degasi
            || self.wrecks
            || self.lifepods
            || self.props
            || self.object_textures
            || self.alien_texture
            || self.degasi_texture
    }
    /// Copy with every object-render option cleared, for freezing a
    /// configuration while object renders are disabled. The dialog's
    /// own options keep their values for when the feature returns.
    fn gated(
        mut self,
        object_renders_enabled: bool,
        capabilities: crate::Capabilities,
        mesh_depth_enabled: bool,
    ) -> Self {
        let (grids, mesh) = self.pair();
        self.grids = grids;
        self.mesh = mesh;
        if self.grids.is_none() {
            self.biome = false;
            self.depth = false;
            // No grid raster means no Colour Depth in the frozen
            // export; restore the previous parameters with it.
            if self.colour_depth {
                self.depth_params = maps::ColourDepthState::restorable(self.previous_depth_params);
            }
            self.colour_depth = false;
            self.borders = false;
            self.trim_map_edge = false;
            self.floating_island = false;
            self.only_current_layer = false;
            self.mesh_depth = false;
        }
        if self.mesh.is_none() {
            self.texture = false;
            self.mesh_depth = false;
        }
        // Mini2 texture mapping is not offered: a saved or
        // queued texture option for a Mini2 mesh is stripped.
        if self
            .mesh
            .as_deref()
            .is_some_and(|mesh| !crate::map_artifacts::mapping_offered(mesh))
        {
            self.texture = false;
        }
        if self.texture && self.mesh_depth {
            self.mesh_depth = false;
            self.mesh_depth_key.clear();
            self.mesh_depth_resolution = 0;
        }
        if !mesh_depth_enabled {
            self.mesh_depth = false;
            self.mesh_depth_key.clear();
            self.mesh_depth_resolution = 0;
        }
        // Game-specific features never freeze into a configuration for
        // a game that does not have them, even if dialog state carried
        // over from the other game.
        if !capabilities.floating_island {
            self.floating_island = false;
        }
        if !capabilities.aurora {
            self.aurora = false;
            self.model = false;
            self.exploded = false;
        }
        if !object_renders_enabled {
            self.model = false;
            self.alien = false;
            self.degasi = false;
            self.wrecks = false;
            self.lifepods = false;
            self.props = false;
            self.object_textures = false;
            self.alien_texture = false;
            self.degasi_texture = false;
        }
        self
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Configuration {
    core: PathBuf,
    root: PathBuf,
    destination: PathBuf,
    /// Numeric layer id on the wire; converted to `MapLayer` by the
    /// worker, which rejects unknown ids instead of indexing blindly.
    layer: usize,
    /// This game's name for the layer, for the queue display: the
    /// queue has no metadata to name it from.
    #[serde(default)]
    layer_name: String,
    cave: usize,
    height: f32,
    biome: bool,
    depth: bool,
    #[serde(default)]
    options: Options,
}

/// Where an export currently is, for the Export Progress View debug
/// option. Coordinates are output pixels, origin top-left (north-up),
/// matching the finished PNG. Completed area is everything above the
/// current strip plus the current strip left of the current block:
/// exports stream in that order, so no per-block list is needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct ExportVisual {
    pub(super) size: usize,
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
    pub(super) mesh_next: usize,
    pub(super) mesh_total: usize,
    /// Section (block) grid size, for the Full progress view.
    pub(super) block_width: usize,
    pub(super) block_height: usize,
    pub(super) started: bool,
    /// Live preview composite identity: side in pixels and a
    /// revision that increments per completed section. The pixels
    /// travel in `preview.rgba` beside `status.json`, written
    /// before the status that references them.
    pub(super) preview_side: usize,
    pub(super) preview_revision: u64,
}
impl ExportVisual {
    fn phase(&self) -> &'static str {
        if !self.started {
            "Preparing Section"
        } else if self.mesh_next < self.mesh_total {
            "Rendering Section"
        } else {
            "Resolving and Encoding"
        }
    }
    /// (completed, total) section counts on the block grid. The
    /// current section counts as completed once it is no longer
    /// current, matching the preview composite.
    fn section_counts(&self) -> (usize, usize) {
        if self.size == 0 || self.block_width == 0 || self.block_height == 0 {
            return (0, 0);
        }
        let cols = self.size.div_ceil(self.block_width);
        let rows = self.size.div_ceil(self.block_height);
        let done_rows = (self.y / self.block_height).min(rows);
        let done_cols = (self.x / self.block_width).min(cols);
        ((done_rows * cols + done_cols).min(cols * rows), cols * rows)
    }
    /// Completed rectangles as (x, y, width, height) in output pixels.
    fn completed_rects(&self) -> Vec<(usize, usize, usize, usize)> {
        let mut rects = Vec::new();
        if self.y > 0 {
            rects.push((0, 0, self.size, self.y.min(self.size)));
        }
        if self.x > 0 && self.y < self.size {
            rects.push((0, self.y, self.x.min(self.size), self.height));
        }
        rects
    }
}

/// This game's display name for the atlas's current layer, naming
/// the small-cave group in that mode.
fn export_layer_name(atlas: &Atlas) -> String {
    if atlas.layer == MapLayer::SmallCaves {
        atlas
            .meta
            .small_cave_names()
            .get(atlas.cave_step)
            .cloned()
            .unwrap_or_else(|| "Cave".into())
    } else {
        atlas.meta.layer_name(atlas.layer)
    }
}

/// A child process owns all export decoding, PNG compression and OpenGL work.
/// It never reads UI preferences or writes user markers/save selections.
/// A preview composite read from the export worker.
#[derive(Clone)]
struct PreviewData {
    /// Unique per export (the worker directory), so revisions from
    /// different exports never collide in the texture cache.
    id: String,
    revision: u64,
    side: usize,
    pixels: Vec<u8>,
}

pub(super) struct Background {
    child: std::process::Child,
    directory: PathBuf,
    destination: PathBuf,
    progress: f32,
    message: String,
    visual: Option<ExportVisual>,
    preview: Option<PreviewData>,
    /// Frozen terrain-textures choice, for honest preparing labels
    /// before the worker reports a visual.
    texture: bool,
    started: std::time::Instant,
}
fn create_private_export_directory(directory: &Path) -> Result<(), String> {
    // Apply mode at creation, before any request or log is written. Windows
    // inherits the current user's TEMP directory access controls.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory).map_err(|e| e.to_string())
}

/// Read the worker's preview composite, deriving its side from
/// the file length. Used after the worker exits: the final status
/// carries no visual, so its preview revision never reaches the
/// parent through `status.json`, and without this read the last
/// completed section is missing from the finished preview.
fn read_preview_file(directory: &Path, revision: u64) -> Option<PreviewData> {
    let pixels = std::fs::read(directory.join("preview.rgba")).ok()?;
    if pixels.is_empty() || pixels.len() % 4 != 0 {
        return None;
    }
    let side = (pixels.len() / 4).isqrt();
    if side == 0 || side > PREVIEW_SIDE_FULL || side * side * 4 != pixels.len() {
        return None;
    }
    Some(PreviewData {
        id: directory.display().to_string(),
        revision,
        side,
        pixels,
    })
}

impl Background {
    fn spawn(config: Configuration) -> Result<Self, String> {
        Self::spawn_at(config, &std::env::current_exe().map_err(|e| e.to_string())?)
    }
    fn spawn_at(config: Configuration, executable: &Path) -> Result<Self, String> {
        let destination = config.destination.clone();
        let texture = config.options.texture;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        // Export work stays inside the Atlas root, not system temp,
        // so a custom data directory contains it too.
        let parent = crate::setup::app_dir().join("export-work");
        std::fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
        let directory = parent.join(format!("atlas-png-{}-{stamp}", std::process::id()));
        create_private_export_directory(&directory)?;
        let spawn = (|| {
            let path = directory.join("request.json");
            std::fs::write(
                &path,
                serde_json::to_vec(&config).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let log = File::create(directory.join("worker.log")).map_err(|e| e.to_string())?;
            let mut command = crate::process::command(executable);
            command.arg("--atlas-export-worker").arg(path);
            if let Some(log) = crate::runtime_log::path() {
                command.arg(format!("--log={}", log.display()));
            }
            command
                .stdin(std::process::Stdio::null())
                .stdout(log.try_clone().map_err(|e| e.to_string())?)
                .stderr(log);
            command.spawn().map_err(|e| e.to_string())
        })();
        match spawn {
            Ok(child) => Ok(Self {
                child,
                directory,
                destination,
                progress: 0.,
                message: "Preparing Terrain…".into(),
                visual: None,
                preview: None,
                texture,
                started: std::time::Instant::now(),
            }),
            Err(e) => {
                let _ = std::fs::remove_dir_all(directory);
                Err(e)
            }
        }
    }
    fn poll(&mut self, want_preview: bool) -> Result<Option<String>, String> {
        let status = std::fs::read(self.directory.join("status.json"))
            .ok()
            .and_then(|v| serde_json::from_slice::<serde_json::Value>(&v).ok());
        if let Some(status) = &status {
            self.progress = status["progress"].as_f64().unwrap_or(0.) as f32;
            self.message = status["message"].as_str().unwrap_or("Exporting…").into();
            if let Ok(visual) = serde_json::from_value::<ExportVisual>(status["visual"].clone())
                && visual.size > 0
            {
                self.visual = Some(visual);
            }
        }
        // Only read the preview composite while the queue window is
        // open; a later open catches up to the newest revision.
        if want_preview
            && let Some(visual) = self.visual
            && visual.preview_side > 0
            && visual.preview_side <= PREVIEW_SIDE_FULL
            && self
                .preview
                .as_ref()
                .is_none_or(|p| p.revision != visual.preview_revision)
            && let Ok(pixels) = std::fs::read(self.directory.join("preview.rgba"))
            && pixels.len() == visual.preview_side * visual.preview_side * 4
        {
            self.preview = Some(PreviewData {
                id: self.directory.display().to_string(),
                revision: visual.preview_revision,
                side: visual.preview_side,
                pixels,
            });
        }
        if let Some(exit) = self.child.try_wait().map_err(|e| e.to_string())? {
            // Re-read after exit so a final status written between the earlier read
            // and process termination cannot be mistaken for an export failure.
            let status = std::fs::read(self.directory.join("status.json"))
                .ok()
                .and_then(|v| serde_json::from_slice::<serde_json::Value>(&v).ok());
            if let Some(message) = status.as_ref().and_then(|v| v["message"].as_str()) {
                self.message = message.into();
            }
            // The final preview (including the last section) is on
            // disk before the success status, but that status has
            // no visual/revision, and the queue may have been
            // closed while exporting. Always take the finished
            // composite so the preview shows the whole image.
            if status.as_ref().is_some_and(|v| v["success"] == true)
                && let Some(preview) = read_preview_file(
                    &self.directory,
                    self.preview.as_ref().map_or(1, |p| p.revision + 1),
                )
            {
                self.preview = Some(preview);
            }
            return if status.as_ref().is_some_and(|v| v["success"] == true) && exit.success() {
                Ok(Some(self.message.clone()))
            } else {
                let log =
                    std::fs::read_to_string(self.directory.join("worker.log")).unwrap_or_default();
                let detail = log
                    .lines()
                    .rev()
                    .take(6)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                Err(format!(
                    "PNG export stopped: {}{}",
                    self.message,
                    if detail.is_empty() {
                        String::new()
                    } else {
                        format!("\n{detail}")
                    }
                ))
            };
        }
        Ok(None)
    }
}
impl Drop for Background {
    fn drop(&mut self) {
        // Cancelling or quitting Atlas must not leave a hidden renderer behind.
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(
            self.destination
                .with_extension(format!("png.{}.part", self.child.id())),
        );
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Write worker progress/preview files. Called from inside the render
/// loop so a long worker budget still reports several times a second;
/// the parent only ever reads these files, never the hidden window.
fn write_export_status(path: &Path, job: &Job, preview_written: &mut u64) {
    if job.preview_revision != *preview_written && !job.preview_pixels.is_empty() {
        let preview = path.with_file_name("preview.rgba");
        let temporary = path.with_file_name("preview.rgba.part");
        if std::fs::write(&temporary, &job.preview_pixels).is_ok()
            && std::fs::rename(&temporary, &preview).is_ok()
        {
            *preview_written = job.preview_revision;
        }
    }
    let _ = std::fs::write(
        path,
        serde_json::json!({
            "progress": job.progress(),
            "message": format!("{} × {} pixels", job.size, job.size),
            "success": false,
            "visual": job.visual(),
        })
        .to_string(),
    );
}

struct Worker {
    viewer: Viewer,
    atlas: Atlas,
    status: PathBuf,
    texture: bool,
    stopped: bool,
    status_updated: std::time::Instant,
    /// Latest preview composite copied from the job, written beside
    /// the status file. Kept here so the final section's preview
    /// can still be written after the job itself is gone.
    preview_pixels: Vec<u8>,
    preview_revision: u64,
    preview_written: u64,
}
impl eframe::App for Worker {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if self.stopped {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        self.viewer.export_ui(ctx, frame, &mut self.atlas);
        if let Some(ExportState::Rendering(job)) = &self.viewer.export
            && job.preview_revision != self.preview_revision
        {
            self.preview_pixels.clone_from(&job.preview_pixels);
            self.preview_revision = job.preview_revision;
        }
        let (progress, message, finished, success, visual) = match &self.viewer.export {
            Some(ExportState::Rendering(job)) => (
                job.progress(),
                format!("{} × {} pixels", job.size, job.size),
                false,
                false,
                Some(job.visual()),
            ),
            Some(ExportState::Message(message)) => (
                1.,
                message.clone(),
                true,
                message.starts_with("Saved "),
                None,
            ),
            _ => (0., preparing_label(self.texture).into(), false, false, None),
        };
        // The parent tolerates an incomplete read; replace a small status file per update.
        if finished || self.status_updated.elapsed() >= std::time::Duration::from_millis(200) {
            // Preview first, so a status never references a revision
            // whose pixels are not on disk yet. Written via a
            // temporary name and renamed, so reads are never torn.
            // The final section completes inside export_ui, which
            // writes that preview itself before leaving Rendering;
            // this worker's copy is then one revision stale and
            // must not overwrite the finished composite.
            if self.preview_revision != self.preview_written
                && self.preview_revision > self.viewer.export_preview_written
                && !self.preview_pixels.is_empty()
            {
                let preview = self.status.with_file_name("preview.rgba");
                let temporary = self.status.with_file_name("preview.rgba.part");
                if std::fs::write(&temporary, &self.preview_pixels).is_ok()
                    && std::fs::rename(&temporary, &preview).is_ok()
                {
                    self.preview_written = self.preview_revision;
                }
            }
            let _ = std::fs::write(
                &self.status,
                serde_json::json!({"progress":progress,"message":message,"success":success,"visual":visual})
                    .to_string(),
            );
            self.status_updated = std::time::Instant::now();
        }
        if finished {
            self.stopped = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        if let Some(gl) = gl {
            self.viewer.destroy(gl);
        }
    }
}

/// Internal executable mode: a hidden window provides an independent cross-platform
/// graphics context. Normal Atlas navigation and its GPU are never borrowed.
pub fn run_export_worker(path: Option<PathBuf>) -> eframe::Result {
    let load = || -> Result<(PathBuf, Configuration), std::io::Error> {
        let path = path.ok_or_else(|| std::io::Error::other("Missing PNG export request"))?;
        let config =
            serde_json::from_slice(&std::fs::read(&path)?).map_err(std::io::Error::other)?;
        Ok((path, config))
    };
    let (path, config) = load().map_err(|e| eframe::Error::AppCreation(Box::new(e)))?;
    let status = path.with_file_name("status.json");
    eframe::run_native(
        "Atlas PNG renderer",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_visible(false)
                .with_active(false)
                .with_taskbar(false)
                .with_decorations(false)
                .with_position([-32000., -32000.])
                .with_inner_size([64., 64.]),
            run_and_return: true,
            ..Default::default()
        },
        Box::new(move |cc| {
            assets::load_directory(&config.core).map_err(std::io::Error::other)?;
            maps::set_previous_depth_params(config.options.previous_depth_params);
            maps::set_depth_params(config.options.depth_params);
            maps::set_biome_shading(config.options.biome_shading);
            let mut atlas = Atlas::from_context(&cc.egui_ctx);
            // Always apply the composed view, even when it is the
            // core folder, so availability flags are correct.
            atlas
                .select_map_profile(&cc.egui_ctx, &config.root)
                .map_err(std::io::Error::other)?;
            let (grids, mesh) = config.options.pair();
            atlas.selected_terrain_grids = grids;
            atlas.selected_terrain_mesh = mesh;
            atlas.layer = MapLayer::from_index(config.layer)
                .ok_or_else(|| std::io::Error::other("Unknown map layer in export request"))?;
            if !atlas.grids_available {
                atlas.layer = MapLayer::Surface;
            }
            if atlas.layer.is_biome() {
                atlas.biome_step = atlas.layer;
            }
            atlas.small_caves = !atlas.layer.is_major();
            atlas.cave_step = config.cave;
            atlas.cave_height = config.height;
            atlas.biome_map = config.biome && !config.options.colour_depth && atlas.grids_available;
            atlas.depth_view = config.depth && atlas.grids_available;
            atlas.terrain_colours = config.options.texture && atlas.terrain_textures_available;
            atlas.biome_borders = config.options.borders;
            atlas.grids.grid = config.options.grid;
            atlas.aurora_visible = config.options.aurora;
            atlas.aurora_texture = config.options.model;
            atlas.render_wrecks = config.options.wrecks;
            atlas.render_lifepods = config.options.lifepods;
            atlas.render_props = config.options.props;
            atlas.object_textures = config.options.object_textures;
            atlas.alien_bases = config.options.alien;
            atlas.degasi_bases = config.options.degasi;
            atlas.alien_base_textures = config.options.alien_texture;
            atlas.degasi_base_textures = config.options.degasi_texture;
            // Consumption sites gate on this flag, which defaults off in
            // the worker; the frozen options were gated when queued, so
            // any render option still on is meant to render.
            atlas.object_renders_enabled = config.options.object_renders();
            atlas.only_current_layer = config.options.only_current_layer;
            atlas.render_floating_island = config.options.floating_island;
            atlas.trim_map_edge = config.options.trim_map_edge;
            atlas.mesh_depth_enabled = config.options.mesh_depth;
            atlas.mesh_depth_use = config.options.mesh_depth;
            atlas.update_floating_island_bounds();
            atlas.update_floating_island_depth(&cc.egui_ctx);
            atlas.aurora_exploded = config.options.exploded;
            if atlas.grids_available && atlas.layer == MapLayer::HeightSlice {
                atlas.maps[MapLayer::HeightSlice.index()] = atlas.cave_intervals.view(
                    &cc.egui_ctx,
                    &atlas.meta,
                    &atlas.batches,
                    atlas.cave_height,
                );
            } else if atlas.grids_available && atlas.layer == MapLayer::SmallCaves {
                atlas.maps.push(atlas.cave_intervals.small_view(
                    &cc.egui_ctx,
                    &atlas.meta,
                    &atlas.batches,
                    atlas.cave_step,
                ));
            }
            let mut viewer = Viewer::new(config.root);
            viewer.export_worker = true;
            viewer.export_status = Some(status.clone());
            let texture = config.options.texture;
            viewer.export_options = config.options;
            viewer.export = Some(ExportState::Loading(config.destination));
            Ok(Box::new(Worker {
                viewer,
                atlas,
                status,
                texture,
                stopped: false,
                status_updated: std::time::Instant::now() - std::time::Duration::from_secs(1),
                preview_pixels: Vec::new(),
                preview_revision: 0,
                preview_written: 0,
            }))
        }),
    )
}

/// Keep frozen requests separate from the open dialog. A single child runs at a
/// time, limiting GPU/RAM contention while the user prepares additional exports.
#[derive(Default)]
pub(super) struct Queue {
    active: Option<Background>,
    pending: std::collections::VecDeque<Configuration>,
    history: std::collections::VecDeque<String>,
    open: bool,
    debug_view: crate::debug::ExportPreviewDebug,
    /// Preview of the last successful export, kept so the finished
    /// image stays visible in the queue after the worker exits.
    last_preview: Option<PreviewData>,
    preview_texture: Option<(String, u64, egui::TextureHandle)>,
}
impl Queue {
    fn contains(&self, path: &Path) -> bool {
        self.active
            .as_ref()
            .is_some_and(|job| job.destination == path)
            || self.pending.iter().any(|job| job.destination == path)
    }
    fn record(&mut self, message: String) {
        self.history.push_front(message);
        self.history.truncate(20);
    }
    fn poll(&mut self) {
        self.poll_with(Background::spawn);
    }
    fn poll_with(&mut self, spawn: impl FnOnce(Configuration) -> Result<Background, String>) {
        if let Some(job) = &mut self.active {
            let finished = match job.poll(self.open) {
                Ok(Some(message)) => Some((message, true)),
                Err(error) => Some((error, false)),
                Ok(None) => None,
            };
            if let Some((message, success)) = finished {
                if success
                    && let Some(mut job) = self.active.take()
                    && let Some(preview) = job.preview.take()
                {
                    self.last_preview = Some(preview);
                }
                self.active = None;
                self.record(message);
            }
        }
        if self.active.is_none()
            && let Some(config) = self.pending.pop_front()
        {
            match spawn(config) {
                Ok(job) => self.active = Some(job),
                Err(error) => self.record(error),
            }
        }
    }
    /// Live export preview: the actual completed parts of the
    /// image, downsampled by the worker as each section finishes.
    /// Incomplete areas stay dark. Export Progress View Minimal adds
    /// the current-section border, legend and caption; Full uses a
    /// larger, higher-resolution preview with the section grid,
    /// section counts and hover coordinates.
    fn preview_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        // Borrowed, not cloned: the composite is ~0.6 MB and this
        // runs every frame while the queue is open. Pixels are only
        // cloned into a texture when the revision changes.
        let preview = self
            .active
            .as_ref()
            .and_then(|job| job.preview.as_ref())
            .or_else(|| {
                if self.active.is_none() {
                    self.last_preview.as_ref()
                } else {
                    None
                }
            })
            .map(|preview| (preview.id.clone(), preview.revision, preview.side));
        let debug = self.debug_view;
        let full = debug == crate::debug::ExportPreviewDebug::Full;
        if preview.is_none() && debug == crate::debug::ExportPreviewDebug::Off {
            return;
        }
        ui.separator();
        ui.strong(if debug != crate::debug::ExportPreviewDebug::Off {
            "Export Progress View"
        } else {
            "Export Preview"
        });
        // Refresh the cached texture only when the preview changes.
        if let Some((id, revision, side)) = &preview
            && self
                .preview_texture
                .as_ref()
                .is_none_or(|(cached_id, cached_revision, _)| {
                    cached_id != id || cached_revision != revision
                })
            && let Some(pixels) = self
                .active
                .as_ref()
                .and_then(|job| job.preview.as_ref())
                .or(self.last_preview.as_ref())
                .map(|preview| preview.pixels.clone())
        {
            let texture = ctx.load_texture(
                "export-preview",
                egui::ColorImage::from_rgba_unmultiplied([*side, *side], &pixels),
                egui::TextureOptions::LINEAR,
            );
            self.preview_texture = Some((id.clone(), *revision, texture));
        }
        // Only draw the cached texture when it belongs to the
        // current preview, never a previous export's image.
        let current_texture = match (&preview, &self.preview_texture) {
            (Some((id, revision, _)), Some((cached_id, cached_revision, texture)))
                if id == cached_id && revision == cached_revision =>
            {
                Some(texture.clone())
            }
            _ => None,
        };
        let visual = self.active.as_ref().and_then(|job| job.visual);
        let side = ui
            .available_width()
            .clamp(180., if full { 560. } else { 430. });
        let (response, painter) = ui.allocate_painter(egui::vec2(side, side), egui::Sense::hover());
        let rect = response.rect;
        let not_started = crate::ui_polish::WIDGET_FILL();
        let completed = crate::ui_polish::GREEN().gamma_multiply(0.55);
        let gold = crate::ui_polish::GOLD();
        let current_fill = egui::Color32::from_rgba_unmultiplied(gold.r(), gold.g(), gold.b(), 70);
        let current_border = gold;
        painter.rect_filled(rect, 0., not_started);
        let caption;
        if let Some(visual) = visual.filter(|v| v.size > 0) {
            let scale = side / visual.size as f32;
            let to_rect = |x: usize, y: usize, w: usize, h: usize| {
                egui::Rect::from_min_size(
                    rect.left_top() + egui::vec2(x as f32 * scale, y as f32 * scale),
                    egui::vec2(w as f32 * scale, h as f32 * scale),
                )
            };
            if let Some(texture) = &current_texture {
                // Actual completed image; alpha 0 where unfinished.
                painter.image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
            } else {
                // No preview pixels yet: abstract completed area.
                for (x, y, w, h) in visual.completed_rects() {
                    painter.rect_filled(to_rect(x, y, w, h), 0., completed);
                }
            }
            if full && visual.block_width > 0 && visual.block_height > 0 {
                // Every section boundary, so completed, current and
                // waiting sections are all visible at once.
                let text = crate::ui_polish::TEXT();
                let grid = egui::Color32::from_rgba_unmultiplied(text.r(), text.g(), text.b(), 90);
                let mut gx = visual.block_width;
                while gx < visual.size {
                    let x = rect.left() + gx as f32 * scale;
                    painter.line_segment(
                        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                        egui::Stroke::new(1_f32, grid),
                    );
                    gx += visual.block_width;
                }
                let mut gy = visual.block_height;
                while gy < visual.size {
                    let y = rect.top() + gy as f32 * scale;
                    painter.line_segment(
                        [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                        egui::Stroke::new(1_f32, grid),
                    );
                    gy += visual.block_height;
                }
            }
            if debug != crate::debug::ExportPreviewDebug::Off
                && visual.width > 0
                && visual.height > 0
                && visual.y < visual.size
            {
                let current = to_rect(visual.x, visual.y, visual.width, visual.height);
                painter.rect_filled(current, 0., current_fill);
                // Mesh progress inside the current section, filled
                // left to right with no border of its own.
                if visual.mesh_total > 0 {
                    let fraction = visual.mesh_next as f32 / (visual.mesh_total + 1) as f32;
                    let done = egui::Rect::from_min_size(
                        current.left_top(),
                        egui::vec2(current.width() * fraction.clamp(0., 1.), current.height()),
                    );
                    painter.rect_filled(
                        done,
                        0.,
                        egui::Color32::from_rgba_unmultiplied(250, 214, 80, 110),
                    );
                }
                painter.rect_stroke(
                    current,
                    0.,
                    egui::Stroke::new(2_f32, current_border),
                    egui::StrokeKind::Inside,
                );
            }
            caption = if full {
                let (done, total) = visual.section_counts();
                format!(
                    "{} × {} pixels, {}\nSection {} of {} at {}, {} ({} × {}), sections {} × {}\nMesh {} / {}, preview {} × {}",
                    visual.size,
                    visual.size,
                    visual.phase(),
                    done + 1,
                    total,
                    visual.x,
                    visual.y,
                    visual.width,
                    visual.height,
                    visual.block_width,
                    visual.block_height,
                    visual.mesh_next,
                    visual.mesh_total,
                    visual.preview_side,
                    visual.preview_side,
                )
            } else {
                format!(
                    "{} × {} pixels, {}, section at {}, {} ({} × {}), mesh {} / {}",
                    visual.size,
                    visual.size,
                    visual.phase(),
                    visual.x,
                    visual.y,
                    visual.width,
                    visual.height,
                    visual.mesh_next,
                    visual.mesh_total
                )
            };
        } else if self.active.is_some() {
            caption = format!(
                "{}, no section completed yet",
                preparing_label(self.active.as_ref().is_some_and(|job| job.texture))
                    .trim_end_matches('…')
            );
        } else if preview.is_some() {
            if let Some(texture) = &current_texture {
                painter.image(
                    texture.id(),
                    rect,
                    egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                    egui::Color32::WHITE,
                );
            }
            caption = "Last Export Finished".into();
        } else if !self.pending.is_empty() {
            caption = format!(
                "{} waiting, none started",
                crate::format::plural(self.pending.len(), "export", "exports")
            );
        } else if !self.history.is_empty() {
            painter.rect_filled(rect, 0., completed);
            caption = "Last Export Finished".into();
        } else {
            caption = "No Export Running or Waiting".into();
        }
        if debug == crate::debug::ExportPreviewDebug::Off {
            if self.active.is_some() {
                ui.weak("Completed Parts")
                    .hover_text_once("Completed parts of the export so far.");
            }
            return;
        }
        // Compass labels, matching the map: north is up.
        let font = egui::FontId::proportional(11.);
        for (pos, anchor, label) in [
            (
                rect.center_top() + egui::vec2(0., 3.),
                egui::Align2::CENTER_TOP,
                "N",
            ),
            (
                rect.right_center() + egui::vec2(-3., 0.),
                egui::Align2::RIGHT_CENTER,
                "E",
            ),
            (
                rect.center_bottom() + egui::vec2(0., -3.),
                egui::Align2::CENTER_BOTTOM,
                "S",
            ),
            (
                rect.left_center() + egui::vec2(3., 0.),
                egui::Align2::LEFT_CENTER,
                "W",
            ),
        ] {
            painter.text(pos, anchor, label, font.clone(), egui::Color32::WHITE);
        }
        ui.horizontal_wrapped(|ui| {
            for (colour, label) in [
                (current_border, "Current Section"),
                (not_started, "Not Started"),
            ] {
                let (swatch, painter) =
                    ui.allocate_painter(egui::vec2(12., 12.), egui::Sense::hover());
                painter.rect_filled(swatch.rect, 2., colour);
                ui.label(label);
            }
        });
        if !caption.is_empty() {
            ui.weak(caption);
        }
        if full
            && let Some(visual) = visual.filter(|v| v.size > 0)
            && let Some(pos) = response.hover_pos()
            && rect.contains(pos)
        {
            let px = (((pos.x - rect.left()) / side) * visual.size as f32) as usize;
            let py = (((pos.y - rect.top()) / side) * visual.size as f32) as usize;
            let section = if visual.block_width > 0 && visual.block_height > 0 {
                format!(
                    ", section {}, {}",
                    px / visual.block_width + 1,
                    py / visual.block_height + 1
                )
            } else {
                String::new()
            };
            ui.weak(format!(
                "Pixel {}, {}{}",
                px.min(visual.size - 1),
                py.min(visual.size - 1),
                section
            ));
        }
    }
    fn ui(&mut self, ctx: &egui::Context) {
        self.poll();
        let mut cancel = false;
        let mut dismiss = false;
        if let Some(job) = &self.active {
            egui::TopBottomPanel::bottom("png_export_progress").show(ctx, |ui| {
                let info = format!(
                    "{}, {}",
                    job.destination
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                    job.message
                );
                crate::status_bar::row(
                    ui,
                    true,
                    "Exporting PNG",
                    job.progress,
                    &info,
                    &crate::estimates::remaining(job.started, job.progress),
                    |ui| {
                        cancel = ui.button("Cancel").clicked();
                        if ui.button("View Queue").clicked() {
                            self.open = true;
                        }
                        ui.label(format!("{} in queue", self.pending.len()));
                    },
                );
            });
        } else if !self.history.is_empty() {
            egui::TopBottomPanel::bottom("png_export_progress").show(ctx, |ui| {
                crate::status_bar::row(ui, false, "PNG Exports", 1., &self.history[0], "", |ui| {
                    dismiss = ui.button("Close").clicked();
                    if ui.button("View Queue").clicked() {
                        self.open = true;
                    }
                    ui.label(format!("{} in queue", self.pending.len()));
                });
            });
        }
        if cancel && let Some(job) = self.active.take() {
            self.record(format!("Cancelled {}", job.destination.display()));
        }
        if dismiss {
            self.history.clear();
        }
        if self.open {
            let mut open = true;
            let mut remove = None;
            let mut cancel_active = false;
            crate::ui_polish::dialog_window(
                ctx,
                "PNG Export Queue",
                Some(&mut open),
                crate::ui_polish::DialogOptions::default()
                    .resizable()
                    .default_size([620., 720.])
                    .min_size([360., 240.]),
                |ui| {
                    // Explicit default height plus scrolling content:
                    // with width only, egui auto-sizes the height to the
                    // full content (preview + queue list), so dragging
                    // the window shorter snapped straight back.
                    crate::ui_polish::vertical_scroll_area()
                        .id_salt("png-export-queue-window")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if let Some(job) = &self.active {
                                ui.strong("Exporting");
                                ui.horizontal_wrapped(|ui| {
                                    crate::ui_polish::path_label(
                                        ui,
                                        &job.destination.display().to_string(),
                                    );
                                    cancel_active = ui.button("Cancel").clicked();
                                });
                                crate::ui_polish::bar_row(
                                    ui,
                                    None,
                                    Some(job.progress),
                                    &format!("{}%", (job.progress.clamp(0., 1.) * 100.) as usize),
                                    crate::ui_polish::standard_bar_height(ui),
                                );
                                ui.weak(crate::estimates::remaining(job.started, job.progress));
                            }
                            self.preview_ui(ui, ctx);
                            ui.separator();
                            ui.strong(format!("{} in queue", self.pending.len()));
                            crate::ui_polish::bounded_list_scroll(
                                ui,
                                "png-export-queue",
                                Some(crate::ui_polish::scaled_height(ui, 260.)),
                                |ui| {
                                    for (index, job) in self.pending.iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            let destination = format!(
                                                "{}. {}",
                                                index + 1,
                                                job.destination.display()
                                            );
                                            let width = (ui.available_width()
                                                - crate::ui_polish::small_button_width(
                                                    ui, "Remove",
                                                )
                                                - ui.spacing().item_spacing.x)
                                                .max(60.0);
                                            crate::ui_polish::truncated_label(
                                                ui,
                                                width,
                                                egui::RichText::new(&destination),
                                                &destination,
                                            );
                                            if ui
                                                .add(crate::ui_polish::danger_small_button(
                                                    "Remove",
                                                ))
                                                .clicked()
                                            {
                                                remove = Some(index);
                                            }
                                        });
                                        let (grids, mesh) = job.options.pair();
                                        let detail = format!(
                                            "{} / {}",
                                            grids
                                                .as_deref()
                                                .map(crate::app::terrain_grids_label)
                                                .unwrap_or_else(|| "No Terrain Grid".into()),
                                            mesh.as_deref()
                                                .map(crate::app::terrain_mesh_label)
                                                .unwrap_or_else(|| "No Terrain Mesh".into()),
                                        );
                                        let layer = if job.layer_name.is_empty() {
                                            "Map"
                                        } else {
                                            &job.layer_name
                                        };
                                        ui.weak(format!(
                                            "{detail}, {layer}, {} sampling",
                                            scale_label(job.options.sampling_scale)
                                        ));
                                    }
                                },
                            );
                            if !self.pending.is_empty()
                                && ui
                                    .add(crate::ui_polish::danger_button("Clear Waiting Exports"))
                                    .clicked()
                            {
                                self.pending.clear();
                            }
                            if !self.history.is_empty() {
                                ui.separator();
                                ui.strong("Recent Results");
                                for message in &self.history {
                                    ui.label(message);
                                }
                            }
                        });
                },
            );
            self.open = open;
            if let Some(index) = remove {
                self.pending.remove(index);
            }
            if cancel_active && let Some(job) = self.active.take() {
                self.record(format!("Cancelled {}", job.destination.display()));
            }
        }
        if self.active.is_some() || !self.pending.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }
    }
}

pub(super) enum ExportState {
    Destination(String),
    Loading(PathBuf),
    Rendering(Box<Job>),
    Message(String),
}

/// PNG encoding on its own thread, overlapping rendering of the next
/// strip. Strip buffers are recycled through the return channel; at
/// most one queued strip plus the one being encoded are in flight.
struct WriterThread {
    strips: mpsc::SyncSender<Option<Vec<u8>>>,
    recycled: mpsc::Receiver<Vec<u8>>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
}
impl WriterThread {
    fn spawn(writer: png::StreamWriter<'static, BufWriter<File>>) -> Self {
        let (strips, incoming) = mpsc::sync_channel::<Option<Vec<u8>>>(1);
        let (recycle, recycled) = mpsc::channel::<Vec<u8>>();
        let handle = thread::spawn(move || {
            let mut writer = writer;
            while let Ok(message) = incoming.recv() {
                match message {
                    Some(strip) => {
                        writer.write_all(&strip).map_err(|e| e.to_string())?;
                        let _ = recycle.send(strip);
                    }
                    None => {
                        writer.finish().map_err(|e| e.to_string())?;
                        return Ok(());
                    }
                }
            }
            Ok(())
        });
        Self {
            strips,
            recycled,
            handle: Some(handle),
        }
    }
    fn send_strip(&self, strip: Vec<u8>) -> Result<(), String> {
        self.strips
            .send(Some(strip))
            .map_err(|_| "PNG writer stopped".to_string())
    }
    fn take_recycled(&self) -> Option<Vec<u8>> {
        self.recycled.try_recv().ok()
    }
    fn finish(mut self) -> Result<(), String> {
        let _ = self.strips.send(None);
        self.join()
    }
    fn join(&mut self) -> Result<(), String> {
        match self.handle.take() {
            Some(handle) => handle
                .join()
                .unwrap_or_else(|_| Err("PNG writer panicked".into())),
            None => Ok(()),
        }
    }
}
impl Drop for WriterThread {
    fn drop(&mut self) {
        // Close the channel and wait, so the temporary file is not
        // removed while the encoder still holds it (also on Windows).
        let (strips, _) = mpsc::sync_channel(0);
        drop(std::mem::replace(&mut self.strips, strips));
        let _ = self.join();
    }
}

/// Whether Depth Colouring is the displayed depth shading in this
/// export: Depth Map on, Terrain Textures not covering it (Mesh
/// Depth exports already force textures off when queued).
fn colour_depth_active(options: &Options) -> bool {
    options.depth && options.depth_params.depth_colouring && !options.texture
}
fn colour_legend_active(options: &Options) -> bool {
    colour_depth_active(options) && maps::depth_legend_active(options.depth_params)
}

/// Fill empty/non-finite-height cells flat DEPTH_COLOUR_VOID in
/// one export block. Finite terrain keeps ramp and shading
/// whatever its biome. `pixels` is GL row order; the block sits
/// at (`origin_x`, `origin_y`) in north-up output pixels of a
/// `size` square. With Trim Map Edge on, trimmed cells are left
/// to the trim cut instead of painted void.
#[allow(clippy::too_many_arguments)]
fn paint_export_void(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    origin_x: usize,
    origin_y: usize,
    size: usize,
    meta_width: usize,
    meta_height: usize,
    heights: &[f32],
    trim_inside: Option<&[bool]>,
    trim_map_edge: bool,
) {
    if size == 0 || meta_width == 0 || meta_height == 0 {
        return;
    }
    for top in 0..height {
        let gy = (meta_height - 1) - ((origin_y + top) * meta_height / size).min(meta_height - 1);
        for x in 0..width {
            let gx = ((origin_x + x) * meta_width / size).min(meta_width - 1);
            let cell = gy * meta_width + gx;
            if heights.get(cell).copied().unwrap_or(f32::NAN).is_finite() {
                continue;
            }
            if trim_map_edge
                && trim_inside
                    .and_then(|inside| inside.get(cell).copied())
                    .is_some_and(|inside| !inside)
            {
                continue;
            }
            let index = ((height - 1 - top) * width + x) * 4;
            if index + 4 <= pixels.len() {
                pixels[index..index + 4].copy_from_slice(&[
                    maps::DEPTH_COLOUR_VOID[0],
                    maps::DEPTH_COLOUR_VOID[1],
                    maps::DEPTH_COLOUR_VOID[2],
                    255,
                ]);
            }
        }
    }
}

/// 3x5 bitmap glyphs for legend labels (digits, sign, m). Export
/// decoration is CPU pixel work with no font rasteriser, so the
/// Coord Y labels use this tiny fixed font scaled to the output.
fn legend_glyph(ch: char) -> [&'static str; 5] {
    match ch {
        '0' => ["111", "101", "101", "101", "111"],
        '1' => ["010", "110", "010", "010", "111"],
        '2' => ["111", "001", "111", "100", "111"],
        '3' => ["111", "001", "111", "001", "111"],
        '4' => ["101", "101", "111", "001", "001"],
        '5' => ["111", "100", "111", "001", "111"],
        '6' => ["111", "100", "111", "101", "111"],
        '7' => ["111", "001", "010", "010", "010"],
        '8' => ["111", "101", "111", "101", "111"],
        '9' => ["111", "101", "111", "001", "111"],
        '+' => ["000", "010", "111", "010", "000"],
        '-' => ["000", "000", "111", "000", "000"],
        'm' => ["000", "110", "101", "101", "101"],
        _ => ["000", "000", "000", "000", "000"],
    }
}

/// Draw the Colour Depth legend bar into one export block, centred
/// at the bottom of the full `size` square output: gradient from
/// ramp max Coord Y (left) to min (right) with max/zero/min
/// labels above it, matching desktop and web. `pixels` is GL row
/// order for the block at (`origin_x`, `origin_y`) north-up.
#[allow(clippy::too_many_arguments)]
fn paint_export_legend(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    origin_x: usize,
    origin_y: usize,
    size: usize,
    params: maps::DepthParams,
) {
    if size < 96 || !maps::depth_legend_active(params) {
        return;
    }
    let params = params.sanitized();
    let bar_width = ((size as f32 * 0.45) as usize)
        .clamp(80, 720)
        .min(size - 16);
    let bar_height = ((size as f32 * 0.012) as usize).clamp(10, 28);
    let scale = (bar_height / 6).clamp(2, 5);
    let label_height = 5 * scale + 4;
    let bar_left = (size - bar_width) / 2;
    let bar_top = size - 12 - bar_height;
    let panel = [
        bar_left.saturating_sub(8),
        bar_top.saturating_sub(label_height + 4),
        (bar_left + bar_width + 8).min(size),
        (bar_top + bar_height + 8).min(size),
    ];
    let mut set = |gx: usize, gy: usize, rgb: [u8; 3], alpha: f32| {
        if gx < origin_x || gy < origin_y {
            return;
        }
        let (x, top) = (gx - origin_x, gy - origin_y);
        if x >= width || top >= height {
            return;
        }
        let index = ((height - 1 - top) * width + x) * 4;
        if index + 4 > pixels.len() {
            return;
        }
        for c in 0..3 {
            pixels[index + c] =
                (pixels[index + c] as f32 * (1.0 - alpha) + rgb[c] as f32 * alpha).round() as u8;
        }
        pixels[index + 3] = 255;
    };
    for gy in panel[1]..panel[3] {
        for gx in panel[0]..panel[2] {
            set(gx, gy, [4, 18, 28], 0.8);
        }
    }
    for i in 0..bar_width {
        let t = (i as f32 + 0.5) / bar_width as f32;
        let y =
            params.depth_colour_max_y - t * (params.depth_colour_max_y - params.depth_colour_min_y);
        let c = maps::depth_colour_ramp(y, params);
        let rgb = c.map(|v| v.clamp(0.0, 255.0) as u8);
        for gy in bar_top..bar_top + bar_height {
            set(bar_left + i, gy, rgb, 1.0);
        }
    }
    // White border around the bar.
    for gx in bar_left..bar_left + bar_width {
        set(gx, bar_top, [255, 255, 255], 0.7);
        set(gx, bar_top + bar_height - 1, [255, 255, 255], 0.7);
    }
    for gy in bar_top..bar_top + bar_height {
        set(bar_left, gy, [255, 255, 255], 0.7);
        set(bar_left + bar_width - 1, gy, [255, 255, 255], 0.7);
    }
    let label = |set: &mut dyn FnMut(usize, usize, [u8; 3], f32),
                 text: &str,
                 centre_x: usize,
                 align: i32| {
        let text_width = text.chars().count() * 4 * scale - scale;
        let start_x = match align {
            -1 => centre_x,
            1 => centre_x.saturating_sub(text_width),
            _ => centre_x.saturating_sub(text_width / 2),
        };
        let start_y = bar_top - label_height;
        for (ci, ch) in text.chars().enumerate() {
            for (row, bits) in legend_glyph(ch).iter().enumerate() {
                for (col, bit) in bits.chars().enumerate() {
                    if bit != '1' {
                        continue;
                    }
                    for dy in 0..scale {
                        for dx in 0..scale {
                            set(
                                start_x + (ci * 4 + col) * scale + dx,
                                start_y + row * scale + dy,
                                [255, 255, 255],
                                1.0,
                            );
                        }
                    }
                }
            }
        }
    };
    let fmt_y = |y: f32| {
        if y > 0.0 {
            format!("+{y:.0} m")
        } else {
            format!("{y:.0} m")
        }
    };
    label(&mut set, &fmt_y(params.depth_colour_max_y), bar_left, -1);
    label(
        &mut set,
        &fmt_y(params.depth_colour_min_y),
        bar_left + bar_width,
        1,
    );
    if params.depth_colour_min_y < 0.0 && params.depth_colour_max_y > 0.0 {
        let zero_x = bar_left
            + (bar_width as f32 * params.depth_colour_max_y
                / (params.depth_colour_max_y - params.depth_colour_min_y)) as usize;
        if zero_x > bar_left + bar_width / 6 && zero_x < bar_left + bar_width * 5 / 6 {
            label(&mut set, "0 m", zero_x, 0);
        }
    }
}

/// Replace GPU terrain colour with Mesh Depth shading where both
/// have terrain. `pixels` is GL row order (bottom row first);
/// `shaded` is north-up. GPU alpha, background, Trim Map Edge
/// discard and no-hit terrain are preserved; Aurora, bases, grid
/// and borders decorate afterwards as object rendering.
fn apply_mesh_depth(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    shaded: &[eframe::egui::Color32],
) {
    if pixels.len() != width * height * 4 || shaded.len() != width * height {
        return;
    }
    for top in 0..height {
        for x in 0..width {
            let colour = shaded[top * width + x];
            if colour.a() == 0 {
                continue;
            }
            let index = ((height - 1 - top) * width + x) * 4;
            if pixels[index + 3] == 0 {
                continue;
            }
            pixels[index] = colour.r();
            pixels[index + 1] = colour.g();
            pixels[index + 2] = colour.b();
        }
    }
}

pub(super) struct Job {
    destination: PathBuf,
    temporary: PathBuf,
    writer: Option<WriterThread>,
    index: Vec<TileEntry>,
    materials: Option<terrain_colours::TileMaterials>,
    block: [usize; 2],
    candidates: Vec<TileEntry>,
    next: usize,
    size: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    started: bool,
    strip: Vec<u8>,
    preview_side: usize,
    preview_pixels: Vec<u8>,
    preview_revision: u64,
    matrix: [f32; 16],
    options: Options,
    projection: Option<crate::aurora::Projection>,
    mesh_sidecar: Option<std::sync::Arc<crate::mesh_depth::Sidecar>>,
    /// Grids-only CPU raster export; no mesh, GPU or palette.
    raster: bool,
    raster_range: [f32; 2],
    trim_inside: Option<Vec<bool>>,
    bases: Vec<(crate::structures::Record, Option<crate::aurora::Projection>)>,
}
impl Drop for Job {
    fn drop(&mut self) {
        // Stop and join the encoder before removing unfinished output.
        self.writer.take();
        let _ = std::fs::remove_file(&self.temporary);
    }
}

impl Viewer {
    /// Poll on every screen, independently of the export configuration window.
    pub fn exports_busy(&self) -> bool {
        self.export_queue.active.is_some() || !self.export_queue.pending.is_empty()
    }
    pub fn background_export_ui(&mut self, ctx: &egui::Context) -> bool {
        self.export_queue.debug_view = self.export_view_debug;
        self.export_queue.ui(ctx);
        false
    }
    pub fn request_export(&mut self, atlas: &Atlas) {
        if self.export.is_some() {
            return;
        }
        self.export_options = Options {
            grids: atlas.selected_terrain_grids.clone(),
            mesh: atlas.selected_terrain_mesh.clone(),
            grid: atlas.grids.grid,
            biome: atlas.biome_map_effective(),
            depth: atlas.depth_view_effective(),
            depth_params: maps::depth_params(),
            colour_depth: atlas.colour_depth(),
            previous_depth_params: maps::previous_depth_params(),
            depth_params_edited: false,
            biome_shading: maps::biome_shading(),
            borders: atlas.grids_available && atlas.biome_borders,
            exploded: atlas.aurora_exploded,
            fast_png: true,
            aurora: atlas.meta.capabilities().aurora && atlas.aurora_visible,
            model: atlas.meta.capabilities().aurora
                && atlas.object_renders_enabled
                && atlas.aurora_texture,
            wrecks: atlas.object_renders_enabled && atlas.render_wrecks,
            lifepods: atlas.object_renders_enabled && atlas.render_lifepods,
            props: atlas.object_renders_enabled && atlas.render_props,
            object_textures: atlas.object_renders_enabled && atlas.object_textures,
            alien: atlas.object_renders_enabled && atlas.alien_bases,
            degasi: atlas.object_renders_enabled && atlas.degasi_bases,
            alien_texture: atlas.object_renders_enabled && atlas.alien_base_textures,
            degasi_texture: atlas.object_renders_enabled && atlas.degasi_base_textures,
            only_current_layer: atlas.grids_available && atlas.only_current_layer,
            floating_island: atlas.grids_available
                && atlas.meta.capabilities().floating_island
                && atlas.render_floating_island,
            trim_map_edge: atlas.grids_available && atlas.trim_map_edge,
            texture: atlas.terrain_textures_effective() && !atlas.mesh_depth_effective(),
            mesh_depth: atlas.mesh_depth_effective(),
            mesh_depth_key: if atlas.map_data_root == self.root {
                atlas
                    .mesh_sidecar
                    .as_ref()
                    .map(|sidecar| sidecar.cache_key())
                    .unwrap_or_default()
            } else {
                String::new()
            },
            mesh_depth_resolution: atlas
                .mesh_sidecar
                .as_ref()
                .map(|sidecar| sidecar.resolution())
                .unwrap_or(0),
            sampling_scale: self.export_options.sampling_scale,
            small_sections: self.small_export_sections,
            full_preview: self.export_view_debug == crate::debug::ExportPreviewDebug::Full,
            ..Default::default()
        };
        self.export_pair_cache = None;
        let layer = export_layer_name(atlas);
        let name = format!("Atlas-{}.png", layer.replace(['/', '\\', ' '], "-"));
        let directory = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .map(|p| p.join("Desktop"))
            .filter(|p| p.is_dir())
            .unwrap_or_else(crate::setup::app_dir);
        let mut path = directory.join(&name);
        let mut suffix = 2;
        while path.exists() || self.export_queue.contains(&path) {
            path = directory.join(format!("{}-{suffix}.png", name.trim_end_matches(".png")));
            suffix += 1;
        }
        self.export = Some(ExportState::Destination(path.to_string_lossy().into()));
    }

    /// The visible app monitors an isolated renderer. Its frozen configuration and
    /// OpenGL context let map navigation and settings change independently.
    pub fn export_ui(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        atlas: &mut Atlas,
    ) -> bool {
        let Some(mut state) = self.export.take() else {
            return false;
        };
        let mut close = false;
        let mut start = None;
        let render_ui = |ui: &mut egui::Ui| {
            crate::ui_polish::heading(ui, "Export Map PNG");
            match &mut state {
                ExportState::Destination(path) => {
                    ui.label("Save PNG To");
                    crate::ui_polish::path_field(ui, path, 0.0, None);
                    let core = assets::loaded_directory().unwrap_or(&self.root);
                    if self
                        .export_choices_cache
                        .as_ref()
                        .is_none_or(|(cached_core, _)| cached_core != core)
                    {
                        self.export_choices_cache =
                            Some((core.to_path_buf(), crate::app::terrain_choices(core)));
                    }
                    let (grid_choices, mesh_choices) = self
                        .export_choices_cache
                        .as_ref()
                        .map(|(_, choices)| choices.clone())
                        .unwrap_or_default();
                    let mut pair = (
                        self.export_options.grids.clone(),
                        self.export_options.mesh.clone(),
                    );
                    // Availability for the chosen pair, cached until
                    // the pair changes: composing a view and
                    // discovering a sidecar are not per-frame work.
                    if self
                        .export_pair_cache
                        .as_ref()
                        .is_none_or(|(grids, mesh, _, _)| grids != &pair.0 || mesh != &pair.1)
                    {
                        let composed = crate::map_artifacts::compose_view(
                            core,
                            pair.0.as_deref(),
                            pair.1.as_deref(),
                        );
                        let (texture_available, mesh_depth_resolution) = match &composed {
                            Ok(root) => {
                                let texture = crate::terrain_colours::available(root);
                                let meta = std::fs::read(root.join("metadata.json"))
                                    .ok()
                                    .filter(|bytes| bytes.len() <= 64 * 1024 * 1024)
                                    .and_then(|bytes| {
                                        serde_json::from_slice::<Metadata>(&bytes).ok()
                                    })
                                    .unwrap_or_else(|| atlas.meta.clone());
                                let (sidecar, _) = crate::mesh_depth::discover(root, &meta);
                                (texture, sidecar.map(|sidecar| sidecar.resolution()))
                            }
                            Err(_) => (false, None),
                        };
                        self.export_pair_cache = Some((
                            pair.0.clone(),
                            pair.1.clone(),
                            texture_available,
                            mesh_depth_resolution,
                        ));
                    }
                    let (_, _, mut texture_available, mut mesh_depth_resolution) =
                        self.export_pair_cache.clone().unwrap_or_default();
                    let original_pair = pair.clone();
                    crate::ui_polish::labelled_combo_box(
                        ui,
                        "Terrain Grid",
                        pair.0
                            .as_deref()
                            .map(crate::app::terrain_grids_label)
                            .as_deref()
                            .unwrap_or("None"),
                        |ui| {
                            ui.selectable_value(&mut self.export_options.grids, None, "None");
                            for id in &grid_choices {
                                ui.selectable_value(
                                    &mut self.export_options.grids,
                                    Some(id.clone()),
                                    crate::app::terrain_grids_label(id),
                                );
                            }
                        },
                    );
                    if self.export_options.grids != original_pair.0 {
                        pair = crate::app::terrain_pair_after_grid_selection(
                            &original_pair,
                            self.export_options.grids.clone(),
                            &mesh_choices,
                        );
                        self.export_options.grids = pair.0.clone();
                        self.export_options.mesh = pair.1.clone();
                        self.export_options.large_acknowledged = false;
                    }
                    let original_pair = pair.clone();
                    crate::ui_polish::labelled_combo_box(
                        ui,
                        "Terrain Mesh",
                        pair.1
                            .as_deref()
                            .map(crate::app::terrain_mesh_label)
                            .as_deref()
                            .unwrap_or("None"),
                        |ui| {
                            ui.selectable_value(&mut self.export_options.mesh, None, "None");
                            for id in &mesh_choices {
                                ui.selectable_value(
                                    &mut self.export_options.mesh,
                                    Some(id.clone()),
                                    crate::app::terrain_mesh_label(id),
                                );
                            }
                        },
                    );
                    if self.export_options.mesh != original_pair.1 {
                        pair = crate::app::terrain_pair_after_mesh_selection(
                            &original_pair,
                            self.export_options.mesh.clone(),
                            &grid_choices,
                        );
                        self.export_options.grids = pair.0.clone();
                        self.export_options.mesh = pair.1.clone();
                        self.export_options.large_acknowledged = false;
                    }
                    if pair
                        != (
                            self.export_pair_cache
                                .as_ref()
                                .and_then(|(grids, _, _, _)| grids.clone()),
                            self.export_pair_cache
                                .as_ref()
                                .and_then(|(_, mesh, _, _)| mesh.clone()),
                        )
                    {
                        // Availability belongs to the previous pair
                        // until the next frame recomposes this one.
                        texture_available = false;
                        mesh_depth_resolution = None;
                        if pair
                            .1
                            .as_deref()
                            .is_some_and(|mesh| !crate::map_artifacts::mapping_offered(mesh))
                        {
                            self.export_options.texture = false;
                        }
                    }
                    if pair.0.is_none() && pair.1.is_none() {
                        ui.weak("No Terrain Selected");
                    }
                    ui.horizontal_wrapped(|ui| {
                        let mut biome = self.export_options.biome;
                        if ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut biome, "Biome Map")).changed() {
                            self.export_options.set_biome(biome);
                        }
                        ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut self.export_options.depth, "Depth Map"));
                        let mut colour_depth = self.export_options.colour_depth;
                        if ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut colour_depth, "Colour Depth")).changed() {
                            self.export_options.set_colour_depth(colour_depth);
                        }
                        if atlas.mesh_depth_enabled
                            && ui.add_enabled(pair.0.is_some() && pair.1.is_some() && mesh_depth_resolution.is_some(), egui::Checkbox::new(&mut self.export_options.mesh_depth, "Mesh Depth"))
                                .hover_text_once("Shade surface depth from the Mesh Depth sidecar with the frozen depth settings. Surface only; Terrain Textures cannot combine with it.")
                                .changed()
                            && self.export_options.mesh_depth
                        {
                            self.export_options.texture = false;
                        }
                        if ui.add_enabled(texture_available, egui::Checkbox::new(&mut self.export_options.texture, "Terrain Textures")).changed()
                            && self.export_options.texture
                        {
                            self.export_options.mesh_depth = false;
                        }
                        ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut self.export_options.trim_map_edge, "Trim Map Edge"))
                            .hover_text_once("Cut off terrain texture and mesh outside the world, crater or void edge.");
                        if atlas.meta.capabilities().floating_island {
                            ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut self.export_options.floating_island, "Render Floating Island"));
                        }
                        ui.add_enabled(
                            pair.0.is_some(),
                            egui::Checkbox::new(
                                &mut self.export_options.only_current_layer,
                                "Current Layer Only",
                            ),
                        );
                    });
                    if atlas.mesh_depth_enabled && self.export_options.mesh_depth {
                        ui.weak(match mesh_depth_resolution {
                            Some(resolution) => {
                                format!("Mesh Depth Ready – {resolution} × {resolution}")
                            }
                            None => "No Mesh Depth Sidecar".into(),
                        });
                        if atlas.layer != MapLayer::Surface || !self.export_options.depth {
                            ui.weak("Surface Only");
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut self.export_options.grid, "Gridlines (100 m)")
                            .hover_text_once("Fixed 100 m lines in the exported image, whatever spacing the map Grid is showing.");
                        ui.checkbox(&mut self.export_options.subgrid, "Sub-Gridlines (20 m)");
                        ui.add_enabled(pair.0.is_some(), egui::Checkbox::new(&mut self.export_options.borders, "Biome Borders"));
                        if atlas.meta.capabilities().aurora {
                            ui.checkbox(&mut self.export_options.aurora, "Aurora Shape");
                        }
                    });
                    // Only the fixed gridlines above are exported;
                    // say so when the map is showing other grids
                    // instead of silently dropping them.
                    if atlas.grids.any_besides_grid() {
                        ui.weak("Other Grids Are Not Included in Exports");
                    }
                    if atlas.meta.capabilities().aurora && self.export_options.aurora {
                        crate::ui_polish::button_group(ui, |ui| {
                            crate::ui_polish::field_label(ui, "Aurora Shape");
                            ui.selectable_value(
                                &mut self.export_options.exploded,
                                false,
                                "Before Explosion",
                            );
                            ui.selectable_value(
                                &mut self.export_options.exploded,
                                true,
                                "After Explosion",
                            );
                        });
                    }
                    if atlas.object_renders_enabled {
                        crate::ui_polish::collapsing_header(ui, "Object Renders").show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.export_options.alien, "Precursor Bases");
                                if self.export_options.alien {
                                    ui.checkbox(
                                        &mut self.export_options.alien_texture,
                                        "Precursor Model Textures",
                                    );
                                }
                                ui.checkbox(&mut self.export_options.degasi, "Degasi Bases");
                                if self.export_options.degasi {
                                    ui.checkbox(
                                        &mut self.export_options.degasi_texture,
                                        "Degasi Model Textures",
                                    );
                                }
                                if atlas.meta.capabilities().aurora {
                                    ui.checkbox(
                                        &mut self.export_options.model,
                                        "Aurora Model Textures",
                                    )
                                    .hover_text_once("Otherwise translucent fill.");
                                }
                                ui.checkbox(&mut self.export_options.wrecks, "Wrecks");
                                ui.checkbox(&mut self.export_options.lifepods, "Lifepods");
                                ui.checkbox(&mut self.export_options.props, "Props");
                                ui.checkbox(
                                    &mut self.export_options.object_textures,
                                    "Object Model Textures",
                                );
                            });
                            if (self.export_options.alien || self.export_options.degasi)
                                && !core.join("base-models/index.json").is_file()
                            {
                                ui.weak(
                                    "Import Precursor and Degasi base models in Import data first.",
                                );
                            }
                            if atlas.meta.capabilities().aurora
                                && self.export_options.model
                                && !core.join("aurora-models/index.json").is_file()
                            {
                                ui.weak("Import Aurora models and textures in Import data first.");
                            }
                        });
                    }
                    ui.checkbox(&mut self.export_options.fast_png, "Fast PNG Compression").hover_text_once("Faster lossless encoding, with larger files. Disable for smaller PNG files.");
                    crate::ui_polish::labelled_combo_box(
                        ui,
                        "Sampling Scale",
                        scale_label(self.export_options.sampling_scale),
                        |ui| {
                            for (value, label) in SAMPLING_SCALES {
                                if ui
                                    .selectable_value(
                                        &mut self.export_options.sampling_scale,
                                        value,
                                        label,
                                    )
                                    .changed()
                                {
                                    self.export_options.large_acknowledged = false;
                                }
                            }
                        },
                    );
                    let detail = pair
                        .1
                        .as_deref()
                        .and_then(crate::map_artifacts::option)
                        .map(|option| option.cell_metres)
                        .or_else(|| {
                            pair.0
                                .as_deref()
                                .and_then(crate::map_artifacts::option)
                                .map(|option| {
                                    atlas.meta.world_size as f64
                                        / option.raster_resolution.max(1) as f64
                                })
                        })
                        .unwrap_or(atlas.meta.world_size as f64 / atlas.meta.width.max(1) as f64);
                    let source_side = (atlas.meta.world_size as f64 / detail).ceil();
                    let scale = self.export_options.sampling_scale as f64;
                    let side = source_side * scale;
                    ui.label(format!(
                        "{} × {} pixels, {:.3} m/pixel",
                        side.ceil() as u64,
                        side.ceil() as u64,
                        detail / scale
                    ));
                    if side > MAX_EXPORT_SIDE as f64 {
                        ui.colored_label(
                            crate::ui_polish::RED(),
                            format!(
                                "Exceeds the supported {MAX_EXPORT_SIDE} × {MAX_EXPORT_SIDE} export size. Choose a smaller scale or coarser map."
                            ),
                        );
                    } else if let Some(warning) = scale_warning(self.export_options.sampling_scale)
                    {
                        ui.colored_label(crate::ui_polish::GOLD(), warning);
                        if side > LARGE_EXPORT_SIDE as f64 {
                            ui.checkbox(
                                &mut self.export_options.large_acknowledged,
                                "Export at This Size Anyway",
                            );
                        }
                    } else if side > LARGE_EXPORT_SIDE as f64 {
                        ui.colored_label(
                            crate::ui_polish::GOLD(),
                            "Very large export: raw pixels exceed a gigabyte and rendering plus PNG encoding can take hours, with a potentially multi-gigabyte file.",
                        );
                        ui.checkbox(
                            &mut self.export_options.large_acknowledged,
                            "Export at This Size Anyway",
                        );
                    }
                    let seconds = 20. + side * side / 180_000.;
                    ui.weak(crate::estimates::range(side * side * 2., seconds));
                    ui.weak("Estimates vary with terrain detail, PNG compression and hardware.");
                    crate::ui_polish::button_group(ui, |ui| {
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                        let blocked = (pair.0.is_none() && pair.1.is_none())
                            || (self.export_options.texture && !texture_available)
                            || (self.export_options.mesh_depth && mesh_depth_resolution.is_none())
                            || side > MAX_EXPORT_SIDE as f64
                            || (side > LARGE_EXPORT_SIDE as f64
                                && !self.export_options.large_acknowledged);
                        if ui
                            .add_enabled(
                                !blocked,
                                egui::Button::new(
                                    if self.export_queue.active.is_some()
                                        || !self.export_queue.pending.is_empty()
                                    {
                                        "Add to Queue"
                                    } else {
                                        "Export"
                                    },
                                ),
                            )
                            .clicked()
                        {
                            start = Some(PathBuf::from(path.as_str()));
                        }
                    });
                }
                ExportState::Loading(_) => {
                    crate::ui_polish::loading_row(ui, preparing_label(self.export_options.texture));
                    close = ui.button("Cancel").clicked();
                }
                ExportState::Rendering(job) => {
                    let progress = job.progress();
                    ui.label(format!("{} × {} pixels", job.size, job.size));
                    crate::ui_polish::bar_row(
                        ui,
                        None,
                        Some(progress),
                        &format!("{}%", (progress.clamp(0., 1.) * 100.) as usize),
                        crate::ui_polish::standard_bar_height(ui),
                    );
                    ui.weak(format!(
                        "Rendering section, mesh {} / {}",
                        job.next,
                        job.candidates.len()
                    ));
                    close = ui.button("Cancel").clicked();
                }
                ExportState::Message(message) => {
                    ui.label(message.as_str());
                    close = ui.button("Close").clicked();
                }
            }
        };
        if self.export_worker {
            egui::CentralPanel::default().show(ctx, render_ui);
        } else {
            crate::ui_polish::dialog_window(
                ctx,
                "Map PNG export",
                None,
                crate::ui_polish::DialogOptions::default()
                    .resizable()
                    .default_size([620., 640.]),
                |ui| {
                    crate::ui_polish::vertical_scroll_area()
                        .id_salt("map-png-export")
                        .auto_shrink([false, false])
                        .show(ui, render_ui);
                },
            );
        }
        if close {
            if self.export_worker {
                self.finish_export(frame);
            }
            return false;
        }
        if let Some(mut path) = start {
            // Refresh the frozen depth state from the desktop only
            // when the dialog's Biome Map and Colour Depth toggles
            // were not used; a dialog choice stays frozen as made.
            if !self.export_options.depth_params_edited {
                self.export_options.depth_params = maps::depth_params();
                self.export_options.colour_depth = maps::colour_depth_enabled();
                self.export_options.previous_depth_params = maps::previous_depth_params();
                if self.export_options.colour_depth {
                    self.export_options.biome = false;
                }
            }
            let core = assets::loaded_directory().unwrap_or(&self.root);
            let (export_grids, export_mesh) = self.export_options.pair();
            self.export_options.grids = export_grids.clone();
            self.export_options.mesh = export_mesh.clone();
            let export_root = crate::map_artifacts::compose_view(
                core,
                export_grids.as_deref(),
                export_mesh.as_deref(),
            );
            if path
                .extension()
                .is_none_or(|v| !v.eq_ignore_ascii_case("png"))
            {
                path.set_extension("png");
            }
            if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
                && let Ok(parent) = parent.canonicalize()
            {
                path = parent.join(name);
            }
            // Freeze the Mesh Depth source at queue time. A missing
            // or stale sidecar is a clear message, never a silent
            // height-grid export.
            let mesh_depth_error = if self.export_options.mesh_depth {
                if !atlas.mesh_depth_enabled {
                    Some("Mesh Depth Off".to_owned())
                } else if export_grids.is_none() || export_mesh.is_none() {
                    Some("No Mesh Depth Sidecar".into())
                } else if atlas.layer != MapLayer::Surface || !self.export_options.depth {
                    Some("Surface Only".into())
                } else if atlas.meta.capabilities().floating_island
                    && !self.export_options.floating_island
                {
                    Some("Floating Island Off".into())
                } else if self.export_options.texture {
                    Some("Terrain Textures On".into())
                } else if let Ok(export_root) = &export_root {
                    match std::fs::read(export_root.join("metadata.json"))
                        .ok()
                        .filter(|bytes| bytes.len() <= 64 * 1024 * 1024)
                        .and_then(|bytes| serde_json::from_slice::<Metadata>(&bytes).ok())
                    {
                        Some(meta) => {
                            let (sidecar, status) = crate::mesh_depth::discover(export_root, &meta);
                            match sidecar {
                                Some(sidecar) => {
                                    self.export_options.mesh_depth_key = sidecar.cache_key();
                                    self.export_options.mesh_depth_resolution =
                                        sidecar.resolution();
                                    None
                                }
                                None => Some(status.note()),
                            }
                        }
                        None => Some("No Mesh Depth Sidecar".into()),
                    }
                } else {
                    Some("No Mesh Depth Sidecar".into())
                }
            } else {
                self.export_options.mesh_depth_key.clear();
                self.export_options.mesh_depth_resolution = 0;
                None
            };
            state = if let Some(error) = mesh_depth_error {
                ExportState::Message(error)
            } else if export_grids.is_none() && export_mesh.is_none() {
                ExportState::Message("No Terrain Selected".into())
            } else if let Err(error) = &export_root {
                ExportState::Message(error.clone())
            } else if path.exists() {
                ExportState::Message(
                    "That file already exists. Choose a different filename.".into(),
                )
            } else if export_mesh.is_some()
                && !export_root
                    .as_ref()
                    .is_ok_and(|root| root.join("mesh3d/terrain.bin").is_file())
            {
                ExportState::Message("No Terrain Mesh".into())
            } else if export_grids.is_some()
                && !export_root
                    .as_ref()
                    .is_ok_and(|root| crate::map_profile_view::grids_present(root))
            {
                ExportState::Message("No Terrain Grid".into())
            } else if self.export_options.texture
                && !export_root
                    .as_ref()
                    .is_ok_and(|root| crate::terrain_colours::available(root))
            {
                ExportState::Message("No Terrain Textures".into())
            } else if self.export_queue.contains(&path) {
                ExportState::Message(
                    "That destination is already in the export queue. Choose a different filename."
                        .into(),
                )
            } else if self.export_worker {
                ExportState::Loading(path)
            } else {
                self.export_queue.pending.push_back(Configuration {
                    core: core.to_path_buf(),
                    root: export_root.clone().unwrap_or_else(|_| core.to_path_buf()),
                    destination: path,
                    layer: atlas.layer.index(),
                    layer_name: export_layer_name(atlas),
                    cave: atlas.cave_step,
                    height: atlas.cave_height,
                    biome: self.export_options.biome,
                    depth: self.export_options.depth,
                    options: self.export_options.clone().gated(
                        atlas.object_renders_enabled,
                        atlas.meta.capabilities(),
                        atlas.mesh_depth_enabled,
                    ),
                });
                ctx.request_repaint();
                return false;
            };
        }
        match &mut state {
            ExportState::Loading(path) => {
                if self.export_options.pair().1.is_none() {
                    // Grids-only raster export needs no GPU or palette.
                    match Job::new(path.clone(), &self.root, atlas, self.export_options.clone()) {
                        Ok(job) => state = ExportState::Rendering(Box::new(job)),
                        Err(e) => state = ExportState::Message(e),
                    }
                } else {
                    let requested = atlas.terrain_colours;
                    atlas.terrain_colours = self.export_options.texture;
                    self.ensure_loaded(ctx, frame, Some(atlas));
                    atlas.terrain_colours = requested;
                    if self.terrain_colours_ready()
                        || (!self.export_options.texture && self.gpu.is_some())
                    {
                        match Job::new(path.clone(), &self.root, atlas, self.export_options.clone())
                        {
                            Ok(job) => {
                                if let (Some(gpu), Some(gl)) = (&self.gpu, frame.gl()) {
                                    let mut g = gpu.lock().unwrap();
                                    for tile in g.tiles.drain(..) {
                                        tile.destroy(gl);
                                    }
                                    g.top_down = true;
                                    g.view_key = None;
                                    g.set_view(gl, atlas);
                                    g.full_detail = !job.index.is_empty();
                                    g.export_pass = true;
                                }
                                state = ExportState::Rendering(Box::new(job));
                            }
                            Err(e) => state = ExportState::Message(e),
                        }
                    } else if self.receiver.is_none()
                        && self.terrain_receiver.is_none()
                        && let Some(error) = &self.status
                    {
                        state = ExportState::Message(error.clone());
                    }
                }
            }
            ExportState::Rendering(job) => {
                let result = if job.raster {
                    let budget = if self.export_worker {
                        std::time::Duration::from_secs(2)
                    } else {
                        std::time::Duration::from_millis(40)
                    };
                    let started = std::time::Instant::now();
                    let mut reported = started;
                    loop {
                        match job.tick_raster(atlas) {
                            Ok(false) if started.elapsed() < budget => {
                                if self.export_worker
                                    && reported.elapsed() >= std::time::Duration::from_millis(200)
                                    && let Some(path) = &self.export_status
                                {
                                    write_export_status(
                                        path,
                                        job,
                                        &mut self.export_preview_written,
                                    );
                                    reported = std::time::Instant::now();
                                }
                                continue;
                            }
                            result => break result,
                        }
                    }
                } else if let (Some(gpu), Some(gl)) = (&self.gpu, frame.gl()) {
                    let mut gpu = gpu.lock().unwrap();
                    // The worker window is hidden and cancel kills the
                    // process, so nothing needs frame-rate responsiveness.
                    // A 40 ms budget made export speed depend on how often
                    // the OS scheduled redraws for an occluded window
                    // (vsync at best, heavily throttled at worst); run in
                    // long budgets and report progress from inside the loop.
                    let budget = if self.export_worker {
                        std::time::Duration::from_secs(2)
                    } else {
                        std::time::Duration::from_millis(40)
                    };
                    let started = std::time::Instant::now();
                    let mut reported = started;
                    loop {
                        match job.tick(gl, &mut gpu, &self.root, atlas) {
                            Ok(false) if started.elapsed() < budget => {
                                if self.export_worker
                                    && reported.elapsed() >= std::time::Duration::from_millis(200)
                                    && let Some(path) = &self.export_status
                                {
                                    write_export_status(
                                        path,
                                        job,
                                        &mut self.export_preview_written,
                                    );
                                    reported = std::time::Instant::now();
                                }
                                continue;
                            }
                            result => break result,
                        }
                    }
                } else {
                    Err("OpenGL renderer is unavailable.".into())
                };
                // The last block's preview revision exists only on
                // the job, which is dropped with the transition to
                // Message; write it now or the finished preview
                // permanently misses the final section.
                if self.export_worker
                    && matches!(result, Ok(true) | Err(_))
                    && let Some(path) = &self.export_status
                {
                    write_export_status(path, job, &mut self.export_preview_written);
                }
                match result {
                    Ok(true) => {
                        let message = format!(
                            "Saved {} × {} PNG to {}",
                            job.size,
                            job.size,
                            job.destination.display()
                        );
                        self.finish_export(frame);
                        state = ExportState::Message(message);
                    }
                    Err(e) => {
                        self.finish_export(frame);
                        state = ExportState::Message(e);
                    }
                    Ok(false) => {}
                }
            }
            _ => {}
        }
        self.export = Some(state);
        if self.export_worker && matches!(self.export, Some(ExportState::Rendering(_))) {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        self.export_worker
    }
    fn finish_export(&mut self, frame: &eframe::Frame) {
        if let (Some(gpu), Some(gl)) = (&self.gpu, frame.gl()) {
            let mut g = gpu.lock().unwrap();
            for tile in g.tiles.drain(..) {
                tile.destroy(gl);
            }
            for tile in g.export_tiles.drain(..) {
                tile.destroy(gl);
            }
            for tile in g.export_retired.drain(..) {
                tile.destroy(gl);
            }
            g.export_pass = false;
            g.export_clear = true;
            g.full_detail = false;
            g.top_down = false;
            g.view_key = None;
        }
        self.tile_view_key = None;
    }
}

impl Job {
    fn visual(&self) -> ExportVisual {
        ExportVisual {
            size: self.size,
            x: self.x,
            y: self.y,
            width: self.width,
            height: self.height,
            mesh_next: self.next,
            mesh_total: self.candidates.len(),
            block_width: self.block[0],
            block_height: self.block[1],
            started: self.started,
            preview_side: self.preview_side,
            preview_revision: self.preview_revision,
        }
    }
    fn progress(&self) -> f32 {
        let completed = self.y * self.size + self.x * self.height;
        let fraction = if self.raster {
            0.
        } else if self.started {
            self.next as f64 / (self.candidates.len() + 1) as f64
        } else {
            0.
        };
        ((completed as f64 + self.width as f64 * self.height as f64 * fraction)
            / (self.size * self.size) as f64)
            .clamp(0., 1.) as f32
    }
    fn new(
        destination: PathBuf,
        root: &Path,
        atlas: &Atlas,
        options: Options,
    ) -> Result<Self, String> {
        let (grids, mesh) = options.pair();
        if grids.is_none() && mesh.is_none() {
            return Err("No Terrain Selected".into());
        }
        let raster = mesh.is_none();
        if raster {
            if !atlas.grids_available {
                return Err("No Terrain Grid".into());
            }
            if options.texture {
                return Err("No Terrain Textures".into());
            }
            if options.mesh_depth {
                return Err("No Mesh Depth Sidecar".into());
            }
        } else if !root.join("mesh3d/terrain.bin").is_file() {
            return Err("No Terrain Mesh".into());
        }
        if options.texture && !crate::terrain_colours::available(root) {
            return Err("No Terrain Textures".into());
        }
        let index: TileIndex = if raster {
            TileIndex {
                version: 1,
                tiles: Vec::new(),
            }
        } else {
            serde_json::from_slice(
                &std::fs::read(root.join("mesh3d/index.json")).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?
        };
        if index.version != 1 {
            return Err("Unsupported map mesh version.".into());
        }
        for t in &index.tiles {
            if !t.cell_metres.is_finite()
                || t.cell_metres <= 0.
                || !t.bounds.iter().all(|v| v.is_finite())
                || !crate::common::all_components_normal(Path::new(&t.file))
            {
                return Err("Invalid detail tile in the selected import.".into());
            }
        }
        let detail = index
            .tiles
            .iter()
            .map(|t| t.cell_metres)
            .reduce(f32::min)
            .unwrap_or(atlas.meta.world_size / atlas.meta.width.max(1) as f32);
        let size = scaled_size(
            (atlas.meta.world_size / detail).ceil() as f64,
            options.sampling_scale,
        )
        .ok_or("PNG dimensions exceed the supported export size.")?;
        let projection = if options.aurora && options.model && atlas.layer.is_surface_or_land() {
            Some(crate::aurora::read_projection(
                assets::loaded_directory().unwrap_or(root),
                options.exploded,
            )?)
        } else {
            None
        };
        let core = assets::loaded_directory().unwrap_or(root);
        for (requested, dataset) in [
            (options.alien || options.degasi, "base-models"),
            (
                options.wrecks || options.lifepods || options.props,
                "object-models",
            ),
        ] {
            if requested && !core.join(dataset).join("index.json").is_file() {
                return Err(format!(
                    "Import {dataset} in Import data before exporting these models."
                ));
            }
        }
        let mut bases = Vec::new();
        if options.alien || options.degasi || options.wrecks || options.lifepods || options.props {
            let core = assets::loaded_directory().unwrap_or(root);
            let mut facilities = std::collections::BTreeSet::new();
            for record in crate::structures::read_indexes(core)? {
                if !facilities.insert(record.key().to_owned()) {
                    continue;
                }
                if record.visible(atlas) {
                    let image = if record.textured(atlas) {
                        Some(crate::aurora::read_image(
                            &core.join(&record.dataset),
                            &record.projection,
                        )?)
                    } else {
                        None
                    };
                    bases.push((record, image));
                }
            }
        }
        let mesh_sidecar = if options.mesh_depth {
            if !atlas.grids_available || mesh.is_none() {
                return Err("No Mesh Depth Sidecar".into());
            }
            if atlas.layer != MapLayer::Surface || !options.depth {
                return Err("Surface Only".into());
            }
            if options.texture {
                return Err("Terrain Textures On".into());
            }
            if atlas.meta.capabilities().floating_island && !options.floating_island {
                return Err("Floating Island Off".into());
            }
            let (sidecar, status) = crate::mesh_depth::discover(root, &atlas.meta);
            let sidecar = sidecar.ok_or_else(|| status.note())?;
            if sidecar.cache_key() != options.mesh_depth_key
                || sidecar.resolution() != options.mesh_depth_resolution
            {
                return Err("Mesh Depth Stale".into());
            }
            Some(sidecar)
        } else {
            None
        };
        let materials = if options.texture && !index.tiles.is_empty() {
            terrain_colours::TileMaterials::open(root)?
        } else {
            None
        };
        let temporary = destination.with_extension(format!("png.{}.part", std::process::id()));
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        let writer = {
            let mut encoder = png::Encoder::new(BufWriter::new(file), size as u32, size as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            if options.fast_png {
                encoder.set_compression(png::Compression::Fast);
            }
            encoder
                .write_header()
                .and_then(|w| w.into_stream_writer())
                .map_err(|e| e.to_string())
        };
        let writer = match writer {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_file(&temporary);
                return Err(e);
            }
        };
        let view = &atlas.maps[atlas.layer.index().min(atlas.maps.len() - 1)];
        let raster_range = if raster {
            maps::terrain_range_with(
                &view.heights,
                &view.regions,
                &view.names,
                options.depth_params,
            )
        } else {
            [0., 0.]
        };
        // Trim Map Edge cuts through this mask. Depth Colouring
        // also reads it so trimmed cells are not painted void.
        let trim_inside = if atlas.grids_available
            && ((raster && options.trim_map_edge) || colour_depth_active(&options))
        {
            Some(maps::trim_inside(&atlas.meta, &atlas.map_biomes))
        } else {
            None
        };
        Ok(Self {
            destination,
            temporary,
            writer: Some(WriterThread::spawn(writer)),
            materials,
            block: block_size(size, options.small_sections),
            index: index.tiles,
            candidates: Vec::new(),
            next: 0,
            size,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            started: false,
            strip: Vec::new(),
            preview_side: preview_side(size, options.full_preview),
            preview_pixels: vec![
                0;
                preview_side(size, options.full_preview)
                    * preview_side(size, options.full_preview)
                    * 4
            ],
            preview_revision: 0,
            matrix: [0.; 16],
            options,
            projection,
            mesh_sidecar,
            raster,
            raster_range,
            trim_inside,
            bases,
        })
    }
    fn render(&self, gl: &glow::Context, gpu: &mut Gpu, atlas: &Atlas) {
        let rect = egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(self.width as f32, self.height as f32),
        );
        gpu.paint(
            gl,
            None,
            egui::PaintCallbackInfo {
                viewport: rect,
                clip_rect: rect,
                pixels_per_point: 1.,
                screen_size_px: [self.width as u32, self.height as u32],
            },
            self.matrix,
            10000.,
            RenderOptions {
                eye: [0., 10000., 0.],
                target: [0.; 3],
                opening: 0.,
                biome: if self.options.biome && atlas.grids_available {
                    maps::sanitize_biome_shading(self.options.biome_shading)
                } else {
                    0.0
                },
                relief: if atlas.grids_available {
                    self.options.depth
                } else {
                    true
                },
                depth_params: self.options.depth_params,
                terrain: true,
                terrain_colours: self.options.texture && atlas.terrain_textures_available,
                trim_map_edge: self.options.trim_map_edge && atlas.grids_available,
                range: [-10000., 10000.],
                scene: &Scene::default(),
                pick: None,
                cursor: None,
                clicked: false,
                focus: false,
                mesh_depth: None,
            },
        );
    }
    /// Composite in output pixel coordinates, retaining matching line widths across
    /// streamed blocks. Scanline polygon filling avoids per-pixel polygon tests.
    fn decorate(&self, pixels: &mut [u8], atlas: &Atlas) {
        // Colour Depth empty-cell void first, under
        // grids/borders/objects; the legend bar goes on last.
        if colour_depth_active(&self.options) {
            paint_export_void(
                pixels,
                self.width,
                self.height,
                self.x,
                self.y,
                self.size,
                atlas.meta.width,
                atlas.meta.height,
                &atlas.maps[atlas.layer.index()].heights,
                self.trim_inside.as_deref(),
                self.options.trim_map_edge,
            );
        }
        let step = atlas.meta.world_size / self.size as f32;
        let world = |x: f32, y: f32| {
            [
                atlas.meta.origin[0] + x * step,
                atlas.meta.origin[2] + atlas.meta.world_size - y * step,
            ]
        };
        let clipped = |b: [f32; 4]| -> (std::ops::Range<usize>, std::ops::Range<usize>) {
            let x0 = ((b[0] - atlas.meta.origin[0]) / step - self.x as f32 - 1.)
                .floor()
                .clamp(0., self.width as f32) as usize;
            let x1 = ((b[2] - atlas.meta.origin[0]) / step - self.x as f32 + 1.)
                .ceil()
                .clamp(0., self.width as f32) as usize;
            let y0 =
                ((atlas.meta.origin[2] + atlas.meta.world_size - b[3]) / step - self.y as f32 - 1.)
                    .floor()
                    .clamp(0., self.height as f32) as usize;
            let y1 = ((atlas.meta.origin[2] + atlas.meta.world_size - b[1]) / step - self.y as f32
                + 1.)
                .ceil()
                .clamp(0., self.height as f32) as usize;
            (x0..x1, y0..y1)
        };
        let mut blend = |x: usize, top: usize, colour: [u8; 3], alpha: f32| {
            if x >= self.width || top >= self.height {
                return;
            }
            let i = ((self.height - 1 - top) * self.width + x) * 4;
            for c in 0..3 {
                pixels[i + c] =
                    (pixels[i + c] as f32 * (1. - alpha) + colour[c] as f32 * alpha).round() as u8;
            }
        };
        if let Some(projection) = &self.projection {
            let b = projection.bounds;
            let image = &projection.pixels;
            let (xs, ys) = clipped(b);
            for top in ys {
                for x in xs.clone() {
                    let p = world((self.x + x) as f32 + 0.5, (self.y + top) as f32 + 0.5);
                    if p[0] >= b[0] && p[0] < b[2] && p[1] >= b[1] && p[1] < b[3] {
                        let u = ((p[0] - b[0]) / (b[2] - b[0]) * image.width() as f32) as u32;
                        let v = ((b[3] - p[1]) / (b[3] - b[1]) * image.height() as f32) as u32;
                        let pixel =
                            image.get_pixel(u.min(image.width() - 1), v.min(image.height() - 1));
                        blend(
                            x,
                            top,
                            [pixel[0], pixel[1], pixel[2]],
                            pixel[3] as f32 / 255.,
                        );
                    }
                }
            }
        }
        if self.options.aurora
            && atlas.aurora_shape_available
            && self.projection.is_none()
            && atlas.layer.is_surface_or_land()
        {
            let rings = if !atlas.aurora_exploded && !atlas.aurora_shape.intact_polygons.is_empty()
            {
                &atlas.aurora_shape.intact_polygons
            } else {
                &atlas.aurora_shape.polygons
            };
            for top in 0..self.height {
                let z = world(0., (self.y + top) as f32 + 0.5)[1];
                for ring in rings {
                    let mut intersections = Vec::new();
                    for i in 0..ring.len() {
                        let a = ring[i];
                        let b = ring[(i + 1) % ring.len()];
                        if (a[1] > z) != (b[1] > z) {
                            intersections.push(a[0] + (z - a[1]) * (b[0] - a[0]) / (b[1] - a[1]));
                        }
                    }
                    intersections.sort_by(f32::total_cmp);
                    for pair in intersections.as_chunks::<2>().0 {
                        let left = ((pair[0] - atlas.meta.origin[0]) / step - self.x as f32 - 0.5)
                            .ceil()
                            .max(0.) as usize;
                        let right = ((pair[1] - atlas.meta.origin[0]) / step - self.x as f32 - 0.5)
                            .ceil()
                            .max(0.) as usize;
                        for x in left.min(self.width)..right.min(self.width) {
                            blend(x, top, [255, 193, 87], 0.30);
                        }
                    }
                }
            }
        }
        for (record, projection) in &self.bases {
            let (xs, ys) = clipped(record.projection.bounds);
            if xs.is_empty() || ys.is_empty() {
                continue;
            }
            if let Some(projection) = projection {
                let b = projection.bounds;
                let image = &projection.pixels;
                for top in ys.clone() {
                    for x in xs.clone() {
                        let p = world((self.x + x) as f32 + 0.5, (self.y + top) as f32 + 0.5);
                        if p[0] >= b[0] && p[0] < b[2] && p[1] >= b[1] && p[1] < b[3] {
                            let u = ((p[0] - b[0]) / (b[2] - b[0]) * image.width() as f32) as u32;
                            let v = ((b[3] - p[1]) / (b[3] - b[1]) * image.height() as f32) as u32;
                            let c = image
                                .get_pixel(u.min(image.width() - 1), v.min(image.height() - 1));
                            blend(x, top, [c[0], c[1], c[2]], c[3] as f32 / 255.);
                        }
                    }
                }
            } else {
                let c = record.colour();
                for top in ys.clone() {
                    let z = world(0., (self.y + top) as f32 + 0.5)[1];
                    for ring in &record.polygons {
                        let mut intersections = Vec::new();
                        for i in 0..ring.len() {
                            let a = ring[i];
                            let b = ring[(i + 1) % ring.len()];
                            if (a[1] > z) != (b[1] > z) {
                                intersections
                                    .push(a[0] + (z - a[1]) * (b[0] - a[0]) / (b[1] - a[1]));
                            }
                        }
                        intersections.sort_by(f32::total_cmp);
                        for pair in intersections.as_chunks::<2>().0 {
                            let left =
                                ((pair[0] - atlas.meta.origin[0]) / step - self.x as f32 - 0.5)
                                    .ceil()
                                    .max(0.) as usize;
                            let right =
                                ((pair[1] - atlas.meta.origin[0]) / step - self.x as f32 - 0.5)
                                    .ceil()
                                    .max(0.) as usize;
                            for x in left.min(self.width)..right.min(self.width) {
                                blend(x, top, [c.r(), c.g(), c.b()], 0.30);
                            }
                        }
                    }
                }
            }
        }
        if self.options.grid || self.options.subgrid {
            for top in 0..self.height {
                for x in 0..self.width {
                    let p = world((self.x + x) as f32 + 0.5, (self.y + top) as f32 + 0.5);
                    let near = |spacing: f32| {
                        p.iter().any(|v| {
                            let r = v.rem_euclid(spacing);
                            r.min(spacing - r) < step * 0.6
                        })
                    };
                    if self.options.grid && near(100.) {
                        blend(x, top, [235, 242, 246], 0.65);
                    } else if self.options.subgrid && near(20.) {
                        blend(x, top, [220, 231, 238], 0.25);
                    }
                }
            }
        }
        if self.options.borders {
            for edge in atlas.biome_border_segments() {
                let p = maps::contour_world(&atlas.meta, edge[0]);
                let q = maps::contour_world(&atlas.meta, edge[1]);
                let to_pixel = |p: [f32; 2]| {
                    [
                        (p[0] - atlas.meta.origin[0]) / step - self.x as f32,
                        (atlas.meta.origin[2] + atlas.meta.world_size - p[1]) / step
                            - self.y as f32,
                    ]
                };
                let a = to_pixel(p);
                let b = to_pixel(q);
                if a[0].min(b[0]) > self.width as f32 + 2.
                    || a[0].max(b[0]) < -2.
                    || a[1].min(b[1]) > self.height as f32 + 2.
                    || a[1].max(b[1]) < -2.
                {
                    continue;
                }
                let n = ((b[0] - a[0]).abs().max((b[1] - a[1]).abs()) * 2.)
                    .ceil()
                    .max(1.) as usize;
                // Export is a full-map image, so use the fit-to-world
                // border width, scaled by sampling scale. A circular
                // brush keeps the weight even at segment joins instead
                // of the old square brush, whose corners made the
                // staircase look blocky and dashed at 1x.
                let radius = maps::BIOME_BORDER_WIDTH_FIT * self.options.sampling_scale / 2.0;
                let reach = radius.ceil() as isize;
                for i in 0..=n {
                    let t = i as f32 / n as f32;
                    let x = (a[0] + (b[0] - a[0]) * t).round() as isize;
                    let y = (a[1] + (b[1] - a[1]) * t).round() as isize;
                    for dy in -reach..=reach {
                        for dx in -reach..=reach {
                            if (dx * dx + dy * dy) as f32 <= radius * radius
                                && x + dx >= 0
                                && y + dy >= 0
                            {
                                blend(
                                    (x + dx) as usize,
                                    (y + dy) as usize,
                                    [248, 197, 95],
                                    maps::BIOME_BORDER_ALPHA as f32 / 255.,
                                );
                            }
                        }
                    }
                }
            }
        }
        if colour_legend_active(&self.options) {
            paint_export_legend(
                pixels,
                self.width,
                self.height,
                self.x,
                self.y,
                self.size,
                self.options.depth_params,
            );
        }
    }
    /// Grids-only raster block: nearest-cell sampling of the
    /// current layer grid, shaded like the 2D Depth/Biome maps.
    fn tick_raster(&mut self, atlas: &Atlas) -> Result<bool, String> {
        if !atlas.grids_available {
            return Err("No Terrain Grid".into());
        }
        if !self.started {
            self.width = self.block[0].min(self.size - self.x);
            self.height = self.block[1].min(self.size - self.y);
            if self.x == 0 {
                let len = self.size * self.height * 4;
                self.strip = self
                    .writer
                    .as_ref()
                    .and_then(|w| w.take_recycled())
                    .filter(|b| b.len() == len)
                    .unwrap_or_else(|| vec![0; len]);
            }
            self.started = true;
        }
        let meta = &atlas.meta;
        let view = &atlas.maps[atlas.layer.index()];
        let shader = maps::ReliefShader::new(
            meta,
            self.raster_range,
            maps::biome_tinted_params(self.options.depth_params, self.options.biome),
        );
        let mut pixels = vec![0; self.width * self.height * 4];
        for top in 0..self.height {
            let gy =
                (meta.height - 1) - ((self.y + top) * meta.height / self.size).min(meta.height - 1);
            for x in 0..self.width {
                let gx = ((self.x + x) * meta.width / self.size).min(meta.width - 1);
                let i = gy * meta.width + gx;
                if self.options.trim_map_edge
                    && self
                        .trim_inside
                        .as_ref()
                        .is_some_and(|inside| !inside.get(i).copied().unwrap_or(false))
                {
                    continue;
                }
                let region = view
                    .regions
                    .get(i)
                    .copied()
                    .unwrap_or(atlas_core::REGION_NONE);
                let height = view.heights.get(i).copied().unwrap_or(f32::NAN);
                let colour = if self.options.depth {
                    if !height.is_finite() {
                        if self.options.depth_params.depth_colouring {
                            egui::Color32::from_rgb(
                                maps::DEPTH_COLOUR_VOID[0],
                                maps::DEPTH_COLOUR_VOID[1],
                                maps::DEPTH_COLOUR_VOID[2],
                            )
                        } else {
                            egui::Color32::from_rgb(6, 21, 33)
                        }
                    } else {
                        let light = shader.value(&view.heights, meta, gx, gy);
                        if !self.options.biome {
                            // Pure ramp x shade when colouring, grey
                            // otherwise, through the shared formula.
                            maps::depth_colour(
                                height,
                                light,
                                [128.0; 3],
                                self.options.depth_params,
                                true,
                                0.0,
                            )
                        } else {
                            let mut rgb = [0.0; 3];
                            let mut total = 0.0;
                            for oy in -2isize..=2 {
                                for ox in -2isize..=2 {
                                    let xx = (gx as isize + ox).clamp(0, meta.width as isize - 1)
                                        as usize;
                                    let yy = (gy as isize + oy).clamp(0, meta.height as isize - 1)
                                        as usize;
                                    let r = view.regions[yy * meta.width + xx];
                                    if r == atlas_core::REGION_NONE {
                                        continue;
                                    }
                                    let weight = ((3 - ox.abs()) * (3 - oy.abs())) as f32;
                                    let c = crate::map_screen::color(r as usize);
                                    for (v, channel) in rgb.iter_mut().zip([c.r(), c.g(), c.b()]) {
                                        *v += channel as f32 * weight;
                                    }
                                    total += weight;
                                }
                            }
                            for v in &mut rgb {
                                *v /= total.max(1.0);
                            }
                            // Shared formula: biome pigment over
                            // grey, or over the ramp by Biome
                            // Shading when Depth Colouring is on.
                            maps::depth_colour(
                                height,
                                light,
                                rgb,
                                maps::biome_tinted_params(self.options.depth_params, true),
                                false,
                                self.options.biome_shading,
                            )
                        }
                    }
                } else if self.options.biome {
                    if region == atlas_core::REGION_NONE {
                        continue;
                    }
                    crate::map_screen::color(region as usize)
                } else {
                    continue;
                };
                let dst = ((self.height - 1 - top) * self.width + x) * 4;
                // Flat biome fill fades with Biome Shading, as on
                // the desktop map; depth shading bakes it in above.
                let alpha = if !self.options.depth && self.options.biome {
                    (255.0 * maps::sanitize_biome_shading(self.options.biome_shading)).round() as u8
                } else {
                    255
                };
                pixels[dst..dst + 4].copy_from_slice(&[colour.r(), colour.g(), colour.b(), alpha]);
            }
        }
        self.decorate(&mut pixels, atlas);
        self.finish_block(pixels)
    }
    /// Advance one tile batch/block; the worker batches these steps under a time budget.
    /// A bounded GPU LRU reuses repaired geometry across neighbouring blocks.
    fn tick(
        &mut self,
        gl: &glow::Context,
        gpu: &mut Gpu,
        root: &Path,
        atlas: &Atlas,
    ) -> Result<bool, String> {
        if !self.started {
            // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
            let limit = unsafe {
                gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE)
                    .min(gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE))
            }
            .max(1) as usize;
            self.width = self.block[0].min(limit).min(self.size - self.x);
            self.height = self.block[1].min(limit).min(self.size - self.y);
            if self.x == 0 {
                let len = self.size * self.height * 4;
                self.strip = self
                    .writer
                    .as_ref()
                    .and_then(|w| w.take_recycled())
                    .filter(|b| b.len() == len)
                    .unwrap_or_else(|| vec![0; len]);
            }
            let step = atlas.meta.world_size / self.size as f32;
            let min_x = atlas.meta.origin[0] + self.x as f32 * step;
            let max_z = atlas.meta.origin[2] + atlas.meta.world_size - self.y as f32 * step;
            let max_x = min_x + self.width as f32 * step;
            let min_z = max_z - self.height as f32 * step;
            let sx = 2. / (max_x - min_x);
            let sz = 2. / (max_z - min_z);
            self.matrix = [
                sx,
                0.,
                0.,
                0.,
                0.,
                0.,
                -1. / 10000.,
                0.,
                0.,
                sz,
                0.,
                0.,
                -(min_x + max_x) * 0.5 * sx,
                -(min_z + max_z) * 0.5 * sz,
                0.,
                1.,
            ];
            self.candidates = self
                .index
                .iter()
                .filter(|t| {
                    t.bounds[0] <= max_x
                        && t.bounds[3] >= min_x
                        && t.bounds[2] <= max_z
                        && t.bounds[5] >= min_z
                })
                .cloned()
                .collect();
            self.next = 0;
            gpu.export_clear = true;
            self.render(gl, gpu, atlas);
            gpu.export_clear = false;
            self.started = true;
        }
        if self.next < self.candidates.len() {
            let end = batch_end(&self.candidates, self.next);
            // Decode cache misses in parallel (file IO, zlib, validation,
            // seam welding); GL upload stays on this thread, in candidate
            // order, so the rendered result is unchanged.
            let mut slots: Vec<Option<DetailGeometry>> = Vec::new();
            let mut misses: Vec<usize> = Vec::new();
            for (offset, entry) in self.candidates[self.next..end].iter().enumerate() {
                if let Some(i) = gpu.export_tiles.iter().position(|t| t.key == entry.key) {
                    slots.push(gpu.export_tiles.remove(i));
                } else {
                    slots.push(None);
                    misses.push(offset);
                }
            }
            if !misses.is_empty() {
                let workers = tile_decode_workers().min(misses.len());
                let candidates = &self.candidates;
                let materials = self.materials.as_ref();
                let texture = self.options.texture;
                let next = self.next;
                let chunk = misses.len().div_ceil(workers);
                let decoded: Vec<(usize, DecodedTile)> = thread::scope(|scope| {
                    let handles: Vec<_> = misses
                        .chunks(chunk)
                        .map(|group| {
                            scope.spawn(move || {
                                group
                                    .iter()
                                    .map(|&offset| {
                                        let entry = &candidates[next + offset];
                                        (
                                            offset,
                                            read_detail_for_export(root, entry, materials, texture),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .flat_map(|h| h.join().unwrap_or_default())
                        .collect()
                });
                let mut meshes: Vec<Option<(Mesh, Option<Vec<u8>>)>> =
                    (0..slots.len()).map(|_| None).collect();
                for (offset, result) in decoded {
                    meshes[offset] = Some(result?);
                }
                for offset in misses {
                    let entry = &self.candidates[self.next + offset];
                    let (mesh, types) = meshes[offset].take().ok_or("Tile decode lost")?;
                    slots[offset] = Some(DetailGeometry::new(
                        gl,
                        entry,
                        mesh,
                        Some(atlas),
                        self.options.texture,
                        types,
                        gpu.terrain_colours.as_ref(),
                    )?);
                }
            }
            for tile in slots.into_iter().flatten() {
                gpu.tiles.push(tile);
            }
            self.render(gl, gpu, atlas);
            let step = atlas.meta.world_size / self.size as f32;
            let right = atlas.meta.origin[0] + (self.x + self.width) as f32 * step;
            let bottom =
                atlas.meta.origin[2] + atlas.meta.world_size - (self.y + self.height) as f32 * step;
            for tile in gpu.tiles.drain(..) {
                // A tile wholly behind the scanline will never be needed again.
                // Do not let completed interior tiles evict useful boundary tiles.
                if (self.x + self.width < self.size && tile.bounds[3] >= right)
                    || (self.y + self.height < self.size && tile.bounds[2] <= bottom)
                {
                    gpu.export_tiles.push_back(tile);
                } else {
                    gpu.export_retired.push(tile);
                }
            }
            // Retain prepared, welded meshes/material batches across adjacent blocks.
            // Texture handles remain shared with the overview, never duplicated.
            let mut bytes: usize = gpu.export_tiles.iter().map(|t| t.bytes).sum();
            while bytes > 256 * 1024 * 1024 {
                if let Some(tile) = gpu.export_tiles.pop_front() {
                    bytes = bytes.saturating_sub(tile.bytes);
                    gpu.export_retired.push(tile);
                } else {
                    break;
                }
            }
            // Bound deferred destruction memory; destroying at the cap is
            // rare and still batched rather than per tile.
            let retired: usize = gpu.export_retired.iter().map(|t| t.bytes).sum();
            if retired > 256 * 1024 * 1024 {
                for tile in gpu.export_retired.drain(..) {
                    tile.destroy(gl);
                }
            }
            self.next = end;
            return Ok(false);
        }
        let mut pixels = vec![0; self.width * self.height * 4];
        // Keep weighted layers unnormalized while streaming source meshes. Resolve
        // once per output block, after every equal-depth contribution is present.
        gpu.resolve_terrain(gl);
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(gpu.resolved));
            gl.read_pixels(
                0,
                0,
                self.width as i32,
                self.height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
        // Readback already synchronised with the GPU, so retired tile
        // buffers can be destroyed now without an extra stall.
        for tile in gpu.export_retired.drain(..) {
            tile.destroy(gl);
        }
        if let Some(sidecar) = &self.mesh_sidecar {
            let surface = &atlas.maps[MapLayer::Surface.index()];
            let shaded = crate::mesh_depth::shade_block(
                sidecar,
                &crate::mesh_depth::ShadeRequest {
                    meta: &atlas.meta,
                    surface_heights: &surface.heights,
                    regions: &surface.regions,
                    names: &atlas.meta.biomes,
                    params: self.options.depth_params,
                    neutral: !self.options.biome
                        || (self.options.depth_params.neutral
                            && !self.options.depth_params.depth_colouring),
                    biome_shading: self.options.biome_shading,
                    output_side: self.size,
                    rect: [self.x, self.y, self.width, self.height],
                    background_alpha: true,
                },
            )?;
            apply_mesh_depth(&mut pixels, self.width, self.height, &shaded);
        }
        self.decorate(&mut pixels, atlas);
        self.finish_block(pixels)
    }
    /// Preview, strip and advance after one decorated block.
    /// Pixels are GL row order (bottom row first).
    fn finish_block(&mut self, pixels: Vec<u8>) -> Result<bool, String> {
        paint_preview(
            &mut self.preview_pixels,
            self.preview_side,
            self.size,
            self.x,
            self.y,
            self.width,
            self.height,
            &pixels,
        );
        self.preview_revision += 1;
        for row in 0..self.height {
            let dst = (row * self.size + self.x) * 4;
            let src = (self.height - 1 - row) * self.width * 4;
            self.strip[dst..dst + self.width * 4]
                .copy_from_slice(&pixels[src..src + self.width * 4]);
        }
        self.x += self.width;
        self.started = false;
        if self.x == self.size {
            let strip = std::mem::take(&mut self.strip);
            self.writer
                .as_ref()
                .ok_or("PNG writer closed")?
                .send_strip(strip)?;
            self.x = 0;
            self.y += self.height;
        }
        if self.y == self.size {
            self.writer.take().ok_or("PNG writer closed")?.finish()?;
            if self.destination.exists() {
                return Err("Destination already exists; export was not replaced.".into());
            }
            std::fs::rename(&self.temporary, &self.destination).map_err(|e| e.to_string())?;
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queue_preserves_fifo_and_reserves_destinations() {
        let config = |name: &str| Configuration {
            core: PathBuf::from("core"),
            root: PathBuf::from("map"),
            destination: PathBuf::from(name),
            layer: MapLayer::Surface.index(),
            layer_name: "Surface".into(),
            cave: 0,
            height: -100.,
            biome: true,
            depth: true,
            options: Options::default(),
        };
        let mut queue = Queue::default();
        queue.pending.push_back(config("first.png"));
        queue.pending.push_back(config("second.png"));
        assert!(queue.contains(Path::new("first.png")));
        assert!(queue.contains(Path::new("second.png")));
        queue.poll_with(|job| {
            assert_eq!(job.destination, Path::new("first.png"));
            Err("controlled failure".into())
        });
        assert_eq!(queue.pending.len(), 1);
        assert!(!queue.contains(Path::new("first.png")));
        queue.poll_with(|job| {
            assert_eq!(job.destination, Path::new("second.png"));
            Err("controlled failure 2".into())
        });
        assert_eq!(queue.history.len(), 2);
        assert!(queue.pending.is_empty());
    }
    #[test]
    #[ignore = "requires ATLAS_EXPORT_EXE and ATLAS_EXPORT_DATA with a local graphics session"]
    fn queued_exports_complete_sequentially() {
        let exe = PathBuf::from(std::env::var_os("ATLAS_EXPORT_EXE").unwrap());
        let data = PathBuf::from(std::env::var_os("ATLAS_EXPORT_DATA").unwrap());
        let output = std::env::temp_dir().join(format!("atlas-queue-proof-{}", std::process::id()));
        std::fs::create_dir_all(&output).unwrap();
        let mut queue = Queue::default();
        for index in 0..2 {
            queue.pending.push_back(Configuration {
                core: data.clone(),
                root: data.clone(),
                destination: output.join(format!("{index}.png")),
                layer: MapLayer::Surface.index(),
                layer_name: "Surface".into(),
                cave: 0,
                height: -100.,
                biome: false,
                depth: true,
                options: Options {
                    texture: false,
                    grid: index == 1,
                    ..Default::default()
                },
            });
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(180);
        loop {
            queue.poll_with(|config| Background::spawn_at(config, &exe));
            if queue.active.is_none() && queue.pending.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "export queue timed out"
            );
            if !queue.pending.is_empty() {
                assert!(!output.join("1.png").exists());
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert_eq!(queue.history.len(), 2, "{:?}", queue.history);
        assert!(
            queue.history.iter().all(|s| s.starts_with("Saved ")),
            "{:?}",
            queue.history
        );
        for index in 0..2 {
            let bytes = std::fs::read(output.join(format!("{index}.png"))).unwrap();
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        }
        eprintln!(
            "Two queued PNGs completed sequentially: {}",
            output.display()
        );
    }
    #[test]
    fn export_configuration_preserves_independent_options() {
        let options: Options = serde_json::from_value(serde_json::json!({
            "profile":"full-quarter", "grid":true, "subgrid":true,
            "texture":false, "biome":false, "borders":true, "aurora":true,
            "exploded":false, "depth":false, "smooth_edges":true
        }))
        .unwrap();
        let restored: Options =
            serde_json::from_slice(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(restored.grid && restored.subgrid && restored.borders && restored.aurora);
        assert!(!restored.texture && !restored.biome && !restored.depth && !restored.exploded);
        assert_eq!(restored.profile, "full-quarter");
        // Legacy profile derives the 1 m grids + quarter mesh pair.
        assert_eq!(
            restored.pair(),
            (Some("full-1m".into()), Some("full-quarter".into()))
        );
        let defaults: Options = serde_json::from_str("{}").unwrap();
        assert!(defaults.texture && defaults.depth);
        // Missing export options from older queued configurations
        // keep the full imported edge. A retired smooth_edges key in
        // an older queued configuration is ignored on deserialize.
        assert!(!defaults.trim_map_edge);
        assert!(!Options::default().trim_map_edge);
        assert_eq!(
            defaults.depth_params,
            maps::DepthPreset::DesktopClassic.params()
        );
        assert_eq!(
            Options::default().depth_params,
            maps::DepthPreset::DesktopClassic.params()
        );
        assert!(!defaults.mesh_depth && defaults.mesh_depth_key.is_empty());
        // Frozen Mesh Depth source and params survive the queue
        // configuration round trip unchanged.
        let frozen = Options {
            mesh_depth: true,
            mesh_depth_key: "mesh-depth-v1-8192-abc-def".into(),
            mesh_depth_resolution: 8192,
            depth_params: maps::DepthPreset::Reference.params(),
            ..Default::default()
        };
        let restored: Options =
            serde_json::from_slice(&serde_json::to_vec(&frozen).unwrap()).unwrap();
        assert!(restored.mesh_depth);
        assert_eq!(restored.mesh_depth_key, "mesh-depth-v1-8192-abc-def");
        assert_eq!(restored.mesh_depth_resolution, 8192);
        assert_eq!(restored.depth_params.preset(), maps::DepthPreset::Reference);
        // Feature off gates Mesh Depth out of a frozen configuration.
        let gated = frozen.gated(true, crate::Game::Subnautica.capabilities(), false);
        assert!(!gated.mesh_depth && gated.mesh_depth_key.is_empty());
    }
    #[test]
    fn export_pair_gating_is_independent() {
        let capabilities = crate::Game::Subnautica.capabilities();
        // Grids-only: texture and Mesh Depth clear, grid options stay.
        let grids_only = Options {
            grids: Some("full-1m".into()),
            biome: true,
            depth: true,
            borders: true,
            texture: true,
            mesh_depth: true,
            mesh_depth_key: "key".into(),
            mesh_depth_resolution: 8192,
            ..Default::default()
        }
        .gated(true, capabilities, true);
        assert_eq!(grids_only.pair(), (Some("full-1m".into()), None));
        assert!(grids_only.biome && grids_only.depth && grids_only.borders);
        assert!(!grids_only.texture && !grids_only.mesh_depth);
        // Mesh-only: grid options clear, texture stays.
        let mesh_only = Options {
            mesh: Some("full-1m".into()),
            biome: true,
            depth: true,
            borders: true,
            trim_map_edge: true,
            floating_island: true,
            only_current_layer: true,
            texture: true,
            mesh_depth: true,
            ..Default::default()
        }
        .gated(true, capabilities, true);
        assert_eq!(mesh_only.pair(), (None, Some("full-1m".into())));
        assert!(!mesh_only.biome && !mesh_only.depth && !mesh_only.borders);
        assert!(!mesh_only.trim_map_edge && !mesh_only.floating_island);
        assert!(!mesh_only.only_current_layer && !mesh_only.mesh_depth);
        assert!(mesh_only.texture);
        // Textures and Mesh Depth are mutually exclusive.
        let both = Options {
            grids: Some("full-1m".into()),
            mesh: Some("full-1m".into()),
            texture: true,
            mesh_depth: true,
            mesh_depth_key: "key".into(),
            mesh_depth_resolution: 8192,
            ..Default::default()
        }
        .gated(true, capabilities, true);
        assert!(both.texture && !both.mesh_depth && both.mesh_depth_key.is_empty());
        // Independent pair round-trips through the queue JSON.
        let restored: Options =
            serde_json::from_slice(&serde_json::to_vec(&grids_only).unwrap()).unwrap();
        assert_eq!(restored.pair(), (Some("full-1m".into()), None));
    }
    #[test]
    fn mesh_depth_composite_preserves_alpha_and_background() {
        // 2x2 GL pixels, bottom row first.
        let mut pixels = vec![
            10, 10, 10, 255, // bottom-left terrain
            20, 20, 20, 0, // bottom-right background
            30, 30, 30, 255, // top-left terrain
            40, 40, 40, 255, // top-right, sidecar no-hit
        ];
        let shaded = vec![
            eframe::egui::Color32::from_rgb(1, 2, 3), // north-west
            eframe::egui::Color32::TRANSPARENT,       // north-east no-hit
            eframe::egui::Color32::from_rgb(4, 5, 6), // south-west
            eframe::egui::Color32::from_rgb(7, 8, 9), // south-east
        ];
        apply_mesh_depth(&mut pixels, 2, 2, &shaded);
        assert_eq!(&pixels[0..4], &[4, 5, 6, 255]);
        assert_eq!(&pixels[4..8], &[20, 20, 20, 0]);
        assert_eq!(&pixels[8..12], &[1, 2, 3, 255]);
        assert_eq!(&pixels[12..16], &[40, 40, 40, 255]);
    }
    #[test]
    fn colour_depth_export_void_legend_and_gating() {
        let params = maps::DepthPreset::ColourDepth.params();
        let options = Options {
            depth: true,
            texture: false,
            depth_params: params,
            ..Default::default()
        };
        assert!(colour_depth_active(&options));
        assert!(colour_legend_active(&options));
        // Depth Map off or Terrain Textures on: colouring is not
        // the displayed shading, so no void mask or legend.
        assert!(!colour_depth_active(&Options {
            depth: false,
            ..options.clone()
        }));
        assert!(!colour_depth_active(&Options {
            texture: true,
            ..options.clone()
        }));
        let mut no_legend = params;
        no_legend.depth_legend = false;
        assert!(!colour_legend_active(&Options {
            depth_params: no_legend,
            ..options.clone()
        }));
        // Void fill: 4x4 output over 2x2 heights whose northern
        // row is non-finite and southern row finite (void biome
        // or not, finite keeps its shading). GL row order is
        // bottom first, so the void lands in the last row.
        let mut pixels = vec![9u8; 4 * 4 * 4];
        paint_export_void(
            &mut pixels,
            4,
            4,
            0,
            0,
            4,
            2,
            2,
            &[-100.0, -100.0, f32::NAN, f32::NAN],
            Some(&[true, true, false, false]),
            false,
        );
        assert_eq!(&pixels[0..4], &[9, 9, 9, 9], "south finite untouched");
        assert_eq!(&pixels[48..52], &[0, 0, 127, 255], "north empty void flat");
        // Trim on: trimmed empty cells are left to the trim cut.
        let mut trimmed = vec![9u8; 4 * 4 * 4];
        paint_export_void(
            &mut trimmed,
            4,
            4,
            0,
            0,
            4,
            2,
            2,
            &[-100.0, -100.0, f32::NAN, f32::NAN],
            Some(&[true, true, false, false]),
            true,
        );
        assert_eq!(&trimmed[48..52], &[9, 9, 9, 9], "trimmed cell not void");
        // Legend bar: gradient ends are the ramp endpoint colours
        // and the panel/labels paint above the bar.
        let size = 512usize;
        let mut image = vec![0u8; size * size * 4];
        paint_export_legend(&mut image, size, size, 0, 0, size, params);
        let px = |x: usize, top: usize| {
            let i = ((size - 1 - top) * size + x) * 4;
            [image[i], image[i + 1], image[i + 2], image[i + 3]]
        };
        let bar_width = ((size as f32 * 0.45) as usize).clamp(80, 720);
        let bar_left = (size - bar_width) / 2;
        let bar_height = ((size as f32 * 0.012) as usize).clamp(10, 28);
        let bar_mid = size - 12 - bar_height / 2;
        let left = px(bar_left + 2, bar_mid);
        let right = px(bar_left + bar_width - 3, bar_mid);
        assert!(left[0] > 200 && left[1] < 90, "legend left red {left:?}");
        assert!(
            right[2] > 90 && right[0] < 130,
            "legend right purple {right:?}"
        );
        // Some label/panel pixel above the bar is painted.
        let above = (0..size).any(|x| px(x, bar_mid - bar_height - 8)[3] == 255);
        assert!(above, "legend labels painted");
        // Legend off paints nothing.
        let mut blank = vec![0u8; size * size * 4];
        paint_export_legend(&mut blank, size, size, 0, 0, size, no_legend);
        assert!(blank.iter().all(|v| *v == 0));
        // GLSL ramp is generated from the authored stops.
        let glsl = super::gpu::depth_ramp_glsl();
        assert!(glsl.contains("depth_ramp") && glsl.contains("1650.0"));
        // Stop colours are normalised floats, not 0-255 ints.
        assert!(glsl.contains(&format!("{:.6}", 239.0 / 255.0)));
        assert!(glsl.contains(&format!("{:.6}", 184.0 / 255.0)));
        assert!(glsl.contains(&format!("{:.6}", 52.0 / 255.0)));
    }
    #[test]
    fn export_colour_depth_and_biome_map_are_mutually_exclusive() {
        // Guardrail: the export dialog toggles follow the desktop
        // transitions on the export's frozen state only, restoring
        // the previous parameters rather than Desktop Classic.
        let reference = maps::DepthPreset::Reference.params();
        let mut options = Options {
            biome: true,
            depth: false,
            depth_params: reference,
            previous_depth_params: maps::DepthParams::default(),
            ..Default::default()
        };
        options.set_colour_depth(true);
        assert!(options.colour_depth && !options.biome && options.depth);
        assert_eq!(
            options.depth_params,
            maps::DepthPreset::ColourDepth.params()
        );
        assert_eq!(options.previous_depth_params, reference);
        assert!(options.depth_params_edited);
        // Enabling Biome Map restores the previous parameters.
        options.set_biome(true);
        assert!(options.biome && !options.colour_depth);
        assert_eq!(options.depth_params, reference);
        // Disabling Colour Depth restores them too, Biome Map off.
        options.set_colour_depth(true);
        options.set_colour_depth(false);
        assert!(!options.biome && !options.colour_depth);
        assert_eq!(options.depth_params, reference);
        assert_eq!(options.previous_depth_params, reference);
        // No grid raster in the frozen export: Colour Depth is
        // cleared and the previous parameters restored with it.
        options.set_colour_depth(true);
        let gated = options.gated(true, crate::Game::Subnautica.capabilities(), true);
        assert!(!gated.colour_depth && !gated.biome && !gated.depth);
        assert_eq!(gated.depth_params, reference);
    }
    #[test]
    fn object_render_options_gate_without_losing_dialog_state() {
        let options = Options {
            model: true,
            alien: true,
            alien_texture: true,
            object_textures: true,
            aurora: true,
            ..Default::default()
        };
        assert!(options.object_renders());
        let gated = options
            .clone()
            .gated(false, crate::Game::Subnautica.capabilities(), true);
        assert!(!gated.object_renders());
        // Non-render options survive gating, and the dialog's own
        // options are untouched for when the feature is re-enabled.
        assert!(gated.aurora && options.object_renders());
        assert!(
            options
                .clone()
                .gated(true, crate::Game::Subnautica.capabilities(), true)
                .object_renders()
        );
        assert!(!Options::default().object_renders());
    }
    #[test]
    fn sampling_scale_sizes_and_caps() {
        // A 4096-pixel 1 m mesh across the offered scales.
        assert_eq!(scaled_size(4096., 0.25), Some(1024));
        assert_eq!(scaled_size(4096., 0.5), Some(2048));
        assert_eq!(scaled_size(4096., 1.), Some(4096));
        assert_eq!(scaled_size(4096., 4.), Some(16384));
        assert_eq!(scaled_size(4096., 16.), Some(65536));
        // Beyond the cap and unoffered scales are rejected.
        assert_eq!(scaled_size(8192., 16.), None);
        assert_eq!(scaled_size(4096., 3.), None);
        assert_eq!(scaled_size(0., 1.), None);
        assert_eq!(scale_label(0.25), "1/4×");
        assert!(scale_warning(0.25).unwrap().contains("Low quality"));
        assert!(scale_warning(0.5).unwrap().contains("Low quality"));
        assert_eq!(scale_warning(1.), None);
        assert_eq!(scale_warning(4.), None);
        assert!(scale_warning(8.).unwrap().contains("long time"));
        assert!(scale_warning(16.).unwrap().contains("very large file"));
        assert_eq!(Options::default().sampling_scale, 1.);
        let restored: Options = serde_json::from_str("{}").unwrap();
        assert_eq!(restored.sampling_scale, 1.);
    }
    #[test]
    fn strip_height_bounds_strip_memory() {
        for size in [1024, 4096, 16384, 65536] {
            let bytes = size * strip_height(size) * 4;
            assert!(bytes <= 64 * 1024 * 1024, "{size}: {bytes}");
        }
        assert_eq!(strip_height(4096), 1024);
        assert_eq!(strip_height(65536), 256);
    }
    #[test]
    fn writer_thread_encodes_strips_losslessly() {
        let path =
            std::env::temp_dir().join(format!("atlas-writer-test-{}.png", std::process::id()));
        let file = File::create(&path).unwrap();
        let mut encoder = png::Encoder::new(BufWriter::new(file), 4, 4);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let writer = encoder
            .write_header()
            .unwrap()
            .into_stream_writer()
            .unwrap();
        let thread = WriterThread::spawn(writer);
        let pixels: Vec<u8> = (0..64u8).collect();
        thread.send_strip(pixels[..32].to_vec()).unwrap();
        thread.send_strip(pixels[32..].to_vec()).unwrap();
        thread.finish().unwrap();
        let decoded = image::open(&path).unwrap().to_rgba8();
        assert_eq!(decoded.as_raw(), &pixels);
        let _ = std::fs::remove_file(path);
    }
    #[test]
    fn tile_batches_bound_count_and_indices() {
        let entry = |indices: usize| TileEntry {
            key: String::new(),
            file: String::new(),
            bounds: [0.; 6],
            vertices: 0,
            indices,
            cell_metres: 1.,
        };
        let small: Vec<_> = (0..40).map(|_| entry(1_000)).collect();
        assert_eq!(batch_end(&small, 0), 16);
        assert_eq!(batch_end(&small, 35), 40);
        let large: Vec<_> = (0..10).map(|_| entry(2_000_000)).collect();
        assert_eq!(batch_end(&large, 0), 2);
        assert_eq!(batch_end(&[], 0), 0);
    }
    #[test]
    fn smaller_sections_shrink_both_block_dimensions() {
        assert_eq!(block_size(4096, false), [4096, 1024]);
        assert_eq!(block_size(4096, true), [1024, 512]);
        // Very wide exports already stream short strips; smaller
        // sections only narrow them.
        assert_eq!(block_size(65536, false), [4096, 256]);
        assert_eq!(block_size(65536, true), [1024, 256]);
        assert_eq!(block_size(1024, true), [1024, 512]);
    }
    #[test]
    fn export_visual_completed_area_follows_streaming_order() {
        let mid = ExportVisual {
            size: 4096,
            x: 2048,
            y: 512,
            width: 2048,
            height: 256,
            mesh_next: 3,
            mesh_total: 9,
            block_width: 2048,
            block_height: 256,
            started: true,
            preview_side: 384,
            preview_revision: 2,
        };
        assert_eq!(
            mid.completed_rects(),
            vec![(0, 0, 4096, 512), (0, 512, 2048, 256)]
        );
        assert_eq!(mid.phase(), "Rendering Section");
        assert_eq!(
            ExportVisual {
                started: false,
                ..mid
            }
            .phase(),
            "Preparing Section"
        );
        assert_eq!(
            ExportVisual {
                mesh_next: 9,
                ..mid
            }
            .phase(),
            "Resolving and Encoding"
        );
        assert!(ExportVisual::default().completed_rects().is_empty());
        assert_eq!(mid.section_counts(), (5, 32));
        assert_eq!(ExportVisual::default().section_counts(), (0, 0));
    }
    #[test]
    fn preview_paints_only_completed_sections_north_up() {
        // 4x4 output, 4x4 preview: one preview pixel per output
        // pixel. Complete the top-left 2x2 section; its pixels are
        // GL bottom-up, so the first source row is the section's
        // bottom (output row 1).
        let mut preview = vec![0; 4 * 4 * 4];
        let section: Vec<u8> = [
            [30u8, 0, 0, 255],
            [40, 0, 0, 255],
            [10, 0, 0, 255],
            [20, 0, 0, 255],
        ]
        .concat();
        paint_preview(&mut preview, 4, 4, 0, 0, 2, 2, &section);
        let red = |preview: &[u8], x: usize, y: usize| preview[(y * 4 + x) * 4];
        let alpha = |preview: &[u8], x: usize, y: usize| preview[(y * 4 + x) * 4 + 3];
        assert_eq!(
            [
                red(&preview, 0, 0),
                red(&preview, 1, 0),
                red(&preview, 0, 1),
                red(&preview, 1, 1)
            ],
            [10, 20, 30, 40]
        );
        assert_eq!(alpha(&preview, 0, 0), 255);
        // Everything outside the completed section stays untouched.
        assert_eq!(alpha(&preview, 2, 0), 0);
        assert_eq!(alpha(&preview, 0, 2), 0);
        assert_eq!(alpha(&preview, 3, 3), 0);
        // A later section fills its own area without clearing the first.
        let strip: Vec<u8> = [[200u8, 0, 0, 128]].repeat(8).concat();
        paint_preview(&mut preview, 4, 4, 0, 2, 4, 2, &strip);
        assert_eq!(red(&preview, 0, 0), 10);
        assert_eq!(alpha(&preview, 3, 3), 255);
        // Semi-transparent completed pixels composite over the
        // not-started colour instead of staying invisible.
        assert_eq!(
            red(&preview, 3, 3),
            (200f32 * 128. / 255. + 16. * 127. / 255.).round() as u8
        );
        assert_eq!(preview_side(4096, false), PREVIEW_SIDE);
        assert_eq!(preview_side(4096, true), PREVIEW_SIDE_FULL);
        assert_eq!(preparing_label(true), "Preparing Terrain Textures…");
        assert_eq!(preparing_label(false), "Preparing Terrain…");
        assert_eq!(preview_side(128, true), 128);
    }

    #[test]
    fn finished_export_preview_includes_the_last_section() {
        // The worker writes the final preview, then a success
        // status with no visual. The parent must still take that
        // composite, even with the queue closed, or the finished
        // preview misses its last section.
        let directory = std::env::temp_dir().join(format!(
            "atlas-preview-final-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("status.json"),
            r#"{"progress":1,"message":"Saved x.png","success":true,"visual":null}"#,
        )
        .unwrap();
        let complete = vec![200u8; 2 * 2 * 4];
        std::fs::write(directory.join("preview.rgba"), &complete).unwrap();
        #[cfg(windows)]
        let child = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .spawn()
            .unwrap();
        #[cfg(not(windows))]
        let child = std::process::Command::new("true").spawn().unwrap();
        let mut job = Background {
            child,
            directory: directory.clone(),
            destination: directory.join("x.png"),
            progress: 0.75,
            message: String::new(),
            visual: None,
            // Stale composite from before the last section.
            preview: Some(PreviewData {
                id: directory.display().to_string(),
                revision: 3,
                side: 2,
                pixels: vec![0; 2 * 2 * 4],
            }),
            texture: false,
            started: std::time::Instant::now(),
        };
        // Queue closed (want_preview false) throughout.
        let mut result = None;
        for _ in 0..100 {
            result = job.poll(false).unwrap();
            if result.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(result.as_deref(), Some("Saved x.png"));
        let preview = job.preview.as_ref().unwrap();
        assert_eq!(preview.revision, 4);
        assert_eq!(preview.side, 2);
        assert_eq!(preview.pixels, complete);
        drop(job);
        // Torn or non-square composites are rejected.
        let directory =
            std::env::temp_dir().join(format!("atlas-preview-torn-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(directory.join("preview.rgba"), [0u8; 12]).unwrap();
        assert!(read_preview_file(&directory, 1).is_none());
        let _ = std::fs::remove_dir_all(directory);
    }
    #[test]
    fn game_specific_export_options_gate_by_capability() {
        let options = Options {
            floating_island: true,
            aurora: true,
            model: true,
            exploded: true,
            grids: Some("full-1m".into()),
            mesh: Some("full-1m".into()),
            ..Default::default()
        };
        let bz = options
            .clone()
            .gated(true, crate::Game::BelowZero.capabilities(), true);
        assert!(!bz.floating_island && !bz.aurora && !bz.model && !bz.exploded);
        let sn = options.gated(true, crate::Game::Subnautica.capabilities(), true);
        assert!(sn.floating_island && sn.aurora && sn.model && sn.exploded);
    }
}

#[cfg(all(test, unix))]
mod private_directory_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test]
    fn export_directory_is_owner_only_and_not_reused() {
        let root =
            std::env::temp_dir().join(format!("atlas-private-permission-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        create_private_export_directory(&root).unwrap();
        assert_eq!(
            std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(create_private_export_directory(&root).is_err());
        std::fs::remove_dir(root).unwrap();
    }
}
