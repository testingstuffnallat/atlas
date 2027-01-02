//! Base-plan overlays on the Map: frozen snapshots of the current
//! Base Planning plan (added with its Add to Map button), placed
//! at world scale, movable and rotatable (never resized),
//! persistent across sessions. Interior pieces always show.
//! Shift+click toggles placed plans in a multi-selection; each
//! selected plan gets its own selection box rotated with it, a
//! rotate handle outside its top edge and a red X outside the
//! box's top-right corner, and moving, rotating, depth,
//! copy/cut and delete act on the whole selection, preserving
//! the plans' relative positions, rotations and depths.
//! Save-loaded floor plans are a separate path and never get
//! this box. Placed plans paint through the shared floor-plan
//! draw list (Overall level ramp, collars on, bridges and
//! vertical diamonds off) so they match the Base Planner floor
//! plan; selection is the box only, shading is identical
//! selected or not. Terrain is repainted over any part of a placed
//! plan beneath it, so a buried plan is covered by the terrain
//! rather than hidden or drawn on top.
use super::*;
use crate::base_floorplan::{Composed, JoinVisibility};
use crate::base_planner_rules::{Attachment, FreePlacement, PieceCatalog, Placement};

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
    /// Full composed plan: entries with levels/holes/classes and
    /// joins with collars, exactly what the shared draw-list
    /// builder consumes. Nothing is stripped for the Map.
    composed: Composed,
    /// Painted footprint rings in local X/Z (entry and collar
    /// exteriors) for terrain-occlusion cell culling.
    rings: Vec<Vec<[f32; 2]>>,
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
    /// Indices into `placements`, in placement order.
    pub(crate) selected: std::collections::BTreeSet<usize>,
    /// Copied placements in placement order, relative
    /// positions, rotations and depths intact for pasting.
    clipboard: Vec<MapPlanPlacement>,
    pieces: PieceCatalog,
    floorplan_version: u64,
    catalogue_stamp: Option<(std::path::PathBuf, Option<std::time::SystemTime>, u64)>,
    cache: Vec<Option<CachedPlan>>,
    occlusion_cache: Vec<Option<CachedOcclusion>>,
    dragging: Option<DragKind>,
    pub(crate) dirty: bool,
}

#[derive(Clone)]
enum DragKind {
    Move,
    Rotate(RotateDrag),
}

