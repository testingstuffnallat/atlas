//! Shared top-down base floorplan.
//!
//! Shapes are imported per piece and per owner variant (see
//! `tools/extract_base_planner.py`); this module only composes the
//! pieces in one base, derives its levels and joins that actually
//! exist in that base. Hatches draw their actual exterior variant,
//! bulkheads and ladders their actual interior shapes under Show
//! Interior. There are no door markers.

use crate::base_planner_rules::{
    Attachment, CELL_SIZE, FLOORPLAN_VERSION, Floorplan, FloorplanClass, FreePlacement, Piece,
    PieceLookup, Placement, attachment_transform, find_piece, ladder_render_transform,
    normalize_quaternion, occupied_cells, partition_visual, placement_render_yaw, ring_area,
    rotate, rotate_quaternion, sanitize_floorplan, sanitize_ring, world,
};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, Color32, Pos2, Rect};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloorplanState {
    /// Selected level by value; `None` is Overall. Storing the value
    /// (not an index) keeps the selection stable when editing or
    /// toggling Show Interior inserts/removes a level.
    pub selected_level: Option<i32>,
    /// Session-only experiment toggle; each surface owns its state
    /// and it is never persisted.
    pub show_interior: bool,
    /// Expanded to fill the caller's viewport (Base Planner floating
    /// preview only; other surfaces never set it).
    pub expanded: bool,
    /// Session-only join-geometry debug toggles, shown only in the
    /// expanded Base Planner floor plan while the Settings → Debug
    /// gate is on. Bridges and vertical diamonds default off
    /// everywhere; collars default on. The debug row can turn
    /// bridges/diamonds on for testing in the expanded planner.
    pub show_join_bridges: bool,
    pub show_join_collars: bool,
    pub show_vertical_diamonds: bool,
    /// Pan offset in points from the fitted centre, expanded only.
    pub pan: [f32; 2],
    /// Zoom multiplier over the fitted scale, expanded only.
    pub zoom: f32,
}

impl Default for FloorplanState {
    fn default() -> Self {
        Self {
            selected_level: None,
            show_interior: false,
            expanded: false,
            show_join_bridges: false,
            show_join_collars: true,
            show_vertical_diamonds: false,
            pan: [0.0, 0.0],
            zoom: 1.0,
        }
    }
}

impl FloorplanState {
    /// Toggle expanded, refitting pan/zoom so the plan fills the
    /// new viewport instead of keeping the old offset.
    pub fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
        self.pan = [0.0, 0.0];
        self.zoom = 1.0;
    }

    /// Join geometry drawn for this state while the debug toggles
    /// are visible.
    pub(crate) fn join_visibility(&self) -> JoinVisibility {
        JoinVisibility {
            bridges: self.show_join_bridges,
            collars: self.show_join_collars,
            vertical_diamonds: self.show_vertical_diamonds,
        }
    }

    /// Back to normal rendering. Called when the Settings → Debug
    /// gate turns off, so hidden toggles never keep bridges or
    /// diamonds showing, or collars missing.
    pub fn reset_join_debug_toggles(&mut self) {
        self.show_join_bridges = false;
        self.show_join_collars = true;
        self.show_vertical_diamonds = false;
    }
}

/// Which drawn join geometry the shared builder paints. Every
/// surface except the expanded Base Planner floor plan with the
/// debug gate on uses `NORMAL`: bridges and vertical diamonds
/// off, authored collars on. `ALL` exists only for debug testing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JoinVisibility {
    pub(crate) bridges: bool,
    pub(crate) collars: bool,
    pub(crate) vertical_diamonds: bool,
}

impl JoinVisibility {
    pub(crate) const NORMAL: Self = Self {
        bridges: false,
        collars: true,
        vertical_diamonds: false,
    };
    #[cfg(test)]
    pub(crate) const ALL: Self = Self {
        bridges: true,
        collars: true,
        vertical_diamonds: true,
    };
}

pub(crate) type PolygonWithHoles = (Vec<[f32; 2]>, Vec<Vec<[f32; 2]>>);
pub(crate) type Polygons = Vec<PolygonWithHoles>;

#[derive(Clone, Debug)]
pub(crate) struct ConnectionShape {
    pub(crate) position: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) polygons: Polygons,
}

/// Catalogue identity threaded to Inspect: category path, icon
/// path, integrity contribution and the raw imported power
/// record. Empty/zero/null when the catalogue has no piece.
#[derive(Clone, Debug, Default)]
pub(crate) struct PieceIdentity {
    pub(crate) category: Vec<String>,
    pub(crate) icon: String,
    pub(crate) integrity: f32,
    pub(crate) power: serde_json::Value,
}

fn identity_of(piece: Option<&Piece>) -> PieceIdentity {
    piece.map_or_else(PieceIdentity::default, |piece| PieceIdentity {
        category: piece.category.clone(),
        icon: piece.icon.clone(),
        integrity: piece.integrity,
        power: piece.power.clone(),
    })
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) tech: String,
    pub(crate) cell_type: String,
    pub(crate) class: FloorplanClass,
    /// Hatch silhouettes are structural teal, not exterior gold.
    pub(crate) hatch: bool,
    pub(crate) unknown: bool,
    pub(crate) missing_shape: bool,
    pub(crate) placement_id: Option<u64>,
    /// Attachment id for face/module pieces; merged partition
    /// assemblies carry none (several attachments, one entry).
    pub(crate) attachment_id: Option<u64>,
    pub(crate) identity: PieceIdentity,
    pub(crate) base_id: u64,
    pub(crate) position: [f32; 3],
    pub(crate) levels: BTreeSet<i32>,
    pub(crate) polygons: Polygons,
    pub(crate) ports: Vec<([f32; 3], [f32; 3])>,
    pub(crate) walls: Vec<([f32; 3], [f32; 3])>,
    pub(crate) cells: BTreeSet<[i32; 3]>,
    pub(crate) connection_shapes: Vec<ConnectionShape>,
}
impl Entry {
    pub(crate) fn interior(&self) -> bool {
        self.class == FloorplanClass::Interior
    }
    pub(crate) fn exterior(&self) -> bool {
        self.class == FloorplanClass::Exterior
    }
    /// Draw layer within one level: structure, joins, exterior
    /// (including hatch above its parent), then interior pieces
    /// (bulkhead above the connection bridge).
    pub(crate) fn layer(&self) -> u8 {
        match self.class {
            FloorplanClass::Structural => 0,
            FloorplanClass::Exterior => 2,
            FloorplanClass::Interior => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum JoinSource {
    Cell,
    Wall,
    Exact,
}

#[derive(Clone, Debug)]
pub(crate) struct Join {
    /// Stable route identity: only duplicates of the same route
    /// merge, never merely nearby routes.
    pub(crate) key: String,
    pub(crate) position: [f32; 3],
    pub(crate) normal: [f32; 3],
    pub(crate) levels: BTreeSet<i32>,
    pub(crate) vertical: bool,
    /// Bridge width in world metres, from the narrower silhouette
    /// opening at the socket.
    pub(crate) width: f32,
    pub(crate) endpoints: Option<[[f32; 2]; 2]>,
    /// Authored connection-collar silhouette when imported.
    pub(crate) collar: Polygons,
    pub(crate) entries: Option<(usize, usize)>,
    pub(crate) source: JoinSource,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Composed {
    pub(crate) entries: Vec<Entry>,
    pub(crate) joins: Vec<Join>,
    pub(crate) levels: Vec<i32>,
    pub(crate) needs_reimport: bool,
    /// Placements/attachments omitted by the safety cap or missing
    /// parents; counted and shown as a badge, never silently dropped.
    pub(crate) omitted: usize,
}

fn level_of_y(y: f32) -> i32 {
    (y / CELL_SIZE[1]).round() as i32
}

fn entry_levels(piece: Option<&Piece>, placement: &Placement) -> BTreeSet<i32> {
    if let Some(piece) = piece
        && !piece.grid_cells.is_empty()
    {
        let base = level_of_y(placement.position[1]);
        return piece.grid_cells.iter().map(|cell| base + cell[1]).collect();
    }
    let center_y = piece.map_or(placement.position[1], |piece| {
        let bounds = if piece.floorplan.polygons.is_empty() {
            [piece.bounds[1], piece.bounds[4]]
        } else {
            piece.floorplan.y_bounds
        };
        placement.position[1] + (bounds[0] + bounds[1]) * 0.5
    });
    BTreeSet::from([level_of_y(center_y)])
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3)
        .map(|axis| (a[axis] - b[axis]).powi(2))
        .sum::<f32>()
        .sqrt()
}

fn dedup_connectors(
    piece: &Piece,
    placement: &Placement,
    walls: bool,
) -> Vec<([f32; 3], [f32; 3])> {
    let mut out: Vec<([f32; 3], [f32; 3])> = Vec::new();
    // Current connectors are authoritative; copied floorplan ports
    // are never unioned in, so a stale port cannot create a join.
    let sources = if walls {
        piece.walls.iter().collect::<Vec<_>>()
    } else {
        piece.connectors.iter().collect::<Vec<_>>()
    };
    for connector in sources {
        if connector.kind != "connection" {
            continue;
        }
        let position = world(connector.position, placement);
        let normal = rotate(connector.normal.map(|value| value as f32), placement.yaw);
        if !out.iter().any(|(existing_position, existing_normal)| {
            distance(position, *existing_position) < 0.01
                && (0..3).all(|axis| (normal[axis] - existing_normal[axis]).abs() < 0.01)
        }) {
            out.push((position, normal));
        }
    }
    out
}

fn join_axis(normal: [f32; 3]) -> usize {
    (0..3)
        .max_by(|a, b| normal[*a].abs().total_cmp(&normal[*b].abs()))
        .unwrap_or(0)
}

fn same_base(a: &Entry, b: &Entry) -> bool {
    a.base_id == 0 || b.base_id == 0 || a.base_id == b.base_id
}

fn route_key(
    entries: &[Entry],
    a: usize,
    b: usize,
    position: [f32; 3],
    vertical: bool,
    levels: &BTreeSet<i32>,
) -> String {
    let mut ids = [
        entries[a].placement_id.unwrap_or(a as u64),
        entries[b].placement_id.unwrap_or(b as u64),
    ];
    ids.sort_unstable();
    if vertical {
        format!(
            "v:{}:{}:{}:{}:{}:{}",
            ids[0],
            ids[1],
            (position[0] * 2.0).round() as i64,
            (position[2] * 2.0).round() as i64,
            levels.iter().next().copied().unwrap_or(0),
            levels.iter().next_back().copied().unwrap_or(0)
        )
    } else {
        format!(
            "h:{}:{}:{}:{}:{}",
            ids[0],
            ids[1],
            (position[0] * 2.0).round() as i64,
            (position[1] * 2.0).round() as i64,
            (position[2] * 2.0).round() as i64
        )
    }
}

/// Merge collar silhouettes, dropping exact duplicates only:
/// distinct openings keep their own collars.
fn merge_collars(into: &mut Polygons, from: Polygons) {
    for polygon in from {
        if !into.contains(&polygon) {
            into.push(polygon);
        }
    }
}

fn add_join(joins: &mut Vec<Join>, mut join: Join) {
    if let Some(existing) = joins.iter_mut().find(|existing| existing.key == join.key) {
        let levels = existing.levels.union(&join.levels).copied().collect();
        if join.source > existing.source {
            merge_collars(&mut join.collar, std::mem::take(&mut existing.collar));
            *existing = join;
        } else {
            if existing.endpoints.is_none() {
                existing.endpoints = join.endpoints;
            }
            merge_collars(&mut existing.collar, join.collar);
            if existing.entries.is_none() {
                existing.entries = join.entries;
            }
        }
        existing.levels = levels;
        return;
    }
    joins.push(join);
}

fn has_join(joins: &[Join], a: usize, b: usize, axis: usize, position: [f32; 3]) -> bool {
    joins.iter().any(|join| {
        !join.vertical
            && join_axis(join.normal) == axis
            && join
                .entries
                .is_some_and(|entries| entries == (a, b) || entries == (b, a))
            && (0..3)
                .filter(|dimension| *dimension != axis)
                .map(|dimension| (join.position[dimension] - position[dimension]).powi(2))
                .sum::<f32>()
                .sqrt()
                < 0.4
            && (join.position[axis] - position[axis]).abs() < 3.0
    })
}

/// A wall can support a fallback join only when that face is also a
/// connection face: a same-facing socket at the same lateral position.
/// Returns every supporting port with a quality score (lower is a
/// closer socket), so callers can rank all candidates globally
/// before consuming any port.
fn wall_connection_ports(
    entry: &Entry,
    wall_position: [f32; 3],
    wall_normal: [f32; 3],
) -> Vec<(usize, f32)> {
    let axis = join_axis(wall_normal);
    let mut ports: Vec<(usize, f32)> = entry
        .ports
        .iter()
        .enumerate()
        .filter_map(|(index, (position, normal))| {
            let lateral = (0..3)
                .filter(|dimension| *dimension != axis)
                .map(|dimension| (position[dimension] - wall_position[dimension]).powi(2))
                .sum::<f32>()
                .sqrt();
            let axial = (position[axis] - wall_position[axis]).abs();
            ((0..3).all(|dimension| (normal[dimension] - wall_normal[dimension]).abs() < 0.01)
                && (position[1] - wall_position[1]).abs() < 0.4
                && lateral < 0.4
                && axial <= 3.0)
                .then_some((index, lateral + axial * 0.01))
        })
        .collect();
    ports.sort_by(|a, b| a.1.total_cmp(&b.1));
    ports
}

fn entries_adjacent_along_axis(
    a: &Entry,
    b: &Entry,
    axis: usize,
    sign: i32,
    position: [f32; 3],
) -> bool {
    a.cells.iter().any(|cell| {
        let mut neighbour = *cell;
        neighbour[axis] += sign;
        if !b.cells.contains(&neighbour) {
            return false;
        }
        let mut face = [0.0; 3];
        for dimension in 0..3 {
            face[dimension] = cell[dimension] as f32 * CELL_SIZE[dimension];
        }
        face[axis] += sign as f32 * CELL_SIZE[axis] * 0.5;
        (face[1] - position[1]).abs() < 0.4
            && (0..3)
                .filter(|dimension| *dimension != axis && *dimension != 1)
                .all(|dimension| (face[dimension] - position[dimension]).abs() <= 2.6)
    })
}

/// Diagonal cell adjacency for a multipurpose room's diagonal
/// face: the corridor sits in the corner-neighbour cell, so no
/// face-adjacent cell pair exists. The room's diagonal walls carry
/// no connector (the game spawns the implicit corridor segment),
/// so this adjacency plus the corridor's own socket is the
/// evidence for that join.
fn entries_diagonally_adjacent(a: &Entry, b: &Entry, axis: usize, sign: i32) -> bool {
    let lateral = if axis == 0 { 2 } else { 0 };
    a.cells.iter().any(|cell| {
        [-1i32, 1].iter().any(|offset| {
            let mut neighbour = *cell;
            neighbour[axis] += sign;
            neighbour[lateral] += offset;
            b.cells.contains(&neighbour)
        })
    })
}

/// Connector evidence facing across one shared cell face. Touching
/// cells alone never prove an opening. Returns every facing port
/// with a quality score (lower is closer to the face centre), so
/// callers rank all candidates globally before consuming any port.
fn facing_ports(entry: &Entry, axis: usize, sign: i32, face: [f32; 3]) -> Vec<(usize, f32)> {
    let mut ports: Vec<(usize, f32)> = entry
        .ports
        .iter()
        .enumerate()
        .filter_map(|(index, (position, normal))| {
            let lateral = (0..3)
                .filter(|dimension| *dimension != axis && *dimension != 1)
                .map(|dimension| (position[dimension] - face[dimension]).abs())
                .fold(0.0f32, f32::max);
            let axial = (position[axis] - face[axis]).abs();
            ((normal[axis] - sign as f32).abs() < 0.01
                && (0..3)
                    .filter(|dimension| *dimension != axis)
                    .all(|dimension| normal[dimension].abs() < 0.01)
                && (position[1] - face[1]).abs() < 0.4
                && lateral <= 2.6
                && axial <= 3.0)
                .then_some((index, lateral + axial * 0.01))
        })
        .collect();
    ports.sort_by(|a, b| a.1.total_cmp(&b.1));
    ports
}

fn segment_intersection_t(
    origin: [f32; 2],
    direction: [f32; 2],
    a: [f32; 2],
    b: [f32; 2],
) -> Option<f32> {
    let edge = [b[0] - a[0], b[1] - a[1]];
    let denominator = direction[0] * edge[1] - direction[1] * edge[0];
    if denominator.abs() < 1e-9 {
        return None;
    }
    let delta = [a[0] - origin[0], a[1] - origin[1]];
    let t = (delta[0] * edge[1] - delta[1] * edge[0]) / denominator;
    let u = (delta[0] * direction[1] - delta[1] * direction[0]) / denominator;
    (t > 0.01 && (0.0..=1.0).contains(&u)).then_some(t)
}

fn point_on_segment(point: [f32; 2], a: [f32; 2], b: [f32; 2]) -> bool {
    let edge = [b[0] - a[0], b[1] - a[1]];
    let length2 = edge[0] * edge[0] + edge[1] * edge[1];
    if length2 <= f32::EPSILON {
        return (point[0] - a[0]).hypot(point[1] - a[1]) < 0.001;
    }
    let fraction = ((point[0] - a[0]) * edge[0] + (point[1] - a[1]) * edge[1]) / length2;
    if !(0.0..=1.0).contains(&fraction) {
        return false;
    }
    let closest = [a[0] + edge[0] * fraction, a[1] + edge[1] * fraction];
    (point[0] - closest[0]).hypot(point[1] - closest[1]) < 0.001
}

fn point_in_ring(point: [f32; 2], ring: &[[f32; 2]]) -> bool {
    if ring
        .iter()
        .zip(ring.iter().cycle().skip(1))
        .any(|(a, b)| point_on_segment(point, *a, *b))
    {
        return true;
    }
    let mut inside = false;
    for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a[1] > point[1]) != (b[1] > point[1]) {
            let x = a[0] + (point[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if point[0] < x {
                inside = !inside;
            }
        }
    }
    inside
}

fn point_in_entry(entry: &Entry, point: [f32; 2]) -> bool {
    entry.polygons.iter().any(|(exterior, holes)| {
        point_in_ring(point, exterior)
            && !holes.iter().any(|hole| {
                point_in_ring(point, hole)
                    && !hole
                        .iter()
                        .zip(hole.iter().cycle().skip(1))
                        .any(|(a, b)| point_on_segment(point, *a, *b))
            })
    })
}

fn silhouette_boundary_distance(
    entry: &Entry,
    origin: [f32; 2],
    direction: [f32; 2],
) -> Option<f32> {
    // Adjacent corridor caps overlap, so a socket midpoint is often
    // already inside both silhouettes. Its boundary distance is then
    // zero; raycasting would find the far exit boundary and draw
    // through the whole compartment.
    if point_in_entry(entry, origin) {
        return Some(0.0);
    }
    let mut nearest: Option<f32> = None;
    for (exterior, holes) in &entry.polygons {
        for ring in std::iter::once(exterior).chain(holes.iter()) {
            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                if let Some(t) = segment_intersection_t(origin, direction, *a, *b)
                    && nearest.is_none_or(|current| t < current)
                {
                    nearest = Some(t);
                }
            }
        }
    }
    nearest
}

fn neck_endpoint(entry: &Entry, origin: [f32; 2], direction: [f32; 2]) -> [f32; 2] {
    // Span the actual gap silhouette-to-silhouette, extending
    // 0.15 m into each side so antialiasing cannot leave a visible
    // seam. The endpoint always lands inside (or on) the
    // silhouette: a thin shape stops at its mid-depth instead of
    // poking through, and a socket ray that misses the silhouette
    // (diagonal room face, offset opening) angles to the nearest
    // boundary point and steps 0.15 m inward from there.
    if point_in_entry(entry, origin) {
        let inside = [
            origin[0] + direction[0] * 0.15,
            origin[1] + direction[1] * 0.15,
        ];
        return if point_in_entry(entry, inside) {
            inside
        } else {
            origin
        };
    }
    if let Some(distance) = silhouette_boundary_distance(entry, origin, direction) {
        // First entry interval along the ray, so a thin silhouette
        // is not overshot.
        let mut crossings: Vec<f32> = Vec::new();
        for (exterior, holes) in &entry.polygons {
            for ring in std::iter::once(exterior).chain(holes.iter()) {
                for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                    if let Some(t) = segment_intersection_t(origin, direction, *a, *b) {
                        crossings.push(t);
                    }
                }
            }
        }
        crossings.sort_by(f32::total_cmp);
        crossings.dedup_by(|a, b| (*a - *b).abs() < 0.001);
        let exit = crossings
            .iter()
            .copied()
            .find(|t| *t > distance + 0.001)
            .unwrap_or(distance + 0.3);
        let depth = (distance + 0.15).min((distance + exit) * 0.5);
        return [
            origin[0] + direction[0] * depth,
            origin[1] + direction[1] * depth,
        ];
    }
    // Ray misses: nearest boundary point, stepped inward.
    let mut nearest: Option<([f32; 2], [f32; 2], f32)> = None;
    for (exterior, holes) in &entry.polygons {
        let centroid = [
            exterior.iter().map(|point| point[0]).sum::<f32>() / exterior.len().max(1) as f32,
            exterior.iter().map(|point| point[1]).sum::<f32>() / exterior.len().max(1) as f32,
        ];
        for ring in std::iter::once(exterior).chain(holes.iter()) {
            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let edge = [b[0] - a[0], b[1] - a[1]];
                let length2 = edge[0] * edge[0] + edge[1] * edge[1];
                let fraction = if length2 <= f32::EPSILON {
                    0.0
                } else {
                    (((origin[0] - a[0]) * edge[0] + (origin[1] - a[1]) * edge[1]) / length2)
                        .clamp(0.0, 1.0)
                };
                let point = [a[0] + edge[0] * fraction, a[1] + edge[1] * fraction];
                let gap = (point[0] - origin[0]).hypot(point[1] - origin[1]);
                if nearest.is_none_or(|(_, _, current)| gap < current) {
                    nearest = Some((point, centroid, gap));
                }
            }
        }
    }
    match nearest {
        Some((point, centroid, _)) => {
            let inward = [centroid[0] - point[0], centroid[1] - point[1]];
            let length = inward[0].hypot(inward[1]);
            if length < 0.01 {
                return point;
            }
            let inside = [
                point[0] + inward[0] / length * 0.15,
                point[1] + inward[1] / length * 0.15,
            ];
            if point_in_entry(entry, inside) {
                inside
            } else {
                point
            }
        }
        // No silhouette at all: bounded overlap at the socket.
        None => [
            origin[0] + direction[0] * 0.15,
            origin[1] + direction[1] * 0.15,
        ],
    }
}

/// Width of one silhouette's opening at a socket, measured as the
/// cross-section just inside that silhouette on the socket axis.
/// Sampling inside avoids measuring a tangent wall edge, while the
/// interval containing the socket axis avoids counting a separate
/// arm or island elsewhere on the same scanline.
fn opening_width(
    entry: &Entry,
    origin: [f32; 2],
    direction: [f32; 2],
    normal: [f32; 2],
) -> Option<f32> {
    let sample_distance =
        silhouette_boundary_distance(entry, origin, direction).unwrap_or(0.0) + 0.2;
    let sample = [
        origin[0] + direction[0] * sample_distance,
        origin[1] + direction[1] * sample_distance,
    ];
    let lateral = [-normal[1], normal[0]];
    let mut crossings = Vec::new();
    for (exterior, holes) in &entry.polygons {
        for ring in std::iter::once(exterior).chain(holes.iter()) {
            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let a_distance = (a[0] - sample[0]) * normal[0] + (a[1] - sample[1]) * normal[1];
                let b_distance = (b[0] - sample[0]) * normal[0] + (b[1] - sample[1]) * normal[1];
                if (a_distance <= 0.0 && b_distance > 0.0)
                    || (b_distance <= 0.0 && a_distance > 0.0)
                {
                    let fraction = a_distance / (a_distance - b_distance);
                    let point = [
                        a[0] + (b[0] - a[0]) * fraction,
                        a[1] + (b[1] - a[1]) * fraction,
                    ];
                    crossings.push(
                        (point[0] - origin[0]) * lateral[0] + (point[1] - origin[1]) * lateral[1],
                    );
                }
            }
        }
    }
    crossings.sort_by(f32::total_cmp);
    crossings.dedup_by(|a, b| (*a - *b).abs() < 0.001);
    crossings
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| (pair[0], pair[1]))
        .filter(|(start, end)| end - start > 0.01)
        .min_by(|a, b| {
            let distance_to_socket = |(start, end): &(f32, f32)| {
                if *start <= 0.0 && 0.0 <= *end {
                    0.0
                } else {
                    start.abs().min(end.abs())
                }
            };
            distance_to_socket(a).total_cmp(&distance_to_socket(b))
        })
        .map(|(start, end)| end - start)
}

