//! Shared top-down base floorplan.
//!
//! Shapes are imported per piece (see `tools/extract_base_planner.py`);
//! this module only composes the pieces in one base, derives its levels
//! and marks joins that actually exist in that base. Hatch, bulkhead
//! and ladder route attachments contribute only their gold door
//! marker or vertical diamond, never a generic interior footprint.

use crate::base_planner_rules::{
    Attachment, CELL_SIZE, FLOORPLAN_VERSION, Piece, PieceLookup, Placement, attachment_transform,
    find_piece, occupied_cells, partition_visual, placement_render_yaw, ring_area, rotate,
    sanitize_floorplan, sanitize_ring, world,
};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, Color32, Pos2, Rect};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FloorplanState {
    /// 0 is Overall; 1.. are levels from bottom to top.
    pub selection: usize,
    /// Session-only experiment toggle; each surface owns its state
    /// and it is never persisted.
    pub show_interior: bool,
}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    tech: String,
    cell_type: String,
    exterior: bool,
    interior: bool,
    unknown: bool,
    missing_shape: bool,
    position: [f32; 3],
    levels: BTreeSet<i32>,
    polygons: Vec<(Vec<[f32; 2]>, Vec<Vec<[f32; 2]>>)>,
    ports: Vec<([f32; 3], [f32; 3])>,
    walls: Vec<([f32; 3], [f32; 3])>,
    cells: BTreeSet<[i32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum JoinSource {
    Cell,
    Wall,
    Exact,
    Attachment,
}

#[derive(Clone, Debug)]
struct Join {
    position: [f32; 3],
    normal: [f32; 3],
    levels: BTreeSet<i32>,
    vertical: bool,
    door: bool,
    /// Rendered width in world metres. Ordinary necks derive this
    /// from the narrower silhouette opening at the socket; door
    /// markers and vertical diamonds use their capped marker sizes.
    width: f32,
    endpoints: Option<[[f32; 2]; 2]>,
    entries: Option<(usize, usize)>,
    source: JoinSource,
}

#[derive(Clone, Debug, Default)]
struct Composed {
    entries: Vec<Entry>,
    joins: Vec<Join>,
    levels: Vec<i32>,
    needs_reimport: bool,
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
    include_floorplan_ports: bool,
) -> Vec<([f32; 3], [f32; 3])> {
    let mut out: Vec<([f32; 3], [f32; 3])> = Vec::new();
    let sources = if include_floorplan_ports {
        piece
            .connectors
            .iter()
            .chain(piece.floorplan.ports.iter())
            .collect::<Vec<_>>()
    } else {
        piece.walls.iter().collect::<Vec<_>>()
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

fn same_entry_pair(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a == b || a == (b.1, b.0),
        _ => false,
    }
}

fn joins_match(existing: &Join, join: &Join) -> bool {
    if existing.vertical != join.vertical {
        return false;
    }
    if join.vertical {
        // A vertical connector has a socket at each end with the same
        // X/Z; that is one route and one diamond, however far apart
        // the sockets are in Y.
        return (existing.position[0] - join.position[0])
            .hypot(existing.position[2] - join.position[2])
            < 0.35;
    }
    let axis = join_axis(join.normal);
    if join_axis(existing.normal) != axis {
        return false;
    }
    if same_entry_pair(existing.entries, join.entries) {
        let lateral = (0..3)
            .filter(|dimension| *dimension != axis)
            .map(|dimension| (existing.position[dimension] - join.position[dimension]).powi(2))
            .sum::<f32>()
            .sqrt();
        let axial = (existing.position[axis] - join.position[axis]).abs();
        lateral < 0.4 && axial < 3.0
    } else {
        // A bulkhead attachment records only its parent entry, while
        // the exact socket join records both rooms. They are the same
        // door when their position and axis agree.
        distance(existing.position, join.position) < 0.35
    }
}

fn add_join(joins: &mut Vec<Join>, join: Join) {
    if let Some(existing) = joins
        .iter_mut()
        .find(|existing| joins_match(existing, &join))
    {
        let levels = existing.levels.union(&join.levels).copied().collect();
        let door = existing.door || join.door;
        if join.source > existing.source {
            *existing = join;
        } else {
            if existing.endpoints.is_none() {
                existing.endpoints = join.endpoints;
            }
            if existing.entries.is_none() {
                existing.entries = join.entries;
            }
        }
        existing.levels = levels;
        existing.door = door;
        return;
    }
    joins.push(join);
}

fn has_join(joins: &[Join], a: usize, b: usize, axis: usize, position: [f32; 3]) -> bool {
    let mut normal = [0.0; 3];
    normal[axis] = 1.0;
    let candidate = Join {
        position,
        normal,
        levels: BTreeSet::new(),
        vertical: false,
        door: false,
        width: 0.0,
        endpoints: None,
        entries: Some((a, b)),
        source: JoinSource::Cell,
    };
    joins.iter().any(|join| joins_match(join, &candidate))
}

/// A wall can support a fallback join only when that face is also a
/// connection face: a same-facing socket at the same lateral position.
/// Closed room/corridor faces have walls but no such socket.
fn wall_is_connection_face(
    entry_index: usize,
    entry: &Entry,
    wall_position: [f32; 3],
    wall_normal: [f32; 3],
    used_ports: &BTreeSet<(usize, usize)>,
) -> bool {
    let axis = join_axis(wall_normal);
    entry
        .ports
        .iter()
        .enumerate()
        .any(|(index, (position, normal))| {
            !used_ports.contains(&(entry_index, index))
                && (0..3).all(|dimension| (normal[dimension] - wall_normal[dimension]).abs() < 0.01)
                && (position[1] - wall_position[1]).abs() < 0.4
                && (0..3)
                    .filter(|dimension| *dimension != axis && *dimension != 1)
                    .all(|dimension| (position[dimension] - wall_position[dimension]).abs() < 0.4)
                && (position[axis] - wall_position[axis]).abs() <= 3.0
        })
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

/// Connector evidence facing across one shared cell face. Touching
/// cells alone never prove an opening.
fn has_facing_port(entry: &Entry, axis: usize, sign: i32, face: [f32; 3]) -> bool {
    entry.ports.iter().any(|(position, normal)| {
        (normal[axis] - sign as f32).abs() < 0.01
            && (0..3)
                .filter(|dimension| *dimension != axis)
                .all(|dimension| normal[dimension].abs() < 0.01)
            && (position[1] - face[1]).abs() < 0.4
            && (0..3)
                .filter(|dimension| *dimension != axis && *dimension != 1)
                .all(|dimension| (position[dimension] - face[dimension]).abs() <= 2.6)
            && (position[axis] - face[axis]).abs() <= 3.0
    })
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
    // Span the actual gap, extending only 0.15 m into each side so
    // antialiasing cannot leave a visible seam. A silhouette the ray
    // misses gets the same bounded overlap at the socket rather than
    // an invented fixed-length neck.
    let distance = silhouette_boundary_distance(entry, origin, direction).unwrap_or(0.0) + 0.15;
    [
        origin[0] + direction[0] * distance,
        origin[1] + direction[1] * distance,
    ]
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
        .chunks_exact(2)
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
    .clamp(1.6, 2.6);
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

fn transformed_polygons(
    piece: &Piece,
    position: [f32; 3],
    yaw_degrees: f32,
) -> Vec<(Vec<[f32; 2]>, Vec<Vec<[f32; 2]>>)> {
    let mut floorplan = piece.floorplan.clone();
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
                        // Match rules::rotate quarter turns, extended
                        // to authored attachment yaw in degrees.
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

fn is_hatch(piece: &Piece) -> bool {
    piece.occupancy == "wall"
        && (piece.key() == "BaseHatch"
            || piece
                .extra
                .get("face_type")
                .and_then(|value| value.as_str())
                == Some("Hatch"))
}

/// Route attachments are represented by their door/vertical marker
/// alone. Their assembled geometry is not a room footprint and must
/// not appear as a pink Show Interior shape.
fn is_route_attachment(piece: &Piece) -> bool {
    piece.occupancy == "ladder" || piece.occupancy == "bulkhead" || is_hatch(piece)
}

fn compose(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    show_interior: bool,
    floorplan_version: u64,
) -> Composed {
    let mut entries = Vec::new();
    for placement in placements.iter().take(5000) {
        if !placement.position.iter().all(|value| value.is_finite()) {
            continue;
        }
        let piece = find_piece(pieces, &placement.tech);
        let interior = piece.is_some_and(|piece| piece.is_interior_floorplan_piece());
        if interior && (!show_interior || piece.is_some_and(is_route_attachment)) {
            continue;
        }
        let polygons = piece.map_or_else(Vec::new, |piece| {
            transformed_polygons(
                piece,
                placement.position,
                placement_render_yaw(pieces, placements, placement),
            )
        });
        let missing_shape = piece.is_some_and(|piece| {
            piece.has_usable_geometry() && (piece.is_floorplan_piece() || show_interior)
        }) && polygons.is_empty();
        entries.push(Entry {
            name: piece.map_or_else(|| placement.tech.clone(), |piece| piece.display_label()),
            tech: placement.tech.clone(),
            cell_type: piece.map_or_else(String::new, |piece| piece.cell_type.clone()),
            exterior: piece.is_some_and(|piece| piece.kind == "exterior"),
            interior,
            unknown: piece.is_none(),
            missing_shape,
            position: placement.position,
            levels: entry_levels(piece, placement),
            polygons,
            ports: if interior {
                Vec::new()
            } else {
                piece.map_or_else(Vec::new, |piece| dedup_connectors(piece, placement, true))
            },
            walls: if interior {
                Vec::new()
            } else {
                piece.map_or_else(Vec::new, |piece| dedup_connectors(piece, placement, false))
            },
            cells: if interior {
                BTreeSet::new()
            } else {
                piece.map_or_else(BTreeSet::new, |piece| occupied_cells(piece, placement))
            },
        });
    }

    let mut joins = Vec::new();

    // Exact socket pairs first: current connectors and imported
    // floorplan ports are unioned and deduplicated, so a connector
    // correction is never hidden by an older port copy.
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
    socket_candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut used_ports = BTreeSet::new();
    for (_, i, j) in socket_candidates {
        let (a, b) = (ports[i], ports[j]);
        if !used_ports.insert((a.entry, a.index)) || !used_ports.insert((b.entry, b.index)) {
            continue;
        }
        let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
        let vertical = a.normal[1].abs() > 0.5;
        let mut levels = entries[a.entry].levels.clone();
        levels.extend(entries[b.entry].levels.iter().copied());
        let geometry = neck_geometry(&entries, a.entry, b.entry, position, a.normal);
        add_join(
            &mut joins,
            Join {
                position,
                normal: a.normal,
                levels,
                vertical,
                door: false,
                width: geometry.map_or(1.1, |(_, width)| width),
                endpoints: geometry.map(|(endpoints, _)| endpoints),
                entries: Some((a.entry, b.entry)),
                source: JoinSource::Exact,
            },
        );
    }

    // Wall-slot pairs are a gated fallback for socket copies that
    // disagree in position. Both faces must be connection faces and
    // no exact join may already cover the pair/axis.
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
    let mut wall_candidates = Vec::new();
    for (i, a) in walls.iter().enumerate() {
        if a.normal[1].abs() > 0.5 {
            continue;
        }
        for (j, b) in walls.iter().enumerate().skip(i + 1) {
            if a.entry == b.entry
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
            if (-0.1..=6.5).contains(&separation) && lateral < 0.4 {
                wall_candidates.push((lateral + separation.abs() * 0.01, i, j));
            }
        }
    }
    wall_candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut used_walls = BTreeSet::new();
    for (_, i, j) in wall_candidates {
        let (a, b) = (walls[i], walls[j]);
        if used_walls.contains(&(a.entry, a.index))
            || used_walls.contains(&(b.entry, b.index))
            || !wall_is_connection_face(
                a.entry,
                &entries[a.entry],
                a.position,
                a.normal,
                &used_ports,
            )
            || !wall_is_connection_face(
                b.entry,
                &entries[b.entry],
                b.position,
                b.normal,
                &used_ports,
            )
        {
            continue;
        }
        let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
        let axis = join_axis(a.normal);
        if !entries_adjacent_along_axis(
            &entries[a.entry],
            &entries[b.entry],
            axis,
            a.normal[axis].signum() as i32,
            position,
        ) || has_join(&joins, a.entry, b.entry, axis, position)
        {
            continue;
        }
        used_walls.insert((a.entry, a.index));
        used_walls.insert((b.entry, b.index));
        let mut levels = entries[a.entry].levels.clone();
        levels.extend(entries[b.entry].levels.iter().copied());
        let geometry = neck_geometry(&entries, a.entry, b.entry, position, a.normal);
        add_join(
            &mut joins,
            Join {
                position,
                normal: a.normal,
                levels,
                vertical: false,
                door: false,
                width: geometry.map_or(2.0, |(_, width)| width),
                endpoints: geometry.map(|(endpoints, _)| endpoints),
                entries: Some((a.entry, b.entry)),
                source: JoinSource::Wall,
            },
        );
    }

    // Occupied-cell adjacency is only a gated horizontal fallback:
    // both pieces need connector evidence facing across the shared
    // face. Stacked rooms alone never create a vertical join, and
    // foundations/exterior components do not join by touching.
    for a_index in 0..entries.len() {
        for b_index in a_index + 1..entries.len() {
            let (a, b) = (&entries[a_index], &entries[b_index]);
            if a.exterior
                || b.exterior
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
            for axis in [0usize, 2usize] {
                for sign in [-1i32, 1] {
                    let faces: Vec<[f32; 3]> = horizontal_faces
                        .iter()
                        .filter(|(face_axis, face_sign, _)| {
                            *face_axis == axis && *face_sign == sign
                        })
                        .map(|(_, _, face)| *face)
                        .collect();
                    if faces.is_empty() {
                        continue;
                    }
                    // Each shared face is considered separately so
                    // parallel connections between the same pair are
                    // not collapsed to one centroid.
                    for centroid in faces {
                        if !has_facing_port(a, axis, sign, centroid)
                            || !has_facing_port(b, axis, -sign, centroid)
                            || has_join(&joins, a_index, b_index, axis, centroid)
                        {
                            continue;
                        }
                        let mut normal = [0.0; 3];
                        normal[axis] = sign as f32;
                        let mut levels = a.levels.clone();
                        levels.extend(b.levels.iter().copied());
                        let geometry = neck_geometry(&entries, a_index, b_index, centroid, normal);
                        add_join(
                            &mut joins,
                            Join {
                                position: centroid,
                                normal,
                                levels,
                                vertical: false,
                                door: false,
                                width: geometry.map_or(2.0, |(_, width)| width),
                                endpoints: geometry.map(|(endpoints, _)| endpoints),
                                entries: Some((a_index, b_index)),
                                source: JoinSource::Cell,
                            },
                        );
                    }
                }
            }
        }
    }

    // Ladder, bulkhead and hatch attachments have no footprint; mark
    // only the route or door they create.
    let placement_by_id: HashMap<u64, &Placement> = placements
        .iter()
        .map(|placement| (placement.id, placement))
        .collect();
    let entry_by_placement: HashMap<u64, usize> = placements
        .iter()
        .filter_map(|placement| {
            entries
                .iter()
                .position(|entry| {
                    entry.tech == placement.tech
                        && distance(entry.position, placement.position) < 0.01
                })
                .map(|index| (placement.id, index))
        })
        .collect();
    for attachment in attachments.iter().take(5000) {
        let Some(piece) = find_piece(pieces, &attachment.tech) else {
            continue;
        };
        let ladder = piece.occupancy == "ladder";
        let bulkhead = piece.occupancy == "bulkhead";
        let hatch = is_hatch(piece);
        if !ladder && !bulkhead && !hatch {
            continue;
        }
        let Some(parent) = placement_by_id.get(&attachment.parent_id) else {
            continue;
        };
        let position = attachment_transform(pieces, parent, piece, attachment.wall_slot)
            .map(|(position, _)| position)
            .unwrap_or(parent.position);
        let parent_piece = find_piece(pieces, &parent.tech);
        let normal = if ladder {
            [0.0, 1.0, 0.0]
        } else if hatch {
            // Diagonal room walls store an axis-aligned integer
            // normal; the authored wall rotation is the true route
            // direction. Rotation 0 is +X and increases toward -Z.
            parent_piece
                .and_then(|owner| {
                    attachment
                        .wall_slot
                        .and_then(|slot| owner.walls.get(slot))
                        .map(|wall| {
                            let angle = (wall.rotation + parent.yaw as f32 * 90.0).to_radians();
                            [angle.cos(), 0.0, -angle.sin()]
                        })
                })
                .unwrap_or([1.0, 0.0, 0.0])
        } else {
            // Bulkheads sit on a connection socket; use that socket
            // direction rather than the hatch wall-rotation convention.
            parent_piece
                .and_then(|owner| {
                    let wall = owner.walls.get(attachment.wall_slot?)?;
                    let socket = owner.connectors.iter().find(|connector| {
                        connector.normal == wall.normal
                            && match wall.cell {
                                Some(cell) => connector.cell == Some(cell),
                                None => connector
                                    .position
                                    .iter()
                                    .zip(wall.position)
                                    .all(|(a, b)| (a - b).abs() < 0.01),
                            }
                    });
                    Some(rotate(
                        socket
                            .map_or(wall.normal, |socket| socket.normal)
                            .map(|value| value as f32),
                        parent.yaw,
                    ))
                })
                .unwrap_or([1.0, 0.0, 0.0])
        };
        let parent_levels = parent_piece
            .map(|owner| entry_levels(Some(owner), parent))
            .unwrap_or_else(|| BTreeSet::from([level_of_y(parent.position[1])]));
        let levels = if ladder {
            let lower = parent_levels.iter().next().copied().unwrap_or(0);
            BTreeSet::from([lower, lower + 1])
        } else {
            parent_levels
        };
        let endpoints = (!ladder).then(|| {
            let direction = [normal[0], normal[2]];
            [
                [
                    position[0] - direction[0] * 0.8,
                    position[2] - direction[1] * 0.8,
                ],
                [
                    position[0] + direction[0] * 0.8,
                    position[2] + direction[1] * 0.8,
                ],
            ]
        });
        add_join(
            &mut joins,
            Join {
                position,
                normal,
                levels,
                vertical: ladder,
                door: bulkhead || hatch,
                width: if ladder { 1.1 } else { 0.5 },
                endpoints,
                entries: entry_by_placement
                    .get(&attachment.parent_id)
                    .map(|index| (*index, *index)),
                source: JoinSource::Attachment,
            },
        );
    }

    clip_connected_corridor_caps(&mut entries, &joins);

    if show_interior {
        for attachment in attachments.iter().take(5000) {
            let Some(piece) = find_piece(pieces, &attachment.tech) else {
                continue;
            };
            if !piece.is_interior_floorplan_piece() || is_route_attachment(piece) {
                continue;
            }
            let Some(parent) = placement_by_id.get(&attachment.parent_id) else {
                continue;
            };
            let transform = if piece.occupancy == "partition" {
                attachment.wall_slot.and_then(|slot| {
                    let owner = find_piece(pieces, &parent.tech)?;
                    let cell = *owner.grid_cells.get(slot / 4)?;
                    let normals = [[0, 0, 1], [0, 0, -1], [1, 0, 0], [-1, 0, 0]];
                    let normal = normals[slot % 4];
                    let local = std::array::from_fn(|axis| {
                        cell[axis] as f32 * CELL_SIZE[axis]
                            + normal[axis] as f32 * CELL_SIZE[axis] * 0.5
                    });
                    let world_normal = rotate(normal.map(|value| value as f32), parent.yaw);
                    Some((
                        world(local, parent),
                        world_normal[0].atan2(world_normal[2]).to_degrees(),
                    ))
                })
            } else if piece.occupancy == "partition_door" {
                attachment
                    .wall_slot
                    .and_then(|slot| {
                        partition_visual(
                            pieces,
                            placements,
                            attachments,
                            attachment.parent_id,
                            slot / 4,
                        )
                    })
                    .map(|visual| (visual.door_position, visual.door_yaw))
                    .or_else(|| attachment_transform(pieces, parent, piece, attachment.wall_slot))
            } else {
                attachment_transform(pieces, parent, piece, attachment.wall_slot)
            };
            let Some((position, yaw)) = transform else {
                // Free furniture attachments carry no saved position;
                // never invent one.
                continue;
            };
            let polygons = transformed_polygons(piece, position, yaw);
            let parent_levels = find_piece(pieces, &parent.tech)
                .map(|owner| entry_levels(Some(owner), parent))
                .unwrap_or_else(|| BTreeSet::from([level_of_y(parent.position[1])]));
            let levels = parent_levels;
            entries.push(Entry {
                name: piece.display_label(),
                tech: attachment.tech.clone(),
                cell_type: piece.cell_type.clone(),
                exterior: false,
                interior: true,
                unknown: false,
                missing_shape: piece.has_usable_geometry() && polygons.is_empty(),
                position,
                levels,
                polygons,
                ports: Vec::new(),
                walls: Vec::new(),
                cells: BTreeSet::new(),
            });
        }
    }

    let levels = entries
        .iter()
        .flat_map(|entry| entry.levels.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let needs_reimport =
        floorplan_version != FLOORPLAN_VERSION || entries.iter().any(|entry| entry.missing_shape);
    Composed {
        entries,
        joins,
        levels,
        needs_reimport,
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
    let signs = [cross(a, b, point), cross(b, c, point), cross(c, a, point)];
    // Strictly inside only: bridged holes repeat vertices, and a
    // point on an ear edge must not block clipping that ear.
    signs.iter().all(|value| *value > 1e-6) || signs.iter().all(|value| *value < -1e-6)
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

    fn add_filled_outline(
        &mut self,
        points: &[Pos2],
        fill: Color32,
        stroke_width: f32,
        stroke: Color32,
    ) {
        self.add_polygon(points, fill);
        self.add_ring(points, stroke_width, stroke);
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
    scale: f32,
    entry_alphas: Vec<u8>,
    // Read by the level-alpha regression test; rendering uses the
    // same values while building the mesh.
    #[cfg_attr(not(test), allow(dead_code))]
    join_alphas: Vec<u8>,
}

/// Half the rendered join width in points. Width itself is stored in
/// world metres, so a neck keeps the same physical size at every
/// floorplan scale; only a sub-point visibility floor is applied.
fn join_half_width_points(join: &Join, scale: f32) -> f32 {
    (join.width * scale * 0.5).max(if join.door { 0.75 } else { 1.0 })
}

/// Vertical diamonds grow with the plan, but only modestly: a route
/// marker should stay readable on a whole-base plan without becoming
/// a room-sized shape when zoomed to one compartment.
fn diamond_radius_points(scale: f32) -> f32 {
    (scale * 0.55).clamp(3.5, 8.0)
}

/// Compose the whole floorplan into one unfeathered mesh. Draw order
/// (lower levels first, interiors above rooms, joins last) is the
/// triangle order inside the mesh, so alpha blending is unchanged.
fn floorplan_geometry(
    composed: &Composed,
    rect: Rect,
    selected_level: Option<i32>,
) -> FloorplanGeometry {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for entry in &composed.entries {
        if entry.unknown && entry.polygons.is_empty() {
            min[0] = min[0].min(entry.position[0] - 2.5);
            max[0] = max[0].max(entry.position[0] + 2.5);
            min[1] = min[1].min(entry.position[2] - 2.5);
            max[1] = max[1].max(entry.position[2] + 2.5);
        }
        for (exterior, _) in &entry.polygons {
            for point in exterior {
                min[0] = min[0].min(point[0]);
                max[0] = max[0].max(point[0]);
                min[1] = min[1].min(point[1]);
                max[1] = max[1].max(point[1]);
            }
        }
    }
    for join in &composed.joins {
        let mut points = vec![[join.position[0], join.position[2]]];
        if let Some(endpoints) = join.endpoints {
            points.extend(endpoints);
        }
        for point in points {
            min[0] = min[0].min(point[0]);
            max[0] = max[0].max(point[0]);
            min[1] = min[1].min(point[1]);
            max[1] = max[1].max(point[1]);
        }
    }
    if !min[0].is_finite() {
        min = [-2.5, -2.5];
        max = [2.5, 2.5];
    }
    let span = [(max[0] - min[0]).max(5.0), (max[1] - min[1]).max(5.0)];
    let scale = ((rect.width() - 24.0) / span[0])
        .min((rect.height() - 24.0) / span[1])
        .max(0.01);
    let center = [(min[0] + max[0]) * 0.5, (min[1] + max[1]) * 0.5];
    let project = |point: [f32; 2]| {
        rect.center()
            + egui::vec2(
                (point[0] - center[0]) * scale,
                -(point[1] - center[1]) * scale,
            )
    };
    let level_rank = |level: i32| {
        composed
            .levels
            .iter()
            .position(|candidate| *candidate == level)
            .unwrap_or(0)
    };
    let levels_alpha = |levels: &BTreeSet<i32>, vertical: bool| {
        if let Some(level) = selected_level {
            return if levels.contains(&level) { 235 } else { 0 };
        }
        if composed.levels.len() <= 1 {
            return 235;
        }
        let ranks = levels.iter().map(|level| level_rank(*level));
        // Entries and vertical routes use their highest level. A
        // horizontal join belongs to the lower of the levels its two
        // entries span, so lower-level necks fade with their pieces
        // instead of covering them at full strength.
        let rank = if vertical {
            ranks.max().unwrap_or(0)
        } else {
            ranks.min().unwrap_or(0)
        };
        let fraction = rank as f32 / (composed.levels.len() - 1) as f32;
        (55.0 + fraction * 180.0) as u8
    };
    let entry_alphas: Vec<u8> = composed
        .entries
        .iter()
        .map(|entry| levels_alpha(&entry.levels, true))
        .collect();
    let join_alphas: Vec<u8> = composed
        .joins
        .iter()
        .map(|join| levels_alpha(&join.levels, join.vertical))
        .collect();

    let mut builder = FloorplanMesh::new(rect);
    let mut draw_order: Vec<usize> = (0..composed.entries.len()).collect();
    draw_order.sort_by_key(|index| {
        let entry = &composed.entries[*index];
        (
            entry.interior,
            entry.levels.iter().next().copied().unwrap_or(0),
        )
    });
    for index in draw_order {
        let entry = &composed.entries[index];
        let fill_alpha = entry_alphas[index];
        if fill_alpha == 0 {
            continue;
        }
        let base = if entry.interior {
            crate::ui_polish::PINK()
        } else if entry.exterior {
            crate::ui_polish::GOLD()
        } else {
            crate::ui_polish::ACCENT()
        };
        if entry.missing_shape || (entry.polygons.is_empty() && !entry.unknown) {
            // Known zero-geometry pieces have no invented footprint.
            continue;
        }
        if entry.polygons.is_empty() {
            // Unknown/modded piece marker.
            let point = project([entry.position[0], entry.position[2]]);
            let radius = (scale * 1.1).clamp(3.0, 9.0);
            builder.add_disc(point, radius, alpha(base, fill_alpha));
            let ring: Vec<Pos2> = (0..24)
                .map(|step| {
                    let angle = step as f32 / 24.0 * std::f32::consts::TAU;
                    point + egui::vec2(angle.cos(), angle.sin()) * radius
                })
                .collect();
            builder.add_ring(&ring, 1.2, alpha(base, 255));
            builder.add_segment(
                point + egui::vec2(-radius * 0.55, -radius * 0.55),
                point + egui::vec2(radius * 0.55, radius * 0.55),
                1.2,
                alpha(Color32::WHITE, fill_alpha),
            );
            continue;
        }
        for (exterior, holes) in &entry.polygons {
            let fill = alpha(
                base,
                fill_alpha.saturating_sub(if entry.interior { 45 } else { 105 }),
            );
            for triangle in triangulate_polygon(exterior, holes) {
                let points: Vec<Pos2> = triangle.iter().map(|point| project(*point)).collect();
                builder.add_polygon(&points, fill);
            }
            for ring in std::iter::once(exterior).chain(holes.iter()) {
                let points: Vec<Pos2> = ring.iter().map(|point| project(*point)).collect();
                builder.add_ring(&points, 1.4, alpha(base, fill_alpha));
            }
        }
    }

    let has_shape = composed
        .entries
        .iter()
        .any(|entry| !entry.polygons.is_empty());
    for (join_index, join) in composed.joins.iter().enumerate() {
        if composed.needs_reimport && !has_shape {
            break;
        }
        let join_alpha = join_alphas[join_index];
        if join_alpha == 0 {
            continue;
        }
        let fill_alpha = (join_alpha as u16 * 225 / 235) as u8;
        let point = project([join.position[0], join.position[2]]);
        if join.vertical {
            let radius = diamond_radius_points(scale);
            let diamond = [
                point + egui::vec2(0.0, -radius),
                point + egui::vec2(radius, 0.0),
                point + egui::vec2(0.0, radius),
                point + egui::vec2(-radius, 0.0),
            ];
            builder.add_filled_outline(
                &diamond,
                alpha(crate::ui_polish::GREEN(), fill_alpha),
                1.2,
                alpha(Color32::WHITE, join_alpha),
            );
            builder.add_disc(point, 1.8, alpha(Color32::WHITE, join_alpha));
        } else {
            // Connector neck/door spans the actual gap between the
            // two silhouettes (or wall faces), not a fixed length.
            let (start, end) = join.endpoints.map_or_else(
                || {
                    let normal = egui::vec2(join.normal[0], -join.normal[2]).normalized();
                    // No derived endpoints: keep the same 1.6 m cap
                    // as a door marker, in world metres.
                    let half_length = scale * 0.8;
                    (point - normal * half_length, point + normal * half_length)
                },
                |endpoints| (project(endpoints[0]), project(endpoints[1])),
            );
            let direction = (end - start).normalized();
            let side = egui::vec2(-direction.y, direction.x);
            let width = join_half_width_points(join, scale);
            let corners = [
                start - side * width,
                end - side * width,
                end + side * width,
                start + side * width,
            ];
            builder.add_filled_outline(
                &corners,
                alpha(
                    if join.door {
                        crate::ui_polish::GOLD()
                    } else {
                        crate::ui_polish::GREEN()
                    },
                    fill_alpha,
                ),
                1.0,
                alpha(Color32::WHITE, join_alpha),
            );
        }
    }

    FloorplanGeometry {
        mesh: builder.mesh,
        center,
        scale,
        entry_alphas,
        join_alphas,
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct ControlLayout {
    height: f32,
    checkbox_row: usize,
    badge_row: Option<usize>,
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
/// Level, its slider, Show Interior and the optional exterior badge.
/// The slider is measured at its preferred compact rail width: in a
/// wrapped row it does not shrink merely to pull the checkbox up.
fn control_layout(ui: &egui::Ui, width: f32, level_count: usize, has_badge: bool) -> ControlLayout {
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
    let badge_width = has_badge.then(|| {
        measured_text(ui, "Exterior Components", egui::TextStyle::Small, true).x
            + crate::ui_polish::BADGE_HORIZONTAL_PADDING
    });

    let mut rows: Vec<Vec<f32>> = Vec::new();
    let checkbox_row;
    let mut badge_row = None;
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
    checkbox_row = place(&mut rows, checkbox_width);
    if let Some(badge_width) = badge_width {
        badge_row = Some(place(&mut rows, badge_width));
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
    let row_count = rows.len();
    ControlLayout {
        height: row_height * row_count as f32 + spacing.y * row_count.saturating_sub(1) as f32,
        checkbox_row,
        badge_row,
    }
}

/// Total height for a desired plan height at the current width,
/// reserving the widest control arrangement (including the badge).
pub fn total_height(ui: &egui::Ui, plan_height: f32) -> f32 {
    plan_height
        + ui.spacing().item_spacing.y
        + control_layout(ui, ui.available_width(), 99, true).height
}

#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
struct ShowLayout {
    total: Rect,
    plan: Rect,
    controls: Rect,
    checkbox: Rect,
    badge: Option<Rect>,
}
impl Default for ShowLayout {
    fn default() -> Self {
        Self {
            total: Rect::NOTHING,
            plan: Rect::NOTHING,
            controls: Rect::NOTHING,
            checkbox: Rect::NOTHING,
            badge: None,
        }
    }
}

/// Draw the floorplan plus its Overall/level slider. The caller owns
/// the selection state so Saved Bases, Base Sharing and the planner
/// floating preview each keep their own. `height` is the total
/// allocated height, including the controls below the plan.
pub fn show(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    state: &mut FloorplanState,
    height: f32,
    floorplan_version: u64,
) {
    show_with_layout(
        ui,
        pieces,
        placements,
        attachments,
        state,
        height,
        floorplan_version,
    );
}

fn show_with_layout(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    state: &mut FloorplanState,
    height: f32,
    floorplan_version: u64,
) -> ShowLayout {
    let composed = compose(
        pieces,
        placements,
        attachments,
        state.show_interior,
        floorplan_version,
    );
    if composed.entries.is_empty() {
        return ShowLayout::default();
    }
    state.selection = state.selection.min(composed.levels.len());
    let selected_level = state
        .selection
        .checked_sub(1)
        .and_then(|index| composed.levels.get(index).copied());
    let has_badge = composed.entries.iter().any(|entry| {
        entry.exterior && selected_level.is_none_or(|level| entry.levels.contains(&level))
    });
    let width = ui.available_width().max(1.0);
    let controls = control_layout(ui, width, composed.levels.len(), has_badge);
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
    let response = ui.interact(rect, ui.id().with("floorplan-plan"), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        crate::ui_polish::CARD_RADIUS,
        crate::ui_polish::TEXT_EDIT_FILL(),
    );

    let FloorplanGeometry {
        mesh,
        center,
        scale,
        entry_alphas,
        ..
    } = floorplan_geometry(&composed, rect, selected_level);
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
    crate::ui_polish::painted_label(
        &painter,
        rect.left_bottom() + egui::vec2(8.0, -8.0),
        egui::Align2::LEFT_BOTTOM,
        "Floor Plan – top down",
        crate::ui_polish::diagram_font(ui, 0.61),
        crate::ui_polish::MUTED(),
        (rect.width() - 16.0).max(1.0),
    );
    if response.hovered()
        && let Some(pointer) = response.hover_pos()
    {
        let world = [
            center[0] + (pointer.x - rect.center().x) / scale,
            center[1] - (pointer.y - rect.center().y) / scale,
        ];
        if let Some((_, entry)) = composed
            .entries
            .iter()
            .enumerate()
            .filter(|(index, entry)| {
                entry_alphas[*index] > 0
                    && (entry.polygons.iter().any(|(exterior, holes)| {
                        point_in_ring(world, exterior)
                            && !holes.iter().any(|hole| point_in_ring(world, hole))
                    }) || (entry.unknown
                        && entry.polygons.is_empty()
                        && (world[0] - entry.position[0]).hypot(world[1] - entry.position[2])
                            < 2.5))
            })
            .max_by_key(|(index, entry)| (entry.interior, *index))
        {
            response.clone().hover_text_once(entry.name.clone());
        }
    }

    let mut checkbox_rect = Rect::NOTHING;
    let mut badge_rect = None;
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
            let label = if state.selection == 0 {
                "Overall".to_owned()
            } else {
                format!("Level {}", state.selection)
            };
            let slider = egui::Slider::new(&mut state.selection, 0..=composed.levels.len())
                .show_value(false)
                .step_by(1.0);
            crate::ui_polish::compact_slider_with_side_label(
                ui,
                slider,
                &label,
                crate::ui_polish::text_width(ui, "Level 99"),
                "base-floorplan-level",
            );
            start_row(ui, controls.checkbox_row);
            checkbox_rect = ui.checkbox(&mut state.show_interior, "Show Interior").rect;
            if has_badge {
                if let Some(badge_row) = controls.badge_row {
                    start_row(ui, badge_row);
                }
                badge_rect = Some(
                    crate::ui_polish::badge(ui, "Exterior Components", crate::ui_polish::GOLD())
                        .rect,
                );
            }
        });
    });
    ShowLayout {
        total: total_rect,
        plan: rect,
        controls: controls_rect,
        checkbox: checkbox_rect,
        badge: badge_rect,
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
            show_interior,
            FLOORPLAN_VERSION,
        )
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
        let mut upper = piece("BaseCorridorI", "BasePieces", "base_cell");
        upper.floorplan.ports = vec![Connector {
            position: [0.0, -1.75, 0.0],
            normal: [0, -1, 0],
            kind: "connection".into(),
            ..Default::default()
        }];
        // Same tech in the catalog resolves to the first record, so use
        // distinct techs for the vertical pair in this fixture.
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
        assert!(composed.entries.iter().any(|entry| entry.exterior));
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
        assert_eq!(composed.joins.len(), 4, "{:?}", composed.joins);
        assert_eq!(
            composed.joins.iter().filter(|join| join.vertical).count(),
            0,
            "stacked Large Rooms without a ladder have no vertical route"
        );
        assert_eq!(composed.joins.iter().filter(|join| join.door).count(), 1);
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
        // wide rooms are capped at 2.6 m.
        for (a_width, b_width, expected) in [(1.0, 2.0, 2.0), (0.5, 2.0, 1.6), (5.0, 5.0, 2.6)] {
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
        assert!((compartment_room.joins[0].width - 2.6).abs() < 0.01);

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
        assert!((observatory_join.joins[0].width - 2.6).abs() < 0.01);
    }

    #[test]
    fn marker_sizes_scale_in_world_metres_with_caps() {
        let join = |width: f32, door: bool| Join {
            position: [0.0; 3],
            normal: [1.0, 0.0, 0.0],
            levels: BTreeSet::from([0]),
            vertical: false,
            door,
            width,
            endpoints: Some([[-0.8, 0.0], [0.8, 0.0]]),
            entries: None,
            source: JoinSource::Attachment,
        };
        // Ordinary neck: 2.6 m wide at both scales.
        assert!((join_half_width_points(&join(2.6, false), 1.0) - 1.3).abs() < 0.01);
        assert!((join_half_width_points(&join(2.6, false), 10.0) - 13.0).abs() < 0.01);
        // Hatch/bulkhead marker: 0.5 m wide, with only a sub-point
        // visibility floor on a whole-base plan; its stored length
        // is capped at 1.6 m.
        assert!((join_half_width_points(&join(0.5, true), 1.0) - 0.75).abs() < 0.01);
        assert!((join_half_width_points(&join(0.5, true), 10.0) - 2.5).abs() < 0.01);
        let endpoints = join(0.5, true).endpoints.unwrap();
        assert!((endpoints[1][0] - endpoints[0][0] - 1.6).abs() < 0.01);
        // Vertical diamond grows modestly between its floor and cap.
        assert!((diamond_radius_points(1.0) - 3.5).abs() < 0.01);
        assert!((diamond_radius_points(10.0) - 5.5).abs() < 0.01);
        assert!((diamond_radius_points(100.0) - 8.0).abs() < 0.01);
    }

    #[test]
    fn show_interior_adds_free_and_attached_shapes_but_markers_always() {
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
        assert_eq!(hidden.entries.len(), 1);
        assert_eq!(hidden.joins.len(), 3);
        assert_eq!(hidden.joins.iter().filter(|join| join.door).count(), 2);
        assert!(hidden.joins.iter().any(|join| join.vertical));

        let shown = compose_current(&pieces, &placements, &attachments, true);
        // Only ordinary interior pieces gain a footprint. Hatch,
        // bulkhead and ladder keep their markers and gain no pink
        // assembled shape.
        assert_eq!(
            shown.entries.iter().filter(|entry| entry.interior).count(),
            2
        );
        assert!(
            !shown.entries.iter().any(|entry| matches!(
                entry.tech.as_str(),
                "BaseHatch" | "BaseBulkhead" | "BaseLadder"
            )),
            "{:?}",
            shown.entries
        );
        assert_eq!(shown.joins.iter().filter(|join| join.door).count(), 2);
        assert_eq!(shown.joins.iter().filter(|join| join.vertical).count(), 1);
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
    fn missing_structural_shape_requests_catalogue_reimport() {
        let mut room = piece("BaseRoom", "BasePieces", "base_cell");
        room.floorplan.polygons.clear();
        let composed = compose_current(
            &[room],
            &[placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)],
            &[],
            false,
        );
        assert!(composed.needs_reimport);
        assert!(composed.entries[0].missing_shape);
        assert!(!composed.entries[0].unknown);
    }

    #[test]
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
        assert_eq!(structural.len(), 20);
        for piece in structural {
            assert!(!piece.floorplan.polygons.is_empty(), "{}", piece.tech);
            for polygon in &piece.floorplan.polygons {
                let triangles = triangulate_polygon(&polygon.exterior, &polygon.holes);
                assert!(!triangles.is_empty(), "{}", piece.tech);
                let expected = ring_area(&polygon.exterior)
                    - polygon
                        .holes
                        .iter()
                        .map(|hole| ring_area(hole))
                        .sum::<f32>();
                let area: f32 = triangles
                    .iter()
                    .map(|triangle| signed_area(triangle).abs())
                    .sum();
                assert!(
                    (area - expected).abs() <= (expected * 0.002).max(0.02),
                    "{} area {area} expected {expected}",
                    piece.tech
                );
            }
        }
        assert_eq!(
            prepared
                .pieces
                .iter()
                .filter(|piece| piece.is_interior_floorplan_piece())
                .count(),
            47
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
            let geometry = floorplan_geometry(&composed, rect, selected);
            assert_mesh_inside(&geometry.mesh, rect);
        }
    }

    #[test]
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
            let geometry = floorplan_geometry(&composed, rect, None);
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
            let geometry = floorplan_geometry(&composed, small, selected);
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
                                        &mut state,
                                        height,
                                        FLOORPLAN_VERSION,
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
            for rect in [Some(layout.checkbox), layout.badge].into_iter().flatten() {
                assert!(
                    rect.left() >= layout.total.left() - 0.5
                        && rect.right() <= layout.total.right() + 0.5
                        && rect.top() >= layout.controls.top() - 0.5
                        && rect.bottom() <= layout.total.bottom() + 0.5,
                    "{width}x{height} text {text_size}: {rect:?} outside {layout:?}"
                );
            }
            assert!(layout.plan.bottom() <= layout.controls.top());
            assert!(layout.controls.bottom() <= layout.total.bottom() + 0.5);
        }
    }

    #[test]
    fn obsolete_floorplan_version_requests_reimport_with_shapes() {
        let pieces = vec![piece("BaseRoom", "BasePieces", "base_cell")];
        let placements = vec![placed(1, "BaseRoom", [0.0, 0.0, 0.0], 0)];
        let current = compose(&pieces, &placements, &[], false, FLOORPLAN_VERSION);
        assert!(!current.needs_reimport);
        assert!(!current.entries[0].polygons.is_empty());
        let obsolete = compose(&pieces, &placements, &[], false, FLOORPLAN_VERSION - 1);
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
                (composed.joins[0].width - 2.6).abs() < 0.01,
                "Observatory neck width {}",
                composed.joins[0].width
            );
        }
    }

    #[test]
    fn real_hatch_and_bulkhead_markers_follow_route_direction() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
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
                let door = composed.joins.iter().find(|join| join.door).unwrap();
                let endpoints = door.endpoints.unwrap();
                let delta = [
                    endpoints[1][0] - endpoints[0][0],
                    endpoints[1][1] - endpoints[0][1],
                ];
                let length = delta[0].hypot(delta[1]);
                let angle = (room.walls[slot].rotation + parent_yaw as f32 * 90.0).to_radians();
                let expected = [angle.cos(), -angle.sin()];
                assert!((length - 1.6).abs() < 0.01, "slot {slot} length {length}");
                assert!(
                    (door.width - 0.5).abs() < 0.01,
                    "hatch width {}",
                    door.width
                );
                assert!(
                    (delta[0] / length - expected[0]).abs() < 0.01
                        && (delta[1] / length - expected[1]).abs() < 0.01,
                    "slot {slot} yaw {parent_yaw}: {delta:?} expected {expected:?}"
                );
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
                let composed = compose_current(&prepared.pieces, &placements, &attachments, false);
                let door = composed.joins.iter().find(|join| join.door).unwrap();
                let endpoints = door.endpoints.unwrap();
                let delta = [
                    endpoints[1][0] - endpoints[0][0],
                    endpoints[1][1] - endpoints[0][1],
                ];
                let length = delta[0].hypot(delta[1]);
                let wall = &room.walls[slot];
                let socket = room
                    .connectors
                    .iter()
                    .find(|connector| {
                        connector.normal == wall.normal && connector.cell == wall.cell
                    })
                    .unwrap();
                let normal = rotate(socket.normal.map(|value| value as f32), parent_yaw);
                assert!((length - 1.6).abs() < 0.01, "bulkhead slot {slot}");
                assert!(
                    (door.width - 0.5).abs() < 0.01,
                    "bulkhead width {}",
                    door.width
                );
                assert!(
                    (delta[0] / length - normal[0]).abs() < 0.01
                        && (delta[1] / length - normal[2]).abs() < 0.01,
                    "bulkhead slot {slot} yaw {parent_yaw}: {delta:?} expected {normal:?}"
                );
            }
        }
    }

    #[test]
    fn real_route_attachments_have_markers_without_footprints() {
        let Some(prepared) = real_catalogue() else {
            return;
        };
        // Multipurpose Room diagonal hatch: gold marker follows the
        // 45-degree wall, with no pink hatch footprint, while an
        // ordinary interior Fabricator keeps its footprint.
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
            !diagonal
                .entries
                .iter()
                .any(|entry| entry.tech == "BaseHatch")
        );
        assert!(
            diagonal
                .entries
                .iter()
                .any(|entry| entry.tech == "Fabricator" && entry.interior)
        );
        let doors: Vec<_> = diagonal.joins.iter().filter(|join| join.door).collect();
        assert_eq!(doors.len(), 1);
        let endpoints = doors[0].endpoints.unwrap();
        let delta = [
            endpoints[1][0] - endpoints[0][0],
            endpoints[1][1] - endpoints[0][1],
        ];
        let length = delta[0].hypot(delta[1]);
        assert!((length - 1.6).abs() < 0.01);
        assert!((delta[0] / length - std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);
        assert!((delta[1] / length + std::f32::consts::FRAC_1_SQRT_2).abs() < 0.01);

        // Bulkhead and ladder likewise keep only their markers.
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
        assert!(
            !bulkhead_ladder
                .entries
                .iter()
                .any(|entry| matches!(entry.tech.as_str(), "BaseBulkhead" | "BaseLadder"))
        );
        assert_eq!(
            bulkhead_ladder
                .joins
                .iter()
                .filter(|join| join.door)
                .count(),
            1
        );
        assert_eq!(
            bulkhead_ladder
                .joins
                .iter()
                .filter(|join| join.vertical)
                .count(),
            1
        );

        // Screenshot case: hatches at the compartments above and
        // below a vertical connector. One vertical diamond and two
        // gold hatch markers remain; neither hatch draws a pink
        // assembled footprint around the connector.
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
        assert!(
            !vertical_connector
                .entries
                .iter()
                .any(|entry| entry.tech == "BaseHatch"),
            "{:?}",
            vertical_connector.entries
        );
        assert_eq!(
            vertical_connector
                .joins
                .iter()
                .filter(|join| join.vertical)
                .count(),
            1
        );
        assert_eq!(
            vertical_connector
                .joins
                .iter()
                .filter(|join| join.door)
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
            false,
        );
        let vertical: Vec<_> = ladder.joins.iter().filter(|join| join.vertical).collect();
        assert_eq!(vertical.len(), 1);
        assert!(distance(vertical[0].position, expected) < 0.01);
        assert!((vertical[0].width - 1.1).abs() < 0.01);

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
        assert_eq!(
            connector.joins.iter().filter(|join| join.vertical).count(),
            1,
            "{:?}",
            connector.joins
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
            assert!((join.width - 2.6).abs() < 0.01, "neck width {}", join.width);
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
                    (join.width - 2.6).abs() < 0.01,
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
    }
}