/// A rotate-handle drag in progress. The whole selection
/// rotates around its centre (`pivot`), by the angle the
/// pointer has swept around that centre since the press, so
/// relative positions and rotations are preserved exactly
/// however far the drag goes. Starts are frozen at the press
/// so each frame recomputes from the same base.
#[derive(Clone)]
struct RotateDrag {
    /// Placement whose handle was grabbed; Shift snapping
    /// snaps this plan's rotation to 15 degrees.
    grabbed: usize,
    pivot: [f32; 2],
    /// Pointer angle around `pivot` at the press, degrees.
    start_angle_deg: f32,
    /// (index, position, rotation) per selected placement.
    starts: Vec<(usize, [f32; 2], f32)>,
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

/// Rotate a world X/Z point around `pivot` by `delta_deg`,
/// in the same direction as placement rotation.
fn rotate_point(point: [f32; 2], pivot: [f32; 2], delta_deg: f32) -> [f32; 2] {
    let (sin, cos) = delta_deg.to_radians().sin_cos();
    let offset = [point[0] - pivot[0], point[1] - pivot[1]];
    [
        pivot[0] + offset[0] * cos - offset[1] * sin,
        pivot[1] + offset[0] * sin + offset[1] * cos,
    ]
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
fn footprint_fingerprint(rings: &[Vec<[f32; 2]>]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |value: u64| {
        hash ^= value;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for ring in rings {
        mix(ring.len() as u64);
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
            let mut bounds = crate::base_floorplan::composed_bounds(&composed);
            let mut rings: Vec<Vec<[f32; 2]>> = composed
                .entries
                .iter()
                .flat_map(|entry| entry.polygons.iter().map(|(exterior, _)| exterior.clone()))
                .collect();
            rings.extend(
                composed
                    .joins
                    .iter()
                    .flat_map(|join| join.collar.iter().map(|(exterior, _)| exterior.clone())),
            );
            if rings.is_empty() {
                // Shapeless plan: keep the previous origin-centred
                // footprint so selection handles stay clear of the
                // plan centre at close zoom.
                bounds = [
                    placement.origin[0] - 5.0,
                    placement.origin[1] - 5.0,
                    placement.origin[0] + 5.0,
                    placement.origin[1] + 5.0,
                ];
            }
            self.cache[index] = Some(CachedPlan {
                composed,
                rings,
                bounds,
            });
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
    fn select_only(&mut self, index: usize) {
        self.selected.clear();
        self.selected.insert(index);
    }
    fn toggle_selected(&mut self, index: usize) {
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
    }
    /// Mean position of the selected placements: the pivot
    /// group rotation turns around, so a single selected plan
    /// rotates in place exactly as before.
    fn selection_centre(&self) -> Option<[f32; 2]> {
        let mut centre = [0.0, 0.0];
        let mut count = 0.0;
        for index in &self.selected {
            if let Some(placement) = self.placements.get(*index) {
                centre[0] += placement.position[0];
                centre[1] += placement.position[1];
                count += 1.0;
            }
        }
        (count > 0.0).then(|| [centre[0] / count, centre[1] / count])
    }
    /// Rotate every selected placement around `pivot` by
    /// `delta_deg`, positions and rotations together, so the
    /// group's layout is preserved.
    fn rotate_selection(&mut self, delta_deg: f32, pivot: [f32; 2]) {
        for index in &self.selected {
            if let Some(placement) = self.placements.get_mut(*index) {
                placement.position = rotate_point(placement.position, pivot, delta_deg);
                placement.rotation_deg = (placement.rotation_deg + delta_deg).rem_euclid(360.0);
            }
        }
    }
    fn begin_rotate(&self, grabbed: usize, pointer_world: [f32; 2]) -> RotateDrag {
        let pivot = self
            .selection_centre()
            .unwrap_or_else(|| self.placements[grabbed].position);
        RotateDrag {
            grabbed,
            pivot,
            start_angle_deg: (pointer_world[1] - pivot[1])
                .atan2(pointer_world[0] - pivot[0])
                .to_degrees(),
            starts: self
                .selected
                .iter()
                .filter_map(|index| {
                    self.placements
                        .get(*index)
                        .map(|placement| (*index, placement.position, placement.rotation_deg))
                })
                .collect(),
        }
    }
    fn apply_rotate_drag(&mut self, drag: &RotateDrag, pointer_world: [f32; 2], shift: bool) {
        let angle = (pointer_world[1] - drag.pivot[1])
            .atan2(pointer_world[0] - drag.pivot[0])
            .to_degrees();
        let mut delta = angle - drag.start_angle_deg;
        if shift {
            // Snap the grabbed plan's rotation to 15 degrees
            // and rotate the rest by the same amount.
            if let Some((_, _, start_rotation)) = drag
                .starts
                .iter()
                .find(|(index, _, _)| *index == drag.grabbed)
            {
                delta = snap_rotation(start_rotation + delta, true) - start_rotation;
            }
        }
        for (index, start_position, start_rotation) in &drag.starts {
            if let Some(placement) = self.placements.get_mut(*index) {
                placement.position = rotate_point(*start_position, drag.pivot, delta);
                placement.rotation_deg = (start_rotation + delta).rem_euclid(360.0);
            }
        }
    }
    /// Remove every selected placement at once.
    pub(crate) fn delete_selected(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        let mut index = 0;
        self.placements.retain(|_| {
            let keep = !self.selected.contains(&index);
            index += 1;
            keep
        });
        self.selected.clear();
        self.cache.clear();
        self.occlusion_cache.clear();
        self.dirty = true;
    }
    /// Remove one placement (the panel row's X), keeping the
    /// rest of the selection selected at their shifted indices.
    fn delete_one(&mut self, index: usize) {
        if index >= self.placements.len() {
            return;
        }
        self.placements.remove(index);
        self.selected = self
            .selected
            .iter()
            .filter(|selected| **selected != index)
            .map(|selected| {
                if *selected > index {
                    selected - 1
                } else {
                    *selected
                }
            })
            .collect();
        self.cache.clear();
        self.occlusion_cache.clear();
        self.dirty = true;
    }
    pub(crate) fn copy_selected(&mut self, cut: bool) {
        if self.selected.is_empty() {
            return;
        }
        self.clipboard = self
            .selected
            .iter()
            .filter_map(|index| self.placements.get(*index).cloned())
            .collect();
        if cut {
            self.delete_selected();
        }
    }
    /// Paste the copied placements so their centre lands on
    /// `centre`, relative positions, rotations and depths
    /// preserved, and select the pasted group.
    pub(crate) fn paste(&mut self, centre: [f32; 2]) {
        if self.clipboard.is_empty() {
            return;
        }
        let count = self.clipboard.len() as f32;
        let copied_centre = [
            self.clipboard
                .iter()
                .map(|placement| placement.position[0])
                .sum::<f32>()
                / count,
            self.clipboard
                .iter()
                .map(|placement| placement.position[1])
                .sum::<f32>()
                / count,
        ];
        let offset = [centre[0] - copied_centre[0], centre[1] - copied_centre[1]];
        let first = self.placements.len();
        for mut placement in self.clipboard.clone() {
            placement.position[0] += offset[0];
            placement.position[1] += offset[1];
            self.placements.push(placement);
        }
        self.selected = (first..self.placements.len()).collect();
        self.cache.clear();
        self.occlusion_cache.clear();
        self.dirty = true;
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
        let bounds = crate::base_floorplan::composed_bounds(&composed);
        let origin = [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5];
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
        self.select_only(self.placements.len() - 1);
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
                    let selected = self.selected.contains(&index);
                    if ui
                        .selectable_label(selected, &self.placements[index].name)
                        .clicked()
                    {
                        // Shift+click toggles, like the Map.
                        if ui.input(|input| input.modifiers.shift) {
                            self.toggle_selected(index);
                        } else {
                            self.select_only(index);
                        }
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
                // The row X removes just that plan, unlike the
                // Map red X, which removes the whole selection.
                self.delete_one(index);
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
            if let Some(&first) = self.selected.first()
                && first < self.placements.len()
            {
                // Shows the first selected plan's depth; editing
                // shifts every selected plan by the same amount,
                // preserving their relative depths.
                let mut depth = self.placements[first].depth;
                ui.horizontal(|ui| {
                    ui.label("Depth");
                    if ui
                        .add(egui::DragValue::new(&mut depth).speed(1.0).suffix(" m"))
                        .changed()
                    {
                        let delta = depth - self.placements[first].depth;
                        for index in &self.selected {
                            if let Some(placement) = self.placements.get_mut(*index) {
                                placement.depth += delta;
                            }
                        }
                        self.dirty = true;
                    }
                });
            }
            if !self.selected.is_empty() {
                ui.weak(
                    "Shift+click to select multiple. Drag or WASD to move (Shift faster), Up/Down depth (Shift 10 m), Left/Right or drag a handle to rotate (Shift snaps 15°).",
                );
            }
        }
    }

    /// Keyboard: Esc clears the selection, Backspace/Delete
    /// removes every selected plan, WASD moves them and
    /// Up/Down change their depths (1 m, Shift 10 m),
    /// Left/Right rotate them, copy/cut/paste use the command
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
        if !self.selected.is_empty()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.selected.clear();
            return true;
        }
        if !self.selected.is_empty()
            && ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
                    || input.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
            })
        {
            self.delete_selected();
            return true;
        }
        if !self.selected.is_empty() {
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
                let delta = [
                    direction[0] / length * speed * dt,
                    direction[1] / length * speed * dt,
                ];
                for index in &self.selected {
                    if let Some(placement) = self.placements.get_mut(*index) {
                        placement.position[0] += delta[0];
                        placement.position[1] += delta[1];
                    }
                }
                moved = true;
                ctx.request_repaint();
            }
            // Depth is signed Y: Up raises the plans toward
            // (or above) the surface, Down lowers them, all by
            // the same amount so relative depths are kept.
            for (key, delta) in [(egui::Key::ArrowUp, step), (egui::Key::ArrowDown, -step)] {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key))
                    || ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, key))
                {
                    for index in &self.selected {
                        if let Some(placement) = self.placements.get_mut(*index) {
                            placement.depth += delta;
                        }
                    }
                    moved = true;
                }
            }
            // Left/Right rotate the selection 1 degree around
            // its centre; Shift snaps the first selected plan
            // to the next 15 degree step in that direction and
            // rotates the rest by the same amount, preserving
            // relative positions and rotations.
            let shift = ctx.input(|input| input.modifiers.shift);
            for (key, direction) in [(egui::Key::ArrowLeft, -1.0), (egui::Key::ArrowRight, 1.0)] {
                if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key))
                    || ctx.input_mut(|input| input.consume_key(egui::Modifiers::SHIFT, key))
                {
                    let delta = if shift {
                        let current = self
                            .selected
                            .first()
                            .and_then(|index| self.placements.get(*index))
                            .map_or(0.0, |placement| placement.rotation_deg);
                        let snapped = if direction > 0.0 {
                            ((current / 15.0).floor() + 1.0) * 15.0
                        } else {
                            ((current / 15.0).ceil() - 1.0) * 15.0
                        };
                        snapped - current
                    } else {
                        direction
                    };
                    if let Some(pivot) = self.selection_centre() {
                        self.rotate_selection(delta, pivot);
                    }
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

    /// The selected placement whose delete (or rotate) handle
    /// is under `mouse`, if any. Every selected plan has its
    /// own handles, so all of them are checked.
    fn handle_hit(
        &mut self,
        mouse: egui::Pos2,
        screen: &impl Fn(f32, f32) -> egui::Pos2,
        delete: bool,
    ) -> Option<usize> {
        for index in self.selected.clone() {
            if index >= self.placements.len() {
                continue;
            }
            let geometry = self.selection_geometry(index, screen);
            let handle = if delete {
                geometry.delete
            } else {
                geometry.rotate
            };
            if mouse.distance(handle) <= 12.0 {
                return Some(index);
            }
        }
        None
    }

    /// Pointer handling before map pan/pick. Shift+click
    /// toggles a plan in the selection, a plain click selects
    /// just that plan, dragging a selected plan moves the
    /// whole selection, any red X removes the whole selection
    /// and an empty click clears it. Returns true when the
    /// planner consumed the drag or click.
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
        let shift = ctx.input(|input| input.modifiers.shift);
        if response.drag_started() {
            if self.handle_hit(mouse, screen, true).is_some() {
                // Any selected plan's red X removes the
                // whole selection.
                self.delete_selected();
                return true;
            }
            if let Some(index) = self.handle_hit(mouse, screen, false) {
                // Any selected plan's handle rotates the
                // whole selection around its centre.
                self.dragging = Some(DragKind::Rotate(self.begin_rotate(index, press_world)));
                return true;
            }
            if let Some(index) = self.hit(press_world, scale) {
                if shift {
                    // Shift+drag toggles like Shift+click,
                    // then drags the selection if the plan
                    // was added to it.
                    self.toggle_selected(index);
                    if self.selected.contains(&index) {
                        self.dragging = Some(DragKind::Move);
                    }
                } else {
                    // Dragging a selected plan keeps the
                    // selection; dragging another plan
                    // selects just it.
                    if !self.selected.contains(&index) {
                        self.select_only(index);
                    }
                    self.dragging = Some(DragKind::Move);
                }
                return true;
            }
        }
        if response.dragged()
            && let Some(kind) = self.dragging.clone()
        {
            match kind {
                DragKind::Move => {
                    let delta = ctx.input(|input| input.pointer.delta());
                    for index in &self.selected {
                        if let Some(placement) = self.placements.get_mut(*index) {
                            placement.position[0] += delta.x / scale;
                            placement.position[1] -= delta.y / scale;
                        }
                    }
                }
                DragKind::Rotate(drag) => {
                    self.apply_rotate_drag(&drag, world, shift);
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
            if self.handle_hit(mouse, screen, true).is_some() {
                self.delete_selected();
                self.save();
                return true;
            }
            if self.handle_hit(mouse, screen, false).is_some() {
                // Clicking a rotate handle without dragging
                // must not collapse the selection to that plan
                // through the footprint hit below.
                return true;
            }
            if let Some(index) = self.hit(press_world, scale) {
                if shift {
                    self.toggle_selected(index);
                } else {
                    self.select_only(index);
                }
                return true;
            }
            if !shift {
                // Empty map click clears the selection;
                // Shift+empty keeps it, matching Base
                // Planning.
                self.selected.clear();
            }
        }
        false
    }

    /// Paint every placed plan, then repaint the terrain over
    /// the parts beneath it (when `terrain` is given), then
    /// each selected plan's selection box, handles and label,
    /// which always stay visible above the terrain.
    pub(crate) fn paint(
        &mut self,
        painter: &egui::Painter,
        root: &std::path::Path,
        screen: &impl Fn(f32, f32) -> egui::Pos2,
        terrain: Option<&TerrainOcclusion<'_>>,
    ) {
        self.ensure_catalogue(root);
        for index in 0..self.placements.len() {
            let selected = self.selected.contains(&index);
            let placement = self.placements[index].clone();
            let Some((composed, rings, local_bounds)) = self
                .cached(index)
                .map(|cached| (cached.composed.clone(), cached.rings.clone(), cached.bounds))
            else {
                continue;
            };
            let world_rings: Vec<Vec<[f32; 2]>> = rings
                .iter()
                .map(|ring| {
                    ring.iter()
                        .map(|point| placement.local_to_world(*point))
                        .collect()
                })
                .collect();
            // Shared draw list, Overall ramp, interior composed
            // in, collars on, bridges/diamonds off: identical
            // geometry and shading to the Base Planner floor
            // plan, selected or not. Scale is screen points per
            // world metre from the projection itself.
            let scale = screen(1.0, 0.0).distance(screen(0.0, 0.0)).max(0.01);
            let list = crate::base_floorplan::floorplan_draw_list(
                &composed,
                None,
                scale,
                JoinVisibility::NORMAL,
            );
            crate::base_floorplan::paint_draw_list(painter, painter.clip_rect(), &list, |point| {
                let world = placement.local_to_world(point);
                screen(world[0], world[1])
            });
            // Omitted/reimport parity with the planner preview,
            // as a caption under the plan so it never covers the
            // selection label above it.
            if composed.needs_reimport || composed.omitted > 0 {
                let bounds = self.bounds_world(index);
                let mut labels = Vec::new();
                if composed.needs_reimport {
                    labels.push("Reimport Builder Catalogue".to_owned());
                }
                if composed.omitted > 0 {
                    labels.push(format!("{} Omitted", composed.omitted));
                }
                crate::ui_polish::map_caption(
                    painter,
                    screen((bounds[0] + bounds[2]) * 0.5, bounds[1]) + egui::vec2(0.0, 8.0),
                    egui::Align2::CENTER_TOP,
                    &labels.join(" – "),
                    egui::FontId::proportional(11.0),
                );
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
                    footprint: footprint_fingerprint(&rings),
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
                // Per-plan selection box rotated with the
                // plan, rotate handle outside its top edge,
                // red X outside the box's top-right corner.
                // Placed plans only; save-loaded floor plans
                // never reach this path.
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
            // and rotation, for each selected plan.
            let bounds = self.bounds_world(index);
            let label_pos =
                screen((bounds[0] + bounds[2]) * 0.5, bounds[3]) - egui::vec2(0.0, 42.0);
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

    fn placement_at(
        name: &str,
        position: [f32; 2],
        rotation_deg: f32,
        depth: f32,
    ) -> MapPlanPlacement {
        MapPlanPlacement {
            name: name.into(),
            position,
            rotation_deg,
            depth,
            origin: [0.0, 0.0],
            placements: Vec::new(),
            attachments: Vec::new(),
            free_placements: Vec::new(),
        }
    }

    fn press(planner: &mut MapPlanner, key: egui::Key, modifiers: egui::Modifiers) {
        let ctx = egui::Context::default();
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
    }

    #[test]
    fn hit_tolerance_is_screen_space_at_far_zoom() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            ..Default::default()
        };
        planner.cache = vec![Some(CachedPlan {
            composed: Composed::default(),
            rings: Vec::new(),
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
    fn cached_plan_keeps_full_composed_and_join_bounds() {
        use crate::base_planner_rules::{
            Connector, FLOORPLAN_VERSION, Floorplan, FloorplanPolygon, Piece,
        };
        let corridor = |tech: &str, connector_x: f32, normal: i32| {
            let mut piece = Piece {
                tech: tech.into(),
                name: tech.into(),
                kind: "base_cell".into(),
                cell_type: "Corridor".into(),
                grid_cells: vec![[0, 0, 0]],
                bounds: [-2.5, -1.75, -2.5, 2.5, 1.75, 2.5],
                connectors: vec![Connector {
                    position: [connector_x, 0.0, 0.0],
                    normal: [normal, 0, 0],
                    kind: "connection".into(),
                    ..Default::default()
                }],
                floorplan: Floorplan {
                    polygons: vec![FloorplanPolygon {
                        exterior: vec![[-2.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-2.5, 1.7]],
                        holes: vec![vec![[-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5], [0.5, -0.5]]],
                    }],
                    ports: Vec::new(),
                    y_bounds: [-1.75, 1.75],
                },
                ..Default::default()
            };
            piece.walls = piece.connectors.clone();
            // Collar wider than the silhouette, so bounds and
            // occlusion rings must include join geometry.
            piece.extra.insert(
                "mesh_parts".into(),
                serde_json::json!([{
                    "wall_slot": 0,
                    "connection_floorplan": {
                        "polygons": [{
                            "exterior": [
                                [connector_x - 0.6, -2.4],
                                [connector_x + 0.6, -2.4],
                                [connector_x + 0.6, 2.4],
                                [connector_x - 0.6, 2.4]
                            ],
                            "holes": []
                        }],
                        "ports": [],
                        "y_bounds": [-1.0, 1.0]
                    }
                }]),
            );
            piece
        };
        let mut planner = MapPlanner {
            placements: vec![MapPlanPlacement {
                name: "Pair".into(),
                position: [0.0, 0.0],
                rotation_deg: 0.0,
                depth: -10.0,
                origin: [2.5, 0.0],
                placements: vec![
                    Placement {
                        id: 1,
                        base_id: 1,
                        tech: "CorridorA".into(),
                        position: [0.0, 0.0, 0.0],
                        ..Default::default()
                    },
                    Placement {
                        id: 2,
                        base_id: 1,
                        tech: "CorridorB".into(),
                        position: [5.0, 0.0, 0.0],
                        ..Default::default()
                    },
                ],
                attachments: Vec::new(),
                free_placements: Vec::new(),
            }],
            pieces: PieceCatalog::from(vec![
                corridor("CorridorA", 2.5, 1),
                corridor("CorridorB", -2.5, -1),
            ]),
            floorplan_version: FLOORPLAN_VERSION,
            ..Default::default()
        };
        let cached = planner.cached(0).unwrap();
        assert_eq!(cached.composed.entries.len(), 2);
        assert_eq!(cached.composed.joins.len(), 1);
        assert!(!cached.composed.joins[0].collar.is_empty());
        // Holes are retained, not stripped to exterior rings.
        assert_eq!(cached.composed.entries[0].polygons[0].1.len(), 1);
        // Collar extent (±2.4) widens bounds beyond silhouettes.
        assert!(cached.bounds[1] <= -2.4 && cached.bounds[3] >= 2.4);
        assert!(cached.rings.len() >= 3);
        // The draw list Map paints is selection-independent:
        // paint never branches on `selected` for shading.
        let list = crate::base_floorplan::floorplan_draw_list(
            &cached.composed,
            None,
            10.0,
            JoinVisibility::NORMAL,
        );
        assert!(!list.items.is_empty());
        assert_eq!(list.bounds, cached.bounds);
    }

    #[test]
    fn wasd_held_keys_move_diagonally() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: [0].into(),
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
            selected: [0].into(),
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
        planner.selected.clear();
        run(&mut planner, egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(planner.placements[0].depth, -41.0);
    }

    #[test]
    fn native_clipboard_events_and_arrow_rotation() {
        let mut planner = MapPlanner {
            placements: vec![placement()],
            selected: [0].into(),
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
        assert_eq!(planner.selected, [1].into());
        run_event(&mut planner, egui::Event::Cut);
        assert_eq!(planner.placements.len(), 1);
        // Arrow rotation: 1 degree, Shift to next 15.
        planner.select_only(0);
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
            selected: [0].into(),
            ..Default::default()
        };
        planner.copy_selected(false);
        planner.paste([0.0, 0.0]);
        assert_eq!(planner.placements.len(), 2);
        assert_eq!(planner.selected, [1].into());
        planner.copy_selected(true);
        assert_eq!(planner.placements.len(), 1);
        assert!(planner.selected.is_empty());
        planner.paste([5.0, 5.0]);
        assert_eq!(planner.placements.len(), 2);
        planner.delete_selected();
        assert_eq!(planner.placements.len(), 1);
    }

    #[test]
    fn toggle_select_only_and_delete_one_keep_selection_valid() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 0.0, -10.0),
                placement_at("B", [100.0, 0.0], 0.0, -20.0),
                placement_at("C", [200.0, 0.0], 0.0, -30.0),
            ],
            ..Default::default()
        };
        planner.toggle_selected(0);
        planner.toggle_selected(2);
        assert_eq!(planner.selected, [0, 2].into());
        planner.toggle_selected(0);
        assert_eq!(planner.selected, [2].into());
        planner.toggle_selected(0);
        assert_eq!(planner.selected, [0, 2].into());
        planner.select_only(1);
        assert_eq!(planner.selected, [1].into());
        // Panel row removal keeps the rest selected at their
        // shifted indices.
        planner.selected = [0, 2].into();
        planner.delete_one(0);
        assert_eq!(planner.placements.len(), 2);
        assert_eq!(planner.selected, [1].into());
        assert_eq!(planner.placements[1].name, "C");
        planner.delete_one(0);
        assert_eq!(planner.placements.len(), 1);
        assert_eq!(planner.selected, [0].into());
        assert_eq!(planner.placements[0].name, "C");
    }

    #[test]
    fn multi_copy_cut_paste_and_delete_preserve_relative_layout() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 10.0, -10.0),
                placement_at("B", [50.0, 50.0], 20.0, -20.0),
                placement_at("C", [100.0, -20.0], 30.0, -30.0),
            ],
            selected: [0, 2].into(),
            ..Default::default()
        };
        planner.copy_selected(false);
        planner.paste([200.0, 200.0]);
        // The copied group's centre lands on the paste centre,
        // relative position, rotation and depth intact, and
        // the pasted group becomes the selection.
        assert_eq!(planner.placements.len(), 5);
        assert_eq!(planner.selected, [3, 4].into());
        assert_eq!(planner.placements[3].position, [150.0, 210.0]);
        assert_eq!(planner.placements[4].position, [250.0, 190.0]);
        assert_eq!(planner.placements[3].rotation_deg, 10.0);
        assert_eq!(planner.placements[4].rotation_deg, 30.0);
        assert_eq!(planner.placements[3].depth, -10.0);
        assert_eq!(planner.placements[4].depth, -30.0);
        // Cut removes the whole selection, paste restores it.
        planner.copy_selected(true);
        assert_eq!(planner.placements.len(), 3);
        assert!(planner.selected.is_empty());
        planner.paste([0.0, 0.0]);
        assert_eq!(planner.placements.len(), 5);
        assert_eq!(planner.selected, [3, 4].into());
        assert_eq!(planner.placements[3].position, [-50.0, 10.0]);
        assert_eq!(planner.placements[4].position, [50.0, -10.0]);
        // Delete removes every selected plan and no others.
        planner.selected = [0, 2].into();
        planner.delete_selected();
        assert_eq!(planner.placements.len(), 3);
        assert!(planner.selected.is_empty());
        assert_eq!(planner.placements[0].name, "B");
    }

    #[test]
    fn wasd_depth_esc_and_delete_act_on_whole_selection() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 0.0, -10.0),
                placement_at("B", [100.0, 0.0], 0.0, -42.0),
                placement_at("C", [200.0, 0.0], 0.0, -5.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        press(&mut planner, egui::Key::W, egui::Modifiers::NONE);
        let moved = planner.placements[0].position[1];
        assert!(moved > 0.0);
        assert_eq!(planner.placements[1].position, [100.0, moved]);
        assert_eq!(planner.placements[2].position, [200.0, 0.0]);
        // Depth arrows shift all selected by the same amount.
        press(&mut planner, egui::Key::ArrowUp, egui::Modifiers::SHIFT);
        assert_eq!(planner.placements[0].depth, 0.0);
        assert_eq!(planner.placements[1].depth, -32.0);
        assert_eq!(planner.placements[2].depth, -5.0);
        press(&mut planner, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert_eq!(planner.placements[0].depth, -1.0);
        assert_eq!(planner.placements[1].depth, -33.0);
        // Esc clears the whole selection.
        press(&mut planner, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(planner.selected.is_empty());
        press(&mut planner, egui::Key::ArrowUp, egui::Modifiers::NONE);
        assert_eq!(planner.placements[0].depth, -1.0);
        // Delete removes the whole selection.
        planner.selected = [0, 2].into();
        press(&mut planner, egui::Key::Delete, egui::Modifiers::NONE);
        assert_eq!(planner.placements.len(), 1);
        assert_eq!(planner.placements[0].name, "B");
        assert!(planner.selected.is_empty());
    }

    /// Drive `pointer` through egui frames on an 800 by 600
    /// map at scale 1, centre [0, 0], so world [x, z] is
    /// screen (400 + x, 300 - z). The catalogue root holds an
    /// empty catalogue so footprints use the origin fallback
    /// bounds and no real data directory is read.
    fn pointer_frames(planner: &mut MapPlanner, frames: Vec<(Vec<egui::Event>, egui::Modifiers)>) {
        let root =
            std::env::temp_dir().join(format!("atlas-planner-pointer-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("builder-catalogue.json"), "{}").unwrap();
        let ctx = egui::Context::default();
        for (events, modifiers) in frames {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let (response, _painter) = ui.allocate_painter(
                                egui::vec2(800.0, 600.0),
                                egui::Sense::click_and_drag(),
                            );
                            let mid = response.rect.center();
                            let screen = |x: f32, z: f32| mid + egui::vec2(x, -z);
                            planner.pointer(ctx, &response, &root, mid, [0.0, 0.0], 1.0, &screen);
                        });
                },
            );
        }
    }

    fn click_frames(
        pos: egui::Pos2,
        modifiers: egui::Modifiers,
    ) -> Vec<(Vec<egui::Event>, egui::Modifiers)> {
        vec![
            (vec![egui::Event::PointerMoved(pos)], modifiers),
            (
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers,
                }],
                modifiers,
            ),
            (
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                }],
                modifiers,
            ),
        ]
    }

    #[test]
    fn shift_click_toggles_plain_click_collapses_empty_clears_red_x_removes_all() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [-100.0, 0.0], 0.0, -10.0),
                placement_at("B", [100.0, 0.0], 0.0, -20.0),
            ],
            ..Default::default()
        };
        let a = egui::pos2(300.0, 300.0);
        let b = egui::pos2(500.0, 300.0);
        let empty = egui::pos2(400.0, 100.0);
        pointer_frames(&mut planner, click_frames(a, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [0].into());
        pointer_frames(&mut planner, click_frames(b, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [0, 1].into());
        pointer_frames(&mut planner, click_frames(a, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [1].into());
        pointer_frames(&mut planner, click_frames(a, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [0, 1].into());
        // Clicking a rotate handle does not collapse the
        // selection. A's handle is above its box top edge.
        pointer_frames(
            &mut planner,
            click_frames(egui::pos2(300.0, 269.0), egui::Modifiers::NONE),
        );
        assert_eq!(planner.selected, [0, 1].into());
        // Plain click selects just that plan.
        pointer_frames(&mut planner, click_frames(b, egui::Modifiers::NONE));
        assert_eq!(planner.selected, [1].into());
        pointer_frames(&mut planner, click_frames(a, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [0, 1].into());
        // Shift+empty keeps the selection, plain empty clears.
        pointer_frames(&mut planner, click_frames(empty, egui::Modifiers::SHIFT));
        assert_eq!(planner.selected, [0, 1].into());
        pointer_frames(&mut planner, click_frames(empty, egui::Modifiers::NONE));
        assert!(planner.selected.is_empty());
        // Any selected plan's red X removes the whole
        // selection. A's X sits outside its box top-right.
        planner.selected = [0, 1].into();
        pointer_frames(
            &mut planner,
            click_frames(egui::pos2(322.0, 278.0), egui::Modifiers::NONE),
        );
        assert!(planner.placements.is_empty());
        assert!(planner.selected.is_empty());
    }

    #[test]
    fn dragging_selected_plan_moves_whole_selection() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [-100.0, 0.0], 0.0, -10.0),
                placement_at("B", [100.0, 0.0], 0.0, -20.0),
                placement_at("C", [0.0, -150.0], 0.0, -30.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        let drag = |from: egui::Pos2, to: egui::Pos2| {
            let mid = from + (to - from) * 0.5;
            vec![
                (vec![egui::Event::PointerMoved(from)], egui::Modifiers::NONE),
                (
                    vec![egui::Event::PointerButton {
                        pos: from,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    egui::Modifiers::NONE,
                ),
                (vec![egui::Event::PointerMoved(mid)], egui::Modifiers::NONE),
                (vec![egui::Event::PointerMoved(to)], egui::Modifiers::NONE),
                (
                    vec![egui::Event::PointerButton {
                        pos: to,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    egui::Modifiers::NONE,
                ),
            ]
        };
        pointer_frames(
            &mut planner,
            drag(egui::pos2(300.0, 300.0), egui::pos2(340.0, 280.0)),
        );
        // Both selected plans moved by the same amount, the
        // unselected plan and the selection are unchanged.
        assert_eq!(planner.selected, [0, 1].into());
        let delta_a = [
            planner.placements[0].position[0] + 100.0,
            planner.placements[0].position[1],
        ];
        assert!(delta_a[0] > 0.0 && delta_a[1] > 0.0, "{delta_a:?}");
        assert_eq!(
            planner.placements[1].position,
            [100.0 + delta_a[0], delta_a[1]]
        );
        assert_eq!(planner.placements[2].position, [0.0, -150.0]);
        // Dragging an unselected plan selects just it.
        let before = planner.placements[0].position;
        pointer_frames(
            &mut planner,
            drag(egui::pos2(400.0, 450.0), egui::pos2(440.0, 430.0)),
        );
        assert_eq!(planner.selected, [2].into());
        assert_eq!(planner.placements[0].position, before);
        assert_ne!(planner.placements[2].position, [0.0, -150.0]);
    }

    #[test]
    fn rotate_arrows_orbit_whole_selection_around_its_centre() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 10.0, -10.0),
                placement_at("B", [100.0, 0.0], 40.0, -20.0),
                placement_at("C", [200.0, 0.0], 70.0, -30.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        let close = |actual: [f32; 2], expected: [f32; 2]| {
            assert!(
                (actual[0] - expected[0]).abs() < 0.01 && (actual[1] - expected[1]).abs() < 0.01,
                "{actual:?} != {expected:?}"
            );
        };
        // One degree around the centre [50, 0]: positions
        // orbit, rotations and their difference are kept, the
        // unselected plan does not move.
        press(&mut planner, egui::Key::ArrowRight, egui::Modifiers::NONE);
        let (sin, cos) = 1.0_f32.to_radians().sin_cos();
        close(
            planner.placements[0].position,
            [50.0 - 50.0 * cos, -50.0 * sin],
        );
        close(
            planner.placements[1].position,
            [50.0 + 50.0 * cos, 50.0 * sin],
        );
        assert_eq!(planner.placements[0].rotation_deg, 11.0);
        assert_eq!(planner.placements[1].rotation_deg, 41.0);
        assert_eq!(planner.placements[2].position, [200.0, 0.0]);
        assert_eq!(planner.placements[2].rotation_deg, 70.0);
        // Shift snaps the first selected plan to 15 degrees
        // and orbits the group by the same 4 degrees.
        press(&mut planner, egui::Key::ArrowRight, egui::Modifiers::SHIFT);
        let (sin, cos) = 5.0_f32.to_radians().sin_cos();
        close(
            planner.placements[0].position,
            [50.0 - 50.0 * cos, -50.0 * sin],
        );
        close(
            planner.placements[1].position,
            [50.0 + 50.0 * cos, 50.0 * sin],
        );
        assert_eq!(planner.placements[0].rotation_deg, 15.0);
        assert_eq!(planner.placements[1].rotation_deg, 45.0);
        // A single selected plan rotates in place.
        planner.select_only(2);
        press(&mut planner, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!(planner.placements[2].position, [200.0, 0.0]);
        assert_eq!(planner.placements[2].rotation_deg, 69.0);
    }

    #[test]
    fn rotate_handle_drag_rotates_whole_selection() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 10.0, -10.0),
                placement_at("B", [100.0, 0.0], 40.0, -20.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        // Press north of the centre [50, 0], drag to 45
        // degrees further around it.
        let drag = planner.begin_rotate(0, [50.0, 50.0]);
        planner.apply_rotate_drag(&drag, [0.0, 50.0], false);
        let offset = 50.0 / 2.0_f32.sqrt();
        for (placement, expected, rotation) in [
            (&planner.placements[0], [50.0 - offset, -offset], 55.0),
            (&planner.placements[1], [50.0 + offset, offset], 85.0),
        ] {
            assert!(
                (placement.position[0] - expected[0]).abs() < 0.01
                    && (placement.position[1] - expected[1]).abs() < 0.01,
                "{:?} != {expected:?}",
                placement.position
            );
            assert!((placement.rotation_deg - rotation).abs() < 0.01);
        }
        // Shift snaps the grabbed plan to 15 degrees: a 3
        // degree sweep from 10 degrees rotates the group 5.
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [0.0, 0.0], 10.0, -10.0),
                placement_at("B", [100.0, 0.0], 40.0, -20.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        let drag = planner.begin_rotate(0, [50.0, 50.0]);
        let (sin, cos) = 93.0_f32.to_radians().sin_cos();
        planner.apply_rotate_drag(&drag, [50.0 + 50.0 * cos, 50.0 * sin], true);
        assert_eq!(planner.placements[0].rotation_deg, 15.0);
        assert_eq!(planner.placements[1].rotation_deg, 45.0);
        let (sin, cos) = 5.0_f32.to_radians().sin_cos();
        assert!((planner.placements[0].position[0] - (50.0 - 50.0 * cos)).abs() < 0.01);
        assert!((planner.placements[0].position[1] + 50.0 * sin).abs() < 0.01);
    }

    #[test]
    fn dragging_rotate_handle_rotates_whole_selection_on_map() {
        let mut planner = MapPlanner {
            placements: vec![
                placement_at("A", [-100.0, 0.0], 0.0, -10.0),
                placement_at("B", [100.0, 0.0], 0.0, -20.0),
            ],
            selected: [0, 1].into(),
            ..Default::default()
        };
        // Press A's rotate handle at screen (300, 269), world
        // [-100, 31], and drag to world [-31, -100]: exactly
        // 90 degrees around the selection centre [0, 0].
        let frames = vec![
            (
                vec![egui::Event::PointerMoved(egui::pos2(300.0, 269.0))],
                egui::Modifiers::NONE,
            ),
            (
                vec![egui::Event::PointerButton {
                    pos: egui::pos2(300.0, 269.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                egui::Modifiers::NONE,
            ),
            (
                vec![egui::Event::PointerMoved(egui::pos2(305.0, 275.0))],
                egui::Modifiers::NONE,
            ),
            (
                vec![egui::Event::PointerMoved(egui::pos2(369.0, 400.0))],
                egui::Modifiers::NONE,
            ),
            (
                vec![egui::Event::PointerButton {
                    pos: egui::pos2(369.0, 400.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                egui::Modifiers::NONE,
            ),
        ];
        pointer_frames(&mut planner, frames);
        assert_eq!(planner.selected, [0, 1].into());
        for (placement, expected) in [
            (&planner.placements[0], [0.0, -100.0]),
            (&planner.placements[1], [0.0, 100.0]),
        ] {
            assert!(
                (placement.position[0] - expected[0]).abs() < 0.1
                    && (placement.position[1] - expected[1]).abs() < 0.1,
                "{:?} != {expected:?}",
                placement.position
            );
            assert!(
                (placement.rotation_deg - 90.0).abs() < 0.1,
                "{}",
                placement.rotation_deg
            );
        }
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
        assert_eq!(planner.selected, [1].into());
        assert_eq!(planner.placements[0].name, "Home");
        assert_eq!(planner.placements[0].position, [100.0, 200.0]);
        assert_eq!(planner.placements[0].depth, -42.0);
        assert_eq!(planner.placements[0].placements[0].position[0], 10.0);
        assert_eq!(planner.placements[0].attachments.len(), 1);
        assert_eq!(planner.placements[1].position, [-50.0, 60.0]);
    }
}
