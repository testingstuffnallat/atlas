//! Shared top-down base floorplan.
//!
//! Shapes are imported per piece (see `tools/extract_base_planner.py`);
//! this module only composes the pieces in one base, derives its levels
//! and marks joins that actually exist in that base. Interiors never
//! receive a shape. A ladder or bulkhead attachment may contribute a
//! route/door marker, but not a footprint.

use crate::base_planner_rules::{
    Attachment, CELL_SIZE, Piece, PieceLookup, Placement, attachment_transform, find_piece,
    ladder_render_transform, occupied_cells, partition_visual, ring_area, rotate,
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

#[derive(Clone, Debug)]
struct Join {
    position: [f32; 3],
    normal: [f32; 3],
    levels: BTreeSet<i32>,
    vertical: bool,
    door: bool,
    endpoints: Option<[[f32; 2]; 2]>,
    entries: Option<(usize, usize)>,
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

fn add_join(joins: &mut Vec<Join>, join: Join) {
    if let Some(existing) = joins.iter_mut().find(|existing| {
        existing.vertical == join.vertical
            && distance(existing.position, join.position) < 0.35
            && (join.vertical
                || (0..3).all(|axis| {
                    (existing.normal[axis].abs() - join.normal[axis].abs()).abs() < 0.01
                }))
    }) {
        existing.levels.extend(join.levels);
        existing.door |= join.door;
        if existing.endpoints.is_none() {
            existing.endpoints = join.endpoints;
        }
        if existing.entries.is_none() {
            existing.entries = join.entries;
        }
        return;
    }
    joins.push(join);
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

fn ray_to_silhouette(entry: &Entry, origin: [f32; 2], direction: [f32; 2]) -> Option<[f32; 2]> {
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
    nearest.map(|t| {
        // Extend slightly into the silhouette so antialiasing cannot
        // leave a visible gap at the join.
        let t = t + 0.15;
        [origin[0] + direction[0] * t, origin[1] + direction[1] * t]
    })
}

fn neck_endpoints(
    entries: &[Entry],
    a: usize,
    b: usize,
    midpoint: [f32; 3],
    normal: [f32; 3],
) -> Option<[[f32; 2]; 2]> {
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
    let fallback = |sign: f32| {
        [
            origin[0] + direction[0] * sign * 2.75,
            origin[1] + direction[1] * sign * 2.75,
        ]
    };
    Some([
        ray_to_silhouette(&entries[a], origin, [-direction[0], -direction[1]])
            .unwrap_or_else(|| fallback(-1.0)),
        ray_to_silhouette(&entries[b], origin, direction).unwrap_or_else(|| fallback(1.0)),
    ])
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

fn compose(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    show_interior: bool,
) -> Composed {
    let mut entries = Vec::new();
    for placement in placements.iter().take(5000) {
        if !placement.position.iter().all(|value| value.is_finite()) {
            continue;
        }
        let piece = find_piece(pieces, &placement.tech);
        let interior = piece.is_some_and(|piece| piece.is_interior_floorplan_piece());
        if interior && !show_interior {
            continue;
        }
        let polygons = piece.map_or_else(Vec::new, |piece| {
            transformed_polygons(piece, placement.position, placement.yaw as f32 * 90.0)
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
        add_join(
            &mut joins,
            Join {
                position,
                normal: a.normal,
                levels,
                vertical,
                door: false,
                endpoints: neck_endpoints(&entries, a.entry, b.entry, position, a.normal),
                entries: Some((a.entry, b.entry)),
            },
        );
    }

    // Wall-slot pairs cover pieces whose socket copies disagree or
    // are absent. Facing walls must align laterally; the neck spans
    // the actual wall faces rather than a fixed screen length.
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
        if !used_walls.insert((a.entry, a.index)) || !used_walls.insert((b.entry, b.index)) {
            continue;
        }
        let position = std::array::from_fn(|axis| (a.position[axis] + b.position[axis]) * 0.5);
        let mut levels = entries[a.entry].levels.clone();
        levels.extend(entries[b.entry].levels.iter().copied());
        add_join(
            &mut joins,
            Join {
                position,
                normal: a.normal,
                levels,
                vertical: false,
                door: false,
                endpoints: Some([
                    [a.position[0], a.position[2]],
                    [b.position[0], b.position[2]],
                ]),
                entries: Some((a.entry, b.entry)),
            },
        );
    }

    // Occupied-cell adjacency is the fallback for stacked rooms and
    // pieces without usable socket/wall evidence. Foundations and
    // exterior components do not create room joins merely by touching.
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
            let mut stacked_cells = Vec::new();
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
                let above = [cell[0], cell[1] + 1, cell[2]];
                let below = [cell[0], cell[1] - 1, cell[2]];
                if b.cells.contains(&above) || b.cells.contains(&below) {
                    stacked_cells.push(*cell);
                }
            }
            if !stacked_cells.is_empty() {
                let centroid = [
                    stacked_cells
                        .iter()
                        .map(|cell| cell[0] as f32 * CELL_SIZE[0])
                        .sum::<f32>()
                        / stacked_cells.len() as f32,
                    (a.position[1] + b.position[1]) * 0.5,
                    stacked_cells
                        .iter()
                        .map(|cell| cell[2] as f32 * CELL_SIZE[2])
                        .sum::<f32>()
                        / stacked_cells.len() as f32,
                ];
                let already = joins.iter().any(|join| {
                    join.vertical
                        && join.entries.is_some_and(|pair| {
                            pair == (a_index, b_index) || pair == (b_index, a_index)
                        })
                });
                if !already {
                    let mut levels = a.levels.clone();
                    levels.extend(b.levels.iter().copied());
                    add_join(
                        &mut joins,
                        Join {
                            position: centroid,
                            normal: [0.0, 1.0, 0.0],
                            levels,
                            vertical: true,
                            door: false,
                            endpoints: None,
                            entries: Some((a_index, b_index)),
                        },
                    );
                }
            }
            // One fallback neck per shared direction, at the centroid
            // of that direction's shared faces.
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
                    let centroid = std::array::from_fn(|dimension| {
                        faces.iter().map(|face| face[dimension]).sum::<f32>() / faces.len() as f32
                    });
                    let mut normal = [0.0; 3];
                    normal[axis] = sign as f32;
                    let already = joins.iter().any(|join| {
                        !join.vertical
                            && join.entries.is_some_and(|pair| {
                                pair == (a_index, b_index) || pair == (b_index, a_index)
                            })
                            && (join.normal[axis].abs() - 1.0).abs() < 0.01
                    });
                    if already {
                        continue;
                    }
                    let mut levels = a.levels.clone();
                    levels.extend(b.levels.iter().copied());
                    add_join(
                        &mut joins,
                        Join {
                            position: centroid,
                            normal,
                            levels,
                            vertical: false,
                            door: false,
                            endpoints: neck_endpoints(&entries, a_index, b_index, centroid, normal),
                            entries: Some((a_index, b_index)),
                        },
                    );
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
        let hatch = piece.occupancy == "wall"
            && (piece.key() == "BaseHatch"
                || piece
                    .extra
                    .get("face_type")
                    .and_then(|value| value.as_str())
                    == Some("Hatch"));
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
        } else {
            parent_piece
                .and_then(|owner| {
                    attachment
                        .wall_slot
                        .and_then(|slot| owner.walls.get(slot))
                        .map(|wall| rotate(wall.normal.map(|value| value as f32), parent.yaw))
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
                    position[0] - direction[0] * 1.25,
                    position[2] - direction[1] * 1.25,
                ],
                [
                    position[0] + direction[0] * 1.25,
                    position[2] + direction[1] * 1.25,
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
                endpoints,
                entries: entry_by_placement
                    .get(&attachment.parent_id)
                    .map(|index| (*index, *index)),
            },
        );
    }

    if show_interior {
        for attachment in attachments.iter().take(5000) {
            let Some(piece) = find_piece(pieces, &attachment.tech) else {
                continue;
            };
            if !piece.is_interior_floorplan_piece() {
                continue;
            }
            let Some(parent) = placement_by_id.get(&attachment.parent_id) else {
                continue;
            };
            let transform = if piece.occupancy == "ladder" {
                ladder_render_transform(pieces, placements, parent, piece, attachment.wall_slot)
            } else if piece.occupancy == "partition" {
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
            let levels = if piece.occupancy == "ladder" {
                let lower = parent_levels.iter().next().copied().unwrap_or(0);
                BTreeSet::from([lower, lower + 1])
            } else {
                parent_levels
            };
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
    let needs_reimport = entries.iter().any(|entry| entry.missing_shape);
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

fn point_in_ring(point: [f32; 2], ring: &[[f32; 2]]) -> bool {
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
    let entry_alphas: Vec<u8> = composed
        .entries
        .iter()
        .map(|entry| {
            if let Some(level) = selected_level {
                return if entry.levels.contains(&level) {
                    235
                } else {
                    0
                };
            }
            if composed.levels.len() <= 1 {
                return 235;
            }
            let rank = entry
                .levels
                .iter()
                .map(|level| level_rank(*level))
                .max()
                .unwrap_or(0);
            let fraction = rank as f32 / (composed.levels.len() - 1) as f32;
            (55.0 + fraction * 180.0) as u8
        })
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
    for join in &composed.joins {
        if composed.needs_reimport && !has_shape {
            break;
        }
        if let Some(level) = selected_level
            && !join.levels.contains(&level)
        {
            continue;
        }
        let point = project([join.position[0], join.position[2]]);
        if join.vertical {
            let radius = (scale * 0.85).clamp(4.0, 10.0);
            let diamond = [
                point + egui::vec2(0.0, -radius),
                point + egui::vec2(radius, 0.0),
                point + egui::vec2(0.0, radius),
                point + egui::vec2(-radius, 0.0),
            ];
            builder.add_filled_outline(
                &diamond,
                alpha(crate::ui_polish::GREEN(), 220),
                1.2,
                Color32::WHITE,
            );
            builder.add_disc(point, 1.8, Color32::WHITE);
        } else {
            // Connector neck/door spans the actual gap between the
            // two silhouettes (or wall faces), not a fixed length.
            let (start, end) = join.endpoints.map_or_else(
                || {
                    let normal = egui::vec2(join.normal[0], -join.normal[2]).normalized();
                    let length = (scale * 1.5).clamp(5.0, 18.0);
                    (point - normal * length, point + normal * length)
                },
                |endpoints| (project(endpoints[0]), project(endpoints[1])),
            );
            let direction = (end - start).normalized();
            let side = egui::vec2(-direction.y, direction.x);
            let width = (scale * 0.55).clamp(2.5, 8.0);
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
                    225,
                ),
                1.0,
                Color32::WHITE,
            );
        }
    }

    FloorplanGeometry {
        mesh: builder.mesh,
        center,
        scale,
        entry_alphas,
    }
}

/// Draw the floorplan plus its Overall/level slider. The caller owns
/// the selection state so Saved Bases, Base Sharing and the planner
/// floating preview each keep their own.
pub fn show(
    ui: &mut egui::Ui,
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    state: &mut FloorplanState,
    height: f32,
    _compact: bool,
) {
    let composed = compose(pieces, placements, attachments, state.show_interior);
    if composed.entries.is_empty() {
        return;
    }
    state.selection = state.selection.min(composed.levels.len());
    let selected_level = state
        .selection
        .checked_sub(1)
        .and_then(|index| composed.levels.get(index).copied());

    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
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
        ui.checkbox(&mut state.show_interior, "Show Interior");
        if composed
            .entries
            .iter()
            .enumerate()
            .any(|(index, entry)| entry.exterior && entry_alphas[index] > 0)
        {
            crate::ui_polish::badge(ui, "Exterior Components", crate::ui_polish::GOLD());
        }
    });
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
        let composed = compose(&pieces, &placements, &[], false);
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
    fn screenshot_base_joins_reach_silhouettes_and_stack() {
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
        let composed = compose(&pieces, &placements, &attachments, false);
        assert!(!composed.needs_reimport);
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.joins.len(), 5, "{:?}", composed.joins);
        assert_eq!(
            composed.joins.iter().filter(|join| join.vertical).count(),
            1
        );
        assert_eq!(composed.joins.iter().filter(|join| join.door).count(), 1);
        let moonpool_join = composed
            .joins
            .iter()
            .find(|join| (join.position[0] - 27.5).abs() < 0.01)
            .unwrap();
        let endpoints = moonpool_join.endpoints.unwrap();
        assert!(endpoints[0][0] <= 26.68, "{endpoints:?}");
        assert!(endpoints[1][0] >= 28.92, "{endpoints:?}");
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
        room.walls = vec![connector([10.0, 0.0, 5.0], [1, 0, 0])];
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
        let mut sign = piece("Sign", "Miscellaneous", "interior");
        sign.bounds = [0.0; 6];
        sign.floorplan.polygons.clear();
        let pieces = vec![room, fabricator, hatch, ladder, sign];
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
        ];
        let hidden = compose(&pieces, &placements, &attachments, false);
        assert_eq!(hidden.entries.len(), 1);
        assert_eq!(hidden.joins.len(), 2);
        assert!(hidden.joins.iter().any(|join| join.door));
        assert!(hidden.joins.iter().any(|join| join.vertical));

        let shown = compose(&pieces, &placements, &attachments, true);
        assert_eq!(
            shown.entries.iter().filter(|entry| entry.interior).count(),
            4
        );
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
        let hatch = shown
            .entries
            .iter()
            .find(|entry| entry.tech == "BaseHatch")
            .unwrap();
        assert_eq!(hatch.position, [10.0, 0.0, 5.0]);
        assert_eq!(hatch.levels, BTreeSet::from([0]));
        let ladder = shown
            .entries
            .iter()
            .find(|entry| entry.tech == "BaseLadder")
            .unwrap();
        assert_eq!(ladder.levels, BTreeSet::from([0, 1]));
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
        let composed = compose(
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
        let composed = compose(&pieces, &placements, &[], false);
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
            let composed = compose(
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
        let composed = compose(&prepared.pieces, &placements, &[], true);
        let small = Rect::from_min_size(egui::pos2(4.0, 8.0), egui::vec2(360.0, 240.0));
        for selected in [None, Some(0), Some(1), Some(2)] {
            let geometry = floorplan_geometry(&composed, small, selected);
            assert_mesh_inside(&geometry.mesh, small);
        }
    }

    #[test]
    fn spanning_grid_cells_assign_every_level() {
        let mut connector = piece("BaseConnector", "BasePieces", "base_cell");
        connector.grid_cells = vec![[0, 0, 0], [0, 1, 0]];
        let composed = compose(
            &[connector],
            &[placed(1, "BaseConnector", [0.0, 0.0, 0.0], 0)],
            &[],
            false,
        );
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.entries[0].levels, BTreeSet::from([0, 1]));
    }
}
