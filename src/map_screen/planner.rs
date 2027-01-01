//! Base-plan overlays on the Map: frozen snapshots of the current
//! Base Planning plan (added with its Add to Map button), placed
//! at world scale, movable and rotatable (never resized),
//! persistent across sessions. Interior pieces always show. The
//! selected placed plan gets a selection box rotated with it, a
//! rotate handle outside its top edge and a red X outside the
//! box's top-right corner. Save-loaded floor plans are a
//! separate path and never get this box. Up/Down arrows change
//! the selected plan's depth, and terrain is repainted over
//! any part of a placed plan beneath it, so a buried plan is
//! covered by the terrain rather than hidden or drawn on top.
use super::*;
use crate::base_planner_rules::{
    Attachment, FloorplanClass, FreePlacement, PieceCatalog, Placement,
};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct MapPlanPlacement {
    pub(crate) name: String,
    /// World X/Z of the plan's local centre.
    pub(crate) position: [f32; 2],
    pub(crate) rotation_deg: f32,
    /// Depth in metres (negative below surface), from the saved
    /// plan; editable per placement, never affects footprint size.
    #[serde(default)]
    pub(crate) depth: f32,
    /// Local X/Z centre of the composed footprint, frozen with
    /// the snapshot so later catalogue changes cannot shift it.
    pub(crate) origin: [f32; 2],
    // Frozen snapshot: editing the planner plan afterwards does
    // not change this placement.
    pub(crate) placements: Vec<Placement>,
    pub(crate) attachments: Vec<Attachment>,
    #[serde(default)]
    pub(crate) free_placements: Vec<FreePlacement>,
}

/// One frozen copy of the whole current Base Planning plan,
/// queued by its Add to Map button. Later planner edits never
/// update a snapshot already taken or placed.
#[derive(Clone)]
pub(crate) struct MapPlanSnapshot {
    pub(crate) name: String,
    /// Signed world Y in metres (negative below the surface),
    /// matching `MapPlanPlacement::depth`. The planner's own
    /// depth is positive metres below the surface, so the
    /// snapshot negates it when taken.
    pub(crate) depth: f32,
    pub(crate) placements: Vec<Placement>,
    /// Attachments with disabled partitions folded in, so
    /// partition pieces do not vanish from the snapshot.
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) free_placements: Vec<FreePlacement>,
}

impl MapPlanSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.placements.is_empty() && self.free_placements.is_empty()
    }
}

struct CachedPlan {
    /// (exterior ring, interior) in local X/Z.
    polygons: Vec<(Vec<[f32; 2]>, bool, bool)>,
    bounds: [f32; 4],
}

/// Terrain raster the Map is showing, handed to `paint` so
/// buried parts of placed plans can be repainted with the
/// terrain over them. `min` is the world X/Z of the raster's
/// minimum corner and `size` its world extent, matching the
/// `painter.image` rect from `screen(min_x, max_z)` to
/// `screen(max_x, min_z)`. `heights` is the current layer's
/// height grid (`grid` cells across/down, row 0 at `min_z`),
/// sampled like `map_index`. This is always the depth/biome
/// raster texture, even when the textured or GPU terrain
/// paths painted the base map.
pub(crate) struct TerrainOcclusion<'a> {
    pub(crate) texture: egui::TextureId,
    pub(crate) min: [f32; 2],
    pub(crate) size: f32,
    pub(crate) heights: &'a [f32],
    pub(crate) grid: [usize; 2],
    pub(crate) layer: usize,
}

/// One terrain-repaint cell over a placed plan's world bounds:
/// world X/Z corners, their UVs into the terrain texture and
/// a per-vertex alpha (255 where the terrain is above the
/// plan's depth, 0 where it is not), so the repaint fades
/// across cells the terrain edge crosses.
#[derive(Clone, Copy, Debug, PartialEq)]
struct OcclusionCell {
    corners: [[f32; 2]; 4],
    uv: [[f32; 2]; 4],
    alpha: [u8; 4],
}

/// Everything the cached occlusion cells for one placement
/// depend on, so a stale entry is never reused after the plan
/// moves, rotates, changes depth or footprint, or the layer's
/// heights are replaced.
#[derive(Clone, Copy, PartialEq, Eq)]
struct OcclusionKey {
    position: [u32; 2],
    rotation: u32,
    depth: u32,
    origin: [u32; 2],
    bounds: [u32; 4],
    footprint: u64,
    layer: usize,
    heights_ptr: usize,
    heights_len: usize,
    terrain_min: [u32; 2],
    terrain_size: u32,
    grid: [usize; 2],
}

struct CachedOcclusion {
    key: OcclusionKey,
    cells: Vec<OcclusionCell>,
}

#[derive(Default)]
pub(crate) struct MapPlanner {
    pub(crate) placements: Vec<MapPlanPlacement>,
    pub(crate) selected: Option<usize>,
    clipboard: Option<MapPlanPlacement>,
    pieces: PieceCatalog,
    floorplan_version: u64,
    catalogue_stamp: Option<(std::path::PathBuf, Option<std::time::SystemTime>, u64)>,
    cache: Vec<Option<CachedPlan>>,
    occlusion_cache: Vec<Option<CachedOcclusion>>,
    dragging: Option<DragKind>,
    pub(crate) dirty: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DragKind {
    Move,
    Rotate,
}

pub(crate) fn snap_rotation(degrees: f32, shift: bool) -> f32 {
    let normalized = degrees.rem_euclid(360.0);
    if shift {
        (normalized / 15.0).round() * 15.0 % 360.0
    } else {
        normalized
    }
}

/// Screen-space padding between a placed plan's footprint and
/// its selection box, applied along the plan's own axes so the
/// box stays a constant few pixels out at any zoom (paint has
/// no scale, and none is needed).
const SELECTION_PAD_PX: f32 = 6.0;
/// Distance from the selection box's top edge to the rotate
/// handle centre, and from its top-right corner to the red X
/// centre, in screen pixels.
const ROTATE_HANDLE_OFFSET_PX: f32 = 20.0;
const DELETE_HANDLE_OFFSET_PX: f32 = 16.0;

/// Selection box and handle positions for the selected placed
/// plan, in screen space. One shared geometry for painting and
/// pointer hit-testing, so the handles are clickable exactly
/// where they are drawn.
struct SelectionGeometry {
    /// Padded box corners in local order: top-left, top-right,
    /// bottom-right, bottom-left, where top is the plan's local
    /// +Z edge. The box rotates with the plan.
    corners: [egui::Pos2; 4],
    /// Outside the midpoint of the local top edge, along the
    /// plan's local +Z direction, so it follows the pointer
    /// while rotating.
    rotate: egui::Pos2,
    /// Outside the box corner that is topmost on screen (the
    /// rightmost of those), along that corner's outward
    /// diagonal, so the X stays at the top, right-aligned,
    /// whatever the plan's rotation.
    delete: egui::Pos2,
}

fn selection_geometry(
    placement: &MapPlanPlacement,
    local_bounds: [f32; 4],
    screen: &impl Fn(f32, f32) -> egui::Pos2,
) -> SelectionGeometry {
    // Screen directions of the plan's local axes: local +X and
    // +Z rotated into world X/Z, with world +Z pointing up on
    // screen. Both are unit vectors, so padding and handle
    // offsets below are exact screen pixels.
    let (sin, cos) = placement.rotation_deg.to_radians().sin_cos();
    let right = egui::vec2(cos, -sin);
    let up = egui::vec2(-sin, -cos);
    let local_corners = [
        [local_bounds[0], local_bounds[3]],
        [local_bounds[2], local_bounds[3]],
        [local_bounds[2], local_bounds[1]],
        [local_bounds[0], local_bounds[1]],
    ];
    let signs = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)];
    let mut corners = [egui::Pos2::ZERO; 4];
    for (corner, (local, (sign_x, sign_z))) in
        corners.iter_mut().zip(local_corners.iter().zip(signs))
    {
        let world = placement.local_to_world(*local);
        *corner = screen(world[0], world[1]) + (right * sign_x + up * sign_z) * SELECTION_PAD_PX;
    }
    let top_midpoint = corners[0] + (corners[1] - corners[0]) * 0.5;
    let rotate = top_midpoint + up * ROTATE_HANDLE_OFFSET_PX;
    // Topmost corner on screen, rightmost among near-ties (the
    // two top corners share a screen Y at axis-aligned
    // rotations, up to float error in sin/cos).
    let mut delete_index = 0;
    for index in 1..corners.len() {
        let (candidate, best) = (corners[index], corners[delete_index]);
        if candidate.y < best.y - 0.01
            || ((candidate.y - best.y).abs() <= 0.01 && candidate.x > best.x)
        {
            delete_index = index;
        }
    }
    let (sign_x, sign_z) = signs[delete_index];
    let delete = corners[delete_index]
        + (right * sign_x + up * sign_z).normalized() * DELETE_HANDLE_OFFSET_PX;
    SelectionGeometry {
        corners,
        rotate,
        delete,
    }
}

