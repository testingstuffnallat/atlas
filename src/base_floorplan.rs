//! Shared top-down base floorplan.
//!
//! Shapes are imported per piece (see `tools/extract_base_planner.py`);
//! this module only composes the pieces in one base, derives its levels
//! and marks joins that actually exist in that base. Interiors never
//! receive a shape. A ladder or bulkhead attachment may contribute a
//! route/door marker, but not a footprint.

use crate::base_planner_rules::{
    Attachment, CELL_SIZE, Piece, PieceLookup, Placement, attachment_transform, find_piece, rotate,
    world,
};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, Color32, Pos2, Stroke};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FloorplanState {
    /// 0 is Overall; 1.. are levels from bottom to top.
    pub selection: usize,
}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    exterior: bool,
    unknown: bool,
    position: [f32; 3],
    levels: BTreeSet<i32>,
    polygons: Vec<(Vec<[f32; 2]>, Vec<Vec<[f32; 2]>>)>,
    ports: Vec<([f32; 3], [f32; 3])>,
}

#[derive(Clone, Debug)]
struct Join {
    position: [f32; 3],
    normal: [f32; 3],
    levels: BTreeSet<i32>,
    vertical: bool,
    door: bool,
}

#[derive(Clone, Debug, Default)]
struct Composed {
    entries: Vec<Entry>,
    joins: Vec<Join>,
    levels: Vec<i32>,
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

fn compose(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
) -> Composed {
    let mut entries = Vec::new();
    for placement in placements.iter().take(5000) {
        if !placement.position.iter().all(|v| v.is_finite()) {
            continue;
        }
        let piece = find_piece(pieces, &placement.tech);
        if let Some(piece) = piece
            && !piece.is_floorplan_piece()
        {
            continue;
        }
        let polygons = piece
            .filter(|piece| piece.floorplan.is_valid())
            .map(|piece| {
                piece
                    .floorplan
                    .polygons
                    .iter()
                    .map(|polygon| {
                        let transform = |ring: &[[f32; 2]]| {
                            ring.iter()
                                .map(|point| {
                                    let rotated = rotate([point[0], 0.0, point[1]], placement.yaw);
                                    [
                                        rotated[0] + placement.position[0],
                                        rotated[2] + placement.position[2],
                                    ]
                                })
                                .collect::<Vec<_>>()
                        };
                        (
                            transform(&polygon.exterior),
                            polygon.holes.iter().map(|hole| transform(hole)).collect(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let ports = piece
            .map(|piece| {
                let source = if piece.floorplan.ports.is_empty() {
                    &piece.connectors
                } else {
                    &piece.floorplan.ports
                };
                source
                    .iter()
                    .filter(|port| port.kind == "connection")
                    .map(|port| {
                        (
                            world(port.position, placement),
                            rotate(port.normal.map(|v| v as f32), placement.yaw),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        entries.push(Entry {
            name: piece.map_or_else(|| placement.tech.clone(), |piece| piece.display_label()),
            exterior: piece.is_some_and(|piece| piece.kind == "exterior"),
            unknown: polygons.is_empty(),
            position: placement.position,
            levels: entry_levels(piece, placement),
            polygons,
            ports,
        });
    }

    // Pair authored ports exactly as placement snapping does: opposite
    // normals at the same world point. Unpaired ports stay closed and
    // draw nothing.
    #[derive(Clone, Copy)]
    struct PortRef {
        entry: usize,
        position: [f32; 3],
        normal: [f32; 3],
    }
    let ports: Vec<PortRef> = entries
        .iter()
        .enumerate()
        .flat_map(|(entry, item)| {
            item.ports.iter().map(move |(position, normal)| PortRef {
                entry,
                position: *position,
                normal: *normal,
            })
        })
        .collect();
    let mut used = vec![false; ports.len()];
    let mut joins = Vec::new();
    for (i, a) in ports.iter().enumerate() {
        if used[i] {
            continue;
        }
        let partner = ports.iter().enumerate().find(|(j, b)| {
            *j != i
                && !used[*j]
                && b.entry != a.entry
                && (0..3).all(|axis| (a.normal[axis] + b.normal[axis]).abs() < 0.01)
                && (0..3)
                    .map(|axis| (a.position[axis] - b.position[axis]).powi(2))
                    .sum::<f32>()
                    .sqrt()
                    < 0.06
        });
        if let Some((j, b)) = partner {
            used[i] = true;
            used[j] = true;
            let vertical = a.normal[1].abs() > 0.5;
            let mut levels = entries[a.entry].levels.clone();
            levels.extend(entries[b.entry].levels.iter().copied());
            joins.push(Join {
                position: a.position,
                normal: a.normal,
                levels,
                vertical,
                door: false,
            });
        }
    }

    // Ladder/bulkhead attachments are interiors, so no shape; mark only
    // the route or door they create.
    let placement_by_id: HashMap<u64, &Placement> = placements
        .iter()
        .map(|placement| (placement.id, placement))
        .collect();
    for attachment in attachments.iter().take(5000) {
        let Some(piece) = find_piece(pieces, &attachment.tech) else {
            continue;
        };
        let ladder = piece.occupancy == "ladder";
        let bulkhead = piece.occupancy == "bulkhead";
        if !ladder && !bulkhead {
            continue;
        }
        let Some(parent) = placement_by_id.get(&attachment.parent_id) else {
            continue;
        };
        let position = attachment_transform(pieces, parent, piece, attachment.wall_slot)
            .map(|(position, _)| position)
            .unwrap_or(parent.position);
        let parent_levels = find_piece(pieces, &parent.tech)
            .map(|owner| entry_levels(Some(owner), parent))
            .unwrap_or_else(|| BTreeSet::from([level_of_y(parent.position[1])]));
        let levels = if ladder {
            let lower = parent_levels.iter().next().copied().unwrap_or(0);
            BTreeSet::from([lower, lower + 1])
        } else {
            parent_levels
        };
        joins.push(Join {
            position,
            normal: [0.0, if ladder { 1.0 } else { 0.0 }, 0.0],
            levels,
            vertical: ladder,
            door: bulkhead,
        });
    }

    let levels = entries
        .iter()
        .flat_map(|entry| entry.levels.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Composed {
        entries,
        joins,
        levels,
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

fn point_in_triangle(point: [f32; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    let cross = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let signs = [cross(a, b, point), cross(b, c, point), cross(c, a, point)];
    // Strictly inside only: bridged holes repeat vertices, and a
    // point on an ear edge must not block clipping that ear.
    signs.iter().all(|v| *v > 1e-6) || signs.iter().all(|v| *v < -1e-6)
}

/// Ear-clip one simple ring. Imported silhouettes are simplified and
/// bounded, so this stays small; a malformed ring yields no fill rather
/// than looping forever.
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
            let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
            if cross <= 1e-9 {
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

/// Bridge each hole into the exterior ring, then ear-clip. The bridge
/// is traversed twice in opposite directions, which keeps the hole
/// unfilled without needing a general polygon tessellator dependency.
fn triangulate_polygon(exterior: &[[f32; 2]], holes: &[Vec<[f32; 2]>]) -> Vec<[[f32; 2]; 3]> {
    let mut ring = exterior.to_vec();
    if signed_area(&ring) < 0.0 {
        ring.reverse();
    }
    for hole in holes {
        if hole.len() < 3 {
            continue;
        }
        let mut hole = hole.clone();
        if signed_area(&hole) > 0.0 {
            hole.reverse();
        }
        let hole_start = hole
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]))
            .map(|(index, _)| index)
            .unwrap_or(0);
        let hole_point = hole[hole_start];
        let Some(outer_index) = ring
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                let distance =
                    |p: &[f32; 2]| (p[0] - hole_point[0]).powi(2) + (p[1] - hole_point[1]).powi(2);
                distance(a).total_cmp(&distance(b))
            })
            .map(|(index, _)| index)
        else {
            continue;
        };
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
    triangulate_ring(&ring)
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

fn alpha(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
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
    let composed = compose(pieces, placements, attachments);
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

    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for entry in &composed.entries {
        if entry.polygons.is_empty() {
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
    let entry_alpha = |entry: &Entry| -> u8 {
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
    };

    let mut draw_order: Vec<usize> = (0..composed.entries.len()).collect();
    draw_order.sort_by_key(|index| {
        composed.entries[*index]
            .levels
            .iter()
            .next()
            .copied()
            .unwrap_or(0)
    });
    for index in draw_order {
        let entry = &composed.entries[index];
        let fill_alpha = entry_alpha(entry);
        if fill_alpha == 0 {
            continue;
        }
        let base = if entry.exterior {
            crate::ui_polish::GOLD()
        } else {
            crate::ui_polish::ACCENT()
        };
        if entry.polygons.is_empty() {
            let point = project([entry.position[0], entry.position[2]]);
            let radius = (scale * 1.1).clamp(3.0, 9.0);
            painter.circle_filled(point, radius, alpha(base, fill_alpha));
            painter.circle_stroke(point, radius, Stroke::new(1.2_f32, alpha(base, 255)));
            painter.line_segment(
                [
                    point + egui::vec2(-radius * 0.55, -radius * 0.55),
                    point + egui::vec2(radius * 0.55, radius * 0.55),
                ],
                Stroke::new(1.2_f32, alpha(Color32::WHITE, fill_alpha)),
            );
            continue;
        }
        for (exterior, holes) in &entry.polygons {
            for triangle in triangulate_polygon(exterior, holes) {
                painter.add(egui::Shape::convex_polygon(
                    triangle.iter().map(|point| project(*point)).collect(),
                    alpha(base, fill_alpha.saturating_sub(105)),
                    Stroke::NONE,
                ));
            }
            for ring in std::iter::once(exterior).chain(holes.iter()) {
                let points: Vec<Pos2> = ring.iter().map(|point| project(*point)).collect();
                if points.len() >= 2 {
                    painter.add(egui::Shape::closed_line(
                        points,
                        Stroke::new(1.4_f32, alpha(base, fill_alpha)),
                    ));
                }
            }
        }
    }

    for join in &composed.joins {
        if let Some(level) = selected_level
            && !join.levels.contains(&level)
        {
            continue;
        }
        let point = project([join.position[0], join.position[2]]);
        if join.vertical {
            let radius = (scale * 0.85).clamp(4.0, 10.0);
            let diamond = vec![
                point + egui::vec2(0.0, -radius),
                point + egui::vec2(radius, 0.0),
                point + egui::vec2(0.0, radius),
                point + egui::vec2(-radius, 0.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                diamond,
                alpha(crate::ui_polish::GREEN(), 220),
                Stroke::new(1.2_f32, Color32::WHITE),
            ));
            painter.circle_filled(point, 1.8, Color32::WHITE);
        } else {
            // Connector neck/door: a short filled bridge across the
            // shared port, oriented along the port normal.
            let normal = egui::vec2(join.normal[0], -join.normal[2]).normalized();
            let side = egui::vec2(-normal.y, normal.x);
            let length = (scale * 1.5).clamp(5.0, 18.0);
            let width = (scale * 0.85).clamp(3.5, 11.0);
            let corners = vec![
                point - normal * length - side * width,
                point + normal * length - side * width,
                point + normal * length + side * width,
                point - normal * length + side * width,
            ];
            painter.add(egui::Shape::convex_polygon(
                corners,
                alpha(
                    if join.door {
                        crate::ui_polish::GOLD()
                    } else {
                        crate::ui_polish::GREEN()
                    },
                    225,
                ),
                Stroke::new(1.0_f32, Color32::WHITE),
            ));
        }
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
        if let Some(entry) = composed.entries.iter().rev().find(|entry| {
            entry_alpha(entry) > 0
                && (entry.polygons.iter().any(|(exterior, holes)| {
                    point_in_ring(world, exterior)
                        && !holes.iter().any(|hole| point_in_ring(world, hole))
                }) || (entry.polygons.is_empty()
                    && (world[0] - entry.position[0]).hypot(world[1] - entry.position[2]) < 2.5))
        }) {
            response.clone().hover_text_once(if entry.unknown {
                format!("{} – no imported shape", entry.name)
            } else {
                entry.name.clone()
            });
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
        if composed
            .entries
            .iter()
            .any(|entry| entry.exterior && entry_alpha(entry) > 0)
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
        let composed = compose(&pieces, &placements, &[]);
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

    #[test]
    fn spanning_grid_cells_assign_every_level() {
        let mut connector = piece("BaseConnector", "BasePieces", "base_cell");
        connector.grid_cells = vec![[0, 0, 0], [0, 1, 0]];
        let composed = compose(
            &[connector],
            &[placed(1, "BaseConnector", [0.0, 0.0, 0.0], 0)],
            &[],
        );
        assert_eq!(composed.levels, vec![0, 1]);
        assert_eq!(composed.entries[0].levels, BTreeSet::from([0, 1]));
    }
}