fn neck_geometry(
    entries: &[Entry],
    a: usize,
    b: usize,
    midpoint: [f32; 3],
    normal: [f32; 3],
) -> Option<([[f32; 2]; 2], f32)> {
    if normal[1].abs() > 0.5 {
        return None;
    }
    let origin = [midpoint[0], midpoint[2]];
    let direction = [normal[0], normal[2]];
    let length = direction[0].hypot(direction[1]);
    if length < 0.01 {
        return None;
    }
    let direction = [direction[0] / length, direction[1] / length];
    let endpoints = [
        neck_endpoint(&entries[a], origin, [-direction[0], -direction[1]]),
        neck_endpoint(&entries[b], origin, direction),
    ];
    let width = [
        opening_width(
            &entries[a],
            origin,
            [-direction[0], -direction[1]],
            direction,
        ),
        opening_width(&entries[b], origin, direction, direction),
    ]
    .into_iter()
    .flatten()
    .reduce(f32::min)
    .unwrap_or(2.0)
    .clamp(1.6, 3.6);
    Some((endpoints, width))
}

fn clip_ring_to_half_plane(
    ring: &[[f32; 2]],
    origin: [f32; 2],
    normal: [f32; 2],
    keep_positive: bool,
) -> Vec<[f32; 2]> {
    let signed = |point: [f32; 2]| {
        let value = (point[0] - origin[0]) * normal[0] + (point[1] - origin[1]) * normal[1];
        if keep_positive { value } else { -value }
    };
    let mut output = Vec::new();
    for (current, next) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        let (current, next) = (*current, *next);
        let current_distance = signed(current);
        let next_distance = signed(next);
        if current_distance >= -0.001 {
            output.push(current);
        }
        if (current_distance >= -0.001) != (next_distance >= -0.001) {
            let span = next_distance - current_distance;
            if span.abs() > f32::EPSILON {
                let fraction = (0.0 - current_distance) / span;
                output.push([
                    current[0] + (next[0] - current[0]) * fraction,
                    current[1] + (next[1] - current[1]) * fraction,
                ]);
            }
        }
    }
    sanitize_ring(&output)
}

/// Connected corridor silhouettes include their closed end caps,
/// which overlap the neighbouring piece. Clip each connected
/// corridor at its socket plane, as the 3D model removes that cap.
/// Room and Observatory collars are not corridor caps and stay.
fn clip_connected_corridor_caps(entries: &mut [Entry], joins: &[Join]) {
    for join in joins {
        if join.vertical {
            continue;
        }
        let Some((a, b)) = join.entries else {
            continue;
        };
        if a == b {
            continue;
        }
        let origin = [join.position[0], join.position[2]];
        let normal = [join.normal[0], join.normal[2]];
        let length = normal[0].hypot(normal[1]);
        if length < 0.01 {
            continue;
        }
        let normal = [normal[0] / length, normal[1] / length];
        for (index, keep_positive) in [(a, false), (b, true)] {
            let Some(entry) = entries.get_mut(index) else {
                continue;
            };
            if entry.cell_type != "Corridor" {
                continue;
            }
            entry.polygons = entry
                .polygons
                .iter()
                .filter_map(|(exterior, holes)| {
                    let exterior = clip_ring_to_half_plane(exterior, origin, normal, keep_positive);
                    if exterior.len() < 3 || ring_area(&exterior) <= 0.01 {
                        return None;
                    }
                    let holes = holes
                        .iter()
                        .map(|hole| clip_ring_to_half_plane(hole, origin, normal, keep_positive))
                        .filter(|hole| hole.len() >= 3 && ring_area(hole) > 0.01)
                        .collect();
                    Some((exterior, holes))
                })
                .collect();
        }
    }
}

fn transformed_floorplan(record: &Floorplan, position: [f32; 3], yaw_degrees: f32) -> Polygons {
    let mut floorplan = record.clone();
    sanitize_floorplan(&mut floorplan);
    if !floorplan.is_valid() {
        return Vec::new();
    }
    let angle = yaw_degrees.to_radians();
    let (sin, cos) = angle.sin_cos();
    floorplan
        .polygons
        .iter()
        .map(|polygon| {
            let transform = |ring: &[[f32; 2]]| {
                ring.iter()
                    .map(|point| {
                        [
                            point[0] * cos + point[1] * sin + position[0],
                            -point[0] * sin + point[1] * cos + position[2],
                        ]
                    })
                    .collect::<Vec<_>>()
            };
            (
                transform(&polygon.exterior),
                polygon.holes.iter().map(|hole| transform(hole)).collect(),
            )
        })
        .collect()
}

/// Project a catalogue footprint through a full quaternion. The
/// imported footprint is an XZ silhouette with Y bounds, so its
/// centre height is the plane transformed and projected; level
/// assignment separately uses the transformed Y extent.
fn transformed_floorplan_quaternion(
    record: &Floorplan,
    position: [f32; 3],
    rotation: [f32; 4],
) -> Polygons {
    let mut floorplan = record.clone();
    sanitize_floorplan(&mut floorplan);
    if !floorplan.is_valid() || normalize_quaternion(rotation).is_none() {
        return Vec::new();
    }
    let centre_y = (floorplan.y_bounds[0] + floorplan.y_bounds[1]) * 0.5;
    floorplan
        .polygons
        .iter()
        .map(|polygon| {
            let transform = |ring: &[[f32; 2]]| {
                ring.iter()
                    .map(|point| {
                        let rotated = rotate_quaternion([point[0], centre_y, point[1]], rotation);
                        [rotated[0] + position[0], rotated[2] + position[2]]
                    })
                    .collect::<Vec<_>>()
            };
            (
                transform(&polygon.exterior),
                polygon.holes.iter().map(|hole| transform(hole)).collect(),
            )
        })
        .collect()
}

fn free_placement_levels(piece: Option<&Piece>, free: &FreePlacement) -> BTreeSet<i32> {
    let (mut min_y, mut max_y) = (free.position[1], free.position[1]);
    if let Some(piece) = piece {
        let bounds = if piece.floorplan.polygons.is_empty() {
            [piece.bounds[1], piece.bounds[4]]
        } else {
            piece.floorplan.y_bounds
        };
        let xs = if piece.floorplan.polygons.is_empty() {
            [piece.bounds[0], piece.bounds[3]]
        } else {
            let mut range = [f32::INFINITY, f32::NEG_INFINITY];
            for polygon in &piece.floorplan.polygons {
                for point in &polygon.exterior {
                    range[0] = range[0].min(point[0]);
                    range[1] = range[1].max(point[0]);
                }
            }
            range
        };
        let zs = if piece.floorplan.polygons.is_empty() {
            [piece.bounds[2], piece.bounds[5]]
        } else {
            let mut range = [f32::INFINITY, f32::NEG_INFINITY];
            for polygon in &piece.floorplan.polygons {
                for point in &polygon.exterior {
                    range[0] = range[0].min(point[1]);
                    range[1] = range[1].max(point[1]);
                }
            }
            range
        };
        if [bounds, xs, zs]
            .iter()
            .flatten()
            .all(|value| value.is_finite())
        {
            min_y = f32::INFINITY;
            max_y = f32::NEG_INFINITY;
            for x in xs {
                for y in bounds {
                    for z in zs {
                        let rotated = rotate_quaternion([x, y, z], free.rotation);
                        min_y = min_y.min(free.position[1] + rotated[1]);
                        max_y = max_y.max(free.position[1] + rotated[1]);
                    }
                }
            }
        }
    }
    if !min_y.is_finite() || !max_y.is_finite() || max_y < min_y {
        return BTreeSet::from([level_of_y(free.position[1])]);
    }
    let low = level_of_y(min_y);
    let high = level_of_y(max_y);
    if high - low > 32 {
        BTreeSet::from([level_of_y((min_y + max_y) * 0.5)])
    } else {
        (low..=high).collect()
    }
}

fn transformed_polygons(piece: &Piece, position: [f32; 3], yaw_degrees: f32) -> Polygons {
    transformed_floorplan(&piece.floorplan, position, yaw_degrees)
}

/// Attachment silhouette from the same owner variant the 3D planner
/// renders. A piece with variants but no matching variant is a
/// missing shape (flag/reimport), never a silent room fallback.
fn attachment_polygons(
    piece: &Piece,
    parent: Option<&Piece>,
    slot: Option<usize>,
    position: [f32; 3],
    yaw_degrees: f32,
) -> (Polygons, bool) {
    if piece.has_floorplan_variants() {
        match piece.floorplan_variant(parent, slot) {
            Some(record) => (transformed_floorplan(record, position, yaw_degrees), false),
            None => (Vec::new(), true),
        }
    } else {
        let polygons = transformed_polygons(piece, position, yaw_degrees);
        let missing = piece.has_usable_geometry() && polygons.is_empty();
        (polygons, missing)
    }
}

fn connection_shapes(
    piece: &Piece,
    placement: &Placement,
    render_yaw: f32,
) -> Vec<ConnectionShape> {
    let mut shapes = Vec::new();
    let yaw = placement.yaw as f32 * 90.0;
    if let Some(parts) = piece
        .extra
        .get("mesh_parts")
        .and_then(|value| value.as_array())
    {
        for part in parts {
            let Some(record) = part
                .get("connection_floorplan")
                .and_then(|value| serde_json::from_value::<Floorplan>(value.clone()).ok())
            else {
                continue;
            };
            let Some(slot) = part.get("wall_slot").and_then(|value| value.as_u64()) else {
                continue;
            };
            let Some(wall) = piece.walls.get(slot as usize) else {
                continue;
            };
            let polygons = transformed_floorplan(&record, placement.position, yaw);
            if !polygons.is_empty() {
                shapes.push(ConnectionShape {
                    position: world(wall.position, placement),
                    normal: rotate(wall.normal.map(|value| value as f32), placement.yaw),
                    polygons,
                });
            }
        }
    }
    if !piece.opening_connection_floorplan.polygons.is_empty() {
        let polygons = transformed_floorplan(
            &piece.opening_connection_floorplan,
            placement.position,
            render_yaw,
        );
        if !polygons.is_empty() {
            shapes.push(ConnectionShape {
                position: placement.position,
                normal: [0.0, 0.0, 0.0],
                polygons,
            });
        }
    }
    shapes
}

/// Authored connection collars from BOTH sides of a join, nearest
/// matching shape per side, exact duplicates dropped. Collars draw
/// above the structural bridge; they never replace it.
fn collar_for_join(
    entries: &[Entry],
    a: usize,
    b: usize,
    position: [f32; 3],
    normal: [f32; 3],
) -> Polygons {
    let mut collars: Polygons = Vec::new();
    for index in [a, b] {
        let best = entries[index]
            .connection_shapes
            .iter()
            .filter(|shape| {
                (shape.normal == [0.0, 0.0, 0.0]
                    || (0..3)
                        .map(|axis| shape.normal[axis] * normal[axis])
                        .sum::<f32>()
                        .abs()
                        > 0.9)
                    && distance(shape.position, position) < 3.5
            })
            .min_by(|x, y| {
                distance(x.position, position).total_cmp(&distance(y.position, position))
            });
        if let Some(shape) = best {
            merge_collars(&mut collars, shape.polygons.clone());
        }
    }
    collars
}

fn is_hatch(piece: &Piece) -> bool {
    piece.is_hatch()
}