/// Plan rotation that points its local +Z axis (and so the
/// rotate handle) along a world X/Z offset from the plan
/// centre to the pointer.
fn rotation_for_handle_pointer(offset: [f32; 2]) -> f32 {
    offset[1].atan2(offset[0]).to_degrees() - 90.0
}

impl MapPlanPlacement {
    fn local_to_world(&self, point: [f32; 2]) -> [f32; 2] {
        let (sin, cos) = self.rotation_deg.to_radians().sin_cos();
        let local = [point[0] - self.origin[0], point[1] - self.origin[1]];
        [
            self.position[0] + local[0] * cos - local[1] * sin,
            self.position[1] + local[0] * sin + local[1] * cos,
        ]
    }
    fn world_to_local(&self, point: [f32; 2]) -> [f32; 2] {
        let (sin, cos) = self.rotation_deg.to_radians().sin_cos();
        let world = [point[0] - self.position[0], point[1] - self.position[1]];
        [
            self.origin[0] + world[0] * cos + world[1] * sin,
            self.origin[1] - world[0] * sin + world[1] * cos,
        ]
    }
}

fn point_in_ring(point: [f32; 2], ring: &[[f32; 2]]) -> bool {
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a[1] > point[1]) != (b[1] > point[1])
            && point[0] < (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
    }
    inside
}

fn segments_intersect(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let cross = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let on_segment = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        q[0] >= p[0].min(r[0])
            && q[0] <= p[0].max(r[0])
            && q[1] >= p[1].min(r[1])
            && q[1] <= p[1].max(r[1])
    };
    let (d1, d2) = (cross(c, d, a), cross(c, d, b));
    let (d3, d4) = (cross(a, b, c), cross(a, b, d));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1 == 0.0 && on_segment(c, a, d))
        || (d2 == 0.0 && on_segment(c, b, d))
        || (d3 == 0.0 && on_segment(a, c, b))
        || (d4 == 0.0 && on_segment(a, d, b))
}

/// Whether an axis-aligned world rect touches a footprint ring
/// at all: a ring vertex inside it, a rect corner inside the
/// ring, or an edge crossing. Occlusion cells outside the
/// footprint are dropped, so the terrain repaint never covers
/// markers or other plans drawn earlier inside the bounds
/// rectangle but outside the plan itself.
fn rect_intersects_ring(rect: [f32; 4], ring: &[[f32; 2]]) -> bool {
    if ring.iter().any(|point| {
        point[0] >= rect[0] && point[0] <= rect[2] && point[1] >= rect[1] && point[1] <= rect[3]
    }) {
        return true;
    }
    let corners = [
        [rect[0], rect[1]],
        [rect[2], rect[1]],
        [rect[2], rect[3]],
        [rect[0], rect[3]],
    ];
    if corners.iter().any(|corner| point_in_ring(*corner, ring)) {
        return true;
    }
    ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| {
        corners
            .iter()
            .zip(corners.iter().cycle().skip(1))
            .any(|(c, d)| segments_intersect(*a, *b, *c, *d))
    })
}

/// Terrain-repaint cells over a placed plan's world `bounds`
/// (min X, min Z, max X, max Z) at signed depth `depth`
/// (negative below the surface). The grid is about one cell
/// per metre, capped at 128 by 128 cells. A vertex is opaque
/// where the layer's terrain height there is above `depth`
/// and transparent elsewhere; only cells with a buried corner
/// that touch the footprint `rings` (world X/Z) are emitted.
/// Heights are sampled by nearest grid cell, the same cell
/// `map_index` picks, and points outside the raster or with
/// no finite height count as exposed. Note the height grid is
/// the layer's topmost surface, so a plan under a cave roof
/// or overhang is covered even where the cave is open below.
fn occlusion_cells(
    bounds: [f32; 4],
    depth: f32,
    terrain_min: [f32; 2],
    terrain_size: f32,
    heights: &[f32],
    grid: [usize; 2],
    rings: &[Vec<[f32; 2]>],
) -> Vec<OcclusionCell> {
    if !terrain_size.is_finite()
        || terrain_size <= 0.0
        || grid[0] == 0
        || grid[1] == 0
        || rings.is_empty()
        || !bounds.iter().all(|value| value.is_finite())
        || bounds[2] <= bounds[0]
        || bounds[3] <= bounds[1]
    {
        return Vec::new();
    }
    let divisions = |extent: f32| (extent.ceil() as usize).clamp(1, 128);
    let (nx, nz) = (
        divisions(bounds[2] - bounds[0]),
        divisions(bounds[3] - bounds[1]),
    );
    let alpha_at = |x: f32, z: f32| -> u8 {
        let u = (x - terrain_min[0]) / terrain_size;
        let v = (z - terrain_min[1]) / terrain_size;
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return 0;
        }
        let index = (v * grid[1] as f32) as usize * grid[0] + (u * grid[0] as f32) as usize;
        match heights.get(index) {
            Some(height) if *height > depth => 255,
            _ => 0,
        }
    };
    // Vertex grid shared by neighbouring cells.
    let mut vertices = Vec::with_capacity((nx + 1) * (nz + 1));
    for iz in 0..=nz {
        let z = bounds[1] + (bounds[3] - bounds[1]) * iz as f32 / nz as f32;
        for ix in 0..=nx {
            let x = bounds[0] + (bounds[2] - bounds[0]) * ix as f32 / nx as f32;
            vertices.push((
                [x, z],
                [
                    (x - terrain_min[0]) / terrain_size,
                    (terrain_min[1] + terrain_size - z) / terrain_size,
                ],
                alpha_at(x, z),
            ));
        }
    }
    let ring_bounds: Vec<[f32; 4]> = rings
        .iter()
        .map(|ring| {
            ring.iter().fold(
                [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ],
                |mut bounds, point| {
                    bounds[0] = bounds[0].min(point[0]);
                    bounds[1] = bounds[1].min(point[1]);
                    bounds[2] = bounds[2].max(point[0]);
                    bounds[3] = bounds[3].max(point[1]);
                    bounds
                },
            )
        })
        .collect();
    let mut cells = Vec::new();
    for iz in 0..nz {
        for ix in 0..nx {
            let corner_indices = [
                iz * (nx + 1) + ix,
                iz * (nx + 1) + ix + 1,
                (iz + 1) * (nx + 1) + ix + 1,
                (iz + 1) * (nx + 1) + ix,
            ];
            let alpha = corner_indices.map(|index| vertices[index].2);
            if alpha.iter().all(|alpha| *alpha == 0) {
                continue;
            }
            let rect = [
                vertices[corner_indices[0]].0[0],
                vertices[corner_indices[0]].0[1],
                vertices[corner_indices[2]].0[0],
                vertices[corner_indices[2]].0[1],
            ];
            // Inset by a hair so a cell merely touching the
            // footprint edge is not repainted whole.
            let inset = (rect[2] - rect[0]).min(rect[3] - rect[1]) * 0.001;
            let inner = [
                rect[0] + inset,
                rect[1] + inset,
                rect[2] - inset,
                rect[3] - inset,
            ];
            let touches_footprint = rings.iter().zip(&ring_bounds).any(|(ring, ring_bounds)| {
                ring_bounds[0] <= rect[2]
                    && ring_bounds[2] >= rect[0]
                    && ring_bounds[1] <= rect[3]
                    && ring_bounds[3] >= rect[1]
                    && rect_intersects_ring(inner, ring)
            });
            if !touches_footprint {
                continue;
            }
            cells.push(OcclusionCell {
                corners: corner_indices.map(|index| vertices[index].0),
                uv: corner_indices.map(|index| vertices[index].1),
                alpha,
            });
        }
    }
    cells
}

