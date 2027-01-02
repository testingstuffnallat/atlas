//! Lazy 3D terrain viewer. CPU file loading runs off the UI thread; OpenGL work stays on its thread.
//! A dedicated depth framebuffer isolates 3D depth testing from egui's 2D painter.
use crate::ui_polish::HoverTextOnce as _;
use eframe::{egui, egui_glow, glow};
use glow::HasContext;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
};

use crate::{Atlas, Pick, color, kind_color, save_marker_color, saved_position};
use atlas_core::*;

use crate::{debug, terrain_colours};
mod clipping;
mod export;
use clipping::*;
pub(crate) mod base_export;
pub(crate) mod planner;
pub(crate) mod seams;
pub use export::run_export_worker;

/// Keep large GL uploads out of interactive navigation frames. The bounded
/// decoder can retain its completed result until input is released.
fn camera_input_active(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.pointer.primary_down()
            || i.pointer.secondary_down()
            || i.pointer.middle_down()
            || i.smooth_scroll_delta != egui::Vec2::ZERO
            || camera::CAMERA_MOVE_KEYS.iter().any(|k| i.key_down(*k))
    })
}
fn detail_status_is_diagnostic(status: &str) -> bool {
    status.contains("detail tiles loaded")
        || status.contains("fixed resolution")
        || status.contains("triangles")
}
mod camera;
use camera::*;
pub(crate) mod geometry;
use geometry::*;
mod materials;
use materials::*;
mod visibility;
use visibility::*;
mod gpu;
use gpu::*;
mod mesh_depth_gpu;
pub(crate) use mesh_depth_gpu::{MeshDepthGpu, MeshDepthRender, MeshDepthUploadKey};
mod scene;
pub(crate) use scene::*;

/// Cached terrain choices: grid options first, mesh options second.
type TerrainChoices = (Vec<String>, Vec<String>);