pub(crate) fn compose(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    free_placements: &[FreePlacement],
    show_interior: bool,
    floorplan_version: u64,
) -> Composed {
    let mut omitted = placements.len().saturating_sub(5000)
        + attachments.len().saturating_sub(5000)
        + free_placements.len().saturating_sub(5000);
    let mut entries: Vec<Entry> = Vec::new();
    for placement in placements.iter().take(5000) {
        if !placement.position.iter().all(|value| value.is_finite()) {
            omitted += 1;
            continue;
        }
        let piece = find_piece(pieces, &placement.tech);
        let class = piece.map_or(FloorplanClass::Structural, |piece| piece.floorplan_class());
        if class == FloorplanClass::Interior && !show_interior {
            continue;
        }
        let render_yaw = placement_render_yaw(pieces, placements, placement);
        let polygons = piece.map_or_else(Vec::new, |piece| {
            transformed_polygons(piece, placement.position, render_yaw)
        });
        let missing_shape = piece.is_some_and(|piece| {
            piece.has_usable_geometry() && (class != FloorplanClass::Interior || show_interior)
        }) && polygons.is_empty();
        let structural = class == FloorplanClass::Structural;
        entries.push(Entry {
            name: piece.map_or_else(|| placement.tech.clone(), |piece| piece.display_label()),
            tech: placement.tech.clone(),
            cell_type: piece.map_or_else(String::new, |piece| piece.cell_type.clone()),
            class,
            hatch: piece.is_some_and(is_hatch),
            unknown: piece.is_none(),
            missing_shape,
            placement_id: Some(placement.id),
            attachment_id: None,
            identity: identity_of(piece),
            base_id: placement.base_id,
            position: placement.position,
            levels: entry_levels(piece, placement),
            polygons,
            ports: if structural {
                piece.map_or_else(Vec::new, |piece| dedup_connectors(piece, placement, false))
            } else {
                Vec::new()
            },
            walls: if structural {
                piece.map_or_else(Vec::new, |piece| dedup_connectors(piece, placement, true))
            } else {
                Vec::new()
            },
            cells: if structural {
                piece.map_or_else(BTreeSet::new, |piece| occupied_cells(piece, placement))
            } else {
                BTreeSet::new()
            },
            connection_shapes: if structural {
                piece.map_or_else(Vec::new, |piece| {
                    connection_shapes(piece, placement, render_yaw)
                })
            } else {
                Vec::new()
            },
        });
    }

    let mut joins: Vec<Join> = Vec::new();
    let mut used_ports: BTreeSet<(usize, usize)> = BTreeSet::new();

    // Authoritative planner connectivity first: exact opposing
    // socket pairs from current connectors only, ranked globally
    // by separation before any port is consumed. Fallbacks below
    // only use ports this phase leaves unused.
    #[derive(Clone, Copy)]
    struct PortRef {
        entry: usize,
        index: usize,
        position: [f32; 3],
        normal: [f32; 3],
    }
    let ports: Vec<PortRef> = entries
        .iter()
        .enumerate()
        .flat_map(|(entry, item)| {
            item.ports
                .iter()
                .enumerate()
                .map(move |(index, (position, normal))| PortRef {
                    entry,
                    index,
                    position: *position,
                    normal: *normal,
                })
        })
        .collect();
    let mut socket_candidates = Vec::new();
    for (i, a) in ports.iter().enumerate() {
        for (j, b) in ports.iter().enumerate().skip(i + 1) {
            if a.entry == b.entry
                || !same_base(&entries[a.entry], &entries[b.entry])
                || !(0..3).all(|axis| (a.normal[axis] + b.normal[axis]).abs() < 0.01)
            {
                continue;
            }
            let separation = distance(a.position, b.position);
            if separation < 0.35 {
                socket_candidates.push((separation, i, j));
            }
        }
    }
    socket_candidates.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| (a.1, a.2).cmp(&(b.1, b.2)))
    });
    for (_, i, j) in socket_candidates {
        let (a, b) = (ports[i], ports[j]);
        if used_ports.contains(&(a.entry, a.index)) || used_ports.contains(&(b.entry, b.index)) {
            continue;
        }
        used_ports.insert((a.entry, a.index));
        used_ports.insert((b.entry, b.index));
        let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
        let vertical = a.normal[1].abs() > 0.5;
        let mut levels = entries[a.entry].levels.clone();
        levels.extend(entries[b.entry].levels.iter().copied());
        let geometry = neck_geometry(&entries, a.entry, b.entry, position, a.normal);
        let key = route_key(&entries, a.entry, b.entry, position, vertical, &levels);
        let collar = collar_for_join(&entries, a.entry, b.entry, position, a.normal);
        add_join(
            &mut joins,
            Join {
                key,
                position,
                normal: a.normal,
                levels,
                vertical,
                width: geometry.map_or(1.1, |(_, width)| width),
                endpoints: geometry.map(|(endpoints, _)| endpoints),
                collar,
                entries: Some((a.entry, b.entry)),
                source: JoinSource::Exact,
            },
        );
    }

    // Wall-slot fallback, gated on connection-face evidence.
    // Every candidate (wall pair plus each supporting-port
    // combination) is scored and ranked globally before any wall
    // or port is consumed, so a poorer early pair cannot steal a
    // socket from a better later one. A multipurpose room's
    // diagonal wall has no connector (implicit corridor segment);
    // it joins on the corridor's socket plus diagonal cell
    // adjacency, ranked below two-sided evidence.
    #[derive(Clone, Copy)]
    struct WallRef {
        entry: usize,
        index: usize,
        position: [f32; 3],
        normal: [f32; 3],
    }
    let walls: Vec<WallRef> = entries
        .iter()
        .enumerate()
        .flat_map(|(entry, item)| {
            item.walls
                .iter()
                .enumerate()
                .map(move |(index, (position, normal))| WallRef {
                    entry,
                    index,
                    position: *position,
                    normal: *normal,
                })
        })
        .collect();
    // (score, wall a, wall b, supporting port a, supporting port b)
    type WallCandidate = (f32, usize, usize, Option<usize>, Option<usize>);
    let mut wall_candidates: Vec<WallCandidate> = Vec::new();
    for (i, a) in walls.iter().enumerate() {
        if a.normal[1].abs() > 0.5 {
            continue;
        }
        for (j, b) in walls.iter().enumerate().skip(i + 1) {
            if a.entry == b.entry
                || !same_base(&entries[a.entry], &entries[b.entry])
                || b.normal[1].abs() > 0.5
                || !(0..3).all(|axis| (a.normal[axis] + b.normal[axis]).abs() < 0.01)
                || (a.position[1] - b.position[1]).abs() > 0.4
            {
                continue;
            }
            let delta: [f32; 3] = std::array::from_fn(|axis| b.position[axis] - a.position[axis]);
            let separation = (0..3).map(|axis| delta[axis] * a.normal[axis]).sum::<f32>();
            let lateral = (0..3)
                .map(|axis| delta[axis] - a.normal[axis] * separation)
                .map(|value| value * value)
                .sum::<f32>()
                .sqrt();
            if !((-0.1..=6.5).contains(&separation) && lateral < 0.4) {
                continue;
            }
            let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
            let axis = join_axis(a.normal);
            let sign = a.normal[axis].signum() as i32;
            let face_adjacent = entries_adjacent_along_axis(
                &entries[a.entry],
                &entries[b.entry],
                axis,
                sign,
                position,
            );
            let diagonal_adjacent =
                entries_diagonally_adjacent(&entries[a.entry], &entries[b.entry], axis, sign)
                    || entries_diagonally_adjacent(
                        &entries[b.entry],
                        &entries[a.entry],
                        axis,
                        -sign,
                    );
            if !face_adjacent && !diagonal_adjacent {
                continue;
            }
            if joins.iter().any(|join| {
                join.source == JoinSource::Exact
                    && join.entries.is_some_and(|entries| {
                        entries == (a.entry, b.entry) || entries == (b.entry, a.entry)
                    })
            }) {
                continue;
            }
            let supporting = |wall: &WallRef| {
                wall_connection_ports(&entries[wall.entry], wall.position, wall.normal)
                    .into_iter()
                    .filter(|(port, _)| !used_ports.contains(&(wall.entry, *port)))
                    .collect::<Vec<_>>()
            };
            let a_ports = supporting(a);
            let b_ports = supporting(b);
            let base_score = lateral + separation.abs() * 0.01;
            if !a_ports.is_empty() && !b_ports.is_empty() {
                if !face_adjacent {
                    continue;
                }
                for (a_port, a_score) in &a_ports {
                    for (b_port, b_score) in &b_ports {
                        wall_candidates.push((
                            base_score + a_score + b_score,
                            i,
                            j,
                            Some(*a_port),
                            Some(*b_port),
                        ));
                    }
                }
            } else if diagonal_adjacent {
                // Diagonal multipurpose-room face: exactly one
                // side lacks a connector, and that side is the
                // room. Flat room walls always carry a connector,
                // so an unsupported room wall is a diagonal face.
                let (room_side, ports, room_is_a) = if a_ports.is_empty()
                    && entries[a.entry].cell_type == "Room"
                    && !b_ports.is_empty()
                {
                    (a, &b_ports, true)
                } else if b_ports.is_empty()
                    && entries[b.entry].cell_type == "Room"
                    && !a_ports.is_empty()
                {
                    (b, &a_ports, false)
                } else {
                    continue;
                };
                let _ = room_side;
                for (port, score) in ports {
                    wall_candidates.push((
                        base_score + score + 1.0,
                        i,
                        j,
                        if room_is_a { None } else { Some(*port) },
                        if room_is_a { Some(*port) } else { None },
                    ));
                }
            }
        }
    }
    wall_candidates.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| (a.1, a.2, a.3, a.4).cmp(&(b.1, b.2, b.3, b.4)))
    });
    let mut used_walls = BTreeSet::new();
    for (_, i, j, a_port, b_port) in wall_candidates {
        let (a, b) = (walls[i], walls[j]);
        if used_walls.contains(&(a.entry, a.index))
            || used_walls.contains(&(b.entry, b.index))
            || a_port.is_some_and(|port| used_ports.contains(&(a.entry, port)))
            || b_port.is_some_and(|port| used_ports.contains(&(b.entry, port)))
        {
            continue;
        }
        let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
        let axis = join_axis(a.normal);
        if has_join(&joins, a.entry, b.entry, axis, position) {
            continue;
        }
        used_walls.insert((a.entry, a.index));
        used_walls.insert((b.entry, b.index));
        if let Some(port) = a_port {
            used_ports.insert((a.entry, port));
        }
        if let Some(port) = b_port {
            used_ports.insert((b.entry, port));
        }
        let mut levels = entries[a.entry].levels.clone();
        levels.extend(entries[b.entry].levels.iter().copied());
        let geometry = neck_geometry(&entries, a.entry, b.entry, position, a.normal);
        let key = route_key(&entries, a.entry, b.entry, position, false, &levels);
        let collar = collar_for_join(&entries, a.entry, b.entry, position, a.normal);
        add_join(
            &mut joins,
            Join {
                key,
                position,
                normal: a.normal,
                levels,
                vertical: false,
                width: geometry.map_or(2.0, |(_, width)| width),
                endpoints: geometry.map(|(endpoints, _)| endpoints),
                collar,
                entries: Some((a.entry, b.entry)),
                source: JoinSource::Wall,
            },
        );
    }

    // Occupied-cell adjacency fallback. All face/port candidates
    // are scored and ranked globally before any port is consumed,
    // so one socket cannot justify multiple joins and a poorer
    // early face cannot steal evidence from a better later one.
    // Distinct faces keep distinct joins (multiple Large Room
    // openings along one shared edge all survive).
    #[derive(Clone, Copy)]
    struct CellCandidate {
        score: f32,
        a: usize,
        b: usize,
        axis: usize,
        sign: i32,
        centroid: [f32; 3],
        a_port: usize,
        b_port: usize,
    }
    let mut cell_candidates: Vec<CellCandidate> = Vec::new();
    for a_index in 0..entries.len() {
        for b_index in a_index + 1..entries.len() {
            let (a, b) = (&entries[a_index], &entries[b_index]);
            if !same_base(a, b)
                || a.class != FloorplanClass::Structural
                || b.class != FloorplanClass::Structural
                || a.cell_type == "Foundation"
                || b.cell_type == "Foundation"
                || a.cells.is_empty()
                || b.cells.is_empty()
            {
                continue;
            }
            let mut horizontal_faces = Vec::new();
            for cell in &a.cells {
                for axis in [0usize, 2usize] {
                    for sign in [-1i32, 1] {
                        let mut neighbour = *cell;
                        neighbour[axis] += sign;
                        if b.cells.contains(&neighbour) {
                            let mut face = [0.0; 3];
                            for dimension in 0..3 {
                                face[dimension] = cell[dimension] as f32 * CELL_SIZE[dimension];
                            }
                            face[axis] += sign as f32 * CELL_SIZE[axis] * 0.5;
                            horizontal_faces.push((axis, sign, face));
                        }
                    }
                }
            }
            for (axis, sign, centroid) in horizontal_faces {
                let a_ports: Vec<_> = facing_ports(&entries[a_index], axis, sign, centroid)
                    .into_iter()
                    .filter(|(port, _)| !used_ports.contains(&(a_index, *port)))
                    .collect();
                let b_ports: Vec<_> = facing_ports(&entries[b_index], axis, -sign, centroid)
                    .into_iter()
                    .filter(|(port, _)| !used_ports.contains(&(b_index, *port)))
                    .collect();
                for (a_port, a_score) in &a_ports {
                    for (b_port, b_score) in &b_ports {
                        cell_candidates.push(CellCandidate {
                            score: a_score + b_score,
                            a: a_index,
                            b: b_index,
                            axis,
                            sign,
                            centroid,
                            a_port: *a_port,
                            b_port: *b_port,
                        });
                    }
                }
            }
        }
    }
    cell_candidates.sort_by(|a, b| {
        a.score.total_cmp(&b.score).then_with(|| {
            (a.a, a.b, a.axis, a.sign, a.a_port, a.b_port)
                .cmp(&(b.a, b.b, b.axis, b.sign, b.a_port, b.b_port))
        })
    });
    for candidate in cell_candidates {
        let CellCandidate {
            a: a_index,
            b: b_index,
            axis,
            sign,
            centroid,
            a_port,
            b_port,
            ..
        } = candidate;
        if used_ports.contains(&(a_index, a_port))
            || used_ports.contains(&(b_index, b_port))
            || has_join(&joins, a_index, b_index, axis, centroid)
        {
            continue;
        }
        used_ports.insert((a_index, a_port));
        used_ports.insert((b_index, b_port));
        let mut normal = [0.0; 3];
        normal[axis] = sign as f32;
        let mut levels = entries[a_index].levels.clone();
        levels.extend(entries[b_index].levels.iter().copied());
        let geometry = neck_geometry(&entries, a_index, b_index, centroid, normal);
        let key = route_key(&entries, a_index, b_index, centroid, false, &levels);
        let collar = collar_for_join(&entries, a_index, b_index, centroid, normal);
        add_join(
            &mut joins,
            Join {
                key,
                position: centroid,
                normal,
                levels,
                vertical: false,
                width: geometry.map_or(2.0, |(_, width)| width),
                endpoints: geometry.map(|(endpoints, _)| endpoints),
                collar,
                entries: Some((a_index, b_index)),
                source: JoinSource::Cell,
            },
        );
    }

    clip_connected_corridor_caps(&mut entries, &joins);

    let placement_by_id: HashMap<u64, &Placement> = placements
        .iter()
        .map(|placement| (placement.id, placement))
        .collect();

    // Merged partition assemblies: one entry per cell, plus its door.
    if show_interior {
        let mut partition_cells = BTreeSet::new();
        for attachment in attachments.iter().take(5000) {
            let Some(piece) = find_piece(pieces, &attachment.tech) else {
                continue;
            };
            if matches!(piece.occupancy.as_str(), "partition" | "partition_door")
                && let Some(slot) = attachment.wall_slot
            {
                partition_cells.insert((attachment.parent_id, slot / 4));
            }
        }
        for (parent_id, cell_index) in partition_cells {
            let Some(parent) = placement_by_id.get(&parent_id) else {
                omitted += 1;
                continue;
            };
            let Some(visual) =
                partition_visual(pieces, placements, attachments, parent_id, cell_index)
            else {
                omitted += 1;
                continue;
            };
            let parent_piece = find_piece(pieces, &parent.tech);
            let levels = parent_piece
                .map(|owner| entry_levels(Some(owner), parent))
                .unwrap_or_else(|| BTreeSet::from([level_of_y(parent.position[1])]));
            if let Some(piece) = find_piece(pieces, "BasePartition") {
                let (polygons, missing_shape) =
                    match piece.partition_floorplans.get(&visual.piece_key) {
                        Some(record) if !record.polygons.is_empty() => (
                            transformed_floorplan(record, visual.position, visual.yaw),
                            false,
                        ),
                        _ => (Vec::new(), true),
                    };
                entries.push(Entry {
                    name: piece.display_label(),
                    tech: piece.key().to_owned(),
                    cell_type: piece.cell_type.clone(),
                    class: FloorplanClass::Interior,
                    hatch: false,
                    unknown: false,
                    missing_shape,
                    placement_id: None,
                    attachment_id: None,
                    identity: identity_of(Some(piece)),
                    base_id: parent.base_id,
                    position: visual.position,
                    levels: levels.clone(),
                    polygons,
                    ports: Vec::new(),
                    walls: Vec::new(),
                    cells: BTreeSet::new(),
                    connection_shapes: Vec::new(),
                });
            }
            if visual.has_door
                && let Some(piece) = find_piece(pieces, "BasePartitionDoor")
            {
                let (polygons, missing_shape) =
                    match piece.partition_floorplans.get("PartitionDoor") {
                        Some(record) if !record.polygons.is_empty() => (
                            transformed_floorplan(record, visual.door_position, visual.door_yaw),
                            false,
                        ),
                        _ => (Vec::new(), true),
                    };
                entries.push(Entry {
                    name: piece.display_label(),
                    tech: piece.key().to_owned(),
                    cell_type: piece.cell_type.clone(),
                    class: FloorplanClass::Interior,
                    hatch: false,
                    unknown: false,
                    missing_shape,
                    placement_id: None,
                    attachment_id: None,
                    identity: identity_of(Some(piece)),
                    base_id: parent.base_id,
                    position: visual.door_position,
                    levels,
                    polygons,
                    ports: Vec::new(),
                    walls: Vec::new(),
                    cells: BTreeSet::new(),
                    connection_shapes: Vec::new(),
                });
            }
        }
    }

    // Attachments: hatch always (exterior), everything else interior
    // under Show Interior. Actual shapes only; no door markers.
    for attachment in attachments.iter().take(5000) {
        let Some(parent) = placement_by_id.get(&attachment.parent_id) else {
            omitted += 1;
            continue;
        };
        let parent_piece = find_piece(pieces, &parent.tech);
        let parent_levels = parent_piece
            .map(|owner| entry_levels(Some(owner), parent))
            .unwrap_or_else(|| BTreeSet::from([level_of_y(parent.position[1])]));
        let Some(piece) = find_piece(pieces, &attachment.tech) else {
            if show_interior {
                entries.push(Entry {
                    name: attachment.tech.clone(),
                    tech: attachment.tech.clone(),
                    cell_type: String::new(),
                    class: FloorplanClass::Interior,
                    hatch: false,
                    unknown: true,
                    missing_shape: false,
                    placement_id: None,
                    attachment_id: Some(attachment.id),
                    identity: PieceIdentity::default(),
                    base_id: parent.base_id,
                    position: parent.position,
                    levels: parent_levels,
                    polygons: Vec::new(),
                    ports: Vec::new(),
                    walls: Vec::new(),
                    cells: BTreeSet::new(),
                    connection_shapes: Vec::new(),
                });
            }
            continue;
        };
        if matches!(piece.occupancy.as_str(), "partition" | "partition_door") {
            continue;
        }
        let class = piece.floorplan_class();
        if class == FloorplanClass::Interior && !show_interior {
            continue;
        }
        let ladder = piece.occupancy == "ladder";
        let transform = if ladder {
            ladder_render_transform(pieces, placements, parent, piece, attachment.wall_slot)
        } else {
            attachment_transform(pieces, parent, piece, attachment.wall_slot)
        };
        let Some((position, yaw)) = transform else {
            // Free furniture attachments carry no saved position;
            // counted, never invented.
            omitted += 1;
            continue;
        };
        let (polygons, missing_shape) =
            attachment_polygons(piece, parent_piece, attachment.wall_slot, position, yaw);
        let levels = if ladder {
            let attach_y = attachment_transform(pieces, parent, piece, attachment.wall_slot)
                .map_or(position[1], |(attach_position, _)| attach_position[1]);
            let shift = ((position[1] - attach_y) / CELL_SIZE[1]).round() as i32;
            let lower = parent_levels.iter().next().copied().unwrap_or(0) + shift;
            BTreeSet::from([lower, lower + 1])
        } else if piece.key() == "BaseWaterPark" {
            let record = piece
                .floorplan_variant(parent_piece, attachment.wall_slot)
                .unwrap_or(&piece.floorplan);
            let low = ((position[1] + record.y_bounds[0]) / CELL_SIZE[1]).floor() as i32;
            let high = ((position[1] + record.y_bounds[1] - 0.01) / CELL_SIZE[1]).floor() as i32;
            if high >= low {
                (low..=high).collect()
            } else {
                parent_levels.clone()
            }
        } else {
            parent_levels.clone()
        };
        entries.push(Entry {
            name: piece.display_label(),
            tech: attachment.tech.clone(),
            cell_type: piece.cell_type.clone(),
            class,
            hatch: is_hatch(piece),
            unknown: false,
            missing_shape,
            placement_id: None,
            attachment_id: Some(attachment.id),
            identity: identity_of(Some(piece)),
            base_id: parent.base_id,
            position,
            levels: levels.clone(),
            polygons,
            ports: Vec::new(),
            walls: Vec::new(),
            cells: BTreeSet::new(),
            connection_shapes: Vec::new(),
        });
    }

    // Free placements already carry their exact local transform.
    // They never create structural joins; interior pieces remain
    // behind Show Interior and exterior pieces draw normally.
    for free in free_placements.iter().take(5000) {
        if !free.position.iter().all(|value| value.is_finite())
            || free.normalized_rotation().is_none()
        {
            omitted += 1;
            continue;
        }
        let piece = find_piece(pieces, &free.tech);
        // Unknown tech is not known to be interior: keep its exact
        // marker visible with the floor plan instead of hiding it
        // solely behind Show Interior. Known interiors still gate.
        let class = piece.map_or(FloorplanClass::Exterior, |piece| piece.floorplan_class());
        if class == FloorplanClass::Interior && !show_interior {
            continue;
        }
        // Variants are owner/slot-specific; a free placement has
        // neither, so use only the default catalogue footprint.
        let polygons = piece.map_or_else(Vec::new, |piece| {
            transformed_floorplan_quaternion(&piece.floorplan, free.position, free.rotation)
        });
        let missing_shape =
            polygons.is_empty() && piece.is_none_or(|piece| piece.has_usable_geometry());
        entries.push(Entry {
            name: piece.map_or_else(|| free.tech.clone(), |piece| piece.display_label()),
            tech: free.tech.clone(),
            cell_type: piece.map_or_else(String::new, |piece| piece.cell_type.clone()),
            class,
            hatch: piece.is_some_and(is_hatch),
            // A missing catalogue footprint uses the existing
            // crossed-disc marker at the exact saved position.
            unknown: polygons.is_empty(),
            missing_shape,
            placement_id: Some(free.id),
            attachment_id: None,
            identity: identity_of(piece),
            base_id: free.base_id,
            position: free.position,
            levels: free_placement_levels(piece, free),
            polygons,
            ports: Vec::new(),
            walls: Vec::new(),
            cells: BTreeSet::new(),
            connection_shapes: Vec::new(),
        });
    }

    let levels = entries
        .iter()
        .flat_map(|entry| entry.levels.iter().copied())
        .chain(joins.iter().flat_map(|join| join.levels.iter().copied()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // Only a stale catalogue version asks for a reimport. A missing
    // shape in a current catalogue (unknown/modded piece, extractor
    // gap) cannot be fixed by reimporting, so it is covered by the
    // omitted count instead of a permanent warning on fresh imports.
    let needs_reimport = floorplan_version != FLOORPLAN_VERSION;
    Composed {
        entries,
        joins,
        levels,
        needs_reimport,
        omitted,
    }
}

fn signed_area(points: &[[f32; 2]]) -> f32 {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum::<f32>()
        * 0.5
}

fn cross(a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn point_in_triangle(point: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    // Inside or on the ear blocks clipping it: imported
    // silhouettes have narrow slits whose vertices lie on an ear
    // diagonal, and clipping through them overlaps triangles so
    // the area validation discards the whole fill. Vertices
    // coincident with an ear corner are the exception, because
    // bridged holes repeat their bridge vertices.
    if [a, b, c]
        .iter()
        .any(|corner| (point[0] - corner[0]).abs() <= 1e-6 && (point[1] - corner[1]).abs() <= 1e-6)
    {
        return false;
    }
    let signs = [cross(a, b, point), cross(b, c, point), cross(c, a, point)];
    signs.iter().all(|value| *value >= -1e-6) || signs.iter().all(|value| *value <= 1e-6)
}

fn segments_cross(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
    let first = cross(a, b, c) * cross(a, b, d);
    let second = cross(c, d, a) * cross(c, d, b);
    first < -1e-9 && second < -1e-9
}

fn bridge_is_visible(
    from: [f32; 2],
    to: [f32; 2],
    exterior: &[[f32; 2]],
    holes: &[Vec<[f32; 2]>],
) -> bool {
    let midpoint = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
    if !point_in_ring(midpoint, exterior) || holes.iter().any(|hole| point_in_ring(midpoint, hole))
    {
        return false;
    }
    std::iter::once(exterior)
        .chain(holes.iter().map(Vec::as_slice))
        .all(|ring| {
            ring.iter()
                .zip(ring.iter().cycle().skip(1))
                .all(|(a, b)| !segments_cross(from, to, *a, *b))
        })
}

/// Ear-clip one sanitised simple ring. A malformed ring yields no
/// fill rather than looping forever or spilling outside the shape.
fn triangulate_ring(points: &[[f32; 2]]) -> Vec<[[f32; 2]; 3]> {
    if points.len() < 3 {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..points.len()).collect();
    if signed_area(points) < 0.0 {
        order.reverse();
    }
    let mut triangles = Vec::new();
    let mut guard = points.len().saturating_mul(points.len()).saturating_add(16);
    while order.len() > 3 && guard > 0 {
        guard -= 1;
        let mut clipped = false;
        for index in 0..order.len() {
            let previous = order[(index + order.len() - 1) % order.len()];
            let current = order[index];
            let next = order[(index + 1) % order.len()];
            let (a, b, c) = (points[previous], points[current], points[next]);
            if cross(a, b, c).abs() <= 1e-9
                && (b[0] - a[0]) * (b[0] - c[0]) + (b[1] - a[1]) * (b[1] - c[1]) <= 1e-9
            {
                // Silhouettes can end ear clipping with a collinear
                // run (the hatch wall face does); dropping a vertex
                // between its neighbours changes no area. A spike
                // vertex outside the segment must be kept.
                order.remove(index);
                clipped = true;
                break;
            }
            if cross(a, b, c) <= 1e-9 {
                continue;
            }
            if order.iter().any(|other| {
                ![previous, current, next].contains(other)
                    && point_in_triangle(points[*other], a, b, c)
            }) {
                continue;
            }
            triangles.push([a, b, c]);
            order.remove(index);
            clipped = true;
            break;
        }
        if !clipped {
            return Vec::new();
        }
    }
    if order.len() == 3 {
        triangles.push([points[order[0]], points[order[1]], points[order[2]]]);
    }
    triangles
}

/// Bridge each hole through a visible segment, ear-clip, then verify
/// triangulated area against polygon area. Any failure returns no
/// fill; the separately drawn outline remains accurate.
fn triangulate_polygon(exterior: &[[f32; 2]], holes: &[Vec<[f32; 2]>]) -> Vec<[[f32; 2]; 3]> {
    let exterior = sanitize_ring(exterior);
    if exterior.is_empty() {
        return Vec::new();
    }
    let holes: Vec<Vec<[f32; 2]>> = holes
        .iter()
        .map(|hole| sanitize_ring(hole))
        .filter(|hole| ring_area(hole) >= crate::base_planner_rules::FLOORPLAN_MIN_HOLE_AREA)
        .collect();
    let expected = ring_area(&exterior) - holes.iter().map(|hole| ring_area(hole)).sum::<f32>();
    if expected <= 0.0 {
        return Vec::new();
    }
    let mut ring = exterior.clone();
    if signed_area(&ring) < 0.0 {
        ring.reverse();
    }
    for hole in &holes {
        let mut hole = hole.clone();
        if signed_area(&hole) > 0.0 {
            hole.reverse();
        }
        let mut best: Option<(f32, usize, usize)> = None;
        for (hole_index, hole_point) in hole.iter().enumerate() {
            for (outer_index, outer_point) in ring.iter().enumerate() {
                if !bridge_is_visible(*hole_point, *outer_point, &exterior, &holes) {
                    continue;
                }
                let distance = (hole_point[0] - outer_point[0]).powi(2)
                    + (hole_point[1] - outer_point[1]).powi(2);
                if best.is_none_or(|(current, _, _)| distance < current) {
                    best = Some((distance, hole_index, outer_index));
                }
            }
        }
        let Some((_, hole_start, outer_index)) = best else {
            return Vec::new();
        };
        let hole_point = hole[hole_start];
        let outer_point = ring[outer_index];
        let mut bridged = ring[..=outer_index].to_vec();
        for offset in 0..hole.len() {
            bridged.push(hole[(hole_start + offset) % hole.len()]);
        }
        bridged.push(hole_point);
        bridged.push(outer_point);
        bridged.extend_from_slice(&ring[outer_index + 1..]);
        ring = bridged;
    }
    let triangles = triangulate_ring(&ring);
    let area: f32 = triangles
        .iter()
        .map(|triangle| signed_area(triangle).abs())
        .sum();
    if (area - expected).abs() > (expected * 0.002).max(0.02) {
        Vec::new()
    } else {
        triangles
    }
}

fn alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Explicit unfeathered mesh for all floorplan geometry.
///
/// Imported silhouettes contain dense, sharp and nearly collinear
/// vertices. Submitting their sliver triangles and outline segments
/// to egui's feathered shape tessellator moves anti-aliasing vertices
/// far from the silhouette, drawing long lines across the card. A
/// raw mesh has no feathering: every vertex below is either a
/// projected silhouette point, a bounded stroke offset, or a point
/// clipped to the floorplan rectangle.
struct FloorplanMesh {
    mesh: egui::Mesh,
    clip: Rect,
}

impl FloorplanMesh {
    fn new(clip: Rect) -> Self {
        Self {
            mesh: egui::Mesh::default(),
            clip,
        }
    }

    fn add_polygon(&mut self, points: &[Pos2], color: Color32) {
        let clipped = clip_polygon(points, self.clip);
        if clipped.len() < 3 {
            return;
        }
        let base = self.mesh.vertices.len() as u32;
        for point in &clipped {
            self.mesh.colored_vertex(*point, color);
        }
        for index in 1..clipped.len() - 1 {
            self.mesh
                .indices
                .extend([base, base + index as u32, base + index as u32 + 1]);
        }
    }

    fn add_segment(&mut self, a: Pos2, b: Pos2, width: f32, color: Color32) {
        let delta = b - a;
        let length = delta.length();
        if !length.is_finite() || length <= f32::EPSILON {
            self.add_disc(a, width * 0.5, color);
            return;
        }
        let side = egui::vec2(-delta.y, delta.x) / length * (width * 0.5);
        self.add_polygon(&[a - side, b - side, b + side, a + side], color);
    }

    fn add_disc(&mut self, center: Pos2, radius: f32, color: Color32) {
        if !radius.is_finite() || radius <= 0.0 {
            return;
        }
        let points: Vec<Pos2> = (0..16)
            .map(|index| {
                let angle = index as f32 / 16.0 * std::f32::consts::TAU;
                center + egui::vec2(angle.cos(), angle.sin()) * radius
            })
            .collect();
        self.add_polygon(&points, color);
    }

    /// Outline a ring with bounded stroke quads and disc joins/caps.
    /// No miter is ever extrapolated from a sharp vertex.
    fn add_ring(&mut self, points: &[Pos2], width: f32, color: Color32) {
        if points.len() < 2 {
            return;
        }
        for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
            self.add_segment(*a, *b, width, color);
            self.add_disc(*a, width * 0.5, color);
        }
    }
}

/// Sutherland–Hodgman clip to the floorplan rectangle, so no mesh
/// vertex can land outside the card even for a marker centred on
/// its edge.
fn clip_polygon(points: &[Pos2], clip: Rect) -> Vec<Pos2> {
    let mut output: Vec<Pos2> = points
        .iter()
        .copied()
        .filter(|point| point.x.is_finite() && point.y.is_finite())
        .collect();
    // (axis, bound, keep greater-or-equal)
    for (axis, bound, keep_above) in [
        (0usize, clip.left(), true),
        (0, clip.right(), false),
        (1, clip.top(), true),
        (1, clip.bottom(), false),
    ] {
        if output.is_empty() {
            break;
        }
        let coordinate = |point: Pos2| if axis == 0 { point.x } else { point.y };
        let inside = |point: Pos2| {
            if keep_above {
                coordinate(point) >= bound
            } else {
                coordinate(point) <= bound
            }
        };
        let mut clipped = Vec::with_capacity(output.len() + 1);
        for (current, next) in output.iter().zip(output.iter().cycle().skip(1)) {
            let (current, next) = (*current, *next);
            if inside(current) {
                clipped.push(current);
            }
            if inside(current) != inside(next) {
                let span = coordinate(next) - coordinate(current);
                if span.abs() > f32::EPSILON {
                    let fraction = (bound - coordinate(current)) / span;
                    clipped.push(current + (next - current) * fraction);
                }
            }
        }
        output = clipped;
    }
    output
}

struct FloorplanGeometry {
    mesh: egui::Mesh,
    center: [f32; 2],
    /// Screen position of `center` (rect centre plus pan).
    origin: Pos2,
    scale: f32,
    entry_alphas: Vec<u8>,
    draw_order: Vec<usize>,
    // Read by the level-alpha regression test; rendering uses the
    // same values while building the mesh.
    #[cfg_attr(not(test), allow(dead_code))]
    join_alphas: Vec<u8>,
}

/// One ordered primitive of the shared floor-plan draw list, in
/// local plan X/Z metres. Colours and alphas are final; outline
/// widths and disc radii are screen points, matching the planner
/// at any projection scale. The planner projects fit-to-rect,
/// Map placed plans project through their world transform, and
/// both therefore paint identical geometry and shading.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FloorplanDrawItem {
    Fill {
        triangles: Vec<[[f32; 2]; 3]>,
        color: Color32,
    },
    Outline {
        ring: Vec<[f32; 2]>,
        width: f32,
        color: Color32,
    },
    Disc {
        center: [f32; 2],
        radius_points: f32,
        color: Color32,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct FloorplanDrawList {
    pub(crate) items: Vec<FloorplanDrawItem>,
    /// Local bounds: min X, min Z, max X, max Z. Includes join
    /// endpoints, collars and bridge/diamond extents whether or
    /// not those debug geometries are drawn, so toggling never
    /// rescales the plan and Map bounds cover the whole plan.
    // Read by parity tests; projections compute bounds from
    // `composed_bounds` before choosing scale.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) bounds: [f32; 4],
    pub(crate) entry_alphas: Vec<u8>,
    pub(crate) draw_order: Vec<usize>,
    pub(crate) join_alphas: Vec<u8>,
}

/// Local bounds of a composed plan, shared by planner fitting,
/// Map placed-plan bounds/hit/occlusion and snapshot origin.
pub(crate) fn composed_bounds(composed: &Composed) -> [f32; 4] {
    let mut bounds = [
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    let mut include = |point: [f32; 2], expand: f32| {
        bounds[0] = bounds[0].min(point[0] - expand);
        bounds[1] = bounds[1].min(point[1] - expand);
        bounds[2] = bounds[2].max(point[0] + expand);
        bounds[3] = bounds[3].max(point[1] + expand);
    };
    for entry in &composed.entries {
        if entry.unknown && entry.polygons.is_empty() {
            include([entry.position[0], entry.position[2]], 2.5);
        }
        for (exterior, _) in &entry.polygons {
            for point in exterior {
                include(*point, 0.0);
            }
        }
    }
    for join in &composed.joins {
        let expand = if join.vertical {
            0.55
        } else {
            join.width * 0.5
        };
        include([join.position[0], join.position[2]], expand);
        if let Some(endpoints) = join.endpoints {
            for point in endpoints {
                include(point, expand);
            }
        }
        for (exterior, _) in &join.collar {
            for point in exterior {
                include(*point, 0.0);
            }
        }
    }
    if bounds[0].is_finite() {
        bounds
    } else {
        [-2.5, -2.5, 2.5, 2.5]
    }
}

/// Half the rendered join width in points. Width itself is stored in
/// world metres, so a neck keeps the same physical size at every
/// floorplan scale; only a sub-point visibility floor is applied.
fn join_half_width_points(join: &Join, scale: f32) -> f32 {
    (join.width * scale * 0.5).max(1.0)
}

/// Vertical diamonds grow with the plan, but only modestly: a route
/// marker should stay readable on a whole-base plan without becoming
/// a room-sized shape when zoomed to one compartment. Debug only;
/// normal rendering draws no diamond.
fn diamond_radius_points(scale: f32) -> f32 {
    (scale * 0.55).clamp(3.5, 8.0)
}

/// Structural fill alpha for a level alpha: entries, collars and
/// debug bridges all shade identically, so a connector never
/// reads brighter than the pieces it connects. Overall bottom
/// level keeps a faint fill rather than hollow rooms.
fn structural_fill_alpha(level_alpha: u8, selected_level: Option<i32>, multi_level: bool) -> u8 {
    let subtracted = level_alpha.saturating_sub(105);
    if selected_level.is_none() && multi_level {
        subtracted.max(30)
    } else {
        subtracted
    }
}

fn point_in_polygon(point: [f32; 2], exterior: &[[f32; 2]], holes: &[Vec<[f32; 2]>]) -> bool {
    point_in_ring(point, exterior)
        && !holes.iter().any(|hole| {
            point_in_ring(point, hole)
                && !hole
                    .iter()
                    .zip(hole.iter().cycle().skip(1))
                    .any(|(a, b)| point_on_segment(point, *a, *b))
        })
}

/// Sutherland–Hodgman split of a convex piece by the infinite
/// line through `a`-`b`, returning both sides.
fn split_polygon_by_line(polygon: &[[f32; 2]], a: [f32; 2], b: [f32; 2]) -> Vec<Vec<[f32; 2]>> {
    let mut sides: Vec<Vec<[f32; 2]>> = Vec::new();
    for keep_positive in [true, false] {
        let mut output: Vec<[f32; 2]> = Vec::new();
        for (current, next) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
            let (current, next) = (*current, *next);
            let signed = |point: [f32; 2]| {
                let value = cross(a, b, point);
                if keep_positive { value } else { -value }
            };
            let (current_value, next_value) = (signed(current), signed(next));
            if current_value >= -1e-7 {
                output.push(current);
            }
            if (current_value >= -1e-7) != (next_value >= -1e-7) {
                let span = next_value - current_value;
                if span.abs() > f32::EPSILON {
                    let fraction = (0.0 - current_value) / span;
                    output.push([
                        current[0] + (next[0] - current[0]) * fraction,
                        current[1] + (next[1] - current[1]) * fraction,
                    ]);
                }
            }
        }
        output.dedup_by(|next, current| {
            (next[0] - current[0]).abs() <= 1e-7 && (next[1] - current[1]).abs() <= 1e-7
        });
        if output.len() >= 3 && ring_area(&output) > 1e-6 {
            sides.push(output);
        }
    }
    sides
}

fn segment_intersects_polygon(a: [f32; 2], b: [f32; 2], polygon: &[[f32; 2]]) -> bool {
    point_in_ring(a, polygon)
        || point_in_ring(b, polygon)
        || polygon
            .iter()
            .zip(polygon.iter().cycle().skip(1))
            .any(|(c, d)| segments_cross(a, b, *c, *d))
}

/// The part of a debug bridge quad not already covered by the
/// connected entry silhouettes or authored collars. Splitting
/// the convex quad by every obstacle edge line that crosses it
/// leaves convex pieces wholly inside or outside each obstacle,
/// so a centroid test discards exactly the covered area. Where
/// entry/collar geometry covers the connection, nothing extra
/// paints; silhouette gaps elsewhere stay visible by default
/// because bridges are off unless debug testing enables them.
fn bridge_gap_polygons(
    composed: &Composed,
    join: &Join,
    quad: &[[f32; 2]; 4],
) -> Vec<Vec<[f32; 2]>> {
    let quad_bounds = [
        quad.iter()
            .map(|point| point[0])
            .fold(f32::INFINITY, f32::min),
        quad.iter()
            .map(|point| point[1])
            .fold(f32::INFINITY, f32::min),
        quad.iter()
            .map(|point| point[0])
            .fold(f32::NEG_INFINITY, f32::max),
        quad.iter()
            .map(|point| point[1])
            .fold(f32::NEG_INFINITY, f32::max),
    ];
    let overlaps = |exterior: &[[f32; 2]]| {
        exterior.iter().any(|point| {
            point[0] >= quad_bounds[0] - 0.01
                && point[0] <= quad_bounds[2] + 0.01
                && point[1] >= quad_bounds[1] - 0.01
                && point[1] <= quad_bounds[3] + 0.01
        }) || quad.iter().any(|point| point_in_ring(*point, exterior))
    };
    let mut obstacles: Vec<&PolygonWithHoles> = Vec::new();
    match join.entries {
        Some((a, b)) => {
            for index in [a, b] {
                if let Some(entry) = composed.entries.get(index) {
                    obstacles.extend(
                        entry
                            .polygons
                            .iter()
                            .filter(|(exterior, _)| overlaps(exterior)),
                    );
                }
            }
        }
        None => {
            for entry in &composed.entries {
                obstacles.extend(
                    entry
                        .polygons
                        .iter()
                        .filter(|(exterior, _)| overlaps(exterior)),
                );
            }
        }
    }
    obstacles.extend(
        join.collar
            .iter()
            .filter(|(exterior, _)| overlaps(exterior)),
    );

    let mut pieces: Vec<Vec<[f32; 2]>> = vec![quad.to_vec()];
    for (exterior, holes) in obstacles {
        for ring in std::iter::once(exterior).chain(holes.iter()) {
            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                if !segment_intersects_polygon(*a, *b, quad) {
                    continue;
                }
                let mut split = Vec::new();
                for piece in pieces {
                    split.extend(split_polygon_by_line(&piece, *a, *b));
                }
                pieces = split;
                if pieces.is_empty() {
                    return Vec::new();
                }
            }
        }
        pieces.retain(|piece| {
            let centroid = [
                piece.iter().map(|point| point[0]).sum::<f32>() / piece.len() as f32,
                piece.iter().map(|point| point[1]).sum::<f32>() / piece.len() as f32,
            ];
            !point_in_polygon(centroid, exterior, holes)
        });
        if pieces.is_empty() {
            return Vec::new();
        }
    }
    pieces
}

/// Build the shared ordered draw list for a composed plan.
/// `scale` is screen points per local metre at the projection
/// that will paint it; it only sizes the debug bridge width
/// floor and diamond. Draw order is lower levels first, then
/// structural, joins, exterior, interior within a level.
pub(crate) fn floorplan_draw_list(
    composed: &Composed,
    selected_level: Option<i32>,
    scale: f32,
    joins: JoinVisibility,
) -> FloorplanDrawList {
    let bounds = composed_bounds(composed);
    let level_rank = |level: i32| {
        composed
            .levels
            .iter()
            .position(|candidate| *candidate == level)
            .unwrap_or(0)
    };
    // Entries and joins alike use their highest level, so a
    // connector shades with the highest piece it connects.
    let levels_alpha = |levels: &BTreeSet<i32>| {
        if let Some(level) = selected_level {
            return if levels.contains(&level) { 235 } else { 0 };
        }
        if composed.levels.len() <= 1 {
            return 235;
        }
        let rank = levels
            .iter()
            .map(|level| level_rank(*level))
            .max()
            .unwrap_or(0);
        let fraction = rank as f32 / (composed.levels.len() - 1) as f32;
        (55.0 + fraction * 180.0) as u8
    };
    let entry_alphas: Vec<u8> = composed
        .entries
        .iter()
        .map(|entry| levels_alpha(&entry.levels))
        .collect();
    let join_alphas: Vec<u8> = composed
        .joins
        .iter()
        .map(|join| levels_alpha(&join.levels))
        .collect();
    let multi_level = composed.levels.len() > 1;

    #[derive(Clone, Copy)]
    enum DrawItem {
        Entry(usize),
        Join(usize),
    }
    let mut items: Vec<(i32, u8, usize, DrawItem)> = Vec::new();
    for (index, entry) in composed.entries.iter().enumerate() {
        items.push((
            entry.levels.iter().next().copied().unwrap_or(0),
            entry.layer(),
            index,
            DrawItem::Entry(index),
        ));
    }
    for (index, join) in composed.joins.iter().enumerate() {
        items.push((
            join.levels.iter().next().copied().unwrap_or(0),
            1,
            composed.entries.len() + index,
            DrawItem::Join(index),
        ));
    }
    items.sort_by_key(|item| (item.0, item.1, item.2));
    let draw_order: Vec<usize> = items
        .iter()
        .filter_map(|item| match item.3 {
            DrawItem::Entry(index) => Some(index),
            DrawItem::Join(_) => None,
        })
        .collect();
    let has_shape = composed
        .entries
        .iter()
        .any(|entry| !entry.polygons.is_empty());

    let mut list = Vec::new();
    let push_polygons = |list: &mut Vec<FloorplanDrawItem>,
                         polygons: &Polygons,
                         fill: Color32,
                         outline: Color32| {
        for (exterior, holes) in polygons {
            let triangles = triangulate_polygon(exterior, holes);
            if !triangles.is_empty() {
                list.push(FloorplanDrawItem::Fill {
                    triangles,
                    color: fill,
                });
            }
            for ring in std::iter::once(exterior).chain(holes.iter()) {
                list.push(FloorplanDrawItem::Outline {
                    ring: ring.clone(),
                    width: 1.4,
                    color: outline,
                });
            }
        }
    };

    for (_, _, _, item) in items {
        match item {
            DrawItem::Entry(index) => {
                let entry = &composed.entries[index];
                let level_alpha = entry_alphas[index];
                if level_alpha == 0 {
                    continue;
                }
                let base = if entry.interior() {
                    crate::ui_polish::PINK()
                } else if entry.exterior() && !entry.hatch {
                    crate::ui_polish::GOLD()
                } else {
                    crate::ui_polish::ACCENT()
                };
                if entry.polygons.is_empty() {
                    // No placeholder marker for unknown or
                    // shapeless entries.
                    continue;
                }
                let fill_alpha = if entry.interior() {
                    let subtracted = level_alpha.saturating_sub(45);
                    if selected_level.is_none() && multi_level {
                        subtracted.max(30)
                    } else {
                        subtracted
                    }
                } else {
                    structural_fill_alpha(level_alpha, selected_level, multi_level)
                };
                push_polygons(
                    &mut list,
                    &entry.polygons,
                    alpha(base, fill_alpha),
                    alpha(base, level_alpha),
                );
            }
            DrawItem::Join(join_index) => {
                if composed.needs_reimport && !has_shape {
                    continue;
                }
                let join = &composed.joins[join_index];
                let join_alpha = join_alphas[join_index];
                if join_alpha == 0 {
                    continue;
                }
                let base = crate::ui_polish::ACCENT();
                let fill = alpha(
                    base,
                    structural_fill_alpha(join_alpha, selected_level, multi_level),
                );
                let outline = alpha(base, join_alpha);
                if join.vertical {
                    // Debug only: normal rendering has no
                    // vertical marker at all.
                    if !joins.vertical_diamonds {
                        continue;
                    }
                    let radius = diamond_radius_points(scale) / scale.max(0.01);
                    let center = [join.position[0], join.position[2]];
                    let diamond = vec![
                        [center[0], center[1] + radius],
                        [center[0] + radius, center[1]],
                        [center[0], center[1] - radius],
                        [center[0] - radius, center[1]],
                    ];
                    let fill_alpha = (join_alpha as u16 * 225 / 235) as u8;
                    list.push(FloorplanDrawItem::Fill {
                        triangles: triangulate_polygon(&diamond, &[]),
                        color: alpha(crate::ui_polish::GREEN(), fill_alpha),
                    });
                    list.push(FloorplanDrawItem::Outline {
                        ring: diamond,
                        width: 1.2,
                        color: alpha(Color32::WHITE, join_alpha),
                    });
                    list.push(FloorplanDrawItem::Disc {
                        center,
                        radius_points: 1.8,
                        color: alpha(Color32::WHITE, join_alpha),
                    });
                } else {
                    if joins.bridges {
                        // Debug gap filler only, clipped to the
                        // area entry/collar geometry does not
                        // already cover, structural shading, no
                        // white outline.
                        let [start, end] = join.endpoints.unwrap_or_else(|| {
                            let normal = [join.normal[0], join.normal[2]];
                            let length = normal[0].hypot(normal[1]);
                            let normal = if length > 0.01 {
                                [normal[0] / length, normal[1] / length]
                            } else {
                                [1.0, 0.0]
                            };
                            let centre = [join.position[0], join.position[2]];
                            [
                                [centre[0] - normal[0] * 0.8, centre[1] - normal[1] * 0.8],
                                [centre[0] + normal[0] * 0.8, centre[1] + normal[1] * 0.8],
                            ]
                        });
                        let direction = [end[0] - start[0], end[1] - start[1]];
                        let length = direction[0].hypot(direction[1]);
                        if length > 0.01 {
                            let side = [-direction[1] / length, direction[0] / length];
                            let half = join_half_width_points(join, scale) / scale.max(0.01);
                            let quad = [
                                [start[0] - side[0] * half, start[1] - side[1] * half],
                                [end[0] - side[0] * half, end[1] - side[1] * half],
                                [end[0] + side[0] * half, end[1] + side[1] * half],
                                [start[0] + side[0] * half, start[1] + side[1] * half],
                            ];
                            for piece in bridge_gap_polygons(composed, join, &quad) {
                                let triangles = triangulate_polygon(&piece, &[]);
                                if !triangles.is_empty() {
                                    list.push(FloorplanDrawItem::Fill {
                                        triangles,
                                        color: fill,
                                    });
                                }
                                list.push(FloorplanDrawItem::Outline {
                                    ring: piece,
                                    width: 1.4,
                                    color: outline,
                                });
                            }
                        }
                    }
                    if joins.collars {
                        push_polygons(&mut list, &join.collar, fill, outline);
                    }
                }
            }
        }
    }

    FloorplanDrawList {
        items: list,
        bounds,
        entry_alphas,
        draw_order,
        join_alphas,
    }
}

/// Paint a shared draw list through a local-to-screen projection
/// as one unfeathered mesh clipped to `clip`.
pub(crate) fn paint_draw_list(
    painter: &egui::Painter,
    clip: Rect,
    list: &FloorplanDrawList,
    project: impl Fn([f32; 2]) -> Pos2,
) {
    let mesh = draw_list_mesh(clip, list, project);
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

fn draw_list_mesh(
    clip: Rect,
    list: &FloorplanDrawList,
    project: impl Fn([f32; 2]) -> Pos2,
) -> egui::Mesh {
    let mut builder = FloorplanMesh::new(clip);
    for item in &list.items {
        match item {
            FloorplanDrawItem::Fill { triangles, color } => {
                for triangle in triangles {
                    let points: Vec<Pos2> = triangle.iter().map(|point| project(*point)).collect();
                    builder.add_polygon(&points, *color);
                }
            }
            FloorplanDrawItem::Outline { ring, width, color } => {
                let points: Vec<Pos2> = ring.iter().map(|point| project(*point)).collect();
                builder.add_ring(&points, *width, *color);
            }
            FloorplanDrawItem::Disc {
                center,
                radius_points,
                color,
            } => {
                builder.add_disc(project(*center), *radius_points, *color);
            }
        }
    }
    builder.mesh
}

/// Planner projection of the shared draw list: fit the composed
/// bounds into `rect`, pan/zoom when expanded.
fn floorplan_geometry(
    composed: &Composed,
    rect: Rect,
    selected_level: Option<i32>,
    pan: [f32; 2],
    zoom: f32,
    joins: JoinVisibility,
) -> FloorplanGeometry {
    let bounds = composed_bounds(composed);
    let span = [
        (bounds[2] - bounds[0]).max(5.0),
        (bounds[3] - bounds[1]).max(5.0),
    ];
    let scale = (((rect.width() - 24.0) / span[0]).min((rect.height() - 24.0) / span[1])).max(0.01)
        * zoom.clamp(0.1, 40.0);
    let center = [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5];
    let origin = rect.center() + egui::vec2(pan[0], pan[1]);
    let project = |point: [f32; 2]| {
        origin
            + egui::vec2(
                (point[0] - center[0]) * scale,
                -(point[1] - center[1]) * scale,
            )
    };
    let list = floorplan_draw_list(composed, selected_level, scale, joins);
    let mesh = draw_list_mesh(rect, &list, project);
    FloorplanGeometry {
        mesh,
        center,
        origin,
        scale,
        entry_alphas: list.entry_alphas,
        draw_order: list.draw_order,
        join_alphas: list.join_alphas,
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ControlLayout {
    height: f32,
    checkbox_row: usize,
    add_to_map_row: Option<usize>,
    omitted_row: Option<usize>,
    debug_row: Option<usize>,
}

fn measured_text(ui: &egui::Ui, text: &str, style: egui::TextStyle, strong: bool) -> egui::Vec2 {
    let mut font = style.resolve(ui.style());
    if strong {
        // egui has no separate bold face in the default font set; the
        // strong modifier does not change the measured advance here.
        font.size *= 1.0;
    }
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, Color32::WHITE)
        .size()
}

/// Reserve the actual wrapped control rows before allocating the
/// plan. `height` in `show` is therefore the total height, including
/// Level, its slider, Show Interior and the optional omitted badge.
/// The slider is measured at its preferred compact rail width: in a
/// wrapped row it does not shrink merely to pull the checkbox up.
fn control_layout(
    ui: &egui::Ui,
    width: f32,
    level_count: usize,
    omitted: usize,
    debug_toggles: bool,
    add_to_map: bool,
) -> ControlLayout {
    let spacing = ui.spacing().item_spacing;
    let width = width.max(1.0);
    let level_label = measured_text(ui, "Level", egui::TextStyle::Small, false);
    let widest_level = format!("Level {}", level_count.max(1));
    let level_value_width = measured_text(ui, "Overall", egui::TextStyle::Body, true)
        .x
        .max(measured_text(ui, &widest_level, egui::TextStyle::Body, true).x)
        .max(crate::ui_polish::text_width(ui, "Level 99"));
    let slider_preferred = crate::ui_polish::COMPACT_SLIDER_WIDTH + spacing.x + level_value_width;
    let level_group = level_label.x + spacing.x + slider_preferred;
    let checkbox_text = measured_text(ui, "Show Interior", egui::TextStyle::Body, false);
    let checkbox_width = ui.spacing().icon_width + ui.spacing().icon_spacing + checkbox_text.x;
    let debug_widths: Vec<f32> = if debug_toggles {
        ["Join Bridges", "Join Collars", "Vertical Diamonds"]
            .iter()
            .map(|label| {
                ui.spacing().icon_width
                    + ui.spacing().icon_spacing
                    + measured_text(ui, label, egui::TextStyle::Body, false).x
            })
            .collect()
    } else {
        Vec::new()
    };
    let omitted_width = (omitted > 0).then(|| {
        measured_text(
            ui,
            &format!("{omitted} Omitted"),
            egui::TextStyle::Small,
            true,
        )
        .x + crate::ui_polish::BADGE_HORIZONTAL_PADDING
    });

    let add_to_map_width = add_to_map.then(|| {
        measured_text(ui, "Add to Map", egui::TextStyle::Button, false).x
            + ui.spacing().button_padding.x * 2.0
    });
    let mut rows: Vec<Vec<f32>> = Vec::new();
    let mut add_to_map_row = None;
    let mut omitted_row = None;
    let mut debug_row = None;
    let place = |rows: &mut Vec<Vec<f32>>, item_width: f32| -> usize {
        if let Some(row) = rows.last_mut() {
            let used: f32 = row.iter().sum::<f32>() + spacing.x * row.len() as f32;
            if used + item_width <= width {
                row.push(item_width);
                return rows.len() - 1;
            }
        }
        rows.push(vec![item_width.min(width)]);
        rows.len() - 1
    };
    place(&mut rows, level_group);
    let checkbox_row = place(&mut rows, checkbox_width);
    if let Some(add_to_map_width) = add_to_map_width {
        add_to_map_row = Some(place(&mut rows, add_to_map_width));
    }
    if let Some(omitted_width) = omitted_width {
        omitted_row = Some(place(&mut rows, omitted_width));
    }
    if !debug_widths.is_empty() {
        // The debug toggles are their own left-aligned row under
        // the ordinary controls, wrapping only at narrow widths.
        if rows.last().is_some_and(|row| !row.is_empty()) {
            rows.push(Vec::new());
        }
        for item_width in &debug_widths {
            let row = place(&mut rows, *item_width);
            debug_row.get_or_insert(row);
        }
    }

    let body_height = measured_text(ui, "Overall", egui::TextStyle::Body, true).y;
    let small_height = measured_text(ui, "Level", egui::TextStyle::Small, false).y;
    let mut row_height = ui
        .spacing()
        .interact_size
        .y
        .max(body_height)
        .max(small_height + 6.0);
    // At widths too narrow for the minimum rail plus its side label,
    // the label wraps beside the rail; reserve those extra lines.
    let label_space =
        (width - level_label.x - spacing.x * 2.0 - crate::ui_polish::SLIDER_MIN_WIDTH).max(20.0);
    if level_group > width && level_value_width > label_space {
        let lines = (level_value_width / label_space).ceil();
        row_height = row_height.max(body_height * lines);
    }
    if checkbox_width > width {
        let text_space = (width - ui.spacing().icon_width - ui.spacing().icon_spacing).max(20.0);
        let lines = (checkbox_text.x / text_space).ceil();
        row_height = row_height.max(body_height * lines);
    }
    for label in ["Join Bridges", "Join Collars", "Vertical Diamonds"] {
        if !debug_toggles {
            break;
        }
        let text = measured_text(ui, label, egui::TextStyle::Body, false);
        let item_width = ui.spacing().icon_width + ui.spacing().icon_spacing + text.x;
        if item_width > width {
            let text_space =
                (width - ui.spacing().icon_width - ui.spacing().icon_spacing).max(20.0);
            let lines = (text.x / text_space).ceil();
            row_height = row_height.max(body_height * lines);
        }
    }
    let row_count = rows.len();
    ControlLayout {
        height: row_height * row_count as f32 + spacing.y * row_count.saturating_sub(1) as f32,
        checkbox_row,
        add_to_map_row,
        omitted_row,
        debug_row,
    }
}

/// Total height for a desired plan height at the current width,
/// reserving the widest control arrangement (including the omitted badge).
pub fn total_height(ui: &egui::Ui, plan_height: f32) -> f32 {
    plan_height
        + ui.spacing().item_spacing.y
        + control_layout(ui, ui.available_width(), 99, 9999, false, false).height
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
struct ShowLayout {
    total: Rect,
    plan: Rect,
    controls: Rect,
    checkbox: Rect,
    expand_button: Rect,
    debug_toggles: Rect,
    add_to_map: Rect,
    add_to_map_clicked: bool,
}
impl Default for ShowLayout {
    fn default() -> Self {
        Self {
            total: Rect::NOTHING,
            plan: Rect::NOTHING,
            controls: Rect::NOTHING,
            checkbox: Rect::NOTHING,
            expand_button: Rect::NOTHING,
            debug_toggles: Rect::NOTHING,
            add_to_map: Rect::NOTHING,
            add_to_map_clicked: false,
        }
    }
}

/// Draw the floorplan plus its Overall/level slider. The caller owns
/// the selection state so Saved Bases, Base Sharing and the planner
/// floating preview each keep their own. `height` is the total
/// allocated height, including the controls below the plan.
#[allow(clippy::too_many_arguments)] // preview inputs mirror compose plus caller omissions
pub fn show(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    free_placements: &[FreePlacement],
    state: &mut FloorplanState,
    height: f32,
    floorplan_version: u64,
    // Pieces the caller excluded before composing, counted in
    // the same omitted badge.
    extra_omitted: usize,
) {
    show_with_layout(
        ui,
        pieces,
        placements,
        attachments,
        free_placements,
        state,
        height,
        floorplan_version,
        extra_omitted,
        false,
        false,
        false,
    );
}

/// `show` with a top-right Expand/Minimise button. Expanded, the
/// plan drag-pans and scroll-zooms; the caller sizes the allocated
/// rect to its viewport while `state.expanded` and handles Escape.
#[allow(clippy::too_many_arguments)] // see show
pub fn show_expandable(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    free_placements: &[FreePlacement],
    state: &mut FloorplanState,
    height: f32,
    floorplan_version: u64,
    extra_omitted: usize,
    // Settings → Debug gate: expanded, the join debug toggle row
    // shows and gates join geometry; collapsed, nothing changes.
    debug_toggles: bool,
    // Show the Add to Map button in the controls row under the
    // plan, in both the floating preview and the expanded view.
    // Returns true on the frame it is clicked. The caller hides
    // it for an empty plan.
    add_to_map: bool,
) -> bool {
    show_with_layout(
        ui,
        pieces,
        placements,
        attachments,
        free_placements,
        state,
        height,
        floorplan_version,
        extra_omitted,
        true,
        debug_toggles,
        add_to_map,
    )
    .add_to_map_clicked
}

#[allow(clippy::too_many_arguments)] // see show
fn show_with_layout(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    free_placements: &[FreePlacement],
    state: &mut FloorplanState,
    height: f32,
    floorplan_version: u64,
    extra_omitted: usize,
    expandable: bool,
    debug_toggles: bool,
    add_to_map: bool,
) -> ShowLayout {
    let composed = compose(
        pieces,
        placements,
        attachments,
        free_placements,
        state.show_interior,
        floorplan_version,
    );
    if placements.is_empty() && attachments.is_empty() && free_placements.is_empty() {
        return ShowLayout::default();
    }
    if state
        .selected_level
        .is_some_and(|level| !composed.levels.contains(&level))
    {
        state.selected_level = None;
    }
    let selected_level = state.selected_level;
    // Debug join toggles apply only to the expanded planner floor
    // plan; every other surface and the collapsed preview render
    // exactly as before.
    let debug_toggles = expandable && state.expanded && debug_toggles;
    let width = ui.available_width().max(1.0);
    let omitted = composed.omitted + extra_omitted;
    let controls = control_layout(
        ui,
        width,
        composed.levels.len(),
        omitted,
        debug_toggles,
        add_to_map,
    );
    let gap = ui.spacing().item_spacing.y;
    let total_height = height.max(controls.height + gap + 1.0);
    let plan_height = (total_height - controls.height - gap).max(1.0);
    let (total_rect, _) =
        ui.allocate_exact_size(egui::vec2(width, total_height), egui::Sense::hover());
    let rect = Rect::from_min_size(total_rect.min, egui::vec2(width, plan_height));
    let controls_rect = Rect::from_min_size(
        egui::pos2(total_rect.left(), rect.bottom() + gap),
        egui::vec2(width, controls.height),
    );
    let sense = if expandable && state.expanded {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let response = ui.interact(rect, ui.id().with("floorplan-plan"), sense);
    if expandable && state.expanded {
        if response.dragged() {
            let delta = response.drag_delta();
            state.pan[0] += delta.x;
            state.pan[1] += delta.y;
        }
        if response.hovered() {
            let scroll = ui.ctx().input(|input| input.smooth_scroll_delta.y);
            if scroll != 0.0
                && let Some(pointer) = response.hover_pos()
            {
                let old_zoom = state.zoom;
                state.zoom = (state.zoom * (scroll * 0.002).exp()).clamp(0.25, 20.0);
                let factor = state.zoom / old_zoom;
                // Keep the world point under the pointer fixed.
                let offset = pointer - rect.center();
                state.pan[0] = offset.x - (offset.x - state.pan[0]) * factor;
                state.pan[1] = offset.y - (offset.y - state.pan[1]) * factor;
            }
        }
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        crate::ui_polish::CARD_RADIUS,
        crate::ui_polish::TEXT_EDIT_FILL(),
    );

    let FloorplanGeometry {
        mesh,
        center,
        origin,
        scale,
        entry_alphas,
        draw_order,
        ..
    } = floorplan_geometry(
        &composed,
        rect,
        selected_level,
        if expandable && state.expanded {
            state.pan
        } else {
            [0.0, 0.0]
        },
        if expandable && state.expanded {
            state.zoom
        } else {
            1.0
        },
        if debug_toggles {
            state.join_visibility()
        } else {
            JoinVisibility::NORMAL
        },
    );
    if !mesh.indices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }

    if composed.needs_reimport {
        let has_shape = composed
            .entries
            .iter()
            .any(|entry| !entry.polygons.is_empty());
        crate::ui_polish::painted_label(
            &painter,
            if has_shape {
                rect.left_top() + egui::vec2(8.0, 8.0)
            } else {
                rect.center()
            },
            if has_shape {
                egui::Align2::LEFT_TOP
            } else {
                egui::Align2::CENTER_CENTER
            },
            "Reimport Builder Catalogue",
            crate::ui_polish::diagram_font(ui, 0.72),
            crate::ui_polish::GOLD(),
            (rect.width() - 16.0).max(1.0),
        );
    }
    if response.hovered()
        && let Some(pointer) = response.hover_pos()
    {
        let world = [
            center[0] + (pointer.x - origin.x) / scale,
            center[1] - (pointer.y - origin.y) / scale,
        ];
        // Hover follows reverse draw order, including hatch,
        // bulkhead and ladder entries.
        let unknown_radius = (scale * 1.1).clamp(3.0, 9.0) / scale;
        if let Some(entry) = draw_order.iter().rev().find_map(|index| {
            let entry = &composed.entries[*index];
            (entry_alphas[*index] > 0
                && (point_in_entry(entry, world)
                    || (entry.unknown
                        && entry.polygons.is_empty()
                        && (world[0] - entry.position[0]).hypot(world[1] - entry.position[2])
                            < unknown_radius)))
                .then_some(entry)
        }) {
            response.clone().hover_text_once(entry.name.clone());
        }
    }

    let mut expand_button = Rect::NOTHING;
    if expandable {
        expand_button = Rect::from_min_size(
            egui::pos2(rect.right() - 36.0, rect.top() + 8.0),
            egui::vec2(28.0, 28.0),
        );
        let button = ui
            .interact(
                expand_button,
                ui.id().with("floorplan-expand"),
                egui::Sense::click(),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if state.expanded { "Minimise" } else { "Expand" });
        let fill = if button.hovered() {
            crate::ui_polish::WIDGET_HOVER_FILL()
        } else {
            crate::ui_polish::WIDGET_FILL()
        };
        painter.rect(
            expand_button,
            crate::ui_polish::CARD_RADIUS,
            fill,
            egui::Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()),
            egui::StrokeKind::Inside,
        );
        // Drawn corner brackets: outward to expand, inward to
        // minimise. No font glyph is guaranteed for either.
        let c = expand_button.center();
        let stroke = egui::Stroke::new(1.8_f32, crate::ui_polish::TEXT());
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let (outer, inner) = if state.expanded {
                (4.0, 8.0)
            } else {
                (8.0, 4.0)
            };
            let corner = c + egui::vec2(sx * outer, sy * outer);
            painter.line_segment([corner, c + egui::vec2(sx * inner, sy * outer)], stroke);
            painter.line_segment([corner, c + egui::vec2(sx * outer, sy * inner)], stroke);
        }
        if button.clicked() {
            state.toggle_expanded();
        }
    }

    let mut checkbox_rect = Rect::NOTHING;
    let mut debug_toggles_rect = Rect::NOTHING;
    let mut add_to_map_rect = Rect::NOTHING;
    let mut add_to_map_clicked = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(controls_rect), |ui| {
        ui.set_clip_rect(controls_rect);
        let mut row = 0usize;
        let mut start_row = |ui: &mut egui::Ui, target: usize| {
            while row < target {
                ui.end_row();
                row += 1;
            }
        };
        ui.horizontal_wrapped(|ui| {
            crate::ui_polish::field_label(ui, "Level");
            let mut selection = state
                .selected_level
                .and_then(|level| {
                    composed
                        .levels
                        .iter()
                        .position(|candidate| *candidate == level)
                        .map(|index| index + 1)
                })
                .unwrap_or(0);
            let label = if selection == 0 {
                "Overall".to_owned()
            } else {
                format!("Level {selection}")
            };
            let slider = egui::Slider::new(&mut selection, 0..=composed.levels.len())
                .show_value(false)
                .step_by(1.0);
            crate::ui_polish::compact_slider_with_side_label(
                ui,
                slider,
                &label,
                crate::ui_polish::text_width(ui, "Level 99"),
                "base-floorplan-level",
            );
            state.selected_level = selection
                .checked_sub(1)
                .and_then(|index| composed.levels.get(index).copied());
            start_row(ui, controls.checkbox_row);
            checkbox_rect = ui.checkbox(&mut state.show_interior, "Show Interior").rect;
            if add_to_map {
                if let Some(add_to_map_row) = controls.add_to_map_row {
                    start_row(ui, add_to_map_row);
                }
                // In the controls row, left-aligned with Level and
                // Show Interior: inside the floating preview card
                // when collapsed, and clear of the bottom-right
                // game switcher when expanded.
                let button = ui
                    .button("Add to Map")
                    .hover_text_once(
                        "Place a frozen copy of the current plan on the Map at its centre",
                    );
                add_to_map_rect = button.rect;
                add_to_map_clicked = button.clicked();
            }
            if omitted > 0 {
                if let Some(omitted_row) = controls.omitted_row {
                    start_row(ui, omitted_row);
                }
                crate::ui_polish::badge_hover(
                    ui,
                    &format!("{omitted} Omitted"),
                    crate::ui_polish::GOLD(),
                    "Pieces omitted from this preview: no modelled position, missing parent, or over the preview limit.",
                );
            }
            if debug_toggles {
                if let Some(debug_row) = controls.debug_row {
                    start_row(ui, debug_row);
                }
                for (value, label) in [
                    (&mut state.show_join_bridges, "Join Bridges"),
                    (&mut state.show_join_collars, "Join Collars"),
                    (&mut state.show_vertical_diamonds, "Vertical Diamonds"),
                ] {
                    let rect = ui.checkbox(value, label).rect;
                    debug_toggles_rect = if debug_toggles_rect == Rect::NOTHING {
                        rect
                    } else {
                        debug_toggles_rect.union(rect)
                    };
                }
            }
        });
    });
    ShowLayout {
        total: total_rect,
        plan: rect,
        controls: controls_rect,
        checkbox: checkbox_rect,
        expand_button,
        debug_toggles: debug_toggles_rect,
        add_to_map: add_to_map_rect,
        add_to_map_clicked,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_planner_rules::{Connector, Floorplan, FloorplanPolygon};

    fn piece(tech: &str, group: &str, kind: &str) -> Piece {
        Piece {
            tech: tech.into(),
            name: tech.into(),
            builder_group: group.into(),
            kind: kind.into(),
            grid_cells: if kind == "base_cell" {
                vec![[0, 0, 0]]
            } else {
                Vec::new()
            },
            bounds: [-2.5, -1.75, -2.5, 2.5, 1.75, 2.5],
            connectors: vec![Connector {
                position: [2.5, 0.0, 0.0],
                normal: [1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            floorplan: Floorplan {
                polygons: vec![FloorplanPolygon {
                    exterior: vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
                    holes: Vec::new(),
                }],
                ports: vec![Connector {
                    position: [2.5, 0.0, 0.0],
                    normal: [1, 0, 0],
                    kind: "connection".into(),
                    ..Default::default()
                }],
                y_bounds: [-1.75, 1.75],
            },
            ..Default::default()
        }
    }

    fn placed(id: u64, tech: &str, position: [f32; 3], yaw: u8) -> Placement {
        Placement {
            id,
            base_id: 1,
            tech: tech.into(),
            position,
            yaw,
            ..Default::default()
        }
    }

    fn compose_current(
        pieces: &(impl PieceLookup + ?Sized),
        placements: &[Placement],
        attachments: &[Attachment],
        show_interior: bool,
    ) -> Composed {
        compose(
            pieces,
            placements,
            attachments,
            &[],
            show_interior,
            FLOORPLAN_VERSION,
        )
    }

    #[test]
    fn free_placements_use_quaternion_level_and_interior_visibility() {
        use crate::base_planner_rules::{axis_angle_quaternion, multiply_quaternions};
        let mut interior = piece("Fabricator", "InteriorModules", "module");
        interior.floorplan.polygons[0].exterior =
            vec![[0.0, 0.0], [2.0, 0.0], [2.0, 1.0], [0.0, 1.0]];
        interior.floorplan.y_bounds = [0.0, 2.0];
        let exterior = piece("SolarPanel", "ExteriorModules", "exterior");
        let mut missing = piece("MissingShape", "ExteriorModules", "exterior");
        missing.floorplan.polygons.clear();
        let pieces = vec![interior, exterior, missing];
        let rotation = multiply_quaternions(
            axis_angle_quaternion([0.0, 1.0, 0.0], 90.0),
            axis_angle_quaternion([1.0, 0.0, 0.0], 90.0),
        );
        let free = vec![
            FreePlacement {
                id: 10,
                base_id: 1,
                tech: "Fabricator".into(),
                position: [10.0, CELL_SIZE[1], 20.0],
                rotation,
                ..Default::default()
            },
            FreePlacement {
                id: 11,
                base_id: 1,
                tech: "SolarPanel".into(),
                position: [0.0, 0.0, 8.0],
                ..Default::default()
            },
            FreePlacement {
                id: 12,
                base_id: 1,
                tech: "MissingShape".into(),
                position: [5.0, 0.0, 8.0],
                ..Default::default()
            },
            FreePlacement {
                id: 13,
                base_id: 1,
                tech: "UnknownModdedPiece".into(),
                position: [7.0, 0.0, 8.0],
                ..Default::default()
            },
        ];
        let hidden = compose(&pieces, &[], &[], &free, false, FLOORPLAN_VERSION);
        assert!(
            !hidden
                .entries
                .iter()
                .any(|entry| entry.tech == "Fabricator")
        );
        assert!(
            hidden
                .entries
                .iter()
                .any(|entry| entry.tech == "SolarPanel")
        );
        let missing = hidden
            .entries
            .iter()
            .find(|entry| entry.tech == "MissingShape")
            .unwrap();
        assert!(missing.unknown && missing.missing_shape && missing.polygons.is_empty());
        let unknown = hidden
            .entries
            .iter()
            .find(|entry| entry.tech == "UnknownModdedPiece")
            .expect("unknown free placement marker stays visible without Show Interior");
        assert!(unknown.unknown && unknown.polygons.is_empty());
        assert_eq!(unknown.position, [7.0, 0.0, 8.0]);
        assert!(!unknown.interior());
        // Unknown/modded pieces in a current catalogue must not
        // demand a reimport that cannot fix them.
        assert!(!hidden.needs_reimport);
        let geometry = floorplan_geometry(
            &hidden,
            Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0)),
            None,
            [0.0, 0.0],
            1.0,
            JoinVisibility::ALL,
        );
        assert!(!geometry.mesh.indices.is_empty());

        let shown = compose(&pieces, &[], &[], &free, true, FLOORPLAN_VERSION);
        let fabricator = shown
            .entries
            .iter()
            .find(|entry| entry.tech == "Fabricator")
            .unwrap();
        assert!(fabricator.levels.contains(&1), "{:?}", fabricator.levels);
        let points = &fabricator.polygons[0].0;
        // Local [2, centre-y 1, 1] through pitch then yaw projects
        // to plan [10 + 1, 20 - 2].
        assert!(
            points
                .iter()
                .any(|point| (point[0] - 11.0).abs() < 0.001 && (point[1] - 18.0).abs() < 0.001),
            "{points:?}"
        );
    }

    #[test]
    fn compose_includes_exterior_excludes_interiors_and_pairs_ports() {
        let mut corridor = piece("BaseCorridorI", "BasePieces", "base_cell");
        corridor.floorplan.ports = vec![
            Connector {
                position: [-2.5, 0.0, 0.0],
                normal: [-1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            },
            Connector {
                position: [0.0, 1.75, 0.0],
                normal: [0, 1, 0],
                kind: "connection".into(),
                ..Default::default()
            },
        ];
        corridor.connectors = corridor.floorplan.ports.clone();
        let mut upper = piece("BaseCorridorI", "BasePieces", "base_cell");
        upper.floorplan.ports = vec![Connector {
            position: [0.0, -1.75, 0.0],
            normal: [0, -1, 0],
            kind: "connection".into(),
            ..Default::default()
        }];
        // Same tech in the catalog resolves to the first record, so use
        // distinct techs for the vertical pair in this fixture.
        upper.connectors = upper.floorplan.ports.clone();
        upper.tech = "BaseCorridorUpper".into();
        let pieces = vec![
            piece("BaseRoom", "BasePieces", "base_cell"),
            corridor,
            upper,
            piece("SolarPanel", "ExteriorModules", "exterior"),
            piece("Radio", "InteriorModules", "module"),
        ];
        let placements = vec![
            placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0),
            placed(2, "BaseCorridorI", [5.0, 0.0, 0.0], 0),
            placed(3, "BaseCorridorUpper", [5.0, CELL_SIZE[1], 0.0], 0),
            placed(4, "SolarPanel", [0.0, 3.5, 8.0], 0),
            placed(5, "Radio", [0.0, 0.0, 0.0], 0),
            placed(6, "ModdedPiece", [20.0, 0.0, 0.0], 0),
        ];
        let composed = compose_current(&pieces, &placements, &[], false);
        assert_eq!(composed.entries.len(), 5);
        assert!(composed.entries.iter().any(|entry| entry.exterior()));
        assert!(composed.entries.iter().any(|entry| entry.unknown));
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.joins.len(), 2);
        assert_eq!(
            composed.joins.iter().filter(|join| join.vertical).count(),
            1
        );
        let vertical = composed.joins.iter().find(|join| join.vertical).unwrap();
        assert_eq!(vertical.levels, BTreeSet::from([0, 1]));
    }

    #[test]
    fn triangulate_keeps_moonpool_hole_unfilled() {
        let exterior = vec![[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0]];
        let hole = vec![[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]];
        let triangles = triangulate_polygon(&exterior, &[hole]);
        let area: f32 = triangles
            .iter()
            .map(|triangle| signed_area(triangle).abs())
            .sum();
        assert!((area - 12.0).abs() < 0.01, "area {area}");
        assert!(triangles.iter().all(|triangle| !point_in_triangle(
            [0.0, 0.0],
            triangle[0],
            triangle[1],
            triangle[2]
        ) || signed_area(triangle).abs() < 0.01));
    }

    #[test]
    fn triangulate_vertex_on_ear_diagonal_blocks_that_ear() {
        // The notch vertex lies exactly on the (0,0)-(2,2) ear
        // diagonal. Clipping that ear overlaps the notch and the
        // area validation would discard the whole fill, which is
        // how east-facing room collars and X/T corridors lost
        // their fill while keeping their outline.
        let exterior = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [1.0, 1.0], [0.0, 2.0]];
        let triangles = triangulate_polygon(&exterior, &[]);
        assert!(!triangles.is_empty());
        let area: f32 = triangles
            .iter()
            .map(|triangle| signed_area(triangle).abs())
            .sum();
        assert!((area - 3.0).abs() < 0.01, "area {area}");
        // A vertex coincident with an ear corner (bridged-hole
        // repeats) must not block the ear.
        assert!(!point_in_triangle(
            [0.0, 0.0],
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 2.0]
        ));
        assert!(point_in_triangle(
            [1.0, 1.0],
            [0.0, 0.0],
            [2.0, 0.0],
            [2.0, 2.0]
        ));
    }

    fn shaped_piece(
        tech: &str,
        cells: Vec<[i32; 3]>,
        exterior: Vec<[f32; 2]>,
        connectors: Vec<Connector>,
    ) -> Piece {
        let mut piece = piece(tech, "BasePieces", "base_cell");
        piece.grid_cells = cells;
        piece.floorplan.polygons = vec![FloorplanPolygon {
            exterior,
            holes: Vec::new(),
        }];
        piece.connectors = connectors.clone();
        piece.floorplan.ports = connectors;
        piece
    }

    fn connector(position: [f32; 3], normal: [i32; 3]) -> Connector {
        Connector {
            position,
            normal,
            kind: "connection".into(),
            ..Default::default()
        }
    }

    #[test]
    fn screenshot_base_joins_reach_silhouettes_without_stacked_diamond() {
        let large_cells: Vec<[i32; 3]> = (0..6)
            .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
            .collect();
        let large = shaped_piece(
            "BaseLargeRoom",
            large_cells,
            vec![
                [-1.68, -1.72],
                [26.68, -1.72],
                [26.68, 11.72],
                [-1.68, 11.72],
            ],
            vec![
                connector([27.5, 0.0, 5.0], [1, 0, 0]),
                connector([-2.5, 0.0, 5.0], [-1, 0, 0]),
                connector([10.0, 0.0, -2.5], [0, 0, -1]),
            ],
        );
        let moonpool = shaped_piece(
            "BaseMoonpool",
            (0..4)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![
                [-1.08, -1.26],
                [16.08, -1.26],
                [16.08, 11.26],
                [-1.08, 11.26],
            ],
            vec![connector([-2.5, 0.0, 5.0], [-1, 0, 0])],
        );
        let observatory = shaped_piece(
            "BaseObservatory",
            vec![[0, 0, 0]],
            vec![[-2.69, -2.91], [2.5, -2.91], [2.5, 2.91], [-2.69, 2.91]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        let mut room = shaped_piece(
            "BaseRoom",
            (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            vec![connector([5.0, 0.0, 12.5], [0, 0, 1])],
        );
        room.walls = vec![connector([10.0, 0.0, 5.0], [1, 0, 0])];
        let mut hatch = piece("BaseHatch", "BasePieces", "face");
        hatch.occupancy = "wall".into();
        hatch
            .extra
            .insert("face_type".into(), serde_json::json!("Hatch"));
        let pieces = vec![large, moonpool, observatory, room, hatch];
        let placements = vec![
            placed(1, "BaseLargeRoom", [0.0, 0.0, 0.0], 0),
            placed(2, "BaseLargeRoom", [0.0, CELL_SIZE[1], 0.0], 0),
            placed(3, "BaseMoonpool", [30.0, 0.0, 0.0], 0),
            placed(4, "BaseObservatory", [-5.0, 0.0, 5.0], 0),
            placed(5, "BaseRoom", [5.0, 0.0, -15.0], 0),
        ];
        let attachments = vec![Attachment {
            id: 1,
            parent_id: 5,
            tech: "BaseHatch".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let composed = compose_current(&pieces, &placements, &attachments, false);
        assert!(!composed.needs_reimport);
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.joins.len(), 3, "{:?}", composed.joins);
        assert!(
            composed
                .entries
                .iter()
                .any(|entry| entry.tech == "BaseHatch"
                    && entry.exterior()
                    && !entry.polygons.is_empty())
        );
        assert_eq!(
            composed.joins.iter().filter(|join| join.vertical).count(),
            0,
            "stacked Large Rooms without a ladder have no vertical route"
        );
        let moonpool_join = composed
            .joins
            .iter()
            .find(|join| (join.position[0] - 27.5).abs() < 0.01)
            .unwrap();
        let endpoints = moonpool_join.endpoints.unwrap();
        assert!((26.4..=26.68).contains(&endpoints[0][0]), "{endpoints:?}");
        assert!((28.92..=29.1).contains(&endpoints[1][0]), "{endpoints:?}");
    }

    #[test]
    fn neck_width_uses_narrower_silhouette_and_clamps() {
        let rectangle = |tech: &str, half_width: f32, connector_x: f32, normal: [i32; 3]| {
            shaped_piece(
                tech,
                vec![[0, 0, 0]],
                vec![
                    [-2.5, -half_width],
                    [2.5, -half_width],
                    [2.5, half_width],
                    [-2.5, half_width],
                ],
                vec![connector([connector_x, 0.0, 0.0], normal)],
            )
        };
        // A 2 m opening against a 4 m opening keeps the narrower
        // 2 m; a 1 m opening is raised to the 1.6 m minimum and two
        // wide rooms are capped at 3.6 m.
        for (a_width, b_width, expected) in [(1.0, 2.0, 2.0), (0.5, 2.0, 1.6), (5.0, 5.0, 3.6)] {
            let pieces = vec![
                rectangle("A", a_width, 2.5, [1, 0, 0]),
                rectangle("B", b_width, -2.5, [-1, 0, 0]),
            ];
            let composed = compose_current(
                &pieces,
                &[
                    placed(1, "A", [0.0, 0.0, 0.0], 0),
                    placed(2, "B", [5.0, 0.0, 0.0], 0),
                ],
                &[],
                false,
            );
            assert_eq!(composed.joins.len(), 1, "{a_width} {b_width}");
            let join = &composed.joins[0];
            assert!(
                (join.width - expected).abs() < 0.01,
                "{a_width} {b_width}: width {} expected {expected}",
                join.width
            );
            let endpoints = join.endpoints.unwrap();
            let length =
                (endpoints[1][0] - endpoints[0][0]).hypot(endpoints[1][1] - endpoints[0][1]);
            assert!(length <= 0.31, "overlapping neck length {length}");
        }

        // Compartment to room and Observatory to compartment both
        // derive from the narrower compartment cross-section, then
        // clamp to the ordinary maximum.
        let corridor = shaped_piece(
            "BaseCorridorI",
            vec![[0, 0, 0]],
            vec![[-1.71, -3.13], [1.71, -3.13], [1.71, 3.13], [-1.71, 3.13]],
            vec![connector([0.0, 0.0, 2.5], [0, 0, 1])],
        );
        let room = shaped_piece(
            "BaseRoom",
            (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            vec![connector([5.0, 0.0, -2.5], [0, 0, -1])],
        );
        let compartment_room = compose_current(
            &[corridor, room],
            &[
                placed(1, "BaseCorridorI", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseRoom", [-5.0, 0.0, 5.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(compartment_room.joins.len(), 1);
        assert!((compartment_room.joins[0].width - 3.42).abs() < 0.01);

        let observatory = shaped_piece(
            "BaseObservatory",
            vec![[0, 0, 0]],
            vec![[-2.69, -2.91], [2.5, -2.91], [2.5, 2.91], [-2.69, 2.91]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        let compartment = shaped_piece(
            "BaseCorridorSide",
            vec![[0, 0, 0]],
            vec![[-3.13, -1.71], [3.13, -1.71], [3.13, 1.71], [-3.13, 1.71]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        let observatory_join = compose_current(
            &[observatory, compartment],
            &[
                placed(1, "BaseObservatory", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseCorridorSide", [5.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(observatory_join.joins.len(), 1);
        assert!((observatory_join.joins[0].width - 3.42).abs() < 0.01);
    }

    #[test]
    fn bridge_sizes_scale_in_world_metres_with_caps() {
        let join = |width: f32| Join {
            key: "test".into(),
            position: [0.0; 3],
            normal: [1.0, 0.0, 0.0],
            levels: BTreeSet::from([0]),
            vertical: false,
            width,
            endpoints: Some([[-0.8, 0.0], [0.8, 0.0]]),
            collar: Vec::new(),
            entries: None,
            source: JoinSource::Exact,
        };
        assert!((join_half_width_points(&join(3.6), 1.0) - 1.8).abs() < 0.01);
        assert!((join_half_width_points(&join(3.6), 10.0) - 18.0).abs() < 0.01);
        assert!((diamond_radius_points(1.0) - 3.5).abs() < 0.01);
        assert!((diamond_radius_points(10.0) - 5.5).abs() < 0.01);
        assert!((diamond_radius_points(100.0) - 8.0).abs() < 0.01);
    }

    #[test]
    fn join_debug_toggles_gate_each_geometry_independently() {
        // Two corridor pieces whose silhouettes leave a real gap
        // at the socket, authored collars covering only part of
        // it, plus a vertical join. Bridge, collar and entry all
        // shade structural accent 130 now, so each toggle is
        // proven by the geometry it removes; the diamond stays
        // green as a debug marker.
        let mut a = shaped_piece(
            "CorridorA",
            vec![[0, 0, 0]],
            vec![[-2.5, -1.7], [1.5, -1.7], [1.5, 1.7], [-2.5, 1.7]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        a.walls = a.connectors.clone();
        add_collar(&mut a, 0, [2.5, 0.0], 0.6);
        let mut b = shaped_piece(
            "CorridorB",
            vec![[0, 0, 0]],
            vec![[-1.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-1.5, 1.7]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        b.walls = b.connectors.clone();
        add_collar(&mut b, 0, [-2.5, 0.0], 0.6);
        let mut composed = compose_current(
            &[a, b],
            &[
                placed(1, "CorridorA", [0.0, 0.0, 0.0], 0),
                placed(2, "CorridorB", [5.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(composed.joins.len(), 1, "{:?}", composed.joins);
        assert!(!composed.joins[0].collar.is_empty());
        composed.joins.push(Join {
            key: "vertical-test".into(),
            position: [0.0, 0.0, 0.0],
            normal: [0.0, 1.0, 0.0],
            levels: BTreeSet::from([0]),
            vertical: true,
            width: 1.1,
            endpoints: None,
            collar: Vec::new(),
            entries: None,
            source: JoinSource::Exact,
        });
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 300.0));
        let accent = crate::ui_polish::ACCENT();
        let green = crate::ui_polish::GREEN();
        let painted = |joins: JoinVisibility| {
            let geometry = floorplan_geometry(&composed, rect, None, [0.0, 0.0], 1.0, joins);
            let has = |base: Color32, alpha_value: u8| {
                // Color32 stores premultiplied components.
                let expected = alpha(base, alpha_value);
                geometry
                    .mesh
                    .vertices
                    .iter()
                    .any(|vertex| vertex.color == expected)
            };
            (has(green, 225), has(accent, 130), geometry)
        };
        let (diamond, entry, all) = painted(JoinVisibility::ALL);
        assert!(diamond && entry);
        let all_indices = all.mesh.indices.len();
        // Each toggle removes only its own geometry.
        let (_, _, no_bridge) = painted(JoinVisibility {
            bridges: false,
            ..JoinVisibility::ALL
        });
        assert!(no_bridge.mesh.indices.len() < all_indices);
        let (_, _, no_collar) = painted(JoinVisibility {
            collars: false,
            ..JoinVisibility::ALL
        });
        assert!(no_collar.mesh.indices.len() < all_indices);
        let (diamond, _, no_diamond) = painted(JoinVisibility {
            vertical_diamonds: false,
            ..JoinVisibility::ALL
        });
        assert!(!diamond);
        assert!(no_diamond.mesh.indices.len() < all_indices);
        // Normal rendering: bridges and diamonds off, collars on.
        // It must match bridges+diamonds explicitly off, and the
        // default debug state must be exactly normal.
        assert_eq!(
            FloorplanState::default().join_visibility(),
            JoinVisibility::NORMAL
        );
        let (diamond, entry, normal) = painted(JoinVisibility::NORMAL);
        assert!(!diamond && entry);
        let (_, _, explicit) = painted(JoinVisibility {
            bridges: false,
            collars: true,
            vertical_diamonds: false,
        });
        assert_eq!(normal.mesh.indices.len(), explicit.mesh.indices.len());
        assert!(normal.mesh.indices.len() < all_indices);
        // All off leaves only entry geometry, at the same fit: the
        // plan must not rescale while toggling.
        let (diamond, entry, none) = painted(JoinVisibility {
            bridges: false,
            collars: false,
            vertical_diamonds: false,
        });
        assert!(!diamond && entry);
        assert!(!none.mesh.indices.is_empty());
        assert!(none.mesh.indices.len() < normal.mesh.indices.len());
        assert_eq!(none.center, all.center);
        assert_eq!(none.origin, all.origin);
        assert_eq!(none.scale, all.scale);
        assert_eq!(none.draw_order, all.draw_order);
    }

    #[test]
    fn draw_list_parity_holes_bridge_clip_and_join_alpha() {
        // Corridor gap fixture: silhouettes leave a gap, collars
        // cover part of it. The shared draw list is the exact
        // input both planner and Map projections paint.
        let mut a = shaped_piece(
            "CorridorA",
            vec![[0, 0, 0]],
            vec![[-2.5, -1.7], [1.5, -1.7], [1.5, 1.7], [-2.5, 1.7]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        a.walls = a.connectors.clone();
        add_collar(&mut a, 0, [2.5, 0.0], 0.6);
        let mut b = shaped_piece(
            "CorridorB",
            vec![[0, 0, 0]],
            vec![[-1.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-1.5, 1.7]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        b.walls = b.connectors.clone();
        add_collar(&mut b, 0, [-2.5, 0.0], 0.6);
        let mut composed = compose_current(
            &[a, b],
            &[
                placed(1, "CorridorA", [0.0, 0.0, 0.0], 0),
                placed(2, "CorridorB", [5.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        // Same composed input, same scale: identical items and
        // alphas, which is the planner/Map parity guarantee.
        let first = floorplan_draw_list(&composed, None, 10.0, JoinVisibility::NORMAL);
        let second = floorplan_draw_list(&composed, None, 10.0, JoinVisibility::NORMAL);
        assert_eq!(first.items, second.items);
        assert_eq!(first.bounds, second.bounds);
        assert_eq!(first.entry_alphas, second.entry_alphas);
        assert_eq!(first.join_alphas, second.join_alphas);
        // Normal list has no white outline and no green diamond.
        assert!(first.items.iter().all(|item| match item {
            FloorplanDrawItem::Fill { color, .. }
            | FloorplanDrawItem::Outline { color, .. }
            | FloorplanDrawItem::Disc { color, .. } =>
                *color != alpha(Color32::WHITE, 235)
                    && *color != alpha(crate::ui_polish::GREEN(), 225),
        }));
        // Bounds include join endpoints/collars beyond silhouettes.
        assert!(first.bounds[0] <= -2.5 && first.bounds[2] >= 7.5);
        // Debug bridge fill never overlaps entry or collar area:
        // every bridge triangle centroid lies outside both.
        let debug = floorplan_draw_list(&composed, None, 10.0, JoinVisibility::ALL);
        let normal_fills: Vec<_> = first
            .items
            .iter()
            .filter_map(|item| match item {
                FloorplanDrawItem::Fill { triangles, .. } => Some(triangles.clone()),
                _ => None,
            })
            .collect();
        let mut bridge_triangles = 0usize;
        for item in &debug.items {
            let FloorplanDrawItem::Fill { triangles, color } = item else {
                continue;
            };
            if normal_fills.contains(triangles) {
                continue;
            }
            assert_eq!(*color, alpha(crate::ui_polish::ACCENT(), 130));
            for triangle in triangles {
                bridge_triangles += 1;
                let centroid = [
                    triangle.iter().map(|point| point[0]).sum::<f32>() / 3.0,
                    triangle.iter().map(|point| point[1]).sum::<f32>() / 3.0,
                ];
                for entry in &composed.entries {
                    assert!(
                        !point_in_entry(entry, centroid),
                        "bridge triangle inside entry at {centroid:?}"
                    );
                }
                for (exterior, holes) in &composed.joins[0].collar {
                    assert!(
                        !point_in_polygon(centroid, exterior, holes),
                        "bridge triangle inside collar at {centroid:?}"
                    );
                }
            }
        }
        assert!(bridge_triangles > 0, "debug bridge gap fill missing");
        // Join alpha follows its highest level, like entries, and
        // its fill is the structural formula.
        composed.levels = vec![0, 1];
        composed.joins[0].levels = BTreeSet::from([0, 1]);
        let multi = floorplan_draw_list(&composed, None, 10.0, JoinVisibility::NORMAL);
        assert_eq!(multi.join_alphas, vec![235]);
        assert_eq!(structural_fill_alpha(235, None, true), 130);
        assert_eq!(structural_fill_alpha(55, None, true), 30);
        assert_eq!(structural_fill_alpha(235, Some(0), true), 130);

        // Holes survive into the draw list: fill area is exterior
        // minus hole and both rings are outlined.
        let mut holed = shaped_piece(
            "Holed",
            vec![[0, 0, 0]],
            vec![[-2.0, -2.0], [2.0, -2.0], [2.0, 2.0], [-2.0, 2.0]],
            Vec::new(),
        );
        holed.floorplan.polygons[0].holes =
            vec![vec![[-1.0, -1.0], [-1.0, 1.0], [1.0, 1.0], [1.0, -1.0]]];
        let composed = compose_current(
            &[holed],
            &[placed(1, "Holed", [0.0, 0.0, 0.0], 0)],
            &[],
            false,
        );
        let list = floorplan_draw_list(&composed, None, 10.0, JoinVisibility::NORMAL);
        let fill_area: f32 = list
            .items
            .iter()
            .filter_map(|item| match item {
                FloorplanDrawItem::Fill { triangles, .. } => Some(
                    triangles
                        .iter()
                        .map(|triangle| signed_area(triangle).abs())
                        .sum::<f32>(),
                ),
                _ => None,
            })
            .sum();
        assert!((fill_area - 12.0).abs() < 0.01, "fill area {fill_area}");
        assert_eq!(
            list.items
                .iter()
                .filter(|item| matches!(item, FloorplanDrawItem::Outline { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn join_debug_toggle_row_only_when_expanded_and_gated() {
        let pieces = vec![piece("BaseRoom", "BasePieces", "base_cell")];
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let run = |state: &mut FloorplanState, debug_toggles: bool, width: f32| {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, 16.0);
            let mut layout = ShowLayout::default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            layout = show_with_layout(
                                ui,
                                &pieces,
                                &placements,
                                &[],
                                &[],
                                state,
                                400.0,
                                FLOORPLAN_VERSION,
                                0,
                                true,
                                debug_toggles,
                                false,
                            );
                        });
                },
            );
            layout
        };
        // Collapsed with the gate on: no row, no layout change.
        let mut state = FloorplanState::default();
        let collapsed = run(&mut state, true, 800.0);
        assert_eq!(collapsed.debug_toggles, Rect::NOTHING);
        // Expanded with the gate off: no row.
        state.expanded = true;
        let gated_off = run(&mut state, false, 800.0);
        assert_eq!(gated_off.debug_toggles, Rect::NOTHING);
        // Expanded with the gate on: the row sits inside the
        // controls, below the plan, left-aligned with them.
        let expanded = run(&mut state, true, 800.0);
        assert!(expanded.debug_toggles.width() > 0.0, "{expanded:?}");
        assert!(expanded.debug_toggles.left() >= expanded.controls.left() - 0.5);
        assert!(expanded.debug_toggles.right() <= expanded.controls.right() + 0.5);
        assert!(expanded.debug_toggles.top() >= expanded.plan.bottom());
        assert!(expanded.debug_toggles.bottom() <= expanded.total.bottom() + 0.5);
        assert!(expanded.plan.height() < gated_off.plan.height());
        // Narrow expanded width: the row wraps inside the controls
        // instead of overflowing or needing a horizontal scrollbar.
        let narrow = run(&mut state, true, 320.0);
        assert!(narrow.debug_toggles.width() > 0.0, "{narrow:?}");
        assert!(narrow.debug_toggles.right() <= narrow.controls.right() + 0.5);
        assert!(narrow.debug_toggles.bottom() <= narrow.total.bottom() + 0.5);
        assert!(narrow.total.width() <= 320.5);
        // Reset restores normal rendering: bridges and diamonds
        // off, collars on.
        state.show_join_bridges = true;
        state.show_join_collars = false;
        state.show_vertical_diamonds = true;
        state.reset_join_debug_toggles();
        assert_eq!(state.join_visibility(), JoinVisibility::NORMAL);
    }

    #[test]
    fn show_interior_gates_bulkhead_ladder_but_hatch_always() {
        let mut room = shaped_piece(
            "BaseRoom",
            (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            Vec::new(),
        );
        room.cell_type = "Room".into();
        room.walls = vec![
            connector([10.0, 0.0, 5.0], [1, 0, 0]),
            connector([5.0, 0.0, 10.0], [0, 0, 1]),
        ];
        room.connectors = room.walls.clone();
        let mut fabricator = piece("Fabricator", "InteriorModules", "interior");
        fabricator.occupancy = "free".into();
        fabricator.floorplan.polygons = vec![FloorplanPolygon {
            exterior: vec![[-0.5, -1.0], [0.5, -1.0], [0.5, 1.0], [-0.5, 1.0]],
            holes: Vec::new(),
        }];
        let mut hatch = piece("BaseHatch", "BasePieces", "face");
        hatch.occupancy = "wall".into();
        hatch
            .extra
            .insert("face_type".into(), serde_json::json!("Hatch"));
        let mut ladder = piece("BaseLadder", "InteriorPieces", "face");
        ladder.occupancy = "ladder".into();
        let mut bulkhead = piece("BaseBulkhead", "InteriorPieces", "face");
        bulkhead.occupancy = "bulkhead".into();
        let mut sign = piece("Sign", "Miscellaneous", "interior");
        sign.bounds = [0.0; 6];
        sign.floorplan.polygons.clear();
        let pieces = vec![room, fabricator, hatch, ladder, bulkhead, sign];
        let placements = vec![
            placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0),
            placed(2, "Fabricator", [5.0, 0.0, 5.0], 1),
            placed(3, "Sign", [2.0, 0.0, 2.0], 0),
        ];
        let attachments = vec![
            Attachment {
                id: 1,
                parent_id: 1,
                tech: "BaseHatch".into(),
                wall_slot: Some(0),
                ..Default::default()
            },
            Attachment {
                id: 2,
                parent_id: 1,
                tech: "BaseLadder".into(),
                wall_slot: Some(0),
                ..Default::default()
            },
            Attachment {
                id: 3,
                parent_id: 1,
                tech: "BaseBulkhead".into(),
                wall_slot: Some(1),
                ..Default::default()
            },
        ];
        let hidden = compose_current(&pieces, &placements, &attachments, false);
        // Room plus actual exterior hatch shape; bulkhead/ladder
        // actual shapes are gated by Show Interior.
        assert_eq!(hidden.entries.len(), 2);
        assert!(
            hidden
                .entries
                .iter()
                .any(|entry| entry.tech == "BaseHatch" && entry.exterior())
        );
        assert_eq!(hidden.joins.len(), 0);

        let shown = compose_current(&pieces, &placements, &attachments, true);
        assert_eq!(
            shown
                .entries
                .iter()
                .filter(|entry| entry.interior())
                .count(),
            4
        );
        for tech in ["BaseHatch", "BaseBulkhead", "BaseLadder"] {
            assert!(
                shown
                    .entries
                    .iter()
                    .any(|entry| entry.tech == tech && !entry.polygons.is_empty()),
                "{tech} actual shape missing: {:?}",
                shown.entries
            );
        }
        // Guardrail: Show Interior keeps the actual ladder shape
        // above, but adds no ladder diamond/join.
        assert!(shown.joins.is_empty());
        let fabricator = shown
            .entries
            .iter()
            .find(|entry| entry.tech == "Fabricator")
            .unwrap();
        let points = &fabricator.polygons[0].0;
        let x_span = points.iter().map(|point| point[0]).fold(f32::MIN, f32::max)
            - points.iter().map(|point| point[0]).fold(f32::MAX, f32::min);
        let z_span = points.iter().map(|point| point[1]).fold(f32::MIN, f32::max)
            - points.iter().map(|point| point[1]).fold(f32::MAX, f32::min);
        assert!((x_span - 2.0).abs() < 0.01);
        assert!((z_span - 1.0).abs() < 0.01);
        let sign = shown
            .entries
            .iter()
            .find(|entry| entry.tech == "Sign")
            .unwrap();
        assert!(sign.polygons.is_empty());
        assert!(!sign.missing_shape);
        assert!(!shown.needs_reimport);
    }

    #[test]
    fn missing_structural_shape_in_current_catalogue_does_not_request_reimport() {
        let mut room = piece("BaseRoom", "BasePieces", "base_cell");
        room.floorplan.polygons.clear();
        let composed = compose_current(
            &[room],
            &[placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)],
            &[],
            false,
        );
        assert!(!composed.needs_reimport);
        assert!(composed.entries[0].missing_shape);
        assert!(!composed.entries[0].unknown);
    }

    #[test]
    #[ignore = "requires an imported builder catalogue in ATLAS_FLOORPLAN_CATALOGUE"]
    fn real_catalogue_triangulation_area_when_supplied() {
        let Ok(path) = std::env::var("ATLAS_FLOORPLAN_CATALOGUE") else {
            return;
        };
        let document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let prepared =
            crate::base_planner_rules::prepare_catalogue_documents(&document, None).unwrap();
        let structural: Vec<&Piece> = prepared
            .pieces
            .iter()
            .filter(|piece| piece.is_floorplan_piece())
            .collect();
        assert_eq!(structural.len(), 21);
        for piece in &structural {
            assert!(!piece.floorplan.polygons.is_empty(), "{}", piece.tech);
        }
        // Every floorplan record in the catalogue, not only
        // structural defaults: interior pieces, owner variants,
        // partitions, opening collars and per-slot connection
        // collars all fill through the same ear-clipper. The
        // east-facing BaseRoom collar, BaseLargeRoom collars,
        // X/T corridors, PowerCellCharger and StarshipChair
        // fills were silently discarded before the on-ear fix.
        let mut checked = 0usize;
        for piece in &prepared.pieces {
            let mut records: Vec<(&str, &Floorplan)> = vec![("floorplan", &piece.floorplan)];
            records.extend(
                piece
                    .floorplan_variants
                    .iter()
                    .map(|(key, record)| (key.as_str(), record)),
            );
            records.extend(
                piece
                    .partition_floorplans
                    .iter()
                    .map(|(key, record)| (key.as_str(), record)),
            );
            records.push(("opening", &piece.opening_connection_floorplan));
            let connection_records: Vec<Floorplan> = piece
                .extra
                .get("mesh_parts")
                .and_then(|value| value.as_array())
                .map(|parts| {
                    parts
                        .iter()
                        .filter_map(|part| {
                            part.get("connection_floorplan").and_then(|value| {
                                serde_json::from_value::<Floorplan>(value.clone()).ok()
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            records.extend(
                connection_records
                    .iter()
                    .map(|record| ("connection", record)),
            );
            for (label, record) in records {
                for polygon in &record.polygons {
                    let expected = ring_area(&polygon.exterior)
                        - polygon
                            .holes
                            .iter()
                            .map(|hole| ring_area(hole))
                            .sum::<f32>();
                    if expected <= 0.02 {
                        continue;
                    }
                    checked += 1;
                    let triangles = triangulate_polygon(&polygon.exterior, &polygon.holes);
                    assert!(
                        !triangles.is_empty(),
                        "{} {label} fill discarded",
                        piece.tech
                    );
                    let area: f32 = triangles
                        .iter()
                        .map(|triangle| signed_area(triangle).abs())
                        .sum();
                    assert!(
                        (area - expected).abs() <= (expected * 0.002).max(0.02),
                        "{} {label} area {area} expected {expected}",
                        piece.tech
                    );
                }
            }
        }
        assert!(checked > 100, "only {checked} catalogue polygons checked");
        assert_eq!(
            prepared
                .pieces
                .iter()
                .filter(|piece| piece.is_interior_floorplan_piece())
                .count(),
            46
        );
        assert_eq!(
            prepared
                .pieces
                .iter()
                .filter(|piece| !piece.has_usable_geometry())
                .count(),
            1
        );
        let large = find_piece(&prepared.pieces, "BaseLargeRoom").unwrap();
        assert_eq!(large.floorplan.polygons.len(), 1);
        let moonpool = find_piece(&prepared.pieces, "BaseMoonpool").unwrap();
        assert!(moonpool.floorplan.polygons[0].holes.is_empty());
        let room = find_piece(&prepared.pieces, "BaseRoom").unwrap();
        assert!(room.floorplan.polygons[0].holes.is_empty());
    }

    fn assert_mesh_inside(mesh: &egui::Mesh, rect: Rect) {
        assert!(!mesh.indices.is_empty());
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(
            mesh.indices
                .iter()
                .all(|index| (*index as usize) < mesh.vertices.len())
        );
        for vertex in &mesh.vertices {
            assert!(
                vertex.pos.x >= rect.left() - 0.01
                    && vertex.pos.x <= rect.right() + 0.01
                    && vertex.pos.y >= rect.top() - 0.01
                    && vertex.pos.y <= rect.bottom() + 0.01,
                "vertex {:?} outside {rect:?}",
                vertex.pos
            );
        }
    }

    #[test]
    fn floorplan_mesh_vertices_stay_inside_card_for_slivers_and_markers() {
        // Dense sharp/sliver silhouettes plus an unknown marker and
        // joins: the exact inputs whose feathered egui shapes used
        // to shoot lines across the whole floorplan card.
        let sliver = shaped_piece(
            "BaseLargeRoom",
            (0..6)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![
                [-1.68, -1.72],
                [26.68, -1.72],
                [26.60, -1.70],
                [2.55, 11.40],
                [2.45, 11.72],
                [-1.68, 11.72],
            ],
            vec![connector([27.5, 0.0, 5.0], [1, 0, 0])],
        );
        let moonpool = shaped_piece(
            "BaseMoonpool",
            (0..4)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![
                [-1.08, -1.26],
                [16.08, -1.26],
                [16.08, 11.26],
                [-1.08, 11.26],
            ],
            vec![connector([-2.5, 0.0, 5.0], [-1, 0, 0])],
        );
        let pieces = vec![sliver, moonpool];
        let mut placements = Vec::new();
        let mut id = 1;
        for row in 0..3 {
            for column in 0..3 {
                placements.push(placed(
                    id,
                    "BaseLargeRoom",
                    [
                        column as f32 * 30.0,
                        row as f32 * CELL_SIZE[1],
                        row as f32 * 15.0,
                    ],
                    (column % 4) as u8,
                ));
                id += 1;
                placements.push(placed(
                    id,
                    "BaseMoonpool",
                    [column as f32 * 30.0 + 30.0, 0.0, row as f32 * 15.0],
                    0,
                ));
                id += 1;
            }
        }
        placements.push(placed(id, "ModdedPiece", [45.0, 0.0, 7.0], 0));
        let composed = compose_current(&pieces, &placements, &[], false);
        // Small card forces clipping as well as bounded strokes.
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(360.0, 240.0));
        for selected in [None, Some(0), Some(1), Some(2)] {
            let geometry = floorplan_geometry(
                &composed,
                rect,
                selected,
                [0.0, 0.0],
                1.0,
                JoinVisibility::ALL,
            );
            assert_mesh_inside(&geometry.mesh, rect);
        }
    }

    #[test]
    #[ignore = "requires an imported builder catalogue in ATLAS_FLOORPLAN_CATALOGUE"]
    fn real_catalogue_floorplan_mesh_stays_inside_card_and_silhouettes() {
        let Ok(path) = std::env::var("ATLAS_FLOORPLAN_CATALOGUE") else {
            return;
        };
        let document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let prepared =
            crate::base_planner_rules::prepare_catalogue_documents(&document, None).unwrap();
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0));

        // Each named silhouette alone: every mesh vertex must stay
        // within its projected polygon bounds plus half the 1.4pt
        // outline width. Feathered sliver triangles violated this by
        // hundreds of points.
        for tech in [
            "BaseLargeRoom",
            "BaseMoonpool",
            "BaseRoom",
            "BaseObservatory",
        ] {
            let composed = compose_current(
                &prepared.pieces,
                &[placed(1, tech, [0.0, 0.0, 0.0], 0)],
                &[],
                false,
            );
            let geometry =
                floorplan_geometry(&composed, rect, None, [0.0, 0.0], 1.0, JoinVisibility::ALL);
            assert_mesh_inside(&geometry.mesh, rect);
            let project = |point: [f32; 2]| {
                rect.center()
                    + egui::vec2(
                        (point[0] - geometry.center[0]) * geometry.scale,
                        -(point[1] - geometry.center[1]) * geometry.scale,
                    )
            };
            let mut bounds = Rect::NOTHING;
            for entry in &composed.entries {
                for (exterior, _) in &entry.polygons {
                    for point in exterior {
                        bounds =
                            bounds.union(Rect::from_center_size(project(*point), egui::Vec2::ZERO));
                    }
                }
            }
            let allowed = bounds.expand(0.71);
            for vertex in &geometry.mesh.vertices {
                assert!(
                    allowed.contains(vertex.pos),
                    "{tech} vertex {:?} outside silhouette {allowed:?}",
                    vertex.pos
                );
            }
        }

        // Dense composition of the named pieces, stacked, rotated,
        // with interior shown and an unknown marker, on a small card.
        let mut placements = Vec::new();
        let mut id = 1;
        for row in 0..3 {
            for (tech, x, z, yaw) in [
                ("BaseLargeRoom", 0.0, 0.0, 0u8),
                ("BaseMoonpool", 30.0, 0.0, 0),
                ("BaseRoom", 5.0, -15.0, 1),
                ("BaseObservatory", -5.0, 5.0, 0),
                ("Fabricator", 5.0, 5.0, 1),
            ] {
                placements.push(placed(
                    id,
                    tech,
                    [x, row as f32 * CELL_SIZE[1], z + row as f32 * 18.0],
                    yaw,
                ));
                id += 1;
            }
        }
        placements.push(placed(id, "ModdedPiece", [15.0, 0.0, 7.0], 0));
        let composed = compose_current(&prepared.pieces, &placements, &[], true);
        let small = Rect::from_min_size(egui::pos2(4.0, 8.0), egui::vec2(360.0, 240.0));
        for selected in [None, Some(0), Some(1), Some(2)] {
            let geometry = floorplan_geometry(
                &composed,
                small,
                selected,
                [0.0, 0.0],
                1.0,
                JoinVisibility::ALL,
            );
            assert_mesh_inside(&geometry.mesh, small);
        }
    }

    fn real_catalogue() -> Option<crate::base_planner_rules::PreparedCatalogue> {
        let path = std::env::var("ATLAS_FLOORPLAN_CATALOGUE").ok()?;
        let document: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        Some(crate::base_planner_rules::prepare_catalogue_documents(&document, None).unwrap())
    }

    #[test]
    fn floorplan_controls_stay_inside_total_height() {
        let pieces = vec![
            piece("BaseRoom", "BasePieces", "base_cell"),
            piece("SolarPanel", "ExteriorModules", "exterior"),
        ];
        let placements = vec![
            placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0),
            placed(2, "SolarPanel", [0.0, 3.5, 8.0], 0),
        ];
        for (width, height, text_size) in [
            (284.0, 256.0, 16.0),
            (220.0, 240.0, 16.0),
            (160.0, 260.0, 16.0),
            (284.0, 280.0, 22.0),
        ] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, text_size);
            let mut state = FloorplanState::default();
            let mut layout = ShowLayout::default();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width + 40.0, height + 40.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.scope_builder(
                                egui::UiBuilder::new().max_rect(Rect::from_min_size(
                                    egui::pos2(10.0, 10.0),
                                    egui::vec2(width, height),
                                )),
                                |ui| {
                                    layout = show_with_layout(
                                        ui,
                                        &pieces,
                                        &placements,
                                        &[],
                                        &[],
                                        &mut state,
                                        height,
                                        FLOORPLAN_VERSION,
                                        0,
                                        false,
                                        false,
                                        false,
                                    );
                                },
                            );
                        });
                },
            );
            assert!(
                layout.total.width() <= width + 0.5 && layout.total.height() <= height + 0.5,
                "{width}x{height} text {text_size}: {layout:?}"
            );
            let rect = layout.checkbox;
            assert!(
                rect.left() >= layout.total.left() - 0.5
                    && rect.right() <= layout.total.right() + 0.5
                    && rect.top() >= layout.controls.top() - 0.5
                    && rect.bottom() <= layout.total.bottom() + 0.5,
                "{width}x{height} text {text_size}: {rect:?} outside {layout:?}"
            );
            assert!(layout.plan.bottom() <= layout.controls.top());
            assert!(layout.controls.bottom() <= layout.total.bottom() + 0.5);
        }
    }

    #[test]
    fn add_to_map_button_sits_in_controls_and_clicks() {
        // The button lives in the controls row under the plan in
        // both the floating preview and the expanded view,
        // left-aligned so the expanded view keeps it clear of
        // the bottom-right game switcher, and wraps inside the
        // controls at narrow widths instead of overflowing.
        let pieces = vec![piece("BaseRoom", "BasePieces", "base_cell")];
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 16.0);
        let run =
            |state: &mut FloorplanState, add_to_map: bool, width: f32, events: Vec<egui::Event>| {
                let mut layout = ShowLayout::default();
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .frame(egui::Frame::NONE)
                            .show(ctx, |ui| {
                                layout = show_with_layout(
                                    ui,
                                    &pieces,
                                    &placements,
                                    &[],
                                    &[],
                                    state,
                                    400.0,
                                    FLOORPLAN_VERSION,
                                    0,
                                    true,
                                    false,
                                    add_to_map,
                                );
                            });
                    },
                );
                layout
            };
        let mut state = FloorplanState::default();
        // Not requested (empty plan / Saved Bases): no button.
        let hidden = run(&mut state, false, 300.0, Vec::new());
        assert_eq!(hidden.add_to_map, Rect::NOTHING);
        // Floating preview width: inside the controls, below the
        // plan, fully within the card.
        let preview = run(&mut state, true, 300.0, Vec::new());
        assert!(preview.add_to_map.width() > 0.0, "{preview:?}");
        assert!(preview.add_to_map.top() >= preview.controls.top() - 0.5);
        assert!(preview.add_to_map.bottom() <= preview.total.bottom() + 0.5);
        assert!(preview.add_to_map.right() <= preview.total.right() + 0.5);
        // Expanded at a narrow width: still left-aligned in the
        // controls, nowhere near the bottom-right corner.
        state.expanded = true;
        let expanded = run(&mut state, true, 320.0, Vec::new());
        assert!(expanded.add_to_map.left() < expanded.total.center().x);
        assert!(expanded.add_to_map.right() <= expanded.total.right() + 0.5);
        // Clicking it reports the click.
        let click = preview.add_to_map.center();
        let mut clicked = ShowLayout::default();
        for pressed in [true, false] {
            clicked = run(
                &mut state,
                true,
                300.0,
                vec![
                    egui::Event::PointerMoved(click),
                    egui::Event::PointerButton {
                        pos: click,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(clicked.add_to_map_clicked);
    }

    #[test]
    fn expand_button_toggles_and_pan_zoom_transform_geometry() {
        let pieces = vec![piece("BaseRoom", "BasePieces", "base_cell")];
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 16.0);
        let mut state = FloorplanState::default();
        let mut layout = ShowLayout::default();
        let run = |state: &mut FloorplanState, layout: &mut ShowLayout, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            *layout = show_with_layout(
                                ui,
                                &pieces,
                                &placements,
                                &[],
                                &[],
                                state,
                                300.0,
                                FLOORPLAN_VERSION,
                                0,
                                true,
                                false,
                                false,
                            );
                        });
                },
            );
        };
        run(&mut state, &mut layout, Vec::new());
        assert!(layout.expand_button.width() > 0.0, "{layout:?}");
        assert_eq!(layout.expand_button.right(), layout.plan.right() - 8.0);
        let click = layout.expand_button.center();
        for pressed in [true, false] {
            run(
                &mut state,
                &mut layout,
                vec![
                    egui::Event::PointerMoved(click),
                    egui::Event::PointerButton {
                        pos: click,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(state.expanded);
        assert_eq!(state.zoom, 1.0);
        // Pan/zoom transform: doubled zoom doubles scale, pan shifts
        // every vertex by the offset.
        let composed = compose_current(&pieces, &placements, &[], false);
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(400.0, 300.0));
        let fitted =
            floorplan_geometry(&composed, rect, None, [0.0, 0.0], 1.0, JoinVisibility::ALL);
        let moved = floorplan_geometry(
            &composed,
            rect,
            None,
            [30.0, -12.0],
            2.0,
            JoinVisibility::ALL,
        );
        assert!((moved.scale - fitted.scale * 2.0).abs() < 0.001);
        assert_eq!(moved.origin, rect.center() + egui::vec2(30.0, -12.0));
        assert_eq!(fitted.origin, rect.center());
        state.pan = [30.0, -12.0];
        state.zoom = 2.0;
        state.toggle_expanded();
        assert!(!state.expanded && state.pan == [0.0, 0.0] && state.zoom == 1.0);
    }

    #[test]
    fn obsolete_floorplan_version_requests_reimport_with_shapes() {
        let pieces = vec![piece("BaseRoom", "BasePieces", "base_cell")];
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let current = compose(&pieces, &placements, &[], &[], false, FLOORPLAN_VERSION);
        assert!(!current.needs_reimport);
        assert!(!current.entries[0].polygons.is_empty());
        let obsolete = compose(&pieces, &placements, &[], &[], false, FLOORPLAN_VERSION - 1);
        assert!(obsolete.needs_reimport);
        assert!(!obsolete.entries[0].polygons.is_empty());
    }

    fn neighbour_yaw(
        pieces: &crate::base_planner_rules::PieceCatalog,
        centre: Placement,
        neighbour_tech: &str,
        neighbour_position: [f32; 3],
    ) -> u8 {
        (0..4)
            .find(|yaw| {
                let composed = compose_current(
                    pieces,
                    &[
                        centre.clone(),
                        placed(2, neighbour_tech, neighbour_position, *yaw),
                    ],
                    &[],
                    false,
                );
                composed.joins.iter().any(|join| {
                    !join.vertical
                        && join
                            .entries
                            .is_some_and(|pair| pair == (0, 1) || pair == (1, 0))
                })
            })
            .expect("neighbour should connect in some yaw")
    }

    #[test]
    fn real_observatory_flat_side_faces_connection() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        for direction in [[1.0, 0.0], [-1.0, 0.0], [0.0, 1.0], [0.0, -1.0]] {
            let centre = placed(1, "BaseObservatory", [0.0, 0.0, 0.0], 0);
            let neighbour_position = [direction[0] * 5.0, 0.0, direction[1] * 5.0];
            let yaw = neighbour_yaw(
                &prepared.pieces,
                centre.clone(),
                "BaseCorridorI",
                neighbour_position,
            );
            let composed = compose_current(
                &prepared.pieces,
                &[centre, placed(2, "BaseCorridorI", neighbour_position, yaw)],
                &[],
                false,
            );
            let observatory = &composed.entries[0];
            let projections: Vec<f32> = observatory
                .polygons
                .iter()
                .flat_map(|(exterior, _)| exterior.iter())
                .map(|point| point[0] * direction[0] + point[1] * direction[1])
                .collect();
            let flat = projections.iter().copied().fold(f32::MIN, f32::max);
            let protrusion = projections.iter().copied().fold(f32::MAX, f32::min);
            assert!((flat - 2.5).abs() < 0.02, "{direction:?} flat {flat}");
            assert!(
                (protrusion + 2.69).abs() < 0.03,
                "{direction:?} protrusion {protrusion}"
            );
            assert_eq!(
                composed.joins.iter().filter(|join| !join.vertical).count(),
                1
            );
            assert!(
                (2.9..=3.1).contains(&composed.joins[0].width),
                "Observatory bridge width {}",
                composed.joins[0].width
            );
        }
    }

    #[test]
    fn real_hatch_and_bulkhead_actual_shapes() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        if prepared.floorplan_version != FLOORPLAN_VERSION {
            // Supplied v2 catalogue: variant shapes require reimport.
            let composed = compose(
                &prepared.pieces,
                &[placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)],
                &[Attachment {
                    id: 1,
                    parent_id: 1,
                    tech: "BaseHatch".into(),
                    wall_slot: Some(0),
                    ..Default::default()
                }],
                &[],
                false,
                prepared.floorplan_version,
            );
            assert!(composed.needs_reimport);
            return;
        }
        let room = find_piece(&prepared.pieces, "BaseRoom").unwrap().clone();
        for parent_yaw in [0u8, 1] {
            for slot in 0..room.walls.len() {
                let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], parent_yaw)];
                let attachments = vec![Attachment {
                    id: 1,
                    parent_id: 1,
                    tech: "BaseHatch".into(),
                    wall_slot: Some(slot),
                    ..Default::default()
                }];
                let composed = compose_current(&prepared.pieces, &placements, &attachments, false);
                let hatch = composed
                    .entries
                    .iter()
                    .find(|entry| entry.tech == "BaseHatch")
                    .unwrap();
                assert!(hatch.exterior() && hatch.hatch && !hatch.polygons.is_empty());
                assert!(composed.joins.is_empty(), "no door marker join");
            }
            for slot in [0usize, 2, 4, 6] {
                let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], parent_yaw)];
                let attachments = vec![Attachment {
                    id: 1,
                    parent_id: 1,
                    tech: "BaseBulkhead".into(),
                    wall_slot: Some(slot),
                    ..Default::default()
                }];
                let hidden = compose_current(&prepared.pieces, &placements, &attachments, false);
                assert!(
                    !hidden
                        .entries
                        .iter()
                        .any(|entry| entry.tech == "BaseBulkhead")
                );
                let shown = compose_current(&prepared.pieces, &placements, &attachments, true);
                let bulkhead = shown
                    .entries
                    .iter()
                    .find(|entry| entry.tech == "BaseBulkhead")
                    .unwrap();
                assert!(bulkhead.interior() && !bulkhead.polygons.is_empty());
            }
        }
    }

    #[test]
    fn real_route_attachments_actual_shapes() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        if prepared.floorplan_version != FLOORPLAN_VERSION {
            return;
        }
        let diagonal = compose_current(
            &prepared.pieces,
            &[
                placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0),
                placed(2, "Fabricator", [5.0, 0.0, 5.0], 0),
            ],
            &[Attachment {
                id: 1,
                parent_id: 1,
                tech: "BaseHatch".into(),
                wall_slot: Some(1),
                ..Default::default()
            }],
            true,
        );
        assert!(
            diagonal
                .entries
                .iter()
                .any(|entry| entry.tech == "BaseHatch"
                    && entry.exterior()
                    && !entry.polygons.is_empty())
        );
        assert!(
            diagonal
                .entries
                .iter()
                .any(|entry| entry.tech == "Fabricator" && entry.interior())
        );
        assert!(diagonal.joins.is_empty());

        let bulkhead_ladder = compose_current(
            &prepared.pieces,
            &[placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)],
            &[
                Attachment {
                    id: 1,
                    parent_id: 1,
                    tech: "BaseBulkhead".into(),
                    wall_slot: Some(0),
                    ..Default::default()
                },
                Attachment {
                    id: 2,
                    parent_id: 1,
                    tech: "BaseLadder".into(),
                    wall_slot: Some(0),
                    ..Default::default()
                },
            ],
            true,
        );
        for tech in ["BaseBulkhead", "BaseLadder"] {
            assert!(
                bulkhead_ladder
                    .entries
                    .iter()
                    .any(|entry| entry.tech == tech
                        && entry.interior()
                        && !entry.polygons.is_empty())
            );
        }
        assert!(bulkhead_ladder.joins.is_empty());

        let vertical_connector = compose_current(
            &prepared.pieces,
            &[
                placed(1, "BaseCorridorI", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseConnector", [0.0, CELL_SIZE[1], 0.0], 0),
                placed(3, "BaseCorridorI", [0.0, CELL_SIZE[1] * 2.0, 0.0], 0),
            ],
            &[
                Attachment {
                    id: 1,
                    parent_id: 1,
                    tech: "BaseHatch".into(),
                    wall_slot: Some(0),
                    ..Default::default()
                },
                Attachment {
                    id: 2,
                    parent_id: 3,
                    tech: "BaseHatch".into(),
                    wall_slot: Some(1),
                    ..Default::default()
                },
            ],
            true,
        );
        assert_eq!(
            vertical_connector
                .entries
                .iter()
                .filter(|entry| entry.tech == "BaseHatch" && !entry.polygons.is_empty())
                .count(),
            2
        );
        assert_eq!(
            vertical_connector
                .joins
                .iter()
                .filter(|join| join.vertical)
                .count(),
            2
        );
    }

    #[test]
    fn real_vertical_routes_are_single_and_genuine() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        let stacked = compose_current(
            &prepared.pieces,
            &[
                placed(1, "BaseLargeRoom", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseLargeRoom", [0.0, CELL_SIZE[1], 0.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(stacked.joins.iter().filter(|join| join.vertical).count(), 0);

        let room_placement = placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0);
        let ladder_piece = find_piece(&prepared.pieces, "BaseLadder").unwrap();
        let expected =
            attachment_transform(&prepared.pieces, &room_placement, ladder_piece, Some(0))
                .unwrap()
                .0;
        let ladder_hidden = compose_current(
            &prepared.pieces,
            std::slice::from_ref(&room_placement),
            &[Attachment {
                id: 1,
                parent_id: 1,
                tech: "BaseLadder".into(),
                wall_slot: Some(0),
                ..Default::default()
            }],
            false,
        );
        assert!(ladder_hidden.joins.is_empty());
        let ladder = compose_current(
            &prepared.pieces,
            &[room_placement],
            &[Attachment {
                id: 1,
                parent_id: 1,
                tech: "BaseLadder".into(),
                wall_slot: Some(0),
                ..Default::default()
            }],
            true,
        );
        assert!(ladder.joins.is_empty());
        let ladder_entry = ladder
            .entries
            .iter()
            .find(|entry| entry.tech == "BaseLadder")
            .unwrap();
        assert!(!ladder_entry.polygons.is_empty());
        assert!(distance(ladder_entry.position, expected) < 0.01);

        let connector = compose_current(
            &prepared.pieces,
            &[
                placed(1, "BaseCorridorI", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseConnector", [0.0, CELL_SIZE[1], 0.0], 0),
                placed(3, "BaseCorridorI", [0.0, CELL_SIZE[1] * 2.0, 0.0], 0),
            ],
            &[],
            false,
        );
        // Two distinct interfaces (below/above the connector),
        // coincident in plan but on different level pairs; they
        // must not collapse into one route.
        let vertical: Vec<_> = connector
            .joins
            .iter()
            .filter(|join| join.vertical)
            .collect();
        assert_eq!(vertical.len(), 2, "{:?}", connector.joins);
        assert!(
            vertical
                .iter()
                .any(|join| join.levels == BTreeSet::from([0, 1]))
        );
        assert!(
            vertical
                .iter()
                .any(|join| join.levels == BTreeSet::from([1, 2]))
        );
    }

    #[test]
    fn real_corridor_loop_joins_caps_and_alpha() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        let placements = vec![
            placed(1, "BaseCorridorL", [0.0, 0.0, 0.0], 0),
            placed(2, "BaseCorridorI", [5.0, 0.0, 0.0], 1),
            placed(3, "BaseCorridorL", [10.0, 0.0, 0.0], 3),
            placed(4, "BaseCorridorI", [10.0, 0.0, 5.0], 0),
            placed(5, "BaseCorridorL", [10.0, 0.0, 10.0], 2),
            placed(6, "BaseCorridorI", [5.0, 0.0, 10.0], 1),
            placed(7, "BaseCorridorL", [0.0, 0.0, 10.0], 1),
            placed(8, "BaseCorridorI", [0.0, 0.0, 5.0], 0),
            placed(9, "BaseRoom", [30.0, CELL_SIZE[1], 0.0], 0),
        ];
        let composed = compose_current(&prepared.pieces, &placements, &[], false);
        assert_eq!(composed.joins.len(), 8, "{:?}", composed.joins);
        for join in &composed.joins {
            assert!(!join.vertical);
            let endpoints = join.endpoints.unwrap();
            let length =
                (endpoints[1][0] - endpoints[0][0]).hypot(endpoints[1][1] - endpoints[0][1]);
            assert!(length <= 0.31, "neck length {length}: {join:?}");
            assert!(
                (2.9..=3.1).contains(&join.width),
                "bridge width {}",
                join.width
            );
        }
        assert!(
            !composed.entries[..8]
                .iter()
                .any(|entry| point_in_entry(entry, [5.0, 5.0])),
            "loop centre must stay open"
        );
        let bottom_left = &composed.entries[0];
        let max_x = bottom_left
            .polygons
            .iter()
            .flat_map(|(exterior, _)| exterior.iter().map(|point| point[0]))
            .fold(f32::MIN, f32::max);
        let max_z = bottom_left
            .polygons
            .iter()
            .flat_map(|(exterior, _)| exterior.iter().map(|point| point[1]))
            .fold(f32::MIN, f32::max);
        assert!(max_x <= 2.51 && max_z <= 2.51, "caps {max_x} {max_z}");
        let geometry = floorplan_geometry(
            &composed,
            Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 240.0)),
            None,
            [0.0, 0.0],
            1.0,
            JoinVisibility::ALL,
        );
        assert!(geometry.join_alphas.iter().all(|alpha| *alpha == 55));
        assert!(geometry.entry_alphas[..8].iter().all(|alpha| *alpha == 55));
        assert_eq!(geometry.entry_alphas[8], 235);
    }

    #[test]
    fn real_t_and_x_compartments_have_one_bounded_join_per_arm() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        for (tech, directions) in [
            ("BaseCorridorT", vec![[0.0, 1.0], [1.0, 0.0], [-1.0, 0.0]]),
            (
                "BaseCorridorX",
                vec![[0.0, 1.0], [1.0, 0.0], [0.0, -1.0], [-1.0, 0.0]],
            ),
        ] {
            let centre = placed(1, tech, [0.0, 0.0, 0.0], 0);
            let mut placements = vec![centre.clone()];
            for (index, direction) in directions.iter().enumerate() {
                let position = [direction[0] * 5.0, 0.0, direction[1] * 5.0];
                let yaw =
                    neighbour_yaw(&prepared.pieces, centre.clone(), "BaseCorridorI", position);
                placements.push(placed(index as u64 + 2, "BaseCorridorI", position, yaw));
            }
            let composed = compose_current(&prepared.pieces, &placements, &[], false);
            assert_eq!(
                composed.joins.len(),
                directions.len(),
                "{tech}: {:?}",
                composed.joins
            );
            for join in &composed.joins {
                let endpoints = join.endpoints.unwrap();
                let length =
                    (endpoints[1][0] - endpoints[0][0]).hypot(endpoints[1][1] - endpoints[0][1]);
                assert!(length <= 0.31, "{tech} neck {length}");
                assert!(
                    (2.9..=3.1).contains(&join.width),
                    "{tech} width {}",
                    join.width
                );
            }
            for point in composed.entries[0]
                .polygons
                .iter()
                .flat_map(|(exterior, _)| exterior.iter())
            {
                assert!(point[0].abs() <= 2.51, "{tech} cap x {point:?}");
                if tech == "BaseCorridorX" || point[1] > 0.0 {
                    assert!(point[1].abs() <= 2.51, "{tech} cap z {point:?}");
                }
            }
        }
    }

    #[test]
    fn fallback_joins_require_facing_connector_evidence() {
        let mut a = shaped_piece(
            "A",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        a.cell_type = "Corridor".into();
        let mut b = shaped_piece(
            "B",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([-1.0, 0.0, 0.0], [-1, 0, 0])],
        );
        b.cell_type = "Corridor".into();
        let placements = vec![
            placed(1, "A", [0.0, 0.0, 0.0], 0),
            placed(2, "B", [5.0, 0.0, 0.0], 0),
        ];
        let cell = compose_current(&[a.clone(), b.clone()], &placements, &[], false);
        assert_eq!(cell.joins.len(), 1);
        assert_eq!(cell.joins[0].source, JoinSource::Cell);

        a.walls = vec![connector([2.5, 0.0, 0.0], [1, 0, 0])];
        b.walls = vec![connector([0.0, 0.0, 0.0], [-1, 0, 0])];
        let wall = compose_current(&[a, b], &placements, &[], false);
        assert_eq!(wall.joins.len(), 1);
        assert_eq!(wall.joins[0].source, JoinSource::Wall);

        let Some(prepared) = real_catalogue() else {
            return;
        };
        let closed = compose_current(
            &prepared.pieces,
            &[
                placed(1, "BaseCorridorI", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseCorridorI", [5.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        assert!(closed.joins.is_empty(), "closed faces: {:?}", closed.joins);
    }

    #[test]
    fn variant_selection_missing_variant_and_partition_merge() {
        let mut room = shaped_piece(
            "BaseRoom",
            (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            Vec::new(),
        );
        room.cell_type = "Room".into();
        room.walls = vec![connector([10.0, 0.0, 5.0], [1, 0, 0])];
        let mut hatch = piece("BaseHatch", "BasePieces", "face");
        hatch.occupancy = "wall".into();
        hatch
            .extra
            .insert("face_type".into(), serde_json::json!("Hatch"));
        hatch.extra.insert(
            "mesh_variants".into(),
            serde_json::json!({"Room": "room.bin", "Corridor": "corridor.bin"}),
        );
        hatch.floorplan_variants.insert(
            "Room".into(),
            Floorplan {
                polygons: vec![FloorplanPolygon {
                    exterior: vec![[0.0, -1.0], [3.0, -1.0], [3.0, 1.0], [0.0, 1.0]],
                    holes: Vec::new(),
                }],
                ports: Vec::new(),
                y_bounds: [-1.0, 1.0],
            },
        );
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let attachments = vec![Attachment {
            id: 1,
            parent_id: 1,
            tech: "BaseHatch".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let composed = compose_current(
            &[room.clone(), hatch.clone()],
            &placements,
            &attachments,
            false,
        );
        let hatch_entry = composed
            .entries
            .iter()
            .find(|entry| entry.tech == "BaseHatch")
            .unwrap();
        assert!(hatch_entry.exterior() && !hatch_entry.missing_shape);
        assert!(
            hatch_entry.polygons[0]
                .0
                .iter()
                .any(|point| point[0] > 10.9 && point[1] < 2.1),
            "{:?}",
            hatch_entry.polygons
        );

        // Missing Corridor variant: flagged, no room fallback shape.
        let mut corridor = shaped_piece(
            "BaseCorridorI",
            vec![[0, 0, 0]],
            vec![[-2.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-2.5, 1.7]],
            Vec::new(),
        );
        corridor.cell_type = "Corridor".into();
        corridor.walls = vec![connector([2.5, 0.0, 0.0], [1, 0, 0])];
        let missing = compose_current(
            &[corridor, hatch],
            &[placed(1, "BaseCorridorI", [0.0, 0.0, 0.0], 0)],
            &attachments,
            false,
        );
        let hatch_entry = missing
            .entries
            .iter()
            .find(|entry| entry.tech == "BaseHatch")
            .unwrap();
        assert!(hatch_entry.missing_shape && hatch_entry.polygons.is_empty());
        // Current catalogue: a missing variant is an extractor gap a
        // reimport cannot fix, so no reimport warning.
        assert!(!missing.needs_reimport);

        // Merged partition: two halves in one cell become one entry.
        let mut large = shaped_piece(
            "BaseLargeRoom",
            (0..6)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[0.0, 0.0], [30.0, 0.0], [30.0, 15.0], [0.0, 15.0]],
            Vec::new(),
        );
        large.cell_type = "LargeRoom".into();
        let mut partition = piece("BasePartition", "InteriorModules", "module");
        partition.occupancy = "partition".into();
        partition.partition_floorplans.insert(
            "PartitionCentralI".into(),
            Floorplan {
                polygons: vec![FloorplanPolygon {
                    exterior: vec![[-2.5, -0.2], [2.5, -0.2], [2.5, 0.2], [-2.5, 0.2]],
                    holes: Vec::new(),
                }],
                ports: Vec::new(),
                y_bounds: [-1.0, 1.0],
            },
        );
        let partition_attachments = vec![
            Attachment {
                id: 1,
                parent_id: 1,
                tech: "BasePartition".into(),
                wall_slot: Some(28),
                ..Default::default()
            },
            Attachment {
                id: 2,
                parent_id: 1,
                tech: "BasePartition".into(),
                wall_slot: Some(29),
                ..Default::default()
            },
        ];
        let composed = compose_current(
            &[large, partition],
            &[placed(1, "BaseLargeRoom", [0.0, 0.0, 0.0], 0)],
            &partition_attachments,
            true,
        );
        assert_eq!(
            composed
                .entries
                .iter()
                .filter(|entry| entry.tech == "BasePartition")
                .count(),
            1,
            "{:?}",
            composed.entries
        );
    }

    #[test]
    fn joins_do_not_cross_bases_and_level_selection_is_by_value() {
        let a = shaped_piece(
            "A",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        let b = shaped_piece(
            "B",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        let mut first = placed(1, "A", [0.0, 0.0, 0.0], 0);
        first.base_id = 1;
        let mut second = placed(2, "B", [5.0, 0.0, 0.0], 0);
        second.base_id = 2;
        let composed = compose_current(&[a, b], &[first, second], &[], false);
        assert!(composed.joins.is_empty());

        let mut state = FloorplanState {
            selected_level: Some(2),
            show_interior: false,
            ..Default::default()
        };
        assert_eq!(state.selected_level, Some(2));
        state.selected_level = Some(2);
        assert_eq!(state.selected_level, Some(2));
    }

    #[test]
    fn interior_only_plan_still_shows_controls() {
        let mut radio = piece("Radio", "InteriorModules", "module");
        radio.occupancy = "free".into();
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 16.0);
        let mut state = FloorplanState::default();
        let mut layout = ShowLayout::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 400.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        layout = show_with_layout(
                            ui,
                            &[radio.clone()],
                            &[placed(1, "Radio", [0.0, 0.0, 0.0], 0)],
                            &[],
                            &[],
                            &mut state,
                            260.0,
                            FLOORPLAN_VERSION,
                            0,
                            false,
                            false,
                            false,
                        );
                    });
            },
        );
        assert!(layout.checkbox.width() > 0.0, "{layout:?}");
    }

    fn floor_plan_test() -> (Vec<Placement>, Vec<Attachment>) {
        let document: serde_json::Value =
            serde_json::from_str(include_str!("../assets/base-plan-floor-plan-test.json")).unwrap();
        assert_eq!(document["name"], "Floor Plan Test");
        (
            serde_json::from_value(document["plan"]["placements"].clone()).unwrap(),
            serde_json::from_value(document["plan"]["attachments"].clone()).unwrap(),
        )
    }

    #[test]
    fn floor_plan_test_fixture_composes_every_join_and_level() {
        let pieces = crate::base_planner_rules::floor_plan_test_catalogue();
        let (placements, attachments) = floor_plan_test();
        assert_eq!((placements.len(), attachments.len()), (70, 138));

        // Interior hidden: every placement plus the exterior hatches,
        // and only the 72 socket joins (9 of them vertical).
        let hidden = compose_current(&pieces, &placements, &attachments, false);
        assert_eq!(hidden.entries.len(), 93);
        assert_eq!(hidden.joins.len(), 72, "{:?}", hidden.joins);
        assert_eq!(hidden.joins.iter().filter(|join| join.vertical).count(), 9);
        assert_eq!(hidden.levels, vec![-1, 0, 1, 2, 3, 4]);
        assert_eq!(hidden.omitted, 0);
        assert!(!hidden.needs_reimport);
        assert!(
            hidden
                .entries
                .iter()
                .all(|entry| !entry.unknown && !entry.missing_shape && !entry.polygons.is_empty())
        );
        assert_eq!(
            hidden
                .entries
                .iter()
                .filter(|entry| entry.tech == "BaseHatch" && entry.exterior())
                .count(),
            23
        );

        // Show Interior adds every attachment on top of the same
        // socket joins; ladders keep actual shapes, no diamonds.
        let shown = compose_current(&pieces, &placements, &attachments, true);
        assert_eq!(shown.entries.len(), 208);
        assert_eq!(shown.joins.len(), 72, "{:?}", shown.joins);
        assert_eq!(shown.joins.iter().filter(|join| join.vertical).count(), 9);
        assert_eq!(shown.levels, vec![-1, 0, 1, 2, 3, 4]);
        assert_eq!(shown.omitted, 0);
        assert!(!shown.needs_reimport);
        assert!(
            shown
                .entries
                .iter()
                .all(|entry| !entry.unknown && !entry.missing_shape && !entry.polygons.is_empty())
        );
        for tech in [
            "BaseBulkhead",
            "BaseWindow",
            "BaseReinforcement",
            "BasePlanter",
            "BaseGlassDome",
            "BaseLargeGlassDome",
            "BaseWaterPark",
            "BaseObservatory",
            "BaseMoonpool",
            "BaseMapRoom",
            "BaseCorridorGlassI",
            "BaseCorridorGlassL",
        ] {
            assert!(
                shown.entries.iter().any(|entry| entry.tech == tech),
                "{tech} missing from the floorplan"
            );
        }

        // The whole plan stays inside the card at every level.
        let rect = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 480.0));
        for composed in [&hidden, &shown] {
            for selected in [None, Some(-1), Some(0), Some(2), Some(4)] {
                let geometry = floorplan_geometry(
                    composed,
                    rect,
                    selected,
                    [0.0, 0.0],
                    1.0,
                    JoinVisibility::ALL,
                );
                assert_mesh_inside(&geometry.mesh, rect);
            }
        }
    }

    #[test]
    #[ignore = "requires an imported builder catalogue in ATLAS_FLOORPLAN_CATALOGUE"]
    fn real_catalogue_floor_plan_test_fixture_is_legal_and_joined() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        if prepared.floorplan_version != FLOORPLAN_VERSION {
            return;
        }
        let (placements, attachments) = floor_plan_test();
        // Legal to build in plan order against the real catalogue,
        // collision bounds included, with every attachment allowed.
        let mut placed: Vec<Placement> = Vec::new();
        for placement in &placements {
            let piece = find_piece(&prepared.pieces, &placement.tech)
                .unwrap_or_else(|| panic!("unknown placement tech {}", placement.tech));
            crate::base_planner_rules::validate(
                piece,
                &prepared.pieces,
                &placed,
                &crate::base_planner_rules::Candidate {
                    position: placement.position,
                    yaw: placement.yaw,
                    ..Default::default()
                },
            )
            .unwrap_or_else(|error| {
                panic!(
                    "placement {} {} at {:?}: {error}",
                    placement.id, placement.tech, placement.position
                )
            });
            placed.push(placement.clone());
        }
        let mut attached: Vec<Attachment> = Vec::new();
        for item in &attachments {
            let piece = find_piece(&prepared.pieces, &item.tech)
                .unwrap_or_else(|| panic!("unknown attachment tech {}", item.tech));
            crate::base_planner_rules::interior_allowed(
                &prepared.pieces,
                &placements,
                &attached,
                item.parent_id,
                piece,
                item.wall_slot,
            )
            .unwrap_or_else(|error| {
                panic!(
                    "attachment {} {} on {} slot {:?}: {error}",
                    item.id, item.tech, item.parent_id, item.wall_slot
                )
            });
            attached.push(item.clone());
        }
        let hidden = compose_current(&prepared.pieces, &placements, &attachments, false);
        assert_eq!(hidden.joins.len(), 72, "{:?}", hidden.joins);
        assert_eq!(hidden.omitted, 0);
        assert!(!hidden.needs_reimport);
        let shown = compose_current(&prepared.pieces, &placements, &attachments, true);
        assert_eq!(shown.joins.len(), 72, "{:?}", shown.joins);
        assert_eq!(shown.omitted, 0);
        assert!(!shown.needs_reimport);
        assert!(
            shown
                .entries
                .iter()
                .all(|entry| !entry.unknown && !entry.missing_shape),
            "{:?}",
            shown
                .entries
                .iter()
                .filter(|entry| entry.unknown || entry.missing_shape)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn spanning_grid_cells_assign_every_level() {
        let mut connector = piece("BaseConnector", "BasePieces", "base_cell");
        connector.grid_cells = vec![[0, 0, 0], [0, 1, 0]];
        let composed = compose_current(
            &[connector],
            &[placed(1, "BaseConnector", [0.0, 0.0, 0.0], 0)],
            &[],
            false,
        );
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.entries[0].levels, BTreeSet::from([0, 1]));
        assert_eq!(composed.omitted, 0);
    }

    fn add_collar(piece: &mut Piece, slot: usize, centre: [f32; 2], half: f32) {
        let square = vec![
            [centre[0] - half, centre[1] - half],
            [centre[0] + half, centre[1] - half],
            [centre[0] + half, centre[1] + half],
            [centre[0] - half, centre[1] + half],
        ];
        let mut parts = piece
            .extra
            .get("mesh_parts")
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        parts.push(serde_json::json!({
            "wall_slot": slot,
            "connection_floorplan": {
                "polygons": [{"exterior": square, "holes": []}],
                "ports": [],
                "y_bounds": [-1.0, 1.0],
            },
        }));
        piece
            .extra
            .insert("mesh_parts".into(), serde_json::Value::Array(parts));
    }

    #[test]
    fn screenshot_arrangements_diagonal_mpr_large_openings_and_collars() {
        // Diagonal multipurpose-room face: the room wall carries no
        // connector (implicit corridor segment); the corridor in
        // the corner row joins on its own socket.
        let mut room = shaped_piece(
            "BaseRoom",
            (0..3)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[-2.5, -2.5], [12.5, -2.5], [12.5, 12.5], [-2.5, 12.5]],
            Vec::new(),
        );
        room.cell_type = "Room".into();
        room.walls = vec![connector([12.5, 0.0, 10.0], [1, 0, 0])];
        let mut corridor = shaped_piece(
            "BaseCorridorI",
            vec![[0, 0, 0]],
            vec![[-2.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-2.5, 1.7]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        corridor.cell_type = "Corridor".into();
        corridor.walls = vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])];
        let diagonal = compose_current(
            &[room, corridor],
            &[
                placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseCorridorI", [15.0, 0.0, 10.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(diagonal.joins.len(), 1, "{:?}", diagonal.joins);
        let endpoints = diagonal.joins[0].endpoints.unwrap();
        assert!(point_in_entry(&diagonal.entries[0], endpoints[0]));
        assert!(point_in_entry(&diagonal.entries[1], endpoints[1]));

        // Two Large Room openings on one side both survive dedupe,
        // each with collars from both sides; bridge endpoints land
        // inside both silhouettes.
        let mut large = shaped_piece(
            "BaseLargeRoom",
            (0..6)
                .flat_map(|x| (0..3).map(move |z| [x, 0, z]))
                .collect(),
            vec![[-2.5, -2.5], [27.5, -2.5], [27.5, 12.5], [-2.5, 12.5]],
            vec![
                connector([27.5, 0.0, 0.0], [1, 0, 0]),
                connector([27.5, 0.0, 10.0], [1, 0, 0]),
            ],
        );
        large.cell_type = "LargeRoom".into();
        large.walls = large.connectors.clone();
        add_collar(&mut large, 0, [27.5, 0.0], 1.9);
        add_collar(&mut large, 1, [27.5, 10.0], 1.9);
        let mut arm = shaped_piece(
            "BaseCorridorI",
            vec![[0, 0, 0]],
            vec![[-2.5, -1.7], [2.5, -1.7], [2.5, 1.7], [-2.5, 1.7]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        arm.cell_type = "Corridor".into();
        arm.walls = arm.connectors.clone();
        add_collar(&mut arm, 0, [-2.5, 0.0], 1.6);
        let composed = compose_current(
            &[large, arm],
            &[
                placed(1, "BaseLargeRoom", [0.0, 0.0, 0.0], 0),
                placed(2, "BaseCorridorI", [30.0, 0.0, 0.0], 0),
                placed(3, "BaseCorridorI", [30.0, 0.0, 10.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(composed.joins.len(), 2, "{:?}", composed.joins);
        for join in &composed.joins {
            assert_eq!(join.collar.len(), 2, "both-side collars: {join:?}");
            let (a, b) = join.entries.unwrap();
            let endpoints = join.endpoints.unwrap();
            assert!(
                point_in_entry(&composed.entries[a], endpoints[0]),
                "{join:?}"
            );
            assert!(
                point_in_entry(&composed.entries[b], endpoints[1]),
                "{join:?}"
            );
        }
        // Normal rendering: bridges off, both-side collars paint
        // at structural fill alpha 130 like the pieces, with no
        // bright bridge alpha anywhere.
        let geometry = floorplan_geometry(
            &composed,
            Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 300.0)),
            None,
            [0.0, 0.0],
            1.0,
            JoinVisibility::NORMAL,
        );
        let alphas: BTreeSet<u8> = geometry
            .mesh
            .vertices
            .iter()
            .map(|vertex| vertex.color.a())
            .collect();
        assert!(alphas.contains(&130), "structural fill missing: {alphas:?}");
        assert!(
            !alphas.contains(&225),
            "bright bridge fill present: {alphas:?}"
        );
        assert!(
            !alphas.contains(&120),
            "old collar fill present: {alphas:?}"
        );
    }

    #[test]
    fn global_best_port_matching_beats_entry_order() {
        // The poorer facing socket is listed first; the better one
        // must win the shared port because candidates are ranked
        // globally before any port is consumed.
        let a = shaped_piece(
            "A",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([2.5, 0.0, 0.0], [1, 0, 0])],
        );
        let poorer = shaped_piece(
            "B",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([-2.5, 0.0, 2.5], [-1, 0, 0])],
        );
        let better = shaped_piece(
            "C",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([-2.0, 0.0, 0.0], [-1, 0, 0])],
        );
        let composed = compose_current(
            &[a, poorer, better],
            &[
                placed(1, "A", [0.0, 0.0, 0.0], 0),
                placed(2, "B", [5.0, 0.0, 0.0], 0),
                placed(3, "C", [5.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(composed.joins.len(), 1, "{:?}", composed.joins);
        assert_eq!(composed.joins[0].entries, Some((0, 2)));
    }

    #[test]
    fn bridge_endpoint_reaches_offset_silhouette() {
        // Socket ray misses the offset silhouette entirely; the
        // bridge endpoint still lands inside it.
        let offset = shaped_piece(
            "A",
            vec![[0, 0, 0]],
            vec![[0.0, 5.0], [5.0, 5.0], [5.0, 10.0], [0.0, 10.0]],
            vec![connector([7.5, 0.0, 0.0], [1, 0, 0])],
        );
        let b = shaped_piece(
            "B",
            vec![[0, 0, 0]],
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            vec![connector([-2.5, 0.0, 0.0], [-1, 0, 0])],
        );
        let composed = compose_current(
            &[offset, b],
            &[
                placed(1, "A", [0.0, 0.0, 0.0], 0),
                placed(2, "B", [10.0, 0.0, 0.0], 0),
            ],
            &[],
            false,
        );
        assert_eq!(composed.joins.len(), 1, "{:?}", composed.joins);
        let endpoints = composed.joins[0].endpoints.unwrap();
        assert!(
            point_in_entry(&composed.entries[0], endpoints[0]),
            "{endpoints:?}"
        );
        assert!(
            point_in_entry(&composed.entries[1], endpoints[1]),
            "{endpoints:?}"
        );
    }
}