/// Cheap fingerprint of the local footprint polygons, part of
/// the occlusion cache key so a catalogue change that reshapes
/// a plan cannot reuse cells sampled for the old shape.
fn footprint_fingerprint(polygons: &[(Vec<[f32; 2]>, bool, bool)]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for (ring, interior, exterior) in polygons {
        mix(ring.len() as u64);
        mix(u64::from(*interior) | (u64::from(*exterior) << 1));
        for point in ring {
            mix(u64::from(point[0].to_bits()));
            mix(u64::from(point[1].to_bits()));
        }
    }
    hash
}

impl MapPlanner {
    pub(crate) fn load() -> Self {
        let placements = state_path()
            .map(|path| {
                persistence::load_state(&path.with_file_name("map-base-plans.json"), Vec::new())
            })
            .unwrap_or_default();
        Self {
            placements,
            ..Default::default()
        }
    }
    pub(crate) fn save(&mut self) {
        #[cfg(test)]
        {
            self.dirty = false;
            return;
        }
        #[cfg(not(test))]
        if let Some(path) = state_path() {
            persistence::save(
                &path.with_file_name("map-base-plans.json"),
                &self.placements,
            );
        }
        self.dirty = false;
    }
    fn ensure_catalogue(&mut self, root: &std::path::Path) {
        // Builder catalogue lives in the data dir; the map data
        // root only carries it for composed map views.
        let root = if root.join("builder-catalogue.json").exists() {
            root.to_path_buf()
        } else {
            crate::storage::data_dir()
        };
        let root = root.as_path();
        let path = root.join("builder-catalogue.json");
        let metadata = std::fs::metadata(&path).ok();
        let stamp = (
            path.clone(),
            metadata.as_ref().and_then(|meta| meta.modified().ok()),
            metadata.map(|meta| meta.len()).unwrap_or(0),
        );
        if self.catalogue_stamp.as_ref() == Some(&stamp) {
            return;
        }
        self.catalogue_stamp = Some(stamp);
        let read = |path: &std::path::Path| {
            std::fs::read(path)
                .ok()
                .filter(|bytes| bytes.len() <= 32 * 1024 * 1024)
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        };
        let prepared = read(&path).and_then(|catalogue| {
            let placement = read(&root.join("placement-rules.json"));
            crate::base_planner_rules::prepare_catalogue_documents(&catalogue, placement.as_ref())
                .ok()
        });
        self.floorplan_version = prepared
            .as_ref()
            .map_or(0, |prepared| prepared.floorplan_version);
        self.pieces = prepared.map_or_else(Default::default, |prepared| prepared.pieces);
        self.cache.clear();
    }
    fn cached(&mut self, index: usize) -> Option<&CachedPlan> {
        if self.cache.len() != self.placements.len() {
            self.cache.resize_with(self.placements.len(), || None);
        }
        if self.cache[index].is_none() {
            let placement = &self.placements[index];
            // Interior always shown on the Map planner.
            let composed = crate::base_floorplan::compose(
                &self.pieces,
                &placement.placements,
                &placement.attachments,
                &placement.free_placements,
                true,
                self.floorplan_version,
            );
            let mut polygons = Vec::new();
            let mut bounds = [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ];
            for entry in &composed.entries {
                for (exterior, _holes) in &entry.polygons {
                    for point in exterior {
                        bounds[0] = bounds[0].min(point[0]);
                        bounds[1] = bounds[1].min(point[1]);
                        bounds[2] = bounds[2].max(point[0]);
                        bounds[3] = bounds[3].max(point[1]);
                    }
                    polygons.push((
                        exterior.clone(),
                        entry.class == FloorplanClass::Interior,
                        entry.class == FloorplanClass::Exterior,
                    ));
                }
            }
            if !bounds[0].is_finite() {
                bounds = [
                    placement.origin[0] - 5.0,
                    placement.origin[1] - 5.0,
                    placement.origin[0] + 5.0,
                    placement.origin[1] + 5.0,
                ];
            }
            self.cache[index] = Some(CachedPlan { polygons, bounds });
        }
        self.cache[index].as_ref()
    }
    fn bounds_world(&mut self, index: usize) -> [f32; 4] {
        let local = self.cached(index).map(|cached| cached.bounds);
        let placement = &self.placements[index];
        let Some(local) = local else {
            return [
                placement.position[0],
                placement.position[1],
                placement.position[0],
                placement.position[1],
            ];
        };
        let corners = [
            [local[0], local[1]],
            [local[2], local[1]],
            [local[2], local[3]],
            [local[0], local[3]],
        ];
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for corner in corners {
            let world = placement.local_to_world(corner);
            bounds[0] = bounds[0].min(world[0]);
            bounds[1] = bounds[1].min(world[1]);
            bounds[2] = bounds[2].max(world[0]);
            bounds[3] = bounds[3].max(world[1]);
        }
        bounds
    }
    fn hit(&mut self, world: [f32; 2], scale: f32) -> Option<usize> {
        // Screen-space tolerance: at far zoom a whole plan can
        // be a few pixels wide, so exact polygon picking made
        // moving/rotating effectively close-zoom only. Ten
        // screen pixels of slack around the footprint bounds
        // keeps the same feel at any zoom.
        let tolerance = if scale > 0.0 { 10.0 / scale } else { 0.0 };
        for index in (0..self.placements.len()).rev() {
            let local = self.placements[index].world_to_local(world);
            let hit = self.cached(index).is_some_and(|cached| {
                local[0] >= cached.bounds[0] - tolerance
                    && local[0] <= cached.bounds[2] + tolerance
                    && local[1] >= cached.bounds[1] - tolerance
                    && local[1] <= cached.bounds[3] + tolerance
            });
            if hit {
                return Some(index);
            }
        }
        None
    }
    pub(crate) fn delete_selected(&mut self) {
        if let Some(index) = self.selected.take()
            && index < self.placements.len()
        {
            self.placements.remove(index);
            self.cache.clear();
            self.dirty = true;
        }
    }
    pub(crate) fn copy_selected(&mut self, cut: bool) {
        if let Some(index) = self.selected
            && let Some(placement) = self.placements.get(index)
        {
            self.clipboard = Some(placement.clone());
            if cut {
                self.delete_selected();
            }
        }
    }
    pub(crate) fn paste(&mut self, centre: [f32; 2]) {
        if let Some(mut placement) = self.clipboard.clone() {
            placement.position = centre;
            self.placements.push(placement);
            self.selected = Some(self.placements.len() - 1);
            self.cache.clear();
            self.dirty = true;
        }
    }
    /// Place a frozen snapshot at the map centre, select it and
    /// persist it. Returns false for an empty snapshot.
    pub(crate) fn add_snapshot(
        &mut self,
        snapshot: MapPlanSnapshot,
        centre: [f32; 2],
        root: &std::path::Path,
    ) -> bool {
        // The catalogue must be loaded before composing, or the
        // frozen origin would fall back to the plan origin and
        // the footprint would sit offset from its position.
        self.ensure_catalogue(root);
        self.place_snapshot(snapshot, centre)
    }