/// Desktop 2D top-down terrain paint mode.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopDownMode {
    Textured,
    MeshDepth,
}
/// Result of a top-down paint attempt. Loading keeps the 2D
/// fallback up while mesh or tiles arrive; Unavailable falls
/// back immediately.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TopDownOutcome {
    Painted { detail_tiles: usize, loading: bool },
    Loading,
    Unavailable,
}
pub struct Viewer {
    export: Option<export::ExportState>,
    export_worker: bool,
    export_status: Option<PathBuf>,
    export_preview_written: u64,
    export_options: export::Options,
    /// Cached export-pair availability: (grids, mesh, textures,
    /// Mesh Depth resolution).
    #[allow(clippy::type_complexity)] // cached pair mirrors export options
    export_pair_cache: Option<(Option<String>, Option<String>, bool, Option<usize>)>,
    /// Cached export dialog terrain choices for one core root;
    /// verifying artifacts is not per-frame dialog work.
    export_choices_cache: Option<(PathBuf, TerrainChoices)>,
    export_queue: export::Queue,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    aurora_receiver: Option<mpsc::Receiver<(bool, Result<(Mesh, Option<ModelSurface>), String>)>>,
    aurora_attempted: [bool; 2],
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    base_receiver: Option<mpsc::Receiver<(String, Result<(Mesh, Option<ModelSurface>), String>)>>,
    base_attempted: std::collections::HashSet<String>,
    root: PathBuf,
    tile_view_key: Option<(Option<ViewKey>, bool, bool, bool)>,
    tile_failed: std::collections::HashSet<String>,
    tile_budget_dropped: usize,
    tile_index: Vec<TileEntry>,
    tile_index_loaded: bool,
    tile_receiver: Option<mpsc::Receiver<DetailLoad>>,
    tile_pending: Option<String>,
    preserve_camera: bool,
    detail_status: String,
    detail_label: String,
    pub(crate) map_render_debug: debug::MapRenderDebug,
    pub(crate) export_view_debug: debug::ExportPreviewDebug,
    pub(crate) small_export_sections: bool,
    debug_wanted: Vec<String>,
    debug_focus: [f32; 3],
    debug_radius: f32,
    debug_full_detail: bool,
    debug_streaming: bool,
    fixed_receiver: Option<mpsc::Receiver<DetailLoad>>,
    fixed_started: bool,
    /// Shared decode queue for full-detail tiles. Workers stay
    /// alive for the view and pop whatever the wanted set needs,
    /// so tiles evicted under the byte budget re-stream when the
    /// camera returns instead of leaving permanent holes.
    fixed_queue: Option<Arc<Mutex<Vec<TileEntry>>>>,
    fixed_queued: std::collections::HashSet<String>,
    fixed_cancel: Arc<std::sync::atomic::AtomicBool>,
    fixed_priority: Arc<Mutex<LoadPriority>>,
    load_aspect: f32,
    receiver: Option<mpsc::Receiver<Result<Mesh, String>>>,
    terrain_receiver: Option<mpsc::Receiver<TerrainLoad>>,
    terrain_started: bool,
    terrain_failed: bool,
    logged_status: Option<String>,
    last_paint_decision: Option<&'static str>,
    /// Cached Mesh Depth relief range and the key it was computed
    /// for: root, dimensions, floating island, percentile/void
    /// parameters and a sampled raster checksum.
    #[allow(clippy::type_complexity)]
    mesh_depth_range_cache: Option<((PathBuf, usize, usize, bool, u32, u32, bool, u64), [f32; 2])>,
    /// Upload key whose Mesh Depth GPU setup failed, so a broken
    /// grid does not retry pigment averaging every frame.
    mesh_depth_gpu_failed: Option<MeshDepthUploadKey>,
    gpu: Option<Arc<Mutex<Gpu>>>,
    camera: Camera,
    bounds: [f32; 6],
    status: Option<String>,
    started: bool,
    invalidated: bool,
    pub(crate) cutaway: bool,
    pub(crate) cut_height: f32,
    pub(crate) cave_cutaway: bool,
    pub(crate) cut_radius: f32,
    pub(crate) speed: f32,
    last_layer: Option<(MapLayer, usize)>,
    pick_result: Arc<Mutex<Option<Hit>>>,
    hover: Option<V3>,
    last_goto: Option<([f32; 2], f32)>,
}
impl Viewer {
    pub fn new(root: PathBuf) -> Self {
        Self {
            export: None,
            export_worker: false,
            export_status: None,
            export_preview_written: 0,
            export_options: Default::default(),
            export_pair_cache: None,
            export_choices_cache: None,
            export_queue: Default::default(),
            aurora_receiver: None,
            aurora_attempted: [false; 2],
            base_receiver: None,
            base_attempted: Default::default(),
            root,
            tile_failed: Default::default(),
            tile_budget_dropped: 0,
            tile_view_key: None,
            tile_index: Vec::new(),
            tile_index_loaded: false,
            tile_receiver: None,
            tile_pending: None,
            preserve_camera: false,
            detail_status: String::new(),
            detail_label: String::new(),
            map_render_debug: debug::MapRenderDebug::Off,
            export_view_debug: debug::ExportPreviewDebug::Off,
            small_export_sections: false,
            debug_wanted: Vec::new(),
            debug_focus: [0.; 3],
            debug_radius: 0.,
            debug_full_detail: false,
            debug_streaming: false,
            load_aspect: 1.,
            fixed_receiver: None,
            fixed_started: false,
            fixed_queue: None,
            fixed_queued: Default::default(),
            fixed_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            fixed_priority: Arc::new(Mutex::new(LoadPriority {
                focus: [0.; 3],
                radius: f32::INFINITY,
                top_down: false,
                matrix: None,
            })),
            receiver: None,
            terrain_receiver: None,
            terrain_started: false,
            terrain_failed: false,
            logged_status: None,
            last_paint_decision: None,
            mesh_depth_range_cache: None,
            mesh_depth_gpu_failed: None,
            gpu: None,
            camera: Camera::first_person_overview(),
            bounds: [-2048.0, -1800.0, -2048.0, 2048.0, 160.0, 2048.0],
            status: None,
            started: false,
            invalidated: false,
            cutaway: false,
            cut_height: 0.0,
            cave_cutaway: true,
            cut_radius: 160.0,
            speed: 60.0,
            last_layer: None,
            pick_result: Arc::new(Mutex::new(None)),
            hover: None,
            last_goto: None,
        }
    }
    pub fn set_root(&mut self, root: PathBuf) {
        if self.root != root {
            crate::runtime_log::event(
                "map.root.change",
                || serde_json::json!({"from": self.root.display().to_string(), "to": root.display().to_string()}),
            );
            self.root = root;
            self.preserve_camera = true;
            self.reload();
        }
    }
    /// Detail status for display. Successful tile and triangle counts are
    /// diagnostics and only show with Map Render Debug enabled; actionable
    /// mismatch, unsupported-index and load-failure messages always show.
    pub fn visible_detail_status(&self, debug: bool) -> &str {
        if debug || !detail_status_is_diagnostic(&self.detail_status) {
            &self.detail_status
        } else {
            ""
        }
    }
    /// Current detail-tile sections for the Map Render Debug overlay:
    /// load order, loading/queued/overview/failed state per section.
    pub(crate) fn map_debug_snapshot(
        &mut self,
        streaming: bool,
        full_detail: Option<bool>,
    ) -> debug::MapRenderSnapshot {
        self.ensure_tile_index();
        let full_detail =
            full_detail.unwrap_or(self.debug_full_detail) && !self.tile_index.is_empty();
        let loaded: std::collections::HashMap<String, bool> = self
            .gpu
            .as_ref()
            .map(|gpu| {
                gpu.lock()
                    .unwrap()
                    .tiles
                    .iter()
                    .map(|t| (t.key.clone(), t.colours.is_some()))
                    .collect()
            })
            .unwrap_or_default();
        let wanted: &[String] = if streaming { &self.debug_wanted } else { &[] };
        let order: std::collections::HashMap<&str, usize> = wanted
            .iter()
            .enumerate()
            .map(|(i, key)| (key.as_str(), i + 1))
            .collect();
        // Full-detail decoding runs several workers in parallel; the
        // next unloaded sections in priority order are the ones in
        // flight (or decoded, waiting for GPU upload).
        let in_flight: std::collections::HashSet<&str> = if streaming && full_detail {
            self.debug_wanted
                .iter()
                .filter(|key| {
                    !loaded.contains_key(key.as_str()) && !self.tile_failed.contains(key.as_str())
                })
                .take(tile_decode_workers())
                .map(|key| key.as_str())
                .collect()
        } else {
            Default::default()
        };
        let sections = self
            .tile_index
            .iter()
            .map(|entry| {
                let section_order = order.get(entry.key.as_str()).copied();
                let loading = streaming
                    && (self.tile_pending.as_deref() == Some(entry.key.as_str())
                        || in_flight.contains(entry.key.as_str()));
                debug::TileSection {
                    key: entry.key.clone(),
                    bounds: entry.bounds,
                    cell_metres: entry.cell_metres,
                    triangles: entry.indices / 3,
                    state: debug::tile_state(
                        loaded.contains_key(&entry.key),
                        self.tile_failed.contains(&entry.key),
                        loading,
                        section_order,
                    ),
                    order: section_order,
                    textured: loaded.get(&entry.key).copied().unwrap_or(false),
                }
            })
            .collect();
        debug::MapRenderSnapshot {
            sections,
            full_detail,
            overview_drawn: !full_detail || loaded.is_empty(),
            streaming,
            detail_label: self.detail_label.clone(),
            focus: self.debug_focus,
            radius: self.debug_radius,
        }
    }
    /// Load the detail-tile index once. Also used by the render-debug
    /// overlay, which must show sections even when tiles are not
    /// streaming (for example Terrain Textures off in the 2D map).
    pub(crate) fn ensure_tile_index(&mut self) {
        if !self.tile_index_loaded {
            self.tile_index_loaded = true;
            if let Ok(bytes) = std::fs::read(self.root.join("mesh3d/index.json")) {
                match serde_json::from_slice::<TileIndex>(&bytes) {
                    Ok(index) if index.version == 1 => {
                        self.tile_index = index
                            .tiles
                            .into_iter()
                            .filter(|t| {
                                t.bounds.iter().all(|v| v.is_finite())
                                    && (0..3).all(|i| t.bounds[i] <= t.bounds[i + 3])
                                    && t.cell_metres > 0.
                                    && t.vertices <= 2_000_000
                                    && t.indices <= 9_000_000
                                    && crate::common::all_components_normal(Path::new(&t.file))
                            })
                            .collect();
                        let profile = std::fs::read(self.root.join("profile.json"))
                            .ok()
                            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                        if let Some(first) = self.tile_index.first() {
                            let source = profile
                                .as_ref()
                                .and_then(|p| p["source"].as_str())
                                .unwrap_or(if first.key.starts_with("Chunk-") {
                                    "mini2"
                                } else {
                                    "full"
                                });
                            let cell = profile
                                .as_ref()
                                .and_then(|p| p["cell_metres"].as_f64())
                                .unwrap_or(first.cell_metres as f64);
                            if !self.tile_index.iter().all(|t| {
                                (t.cell_metres as f64 - cell).abs() < 0.00001
                                    && (source != "mini2" || t.key.starts_with("Chunk-"))
                                    && (source != "full" || t.key.starts_with("batch-"))
                            }) {
                                crate::runtime_log::event(
                                    "map.tiles.index_mismatch",
                                    || serde_json::json!({"root": self.root.display().to_string(), "source": source, "cell_metres": cell, "tiles": self.tile_index.len()}),
                                );
                                self.tile_index.clear();
                                self.detail_status = "Detail Tiles Mismatch".into();
                                return;
                            }
                            let resolution = profile
                                .as_ref()
                                .and_then(|p| p["label"].as_str())
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    format!(
                                        "{} – {} m",
                                        if source == "mini2" {
                                            "Scanner Terrain"
                                        } else {
                                            "Full Terrain"
                                        },
                                        cell
                                    )
                                });
                            self.detail_label = resolution;
                            crate::runtime_log::event(
                                "map.tiles.index_loaded",
                                || serde_json::json!({"root": self.root.display().to_string(), "label": self.detail_label, "source": source, "cell_metres": cell, "tiles": self.tile_index.len()}),
                            );
                        } else {
                            crate::runtime_log::event(
                                "map.tiles.index_empty",
                                || serde_json::json!({"root": self.root.display().to_string()}),
                            );
                        }
                    }
                    _ => {
                        crate::runtime_log::event(
                            "map.tiles.index_unsupported",
                            || serde_json::json!({"root": self.root.display().to_string()}),
                        );
                        self.detail_status = "Unsupported Detail Tile Index".into();
                    }
                }
            } else {
                crate::runtime_log::event(
                    "map.tiles.index_missing",
                    || serde_json::json!({"root": self.root.display().to_string()}),
                );
            }
        }
    }
    fn stream_detail(
        &mut self,
        ctx: &egui::Context,
        gl: &glow::Context,
        atlas: Option<&Atlas>,
        focus: V3,
        radius: f32,
    ) {
        self.ensure_tile_index();
        let Some(gpu) = &self.gpu else { return };
        let mut g = gpu.lock().unwrap();
        // Full-detail mode retains every imported tile, independent of camera distance.
        let full_detail = atlas.is_some_and(|a| !a.terrain_lod) && !self.tile_index.is_empty();
        self.debug_streaming = true;
        self.debug_focus = focus;
        self.debug_radius = radius;
        self.debug_full_detail = full_detail;
        g.full_detail = full_detail;
        let key = (
            atlas.map(ViewKey::of),
            g.top_down,
            g.terrain_colours.is_some(),
            full_detail,
        );
        if self.tile_view_key != Some(key) {
            crate::runtime_log::event("map.tiles.view_change", || {
                serde_json::json!({
                    "root": self.root.display().to_string(),
                    "top_down": key.1,
                    "palette_loaded": key.2,
                    "full_detail": key.3,
                    "layer": key.0.map(|k| k.layer.index()),
                    "tiles_cleared": g.tiles.len(),
                    "tile_index": self.tile_index.len(),
                })
            });
            for tile in g.tiles.drain(..) {
                tile.destroy(gl);
            }
            self.fixed_cancel
                .store(true, std::sync::atomic::Ordering::Release);
            self.fixed_receiver = None;
            self.fixed_started = false;
            self.fixed_queue = None;
            self.fixed_queued.clear();
            self.fixed_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.tile_receiver = None;
            self.tile_pending = None;
            self.tile_failed.clear();
            self.tile_budget_dropped = 0;
            self.tile_view_key = Some(key);
        }
        if full_detail {
            // Full-detail retention is bounded: a 1 m Full Terrain
            // import cannot keep every tile's GPU buffers resident
            // on unified-memory machines. The wanted set is the
            // nearest tiles whose estimated bytes fit the budget;
            // evicted or dropped tiles re-stream when the camera
            // returns, and the status line reports how many sections
            // sit outside the budget rather than silently reducing
            // quality.
            const FULL_DETAIL_TILE_BUDGET: usize = 1024 * 1024 * 1024;
            *self.fixed_priority.lock().unwrap() = LoadPriority {
                focus,
                radius,
                top_down: g.top_down,
                matrix: if g.top_down {
                    None
                } else {
                    Some(self.camera.matrix(self.load_aspect))
                },
            };
            let priority = *self.fixed_priority.lock().unwrap();
            let mut ordered: Vec<&TileEntry> = self.tile_index.iter().collect();
            ordered.sort_by_cached_key(|e| priority.rank(e.bounds));
            let mut wanted: Vec<&TileEntry> = Vec::new();
            let mut wanted_bytes = 0usize;
            for entry in ordered {
                let bytes = entry.estimated_bytes();
                if wanted_bytes + bytes <= FULL_DETAIL_TILE_BUDGET {
                    wanted_bytes += bytes;
                    wanted.push(entry);
                }
            }
            self.tile_budget_dropped = self.tile_index.len() - wanted.len();
            if self.map_render_debug != debug::MapRenderDebug::Off {
                self.debug_wanted = wanted.iter().map(|e| e.key.clone()).collect();
            }
            let wanted_keys: std::collections::HashSet<&str> =
                wanted.iter().map(|e| e.key.as_str()).collect();
            if !self.fixed_started {
                self.fixed_started = true;
                let workers = tile_decode_workers();
                let (tx, rx) = mpsc::sync_channel(workers * 2);
                self.fixed_receiver = Some(rx);
                let queue = Arc::new(Mutex::new(Vec::<TileEntry>::new()));
                self.fixed_queue = Some(queue.clone());
                for _ in 0..workers {
                    let tx = tx.clone();
                    let queue = queue.clone();
                    let priority = self.fixed_priority.clone();
                    let root = self.root.clone();
                    let cancel = self.fixed_cancel.clone();
                    let repaint = ctx.clone();
                    thread::spawn(move || {
                        let _guard = TileDecodeGuard::acquire();
                        loop {
                            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                                break;
                            }
                            let entry = {
                                let mut state = queue.lock().unwrap();
                                // Nearest queued tile first under the
                                // latest camera snapshot.
                                let latest = *priority.lock().unwrap();
                                state.sort_by_cached_key(|e| {
                                    std::cmp::Reverse(latest.rank(e.bounds))
                                });
                                state.pop()
                            };
                            let Some(entry) = entry else {
                                // Stay alive for re-streaming until
                                // the view changes or reloads.
                                std::thread::sleep(std::time::Duration::from_millis(50));
                                continue;
                            };
                            let result = read_detail(&root, &entry);
                            if tx.send((entry, result)).is_err() {
                                break;
                            }
                            repaint.request_repaint();
                        }
                    });
                }
            }
            // Enqueue wanted tiles that are not loaded, queued or
            // failed. Evicted tiles become eligible again here.
            if let Some(queue) = &self.fixed_queue {
                let loaded: std::collections::HashSet<&str> =
                    g.tiles.iter().map(|t| t.key.as_str()).collect();
                let mut state = queue.lock().unwrap();
                for entry in &wanted {
                    if !loaded.contains(entry.key.as_str())
                        && !self.fixed_queued.contains(&entry.key)
                        && !self.tile_failed.contains(&entry.key)
                    {
                        self.fixed_queued.insert(entry.key.clone());
                        state.push((*entry).clone());
                    }
                }
            }
            // Upload several ready chunks per frame without spawning
            // thousands of threads or decoding files on the UI thread.
            let start = std::time::Instant::now();
            for _ in 0..32 {
                let Some((entry, result)) =
                    self.fixed_receiver.as_ref().and_then(|r| r.try_recv().ok())
                else {
                    break;
                };
                self.fixed_queued.remove(&entry.key);
                match result.and_then(|(mesh, types)| {
                    DetailGeometry::new(
                        gl,
                        &entry,
                        mesh,
                        atlas,
                        g.top_down,
                        types,
                        g.terrain_colours.as_ref(),
                    )
                }) {
                    Ok(tile) => {
                        if g.tiles.iter().any(|t| t.key == tile.key) {
                            tile.destroy(gl);
                        } else {
                            g.tiles.push(tile);
                        }
                    }
                    Err(error) => {
                        crate::runtime_log::event(
                            "map.tile.load_failed",
                            || serde_json::json!({"key": entry.key, "error": error}),
                        );
                        self.tile_failed.insert(entry.key);
                        self.detail_status = error;
                    }
                }
                if start.elapsed() >= std::time::Duration::from_millis(12) {
                    break;
                }
            }
            // Evict farthest non-wanted tiles while over budget.
            let distance = |b: [f32; 6]| {
                (0..3)
                    .map(|i| (focus[i] - focus[i].clamp(b[i], b[i + 3])).powi(2))
                    .sum::<f32>()
                    .sqrt()
            };
            let mut retained: usize = g.tiles.iter().map(|t| t.bytes).sum();
            while retained > FULL_DETAIL_TILE_BUDGET {
                let Some((index, _)) = g
                    .tiles
                    .iter()
                    .enumerate()
                    .filter(|(_, t)| !wanted_keys.contains(t.key.as_str()))
                    .max_by(|(_, a), (_, b)| distance(a.bounds).total_cmp(&distance(b.bounds)))
                else {
                    break;
                };
                let evicted = g.tiles.remove(index);
                retained -= evicted.bytes;
                evicted.destroy(gl);
            }
            if self.tile_failed.is_empty() {
                self.detail_status = format!(
                    "{}, fixed resolution, {} / {} sections, {} triangles{}",
                    self.detail_label,
                    g.tiles.len(),
                    self.tile_index.len(),
                    g.tiles.iter().map(|t| t.count as usize / 3).sum::<usize>(),
                    if self.tile_budget_dropped > 0 {
                        format!(
                            ", {} sections over the 1 GiB tile-buffer budget",
                            self.tile_budget_dropped
                        )
                    } else {
                        String::new()
                    }
                );
            }
            let wanted_loaded = wanted
                .iter()
                .filter(|e| {
                    g.tiles.iter().any(|t| t.key == e.key) || self.tile_failed.contains(&e.key)
                })
                .count();
            if wanted_loaded < wanted.len() {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
            return;
        }
        if (g.top_down || !camera_input_active(ctx))
            && let Some((entry, result)) =
                self.tile_receiver.as_ref().and_then(|r| r.try_recv().ok())
        {
            self.tile_receiver = None;
            self.tile_pending = None;
            match result.and_then(|(m, types)| {
                DetailGeometry::new(
                    gl,
                    &entry,
                    m,
                    atlas,
                    g.top_down,
                    types,
                    g.terrain_colours.as_ref(),
                )
            }) {
                Ok(tile) => g.tiles.push(tile),
                Err(e) => {
                    crate::runtime_log::event(
                        "map.tile.load_failed",
                        || serde_json::json!({"key": entry.key, "error": e}),
                    );
                    self.tile_failed.insert(entry.key);
                    self.detail_status = e;
                }
            }
        }
        let top_down = g.top_down;
        let distance = |b: [f32; 6]| {
            (0..3)
                .filter(|i| !top_down || *i != 1)
                .map(|i| (focus[i] - focus[i].clamp(b[i], b[i + 3])).powi(2))
                .sum::<f32>()
                .sqrt()
        };
        let wanted = wanted_detail_tiles(&self.tile_index, full_detail, radius, distance);
        if self.map_render_debug != debug::MapRenderDebug::Off {
            self.debug_wanted = wanted.iter().map(|e| e.key.clone()).collect();
        }
        g.tiles.sort_by_cached_key(|t| {
            (
                !wanted.iter().any(|w| w.key == t.key),
                distance(t.bounds).to_bits(),
            )
        });
        let mut used = 0usize;
        let mut keep = Vec::new();
        for tile in g.tiles.drain(..) {
            let needed = wanted.iter().any(|e| e.key == tile.key);
            let nearby = distance(tile.bounds) < radius.max(80.) * 1.6;
            if (needed || nearby) && (full_detail || used + tile.bytes <= 192 * 1024 * 1024) {
                used += tile.bytes;
                keep.push(tile)
            } else {
                tile.destroy(gl);
            }
        }
        g.tiles = keep;
        if self.tile_pending.is_none() {
            if TILE_DECODING.load(std::sync::atomic::Ordering::Acquire) > 0 {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            if let Some(entry) = wanted.into_iter().find(|t| {
                !self.tile_failed.contains(&t.key) && !g.tiles.iter().any(|g| g.key == t.key)
            }) {
                let entry = entry.clone();
                self.tile_pending = Some(entry.key.clone());
                let root = self.root.clone();
                let (tx, rx) = mpsc::channel();
                self.tile_receiver = Some(rx);
                let ctx = ctx.clone();
                if TILE_DECODING.load(std::sync::atomic::Ordering::Acquire) > 0 {
                    self.tile_receiver = None;
                    self.tile_pending = None;
                    return;
                }
                thread::spawn(move || {
                    let _decode_guard = TileDecodeGuard::acquire();
                    let mesh = read_detail(&root, &entry);
                    let _ = tx.send((entry, mesh));
                    ctx.request_repaint();
                });
            }
        }
        if !self.tile_index.is_empty() && self.tile_failed.is_empty() {
            self.detail_status = format!(
                "{} / {} detail tiles loaded, {} triangles{}",
                g.tiles.len(),
                self.tile_index.len(),
                g.tiles.iter().map(|t| t.count as usize / 3).sum::<usize>(),
                ", distance-based LOD"
            );
        }
    }
    pub fn reload(&mut self) {
        self.export_choices_cache = None;
        self.export_pair_cache = None;
        self.aurora_receiver = None;
        self.aurora_attempted = [false; 2];
        self.base_receiver = None;
        self.base_attempted.clear();
        self.fixed_cancel
            .store(true, std::sync::atomic::Ordering::Release);
        self.fixed_receiver = None;
        self.fixed_started = false;
        self.fixed_queue = None;
        self.fixed_queued.clear();
        self.detail_label.clear();
        self.detail_status.clear();
        self.tile_view_key = None;
        self.tile_failed.clear();
        self.tile_budget_dropped = 0;
        self.tile_index.clear();
        self.tile_index_loaded = false;
        self.tile_receiver = None;
        self.tile_pending = None;
        self.debug_wanted.clear();
        self.debug_streaming = false;
        self.receiver = None;
        self.terrain_receiver = None;
        self.terrain_started = false;
        self.terrain_failed = false;
        self.logged_status = None;
        self.last_paint_decision = None;
        self.mesh_depth_range_cache = None;
        self.mesh_depth_gpu_failed = None;
        self.started = false;
        self.status = None;
        self.invalidated = true;
    }
    pub fn destroy(&mut self, gl: &glow::Context) {
        self.fixed_cancel
            .store(true, std::sync::atomic::Ordering::Release);
        self.fixed_receiver = None;
        if let Some(gpu) = self.gpu.take() {
            gpu.lock().unwrap().destroy(gl);
        }
    }
    /// Free invalidated GPU state now rather than on the next map
    /// paint. Reload is triggered by imports landing, and the user
    /// may stay on Import Data through further imports; retaining
    /// the full terrain, palette and tile buffers until they next
    /// open the map keeps gigabytes resident on unified-memory
    /// machines exactly while import workers need the RAM.
    pub(crate) fn destroy_invalidated(&mut self, gl: &glow::Context) {
        if self.invalidated {
            self.destroy(gl);
            self.invalidated = false;
        }
    }
    pub(crate) fn reset(&mut self) {
        // Framing resets; the movement mode the user explicitly
        // chose does not. Fresh viewers start in first person (see
        // Camera::first_person_overview), matching Base Planning.
        let first_person = self.camera.first_person;
        let mut camera = Camera {
            target: std::array::from_fn(|i| (self.bounds[i] + self.bounds[i + 3]) * 0.5),
            distance: (0.5
                * ((self.bounds[3] - self.bounds[0]).powi(2)
                    + (self.bounds[4] - self.bounds[1]).powi(2)
                    + (self.bounds[5] - self.bounds[2]).powi(2))
                .sqrt()
                / (22.5_f32.to_radians().sin())
                * 1.05)
                .max(50.0),
            ..Default::default()
        };
        // Stand at the orbit eye so first person opens on the same
        // fitted framing instead of the default position.
        camera.position = camera.eye();
        camera.first_person = first_person;
        self.camera = camera;
    }
    pub(crate) fn first_person(&self) -> bool {
        self.camera.first_person
    }
    pub(crate) fn set_first_person(&mut self, first_person: bool) {
        self.camera.set_first_person(first_person);
    }
    pub(crate) fn top_view(&mut self) {
        self.camera.pitch = 1.5;
        self.camera.yaw = std::f32::consts::PI;
    }
    pub(crate) fn height_bounds(&self) -> (f32, f32) {
        (self.bounds[1], self.bounds[4])
    }
    pub(crate) fn focus_cave(&mut self, atlas: &Atlas) {
        let map = &atlas.maps[atlas.layer.index()];
        let mut sum = [0.0; 3];
        let mut count = 0.0;
        for (i, h) in map.heights.iter().enumerate().step_by(8) {
            if !h.is_finite() {
                continue;
            }
            let p = [
                atlas.meta.origin[0]
                    + (i % atlas.meta.width) as f32 * atlas.meta.world_size
                        / atlas.meta.width as f32,
                *h + 25.0,
                atlas.meta.origin[2]
                    + (i / atlas.meta.width) as f32 * atlas.meta.world_size
                        / atlas.meta.height as f32,
            ];
            sum = add(sum, p);
            count += 1.0;
        }
        if count > 0.0 {
            let mean = mul(sum, 1.0 / count);
            // Pick a real cave pixel near the centroid, which may itself lie outside curved caves.
            let mut nearest = (f32::INFINITY, mean);
            for (i, h) in map.heights.iter().enumerate().step_by(8) {
                if !h.is_finite() {
                    continue;
                }
                let p = [
                    atlas.meta.origin[0]
                        + (i % atlas.meta.width) as f32 * atlas.meta.world_size
                            / atlas.meta.width as f32,
                    *h + 25.0,
                    atlas.meta.origin[2]
                        + (i / atlas.meta.width) as f32 * atlas.meta.world_size
                            / atlas.meta.height as f32,
                ];
                let floor = [p[0], *h, p[2]];
                let Some((p, clearance)) = atlas.cave_intervals.interior_near(&atlas.meta, floor)
                else {
                    continue;
                };
                let d = dot(sub(p, mean), sub(p, mean)) / clearance.min(100.0);
                if d < nearest.0 {
                    nearest = (d, p);
                }
            }
            self.camera.target = nearest.1;
            self.camera.distance = 450.0;
            if self.camera.first_person {
                self.camera.position = nearest.1;
                self.camera.pitch = 0.0;
            }
        }
    }
    fn ensure_loaded(&mut self, ctx: &egui::Context, frame: &eframe::Frame, atlas: Option<&Atlas>) {
        if self.invalidated {
            if let Some(gl) = frame.gl() {
                self.destroy(gl);
            }
            self.invalidated = false;
        }
        let path = self.root.join("mesh3d/terrain.bin");
        if !self.started && path.is_file() {
            crate::runtime_log::event(
                "map.mesh.load_start",
                || serde_json::json!({"root": self.root.display().to_string(), "path": path.display().to_string()}),
            );
            self.started = true;
            let (tx, rx) = mpsc::channel();
            self.receiver = Some(rx);
            let ctx = ctx.clone();
            thread::spawn(move || {
                let _ = tx.send(read_mesh(&path));
                ctx.request_repaint();
            });
        }
        if let Some(result) = self.receiver.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.receiver = None;
            match result {
                Ok(mesh) => {
                    self.bounds = mesh.bounds;
                    if !self.preserve_camera {
                        self.reset();
                    }
                    self.preserve_camera = false;
                    if let Some(gl) = frame.gl() {
                        match Gpu::new(gl, &mesh, atlas) {
                            Ok(gpu) => {
                                crate::runtime_log::event(
                                    "map.mesh.loaded",
                                    || serde_json::json!({"root": self.root.display().to_string(), "vertices": mesh.vertices.len() / 24, "indices": mesh.original_indices, "bounds": mesh.bounds}),
                                );
                                self.gpu = Some(Arc::new(Mutex::new(gpu)));
                            }
                            Err(e) => {
                                crate::runtime_log::event(
                                    "map.mesh.gpu_failed",
                                    || serde_json::json!({"root": self.root.display().to_string(), "error": e}),
                                );
                                self.status = Some(e);
                            }
                        }
                    } else {
                        crate::runtime_log::event(
                            "map.mesh.no_gl",
                            || serde_json::json!({"root": self.root.display().to_string()}),
                        );
                        self.status = Some("The 3D view requires the OpenGL renderer.".into());
                    }
                }
                Err(error) => {
                    crate::runtime_log::event(
                        "map.mesh.load_failed",
                        || serde_json::json!({"root": self.root.display().to_string(), "error": error}),
                    );
                    self.status = Some(error);
                }
            }
        }
        // Surface a missing dataset instead of silently falling back to
        // the depth map: the toggle can be enabled from a different root
        // than the one rendering reads.
        if atlas.is_some_and(|a| a.terrain_colours) {
            if !terrain_colours::available(&self.root) {
                self.status = Some("No Terrain Textures".into());
            }
        } else {
            // Allow a retry after toggling off and on again.
            self.terrain_failed = false;
            if self
                .status
                .as_deref()
                .is_some_and(|status| status == "No Terrain Textures")
            {
                self.status = None;
            }
        }
        if self.status != self.logged_status {
            if let Some(status) = &self.status {
                crate::runtime_log::event(
                    "map.status",
                    || serde_json::json!({"root": self.root.display().to_string(), "status": status}),
                );
            }
            self.logged_status = self.status.clone();
        }
        // Decode/upload optional assets only after colours are requested; retain them
        // across later toggles. The geometry and encyclopedia previews load independently.
        if !self.terrain_started
            && !self.terrain_failed
            && atlas.is_some_and(|a| a.terrain_textures_effective())
            && terrain_colours::available(&self.root)
            && let Some(gpu) = &self.gpu
        {
            self.terrain_started = true;
            let nv = gpu.lock().unwrap().source_positions.len();
            crate::runtime_log::event(
                "terrain.palette.load_start",
                || serde_json::json!({"root": self.root.display().to_string(), "vertices": nv}),
            );
            let root = self.root.clone();
            let repaint = ctx.clone();
            let (tx, rx) = mpsc::channel();
            self.terrain_receiver = Some(rx);
            thread::spawn(move || {
                let ni = (std::fs::metadata(root.join("mesh3d/terrain.bin"))
                    .map(|m| m.len())
                    .unwrap_or(0) as usize)
                    .saturating_sub(40 + nv * 24)
                    / 4;
                let started = std::time::Instant::now();
                let result = terrain_colours::load(&root, nv, ni);
                match &result {
                    Ok(data) => crate::runtime_log::event("terrain.palette.loaded", || {
                        serde_json::json!({
                            "root": root.display().to_string(),
                            "vertices": nv,
                            "indices": ni,
                            "mapped_vertices": data.mapped_vertices,
                            "materials": data.materials.len(),
                            "textured_materials": data.materials.iter().filter(|m| m.kind != 0 && (m.main.is_some() || m.side.is_some() || m.cap.is_some())).count(),
                            "images": data.images.len(),
                            "decoded_bytes": data.decoded_bytes,
                            "downscaled_images": data.downscaled_images,
                            "material_diagnostics": data.diagnostics,
                            "duration_ms": started.elapsed().as_millis() as u64,
                        })
                    }),
                    Err(error) => crate::runtime_log::event(
                        "terrain.palette.load_failed",
                        || serde_json::json!({"root": root.display().to_string(), "vertices": nv, "indices": ni, "error": error, "duration_ms": started.elapsed().as_millis() as u64}),
                    ),
                }
                let _ = tx.send(result);
                repaint.request_repaint();
            });
        }
        if let Some(result) = self
            .terrain_receiver
            .as_ref()
            .and_then(|r| r.try_recv().ok())
        {
            self.terrain_receiver = None;
            if let (Some(gpu), Some(gl)) = (&self.gpu, frame.gl()) {
                match result.and_then(|data| gpu.lock().unwrap().attach_terrain(gl, data)) {
                    Ok(()) => {
                        crate::runtime_log::event(
                            "terrain.palette.attached",
                            || serde_json::json!({"root": self.root.display().to_string()}),
                        );
                        if self
                            .status
                            .as_deref()
                            .is_some_and(|s| s == "No Terrain Textures")
                        {
                            self.status = None;
                        }
                    }
                    Err(e) => {
                        crate::runtime_log::event(
                            "terrain.palette.attach_failed",
                            || serde_json::json!({"root": self.root.display().to_string(), "error": e}),
                        );
                        self.terrain_failed = true;
                        self.status = Some(format!("Terrain Textures: {e}"));
                    }
                }
                ctx.request_repaint();
            }
        }
    }
    fn ensure_aurora(&mut self, ctx: &egui::Context, frame: &eframe::Frame, atlas: &Atlas) {
        if camera_input_active(ctx) {
            return;
        }
        if let Some((state, result)) = self
            .aurora_receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.aurora_receiver = None;
            if let (Some(gpu), Some(gl)) = (&self.gpu, frame.gl()) {
                match result.and_then(|(mesh, surface)| {
                    let mut model = Gpu::new(gl, &mesh, None)?;
                    if let Some(surface) = surface {
                        if let Err(error) = model.attach_surface(gl, surface) {
                            model.destroy(gl);
                            return Err(error);
                        }
                    } else {
                        model.destroy(gl);
                        return Err("Missing Aurora Texture Bindings".into());
                    }
                    Ok(model)
                }) {
                    Ok(model) => {
                        gpu.lock().unwrap().aurora[usize::from(state)] = Some(Box::new(model))
                    }
                    Err(error) => self.status = Some(format!("Aurora: {error}")),
                }
            }
        }
        let state = atlas.aurora_exploded;
        if self.gpu.is_some()
            && atlas.object_renders_enabled
            && atlas.aurora_visible
            && atlas.aurora_texture
            && atlas.layer.is_surface_or_land()
            && !self.aurora_attempted[usize::from(state)]
            && self.aurora_receiver.is_none()
        {
            self.aurora_attempted[usize::from(state)] = true;
            let root = assets::loaded_directory()
                .map(Path::to_path_buf)
                .unwrap_or_else(crate::storage::data_dir);
            let (tx, rx) = mpsc::channel();
            self.aurora_receiver = Some(rx);
            let repaint = ctx.clone();
            thread::spawn(move || {
                let folder = root.join("aurora-models");
                let path = folder.join(if state { "exploded.bin" } else { "intact.bin" });
                let result = read_authored_mesh(&path).and_then(|mesh| {
                    model_surface_folder(&path, &folder, &folder.join("textures"), mesh)
                });
                let _ = tx.send((state, result));
                repaint.request_repaint();
            });
        }
    }
    fn ensure_bases(&mut self, ctx: &egui::Context, frame: &eframe::Frame, atlas: &Atlas) {
        if !atlas.object_renders_enabled {
            return;
        }
        if camera_input_active(ctx) {
            return;
        }
        if let Some((id, result)) = self
            .base_receiver
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.base_receiver = None;
            if let (Some(gl), Some(gpu)) = (frame.gl(), &self.gpu) {
                let mut owner = gpu.lock().unwrap();
                match result.and_then(|(mesh, surface)| {
                    let mut model = Gpu::new(gl, &mesh, None)?;
                    if let Some(surface) = surface {
                        if let Err(e) = model.attach_surface_cached(
                            gl,
                            surface,
                            Some(&mut owner.model_textures),
                        ) {
                            model.destroy(gl);
                            return Err(e);
                        }
                    } else {
                        model.destroy(gl);
                        return Err("Missing Base Model Materials".into());
                    }
                    Ok(model)
                }) {
                    Ok(model) => {
                        owner.structures.insert(id, Box::new(model));
                    }
                    Err(e) => self.status = Some(format!("Base Models: {e}")),
                }
            }
        }
        if let Some(gpu) = self.gpu.clone()
            && self.base_receiver.is_none()
        {
            let priority = LoadPriority {
                focus: self.camera.eye(),
                radius: f32::INFINITY,
                top_down: false,
                matrix: Some(self.camera.matrix(self.load_aspect)),
            };
            if let Some(record) = atlas
                .base_models
                .records()
                .iter()
                .filter(|r| {
                    r.visible(atlas)
                        && r.textured(atlas)
                        && !self.base_attempted.contains(&r.id)
                        && priority.visible(r.bounds_xyz)
                })
                .min_by(|a, b| {
                    let distance = |r: &crate::structures::Record| {
                        (0..3)
                            .map(|i| {
                                (priority.focus[i]
                                    - priority.focus[i].clamp(r.bounds_xyz[i], r.bounds_xyz[i + 3]))
                                .powi(2)
                            })
                            .sum::<f32>()
                    };
                    distance(a).total_cmp(&distance(b))
                })
            {
                let id = record.id.clone();
                self.base_attempted.insert(id.clone());
                let known: std::collections::HashSet<String> =
                    gpu.lock().unwrap().model_textures.keys().cloned().collect();
                let filename = record.mesh.clone();
                let dataset = record.dataset.clone();
                let root = assets::loaded_directory()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(crate::storage::data_dir);
                let (tx, rx) = mpsc::channel();
                self.base_receiver = Some(rx);
                let repaint = ctx.clone();
                thread::spawn(move || {
                    let folder = root.join(dataset);
                    let path = folder.join(filename);
                    let result = read_authored_mesh(&path).and_then(|mesh| {
                        model_surface_folder_known(
                            &path,
                            &folder,
                            &folder.join("textures"),
                            mesh,
                            Some(&known),
                        )
                    });
                    let _ = tx.send((id, result));
                    repaint.request_repaint();
                });
            }
        }
    }
    /// Terrain-texture outcome for display. Missing-data and load-failure
    /// messages always show because they are actionable; successful
    /// material, texture and tile counts are diagnostics and only show
    /// with Map Render Debug enabled.
    pub fn terrain_texture_status(&self, debug: bool) -> Option<String> {
        if let Some(status) = &self.status {
            return Some(status.clone());
        }
        if !debug {
            return None;
        }
        let gpu = self.gpu.as_ref()?;
        let g = gpu.lock().unwrap();
        let colours = g.terrain_colours.as_ref()?;
        let (materials, textured, textures) = colours.counts();
        let textured_tiles = g.tiles.iter().filter(|t| t.colours.is_some()).count();
        Some(format!(
            "Terrain textures: {textured}/{materials} materials textured, {textures} textures, {textured_tiles}/{} detail tiles textured",
            g.tiles.len()
        ))
    }
    pub fn terrain_colours_ready(&self) -> bool {
        self.gpu
            .as_ref()
            .is_some_and(|g| g.lock().unwrap().terrain_colours.is_some())
    }
    fn log_paint_decision(&mut self, decision: &'static str, atlas: &Atlas) {
        if self.last_paint_decision != Some(decision) {
            self.last_paint_decision = Some(decision);
            crate::runtime_log::event("map.paint_top_down", || {
                serde_json::json!({
                    "decision": decision,
                    "root": self.root.display().to_string(),
                    "layer": atlas.layer.index(),
                    "biome_map": atlas.biome_map,
                    "depth_view": atlas.depth_view,
                    "terrain_colours": atlas.terrain_colours,
                    "terrain_lod": atlas.terrain_lod,
                    "status": self.status,
                    "detail_status": self.detail_status,
                })
            });
        }
    }
    /// Relief range for Mesh Depth GPU shading, cached because
    /// terrain_range_with sorts tens of thousands of samples. The
    /// sampled checksum keeps a same-root reimport from shading
    /// with the previous grid's range.
    fn mesh_depth_range(&mut self, atlas: &Atlas, params: crate::maps::DepthParams) -> [f32; 2] {
        let surface = &atlas.maps[MapLayer::Surface.index()];
        let stride = (surface.heights.len() / 65536).max(1);
        let mut checksum = 0u64;
        for (i, h) in surface.heights.iter().enumerate().step_by(stride) {
            checksum = checksum.rotate_left(5)
                ^ (h.to_bits() as u64)
                ^ (surface.regions.get(i).copied().unwrap_or(0) as u64).rotate_left(17);
        }
        let key = (
            atlas.map_data_root.clone(),
            atlas.meta.width,
            atlas.meta.height,
            atlas.floating_island_enabled(),
            params.percentile_low.to_bits(),
            params.percentile_high.to_bits(),
            params.void_exclusion,
            checksum,
        );
        if let Some((cached_key, range)) = &self.mesh_depth_range_cache
            && *cached_key == key
        {
            return *range;
        }
        let range = crate::maps::terrain_range_with(
            &surface.heights,
            &surface.regions,
            &surface.names,
            params,
        );
        self.mesh_depth_range_cache = Some((key, range));
        range
    }
    /// Paints only the local terrain. Caller draws existing 2D markers afterwards.
    /// Returns false during loading or if the optional dataset is unavailable.
    // egui supplies the painter/context/frame separately; keep the map coordinates explicit.
    #[allow(clippy::too_many_arguments)]
    pub fn paint_top_down(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        painter: &egui::Painter,
        rect: egui::Rect,
        center: [f32; 2],
        scale: f32,
        atlas: &Atlas,
    ) -> bool {
        matches!(
            self.paint_top_down_mode(
                ctx,
                frame,
                painter,
                rect,
                center,
                scale,
                atlas,
                TopDownMode::Textured
            ),
            TopDownOutcome::Painted { .. }
        )
    }
    /// Top-down terrain paint in one of two modes. Textured is the
    /// Terrain Textures rendering and needs the material palette;
    /// MeshDepth is the GPU viewport prototype, skips the texture
    /// and palette gates, and shades relief from mesh heights.
    /// Both stream detail tiles under the Terrain LOD toggle.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn paint_top_down_mode(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        painter: &egui::Painter,
        rect: egui::Rect,
        center: [f32; 2],
        scale: f32,
        atlas: &Atlas,
        mode: TopDownMode,
    ) -> TopDownOutcome {
        if !atlas.mesh_available
            || (mode == TopDownMode::Textured && !atlas.terrain_textures_available)
        {
            return TopDownOutcome::Unavailable;
        }
        self.ensure_loaded(ctx, frame, Some(atlas));
        if let Some(gl) = frame.gl() {
            if let Some(gpu) = &self.gpu {
                let mut g = gpu.lock().unwrap();
                if !g.top_down {
                    g.top_down = true;
                    g.view_key = None;
                }
            }
            self.stream_detail(
                ctx,
                gl,
                Some(atlas),
                [
                    center[0],
                    atlas
                        .grids_available
                        .then(|| map_index(&atlas.meta, center[0], center[1]))
                        .flatten()
                        .and_then(|i| atlas.maps[atlas.layer.index()].heights.get(i).copied())
                        .filter(|h| h.is_finite())
                        .unwrap_or(0.),
                    center[1],
                ],
                rect.width().max(rect.height()) / scale * 0.6,
            );
        }
        if rect.width() <= 0. || rect.height() <= 0. || scale <= 0. {
            return TopDownOutcome::Unavailable;
        }
        if mode == TopDownMode::Textured && !self.terrain_colours_ready() {
            self.log_paint_decision("fallback_palette_not_ready", atlas);
            return TopDownOutcome::Unavailable;
        }
        if mode == TopDownMode::MeshDepth && self.gpu.is_none() {
            // Mesh still decoding is loading; a recorded load
            // failure or a missing terrain file is unavailable.
            // The terrain-texture status does not block this mode.
            let failed = !self.started
                || self
                    .status
                    .as_deref()
                    .is_some_and(|status| status != "No Terrain Textures");
            self.log_paint_decision(
                if failed {
                    "fallback_mesh_depth_unavailable"
                } else {
                    "fallback_mesh_depth_loading"
                },
                atlas,
            );
            return if failed {
                TopDownOutcome::Unavailable
            } else {
                TopDownOutcome::Loading
            };
        }
        // Full-detail mode skips the overview draw; until the first tile
        // lands there is nothing to show, so keep the 2D fallback.
        if self.gpu.as_ref().is_some_and(|g| {
            let g = g.lock().unwrap();
            g.full_detail && g.tiles.is_empty()
        }) {
            self.log_paint_decision("fallback_full_detail_no_tiles", atlas);
            return TopDownOutcome::Loading;
        }
        let Some(gl) = frame.gl() else {
            self.log_paint_decision("fallback_no_gl", atlas);
            return TopDownOutcome::Unavailable;
        };
        let gpu = self.gpu.as_ref().unwrap().clone();
        let depth_params = crate::maps::depth_params();
        let mesh_depth = if mode == TopDownMode::MeshDepth {
            let surface = &atlas.maps[MapLayer::Surface.index()];
            let key = MeshDepthUploadKey {
                root: atlas.map_data_root.clone(),
                width: atlas.meta.width,
                height: atlas.meta.height,
                floating_island: atlas.floating_island_enabled(),
            };
            if self.mesh_depth_gpu_failed.as_ref() == Some(&key) {
                self.log_paint_decision("fallback_mesh_depth_failed", atlas);
                return TopDownOutcome::Unavailable;
            }
            let size = [
                (rect.width() * ctx.pixels_per_point()).round().max(1.0) as i32,
                (rect.height() * ctx.pixels_per_point()).round().max(1.0) as i32,
            ];
            let ready = gpu.lock().unwrap().ensure_mesh_depth(
                gl,
                &key,
                &atlas.meta,
                &surface.heights,
                &surface.regions,
                size,
            );
            if let Err(error) = ready {
                crate::runtime_log::event("map.mesh_depth_gpu.failed", || {
                    serde_json::json!({
                        "root": atlas.map_data_root.display().to_string(),
                        "error": error,
                    })
                });
                self.mesh_depth_gpu_failed = Some(key);
                self.log_paint_decision("fallback_mesh_depth_failed", atlas);
                return TopDownOutcome::Unavailable;
            }
            // Neutral decision matching the sidecar: Biome Map off,
            // or a neutral preset outside Depth Colouring.
            let neutral = !atlas.biome_map_effective()
                || (depth_params.neutral && !depth_params.depth_colouring);
            let outside = crate::ui_polish::TEXT_EDIT_FILL();
            Some(MeshDepthRender {
                centre: center,
                scale,
                neutral,
                biome_shading: crate::maps::biome_shading(),
                range: self.mesh_depth_range(atlas, depth_params),
                grid_origin: [atlas.meta.origin[0], atlas.meta.origin[2]],
                grid_span: atlas.meta.world_size,
                outside_background: [
                    outside.r() as f32 / 255.0,
                    outside.g() as f32 / 255.0,
                    outside.b() as f32 / 255.0,
                ],
            })
        } else {
            None
        };
        self.log_paint_decision(
            if mode == TopDownMode::MeshDepth {
                "mesh_depth_gpu"
            } else {
                "textured"
            },
            atlas,
        );
        let detail_tiles = {
            let mut g = gpu.lock().unwrap();
            if !g.top_down {
                g.top_down = true;
                g.view_key = None;
            }
            g.set_view(gl, atlas);
            g.tiles.len()
        };
        let sx = 2. * scale / rect.width();
        let sz = 2. * scale / rect.height();
        // North is up, high surfaces win the ordinary depth test.
        let matrix = [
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
            -center[0] * sx,
            -center[1] * sz,
            0.,
            1.,
        ];
        // The selected air space determines its floor, which may be far below a
        // height slice's marker range. Match the 2D height map rather than cutting
        // away that floor using the object/slot vertical filter.
        let range = [-10000.0, 10000.0];
        let relief = mode == TopDownMode::MeshDepth || atlas.depth_view_effective();
        let biome = if mode == TopDownMode::Textured && atlas.biome_map_effective() {
            crate::maps::biome_shading()
        } else {
            0.0
        };
        let trim_map_edge =
            mode == TopDownMode::Textured && atlas.grids_available && atlas.trim_map_edge;
        let terrain_colours = mode == TopDownMode::Textured;
        painter.add(egui::PaintCallback {
            rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                gpu.lock().unwrap().paint(
                    painter.gl(),
                    painter.intermediate_fbo(),
                    info,
                    matrix,
                    10000.,
                    RenderOptions {
                        eye: [center[0], 10000., center[1]],
                        target: [center[0], 0., center[1]],
                        opening: 0.,
                        biome,
                        relief,
                        depth_params,
                        terrain: true,
                        terrain_colours,
                        trim_map_edge,
                        range,
                        scene: &Scene::default(),
                        pick: None,
                        cursor: None,
                        clicked: false,
                        focus: false,
                        mesh_depth,
                    },
                );
            })),
        });
        TopDownOutcome::Painted {
            detail_tiles,
            loading: self.tile_pending.is_some() || !self.fixed_queued.is_empty(),
        }
    }
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        mut atlas: Option<&mut Atlas>,
    ) -> bool {
        let mut import = false;
        if let Some(result) = self.pick_result.lock().unwrap().take()
            && let Some(a) = atlas.as_deref_mut()
        {
            self.hover = result.position;
            if result.clicked {
                ctx.request_repaint();
                if a.placing_pin {
                    if let Some(p) = result.position {
                        a.pins.push(crate::CustomPin {
                            name: format!("Marker {}", a.pins.len() + 1),
                            position: [p[0], p[2]],
                            height: Some(p[1]),
                            color: crate::map_screen::default_pin_color(),
                        });
                        a.show_markers = true;
                        a.navigate_pick(Some(Pick::Pin(a.pins.len() - 1)));
                        a.placing_pin = false;
                    }
                } else {
                    let target = result.pick.map(|pick| a.resolve_candidate(pick));
                    a.navigate_pick(target);
                    if let Some(p) = result.position {
                        let region = a
                            .grids_available
                            .then(|| {
                                region_at(&a.meta, &a.maps[a.layer.index()].regions, p[0], p[2])
                            })
                            .flatten();
                        a.select_biome(ctx, region);
                        if result.focus {
                            self.camera.target = p;
                            self.camera.distance = 150.0;
                        }
                    }
                }
            }
        }
        self.ensure_loaded(ctx, frame, atlas.as_deref());
        if let Some(a) = atlas.as_deref() {
            self.ensure_aurora(ctx, frame, a);
            self.ensure_bases(ctx, frame, a);
        }
        if let Some(gl) = frame.gl() {
            if let Some(gpu) = &self.gpu {
                let mut g = gpu.lock().unwrap();
                if g.top_down {
                    g.top_down = false;
                    g.view_key = None;
                }
            }
            let mut focus = if self.camera.first_person {
                add(self.camera.eye(), mul(self.camera.forward(), 100.))
            } else {
                self.camera.target
            };
            if !self.camera.first_person
                && let Some(a) = atlas.as_deref()
                && a.grids_available
                && let Some(index) = map_index(&a.meta, focus[0], focus[2])
            {
                let floor = a.maps[a.layer.index()].heights[index];
                if floor.is_finite() {
                    focus[1] = floor;
                }
            }
            self.stream_detail(
                ctx,
                gl,
                atlas.as_deref(),
                focus,
                self.camera.distance * 0.65,
            );
        }
        if let (Some(gpu), Some(a), Some(gl)) = (&self.gpu, atlas.as_deref(), frame.gl()) {
            let mut gpu = gpu.lock().unwrap();
            if gpu.top_down {
                gpu.top_down = false;
                gpu.view_key = None;
            }
            gpu.set_view(gl, a);
            if let Some(bounds) = gpu.view_bounds {
                self.bounds = bounds;
            }
        }
        let mut fit_map = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            let panel_rect = ui.max_rect();
            if let Some(gpu) = self.gpu.clone() {
                crate::ui_polish::button_group(ui, |ui| {
                    if ui.button("Reset View").clicked() {
                        self.reset();
                    }
                    if ui.button("Top View").clicked() {
                        self.camera.pitch = 1.5;
                        self.camera.yaw = std::f32::consts::PI;
                    }
                    let mut fp = self.camera.first_person;
                    ui.selectable_value(&mut fp, false, "Orbit");
                    ui.selectable_value(&mut fp, true, "First Person");
                    if fp != self.camera.first_person {
                        self.camera.set_first_person(fp);
                    }
                    if fp {
                        crate::ui_polish::wrapped_toolbar_slider(
                            ui,
                            egui::Slider::new(&mut self.speed, 5.0..=400.0)
                                .text("Speed")
                                .suffix(" m/s"),
                            "Speed",
                            "400.0 m/s",
                        );
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    let grids_available = atlas.as_deref().is_some_and(|a| a.grids_available);
                    ui.add_enabled(
                        grids_available,
                        egui::Checkbox::new(&mut self.cave_cutaway, "Cave Opening"),
                    );
                    if !grids_available {
                        self.cave_cutaway = false;
                    }
                    if self.cave_cutaway {
                        crate::ui_polish::wrapped_toolbar_slider(
                            ui,
                            egui::Slider::new(&mut self.cut_radius, 20.0..=600.0)
                                .text("Width")
                                .suffix(" m"),
                            "Width",
                            "600.0 m",
                        );
                    }
                    ui.checkbox(&mut self.cutaway, "Height Cut");
                    if self.cutaway {
                        crate::ui_polish::wrapped_toolbar_slider(
                            ui,
                            egui::Slider::new(
                                &mut self.cut_height,
                                self.bounds[1]..=self.bounds[4],
                            )
                            .text("Hide Above")
                            .suffix(" m"),
                            "Hide Above",
                            "-2000.0 m",
                        );
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            atlas.as_deref().is_some_and(|a| a.grids_available),
                            egui::Button::new("Focus Selected Cave"),
                        )
                        .clicked()
                        && let Some(a) = atlas.as_deref()
                    {
                        self.focus_cave(a);
                    }
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(if self.camera.first_person {
                                "Hold left mouse to look, WASD move, Space up, C down, Shift faster"
                            } else {
                                "Drag to rotate, Right-drag or Shift-drag to pan, Scroll to zoom"
                            })
                            .weak(),
                        )
                        .wrap(),
                    );
                });
                // Always occupy the detail-status row so its first
                // appearance does not shrink the 3D viewport. The
                // terrain-texture outcome shares this row instead of
                // taking footer space from the shared bottom bar.
                let map_debug = self.map_render_debug != debug::MapRenderDebug::Off;
                let detail_status = self.visible_detail_status(map_debug);
                let status_line = match self.terrain_texture_status(map_debug) {
                    Some(terrain) if !detail_status.is_empty() => {
                        format!("{detail_status}, {terrain}")
                    }
                    Some(terrain) => terrain,
                    None => detail_status.to_owned(),
                };
                ui.add(
                    egui::Label::new(egui::RichText::new(&status_line).weak())
                        .truncate()
                        .show_tooltip_when_elided(false),
                )
                .hover_text_once(status_line);
                let (response, painter) = ui.allocate_painter(
                    egui::vec2(
                        panel_rect.width(),
                        (panel_rect.bottom()
                            - ui.cursor().top()
                            - crate::ui_polish::map_bottom_bar_height(ui)
                            - ui.spacing().item_spacing.y)
                            .max(1.0),
                    ),
                    egui::Sense::click_and_drag(),
                );
                let rect = response.rect;
                self.load_aspect = rect.aspect_ratio();
                if response.clicked() || response.drag_started() {
                    response.request_focus();
                }
                let delta = ctx.input(|i| i.pointer.delta());
                if !self.camera.first_person
                    && (response.dragged_by(egui::PointerButton::Secondary)
                        || response.dragged_by(egui::PointerButton::Middle)
                        || response.dragged() && ctx.input(|i| i.modifiers.shift))
                {
                    self.camera.pan(delta, rect.height());
                } else if response.dragged_by(egui::PointerButton::Primary) {
                    self.camera.orbit(delta);
                }
                if response.hovered() {
                    self.camera.zoom(ctx.input(|i| i.smooth_scroll_delta.y));
                }
                if response.double_clicked() {
                    self.reset();
                }
                if response.has_focus() {
                    let step = ctx.input(|i| {
                        i.stable_dt.min(0.1) * if i.modifiers.shift { 3.0 } else { 1.0 }
                    }) * if self.camera.first_person {
                        self.speed
                    } else {
                        self.camera.distance * 0.5
                    };
                    let movement = wasd_movement(ctx, self.camera.yaw, step);
                    if movement != [0.0; 3] {
                        if self.camera.first_person {
                            self.camera.position = add(self.camera.position, movement);
                        } else {
                            self.camera.target = add(self.camera.target, movement);
                        }
                        ctx.request_repaint();
                    }
                }
                if let Some(a) = atlas.as_deref() {
                    let layer = (a.layer, a.cave_step);
                    if self.last_layer != Some(layer) {
                        if a.grids_available && !a.layer.is_surface_or_land() {
                            self.focus_cave(a);
                        } else {
                            self.reset();
                        }
                        self.last_layer = Some(layer);
                    }
                    // Go-to and marker "Show" actions use the same shared target in either view.
                    if a.zoom == 5.0 && self.last_goto != Some((a.center, a.zoom)) {
                        self.camera.target[0] = a.center[0];
                        self.camera.target[2] = a.center[1];
                        if self.camera.first_person {
                            self.camera.position = self.camera.target;
                        }
                    }
                    self.last_goto = Some((a.center, a.zoom));
                }
                let matrix = self.camera.matrix(rect.aspect_ratio());
                let inside = atlas.as_deref().is_some_and(|a| {
                    a.grids_available && a.cave_intervals.encloses(&a.meta, self.camera.eye())
                });
                let opening = if self.cave_cutaway
                    && !inside
                    && atlas
                        .as_deref()
                        .is_some_and(|a| a.grids_available && !a.layer.is_surface_or_land())
                {
                    self.cut_radius
                } else {
                    0.0
                };
                let inside_label = inside;
                let scene = atlas
                    .as_deref_mut()
                    .map(|a| Scene::from_atlas(a, self.camera.distance))
                    .unwrap_or_default();
                let pick = if response.clicked() {
                    response.interact_pointer_pos().and_then(|mouse| {
                        scene.nearest(matrix, rect, mouse, ctx.pixels_per_point())
                    })
                } else {
                    None
                };
                let cursor = response
                    .hover_pos()
                    .map(|p| {
                        [
                            (p.x - rect.left()) * ctx.pixels_per_point(),
                            (rect.bottom() - p.y) * ctx.pixels_per_point(),
                        ]
                    })
                    .map(|p| p.map(|v| v as i32));
                let clicked = response.clicked();
                let focus = clicked && ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
                let output = self.pick_result.clone();
                let eye = self.camera.eye();
                let target = self.camera.target;
                // No grids: neutral, biome-independent shading.
                let biome = if atlas.as_deref().is_some_and(|a| a.biome_map_effective()) {
                    crate::maps::biome_shading()
                } else {
                    0.0
                };
                let relief = atlas
                    .as_deref()
                    .is_none_or(|a| !a.grids_available || a.depth_view);
                let terrain_colours = atlas
                    .as_deref()
                    .is_some_and(|a| a.terrain_textures_effective());
                let trim_map_edge = atlas
                    .as_deref()
                    .is_some_and(|a| a.grids_available && a.trim_map_edge);
                let terrain = atlas.as_deref().is_none_or(|a| {
                    !a.grids_available
                        || a.biome_map
                        || a.depth_view
                        || a.terrain_textures_effective()
                });
                let range = atlas
                    .as_deref()
                    .filter(|a| a.grids_available)
                    .map(|a| [a.min_y, a.max_y])
                    .unwrap_or([-10000.0, 10000.0]);
                let repaint = ctx.clone();
                let cut = if self.cutaway && !inside {
                    self.cut_height
                } else {
                    10000.0
                };
                painter.add(egui::PaintCallback {
                    rect,
                    callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                        gpu.lock().unwrap().paint(
                            painter.gl(),
                            painter.intermediate_fbo(),
                            info,
                            matrix,
                            cut,
                            RenderOptions {
                                eye,
                                target,
                                opening,
                                biome,
                                relief,
                                depth_params: crate::maps::depth_params(),
                                terrain,
                                terrain_colours,
                                trim_map_edge,
                                range,
                                scene: &scene,
                                pick,
                                cursor,
                                clicked,
                                focus,
                                mesh_depth: None,
                            },
                        );
                        if cursor.is_some() {
                            let hit = gpu.lock().unwrap().hit;
                            let mut output = output.lock().unwrap();
                            let changed = output
                                .as_ref()
                                .is_none_or(|old| old.position != hit.position)
                                || clicked;
                            *output = Some(hit);
                            if clicked || changed && focus {
                                repaint.request_repaint();
                            }
                        }
                    })),
                });
                // Colour Depth legend over the 3D terrain, same
                // bar as the 2D map, while colouring is the
                // displayed relief shading.
                if relief && !terrain_colours {
                    crate::maps::paint_depth_legend(
                        &painter,
                        rect,
                        crate::maps::depth_params(),
                        egui::TextStyle::Small.resolve(ui.style()),
                    );
                }
                if inside_label {
                    crate::ui_polish::painted_label(
                        &painter,
                        rect.left_top() + egui::vec2(10.0, 10.0),
                        egui::Align2::LEFT_TOP,
                        "Inside Cave",
                        crate::ui_polish::diagram_font(ui, 0.78),
                        crate::ui_polish::TEXT(),
                        (rect.width() - 20.).max(1.),
                    );
                }
                if self.map_render_debug != debug::MapRenderDebug::Off {
                    let snapshot =
                        self.map_debug_snapshot(true, atlas.as_deref().map(|a| !a.terrain_lod));
                    debug::paint_map_render(
                        &snapshot,
                        &painter,
                        rect,
                        self.map_render_debug,
                        |p| {
                            let clip: [f32; 4] = std::array::from_fn(|r| {
                                (0..3).map(|c| matrix[c * 4 + r] * p[c]).sum::<f32>()
                                    + matrix[12 + r]
                            });
                            if clip[3] <= 0. {
                                return None;
                            }
                            Some(egui::Pos2::new(
                                rect.center().x + clip[0] / clip[3] * rect.width() * 0.5,
                                rect.center().y - clip[1] / clip[3] * rect.height() * 0.5,
                            ))
                        },
                    );
                }
                let counter = atlas.as_deref().map_or_else(
                    || "0 Objects – 0 Spawn Slots".to_owned(),
                    |a| {
                        format!(
                            "{} Objects – {} Spawn Slots",
                            crate::format::grouped(a.visible_objects.len()),
                            crate::format::grouped(a.visible_slots.len())
                        )
                    },
                );
                let (fit_clicked, _, export_clicked) = crate::ui_polish::map_bottom_bar(
                    ui,
                    &counter,
                    &counter,
                    atlas.is_some(),
                    false,
                );
                if fit_clicked {
                    fit_map = true;
                }
                if export_clicked && let Some(a) = atlas.as_deref() {
                    self.request_export(a);
                }
            } else {
                crate::ui_polish::heading(ui, "3D Map");
                if self.receiver.is_some() {
                    crate::ui_polish::loading_row(ui, "Loading Terrain Mesh…");
                    ctx.request_repaint_after(std::time::Duration::from_millis(100));
                } else {
                    if let Some(status) = &self.status {
                        ui.label(status);
                    } else if !self.root.join("mesh3d/terrain.bin").is_file() {
                        ui.label("No Terrain Mesh");
                    } else {
                        ui.label("Terrain Mesh Unavailable");
                    }
                    if ui.button("Import Terrain Mesh").clicked() {
                        import = true;
                    }
                    if self.started && ui.button("Retry Loading").clicked() {
                        self.reload();
                    }
                }
            }
        });
        if fit_map {
            // Same Fit Map as the 2D bottom bar: frame the whole map
            // in both views.
            if let Some(a) = atlas {
                a.center = [0.0, 0.0];
                a.zoom = 1.0;
            }
            self.reset();
        }
        import
    }
}

#[cfg(test)]
mod tests;