    fn place_snapshot(&mut self, snapshot: MapPlanSnapshot, centre: [f32; 2]) -> bool {
        if snapshot.is_empty() {
            return false;
        }
        let composed = crate::base_floorplan::compose(
            &self.pieces,
            &snapshot.placements,
            &snapshot.attachments,
            &snapshot.free_placements,
            true,
            self.floorplan_version,
        );
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for entry in &composed.entries {
            for (exterior, _) in &entry.polygons {
                for point in exterior {
                    bounds[0] = bounds[0].min(point[0]);
                    bounds[1] = bounds[1].min(point[1]);
                    bounds[2] = bounds[2].max(point[0]);
                    bounds[3] = bounds[3].max(point[1]);
                }
            }
        }
        let origin = if bounds[0].is_finite() {
            [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5]
        } else {
            [0.0, 0.0]
        };
        self.placements.push(MapPlanPlacement {
            name: snapshot.name,
            position: centre,
            rotation_deg: 0.0,
            depth: snapshot.depth,
            origin,
            placements: snapshot.placements,
            attachments: snapshot.attachments,
            free_placements: snapshot.free_placements,
        });
        self.selected = Some(self.placements.len() - 1);
        self.cache.clear();
        self.dirty = true;
        self.save();
        true
    }

    /// Bottom-right planner panel content: the placed plans
    /// with their controls. New plans are added from Base
    /// Planning with its Add to Map button, never from a
    /// saved-plan list here.
    pub(crate) fn panel(&mut self, ui: &mut egui::Ui, root: &std::path::Path, centre: [f32; 2]) {
        self.ensure_catalogue(root);
        if self.pieces.is_empty() {
            ui.weak("Reimport Base Planning to place base plans.");
        }
        if self.placements.is_empty() {
            ui.weak("Use Add to Map in Base Planning to place the current plan here.");
        }
        if !self.placements.is_empty() {
            ui.weak("Placed on Map");
            let mut delete = None;
            for index in 0..self.placements.len() {
                ui.horizontal(|ui| {
                    let selected = self.selected == Some(index);
                    if ui
                        .selectable_label(selected, &self.placements[index].name)
                        .clicked()
                    {
                        self.selected = Some(index);
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("×").color(Color32::from_rgb(235, 80, 80)),
                            )
                            .frame(false),
                        )
                        .on_hover_text("Remove from Map")
                        .clicked()
                    {
                        delete = Some(index);
                    }
                });
            }
            if let Some(index) = delete {
                self.selected = Some(index);
                self.delete_selected();
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button("Copy").clicked() {
                    self.copy_selected(false);
                }
                if ui.button("Cut").clicked() {
                    self.copy_selected(true);
                }
                if ui.button("Paste").clicked() {
                    self.paste(centre);
                }
            });
            if let Some(index) = self.selected
                && index < self.placements.len()
            {
                ui.horizontal(|ui| {
                    ui.label("Depth");
                    if ui
                        .add(
                            egui::DragValue::new(&mut self.placements[index].depth)
                                .speed(1.0)
                                .suffix(" m"),
                        )
                        .changed()
                    {
                        self.dirty = true;
                    }
                });
            }
            if self.selected.is_some() {
                ui.weak(
                    "Drag or WASD to move (Shift 10 m), Up/Down depth (Shift 10 m), Left/Right or drag the handle to rotate (Shift snaps 15°).",
                );
            }
        }
    }

    /// Keyboard: Esc deselects, Backspace/Delete removes the
    /// selected plan, WASD moves it and Up/Down change its
    /// depth (1 m, Shift 10 m), copy/cut/paste use the command
    /// modifier. Returns true when a key was consumed.
    pub(crate) fn keys(&mut self, ctx: &egui::Context, centre: [f32; 2]) -> bool {
        // Only a focused text field blocks these keys; a
        // focused button (e.g. after clicking Copy) must not.
        let text_editing = ctx
            .memory(|memory| memory.focused())
            .and_then(|id| egui::TextEdit::load_state(ctx, id))
            .is_some();
        if text_editing {
            return false;
        }
        if self.selected.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.selected = None;
            return true;
        }
        if self.selected.is_some()
            && ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
            })
        {
            self.delete_selected();
            return true;
        }
        if let Some(index) = self.selected
            && index < self.placements.len()
        {
            let step = if ctx.input(|input| input.modifiers.shift) {
                10.0
            } else {
                1.0
            };
            let mut moved = false;
            // Held-key movement like the 3D planner camera:
            // simultaneous keys combine, so diagonals work.
            // 10 m/s, Shift 100 m/s, diagonal normalised.
            let direction = ctx.input(|input| {
                let mut direction = [0.0_f32; 2];
                for (key, delta) in [
                    (egui::Key::W, [0.0, 1.0]),
                    (egui::Key::S, [0.0, -1.0]),
                    (egui::Key::A, [-1.0, 0.0]),
                    (egui::Key::D, [1.0, 0.0]),
                ] {
                    if input.key_down(key) {
                        direction[0] += delta[0];
                        direction[1] += delta[1];
                    }
                }
                direction
            });
            if direction != [0.0, 0.0] {
                let length = (direction[0] * direction[0] + direction[1] * direction[1]).sqrt();
                let speed = if step > 1.0 { 100.0 } else { 10.0 };
                let dt = ctx.input(|input| input.stable_dt).min(0.1);
                self.placements[index].position[0] += direction[0] / length * speed * dt;
                self.placements[index].position[1] += direction[1] / length * speed * dt;
                moved = true;
                ctx.request_repaint();
            }
            // Depth is signed Y: Up raises the plan toward (or
            // above) the surface, Down lowers it.
            for (key, delta) in [(egui::Key::ArrowUp, step), (egui::Key::ArrowDown, -step)] {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key))
                    || ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, key))
                {
                    self.placements[index].depth += delta;
                    moved = true;
                }
            }
            // Left/Right rotate 1 degree; Shift snaps to the
            // next 15 degree step in that direction.
            let shift = ctx.input(|input| input.modifiers.shift);
            for (key, direction) in [(egui::Key::ArrowLeft, -1.0), (egui::Key::ArrowRight, 1.0)] {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key))
                    || ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, key))
                {
                    let current = self.placements[index].rotation_deg;
                    self.placements[index].rotation_deg = if shift {
                        let snapped = if direction > 0.0 {
                            ((current / 15.0).floor() + 1.0) * 15.0
                        } else {
                            ((current / 15.0).ceil() - 1.0) * 15.0
                        };
                        snapped.rem_euclid(360.0)
                    } else {
                        (current + direction).rem_euclid(360.0)
                    };
                    moved = true;
                }
            }
            if moved {
                self.dirty = true;
                self.save();
                return true;
            }
        }
        // Cmd/Ctrl+C/X/V arrive as native Copy/Cut/Paste
        // events on some platforms, not as key events.
        let (copy, cut, paste) = ctx.input_mut(|input| {
            let (mut copy, mut cut, mut paste) = (false, false, false);
            input.events.retain(|event| match event {
                egui::Event::Copy => {
                    copy = true;
                    false
                }
                egui::Event::Cut => {
                    cut = true;
                    false
                }
                egui::Event::Paste(_) => {
                    paste = true;
                    false
                }
                _ => true,
            });
            let command = egui::Modifiers::COMMAND;
            copy |= input.consume_key(command, egui::Key::C);
            cut |= input.consume_key(command, egui::Key::X);
            paste |= input.consume_key(command, egui::Key::V);
            (copy, cut, paste)
        });
        if copy {
            self.copy_selected(false);
            return true;
        }
        if cut {
            self.copy_selected(true);
            return true;
        }
        if paste {
            self.paste(centre);
            return true;
        }
        false
    }

    fn selection_geometry(
        &mut self,
        index: usize,
        screen: &impl Fn(f32, f32) -> egui::Pos2,
    ) -> SelectionGeometry {
        let local_bounds = self.cached(index).map(|cached| cached.bounds);
        let placement = &self.placements[index];
        let local_bounds = local_bounds.unwrap_or([
            placement.origin[0] - 5.0,
            placement.origin[1] - 5.0,
            placement.origin[0] + 5.0,
            placement.origin[1] + 5.0,
        ]);
        selection_geometry(placement, local_bounds, screen)
    }

    /// Pointer handling before map pan/pick. Returns true when
    /// the planner consumed the drag or click.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pointer(
        &mut self,
        ctx: &egui::Context,
        response: &egui::Response,
        root: &std::path::Path,
        mid: egui::Pos2,
        centre: [f32; 2],
        scale: f32,
        screen: &impl Fn(f32, f32) -> egui::Pos2,
    ) -> bool {
        self.ensure_catalogue(root);
        let Some(mouse) = response.hover_pos().or_else(|| ctx.pointer_latest_pos()) else {
            return false;
        };
        let world = unproject([(mouse - mid).x, (mouse - mid).y], centre, scale);
        // Pick where the press began, not where the drag
        // threshold was crossed: at far zoom that offset can
        // be wider than the whole plan.
        let press = ctx
            .input(|input| input.pointer.press_origin())
            .unwrap_or(mouse);
        let press_world = unproject([(press - mid).x, (press - mid).y], centre, scale);
        if response.drag_started()
            && let Some(index) = self.selected
            && index < self.placements.len()
        {
            let geometry = self.selection_geometry(index, screen);
            if mouse.distance(geometry.delete) <= 12.0 {
                self.delete_selected();
                return true;
            }
            if mouse.distance(geometry.rotate) <= 12.0 {
                self.dragging = Some(DragKind::Rotate);
                return true;
            }
        }
        if response.drag_started()
            && let Some(index) = self.hit(press_world, scale)
        {
            self.selected = Some(index);
            self.dragging = Some(DragKind::Move);
            return true;
        }
        if response.dragged()
            && let Some(kind) = self.dragging
            && let Some(index) = self.selected
            && index < self.placements.len()
        {
            match kind {
                DragKind::Move => {
                    let delta = ctx.input(|input| input.pointer.delta());
                    self.placements[index].position[0] += delta.x / scale;
                    self.placements[index].position[1] -= delta.y / scale;
                }
                DragKind::Rotate => {
                    let position = self.placements[index].position;
                    let angle = rotation_for_handle_pointer([
                        world[0] - position[0],
                        world[1] - position[1],
                    ]);
                    let shift = ctx.input(|input| input.modifiers.shift);
                    self.placements[index].rotation_deg = snap_rotation(angle, shift);
                }
            }
            self.dirty = true;
            return true;
        }
        if response.drag_stopped() && self.dragging.take().is_some() {
            self.save();
            return true;
        }
        if response.clicked() {
            if let Some(index) = self.selected
                && index < self.placements.len()
            {
                let geometry = self.selection_geometry(index, screen);
                if mouse.distance(geometry.delete) <= 12.0 {
                    self.delete_selected();
                    self.save();
                    return true;
                }
            }
            if let Some(index) = self.hit(press_world, scale) {
                // Reselect by clicking any placed plan.
                self.selected = Some(index);
                return true;
            }
            if self.selected.is_some() {
                // Empty map click deselects.
                self.selected = None;
            }
        }
        false
    }

    /// Paint every placed plan, then repaint the terrain over
    /// the parts beneath it (when `terrain` is given), then
    /// the selection box, handles and label, which always stay
    /// visible above the terrain.
    pub(crate) fn paint(
        &mut self,
        painter: &egui::Painter,
        root: &std::path::Path,
        screen: &impl Fn(f32, f32) -> egui::Pos2,
        terrain: Option<&TerrainOcclusion<'_>>,
    ) {
        self.ensure_catalogue(root);
        for index in 0..self.placements.len() {
            let selected = self.selected == Some(index);
            let placement = self.placements[index].clone();
            let Some((cached, local_bounds)) = self.cached(index).map(|cached| {
                (
                    cached
                        .polygons
                        .iter()
                        .map(|(ring, interior, exterior)| (ring.clone(), *interior, *exterior))
                        .collect::<Vec<_>>(),
                    cached.bounds,
                )
            }) else {
                continue;
            };
            let world_rings: Vec<Vec<[f32; 2]>> = cached
                .iter()
                .map(|(ring, _, _)| {
                    ring.iter()
                        .map(|point| placement.local_to_world(*point))
                        .collect()
                })
                .collect();
            for ((_, interior, exterior), ring) in cached.iter().zip(&world_rings) {
                let (interior, exterior) = (*interior, *exterior);
                let base = if interior {
                    crate::ui_polish::PINK()
                } else if exterior {
                    crate::ui_polish::GOLD()
                } else {
                    crate::ui_polish::ACCENT()
                };
                let alpha = if selected { 190 } else { 130 };
                let fill = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
                let points: Vec<egui::Pos2> = ring
                    .iter()
                    .map(|point| screen(point[0], point[1]))
                    .collect();
                if points.len() >= 3 {
                    let triangles =
                        crate::aurora::triangulate_checked(std::slice::from_ref(ring)).0;
                    let mut mesh = egui::Mesh::default();
                    for triangle in triangles {
                        let base_index = mesh.vertices.len() as u32;
                        for point in triangle {
                            mesh.colored_vertex(screen(point[0], point[1]), fill);
                        }
                        mesh.indices
                            .extend([base_index, base_index + 1, base_index + 2]);
                    }
                    if !mesh.indices.is_empty() {
                        painter.add(egui::Shape::mesh(mesh));
                    }
                    for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
                        painter.line_segment(
                            [*a, *b],
                            Stroke::new(
                                if selected { 1.8_f32 } else { 1.2_f32 },
                                Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 235),
                            ),
                        );
                    }
                }
            }
            if let Some(terrain) = terrain {
                // Repaint the terrain over the buried parts of
                // this plan, per cell, so the plan shows only
                // where it is above the terrain. Cells are
                // cached in world space and resampled only when
                // the plan or the layer's heights change.
                let world_bounds = {
                    let corners = [
                        [local_bounds[0], local_bounds[1]],
                        [local_bounds[2], local_bounds[1]],
                        [local_bounds[2], local_bounds[3]],
                        [local_bounds[0], local_bounds[3]],
                    ];
                    let mut bounds = [
                        f32::INFINITY,
                        f32::INFINITY,
                        f32::NEG_INFINITY,
                        f32::NEG_INFINITY,
                    ];
                    for corner in corners {
                        let world = placement.local_to_world(corner);
                        bounds[0] = bounds[0].min(world[0]);
                        bounds[1] = bounds[1].min(world[1]);
                        bounds[2] = bounds[2].max(world[0]);
                        bounds[3] = bounds[3].max(world[1]);
                    }
                    bounds
                };
                let key = OcclusionKey {
                    position: placement.position.map(f32::to_bits),
                    rotation: placement.rotation_deg.to_bits(),
                    depth: placement.depth.to_bits(),
                    origin: placement.origin.map(f32::to_bits),
                    bounds: world_bounds.map(f32::to_bits),
                    footprint: footprint_fingerprint(&cached),
                    layer: terrain.layer,
                    heights_ptr: terrain.heights.as_ptr() as usize,
                    heights_len: terrain.heights.len(),
                    terrain_min: terrain.min.map(f32::to_bits),
                    terrain_size: terrain.size.to_bits(),
                    grid: terrain.grid,
                };
                if self.occlusion_cache.len() != self.placements.len() {
                    self.occlusion_cache
                        .resize_with(self.placements.len(), || None);
                }
                if self.occlusion_cache[index]
                    .as_ref()
                    .is_none_or(|cached| cached.key != key)
                {
                    let cells = occlusion_cells(
                        world_bounds,
                        placement.depth,
                        terrain.min,
                        terrain.size,
                        terrain.heights,
                        terrain.grid,
                        &world_rings,
                    );
                    self.occlusion_cache[index] = Some(CachedOcclusion { key, cells });
                }
                if let Some(cached) = &self.occlusion_cache[index]
                    && !cached.cells.is_empty()
                {
                    let mut mesh = egui::Mesh::with_texture(terrain.texture);
                    for cell in &cached.cells {
                        let base_index = mesh.vertices.len() as u32;
                        for corner in 0..4 {
                            mesh.vertices.push(egui::epaint::Vertex {
                                pos: screen(cell.corners[corner][0], cell.corners[corner][1]),
                                uv: egui::pos2(cell.uv[corner][0], cell.uv[corner][1]),
                                color: Color32::from_white_alpha(cell.alpha[corner]),
                            });
                        }
                        mesh.indices.extend([
                            base_index,
                            base_index + 1,
                            base_index + 2,
                            base_index,
                            base_index + 2,
                            base_index + 3,
                        ]);
                    }
                    painter.add(egui::Shape::mesh(mesh));
                }
            }
            if selected {
                // Selection box rotated with the plan, rotate
                // handle outside its top edge, red X outside
                // the box's top-right corner. Placed plans
                // only; save-loaded floor plans never reach
                // this path.
                let geometry = self.selection_geometry(index, screen);
                for (a, b) in geometry
                    .corners
                    .iter()
                    .zip(geometry.corners.iter().cycle().skip(1))
                {
                    painter
                        .line_segment([*a, *b], Stroke::new(1.6_f32, crate::ui_polish::ACCENT()));
                }
                let top_midpoint =
                    geometry.corners[0] + (geometry.corners[1] - geometry.corners[0]) * 0.5;
                painter.line_segment(
                    [top_midpoint, geometry.rotate],
                    Stroke::new(1.2_f32, crate::ui_polish::ACCENT()),
                );
                painter.circle_filled(geometry.rotate, 7.0, crate::ui_polish::WIDGET_FILL());
                painter.circle_stroke(
                    geometry.rotate,
                    7.0,
                    Stroke::new(1.6_f32, crate::ui_polish::ACCENT()),
                );
                let red = Color32::from_rgb(235, 80, 80);
                painter.circle_filled(geometry.delete, 10.0, crate::ui_polish::WIDGET_FILL());
                for (a, b) in [
                    (egui::vec2(-4.0, -4.0), egui::vec2(4.0, 4.0)),
                    (egui::vec2(-4.0, 4.0), egui::vec2(4.0, -4.0)),
                ] {
                    painter.line_segment(
                        [geometry.delete + a, geometry.delete + b],
                        Stroke::new(2.2_f32, red),
                    );
                }
            }
            if !selected {
                continue;
            }
            // Label over the terrain: name, depth, coordinates
            // and rotation, selected plan only.
            let bounds = self.bounds_world(index);
            let label_pos = screen((bounds[0] + bounds[2]) * 0.5, bounds[3])
                - egui::vec2(0.0, if selected { 42.0 } else { 8.0 });
            let depth_label = if placement.depth < 0.0 {
                format!("Depth {:.0} m", -placement.depth)
            } else {
                format!("Elevation {:.0} m", placement.depth)
            };
            crate::ui_polish::map_caption(
                painter,
                label_pos,
                egui::Align2::CENTER_BOTTOM,
                &format!(
                    "{} – {} – X {:.0}, Z {:.0} – {:.0}°",
                    placement.name,
                    depth_label,
                    placement.position[0],
                    placement.position[1],
                    placement.rotation_deg
                ),
                egui::FontId::proportional(11.0),
            );
        }
        if self.dirty {
            self.save();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement() -> MapPlanPlacement {
        MapPlanPlacement {
            name: "Test".into(),
            position: [100.0, 200.0],
            rotation_deg: 90.0,
            depth: -42.0,
            origin: [10.0, 20.0],
            placements: Vec::new(),
            attachments: Vec::new(),
            free_placements: Vec::new(),
        }
    }

    #[test]
    fn transform_round_trips_and_shift_snaps_to_15() {
        let placement = placement();
        let world = placement.local_to_world([15.0, 20.0]);
        let local = placement.world_to_local(world);
        assert!((local[0] - 15.0).abs() < 0.001 && (local[1] - 20.0).abs() < 0.001);
        assert_eq!(snap_rotation(22.0, true), 15.0);
        assert_eq!(snap_rotation(23.0, true), 30.0);
        assert_eq!(snap_rotation(23.0, false), 23.0);
        assert_eq!(snap_rotation(-8.0, true), 345.0);
    }

    #[test]
    fn selection_box_and_handles_at_0_and_90_degrees() {
        // 20 m by 10 m footprint centred on the placement, one
        // screen pixel per metre, world +Z up on screen.
        let screen = |x: f32, z: f32| egui::pos2(x, -z);
        let bounds = [0.0, 0.0, 20.0, 10.0];
        let close = |actual: egui::Pos2, expected: egui::Pos2| {
            assert!(
                actual.distance(expected) < 0.01,
                "{actual:?} != {expected:?}"
            );
        };

        let mut placed = placement();
        placed.origin = [10.0, 5.0];
        placed.rotation_deg = 0.0;
        let geometry = selection_geometry(&placed, bounds, &screen);
        // Corners padded 6 px out from the footprint corners
        // (90..110, -205..-195 on screen), in local order.
        close(geometry.corners[0], egui::pos2(84.0, -211.0));
        close(geometry.corners[1], egui::pos2(116.0, -211.0));
        close(geometry.corners[2], egui::pos2(116.0, -189.0));
        close(geometry.corners[3], egui::pos2(84.0, -189.0));
        // Rotate handle above the top-edge midpoint; red X
        // outside the top-right corner.
        let top_midpoint = egui::pos2(100.0, -211.0);
        close(geometry.rotate, top_midpoint + egui::vec2(0.0, -20.0));
        assert!(geometry.delete.x > geometry.corners[1].x);
        assert!(geometry.delete.y < geometry.corners[1].y);
        close(
            geometry.delete,
            geometry.corners[1] + egui::vec2(11.31, -11.31),
        );

        placed.rotation_deg = 90.0;
        let geometry = selection_geometry(&placed, bounds, &screen);
        // The box rotates with the plan: footprint dimensions
        // swap on screen (89..111 by -216..-184).
        close(geometry.corners[0], egui::pos2(89.0, -184.0));
        close(geometry.corners[1], egui::pos2(89.0, -216.0));
        close(geometry.corners[2], egui::pos2(111.0, -216.0));
        close(geometry.corners[3], egui::pos2(111.0, -184.0));
        // The local top edge is now the screen left edge, so
        // its rotate handle sits outside that edge's midpoint,
        // while the red X stays outside the screen top-right
        // corner.
        let top_midpoint = egui::pos2(89.0, -200.0);
        close(geometry.rotate, top_midpoint + egui::vec2(-20.0, 0.0));
        assert!(geometry.delete.x > geometry.corners[2].x);
        assert!(geometry.delete.y < geometry.corners[2].y);
        close(
            geometry.delete,
            geometry.corners[2] + egui::vec2(11.31, -11.31),
        );

        // Dragging the handle points the local top edge at the
        // pointer: up keeps 0 degrees, right is -90 (270).
        assert_eq!(rotation_for_handle_pointer([0.0, 1.0]), 0.0);
        assert_eq!(rotation_for_handle_pointer([1.0, 0.0]), -90.0);
    }

    #[test]
    fn hit_tolerance_is_screen_space_at_far_zoom() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            ..Default::default()
        };
        planner.cache = vec![Some(CachedPlan {
            polygons: Vec::new(),
            bounds: [0.0, 0.0, 20.0, 10.0],
        })];
        // Placement centre (100,200), origin (10,20), rotated
        // 90 degrees: local (30,20) is 10 m past the bounds.
        let world = planner.placements[0].local_to_world([30.0, 20.0]);
        // At 0.1 px/m, 10 px tolerance is 100 m: hit.
        assert_eq!(planner.hit(world, 0.1), Some(0));
        // At 10 px/m, tolerance is 1 m: miss.
        assert_eq!(planner.hit(world, 10.0), None);
    }

    #[test]
    fn wasd_held_keys_move_diagonally() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: Some(0),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let run = |planner: &mut MapPlanner, key: egui::Key, modifiers: egui::Modifiers| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    planner.keys(ctx, [0.0, 0.0]);
                },
            );
        };
        run(&mut planner, egui::Key::W, egui::Modifiers::NONE);
        let after_w = planner.placements[0].position;
        assert!(after_w[1] > 200.0 && after_w[0] == 100.0);
        run(&mut planner, egui::Key::D, egui::Modifiers::SHIFT);
        assert!(planner.placements[0].position[0] > 100.0);
        assert_eq!(planner.placements[0].depth, -42.0);
    }

    #[test]
    fn arrows_change_depth_one_metre_and_shift_ten() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: Some(0),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let run = |planner: &mut MapPlanner, key: egui::Key, modifiers: egui::Modifiers| {
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    planner.keys(ctx, [0.0, 0.0]);
                },
            );
        };
        // Depth is signed Y: Up raises toward the surface.
        run(&mut planner, egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(planner.placements[0].depth, -41.0);
        run(&mut planner, egui::Key::ArrowDown, egui::Modifiers::SHIFT);
        assert_eq!(planner.placements[0].depth, -51.0);
        run(&mut planner, egui::Key::ArrowUp, egui::Modifiers::SHIFT);
        assert_eq!(planner.placements[0].depth, -41.0);
        assert_eq!(planner.placements[0].position, [100.0, 200.0]);
        // No selection, no depth change.
        planner.selected = None;
        run(&mut planner, egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(planner.placements[0].depth, -41.0);
    }

    #[test]
    fn native_clipboard_events_and_arrow_rotation() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: Some(0),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let run_event = |planner: &mut MapPlanner, event: egui::Event| {
            let modifiers = match &event {
                egui::Event::Key { modifiers, .. } => *modifiers,
                _ => egui::Modifiers::NONE,
            };
            let _ = ctx.run(
                egui::RawInput {
                    events: vec![event],
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    planner.keys(ctx, [0.0, 0.0]);
                },
            );
        };
        run_event(&mut planner, egui::Event::Copy);
        run_event(&mut planner, egui::Event::Paste("x".into()));
        assert_eq!(planner.placements.len(), 2);
        assert_eq!(planner.selected, Some(1));
        run_event(&mut planner, egui::Event::Cut);
        assert_eq!(planner.placements.len(), 1);
        // Arrow rotation: 1 degree, Shift to next 15.
        planner.selected = Some(0);
        planner.placements[0].rotation_deg = 10.0;
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        run_event(
            &mut planner,
            key(egui::Key::ArrowRight, egui::Modifiers::NONE),
        );
        assert_eq!(planner.placements[0].rotation_deg, 11.0);
        run_event(
            &mut planner,
            key(egui::Key::ArrowRight, egui::Modifiers::SHIFT),
        );
        assert_eq!(planner.placements[0].rotation_deg, 15.0);
        run_event(
            &mut planner,
            key(egui::Key::ArrowLeft, egui::Modifiers::SHIFT),
        );
        assert_eq!(planner.placements[0].rotation_deg, 0.0);
    }

    #[test]
    fn occlusion_cells_buried_exposed_and_mixed() {
        // 100 m raster at the origin, 10 by 10 height cells.
        let ring = vec![vec![[10.0, 10.0], [30.0, 10.0], [30.0, 30.0], [10.0, 30.0]]];
        let bounds = [10.0, 10.0, 30.0, 30.0];
        // Buried: terrain at 0 over a plan at -10 repaints
        // every 1 m cell opaque, UVs mapping x east and z
        // north into the texture (v flipped).
        let cells = occlusion_cells(
            bounds,
            -10.0,
            [0.0, 0.0],
            100.0,
            &[0.0; 100],
            [10, 10],
            &ring,
        );
        assert_eq!(cells.len(), 400);
        assert!(cells.iter().all(|cell| cell.alpha == [255; 4]));
        assert_eq!(
            cells[0].corners,
            [[10.0, 10.0], [11.0, 10.0], [11.0, 11.0], [10.0, 11.0]]
        );
        for (uv, expected) in
            cells[0]
                .uv
                .iter()
                .zip([[0.1, 0.9], [0.11, 0.9], [0.11, 0.89], [0.1, 0.89]])
        {
            assert!(
                (uv[0] - expected[0]).abs() < 0.0001,
                "{uv:?} != {expected:?}"
            );
            assert!(
                (uv[1] - expected[1]).abs() < 0.0001,
                "{uv:?} != {expected:?}"
            );
        }
        // Exposed: terrain below the plan, terrain exactly at
        // the plan's depth, and no finite height all emit
        // nothing.
        for heights in [[-50.0; 100], [-10.0; 100], [f32::NAN; 100]] {
            assert!(
                occlusion_cells(bounds, -10.0, [0.0, 0.0], 100.0, &heights, [10, 10], &ring)
                    .is_empty()
            );
        }
        // Mixed west/east: only the west half is buried, and
        // the boundary column fades across the cell.
        let mut heights = [-50.0; 100];
        for row in 0..10 {
            for column in 0..5 {
                heights[row * 10 + column] = 0.0;
            }
        }
        let ring = vec![vec![[40.0, 40.0], [60.0, 40.0], [60.0, 60.0], [40.0, 60.0]]];
        let cells = occlusion_cells(
            [40.0, 40.0, 60.0, 60.0],
            -10.0,
            [0.0, 0.0],
            100.0,
            &heights,
            [10, 10],
            &ring,
        );
        assert_eq!(cells.len(), 200);
        assert!(cells.iter().all(|cell| cell.corners[0][0] < 50.0));
        let boundary: Vec<_> = cells
            .iter()
            .filter(|cell| cell.corners[0][0] == 49.0)
            .collect();
        assert_eq!(boundary.len(), 20);
        assert!(boundary.iter().all(|cell| cell.alpha == [255, 0, 0, 255]));
        // Height rows run from min Z (row 0 is the southern
        // strip), unlike the flipped texture V.
        let mut heights = [-50.0; 100];
        heights[..10].fill(0.0);
        let ring = vec![vec![[10.0, 0.0], [30.0, 0.0], [30.0, 20.0], [10.0, 20.0]]];
        let cells = occlusion_cells(
            [10.0, 0.0, 30.0, 20.0],
            -10.0,
            [0.0, 0.0],
            100.0,
            &heights,
            [10, 10],
            &ring,
        );
        assert_eq!(cells.len(), 200);
        assert!(cells.iter().all(|cell| cell.corners[0][1] < 10.0));
        assert!(
            cells
                .iter()
                .filter(|cell| cell.corners[0][1] == 9.0)
                .all(|cell| cell.alpha == [255, 255, 0, 0])
        );
        // Cells outside the footprint are not repainted, even
        // inside the bounds rectangle.
        let ring = vec![vec![[40.0, 40.0], [45.0, 40.0], [45.0, 60.0], [40.0, 60.0]]];
        let cells = occlusion_cells(
            [40.0, 40.0, 60.0, 60.0],
            -10.0,
            [0.0, 0.0],
            100.0,
            &[0.0; 100],
            [10, 10],
            &ring,
        );
        assert_eq!(cells.len(), 100);
        assert!(cells.iter().all(|cell| cell.corners[1][0] <= 45.0));
    }

    #[test]
    fn copy_cut_paste_and_delete_keep_selection_valid() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: Some(0),
            ..Default::default()
        };
        planner.copy_selected(false);
        planner.paste([0.0, 0.0]);
        assert_eq!(planner.placements.len(), 2);
        assert_eq!(planner.selected, Some(1));
        planner.copy_selected(true);
        assert_eq!(planner.placements.len(), 1);
        assert_eq!(planner.selected, None);
        planner.paste([5.0, 5.0]);
        assert_eq!(planner.placements.len(), 2);
        planner.delete_selected();
        assert_eq!(planner.placements.len(), 1);
    }

    #[test]
    fn typed_snapshots_place_multiple_frozen_copies_at_centre() {
        let mut planner = MapPlanner::default();
        let empty = MapPlanSnapshot {
            name: "Empty".into(),
            depth: -10.0,
            placements: Vec::new(),
            attachments: Vec::new(),
            free_placements: Vec::new(),
        };
        assert!(!planner.place_snapshot(empty, [0.0, 0.0]));
        assert!(planner.placements.is_empty());

        let mut snapshot = MapPlanSnapshot {
            name: "Home".into(),
            depth: -42.0,
            placements: vec![Placement {
                id: 1,
                tech: "BaseRoom".into(),
                position: [10.0, 0.0, 20.0],
                ..Default::default()
            }],
            attachments: vec![Attachment {
                id: 2,
                parent_id: 1,
                tech: "Partition".into(),
                ..Default::default()
            }],
            free_placements: Vec::new(),
        };
        assert!(planner.place_snapshot(snapshot.clone(), [100.0, 200.0]));
        // Mutating the source after placing cannot reach the
        // frozen copy, and a second snapshot places alongside.
        snapshot.placements[0].position[0] = 999.0;
        snapshot.name = "Changed".into();
        assert!(planner.place_snapshot(snapshot, [-50.0, 60.0]));
        assert_eq!(planner.placements.len(), 2);
        assert_eq!(planner.selected, Some(1));
        assert_eq!(planner.placements[0].name, "Home");
        assert_eq!(planner.placements[0].position, [100.0, 200.0]);
        assert_eq!(planner.placements[0].depth, -42.0);
        assert_eq!(planner.placements[0].placements[0].position[0], 10.0);
        assert_eq!(planner.placements[0].attachments.len(), 1);
        assert_eq!(planner.placements[1].position, [-50.0, 60.0]);
    }
}
