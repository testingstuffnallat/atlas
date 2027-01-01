//! Offline, deterministic Habitat Builder placement constraints.
//!
//! Rule provenance and limits are recorded in docs/BASE_PLACEMENT_RULES.md.
//! Geometry, recipes and component metadata are imported locally. This module
//! never runs Unity or assumes that a render mesh is a physics collider.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const CELL_SIZE: [f32; 3] = [5.0, 3.5, 5.0];
/// Current imported floorplan record version. Keep in step with
/// `FLOORPLAN_VERSION` in tools/extract_base_planner.py; an older
/// Builder Catalogue is Stale rather than silently drawn.
pub const FLOORPLAN_VERSION: u64 = 6;
/// Secondary decorative polygons below both limits are removed at
/// import and again during catalogue preparation for older imports.
/// The largest polygon is always retained for small exterior pieces.
pub const FLOORPLAN_MIN_SECONDARY_AREA: f32 = 0.35;
pub const FLOORPLAN_MIN_SECONDARY_FRACTION: f32 = 0.02;
/// Holes below this area are mesh seams, not openings.
pub const FLOORPLAN_MIN_HOLE_AREA: f32 = 0.10;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Connector {
    pub position: [f32; 3],
    pub normal: [i32; 3],
    pub kind: String,
    pub cell: Option<[i32; 3]>,
    pub rotation: f32,
    /// Game FaceTypes authored for this face (corridor definitions).
    /// Empty means unrestricted (older catalogues, room faces).
    #[serde(default)]
    pub face_types: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FloorplanPolygon {
    /// Local X/Z outline in metres, without a repeated closing point.
    pub exterior: Vec<[f32; 2]>,
    pub holes: Vec<Vec<[f32; 2]>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Floorplan {
    pub polygons: Vec<FloorplanPolygon>,
    /// Connection ports copied at import so the floorplan does not
    /// need to infer openings from the silhouette.
    pub ports: Vec<Connector>,
    pub y_bounds: [f32; 2],
}
impl Floorplan {
    pub fn is_valid(&self) -> bool {
        self.y_bounds.iter().all(|v| v.is_finite())
            && self.y_bounds[0] <= self.y_bounds[1]
            && self.polygons.len() <= 64
            && self.ports.len() <= 64
            && self.polygons.iter().all(|polygon| {
                polygon.exterior.len() >= 3
                    && polygon.exterior.len() <= 2048
                    && ring_area(&polygon.exterior) > 0.0
                    && polygon.holes.len() <= 64
                    && polygon
                        .exterior
                        .iter()
                        .chain(polygon.holes.iter().flatten())
                        .all(|point| point.iter().all(|v| v.is_finite()))
                    && polygon.holes.iter().all(|hole| {
                        hole.len() >= 3
                            && hole.len() <= 2048
                            && ring_area(hole) >= FLOORPLAN_MIN_HOLE_AREA
                    })
            })
            && self.ports.iter().all(|port| {
                port.position.iter().all(|v| v.is_finite()) && port.normal.iter().any(|v| *v != 0)
            })
    }
    pub fn area(&self) -> f32 {
        self.polygons
            .iter()
            .map(|polygon| {
                ring_area(&polygon.exterior)
                    - polygon
                        .holes
                        .iter()
                        .map(|hole| ring_area(hole))
                        .sum::<f32>()
            })
            .sum()
    }
}

pub fn ring_area(points: &[[f32; 2]]) -> f32 {
    if points.len() < 3 {
        return 0.0;
    }
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum::<f32>()
        .abs()
        * 0.5
}

pub fn sanitize_ring(points: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    for point in points {
        if !point.iter().all(|value| value.is_finite()) {
            return Vec::new();
        }
        if out
            .last()
            .is_none_or(|last| (point[0] - last[0]).hypot(point[1] - last[1]) > 0.005)
        {
            out.push(*point);
        }
    }
    if out.len() > 1
        && (out[0][0] - out[out.len() - 1][0]).hypot(out[0][1] - out[out.len() - 1][1]) <= 0.005
    {
        out.pop();
    }
    loop {
        if out.len() <= 3 {
            break;
        }
        let mut kept = Vec::with_capacity(out.len());
        let mut changed = false;
        for index in 0..out.len() {
            let previous = out[(index + out.len() - 1) % out.len()];
            let point = out[index];
            let following = out[(index + 1) % out.len()];
            if (previous[0] - following[0]).hypot(previous[1] - following[1]) <= 0.005 {
                changed = true;
                continue;
            }
            let edge = [following[0] - previous[0], following[1] - previous[1]];
            let length2 = edge[0] * edge[0] + edge[1] * edge[1];
            if length2 <= 0.005_f32.powi(2) {
                changed = true;
                continue;
            }
            let fraction =
                ((point[0] - previous[0]) * edge[0] + (point[1] - previous[1]) * edge[1]) / length2;
            let distance =
                (edge[0] * (point[1] - previous[1]) - edge[1] * (point[0] - previous[0])).abs()
                    / length2.sqrt();
            if (0.0..=1.0).contains(&fraction) && distance <= 0.002 {
                changed = true;
                continue;
            }
            kept.push(point);
        }
        out = kept;
        if !changed {
            break;
        }
    }
    if out.len() >= 3 && ring_area(&out) > 0.0 {
        out
    } else {
        Vec::new()
    }
}

/// One catalogue-preparation path for planner, Saved Bases and Base
/// Sharing. Older imports get the same ring cleanup and decorative
/// polygon/hole removal as a fresh import, without rewriting data.
pub fn sanitize_floorplan(floorplan: &mut Floorplan) {
    let mut polygons = Vec::new();
    for polygon in &floorplan.polygons {
        let exterior = sanitize_ring(&polygon.exterior);
        if exterior.is_empty() {
            continue;
        }
        let holes = polygon
            .holes
            .iter()
            .map(|hole| sanitize_ring(hole))
            .filter(|hole| ring_area(hole) >= FLOORPLAN_MIN_HOLE_AREA)
            .collect();
        polygons.push(FloorplanPolygon { exterior, holes });
    }
    if let Some(largest) = polygons
        .iter()
        .map(|polygon| ring_area(&polygon.exterior))
        .max_by(f32::total_cmp)
    {
        polygons.retain(|polygon| {
            let area = ring_area(&polygon.exterior);
            area == largest
                || area >= FLOORPLAN_MIN_SECONDARY_AREA
                || area >= largest * FLOORPLAN_MIN_SECONDARY_FRACTION
        });
        polygons.sort_by(|a, b| ring_area(&b.exterior).total_cmp(&ring_area(&a.exterior)));
    }
    floorplan.polygons = polygons;
    floorplan.ports.retain(|port| {
        port.position.iter().all(|value| value.is_finite())
            && port.normal.iter().any(|value| *value != 0)
    });
}

/// Imported record shared with the catalog and rendering layer. Unknown fields
/// remain available in `extra` so a new importer does not discard rule evidence.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Piece {
    pub id: String,
    pub tech: String,
    pub name: String,
    pub builder_group: String,
    pub category: Vec<String>,
    pub order: usize,
    pub recipe_id: String,
    pub icon: String,
    pub mesh: String,
    pub kind: String,
    pub cell_type: String,
    pub grid_cells: Vec<[i32; 3]>,
    pub bounds: [f32; 6],
    pub collision_bounds: Vec<[f32; 6]>,
    pub connectors: Vec<Connector>,
    pub walls: Vec<Connector>,
    pub wall_slots: usize,
    pub center_slots: usize,
    pub center_span: usize,
    /// wall, center, ceiling, ladder, bulkhead, console, or free.
    pub occupancy: String,
    pub allowed_on: Vec<String>,
    pub integrity: f32,
    pub power: serde_json::Value,
    pub floorplan: Floorplan,
    /// Owner-specific silhouettes keyed exactly like `mesh_variants`.
    #[serde(default)]
    pub floorplan_variants: BTreeMap<String, Floorplan>,
    /// Merged partition silhouettes keyed exactly like
    /// `partition_meshes`.
    #[serde(default)]
    pub partition_floorplans: BTreeMap<String, Floorplan>,
    /// Observatory authored connection-collar silhouette.
    #[serde(default)]
    pub opening_connection_floorplan: Floorplan,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FloorplanClass {
    Structural,
    Exterior,
    Interior,
}

/// Shared owner-variant key for 3D mesh and floorplan silhouette
/// selection, including Moonpool/Large Room short-end walls.
pub fn attachment_variant_key(parent: &Piece, slot: Option<usize>) -> String {
    let short = slot
        .and_then(|slot| parent.walls.get(slot))
        .is_some_and(|wall| wall.normal[0] != 0);
    if short && matches!(parent.cell_type.as_str(), "Moonpool" | "LargeRoom") {
        format!("{}Short", parent.cell_type)
    } else if parent.cell_type == "Corridor"
        && let Some(wall) = slot.and_then(|slot| parent.walls.get(slot))
        && wall.kind != "connection"
    {
        // Authored corridor side/top/bottom inserts differ from the
        // end-cap pieces (CorridorIShapeWindowSide/WindowTop etc).
        // T/X compartments have their own authored top/bottom
        // inserts (CorridorTShapeWindowTop etc.), not the I shape's.
        let shape = match parent.key() {
            "BaseCorridorT" => "T",
            "BaseCorridorX" => "X",
            _ => "",
        };
        match wall.normal {
            [0, 1, 0] => format!("Corridor{shape}Top"),
            [0, -1, 0] => format!("Corridor{shape}Bottom"),
            _ => "CorridorSide".into(),
        }
    } else {
        parent.cell_type.clone()
    }
}

impl Piece {
    pub fn key(&self) -> &str {
        if self.tech.is_empty() {
            &self.id
        } else {
            &self.tech
        }
    }
    /// Display label honouring Prefer IDs: TechType/internal key
    /// (with numeric TechType ID in brackets when known) instead of
    /// the piece title. Identity/selection still use `key()`.
    pub fn display_label(&self) -> String {
        crate::identifiers::tech_label(&self.name, self.key())
    }
    pub fn is_cell(&self) -> bool {
        !self.grid_cells.is_empty() || self.kind == "base_cell"
    }
    pub fn is_interior(&self) -> bool {
        matches!(self.kind.as_str(), "face" | "interior" | "module") || !self.occupancy.is_empty()
    }
    pub fn is_hatch(&self) -> bool {
        self.occupancy == "wall"
            && (self.key() == "BaseHatch"
                || self.extra.get("face_type").and_then(|value| value.as_str()) == Some("Hatch"))
    }
    /// Explicit floorplan visibility, decoupled from planner
    /// Interior-panel membership (`is_interior`). Base cells are
    /// structural even if a Below Zero catalogue groups them
    /// differently; exterior placements and hatches are exterior;
    /// windows, reinforcement, planters, glass domes, bulkheads,
    /// ladders and all other pieces are interior.
    pub fn floorplan_class(&self) -> FloorplanClass {
        if self.is_hatch() {
            FloorplanClass::Exterior
        } else if self.kind == "base_cell" {
            FloorplanClass::Structural
        } else if self.kind == "exterior" {
            FloorplanClass::Exterior
        } else {
            FloorplanClass::Interior
        }
    }
    /// Always-shown structural/exterior pieces.
    pub fn is_floorplan_piece(&self) -> bool {
        self.floorplan_class() != FloorplanClass::Interior
    }
    pub fn is_interior_floorplan_piece(&self) -> bool {
        self.floorplan_class() == FloorplanClass::Interior
    }
    /// Whether this piece has any owner-variant floorplan records.
    pub fn has_floorplan_variants(&self) -> bool {
        !self.floorplan_variants.is_empty()
            || self
                .extra
                .get("mesh_variants")
                .and_then(|value| value.as_object())
                .is_some_and(|variants| !variants.is_empty())
    }
    /// Selected owner-variant silhouette. `None` means either the
    /// piece has no variants (use the default shape) or the required
    /// variant is missing; callers distinguish those with
    /// `has_floorplan_variants` and must not silently fall back.
    pub fn floorplan_variant(
        &self,
        parent: Option<&Piece>,
        slot: Option<usize>,
    ) -> Option<&Floorplan> {
        let key = attachment_variant_key(parent?, slot);
        self.floorplan_variants
            .get(&key)
            .or_else(|| {
                (parent?.cell_type == "LargeRoomRotated")
                    .then(|| self.floorplan_variants.get("LargeRoom"))
                    .flatten()
            })
            .filter(|floorplan| floorplan.is_valid() && !floorplan.polygons.is_empty())
    }
    pub fn has_usable_geometry(&self) -> bool {
        self.bounds.iter().any(|value| value.abs() > 1e-9)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placement {
    pub id: u64,
    /// Game Base instance membership. Zero means a legacy plan without this field.
    pub base_id: u64,
    pub tech: String,
    /// Local world metres, relative to the plan's chosen depth datum.
    pub position: [f32; 3],
    /// Clockwise quarter turns. Whole-base arbitrary yaw is a view concern.
    pub yaw: u8,
    pub charging: bool,
    pub temperature: f32,
    /// Below Zero Control Room state; older plans default to powered.
    pub unpowered: bool,
    /// Total battery capacity of a vehicle attached to a charging module.
    pub charging_capacity: Option<f32>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    pub id: u64,
    pub parent_id: u64,
    pub tech: String,
    pub wall_slot: Option<usize>,
    pub charging: bool,
    pub temperature: f32,
    /// Reactor fuel TechType chosen for endurance estimates; empty
    /// means fuel is assumed available without a loaded amount.
    #[serde(default)]
    pub fuel: String,
    #[serde(default)]
    pub fuel_items: u32,
}
fn identity_rotation() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

/// A builder component whose saved transform is not represented by the
/// structural grid or a face/module slot. Position and rotation are in
/// local plan space; rotation is a quaternion in `[x, y, z, w]` order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FreePlacement {
    pub id: u64,
    pub base_id: u64,
    pub tech: String,
    pub position: [f32; 3],
    #[serde(default = "identity_rotation")]
    pub rotation: [f32; 4],
    pub charging: bool,
    pub temperature: f32,
}
impl Default for FreePlacement {
    fn default() -> Self {
        Self {
            id: 0,
            base_id: 0,
            tech: String::new(),
            position: [0.0; 3],
            rotation: identity_rotation(),
            charging: false,
            temperature: 0.0,
        }
    }
}
impl FreePlacement {
    pub fn normalized_rotation(&self) -> Option<[f32; 4]> {
        normalize_quaternion(self.rotation)
    }
}

pub fn normalize_quaternion(rotation: [f32; 4]) -> Option<[f32; 4]> {
    if rotation.iter().any(|value| !value.is_finite()) {
        return None;
    }
    let length = rotation
        .iter()
        .map(|value| value * value)
        .sum::<f32>()
        .sqrt();
    (length > 1e-6).then(|| rotation.map(|value| value / length))
}

/// Rotate a local point by a quaternion in `[x, y, z, w]` order.
/// Invalid rotations return the point unchanged; plan validation rejects
/// them before persisted plans reach rendering.
pub fn rotate_quaternion(point: [f32; 3], rotation: [f32; 4]) -> [f32; 3] {
    let Some([x, y, z, w]) = normalize_quaternion(rotation) else {
        return point;
    };
    // v' = v + 2w(q × v) + 2(q × (q × v))
    let cross = [
        y * point[2] - z * point[1],
        z * point[0] - x * point[2],
        x * point[1] - y * point[0],
    ];
    let cross2 = [
        y * cross[2] - z * cross[1],
        z * cross[0] - x * cross[2],
        x * cross[1] - y * cross[0],
    ];
    std::array::from_fn(|axis| point[axis] + 2.0 * (w * cross[axis] + cross2[axis]))
}

pub fn multiply_quaternions(left: [f32; 4], right: [f32; 4]) -> [f32; 4] {
    let [lx, ly, lz, lw] = normalize_quaternion(left).unwrap_or_else(identity_rotation);
    let [rx, ry, rz, rw] = normalize_quaternion(right).unwrap_or_else(identity_rotation);
    normalize_quaternion([
        lw * rx + lx * rw + ly * rz - lz * ry,
        lw * ry - lx * rz + ly * rw + lz * rx,
        lw * rz + lx * ry - ly * rx + lz * rw,
        lw * rw - lx * rx - ly * ry - lz * rz,
    ])
    .unwrap_or_else(identity_rotation)
}

pub fn axis_angle_quaternion(axis: [f32; 3], degrees: f32) -> [f32; 4] {
    let length = axis.iter().map(|value| value * value).sum::<f32>().sqrt();
    if !degrees.is_finite() || length <= 1e-6 {
        return identity_rotation();
    }
    let half = degrees.to_radians() / 2.0;
    let scale = half.sin() / length;
    normalize_quaternion([
        axis[0] * scale,
        axis[1] * scale,
        axis[2] * scale,
        half.cos(),
    ])
    .unwrap_or_else(identity_rotation)
}

#[derive(Clone, Debug, Default)]
pub struct Candidate {
    pub position: [f32; 3],
    pub yaw: u8,
    pub snap_to: Option<u64>,
    pub base_id: Option<u64>,
    /// Exact hit collider exempted by the game's allowedCollider parameter.
    pub allowed_surface: Option<(u64, String)>,
    pub surface_normal: Option<[f32; 3]>,
}

/// Older catalogs inferred these components from generic ghost flags, which
/// are not their final Base face/module types, and left the fields below
/// empty. Repair only those empty fields before UI/rules consume them;
/// imported values win. Numeric hull values still come from the imported
/// Base.FaceHullStrength table.
pub fn normalize_piece(piece: &mut Piece) {
    sanitize_floorplan(&mut piece.floorplan);
    for floorplan in piece.floorplan_variants.values_mut() {
        sanitize_floorplan(floorplan);
    }
    for floorplan in piece.partition_floorplans.values_mut() {
        sanitize_floorplan(floorplan);
    }
    sanitize_floorplan(&mut piece.opening_connection_floorplan);
    if let Some(parts) = piece
        .extra
        .get_mut("mesh_parts")
        .and_then(serde_json::Value::as_array_mut)
    {
        for part in parts {
            if let Some(record) = part.get_mut("connection_floorplan")
                && let Ok(mut floorplan) = serde_json::from_value::<Floorplan>(record.clone())
            {
                sanitize_floorplan(&mut floorplan);
                *record = serde_json::to_value(floorplan).unwrap_or(serde_json::Value::Null);
            }
        }
    }
    // Older Below Zero catalogues labelled Control Room mesh parts by
    // assuming wall covers were the final geometry entries. Its module
    // geometry actually follows the covers, so the first cover became
    // fixed geometry, the second cover took slot 0, and the module took
    // slot 1. That rendered the connection collar on the unconnected
    // side and could drop the module at the connected side. Repair the
    // slot labels in memory; the baked collar mesh is at the wrong wall,
    // so drop it and retain the closed cover until Base Planning data is
    // reimported with correctly labelled parts.
    if piece.cell_type == "ControlRoom" || piece.key() == "BaseControlRoom" {
        let wall_count = if piece.walls.is_empty() {
            piece.wall_slots
        } else {
            piece.walls.len()
        };
        if let Some(parts) = piece
            .extra
            .get_mut("mesh_parts")
            .and_then(serde_json::Value::as_array_mut)
            && wall_count > 0
            && parts.len() == wall_count + 1
            && parts[0]["role"].as_str() == Some("other")
            && parts[1..]
                .iter()
                .all(|part| part["role"].as_str() == Some("wall"))
        {
            for (slot, part) in parts.iter_mut().enumerate() {
                if let Some(part) = part.as_object_mut() {
                    part.remove("connection_mesh");
                    if slot < wall_count {
                        part.insert("role".into(), serde_json::json!("wall"));
                        part.insert("wall_slot".into(), serde_json::json!(slot));
                    } else {
                        part.insert("role".into(), serde_json::json!("other"));
                        part.insert("wall_slot".into(), serde_json::Value::Null);
                    }
                }
            }
        }
    }

    // These authored corridor shapes have removable top/bottom inserts. Earlier
    // imports exposed only horizontal sockets, making vertical tubes impossible.
    // Base.CanConnectToCell: a glass I corridor accepts a connector below
    // it (its Below socket) but not above it; L shapes accept neither.
    if piece.key() == "BaseCorridorGlassI" {
        piece
            .connectors
            .retain(|c| !(c.kind == "connection" && c.normal == [0, 1, 0]));
    }
    if matches!(
        piece.key(),
        "BaseCorridorI" | "BaseCorridorT" | "BaseCorridorX" | "BaseCorridorGlassI"
    ) {
        let signs: &[i32] = if piece.key() == "BaseCorridorGlassI" {
            &[-1]
        } else {
            &[-1, 1]
        };
        for &sign in signs {
            let normal = [0, sign, 0];
            if !piece.connectors.iter().any(|c| c.normal == normal) {
                piece.connectors.push(Connector {
                    position: [0., sign as f32 * CELL_SIZE[1] * 0.5, 0.],
                    normal,
                    kind: "connection".into(),
                    ..Default::default()
                });
            }
        }
    }

    let spec = match piece.key() {
        "BasePartition" => Some(("module", "partition", "Partition")),
        "BasePartitionDoor" => Some(("module", "partition_door", "PartitionDoor")),
        "BaseBulkhead" => Some(("face", "bulkhead", "BulkheadClosed")),
        "BaseWaterPark" => Some(("module", "center", "WaterPark")),
        _ => None,
    };
    // Fill only what an older catalog left empty. Values a current import
    // actually supplied are evidence from the game and are never stomped
    // by these authored fallbacks.
    if let Some((kind, occupancy, face)) = spec {
        if piece.kind.is_empty() {
            piece.kind = kind.into();
        }
        if piece.occupancy.is_empty() {
            piece.occupancy = occupancy.into();
        }
        piece
            .extra
            .entry("face_type".into())
            .or_insert_with(|| serde_json::Value::String(face.into()));
        if piece.allowed_on.is_empty() {
            if matches!(occupancy, "partition" | "partition_door") {
                piece.allowed_on = vec!["LargeRoom".into(), "LargeRoomRotated".into()];
            } else if piece.key() == "BaseWaterPark" {
                piece.allowed_on =
                    vec!["Room".into(), "LargeRoom".into(), "LargeRoomRotated".into()];
            }
        }
        if matches!(occupancy, "partition" | "partition_door") {
            // The planner's rotation chooses a partition face; the construction
            // ghost's rotationEnabled flag does not govern this cell tool.
            piece
                .extra
                .entry("rotation_count".into())
                .or_insert_with(|| serde_json::json!(4));
        }
    }
}

/// Immutable catalog with aliases resolved once at the import boundary.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "Vec<Piece>")]
pub struct PieceCatalog {
    pieces: Vec<Piece>,
    by_key: std::collections::HashMap<String, usize>,
}
impl From<Vec<Piece>> for PieceCatalog {
    fn from(mut pieces: Vec<Piece>) -> Self {
        for piece in &mut pieces {
            normalize_piece(piece);
        }
        pieces.sort_by_key(|p| p.order);
        let mut by_key = std::collections::HashMap::new();
        for (index, piece) in pieces.iter().enumerate() {
            // Retain the first match, including collisions between an ID and a TechType.
            for key in [piece.key(), piece.id.as_str()] {
                by_key.entry(key.to_owned()).or_insert(index);
            }
        }
        Self { pieces, by_key }
    }
}
impl std::ops::Deref for PieceCatalog {
    type Target = [Piece];
    fn deref(&self) -> &Self::Target {
        &self.pieces
    }
}
impl<'a> IntoIterator for &'a PieceCatalog {
    type Item = &'a Piece;
    type IntoIter = std::slice::Iter<'a, Piece>;
    fn into_iter(self) -> Self::IntoIter {
        self.pieces.iter()
    }
}
/// Slices remain useful for small rule fixtures; production uses PieceCatalog.
pub trait PieceLookup {
    fn lookup(&self, key: &str) -> Option<&Piece>;
}
impl PieceLookup for PieceCatalog {
    fn lookup(&self, key: &str) -> Option<&Piece> {
        self.by_key.get(key).map(|&i| &self.pieces[i])
    }
}
impl PieceLookup for [Piece] {
    fn lookup(&self, key: &str) -> Option<&Piece> {
        self.iter().find(|p| p.key() == key || p.id == key)
    }
}
impl PieceLookup for Vec<Piece> {
    fn lookup(&self, key: &str) -> Option<&Piece> {
        self.as_slice().lookup(key)
    }
}
impl<const N: usize> PieceLookup for [Piece; N] {
    fn lookup(&self, key: &str) -> Option<&Piece> {
        self.as_slice().lookup(key)
    }
}
#[derive(Clone, Debug, Default)]
pub struct PreparedCatalogue {
    pub schema_version: u32,
    pub floorplan_version: u64,
    pub pieces: PieceCatalog,
    pub rules: serde_json::Value,
    pub recipes: serde_json::Value,
}

const CATALOGUE_OWNED_FIELDS: &[&str] = &[
    "opening_cover_mesh",
    "opening_connection_mesh",
    "opening_connection_floorplan",
    "wall_replacement",
    "id",
    "tech",
    "name",
    "builder_group",
    "category",
    "order",
    "recipe_id",
    "icon",
    "mesh",
    "body_mesh",
    "mesh_parts",
    "mesh_variants",
    "floorplan_variants",
    "partition_meshes",
    "partition_floorplans",
    "bounds",
    "grid_cells",
    "connectors",
    "walls",
    "wall_slots",
    "center_slots",
    "cell_type",
    "kind",
    "occupancy",
    "glass",
    "face_type",
    "allowed_on",
    "constructable",
    "model_status",
    "floorplan",
];

/// Merge Builder Catalogue with Placement Rules exactly once, for
/// Base Planner, Saved Bases and Base Sharing. Placement fields may
/// add rule evidence, but can never overwrite catalogue-owned shape,
/// connector, wall, cell or identity fields. PieceCatalog
/// construction then applies the same normalisation/sanitisation.
pub fn prepare_catalogue_documents(
    catalogue: &serde_json::Value,
    placement: Option<&serde_json::Value>,
) -> Result<PreparedCatalogue, String> {
    let placement_pieces: BTreeMap<String, serde_json::Value> = placement
        .and_then(|document| document["pieces"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|piece| Some((piece["tech"].as_str()?.to_owned(), piece.clone())))
        .collect();
    let mut pieces = Vec::new();
    for piece in catalogue["pieces"].as_array().into_iter().flatten() {
        let mut merged = piece.clone();
        if let (Some(merged), Some(extra)) = (
            merged.as_object_mut(),
            piece["tech"]
                .as_str()
                .and_then(|tech| placement_pieces.get(tech))
                .and_then(|extra| extra.as_object()),
        ) {
            for (key, value) in extra {
                if !CATALOGUE_OWNED_FIELDS.contains(&key.as_str()) {
                    merged.insert(key.clone(), value.clone());
                }
            }
        }
        pieces.push(merged);
    }
    let pieces: Vec<Piece> = serde_json::from_value(serde_json::Value::Array(pieces))
        .map_err(|error| error.to_string())?;
    if pieces.len() > 2000 {
        return Err("Unsupported base planner dataset".into());
    }
    let mut seen = BTreeSet::new();
    for piece in &pieces {
        if piece.key().is_empty()
            || !seen.insert(piece.key().to_owned())
            || piece.bounds.iter().any(|value| !value.is_finite())
        {
            return Err("Invalid base planner piece metadata".into());
        }
    }
    Ok(PreparedCatalogue {
        schema_version: catalogue["schema_version"].as_u64().unwrap_or(0) as u32,
        floorplan_version: catalogue["floorplan_version"].as_u64().unwrap_or(0),
        pieces: PieceCatalog::from(pieces),
        rules: placement
            .map(|document| document["rules"].clone())
            .unwrap_or(serde_json::Value::Null),
        recipes: catalogue["recipes"].clone(),
    })
}

pub fn find_piece<'a>(pieces: &'a (impl PieceLookup + ?Sized), key: &str) -> Option<&'a Piece> {
    pieces.lookup(key)
}
pub fn rotate(p: [f32; 3], yaw: u8) -> [f32; 3] {
    match yaw % 4 {
        0 => p,
        1 => [p[2], p[1], -p[0]],
        2 => [-p[0], p[1], -p[2]],
        _ => [-p[2], p[1], p[0]],
    }
}
pub fn world(local: [f32; 3], placement: &Placement) -> [f32; 3] {
    let p = rotate(local, placement.yaw);
    std::array::from_fn(|i| p[i] + placement.position[i])
}
fn grid(p: [f32; 3]) -> [i32; 3] {
    std::array::from_fn(|i| (p[i] / CELL_SIZE[i]).round_ties_even() as i32)
}
fn local_cell(c: [i32; 3], yaw: u8) -> [i32; 3] {
    let p = rotate(c.map(|v| v as f32), yaw);
    p.map(|v| v as i32)
}
/// Cell a bulkhead joins from the other side, if its socket is known.
fn bulkhead_front_cell(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachment: &Attachment,
) -> Option<[i32; 3]> {
    if attachment.tech != "BaseBulkhead" {
        return None;
    }
    let parent = placements.iter().find(|p| p.id == attachment.parent_id)?;
    let owner = find_piece(pieces, &parent.tech)?;
    let socket = owner.walls.get(attachment.wall_slot?)?;
    let cell = socket.cell?;
    let root = grid(parent.position);
    let cell = local_cell(cell, parent.yaw);
    let normal = local_cell(socket.normal, parent.yaw);
    Some(std::array::from_fn(|i| root[i] + cell[i] + normal[i]))
}
/// Cells a ladder spans between, in world grid coordinates.
fn ladder_span_cells(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachment: &Attachment,
) -> Vec<[i32; 3]> {
    if attachment.tech != "BaseLadder" {
        return Vec::new();
    }
    let Some(parent) = placements.iter().find(|p| p.id == attachment.parent_id) else {
        return Vec::new();
    };
    let Some(owner) = find_piece(pieces, &parent.tech) else {
        return Vec::new();
    };
    let Some(component) = find_piece(pieces, &attachment.tech) else {
        return Vec::new();
    };
    let Some(slot) = attachment.wall_slot else {
        return Vec::new();
    };
    let root = grid(parent.position);
    component_cells(owner, component, slot)
        .into_iter()
        .map(|cell| {
            let rotated = local_cell(cell, parent.yaw);
            std::array::from_fn(|i| root[i] + rotated[i])
        })
        .collect()
}
fn is_foundation(piece: &Piece) -> bool {
    piece.cell_type == "Foundation" || piece.cell_type.starts_with("WallFoundation")
}
/// Placements sitting directly above a foundation placement.
fn placements_above_foundation<'a>(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &'a [Placement],
    foundation: &Placement,
) -> Vec<&'a Placement> {
    let Some(piece) = find_piece(pieces, &foundation.tech) else {
        return Vec::new();
    };
    if !is_foundation(piece) {
        return Vec::new();
    }
    let cells = occupied_cells(piece, foundation);
    placements
        .iter()
        .filter(|other| other.id != foundation.id)
        .filter(|other| {
            find_piece(pieces, &other.tech).is_some_and(|other_piece| {
                occupied_cells(other_piece, other)
                    .iter()
                    .any(|cell| cells.contains(&[cell[0], cell[1] - 1, cell[2]]))
            })
        })
        .collect()
}
/// Game deconstruction legality for a removal set, as a short
/// blocker label. BaseDeconstructable refuses a cell while faces or
/// modules are attached to it, while a bulkhead joins it from the
/// other side, while a ladder spans into it, or while a cell sits
/// above a foundation. Blockers inside the removal set itself do
/// not block: some deconstruction order removes them first, so
/// whole-base and multi-select removal stay possible. Storage
/// contents and obstacles have no planner data and are not modelled.
pub fn deconstruction_blocker(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    ids: &std::collections::BTreeSet<u64>,
) -> Option<String> {
    let removed: Vec<&Placement> = placements.iter().filter(|p| ids.contains(&p.id)).collect();
    if removed.is_empty() {
        return None;
    }
    let name_of = |tech: &str| {
        find_piece(pieces, tech)
            .map(|piece| piece.display_label())
            .unwrap_or_else(|| tech.to_owned())
    };
    let occupies = |cell: &[i32; 3]| {
        removed.iter().any(|placement| {
            find_piece(pieces, &placement.tech)
                .is_some_and(|piece| occupied_cells(piece, placement).contains(cell))
        })
    };
    for attachment in attachments.iter().filter(|a| !ids.contains(&a.id)) {
        if ids.contains(&attachment.parent_id)
            || bulkhead_front_cell(pieces, placements, attachment)
                .is_some_and(|front| occupies(&front))
            || ladder_span_cells(pieces, placements, attachment)
                .iter()
                .any(|cell| {
                    occupies(&[cell[0], cell[1] + 1, cell[2]])
                        || occupies(&[cell[0], cell[1] - 1, cell[2]])
                })
        {
            return Some(format!("Remove {} first", name_of(&attachment.tech)));
        }
    }
    for placement in &removed {
        if placements_above_foundation(pieces, placements, placement)
            .iter()
            .any(|other| !ids.contains(&other.id))
        {
            return Some("Remove the piece above this foundation first".into());
        }
    }
    None
}
/// Removal set expanded to everything deconstruction order would
/// require removing first, recursively: attachments fitted to a
/// removed placement, a bulkhead joining it from the other side, a
/// ladder spanning into it, and placements sitting above a removed
/// foundation (with their own attachments and joiners in turn).
/// Socket-connected neighbouring placements are not attached in
/// this sense and stay, as they do under ordered removal.
pub fn removal_cascade(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    attachments: &[Attachment],
    ids: &std::collections::BTreeSet<u64>,
) -> std::collections::BTreeSet<u64> {
    let mut expanded = ids.clone();
    loop {
        let removed: Vec<&Placement> = placements
            .iter()
            .filter(|p| expanded.contains(&p.id))
            .collect();
        let occupies = |cell: &[i32; 3]| {
            removed.iter().any(|placement| {
                find_piece(pieces, &placement.tech)
                    .is_some_and(|piece| occupied_cells(piece, placement).contains(cell))
            })
        };
        let mut added = false;
        for attachment in attachments {
            if expanded.contains(&attachment.id) {
                continue;
            }
            if expanded.contains(&attachment.parent_id)
                || bulkhead_front_cell(pieces, placements, attachment)
                    .is_some_and(|front| occupies(&front))
                || ladder_span_cells(pieces, placements, attachment)
                    .iter()
                    .any(|cell| {
                        occupies(&[cell[0], cell[1] + 1, cell[2]])
                            || occupies(&[cell[0], cell[1] - 1, cell[2]])
                    })
            {
                added |= expanded.insert(attachment.id);
            }
        }
        for placement in &removed {
            for other in placements_above_foundation(pieces, placements, placement) {
                added |= expanded.insert(other.id);
            }
        }
        if !added {
            return expanded;
        }
    }
}

pub fn occupied_cells(piece: &Piece, placement: &Placement) -> BTreeSet<[i32; 3]> {
    let origin = grid(placement.position);
    piece
        .grid_cells
        .iter()
        .map(|c| {
            let c = local_cell(*c, placement.yaw);
            std::array::from_fn(|i| origin[i] + c[i])
        })
        .collect()
}
fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt()
}
fn socket_pair(a: &Connector, b: &Connector, pa: &Placement, pb: &Placement) -> bool {
    if a.kind != "connection" || b.kind != "connection" {
        return false;
    }
    let na = rotate(a.normal.map(|v| v as f32), pa.yaw);
    let nb = rotate(b.normal.map(|v| v as f32), pb.yaw);
    let opposite = (0..3).all(|i| (na[i] + nb[i]).abs() < 0.01);
    opposite && distance(world(a.position, pa), world(b.position, pb)) < 0.06
}

/// Round onto the game's cell grid, then prefer a compatible authored connector
/// within one cell. The game's separate terrain/ground-distance test is omitted.
pub fn snap(
    piece: &Piece,
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    cursor: [f32; 3],
    yaw: u8,
) -> Candidate {
    let yaw = yaw % rotation_count(piece);
    let mut result = Candidate {
        position: if piece.is_cell() {
            let c = grid(cursor);
            std::array::from_fn(|i| c[i] as f32 * CELL_SIZE[i])
        } else {
            cursor
        },
        yaw: yaw % 4,
        ..Default::default()
    };
    // The game owns cells through a target Base even when a foundation has no
    // corridor sockets. Preserve that ownership independently of the connection
    // graph. The planner uses cursor proximity in place of a Unity spherecast.
    let search = match piece.cell_type.as_str() {
        "Moonpool" | "MoonpoolRotated" => 30.0,
        "LargeRoom" | "LargeRoomRotated" => 50.0,
        _ => 20.0,
    };
    // Exterior generators belong to the nearby base they feed, not to
    // a one-piece group of their own; relay reach itself is not
    // simulated, so nearest-base membership is the planning grouping.
    if let Some((target, _)) = placed
        .iter()
        .filter_map(|p| {
            find_piece(pieces, &p.tech)
                .filter(|pc| pc.is_cell())
                .map(|pc| {
                    let nearest = occupied_cells(pc, p)
                        .iter()
                        .map(|c| {
                            distance(std::array::from_fn(|i| c[i] as f32 * CELL_SIZE[i]), cursor)
                        })
                        .min_by(f32::total_cmp)
                        .unwrap_or(f32::INFINITY);
                    (p, nearest)
                })
        })
        .filter(|(_, d)| *d <= search)
        .min_by(|a, b| a.1.total_cmp(&b.1))
    {
        result.base_id = Some(if target.base_id == 0 {
            target.id
        } else {
            target.base_id
        });
    }
    let mut best = 7.5f32;
    for other in placed {
        let Some(other_piece) = find_piece(pieces, &other.tech) else {
            continue;
        };
        for target in other_piece
            .connectors
            .iter()
            .filter(|c| c.kind == "connection")
        {
            for source in piece.connectors.iter().filter(|c| c.kind == "connection") {
                let a = rotate(source.normal.map(|v| v as f32), yaw);
                let b = rotate(target.normal.map(|v| v as f32), other.yaw);
                if !(0..3).all(|i| (a[i] + b[i]).abs() < 0.01) {
                    continue;
                }
                let dst = world(target.position, other);
                let src = rotate(source.position, yaw);
                let position = std::array::from_fn(|i| dst[i] - src[i]);
                // A nearby side socket must not pull an above/below placement
                // back into the compartment the cursor is pointing at.
                let requested_y = (cursor[1] / CELL_SIZE[1]).round_ties_even() * CELL_SIZE[1];
                if piece.is_cell() && (position[1] - requested_y).abs() > 0.1 {
                    continue;
                }
                let d = distance(position, cursor);
                if d < best {
                    best = d;
                    result.position = position;
                    result.snap_to = Some(other.id);
                    result.base_id = Some(if other.base_id == 0 {
                        other.id
                    } else {
                        other.base_id
                    });
                }
            }
        }
    }
    // BaseAddCellGhost.Snap aligns the footprint of same-type stacked rooms.
    if matches!(
        piece.cell_type.as_str(),
        "Room" | "LargeRoom" | "LargeRoomRotated"
    ) {
        for other in placed {
            if other.tech == piece.key()
                && (other.position[1] - result.position[1])
                    .abs()
                    .mul_add(1.0, -CELL_SIZE[1])
                    .abs()
                    < 0.05
                && (0..=2)
                    .filter(|i| *i != 1)
                    .all(|i| (other.position[i] - result.position[i]).abs() <= CELL_SIZE[i])
            {
                result.position[0] = other.position[0];
                result.position[2] = other.position[2];
                result.snap_to = Some(other.id);
                result.base_id = Some(if other.base_id == 0 {
                    other.id
                } else {
                    other.base_id
                });
                result.yaw = other.yaw % rotation_count(piece);
                break;
            }
        }
    }
    result
}

fn box_world(bounds: [f32; 6], at: &Placement) -> [f32; 6] {
    let mut out = [
        f32::INFINITY,
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    ];
    for x in [bounds[0], bounds[3]] {
        for y in [bounds[1], bounds[4]] {
            for z in [bounds[2], bounds[5]] {
                let p = world([x, y, z], at);
                for i in 0..3 {
                    out[i] = out[i].min(p[i]);
                    out[i + 3] = out[i + 3].max(p[i]);
                }
            }
        }
    }
    out
}
fn overlaps(a: [f32; 6], b: [f32; 6]) -> bool {
    (0..3).all(|i| a[i] < b[i + 3] - 0.015 && a[i + 3] > b[i] + 0.015)
}

/// Validate cell occupancy and explicit imported construction bounds. Render
/// bounds are deliberately not promoted to colliders: roofs and connection
/// collars legitimately overlap in the game.
pub fn validate(
    piece: &Piece,
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    candidate: &Candidate,
) -> Result<(), String> {
    if candidate.position.iter().any(|p| !p.is_finite()) {
        return Err("Invalid coordinates".into());
    }
    if piece.is_interior() {
        return Err("Select a base piece to add this component".into());
    }
    // Rendering and socket positions use metres; occupancy uses integer cells.
    // Never let rounding validate a different geometry than we will render.
    if piece.is_cell()
        && candidate
            .position
            .iter()
            .zip(CELL_SIZE)
            .any(|(p, step)| (p - (p / step).round_ties_even() * step).abs() > 0.01)
    {
        return Err("Base cells must align to the 5 m horizontal / 3.5 m vertical grid".into());
    }

    let at = Placement {
        position: candidate.position,
        yaw: candidate.yaw,
        ..Default::default()
    };
    let cells = occupied_cells(piece, &at);
    if piece.kind == "base_cell" && cells.is_empty() {
        return Err("This piece has no imported placement cells".into());
    }
    let mut neighbors = 0;
    for other in placed {
        let Some(p) = find_piece(pieces, &other.tech) else {
            continue;
        };
        let other_cells = occupied_cells(p, other);
        if cells.intersection(&other_cells).next().is_some() {
            return Err(format!("Overlaps {}", p.name));
        }
        if piece.cell_type == "Foundation"
            && cells.iter().any(|c| {
                other_cells
                    .iter()
                    .any(|o| c[0] == o[0] && c[2] == o[2] && o[1] < c[1])
            })
        {
            return Err("Foundations cannot be built above existing base cells".into());
        }
        if piece.cell_type == "Foundation"
            && cells.iter().any(|c| {
                other_cells.iter().any(|o| {
                    c[0] == o[0]
                        && c[2] == o[2]
                        && o[1] > c[1]
                        && (matches!(
                            p.cell_type.as_str(),
                            "Foundation"
                                | "WallFoundationN"
                                | "WallFoundationW"
                                | "WallFoundationS"
                                | "WallFoundationE"
                                | "Moonpool"
                                | "MoonpoolRotated"
                        ) || (o[1] == c[1] + 1
                            && matches!(
                                p.cell_type.as_str(),
                                "Observatory" | "MapRoom" | "MapRoomRotated"
                            )))
                })
            })
        {
            return Err("That piece cannot be supported above a foundation".into());
        }
        if matches!(
            piece.cell_type.as_str(),
            "Moonpool" | "MoonpoolRotated" | "Observatory" | "MapRoom" | "MapRoomRotated"
        ) && cells.iter().any(|c| {
            other_cells
                .iter()
                .any(|o| c[0] == o[0] && c[2] == o[2] && (c[1] - o[1]).abs() == 1)
        }) {
            return Err("This piece needs clear space immediately above and below".into());
        }
        if matches!(
            p.cell_type.as_str(),
            "Moonpool" | "MoonpoolRotated" | "Observatory" | "MapRoom" | "MapRoomRotated"
        ) && cells.iter().any(|c| {
            other_cells
                .iter()
                .any(|o| c[0] == o[0] && c[2] == o[2] && (c[1] - o[1]).abs() == 1)
        }) {
            return Err(format!("Blocks the clearance of {}", p.name));
        }
        // BaseAddCorridorGhost rejects a corridor with a room-type cell
        // directly above or below; apply it in both placement orders.
        let room_type = |kind: &str| {
            matches!(
                kind,
                "Room"
                    | "Observatory"
                    | "Moonpool"
                    | "MoonpoolRotated"
                    | "MapRoom"
                    | "MapRoomRotated"
                    | "LargeRoom"
                    | "LargeRoomRotated"
            )
        };
        if ((piece.cell_type == "Corridor" && room_type(&p.cell_type))
            || (p.cell_type == "Corridor" && room_type(&piece.cell_type)))
            && cells.iter().any(|c| {
                other_cells
                    .iter()
                    .any(|o| c[0] == o[0] && c[2] == o[2] && (c[1] - o[1]).abs() == 1)
            })
        {
            return Err("A corridor cannot sit directly above or below a room".into());
        }
        for a in piece
            .collision_bounds
            .iter()
            .filter(|_| !(piece.is_cell() && p.is_cell()))
        {
            for b in &p.collision_bounds {
                if overlaps(box_world(*a, &at), box_world(*b, other)) {
                    return Err(format!("Construction clearance overlaps {}", p.name));
                }
            }
        }
        let connected = piece
            .connectors
            .iter()
            .any(|a| p.connectors.iter().any(|b| socket_pair(a, b, &at, other)));
        if connected && p.cell_type == "Observatory" {
            let existing = placed
                .iter()
                .filter(|q| q.id != other.id)
                .filter(|q| {
                    find_piece(pieces, &q.tech).is_some_and(|qp| {
                        p.connectors
                            .iter()
                            .any(|a| qp.connectors.iter().any(|b| socket_pair(a, b, other, q)))
                    })
                })
                .count();
            if existing >= 1 {
                return Err("An observatory accepts only one connection".into());
            }
        }
        if connected {
            if piece.cell_type == "Observatory"
                && !matches!(
                    p.cell_type.as_str(),
                    "Room"
                        | "Corridor"
                        | "Moonpool"
                        | "MoonpoolRotated"
                        | "LargeRoom"
                        | "LargeRoomRotated"
                )
            {
                return Err("This piece cannot connect directly to an observatory".into());
            }
            if piece.cell_type == "Connector"
                && !matches!(p.cell_type.as_str(), "Corridor" | "Connector")
            {
                return Err("Vertical connectors attach to corridors or other connectors".into());
            }
            neighbors += 1;
        }
        let bulky = |kind: &str| {
            matches!(
                kind,
                "Room" | "LargeRoom" | "LargeRoomRotated" | "Moonpool" | "MoonpoolRotated"
            )
        };
        let moon = |kind: &str| matches!(kind, "Moonpool" | "MoonpoolRotated");
        if (moon(&piece.cell_type)
            && bulky(&p.cell_type)
            && cells.iter().any(|c| {
                other_cells
                    .iter()
                    .any(|o| c[0] == o[0] && c[2] == o[2] && (1..=2).contains(&(c[1] - o[1])))
            }))
            || (moon(&p.cell_type)
                && bulky(&piece.cell_type)
                && cells.iter().any(|c| {
                    other_cells
                        .iter()
                        .any(|o| c[0] == o[0] && c[2] == o[2] && (1..=2).contains(&(o[1] - c[1])))
                }))
        {
            return Err("A room or moonpool blocks the moonpool's two-cell lower clearance".into());
        }
        if piece.cell_type == "Observatory"
            && p.cell_type == "Observatory"
            && cells.iter().any(|c| {
                other_cells
                    .iter()
                    .any(|o| c[1] == o[1] && (c[0] - o[0]).abs() + (c[2] - o[2]).abs() == 1)
            })
        {
            return Err("Observatories cannot directly adjoin another observatory".into());
        }
    }
    let room = |kind: &str| matches!(kind, "Room" | "LargeRoom" | "LargeRoomRotated");
    if room(&piece.cell_type) {
        let below: BTreeSet<_> = cells.iter().map(|c| [c[0], c[1] - 1, c[2]]).collect();
        let mut has_below = false;
        let mut same_below = true;
        let mut foundation = false;
        for other in placed {
            let Some(p) = find_piece(pieces, &other.tech) else {
                continue;
            };
            let oc = occupied_cells(p, other);
            if below.intersection(&oc).next().is_some() {
                has_below = true;
                foundation |= matches!(
                    p.cell_type.as_str(),
                    "Foundation"
                        | "WallFoundationN"
                        | "WallFoundationW"
                        | "WallFoundationS"
                        | "WallFoundationE"
                );
                same_below &= p.cell_type == piece.cell_type
                    && other.yaw % 4 == at.yaw % 4
                    && (other.position[0] - at.position[0]).abs() < 0.01
                    && (other.position[2] - at.position[2]).abs() < 0.01;
            }
            if cells.iter().any(|c| oc.contains(&[c[0], c[1] + 1, c[2]]))
                && !(p.cell_type == piece.cell_type
                    && other.yaw % 4 == at.yaw % 4
                    && (other.position[0] - at.position[0]).abs() < 0.01
                    && (other.position[2] - at.position[2]).abs() < 0.01)
            {
                return Err(
                    "Only an aligned matching room can sit directly above this room".into(),
                );
            }
        }
        if has_below && !foundation && !same_below {
            return Err(
                "The cells below a room must be empty, foundation, or an aligned matching room"
                    .into(),
            );
        }
    }
    // Apply upper room support restrictions in both placement orders.
    if !room(&piece.cell_type)
        && !matches!(
            piece.cell_type.as_str(),
            "Foundation"
                | "WallFoundationN"
                | "WallFoundationW"
                | "WallFoundationS"
                | "WallFoundationE"
        )
    {
        for other in placed {
            if let Some(p) = find_piece(pieces, &other.tech)
                && room(&p.cell_type)
                && occupied_cells(p, other)
                    .iter()
                    .any(|c| cells.contains(&[c[0], c[1] - 1, c[2]]))
            {
                return Err("This piece cannot occupy a room's immediate support cells".into());
            }
        }
    }
    if piece.cell_type == "Observatory" && neighbors != 1 {
        return Err("An observatory needs exactly one corridor connection".into());
    }
    if piece.cell_type == "Connector" && neighbors == 0 {
        return Err("A vertical connector needs a compatible connection above or below".into());
    }
    Ok(())
}

/// Slot geometry uses imported wall definitions whenever available. The catalog
/// importer derives those definitions from the game's Base room/face tables.
pub fn wall_transform(
    piece: &Piece,
    placed: &Placement,
    index: usize,
) -> Option<([f32; 3], [f32; 3])> {
    let wall = piece.walls.get(index)?;
    Some((
        world(wall.position, placed),
        rotate(wall.normal.map(|v| v as f32), placed.yaw),
    ))
}
pub fn wall_count(piece: &Piece) -> usize {
    if !piece.walls.is_empty() {
        piece.walls.len()
    } else {
        piece.wall_slots
    }
}
pub fn blocked_walls(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    parent_id: u64,
) -> BTreeSet<usize> {
    let Some(parent) = placed.iter().find(|p| p.id == parent_id) else {
        return BTreeSet::new();
    };
    let Some(piece) = find_piece(pieces, &parent.tech) else {
        return BTreeSet::new();
    };
    let mut blocked = BTreeSet::new();
    for (slot, wall) in piece.walls.iter().enumerate() {
        let socket = piece.connectors.iter().find(|c| {
            c.kind == "connection"
                && c.normal == wall.normal
                && match wall.cell {
                    Some(cell) => c.cell == Some(cell),
                    None => c
                        .position
                        .iter()
                        .zip(wall.position)
                        .all(|(a, b)| (a - b).abs() < 0.01),
                }
        });
        let Some(socket) = socket else { continue };
        for other in placed.iter().filter(|p| p.id != parent_id) {
            let Some(p) = find_piece(pieces, &other.tech) else {
                continue;
            };
            if p.connectors
                .iter()
                .any(|connector| socket_pair(socket, connector, parent, other))
            {
                blocked.insert(slot);
            }
        }
    }
    blocked
}

/// Render yaw for a placement. Observatory placement yaw is fixed,
/// while the game rotates its shell toward the sole connected face;
/// the 3D planner and floorplan must use this same orientation.
pub fn placement_render_yaw(
    pieces: &(impl PieceLookup + ?Sized),
    placements: &[Placement],
    placement: &Placement,
) -> f32 {
    let mut render_yaw = placement.yaw as f32 * 90.0;
    let Some(piece) = find_piece(pieces, &placement.tech) else {
        return render_yaw;
    };
    if piece.cell_type == "Observatory"
        && let Some(slot) = blocked_walls(pieces, placements, placement.id)
            .into_iter()
            .next()
        && let Some((_, normal)) = wall_transform(piece, placement, slot)
    {
        render_yaw = (-normal[2]).atan2(normal[0]).to_degrees();
    }
    render_yaw
}

/// Restrictions apply to structural slots, not arbitrary decorative furniture.
/// A wall fabricator/radio or standing locker is `free` and is intentionally not
/// counted against the room's eight structural wall slots.
pub fn interior_allowed(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    parent_id: u64,
    component: &Piece,
    wall_slot: Option<usize>,
) -> Result<(), String> {
    let parent = placed
        .iter()
        .find(|p| p.id == parent_id)
        .ok_or("Select a base piece first")?;
    let owner = find_piece(pieces, &parent.tech).ok_or("Missing base piece metadata")?;
    if !owner.is_cell()
        || !matches!(
            owner.cell_type.as_str(),
            "Room"
                | "LargeRoom"
                | "LargeRoomRotated"
                | "Corridor"
                | "MapRoom"
                | "MapRoomRotated"
                | "Moonpool"
                | "MoonpoolRotated"
                | "Observatory"
                | "ControlRoom"
                | "ControlRoomRotated"
                | "MoonpoolExpansionE"
                | "MoonpoolExpansionS"
                | "MoonpoolExpansionW"
                | "MoonpoolExpansionN"
        )
    {
        return Err("Select a habitable base piece to add interior components".into());
    }
    if component.kind == "exterior" {
        return Err("This component is placed outside the base".into());
    }
    // Generated Base faces/modules use Base.CanSet* rather than the ordinary
    // Constructable ghost's allowedInBase flag (WaterPark's ghost says false).
    if component.occupancy == "free"
        && let Some(value) = component
            .extra
            .get("constructable")
            .and_then(|v| v.get("allowedInBase"))
        && (value.as_bool() == Some(false) || value.as_i64() == Some(0))
    {
        return Err("The game does not allow this constructable inside a base".into());
    }
    if !component.allowed_on.is_empty()
        && !component
            .allowed_on
            .iter()
            .any(|v| v == owner.key() || v == &owner.cell_type)
    {
        return Err("This component is not supported by the selected piece".into());
    }
    let owner_kind = owner.cell_type.as_str();
    let key = component.key();
    if owner_kind.starts_with("MoonpoolExpansion")
        && component.occupancy != "free"
        && key != "BaseHatch"
    {
        return Err("The Seatruck dock accepts hatches and ordinary interior furnishings, not this base fitting".into());
    }
    if matches!(
        key,
        "BaseFiltrationMachine" | "BaseBioReactor" | "BaseNuclearReactor" | "BaseWaterPark"
    ) && !matches!(owner_kind, "Room" | "LargeRoom" | "LargeRoomRotated")
    {
        return Err("This component requires a multipurpose or large room".into());
    }
    if component.occupancy == "console" && !matches!(owner_kind, "Moonpool" | "MoonpoolRotated") {
        return Err("An upgrade console requires a moonpool".into());
    }
    if matches!(key, "BaseReinforcement" | "BasePlanter" | "BaseBulkhead")
        && matches!(
            owner_kind,
            "Observatory" | "MapRoom" | "MapRoomRotated" | "ControlRoom" | "ControlRoomRotated"
        )
    {
        return Err("This piece has no compatible face for that component".into());
    }
    if key == "BaseWindow" && owner_kind == "Observatory" {
        return Err("An observatory accepts hatches, not added windows".into());
    }
    let entries: Vec<_> = attachments
        .iter()
        .filter(|a| a.parent_id == parent_id)
        .collect();
    match component.occupancy.as_str() {
        "wall" | "bulkhead" | "console" => {
            let slot = wall_slot.ok_or("Choose an available wall")?;
            if slot >= wall_count(owner) {
                return Err("This wall slot does not exist".into());
            }
            let blocked = blocked_walls(pieces, placed, parent_id);
            if let Some(wall) = owner.walls.get(slot)
                && !wall.face_types.is_empty()
            {
                let face = component
                    .extra
                    .get("face_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let matches_face = wall.face_types.iter().any(|f| {
                    f == face || (component.occupancy == "bulkhead" && f.starts_with("Bulkhead"))
                });
                if !matches_face {
                    return Err("This face does not accept that component".into());
                }
            }
            if component.occupancy == "bulkhead" {
                if !blocked.contains(&slot) {
                    return Err("A bulkhead needs a connection on both sides".into());
                }
                if let Some((point, _)) =
                    attachment_transform(pieces, parent, component, Some(slot))
                    && attachments.iter().any(|a| {
                        find_piece(pieces, &a.tech)
                            .is_some_and(|p| p.occupancy == "bulkhead" || p.key() == "BaseBulkhead")
                            && placed
                                .iter()
                                .find(|p| p.id == a.parent_id)
                                .and_then(|p| {
                                    find_piece(pieces, &a.tech).and_then(|component| {
                                        attachment_transform(pieces, p, component, a.wall_slot)
                                    })
                                })
                                .is_some_and(|(other, _)| distance(point, other) < 0.1)
                    })
                {
                    return Err("This connection already has a bulkhead".into());
                }
                if let Some(wall) = owner.walls.get(slot)
                    && let Some(socket) = owner.connectors.iter().find(|c| {
                        c.kind == "connection" && c.cell == wall.cell && c.normal == wall.normal
                    })
                    && placed.iter().filter(|p| p.id != parent_id).any(|p| {
                        find_piece(pieces, &p.tech).is_some_and(|pc| {
                            pc.connectors
                                .iter()
                                .any(|c| socket_pair(socket, c, parent, p))
                                && !matches!(
                                    pc.cell_type.as_str(),
                                    "Room"
                                        | "LargeRoom"
                                        | "LargeRoomRotated"
                                        | "Corridor"
                                        | "Moonpool"
                                        | "MoonpoolRotated"
                                )
                        })
                    })
                {
                    return Err("The connected piece cannot accept a bulkhead".into());
                }
            } else if blocked.contains(&slot) {
                return Err("This wall is used by a base connection".into());
            }
            if component.is_hatch()
                && owner.cell_type == "Corridor"
                && let Some(wall) = owner.walls.get(slot)
            {
                let root = grid(parent.position);
                let normal = local_cell(wall.normal, parent.yaw);
                let adjacent: [i32; 3] = std::array::from_fn(|i| root[i] + normal[i]);
                if placed.iter().filter(|p| p.id != parent_id).any(|p| {
                    find_piece(pieces, &p.tech)
                        .is_some_and(|pc| occupied_cells(pc, p).contains(&adjacent))
                }) {
                    return Err("A corridor hatch needs empty space outside it".into());
                }
            }
            if entries.iter().any(|a| {
                a.wall_slot == Some(slot)
                    && find_piece(pieces, &a.tech).is_some_and(|p| {
                        matches!(p.occupancy.as_str(), "wall" | "bulkhead" | "console")
                    })
            }) {
                return Err("This wall is already occupied".into());
            }
            if component.occupancy == "console"
                && entries
                    .iter()
                    .any(|a| find_piece(pieces, &a.tech).is_some_and(|p| p.occupancy == "console"))
            {
                return Err("Only one upgrade console fits in a moonpool".into());
            }
        }
        "center" => {
            let count = center_count(owner);
            let slot = wall_slot.unwrap_or(0);
            if count == 0 {
                return Err("This module requires a multipurpose or large room".into());
            }
            if slot + center_span(component, owner) > count {
                return Err("This module does not fit in the chosen central position".into());
            }
            let cells = component_cells(owner, component, slot);
            if entries.iter().any(|a| {
                find_piece(pieces, &a.tech).is_some_and(|p| {
                    (matches!(
                        p.occupancy.as_str(),
                        "center" | "ladder" | "partition" | "partition_door"
                    ) || p.key() == "BaseFiltrationMachine")
                        && component_cells(owner, p, a.wall_slot.unwrap_or(0))
                            .iter()
                            .any(|c| cells.contains(c))
                })
            }) {
                return Err("The central module position is occupied".into());
            }
        }
        "partition" | "partition_door" => {
            if !matches!(owner.cell_type.as_str(), "LargeRoom" | "LargeRoomRotated") {
                return Err("Partitions require a large room".into());
            }
            let slot = wall_slot.ok_or("Choose an interior partition face")?;
            let cell = *owner
                .grid_cells
                .get(slot / 4)
                .ok_or("This partition cell does not exist")?;
            let direction = slot % 4;
            let max: [i32; 3] = std::array::from_fn(|axis| {
                owner.grid_cells.iter().map(|c| c[axis]).max().unwrap_or(0)
            });
            let edges = [
                cell[2] == max[2],
                cell[2] == 0,
                cell[0] == max[0],
                cell[0] == 0,
            ];
            // Base.CanSetPartition permits a Solid edge face only when this is
            // a single perimeter edge. Corner outward faces stay unavailable.
            if !is_partition_door(component) && edges[direction] {
                if edges.iter().filter(|edge| **edge).count() > 1 {
                    return Err("That direction points outside a corner cell".into());
                }
                let normal = [[0, 0, 1], [0, 0, -1], [1, 0, 0], [-1, 0, 0]][direction];
                if let Some(wall_slot) = owner
                    .walls
                    .iter()
                    .position(|w| w.cell == Some(cell) && w.normal == normal)
                    && (blocked_walls(pieces, placed, parent_id).contains(&wall_slot)
                        || entries.iter().any(|a| {
                            a.wall_slot == Some(wall_slot)
                                && find_piece(pieces, &a.tech).is_some_and(|p| {
                                    matches!(p.occupancy.as_str(), "wall" | "console" | "bulkhead")
                                })
                        }))
                {
                    return Err("That perimeter wall is occupied or connected".into());
                }
            }
            let mut mask = 0u8;
            let mut has_door = false;
            for entry in &entries {
                let Some(p) = find_piece(pieces, &entry.tech) else {
                    continue;
                };
                if matches!(p.occupancy.as_str(), "partition" | "partition_door")
                    && entry.wall_slot.is_some_and(|s| s / 4 == slot / 4)
                {
                    if is_partition_door(p) {
                        has_door = true;
                    } else {
                        mask |= 1 << (entry.wall_slot.unwrap() % 4);
                    }
                }
                if matches!(p.occupancy.as_str(), "center" | "ladder")
                    && component_cells(owner, p, entry.wall_slot.unwrap_or(0)).contains(&cell)
                {
                    return Err("An interior module occupies this partition cell".into());
                }
                if p.key() == "BaseFiltrationMachine"
                    && component_cells(owner, p, entry.wall_slot.unwrap_or(0)).contains(&cell)
                {
                    return Err("A filtration machine blocks this partition cell".into());
                }
            }
            if is_partition_door(component) {
                if has_door {
                    return Err("This partition cell already contains a door".into());
                }
                let mut hint = match mask {
                    3 => 2,
                    12 => 0,
                    _ => {
                        return Err(
                            "A door requires two opposite partition halves in the same cell".into(),
                        );
                    }
                };
                let max: [i32; 3] = std::array::from_fn(|i| {
                    owner.grid_cells.iter().map(|c| c[i]).max().unwrap_or(0)
                });
                let edge = [
                    cell[2] == max[2],
                    cell[2] == 0,
                    cell[0] == max[0],
                    cell[0] == 0,
                ];
                if edge[hint] {
                    hint ^= 1;
                }
                if direction != hint {
                    return Err("Choose the door opening between the two partition halves".into());
                }
            } else {
                if mask & (1 << direction) != 0 {
                    return Err("This partition face is already occupied".into());
                }
                if has_door && (mask == 3 || mask == 12) {
                    return Err("Remove the partition door before changing this junction".into());
                }
            }
        }
        "ceiling" => {
            if entries
                .iter()
                .any(|a| find_piece(pieces, &a.tech).is_some_and(|p| p.occupancy == "ceiling"))
            {
                return Err("A ceiling component is already installed".into());
            }
            let cells = occupied_cells(owner, parent);
            if placed.iter().filter(|p| p.id != parent_id).any(|p| {
                find_piece(pieces, &p.tech).is_some_and(|pc| {
                    occupied_cells(pc, p).iter().any(|c| {
                        cells
                            .iter()
                            .any(|o| c[0] == o[0] && c[2] == o[2] && c[1] == o[1] + 1)
                    })
                })
            }) {
                return Err("The space above this room is occupied".into());
            }
        }
        "free" | "" => {}
        "ladder" => {
            let slot = wall_slot.unwrap_or(0);
            let local = *ladder_cells(owner)
                .get(slot)
                .ok_or("This ladder position does not exist")?;
            let cells = component_cells(owner, component, slot);
            if entries.iter().any(|a| {
                find_piece(pieces, &a.tech).is_some_and(|p| {
                    (matches!(
                        p.occupancy.as_str(),
                        "center" | "ladder" | "partition" | "partition_door"
                    ) || p.key() == "BaseFiltrationMachine")
                        && component_cells(owner, p, a.wall_slot.unwrap_or(0))
                            .iter()
                            .any(|c| cells.contains(c))
                })
            }) {
                return Err("An interior module blocks the ladder".into());
            }
            let root = grid(parent.position);
            let rc = local_cell(local, parent.yaw);
            let source: [i32; 3] = std::array::from_fn(|i| root[i] + rc[i]);
            let mut reaches = false;
            for direction in [-1, 1] {
                for offset in 1..=placed.len() + 1 {
                    let target = [source[0], source[1] + offset as i32 * direction, source[2]];
                    let found = placed.iter().filter(|p| p.id != parent_id).find_map(|p| {
                        find_piece(pieces, &p.tech)
                            .filter(|pc| occupied_cells(pc, p).contains(&target))
                            .map(|pc| (p, pc))
                    });
                    let Some((other, pc)) = found else { break };
                    if owner.cell_type == "Corridor" && pc.cell_type == "Connector" {
                        continue;
                    }
                    if (owner.cell_type == "Corridor" && pc.cell_type == "Corridor")
                        || (offset == 1
                            && pc.cell_type == owner.cell_type
                            && (other.position[0] - parent.position[0]).abs() < 0.01
                            && (other.position[2] - parent.position[2]).abs() < 0.01)
                    {
                        reaches = true;
                    }
                    break;
                }
            }
            if !reaches {
                return Err("A ladder needs a matching stacked room or a corridor through vertical connectors".into());
            }
        }
        _ => return Err("This component has no supported imported placement rule".into()),
    }
    if component.key() == "BaseFiltrationMachine" {
        let cells = component_cells(owner, component, wall_slot.unwrap_or(0));
        if entries.iter().any(|a| {
            find_piece(pieces, &a.tech).is_some_and(|p| {
                matches!(
                    p.occupancy.as_str(),
                    "center" | "ladder" | "partition" | "partition_door"
                ) && component_cells(owner, p, a.wall_slot.unwrap_or(0))
                    .iter()
                    .any(|c| cells.contains(c))
            })
        }) {
            return Err("A ladder occupies the filtration machine's cell".into());
        }
    }
    Ok(())
}

/// Base membership is authoritative for new plans. Older plans retain support
/// and adjacency edges so foundations and stacked rooms are not counted as
/// independent hulls merely because their port list is empty.
pub fn connected_pairs(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
) -> Vec<(u64, u64)> {
    // Membership needs a spanning tree, never a quadratic clique.
    let cells: Vec<_> = placed
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let piece = find_piece(pieces, &p.tech)?;
            piece.is_cell().then_some((i, piece))
        })
        .collect();
    let mut roots = std::collections::HashMap::new();
    let mut edges = BTreeSet::new();
    for &(i, _) in &cells {
        if placed[i].base_id != 0 {
            let first = *roots.entry(placed[i].base_id).or_insert(i);
            if first != i {
                edges.insert((first, i));
            }
        }
    }
    if !cells.iter().any(|&(i, _)| placed[i].base_id == 0) {
        return edges
            .into_iter()
            .map(|(a, b)| (placed[a].id, placed[b].id))
            .collect();
    }
    let occupied: Vec<_> = cells
        .iter()
        .map(|&(i, p)| occupied_cells(p, &placed[i]))
        .collect();
    let mut nearby = BTreeSet::new();
    let mut add_pair = |a: usize, b: usize| {
        let (ia, ib) = (cells[a].0, cells[b].0);
        if ia != ib && (placed[ia].base_id == 0 || placed[ib].base_id == 0) {
            nearby.insert((a.min(b), a.max(b)));
        }
    };
    // Index grid cells for foundation support and stacked-room candidates.
    let mut grid_index = std::collections::HashMap::<[i32; 3], Vec<usize>>::new();
    for (i, positions) in occupied.iter().enumerate() {
        for &cell in positions {
            grid_index.entry(cell).or_default().push(i);
        }
    }
    for (i, positions) in occupied.iter().enumerate() {
        for cell in positions {
            for axis in 0..3 {
                for direction in [-1, 1] {
                    let mut neighbor = *cell;
                    neighbor[axis] = neighbor[axis].saturating_add(direction);
                    if let Some(entries) = grid_index.get(&neighbor) {
                        for &j in entries {
                            add_pair(i, j);
                        }
                    }
                }
            }
        }
    }
    // Quantized world sockets catch authored connectors outside the occupied grid.
    // Bins exceed the exact socket tolerance; the original predicate still decides.
    let bucket = |p: [f32; 3]| p.map(|v| (f64::from(v) / 0.125).floor() as i64);
    let mut sockets = std::collections::HashMap::<[i64; 3], Vec<usize>>::new();
    for (i, &(at, piece)) in cells.iter().enumerate() {
        for connector in piece.connectors.iter().filter(|c| c.kind == "connection") {
            let key = bucket(world(connector.position, &placed[at]));
            for dx in -1..=1 {
                for dy in -1..=1 {
                    for dz in -1..=1 {
                        if let Some(entries) = sockets.get(&[
                            key[0].saturating_add(dx),
                            key[1].saturating_add(dy),
                            key[2].saturating_add(dz),
                        ]) {
                            for &j in entries {
                                add_pair(i, j);
                            }
                        }
                    }
                }
            }
            sockets.entry(key).or_default().push(i);
        }
    }
    // Preserve legacy empty-grid room semantics from older imports.
    for (i, &(at, piece)) in cells
        .iter()
        .enumerate()
        .filter(|(i, _)| occupied[*i].is_empty())
    {
        if matches!(
            piece.cell_type.as_str(),
            "Room" | "LargeRoom" | "LargeRoomRotated"
        ) {
            for (j, &(_, other)) in cells.iter().enumerate().take(i) {
                if occupied[j].is_empty() && piece.cell_type == other.cell_type {
                    add_pair(i, j);
                }
            }
        }
        let _ = at;
    }
    let foundation = |p: &Piece| {
        matches!(
            p.cell_type.as_str(),
            "Foundation"
                | "WallFoundationN"
                | "WallFoundationW"
                | "WallFoundationS"
                | "WallFoundationE"
        )
    };
    let room = |p: &Piece| {
        matches!(
            p.cell_type.as_str(),
            "Room" | "LargeRoom" | "LargeRoomRotated"
        )
    };
    for (i, j) in nearby {
        let ((ia, pa), (ib, pb)) = (cells[i], cells[j]);
        let (a, b) = (&placed[ia], &placed[ib]);
        let (ac, bc) = (&occupied[i], &occupied[j]);
        let ports = pa
            .connectors
            .iter()
            .any(|ca| pb.connectors.iter().any(|cb| socket_pair(ca, cb, a, b)));
        let support = (foundation(pa) || foundation(pb))
            && ac.iter().any(|x| {
                bc.iter().any(|y| {
                    (0..3)
                        .map(|k| (i64::from(x[k]) - i64::from(y[k])).abs())
                        .sum::<i64>()
                        == 1
                })
            });
        let stacked = room(pa)
            && room(pb)
            && pa.cell_type == pb.cell_type
            && ac.len() == bc.len()
            && [-1, 1].iter().any(|dy| {
                ac.iter()
                    .all(|c| bc.contains(&[c[0], c[1].saturating_add(*dy), c[2]]))
            });
        if ports || support || stacked {
            edges.insert((ia.min(ib), ia.max(ib)));
        }
    }
    edges
        .into_iter()
        .map(|(a, b)| (placed[a].id, placed[b].id))
        .collect()
}

#[cfg(test)]
fn connected_pairs_reference(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
) -> Vec<(u64, u64)> {
    let mut result = Vec::new();
    for (i, a) in placed.iter().enumerate() {
        for b in &placed[i + 1..] {
            let (Some(pa), Some(pb)) = (find_piece(pieces, &a.tech), find_piece(pieces, &b.tech))
            else {
                continue;
            };
            if !pa.is_cell() || !pb.is_cell() {
                continue;
            }
            if a.base_id != 0 && b.base_id != 0 {
                if a.base_id == b.base_id {
                    result.push((a.id, b.id));
                }
                continue;
            }
            let ports = pa
                .connectors
                .iter()
                .any(|ca| pb.connectors.iter().any(|cb| socket_pair(ca, cb, a, b)));
            let ac = occupied_cells(pa, a);
            let bc = occupied_cells(pb, b);
            let foundation = |p: &Piece| {
                matches!(
                    p.cell_type.as_str(),
                    "Foundation"
                        | "WallFoundationN"
                        | "WallFoundationW"
                        | "WallFoundationS"
                        | "WallFoundationE"
                )
            };
            let support = (foundation(pa) || foundation(pb))
                && ac.iter().any(|x| {
                    bc.iter()
                        .any(|y| (0..3).map(|i| (x[i] - y[i]).abs()).sum::<i32>() == 1)
                });
            let room = |p: &Piece| {
                matches!(
                    p.cell_type.as_str(),
                    "Room" | "LargeRoom" | "LargeRoomRotated"
                )
            };
            let stacked = room(pa)
                && room(pb)
                && pa.cell_type == pb.cell_type
                && ac.len() == bc.len()
                && [-1, 1]
                    .iter()
                    .any(|dy| ac.iter().all(|c| bc.contains(&[c[0], c[1] + dy, c[2]])));
            if ports || support || stacked {
                result.push((a.id, b.id));
            }
        }
    }
    result
}

/// A cell ghost cycles its actual cellTypes variants, not arbitrary whole-piece
/// rotations. Ordinary constructables may use continuous additive rotation in
/// the game; the current planner offers a quarter-turn subset when enabled.
pub fn rotation_count(piece: &Piece) -> u8 {
    if let Some(n) = piece.extra.get("rotation_count").and_then(|n| n.as_u64()) {
        return (n as u8).clamp(1, 4);
    }
    match piece.cell_type.as_str() {
        "Room" | "Foundation" | "Observatory" | "Connector" => 1,
        "Moonpool" | "MoonpoolRotated" | "MapRoom" | "MapRoomRotated" | "LargeRoom"
        | "LargeRoomRotated" | "ControlRoom" | "ControlRoomRotated" => 2,
        "Corridor" | "WallFoundationN" | "WallFoundationW" | "WallFoundationS"
        | "WallFoundationE" => 4,
        _ => {
            if piece
                .extra
                .get("constructable")
                .and_then(|v| v.get("rotationEnabled"))
                .and_then(|v| v.as_bool())
                == Some(false)
            {
                1
            } else {
                4
            }
        }
    }
}

/// Large rooms expose four center cells; multipurpose rooms expose one. These
/// are module locations, not a volume estimate from the room's bounding box.
pub fn center_count(piece: &Piece) -> usize {
    // Older imports wrote center_slots=1 for every non-large piece;
    // only rooms have centre module cells (Base.CanSetModule).
    match piece.cell_type.as_str() {
        "Room" => 1,
        "LargeRoom" | "LargeRoomRotated" => 4,
        _ => 0,
    }
}
pub fn slot_count(owner: &Piece, component: &Piece) -> usize {
    match component.occupancy.as_str() {
        "center" => center_count(owner),
        "ladder" => ladder_cells(owner).len(),
        "wall" | "bulkhead" | "console" => wall_count(owner),
        "ceiling" => 1,
        "partition" | "partition_door" => {
            if matches!(owner.cell_type.as_str(), "LargeRoom" | "LargeRoomRotated") {
                owner.grid_cells.len() * 4
            } else {
                0
            }
        }
        _ => 0,
    }
}
/// Human-readable slot identity uses imported grid cells, not an arbitrary
/// counter, so wall/module and partition direction choices are reviewable.
pub fn slot_label(owner: &Piece, component: &Piece, slot: usize) -> String {
    match component.occupancy.as_str() {
        "partition" | "partition_door" => owner
            .grid_cells
            .get(slot / 4)
            .map(|c| {
                format!(
                    "Cell {}, {}, {}",
                    c[0] + 1,
                    c[2] + 1,
                    ["North", "South", "East", "West"][slot % 4]
                )
            })
            .unwrap_or_else(|| "Unavailable cell".into()),
        "center" => format!("Central position {}", slot + 1),
        "ladder" => ladder_cells(owner)
            .get(slot)
            .map(|c| format!("Cell {}, {}", c[0] + 1, c[2] + 1))
            .unwrap_or_else(|| "Unavailable cell".into()),
        "ceiling" => "Ceiling".into(),
        _ => format!("Wall {}", slot + 1),
    }
}

/// One cell's merged partition assembly follows Base.GetPartition. Multiple
/// half-face attachments form one mesh, with a separate fitted door if present.
pub struct PartitionVisual {
    pub piece_key: String,
    pub position: [f32; 3],
    pub yaw: f32,
    pub has_door: bool,
    pub door_position: [f32; 3],
    pub door_yaw: f32,
}
pub fn partition_visual(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    parent_id: u64,
    cell_index: usize,
) -> Option<PartitionVisual> {
    let parent = placed.iter().find(|p| p.id == parent_id)?;
    let owner = find_piece(pieces, &parent.tech)?;
    if !matches!(owner.cell_type.as_str(), "LargeRoom" | "LargeRoomRotated") {
        return None;
    }
    let cell = *owner.grid_cells.get(cell_index)?;
    let mut mask = 0u8;
    let mut has_door = false;
    let mut component = None;
    for a in attachments.iter().filter(|a| {
        a.parent_id == parent_id && a.wall_slot.is_some_and(|slot| slot / 4 == cell_index)
    }) {
        let p = find_piece(pieces, &a.tech)?;
        if p.occupancy == "partition" {
            mask |= 1 << (a.wall_slot? % 4);
            component = Some(p);
        } else if p.occupancy == "partition_door" {
            has_door = true;
            component = Some(p);
        }
    }
    if mask == 0 {
        return None;
    }
    let (kind, rotation) = if owner.cell_type == "LargeRoom" {
        match (cell[0], cell[2]) {
            (0, 0) => (3, 1),
            (5, 0) => (3, 0),
            (_, 0) => (1, 1),
            (0, 1) => (2, 2),
            (5, 1) => (2, 0),
            (_, 1) => (0, 0),
            (0, 2) => (3, 2),
            (5, 2) => (3, 3),
            (_, 2) => (1, 3),
            _ => return None,
        }
    } else {
        match (cell[0], cell[2]) {
            (0, 0) => (3, 1),
            (0, 5) => (3, 2),
            (0, _) => (1, 2),
            (1, 0) => (2, 1),
            (1, 5) => (2, 3),
            (1, _) => (0, 0),
            (2, 0) => (3, 0),
            (2, 5) => (3, 3),
            (2, _) => (1, 0),
            _ => return None,
        }
    };
    let remap = [[0, 1, 2, 3], [2, 3, 1, 0], [1, 0, 3, 2], [3, 2, 0, 1]];
    let mut local_mask = 0u8;
    for (i, &source) in remap[rotation].iter().enumerate() {
        if mask & (1 << source) != 0 {
            local_mask |= 1 << i;
        }
    }
    let suffix = match local_mask {
        1 => "IHalf",
        4 => "IHalf90",
        2 => "IHalf180",
        8 => "IHalf270",
        3 => "I",
        12 => "I90",
        5 => "L",
        6 => "L90",
        10 => "L180",
        9 => "L270",
        13 => "T",
        7 => "T90",
        14 => "T180",
        11 => "T270",
        15 => "X",
        _ => return None,
    };
    let prefix = ["Central", "Side", "SideShort", "Corner"][kind];
    let piece_key = format!(
        "Partition{}{}{}",
        if has_door { "Doorway" } else { "" },
        prefix,
        suffix
    );
    let position = world(
        std::array::from_fn(|i| cell[i] as f32 * CELL_SIZE[i]),
        parent,
    );
    let mut offset = [0.; 3];
    if let Some(values) = component
        .and_then(|p| p.extra.get("partition_door_offsets"))
        .and_then(|v| v.get(prefix))
        .and_then(|v| v.get(local_mask.to_string()))
        .and_then(serde_json::Value::as_array)
    {
        for (i, v) in values.iter().take(3).enumerate() {
            offset[i] = v.as_f64().unwrap_or(0.) as f32;
        }
    }
    let offset = rotate(rotate(offset, rotation as u8), parent.yaw);
    let max: [i32; 3] =
        std::array::from_fn(|i| owner.grid_cells.iter().map(|c| c[i]).max().unwrap_or(0));
    let door_rotation = match mask {
        3 if cell[2] < (max[2] + 2) / 2 => 2,
        3 => 0,
        12 if cell[0] >= (max[0] + 2) / 2 => 1,
        12 => 3,
        _ => 0,
    };
    Some(PartitionVisual {
        piece_key,
        position,
        yaw: (rotation as f32 + parent.yaw as f32) * 90.,
        has_door,
        door_position: std::array::from_fn(|i| position[i] + offset[i]),
        door_yaw: (door_rotation as f32 + parent.yaw as f32) * 90.,
    })
}

/// Dynamic floor/ceiling hole caps are omitted only for a fitted ladder or a
/// containment column that actually crosses that cell's vertical boundary.
pub fn cover_is_open(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    parent_id: u64,
    cell: [i32; 3],
    top: bool,
) -> bool {
    let Some(parent) = placed.iter().find(|p| p.id == parent_id) else {
        return false;
    };
    let Some(owner) = find_piece(pieces, &parent.tech) else {
        return false;
    };
    let target = world(
        std::array::from_fn(|i| cell[i] as f32 * CELL_SIZE[i]),
        parent,
    );
    if owner.cell_type == "Corridor" {
        let direction = if top { 1. } else { -1. };
        if placed
            .iter()
            .filter(|other| other.id != parent_id)
            .any(|other| {
                find_piece(pieces, &other.tech).is_some_and(|p| p.cell_type == "Connector")
                    && (other.position[0] - target[0]).abs() < 0.1
                    && (other.position[2] - target[2]).abs() < 0.1
                    && (other.position[1] - target[1] - direction * CELL_SIZE[1]).abs() < 0.1
            })
        {
            return true;
        }
    }
    for a in attachments {
        let Some(at) = placed.iter().find(|p| p.id == a.parent_id) else {
            continue;
        };
        let Some(container) = find_piece(pieces, &at.tech) else {
            continue;
        };
        let Some(component) = find_piece(pieces, &a.tech) else {
            continue;
        };
        let is_ladder = component.occupancy == "ladder";
        let is_tank = component.key() == "BaseWaterPark";
        if !is_ladder && !is_tank {
            continue;
        }
        if is_ladder {
            // A ladder crosses exactly one boundary: the one its
            // span direction faces (see ladder_span). Opening the
            // parent's other cover, or the room on the other side,
            // holes a boundary the ladder never crosses when the
            // parent is the middle of a stack.
            if let Some((source, direction)) =
                ladder_span(pieces, placed, at, container, a.wall_slot)
            {
                let target_cell = grid(target);
                let far = [source[0], source[1] + direction, source[2]];
                // Parent cover only on the side facing the span,
                // and only when the span reaches an occupied far
                // cell (room, corridor or connector).
                if target_cell == source
                    && top == (direction > 0)
                    && placement_occupying(pieces, placed, at.id, far).is_some()
                {
                    return true;
                }
                // Far room or connector cover facing back across
                // the same boundary; its other cover stays closed.
                if target_cell == far && top != (direction > 0) {
                    return true;
                }
                // A room or corridor beyond a connector shaft: its
                // facing cover opens across the connector too.
                let beyond = [source[0], source[1] + 2 * direction, source[2]];
                if target_cell == beyond
                    && top != (direction > 0)
                    && placement_occupying(pieces, placed, at.id, far).is_some_and(|other| {
                        find_piece(pieces, &other.tech)
                            .is_some_and(|piece| piece.cell_type == "Connector")
                    })
                {
                    return true;
                }
            }
            continue;
        }
        for position in component_cells(container, component, a.wall_slot.unwrap_or(0)) {
            let point = world(
                std::array::from_fn(|i| position[i] as f32 * CELL_SIZE[i]),
                at,
            );
            if (point[0] - target[0]).abs() > 0.1 || (point[2] - target[2]).abs() > 0.1 {
                continue;
            }
            let dy = point[1] - target[1];
            if (top && dy.abs() < 0.1)
                || (!top
                    && (dy + CELL_SIZE[1]).abs() < 0.1
                    && owner.cell_type == container.cell_type)
            {
                return true;
            }
        }
    }
    false
}

/// World-space anchor for structural accessories; free furniture is listed in
/// the interior panel rather than assigned an invented position by the planner.
pub fn attachment_transform(
    pieces: &(impl PieceLookup + ?Sized),
    parent: &Placement,
    component: &Piece,
    slot: Option<usize>,
) -> Option<([f32; 3], f32)> {
    let owner = find_piece(pieces, &parent.tech)?;
    match component.occupancy.as_str() {
        "partition" | "partition_door" => {
            let index = slot?;
            let cell = *owner.grid_cells.get(index / 4)?;
            let normals = [[0, 0, 1], [0, 0, -1], [1, 0, 0], [-1, 0, 0]];
            let n = rotate(normals[index % 4].map(|v| v as f32), parent.yaw);
            Some((
                world(
                    std::array::from_fn(|i| cell[i] as f32 * CELL_SIZE[i]),
                    parent,
                ),
                n[0].atan2(n[2]).to_degrees(),
            ))
        }
        "bulkhead" => {
            let wall = owner.walls.get(slot?)?;
            let socket = owner.connectors.iter().find(|c| {
                c.normal == wall.normal
                    && match wall.cell {
                        Some(cell) => c.cell == Some(cell),
                        None => c
                            .position
                            .iter()
                            .zip(wall.position)
                            .all(|(a, b)| (a - b).abs() < 0.01),
                    }
            })?;
            let normal = rotate(socket.normal.map(|v| v as f32), parent.yaw);
            Some((
                world(socket.position, parent),
                normal[0].atan2(normal[2]).to_degrees(),
            ))
        }
        "wall" | "console" => {
            let index = slot?;
            let wall = owner.walls.get(index)?;
            if owner.cell_type == "Corridor" && wall.kind != "connection" {
                // Authored corridor side/top/bottom inserts
                // (Base.RegisterCorridors) spawn at the cell centre:
                // their geometry is already offset to the face, East
                // side at yaw 0, West at 180, T south side at 90,
                // top/bottom at 0. Anchoring at the wall boundary
                // with a boundary-facing yaw double-offsets them
                // (floating top pieces, hanging side pieces).
                let yaw = if wall.normal[1] != 0 {
                    parent.yaw as f32 * 90.0
                } else {
                    let normal = rotate(wall.normal.map(|v| v as f32), parent.yaw);
                    normal[0].atan2(normal[2]).to_degrees() - 90.0
                };
                return Some((parent.position, yaw));
            }
            let normal = rotate(wall.normal.map(|v| v as f32), parent.yaw);
            let angle = if wall.cell.is_some() || wall.rotation != 0.0 {
                wall.rotation + parent.yaw as f32 * 90.0
            } else {
                normal[0].atan2(normal[2]).to_degrees()
            };
            Some((world(wall.position, parent), angle))
        }
        "ladder" => {
            let cell = *ladder_cells(owner).get(slot.unwrap_or(0))?;
            // Base.BuildRoomGeometry/BuildLargeRoomGeometry spawn the
            // ladder halves at the face's RoomFace localOffset and
            // rotation, not at the cell centre: perimeter ladder cells
            // pull the ladder toward the room centre and turn it to
            // face inward. Corridor ladder pieces spawn with identity
            // rotation whatever the corridor's yaw.
            let (offset, rotation) = ladder_face_transform(owner, cell);
            let local = std::array::from_fn(|i| cell[i] as f32 * CELL_SIZE[i] + offset[i]);
            let yaw = if owner.cell_type == "Corridor" {
                0.0
            } else {
                parent.yaw as f32 * 90.0 + rotation
            };
            Some((world(local, parent), yaw))
        }
        "center" => {
            let index = slot.unwrap_or(0);
            if index >= center_count(owner) {
                return None;
            }
            let local = if owner.cell_type == "LargeRoomRotated" {
                [5.0, 0.0, (index + 1) as f32 * 5.0]
            } else {
                [(index + 1) as f32 * 5.0, 0.0, 5.0]
            };
            Some((world(local, parent), parent.yaw as f32 * 90.0))
        }
        "ceiling" => {
            let cells = &owner.grid_cells;
            if cells.is_empty() {
                return None;
            }
            let max: [i32; 3] =
                std::array::from_fn(|i| cells.iter().map(|c| c[i]).max().unwrap_or(0));
            let min: [i32; 3] =
                std::array::from_fn(|i| cells.iter().map(|c| c[i]).min().unwrap_or(0));
            let local = std::array::from_fn(|i| (max[i] + min[i]) as f32 * CELL_SIZE[i] * 0.5);
            Some((world(local, parent), parent.yaw as f32 * 90.0))
        }
        _ => None,
    }
}

/// World point a slot is targeted by. Face pieces on corridors anchor
/// their render transform at the cell centre (geometry already offset
/// to the face), so nearest-slot picking by transform position ties
/// every side/top/bottom slot and always offers the first. The wall
/// record position is the actual face centre for every owner.
pub fn slot_anchor(
    pieces: &(impl PieceLookup + ?Sized),
    parent: &Placement,
    component: &Piece,
    slot: usize,
) -> Option<[f32; 3]> {
    let owner = find_piece(pieces, &parent.tech)?;
    match component.occupancy.as_str() {
        "wall" | "bulkhead" | "console" => owner
            .walls
            .get(slot)
            .map(|wall| world(wall.position, parent)),
        _ => attachment_transform(pieces, parent, component, Some(slot)).map(|(pos, _)| pos),
    }
}

/// Cell connections remove their two facing solid walls in Base.Fix*Links.
/// Refuse to overwrite an explicitly occupied structural wall; those accessories
/// must be removed first. Interior decorative furniture does not reserve a face.
pub fn validate_with_attachments(
    piece: &Piece,
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    candidate: &Candidate,
) -> Result<(), String> {
    validate(piece, pieces, placed, candidate)?;
    crate::base_planner_collision::validate(
        piece,
        pieces,
        placed,
        candidate,
        candidate
            .allowed_surface
            .as_ref()
            .map(
                |(placement_id, collider_id)| crate::base_planner_collision::AllowedCollider {
                    placement_id: *placement_id,
                    collider_id: collider_id.clone(),
                },
            ),
    )?;
    let next = Placement {
        id: u64::MAX,
        tech: piece.key().to_owned(),
        position: candidate.position,
        yaw: candidate.yaw,
        ..Default::default()
    };
    for parent in placed {
        let Some(owner) = find_piece(pieces, &parent.tech) else {
            continue;
        };
        for attachment in attachments.iter().filter(|a| a.parent_id == parent.id) {
            let Some(component) = find_piece(pieces, &attachment.tech) else {
                continue;
            };
            if component.occupancy == "ceiling" {
                let cells = occupied_cells(owner, parent);
                let next_cells = occupied_cells(piece, &next);
                if cells
                    .iter()
                    .any(|c| next_cells.contains(&[c[0], c[1] + 1, c[2]]))
                {
                    return Err("Remove the glass roof before stacking another room".into());
                }
            }
            if !matches!(component.occupancy.as_str(), "wall" | "console" | "ladder") {
                continue;
            }
            let Some(slot) = attachment.wall_slot else {
                continue;
            };
            let Some(wall) = owner.walls.get(slot) else {
                continue;
            };
            let socket = owner.connectors.iter().find(|c| {
                c.kind == "connection"
                    && wall.cell.is_some()
                    && c.cell == wall.cell
                    && c.normal == wall.normal
            });
            // BaseGhost.IsBlockingHatch: no new cell in front of a
            // hatch, including diagonal room walls and corridor
            // top/bottom hatches that have no connection socket.
            if component.is_hatch()
                && let Some(slot) = attachment.wall_slot
                && let Some(wall) = owner.walls.get(slot)
            {
                let face_cell = match wall.cell {
                    Some(cell) => {
                        let root = grid(parent.position);
                        let local = local_cell(cell, parent.yaw);
                        std::array::from_fn(|i| root[i] + local[i])
                    }
                    None => match occupied_cells(owner, parent).into_iter().next() {
                        Some(cell) => cell,
                        None => continue,
                    },
                };
                let normal = local_cell(wall.normal, parent.yaw);
                let front: [i32; 3] = std::array::from_fn(|i| face_cell[i] + normal[i]);
                if occupied_cells(piece, &next).contains(&front) {
                    return Err("This piece would block a hatch".into());
                }
            }
            // Base.CanConnectToCell: a connector needs the corridor
            // face it joins to be Solid or Hole, so a fitted hatch,
            // window or ladder on that top/bottom face blocks it.
            if piece.cell_type == "Connector" && owner.cell_type == "Corridor" {
                let candidate_cells = occupied_cells(piece, &next);
                let owner_cells = occupied_cells(owner, parent);
                let vertical = candidate_cells.iter().any(|c| {
                    owner_cells
                        .iter()
                        .any(|o| c[0] == o[0] && c[2] == o[2] && (c[1] - o[1]).abs() == 1)
                });
                if vertical {
                    let toward = if candidate_cells
                        .iter()
                        .any(|c| owner_cells.iter().any(|o| c[1] > o[1]))
                    {
                        1
                    } else {
                        -1
                    };
                    let fitted = component.occupancy == "ladder"
                        || (matches!(component.occupancy.as_str(), "wall" | "console")
                            && attachment
                                .wall_slot
                                .and_then(|slot| owner.walls.get(slot))
                                .is_some_and(|wall| {
                                    local_cell(wall.normal, parent.yaw) == [0, toward, 0]
                                }));
                    if fitted {
                        return Err(format!(
                            "Remove {} from the connecting face first",
                            component.name
                        ));
                    }
                }
            }
            let Some(socket) = socket else { continue };
            let point = world(socket.position, parent);
            if piece
                .connectors
                .iter()
                .any(|c| c.kind == "connection" && distance(world(c.position, &next), point) < 0.15)
            {
                return Err(format!(
                    "Remove {} from the connecting wall first",
                    component.name
                ));
            }
        }
    }
    Ok(())
}

fn center_span(component: &Piece, owner: &Piece) -> usize {
    if component.center_span > 0 {
        return component.center_span;
    }
    if component.key() == "BaseWaterPark" && center_count(owner) > 1 {
        2
    } else {
        1
    }
}
/// Authored ladder masks: a cross in the multipurpose room, all central
/// lengthwise cells plus non-corner perimeter cells in the large room.
fn ladder_cells(owner: &Piece) -> Vec<[i32; 3]> {
    match owner.cell_type.as_str() {
        "Room" => (0..3)
            .flat_map(|x| {
                (0..3).filter_map(move |z| {
                    if x == 1 || z == 1 {
                        Some([x, 0, z])
                    } else {
                        None
                    }
                })
            })
            .collect(),
        "LargeRoom" => (0..6)
            .flat_map(|x| {
                (0..3).filter_map(move |z| {
                    if (x > 0 && x < 5) || z == 1 {
                        Some([x, 0, z])
                    } else {
                        None
                    }
                })
            })
            .collect(),
        "LargeRoomRotated" => (0..3)
            .flat_map(|x| {
                (0..6).filter_map(move |z| {
                    if (z > 0 && z < 5) || x == 1 {
                        Some([x, 0, z])
                    } else {
                        None
                    }
                })
            })
            .collect(),
        "Corridor" => vec![[0, 0, 0]],
        _ => Vec::new(),
    }
}
/// RoomFace localOffset/rotation for a ladder cell, from
/// Base.roomFaces / largeRoomFaces / largeRoomRotatedFaces. Perimeter
/// cells offset the ladder toward the room centre; central cells sit
/// on the cell centre facing the room's local +Z.
fn ladder_face_transform(owner: &Piece, cell: [i32; 3]) -> ([f32; 3], f32) {
    let (width, depth, inset) = match owner.cell_type.as_str() {
        "Room" => (3, 3, 1.577),
        "LargeRoom" => (6, 3, 1.6),
        "LargeRoomRotated" => (3, 6, 1.6),
        _ => return ([0.; 3], 0.),
    };
    if cell[0] == 0 {
        ([inset, 0., 0.], 90.)
    } else if cell[0] == width - 1 {
        ([-inset, 0., 0.], 270.)
    } else if cell[2] == 0 {
        ([0., 0., inset], 0.)
    } else if cell[2] == depth - 1 {
        ([0., 0., -inset], 180.)
    } else {
        ([0.; 3], 0.)
    }
}

/// Placement other than `exclude_id` occupying a world grid cell.
fn placement_occupying<'a>(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &'a [Placement],
    exclude_id: u64,
    cell: [i32; 3],
) -> Option<&'a Placement> {
    placed.iter().filter(|p| p.id != exclude_id).find(|p| {
        find_piece(pieces, &p.tech).is_some_and(|piece| occupied_cells(piece, p).contains(&cell))
    })
}

/// World grid cell a ladder is fitted in and the vertical direction
/// its span crosses from there: down only when nothing is stacked
/// above the ladder cell and a placement occupies the cell below
/// (a planner-made ladder attached to the upper room), otherwise up
/// (the imported saved-base attachment to the lower room, including
/// the middle of a stack, where both neighbours are occupied).
/// Shared by the render anchor and cover opening so the mesh and
/// the holed boundary always agree.
fn ladder_span(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    parent: &Placement,
    owner: &Piece,
    slot: Option<usize>,
) -> Option<([i32; 3], i32)> {
    let cell = *ladder_cells(owner).get(slot.unwrap_or(0))?;
    let root = grid(parent.position);
    let rotated = local_cell(cell, parent.yaw);
    let source: [i32; 3] = std::array::from_fn(|i| root[i] + rotated[i]);
    let occupied = |layer: i32| {
        placement_occupying(
            pieces,
            placed,
            parent.id,
            [source[0], source[1] + layer, source[2]],
        )
        .is_some()
    };
    let direction = if !occupied(1) && occupied(-1) { -1 } else { 1 };
    Some((source, direction))
}

/// Render anchor for a ladder attachment. The imported ladder mesh
/// combines the game's Top half (lower cell) and Bottom half (upper
/// cell), anchored at the lower cell. Imported saved bases attach the
/// ladder to the lower room, but a planner-made ladder may be attached
/// to the upper room instead; when nothing is stacked above the ladder
/// cell and a placement occupies the cell below, shift the combined
/// mesh down one layer so both halves land in their own rooms.
pub fn ladder_render_transform(
    pieces: &(impl PieceLookup + ?Sized),
    placed: &[Placement],
    parent: &Placement,
    component: &Piece,
    slot: Option<usize>,
) -> Option<([f32; 3], f32)> {
    let (mut position, yaw) = attachment_transform(pieces, parent, component, slot)?;
    let owner = find_piece(pieces, &parent.tech)?;
    let (_, direction) = ladder_span(pieces, placed, parent, owner, slot)?;
    if direction < 0 {
        position[1] -= CELL_SIZE[1];
    }
    Some((position, yaw))
}
pub fn component_cells(owner: &Piece, component: &Piece, slot: usize) -> Vec<[i32; 3]> {
    match component.occupancy.as_str() {
        "center" => (slot..slot + center_span(component, owner))
            .map(|i| {
                if owner.cell_type == "LargeRoomRotated" {
                    [1, 0, i as i32 + 1]
                } else {
                    [i as i32 + 1, 0, 1]
                }
            })
            .collect(),
        "ladder" => ladder_cells(owner).get(slot).copied().into_iter().collect(),
        "partition" | "partition_door" => owner
            .grid_cells
            .get(slot / 4)
            .copied()
            .into_iter()
            .collect(),
        "wall" | "console" | "bulkhead" => owner
            .walls
            .get(slot)
            .and_then(|w| w.cell)
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

fn is_partition_door(piece: &Piece) -> bool {
    piece.occupancy == "partition_door"
        || piece.key() == "BasePartitionDoor"
        || piece.extra.get("face_type").and_then(|v| v.as_str()) == Some("PartitionDoor")
}

/// Synthetic catalogue mirroring the extractor's authored geometry
/// (cell footprints, wall slots, connection sockets and game
/// `FaceType` tables in `tools/extract_base_planner.py`) for the
/// Floor Plan Test fixture plan. Corridor walls include the solid
/// side/top/bottom slots after the connection caps, each tagged
/// with the face types that shape accepts there, so a reinforcement
/// or planter on a corridor cap is rejected exactly as in game.
/// Shapes are plain rectangles: tests using this fixture prove
/// placement, attachment and join logic, never imported silhouettes.
#[cfg(test)]
pub(crate) fn floor_plan_test_catalogue() -> Vec<Piece> {
    fn connector(position: [f32; 3], normal: [i32; 3], cell: Option<[i32; 3]>) -> Connector {
        Connector {
            position,
            normal,
            kind: "connection".into(),
            cell,
            rotation: match normal {
                [1, 0, 0] => 0.0,
                [0, 0, 1] => 90.0,
                [-1, 0, 0] => 180.0,
                _ => 270.0,
            },
            face_types: Vec::new(),
        }
    }
    fn rectangle(x: [f32; 2], z: [f32; 2]) -> Floorplan {
        Floorplan {
            polygons: vec![FloorplanPolygon {
                exterior: vec![[x[0], z[0]], [x[1], z[0]], [x[1], z[1]], [x[0], z[1]]],
                holes: Vec::new(),
            }],
            ports: Vec::new(),
            y_bounds: [-CELL_SIZE[1] * 0.5, CELL_SIZE[1] * 0.5],
        }
    }
    fn cell_piece(
        tech: &str,
        cell_type: &str,
        dims: [i32; 3],
        walls: Vec<Connector>,
        connectors: Vec<Connector>,
    ) -> Piece {
        Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: "base_cell".into(),
            cell_type: cell_type.into(),
            grid_cells: (0..dims[0])
                .flat_map(|x| (0..dims[1]).flat_map(move |y| (0..dims[2]).map(move |z| [x, y, z])))
                .collect(),
            bounds: [
                -2.5,
                -CELL_SIZE[1] * 0.5,
                -2.5,
                (dims[0] - 1) as f32 * CELL_SIZE[0] + 2.5,
                CELL_SIZE[1] * 0.5,
                (dims[2] - 1) as f32 * CELL_SIZE[2] + 2.5,
            ],
            wall_slots: walls.len(),
            center_slots: match cell_type {
                "Room" => 1,
                "LargeRoom" => 4,
                _ => 0,
            },
            connectors,
            walls,
            floorplan: rectangle(
                [-2.5, (dims[0] - 1) as f32 * CELL_SIZE[0] + 2.5],
                [-2.5, (dims[2] - 1) as f32 * CELL_SIZE[2] + 2.5],
            ),
            ..Default::default()
        }
    }
    // Room-like owners: wall anchors sit on their grid cell, sockets
    // half a cell further out. Only cardinal multipurpose-room walls
    // are sockets; the diagonal walls accept accessories only.
    fn room_piece(
        tech: &str,
        cell_type: &str,
        dims: [i32; 3],
        spec: &[([i32; 3], [i32; 3])],
        cardinal_sockets_only: bool,
        face_types: &[&str],
    ) -> Piece {
        let walls: Vec<Connector> = spec
            .iter()
            .enumerate()
            .map(|(index, (cell, normal))| {
                let mut wall = connector(
                    std::array::from_fn(|axis| cell[axis] as f32 * CELL_SIZE[axis]),
                    *normal,
                    Some(*cell),
                );
                if cardinal_sockets_only && index % 2 == 1 {
                    wall.rotation += 45.0;
                }
                wall.face_types = face_types.iter().map(|face| face.to_string()).collect();
                wall
            })
            .collect();
        let connectors = walls
            .iter()
            .enumerate()
            .filter(|(index, _)| !cardinal_sockets_only || index % 2 == 0)
            .map(|(_, wall)| {
                connector(
                    std::array::from_fn(|axis| {
                        wall.position[axis] + wall.normal[axis] as f32 * CELL_SIZE[axis] * 0.5
                    }),
                    wall.normal,
                    wall.cell,
                )
            })
            .collect();
        cell_piece(tech, cell_type, dims, walls, connectors)
    }
    fn opening_piece(
        tech: &str,
        cell_type: &str,
        normals: &[[i32; 3]],
        face_types: &[&str],
    ) -> Piece {
        let walls: Vec<Connector> = normals
            .iter()
            .map(|normal| {
                let mut wall = connector(
                    std::array::from_fn(|axis| normal[axis] as f32 * CELL_SIZE[axis] * 0.5),
                    *normal,
                    None,
                );
                wall.face_types = face_types.iter().map(|face| face.to_string()).collect();
                wall
            })
            .collect();
        let connectors = walls.clone();
        cell_piece(tech, cell_type, [1, 1, 1], walls, connectors)
    }
    // Corridor walls in extractor order: connection caps first
    // (North/East/South/West subset), then solid side/top/bottom
    // slots. Face types are the game's per-shape corridor inserts:
    // caps take window/hatch/bulkhead, solid sides also take
    // reinforcement/planter, tops take window/hatch and bottoms
    // hatch only. Glass shapes have no solid side/top inserts.
    // Vertical sockets follow `Base.CanConnectToCell`: I/T/X join
    // above and below, glass I below only, L shapes neither.
    fn corridor_piece(tech: &str) -> Piece {
        const CAP: &[&str] = &["Window", "Hatch", "BulkheadClosed", "BulkheadOpened"];
        const SIDE: &[&str] = &["Window", "Reinforcement", "Hatch", "Planter"];
        const TOP: &[&str] = &["Window", "Hatch"];
        const BOTTOM: &[&str] = &["Hatch"];
        type CorridorSpec = (
            &'static [[i32; 3]],
            &'static [([i32; 3], &'static [&'static str])],
            &'static [i32],
        );
        let (caps, solids, vertical): CorridorSpec = match tech {
            "BaseCorridorI" => (
                &[[0, 0, 1], [0, 0, -1]],
                &[
                    ([1, 0, 0], SIDE),
                    ([-1, 0, 0], SIDE),
                    ([0, 1, 0], TOP),
                    ([0, -1, 0], BOTTOM),
                ],
                &[-1, 1],
            ),
            "BaseCorridorGlassI" => (&[[0, 0, 1], [0, 0, -1]], &[([0, -1, 0], BOTTOM)], &[-1]),
            "BaseCorridorL" | "BaseCorridorGlassL" => (&[[0, 0, 1], [1, 0, 0]], &[], &[]),
            "BaseCorridorT" => (
                &[[0, 0, 1], [1, 0, 0], [-1, 0, 0]],
                &[([0, 1, 0], TOP), ([0, -1, 0], BOTTOM), ([0, 0, -1], SIDE)],
                &[-1, 1],
            ),
            _ => (
                &[[0, 0, 1], [1, 0, 0], [0, 0, -1], [-1, 0, 0]],
                &[([0, 1, 0], TOP), ([0, -1, 0], BOTTOM)],
                &[-1, 1],
            ),
        };
        let mut walls: Vec<Connector> = caps
            .iter()
            .map(|normal| {
                let mut wall = connector(
                    std::array::from_fn(|axis| normal[axis] as f32 * CELL_SIZE[axis] * 0.5),
                    *normal,
                    None,
                );
                wall.face_types = CAP.iter().map(|face| face.to_string()).collect();
                wall
            })
            .collect();
        let mut connectors = walls.clone();
        for (normal, face_types) in solids {
            let mut wall = connector(
                std::array::from_fn(|axis| normal[axis] as f32 * CELL_SIZE[axis] * 0.5),
                *normal,
                None,
            );
            wall.kind = "wall".into();
            wall.face_types = face_types.iter().map(|face| face.to_string()).collect();
            walls.push(wall);
        }
        for sign in vertical {
            connectors.push(connector(
                [0.0, *sign as f32 * CELL_SIZE[1] * 0.5, 0.0],
                [0, *sign, 0],
                None,
            ));
        }
        cell_piece(tech, "Corridor", [1, 1, 1], walls, connectors)
    }
    let mut pieces = vec![
        room_piece(
            "BaseRoom",
            "Room",
            [3, 1, 3],
            &[
                ([2, 0, 1], [1, 0, 0]),
                ([2, 0, 0], [0, 0, -1]),
                ([1, 0, 0], [0, 0, -1]),
                ([0, 0, 0], [-1, 0, 0]),
                ([0, 0, 1], [-1, 0, 0]),
                ([0, 0, 2], [0, 0, 1]),
                ([1, 0, 2], [0, 0, 1]),
                ([2, 0, 2], [1, 0, 0]),
            ],
            true,
            &[
                "Window",
                "Hatch",
                "Reinforcement",
                "Planter",
                "FiltrationMachine",
                "BulkheadClosed",
                "BulkheadOpened",
            ],
        ),
        room_piece(
            "BaseLargeRoom",
            "LargeRoom",
            [6, 1, 3],
            &[
                ([1, 0, 0], [0, 0, -1]),
                ([2, 0, 0], [0, 0, -1]),
                ([3, 0, 0], [0, 0, -1]),
                ([4, 0, 0], [0, 0, -1]),
                ([0, 0, 1], [-1, 0, 0]),
                ([5, 0, 1], [1, 0, 0]),
                ([1, 0, 2], [0, 0, 1]),
                ([2, 0, 2], [0, 0, 1]),
                ([3, 0, 2], [0, 0, 1]),
                ([4, 0, 2], [0, 0, 1]),
            ],
            false,
            &[
                "Window",
                "Hatch",
                "Reinforcement",
                "Planter",
                "FiltrationMachine",
                "BulkheadClosed",
                "BulkheadOpened",
            ],
        ),
        room_piece(
            "BaseMoonpool",
            "Moonpool",
            [4, 1, 3],
            &[
                ([1, 0, 0], [0, 0, -1]),
                ([2, 0, 0], [0, 0, -1]),
                ([1, 0, 2], [0, 0, 1]),
                ([2, 0, 2], [0, 0, 1]),
                ([3, 0, 1], [1, 0, 0]),
                ([0, 0, 1], [-1, 0, 0]),
            ],
            false,
            &[
                "Window",
                "Hatch",
                "Reinforcement",
                "Planter",
                "BulkheadClosed",
                "BulkheadOpened",
                "UpgradeConsole",
            ],
        ),
        room_piece(
            "BaseMapRoom",
            "MapRoom",
            [3, 1, 3],
            &[([0, 0, 1], [-1, 0, 0]), ([2, 0, 1], [1, 0, 0])],
            false,
            &["Window", "Hatch"],
        ),
        opening_piece(
            "BaseObservatory",
            "Observatory",
            &[[0, 0, 1], [1, 0, 0], [0, 0, -1], [-1, 0, 0]],
            &["Hatch"],
        ),
        opening_piece("BaseConnector", "Connector", &[[0, 1, 0], [0, -1, 0]], &[]),
        cell_piece(
            "BaseFoundation",
            "Foundation",
            [2, 1, 2],
            Vec::new(),
            Vec::new(),
        ),
    ];
    for tech in [
        "BaseCorridorI",
        "BaseCorridorGlassI",
        "BaseCorridorL",
        "BaseCorridorGlassL",
        "BaseCorridorT",
        "BaseCorridorX",
    ] {
        pieces.push(corridor_piece(tech));
    }
    // Owner lists and face types follow `Base.CanSetFace` /
    // `CanSetModule`: scanner rooms take window/hatch only,
    // observatories hatch only, and corridor reinforcement/planter
    // fit solid sides rather than connection caps (enforced by the
    // corridor wall face types above).
    for (tech, kind, occupancy, allowed_on, face_type) in [
        (
            "BaseHatch",
            "face",
            "wall",
            &[
                "Room",
                "LargeRoom",
                "Moonpool",
                "Corridor",
                "MapRoom",
                "Observatory",
            ][..],
            "Hatch",
        ),
        (
            "BaseWindow",
            "face",
            "wall",
            &["Room", "LargeRoom", "Moonpool", "Corridor", "MapRoom"][..],
            "Window",
        ),
        (
            "BaseReinforcement",
            "face",
            "wall",
            &["Room", "LargeRoom", "Moonpool", "Corridor"][..],
            "Reinforcement",
        ),
        (
            "BasePlanter",
            "module",
            "wall",
            &["Room", "LargeRoom", "Moonpool", "Corridor"][..],
            "Planter",
        ),
        (
            "BaseFiltrationMachine",
            "module",
            "wall",
            &["Room", "LargeRoom"][..],
            "FiltrationMachine",
        ),
        (
            "BaseUpgradeConsole",
            "module",
            "console",
            &["Moonpool"][..],
            "UpgradeConsole",
        ),
        (
            "BaseBulkhead",
            "face",
            "bulkhead",
            &[][..],
            "BulkheadClosed",
        ),
        (
            "BaseLadder",
            "face",
            "ladder",
            &["Room", "LargeRoom", "Corridor"][..],
            "Ladder",
        ),
        (
            "BaseWaterPark",
            "module",
            "center",
            &["Room", "LargeRoom"][..],
            "WaterPark",
        ),
        (
            "BaseBioReactor",
            "module",
            "center",
            &["Room", "LargeRoom"][..],
            "BioReactor",
        ),
        (
            "BaseNuclearReactor",
            "module",
            "center",
            &["Room", "LargeRoom"][..],
            "NuclearReactor",
        ),
        (
            "BaseGlassDome",
            "face",
            "ceiling",
            &["Room"][..],
            "GlassDome",
        ),
        (
            "BaseLargeGlassDome",
            "face",
            "ceiling",
            &["LargeRoom"][..],
            "LargeGlassDome",
        ),
    ] {
        let mut piece = Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: kind.into(),
            occupancy: occupancy.into(),
            allowed_on: allowed_on.iter().map(|owner| owner.to_string()).collect(),
            bounds: [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
            floorplan: rectangle([-1.0, 1.0], [-1.0, 1.0]),
            ..Default::default()
        };
        piece
            .extra
            .insert("face_type".into(), serde_json::json!(face_type));
        pieces.push(piece);
    }
    for tech in ["SolarPanel", "ThermalPlant"] {
        pieces.push(Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: "exterior".into(),
            bounds: [-1.0, -1.0, -1.0, 1.0, 1.0, 1.0],
            floorplan: rectangle([-1.0, 1.0], [-1.0, 1.0]),
            ..Default::default()
        });
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cell_piece(tech: &str, kind: &str, size: [i32; 3]) -> Piece {
        Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: "base_cell".into(),
            cell_type: kind.into(),
            grid_cells: (0..size[0])
                .flat_map(|x| (0..size[1]).flat_map(move |y| (0..size[2]).map(move |z| [x, y, z])))
                .collect(),
            ..Default::default()
        }
    }
    #[test]
    fn normalize_piece_repairs_empty_legacy_fields_but_keeps_imported_values() {
        // Legacy catalog: everything the fallback knows about is empty.
        let mut legacy = Piece {
            tech: "BasePartition".into(),
            ..Default::default()
        };
        normalize_piece(&mut legacy);
        assert_eq!(legacy.kind, "module");
        assert_eq!(legacy.occupancy, "partition");
        assert_eq!(legacy.extra["face_type"], "Partition");
        assert_eq!(legacy.allowed_on, ["LargeRoom", "LargeRoomRotated"]);
        assert_eq!(legacy.extra["rotation_count"], 4);

        // Current import: supplied values are evidence and must survive,
        // even where they differ from the authored fallback.
        let mut imported = Piece {
            tech: "BasePartition".into(),
            kind: "imported_kind".into(),
            occupancy: "imported_occupancy".into(),
            allowed_on: vec!["ImportedRoom".into()],
            ..Default::default()
        };
        imported
            .extra
            .insert("face_type".into(), serde_json::json!("ImportedFace"));
        imported
            .extra
            .insert("rotation_count".into(), serde_json::json!(2));
        normalize_piece(&mut imported);
        assert_eq!(imported.kind, "imported_kind");
        assert_eq!(imported.occupancy, "imported_occupancy");
        assert_eq!(imported.extra["face_type"], "ImportedFace");
        assert_eq!(imported.allowed_on, ["ImportedRoom"]);
        assert_eq!(imported.extra["rotation_count"], 2);

        // Mixed: only the empty fields are repaired.
        let mut water_park = Piece {
            tech: "BaseWaterPark".into(),
            kind: "imported_kind".into(),
            ..Default::default()
        };
        normalize_piece(&mut water_park);
        assert_eq!(water_park.kind, "imported_kind");
        assert_eq!(water_park.occupancy, "center");
        assert_eq!(
            water_park.allowed_on,
            ["Room", "LargeRoom", "LargeRoomRotated"]
        );
    }
    #[test]
    fn catalogue_preparation_sanitises_and_protects_floorplan() {
        let catalogue = serde_json::json!({
            "schema_version": 1,
            "floorplan_version": FLOORPLAN_VERSION,
            "pieces": [{
                "tech": "BaseLargeRoom",
                "name": "Large room",
                "builder_group": "BasePieces",
                "kind": "base_cell",
                "bounds": [0, -1, 0, 10, 1, 10],
                "floorplan": {
                    "polygons": [
                        {
                            "exterior": [[0,0],[10,0],[10,0],[10,10],[5,10],[0,10]],
                            "holes": [
                                [[1,1],[1.1,1],[1.1,1.1],[1,1.1]],
                                [[4,4],[6,4],[6,6],[4,6]]
                            ]
                        },
                        {"exterior": [[0,11],[4,11],[4,11.05],[0,11.05]], "holes": []}
                    ],
                    "ports": [],
                    "y_bounds": [-1, 1]
                }
            }],
            "recipes": []
        });
        let placement = serde_json::json!({
            "pieces": [{
                "tech": "BaseLargeRoom",
                "floorplan": {"polygons": [], "ports": [], "y_bounds": [0, 0]},
                "integrity": 42
            }],
            "rules": {"energy": {}}
        });
        let prepared = prepare_catalogue_documents(&catalogue, Some(&placement)).unwrap();
        assert_eq!(prepared.floorplan_version, FLOORPLAN_VERSION);
        let piece = find_piece(&prepared.pieces, "BaseLargeRoom").unwrap();
        assert_eq!(piece.floorplan.polygons.len(), 1);
        assert_eq!(piece.floorplan.polygons[0].holes.len(), 1);
        assert!(!piece.floorplan.polygons[0].exterior.contains(&[5.0, 10.0]));
        assert_eq!(piece.integrity, 42.0);
    }
    #[test]
    fn cell_validation_rejects_rounded_occupancy_that_does_not_match_render_geometry() {
        let piece = cell_piece("BaseLargeRoom", "LargeRoom", [6, 1, 3]);
        let pieces = vec![piece.clone()];
        for position in [[0., 5., 0.], [1., 0., 0.], [0., 0., 2.5]] {
            assert!(
                validate(
                    &piece,
                    &pieces,
                    &[],
                    &Candidate {
                        position,
                        ..Default::default()
                    }
                )
                .unwrap_err()
                .contains("grid")
            );
        }
        assert!(
            validate(
                &piece,
                &pieces,
                &[],
                &Candidate {
                    position: [0., 3.5, 0.],
                    ..Default::default()
                }
            )
            .is_ok()
        );
    }
    fn room() -> Piece {
        let mut r = cell_piece("BaseRoom", "Room", [3, 1, 3]);
        r.wall_slots = 8;
        let definitions = [
            ([2, 0, 1], [1, 0, 0]),
            ([2, 0, 0], [0, 0, -1]),
            ([1, 0, 0], [0, 0, -1]),
            ([0, 0, 0], [-1, 0, 0]),
            ([0, 0, 1], [-1, 0, 0]),
            ([0, 0, 2], [0, 0, 1]),
            ([1, 0, 2], [0, 0, 1]),
            ([2, 0, 2], [1, 0, 0]),
        ];
        for (cell, normal) in definitions {
            r.walls.push(Connector {
                cell: Some(cell),
                position: std::array::from_fn(|i| cell[i] as f32 * CELL_SIZE[i]),
                normal,
                kind: "wall".into(),
                ..Default::default()
            });
        }
        for slot in [0, 2, 4, 6] {
            let wall = &r.walls[slot];
            r.connectors.push(Connector {
                cell: wall.cell,
                position: std::array::from_fn(|i| {
                    wall.position[i] + wall.normal[i] as f32 * CELL_SIZE[i] * 0.5
                }),
                normal: wall.normal,
                kind: "connection".into(),
                ..Default::default()
            });
        }
        r
    }
    fn corridor() -> Piece {
        let mut c = cell_piece("BaseCorridor", "Corridor", [1, 1, 1]);
        for normal in [[1, 0, 0], [-1, 0, 0], [0, 1, 0], [0, -1, 0]] {
            c.connectors.push(Connector {
                position: std::array::from_fn(|i| normal[i] as f32 * CELL_SIZE[i] * 0.5),
                normal,
                kind: "connection".into(),
                cell: Some([0; 3]),
                ..Default::default()
            });
        }
        c
    }
    fn component(tech: &str, occupancy: &str) -> Piece {
        Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: "interior".into(),
            occupancy: occupancy.into(),
            ..Default::default()
        }
    }
    fn at(id: u64, tech: &str, position: [f32; 3]) -> Placement {
        Placement {
            id,
            tech: tech.into(),
            position,
            ..Default::default()
        }
    }
    fn attached(id: u64, tech: &str, slot: usize) -> Attachment {
        Attachment {
            id,
            parent_id: 1,
            tech: tech.into(),
            wall_slot: Some(slot),
            ..Default::default()
        }
    }
    #[test]
    fn deconstruction_blockers_follow_removal_set() {
        let mut foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        foundation.cell_type = "Foundation".into();
        let pieces = vec![
            room(),
            foundation,
            component("BaseHatch", "wall"),
            component("BaseBulkhead", "wall"),
        ];
        let placed = vec![
            at(1, "BaseRoom", [0.; 3]),
            at(2, "BaseRoom", [15., 0., 0.]),
            at(3, "BaseFoundation", [0., -3.5, 0.]),
        ];
        let hatch = attached(10, "BaseHatch", 0);
        // Attached hatch blocks its room, unless removed with it.
        assert!(
            deconstruction_blocker(&pieces, &placed, std::slice::from_ref(&hatch), &[1].into())
                .is_some_and(|blocker| blocker.contains("BaseHatch"))
        );
        assert!(deconstruction_blocker(&pieces, &placed, &[hatch], &[1, 10].into()).is_none());
        // Bulkhead on room 1 east wall (slot 0, front cell x=3)
        // blocks removing the room on the other side.
        let bulkhead = attached(11, "BaseBulkhead", 0);
        assert!(
            deconstruction_blocker(&pieces, &placed, &[bulkhead], &[2].into())
                .is_some_and(|blocker| blocker.contains("BaseBulkhead"))
        );
        // Foundation under room 1 blocks until the room goes too.
        assert!(
            deconstruction_blocker(&pieces, &placed, &[], &[3].into())
                .is_some_and(|blocker| blocker.contains("above this foundation"))
        );
        assert!(deconstruction_blocker(&pieces, &placed, &[], &[1, 3].into()).is_none());
    }
    #[test]
    fn removal_cascade_expands_blockers_recursively() {
        let mut foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        foundation.cell_type = "Foundation".into();
        let pieces = vec![
            room(),
            foundation,
            component("BaseHatch", "wall"),
            component("BaseWindow", "wall"),
            component("BaseBulkhead", "wall"),
            component("BaseLadder", "ladder"),
        ];
        let placed = vec![
            at(1, "BaseRoom", [0.; 3]),
            at(2, "BaseRoom", [15., 0., 0.]),
            at(3, "BaseFoundation", [0., -3.5, 0.]),
            at(4, "BaseRoom", [0., 3.5, 0.]),
        ];
        let attachments = vec![
            attached(10, "BaseHatch", 0),
            attached(11, "BaseBulkhead", 0),
            attached(12, "BaseLadder", 0),
            Attachment {
                id: 13,
                parent_id: 2,
                tech: "BaseWindow".into(),
                wall_slot: Some(2),
                ..Default::default()
            },
        ];
        // Removing the far room cascades its window and the
        // bulkhead joining it; the bulkhead's own room stays.
        assert_eq!(
            removal_cascade(&pieces, &placed, &attachments, &[2].into()),
            [2, 11, 13].into()
        );
        // Removing the upper room cascades the ladder spanning
        // into it; the lower room stays.
        assert_eq!(
            removal_cascade(&pieces, &placed, &attachments, &[4].into()),
            [4, 12].into()
        );
        // Removing the foundation recurses through the room above
        // to everything fitted to or joining that room, while the
        // neighbouring and stacked rooms stay.
        assert_eq!(
            removal_cascade(&pieces, &placed, &attachments, &[3].into()),
            [1, 3, 10, 11, 12].into()
        );
        // Every cascade is a legal ordered removal set.
        for start in [2, 3, 4] {
            let expanded = removal_cascade(&pieces, &placed, &attachments, &[start].into());
            assert!(deconstruction_blocker(&pieces, &placed, &attachments, &expanded).is_none());
        }
    }
    #[test]
    fn corridor_face_types_gate_side_top_and_bottom() {
        let mut corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        let wall = |normal: [i32; 3], kind: &str, faces: &[&str]| Connector {
            position: [0.; 3],
            normal,
            kind: kind.into(),
            face_types: faces.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        };
        corridor.walls = vec![
            wall(
                [0, 0, 1],
                "connection",
                &["Window", "Hatch", "BulkheadClosed"],
            ),
            wall(
                [1, 0, 0],
                "wall",
                &["Window", "Hatch", "Reinforcement", "Planter"],
            ),
            wall([0, 1, 0], "wall", &["Window", "Hatch"]),
            wall([0, -1, 0], "wall", &["Hatch"]),
        ];
        corridor.wall_slots = corridor.walls.len();
        let mut window = component("BaseWindow", "wall");
        window
            .extra
            .insert("face_type".into(), serde_json::json!("Window"));
        window.allowed_on = vec!["Corridor".into()];
        let mut hatch = component("BaseHatch", "wall");
        hatch
            .extra
            .insert("face_type".into(), serde_json::json!("Hatch"));
        hatch.allowed_on = vec!["Corridor".into()];
        let pieces = vec![corridor, window.clone(), hatch.clone()];
        let placed = vec![at(1, "BaseCorridorI", [0.; 3])];
        // Side and top windows/hatches are game-legal; bottom window is not.
        assert!(interior_allowed(&pieces, &placed, &[], 1, &window, Some(1)).is_ok());
        assert!(interior_allowed(&pieces, &placed, &[], 1, &window, Some(2)).is_ok());
        assert!(interior_allowed(&pieces, &placed, &[], 1, &window, Some(3)).is_err());
        assert!(interior_allowed(&pieces, &placed, &[], 1, &hatch, Some(3)).is_ok());
        assert_eq!(attachment_variant_key(&pieces[0], Some(1)), "CorridorSide");
        assert_eq!(attachment_variant_key(&pieces[0], Some(2)), "CorridorTop");
        assert_eq!(attachment_variant_key(&pieces[0], Some(0)), "Corridor");
    }
    #[test]
    fn slot_anchors_are_face_centres_not_cell_centre() {
        // Mouse targeting picks the nearest slot anchor; corridor face
        // pieces render from the cell centre, so anchors must be the
        // distinct face centres or every side/top/bottom ties.
        let mut corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        corridor.walls = vec![
            Connector {
                position: [2.5, 0., 0.],
                normal: [1, 0, 0],
                kind: "wall".into(),
                ..Default::default()
            },
            Connector {
                position: [-2.5, 0., 0.],
                normal: [-1, 0, 0],
                kind: "wall".into(),
                ..Default::default()
            },
            Connector {
                position: [0., 1.75, 0.],
                normal: [0, 1, 0],
                kind: "wall".into(),
                ..Default::default()
            },
            Connector {
                position: [0., -1.75, 0.],
                normal: [0, -1, 0],
                kind: "wall".into(),
                ..Default::default()
            },
        ];
        let hatch = component("BaseHatch", "wall");
        let pieces = vec![corridor, hatch.clone()];
        let placed = at(1, "BaseCorridorI", [10., 0., 0.]);
        let anchors: Vec<_> = (0..4)
            .map(|slot| slot_anchor(&pieces, &placed, &hatch, slot).unwrap())
            .collect();
        assert_eq!(anchors[0], [12.5, 0., 0.]);
        assert_eq!(anchors[1], [7.5, 0., 0.]);
        assert_eq!(anchors[2], [10., 1.75, 0.]);
        assert_eq!(anchors[3], [10., -1.75, 0.]);
    }
    #[test]
    fn corridor_face_inserts_anchor_at_cell_centre_with_authored_yaw() {
        // Authored inserts spawn at the cell centre with geometry
        // already offset to the face (East yaw 0, West 180, top and
        // bottom 0); boundary anchoring floated/hung them.
        let mut corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        let wall = |normal: [i32; 3], kind: &str| Connector {
            position: std::array::from_fn(|i| normal[i] as f32 * CELL_SIZE[i] * 0.5),
            normal,
            kind: kind.into(),
            ..Default::default()
        };
        corridor.walls = vec![
            wall([0, 0, 1], "connection"),
            wall([1, 0, 0], "wall"),
            wall([-1, 0, 0], "wall"),
            wall([0, 1, 0], "wall"),
            wall([0, -1, 0], "wall"),
        ];
        corridor.wall_slots = corridor.walls.len();
        let window = component("BaseWindow", "wall");
        let pieces = vec![corridor, window.clone()];
        for yaw in 0..4u8 {
            let mut parent = at(1, "BaseCorridorI", [10., 0., 20.]);
            parent.yaw = yaw;
            let base = yaw as f32 * 90.0;
            for (slot, expected_yaw) in [(1, base), (2, base + 180.0), (3, base), (4, base)] {
                let (position, angle) =
                    attachment_transform(&pieces, &parent, &window, Some(slot)).unwrap();
                assert_eq!(position, [10., 0., 20.], "slot {slot} yaw {yaw}");
                assert_eq!(
                    angle.rem_euclid(360.0),
                    expected_yaw.rem_euclid(360.0),
                    "slot {slot} yaw {yaw}"
                );
            }
            // End-cap connection faces keep boundary anchoring.
            let (position, angle) =
                attachment_transform(&pieces, &parent, &window, Some(0)).unwrap();
            assert_ne!(position, [10., 0., 20.]);
            assert_eq!(angle.rem_euclid(360.0), base.rem_euclid(360.0));
        }
        // T/X top and bottom inserts are their own authored pieces.
        for (tech, top, bottom) in [
            ("BaseCorridorT", "CorridorTTop", "CorridorTBottom"),
            ("BaseCorridorX", "CorridorXTop", "CorridorXBottom"),
        ] {
            let mut shape = pieces[0].clone();
            shape.tech = tech.into();
            assert_eq!(attachment_variant_key(&shape, Some(3)), top);
            assert_eq!(attachment_variant_key(&shape, Some(4)), bottom);
        }
    }
    #[test]
    fn ladder_anchor_uses_authored_face_offset_and_rotation() {
        let pieces = vec![room(), corridor(), component("BaseLadder", "ladder")];
        let ladder = &pieces[2];
        let parent = at(1, "BaseRoom", [0.; 3]);
        // Ladder slots are the room cross in x-major order:
        // (0,1), (1,0), (1,1), (1,2), (2,1). Perimeter cells pull
        // the ladder 1.577 m toward the centre and face it inward;
        // the centre cell sits on its cell centre.
        let expected = [
            ([1.577, 0., 5.], 90.),
            ([5., 0., 1.577], 0.),
            ([5., 0., 5.], 0.),
            ([5., 0., 8.423], 180.),
            ([8.423, 0., 5.], 270.),
        ];
        for (slot, (position, yaw)) in expected.into_iter().enumerate() {
            let (actual, actual_yaw) =
                attachment_transform(&pieces, &parent, ladder, Some(slot)).unwrap();
            for i in 0..3 {
                assert!(
                    (actual[i] - position[i]).abs() < 0.001,
                    "slot {slot} axis {i}: {actual:?} != {position:?}"
                );
            }
            assert_eq!(actual_yaw, yaw, "slot {slot}");
        }
        // Corridor ladder pieces spawn with identity rotation in the
        // game, whatever the corridor's own yaw.
        let mut corridor_parent = at(2, "BaseCorridor", [0.; 3]);
        corridor_parent.yaw = 1;
        let (_, yaw) = attachment_transform(&pieces, &corridor_parent, ladder, Some(0)).unwrap();
        assert_eq!(yaw, 0.);
        // The combined Top+Bottom mesh anchors at the lower room. An
        // attachment on the upper room shifts down one layer; one on
        // the lower room (as imported saved bases produce) does not.
        let lower = at(1, "BaseRoom", [0.; 3]);
        let upper = at(2, "BaseRoom", [0., CELL_SIZE[1], 0.]);
        let placed = vec![lower.clone(), upper.clone()];
        let (position, _) =
            ladder_render_transform(&pieces, &placed, &lower, ladder, Some(2)).unwrap();
        assert_eq!(position[1], 0.);
        let (position, _) =
            ladder_render_transform(&pieces, &placed, &upper, ladder, Some(2)).unwrap();
        assert_eq!(position[1], 0.);
    }
    #[test]
    fn ladder_cover_opens_only_the_spanned_boundary() {
        // Room ladder slot 2 is the centre cell; its covers are the
        // centre floor/ceiling squares.
        let pieces = vec![room(), component("BaseLadder", "ladder")];
        let ladder_on = |parent_id: u64| Attachment {
            id: 10,
            parent_id,
            tech: "BaseLadder".into(),
            wall_slot: Some(2),
            ..Default::default()
        };
        let cover = |placed: &[Placement], attachments: &[Attachment], id: u64, top: bool| {
            cover_is_open(&pieces, placed, attachments, id, [1, 0, 1], top)
        };
        // Middle of a three-stack: the span goes up (as the render
        // anchor does), so only the middle ceiling and top floor
        // open. The middle floor and bottom ceiling stay closed
        // even though a room sits below.
        let placed = vec![
            at(1, "BaseRoom", [0.; 3]),
            at(2, "BaseRoom", [0., CELL_SIZE[1], 0.]),
            at(3, "BaseRoom", [0., 2. * CELL_SIZE[1], 0.]),
        ];
        let attachments = vec![ladder_on(2)];
        assert!(cover(&placed, &attachments, 2, true));
        assert!(!cover(&placed, &attachments, 2, false));
        assert!(cover(&placed, &attachments, 3, false));
        assert!(!cover(&placed, &attachments, 3, true));
        assert!(!cover(&placed, &attachments, 1, true));
        assert!(!cover(&placed, &attachments, 1, false));
        // Attached to the top room instead: the span goes down, so
        // only the top floor and bottom ceiling open.
        let placed = vec![
            at(1, "BaseRoom", [0.; 3]),
            at(2, "BaseRoom", [0., CELL_SIZE[1], 0.]),
        ];
        let attachments = vec![ladder_on(2)];
        assert!(cover(&placed, &attachments, 2, false));
        assert!(!cover(&placed, &attachments, 2, true));
        assert!(cover(&placed, &attachments, 1, true));
        assert!(!cover(&placed, &attachments, 1, false));
    }
    #[test]
    fn ladder_cover_corridor_connector_span() {
        // Corridor ladder under a connector shaft, with a room
        // below the corridor and a corridor above the connector.
        // The span goes up through the connector: corridor ceiling,
        // connector floor and far corridor floor open; the corridor
        // floor, room ceiling below, connector ceiling and far
        // corridor ceiling stay closed.
        let pieces = vec![
            room(),
            corridor(),
            cell_piece("BaseConnector", "Connector", [1, 1, 1]),
            component("BaseLadder", "ladder"),
        ];
        let placed = vec![
            at(1, "BaseRoom", [0.; 3]),
            at(2, "BaseCorridor", [5., CELL_SIZE[1], 5.]),
            at(3, "BaseConnector", [5., 2. * CELL_SIZE[1], 5.]),
            at(4, "BaseCorridor", [5., 3. * CELL_SIZE[1], 5.]),
        ];
        let attachments = vec![Attachment {
            id: 10,
            parent_id: 2,
            tech: "BaseLadder".into(),
            wall_slot: Some(0),
            ..Default::default()
        }];
        let cover = |id: u64, cell: [i32; 3], top: bool| {
            cover_is_open(&pieces, &placed, &attachments, id, cell, top)
        };
        assert!(cover(2, [0, 0, 0], true));
        assert!(!cover(2, [0, 0, 0], false));
        assert!(!cover(1, [1, 0, 1], true));
        assert!(cover(3, [0, 0, 0], false));
        assert!(!cover(3, [0, 0, 0], true));
        assert!(cover(4, [0, 0, 0], false));
        assert!(!cover(4, [0, 0, 0], true));
    }
    #[test]
    fn socket_buckets_handle_extreme_finite_authored_offsets() {
        let mut a = cell_piece("OffsetA", "Corridor", [1, 1, 1]);
        a.connectors = vec![Connector {
            position: [1e30, 0., 0.],
            normal: [1, 0, 0],
            kind: "connection".into(),
            ..Default::default()
        }];
        let mut b = a.clone();
        b.tech = "OffsetB".into();
        b.connectors[0].normal = [-1, 0, 0];
        assert_eq!(
            connected_pairs(
                &[a, b],
                &[at(1, "OffsetA", [0.; 3]), at(2, "OffsetB", [0.; 3])]
            ),
            vec![(1, 2)]
        );
    }
    #[test]
    fn indexed_catalog_preserves_alias_precedence() {
        let catalog = PieceCatalog::from(vec![
            Piece {
                id: "alias".into(),
                tech: "first".into(),
                order: 1,
                ..Default::default()
            },
            Piece {
                id: "second".into(),
                tech: "alias".into(),
                order: 2,
                ..Default::default()
            },
        ]);
        for key in ["first", "alias", "second", "missing"] {
            assert_eq!(
                find_piece(&catalog, key).map(|p| &p.id),
                find_piece(&*catalog, key).map(|p| &p.id)
            );
        }
    }
    #[test]
    fn connectivity_matches_reference_and_scales() {
        fn components(placed: &[Placement], edges: Vec<(u64, u64)>) -> BTreeSet<Vec<u64>> {
            let mut graph = BTreeMap::<u64, Vec<u64>>::new();
            for (a, b) in edges {
                graph.entry(a).or_default().push(b);
                graph.entry(b).or_default().push(a);
            }
            let mut unseen: BTreeSet<_> = placed.iter().map(|p| p.id).collect();
            let mut out = BTreeSet::new();
            while let Some(&first) = unseen.first() {
                let mut todo = vec![first];
                let mut group = vec![];
                while let Some(id) = todo.pop() {
                    if unseen.remove(&id) {
                        group.push(id);
                        if let Some(next) = graph.get(&id) {
                            todo.extend(next);
                        }
                    }
                }
                group.sort_unstable();
                out.insert(group);
            }
            out
        }
        let pieces = vec![
            room(),
            cell_piece("BaseFoundation", "Foundation", [2, 1, 2]),
            corridor(),
        ];
        // Cover rotations, touching/overlapping cells, mixed membership and legacy sockets.
        for seed in 0..12_u64 {
            let placed: Vec<_> = (0..80)
                .map(|i| {
                    let mut p = at(
                        i + 1,
                        &pieces[(i as usize + seed as usize) % pieces.len()].tech,
                        [
                            ((i * 7 + seed) % 13) as f32 * 5.,
                            ((i + seed) % 3) as f32 * 3.5,
                            ((i * 3 + seed) % 11) as f32 * 5.,
                        ],
                    );
                    p.yaw = (i % 4) as u8;
                    p.base_id = if i % 3 == 0 { 0 } else { i % 4 + 100 };
                    p
                })
                .collect();
            assert_eq!(
                components(&placed, connected_pairs(&pieces, &placed)),
                components(&placed, connected_pairs_reference(&pieces, &placed))
            );
        }
        let catalog = PieceCatalog::from(pieces);
        let placed: Vec<_> = (0..1500)
            .map(|i| {
                let mut p = at(i + 1, "BaseRoom", [i as f32 * 20., 0., 0.]);
                p.base_id = 1;
                p
            })
            .collect();
        let start = std::time::Instant::now();
        let old = connected_pairs_reference(&catalog, &placed);
        let old_ms = start.elapsed().as_secs_f64() * 1000.;
        let start = std::time::Instant::now();
        let new = connected_pairs(&catalog, &placed);
        let new_ms = start.elapsed().as_secs_f64() * 1000.;
        assert_eq!(new.len(), placed.len() - 1);
        assert_eq!(components(&placed, new), components(&placed, old));
        println!("connectivity 1500 cells: reference {old_ms:.3} ms, indexed {new_ms:.3} ms");
    }
    #[test]
    fn game_grid_rounding_and_rotated_footprint_match() {
        let r = room();
        let c = snap(&r, &[], &[], [2.5, 1.75, -2.5], 0);
        assert_eq!(c.position, [0.0; 3]);
        let c = snap(&r, &[], &[], [7.5, 5.25, -7.5], 0);
        assert_eq!(c.position, [10.0, 7.0, -10.0]);
        let p = Placement {
            yaw: 1,
            ..at(1, "BaseRoom", [0.0; 3])
        };
        let cells = occupied_cells(&r, &p);
        assert!(cells.contains(&[2, 0, -2]));
        assert_eq!(cells.len(), 9);
        assert_eq!(world([10.0, 3.5, 5.0], &p), [5.0, 3.5, -10.0]);
    }
    #[test]
    fn cell_overlap_is_rejected_but_separate_bases_are_valid() {
        let r = room();
        let pieces = vec![r.clone()];
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        assert!(
            validate(
                &r,
                &pieces,
                &placed,
                &Candidate {
                    position: [5.0, 0.0, 5.0],
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            validate(
                &r,
                &pieces,
                &placed,
                &Candidate {
                    position: [30.0, 0.0, 30.0],
                    ..Default::default()
                }
            )
            .is_ok()
        );
    }
    #[test]
    fn eight_walls_lose_slots_to_connection_hatch_and_planter() {
        let r = room();
        let planter = component("BasePlanter", "wall");
        let hatch = component("BaseHatch", "wall");
        let pieces = vec![r.clone(), corridor(), planter.clone(), hatch];
        let placed = vec![
            at(1, "BaseRoom", [0.0; 3]),
            at(2, "BaseCorridor", [15.0, 0.0, 5.0]),
        ];
        assert_eq!(wall_count(&r), 8);
        assert_eq!(blocked_walls(&pieces, &placed, 1), BTreeSet::from([0]));
        let attachments = vec![attached(1, "BaseHatch", 1), attached(2, "BasePlanter", 2)];
        let available = (0..8)
            .filter(|s| {
                interior_allowed(&pieces, &placed, &attachments, 1, &planter, Some(*s)).is_ok()
            })
            .count();
        assert_eq!(available, 5);
    }
    #[test]
    fn room_reactor_and_large_room_module_footprints_are_distinct() {
        let r = room();
        let large = cell_piece("BaseLargeRoom", "LargeRoom", [6, 1, 3]);
        let reactor = component("BaseBioReactor", "center");
        let water = component("BaseWaterPark", "center");
        let pieces = vec![r, large, reactor.clone(), water.clone()];
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        let attachments = vec![attached(1, "BaseBioReactor", 0)];
        assert!(interior_allowed(&pieces, &placed, &attachments, 1, &reactor, Some(0)).is_err());
        let placed = vec![at(1, "BaseLargeRoom", [0.0; 3])];
        for slot in 0..4 {
            assert!(interior_allowed(&pieces, &placed, &[], 1, &reactor, Some(slot)).is_ok());
        }
        let attachments = vec![attached(1, "BaseWaterPark", 0)];
        assert!(interior_allowed(&pieces, &placed, &attachments, 1, &reactor, Some(1)).is_err());
        assert!(interior_allowed(&pieces, &placed, &attachments, 1, &reactor, Some(2)).is_ok());
        assert!(interior_allowed(&pieces, &placed, &[], 1, &water, Some(3)).is_err());
    }
    #[test]
    fn reinforcement_blocks_new_connection_until_removed() {
        let c = corridor();
        let reinforcement = component("BaseReinforcement", "wall");
        let pieces = vec![room(), c.clone(), reinforcement];
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        let candidate = Candidate {
            position: [15.0, 0.0, 5.0],
            ..Default::default()
        };
        assert!(validate(&c, &pieces, &placed, &candidate).is_ok());
        assert!(
            validate_with_attachments(
                &c,
                &pieces,
                &placed,
                &[attached(1, "BaseReinforcement", 0)],
                &candidate
            )
            .is_err()
        );
    }
    #[test]
    fn free_furniture_does_not_consume_structural_wall_slots() {
        let radio = component("Radio", "free");
        let planter = component("BasePlanter", "wall");
        let pieces = vec![room(), radio.clone(), planter.clone()];
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        let mut attachments = Vec::new();
        for n in 0..100 {
            assert!(interior_allowed(&pieces, &placed, &attachments, 1, &radio, Some(0)).is_ok());
            attachments.push(attached(n, "Radio", 0));
        }
        assert!(interior_allowed(&pieces, &placed, &attachments, 1, &planter, Some(0)).is_ok());
    }
    #[test]
    fn moonpool_lower_clearance_and_foundation_below_are_checked() {
        let pool = cell_piece("BaseMoonpool", "Moonpool", [4, 1, 3]);
        let foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        let pieces = vec![room(), pool.clone(), foundation.clone()];
        let placed = vec![at(1, "BaseRoom", [0.0, -7.0, 0.0])];
        let candidate = Candidate::default();
        assert!(validate(&pool, &pieces, &placed, &candidate).is_err());
        assert!(validate(&foundation, &pieces, &placed, &candidate).is_err());
        assert!(validate(&foundation, &pieces, &[], &candidate).is_ok());
    }
    #[test]
    fn bulkhead_requires_two_connected_sides_and_owner_restrictions_apply() {
        let bulk = component("BaseBulkhead", "bulkhead");
        let mut reactor = component("BaseBioReactor", "center");
        reactor.allowed_on = vec!["Room".into()];
        let pieces = vec![
            room(),
            corridor(),
            bulk.clone(),
            reactor.clone(),
            cell_piece("BaseFoundation", "Foundation", [2, 1, 2]),
        ];
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        assert!(interior_allowed(&pieces, &placed, &[], 1, &bulk, Some(0)).is_err());
        let placed = vec![
            at(1, "BaseRoom", [0.0; 3]),
            at(2, "BaseCorridor", [15.0, 0.0, 5.0]),
        ];
        assert!(interior_allowed(&pieces, &placed, &[], 1, &bulk, Some(0)).is_ok());
        assert!(
            interior_allowed(
                &pieces,
                &[at(1, "BaseFoundation", [0.0; 3])],
                &[],
                1,
                &reactor,
                Some(0)
            )
            .is_err()
        );
    }
    #[test]
    fn foundations_and_stacked_rooms_share_legacy_base_networks() {
        let foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        let pieces = vec![foundation, room()];
        let placed = vec![
            at(1, "BaseFoundation", [0.0; 3]),
            at(2, "BaseFoundation", [10.0, 0.0, 0.0]),
            at(3, "BaseRoom", [0.0, 3.5, 0.0]),
            at(4, "BaseRoom", [0.0, 7.0, 0.0]),
            at(5, "BaseFoundation", [100.0, 0.0, 0.0]),
        ];
        let edges = connected_pairs(&pieces, &placed);
        assert!(edges.contains(&(1, 2)));
        assert!(edges.contains(&(1, 3)));
        assert!(edges.contains(&(3, 4)));
        assert!(!edges.iter().any(|(a, b)| *a == 5 || *b == 5));
    }
    #[test]
    fn explicit_base_membership_is_not_replaced_by_port_connectivity() {
        let pieces = vec![cell_piece("BaseFoundation", "Foundation", [2, 1, 2])];
        let mut a = at(1, "BaseFoundation", [0.0; 3]);
        a.base_id = 77;
        let mut b = at(2, "BaseFoundation", [100.0, 0.0, 0.0]);
        b.base_id = 77;
        let mut c = at(3, "BaseFoundation", [10.0, 0.0, 0.0]);
        c.base_id = 88;
        assert_eq!(connected_pairs(&pieces, &[a, b, c]), vec![(1, 2)]);
    }
    #[test]
    fn nearby_ghost_retains_target_base_membership_and_valid_rotation_count() {
        let foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        let pool = cell_piece("BaseMoonpool", "Moonpool", [4, 1, 3]);
        let pieces = vec![foundation.clone(), pool.clone(), room(), corridor()];
        let mut existing = at(1, "BaseFoundation", [0.0; 3]);
        existing.base_id = 77;
        let near = snap(
            &foundation,
            &pieces,
            &[existing.clone()],
            [10.0, 0.0, 0.0],
            3,
        );
        assert_eq!(near.base_id, Some(77));
        assert_eq!(near.yaw, 0);
        let far = snap(&foundation, &pieces, &[existing], [100.0, 0.0, 0.0], 0);
        assert_eq!(far.base_id, None);
        assert_eq!(rotation_count(&foundation), 1);
        assert_eq!(rotation_count(&room()), 1);
        assert_eq!(rotation_count(&pool), 2);
        assert_eq!(rotation_count(&corridor()), 4);
    }
    #[test]
    fn exterior_components_and_nonhabitable_parents_do_not_use_interior_slots() {
        let radio = component("Radio", "free");
        let mut solar = component("SolarPanel", "");
        solar.kind = "exterior".into();
        let pieces = vec![
            radio.clone(),
            solar.clone(),
            room(),
            cell_piece("BaseFoundation", "Foundation", [2, 1, 2]),
        ];
        assert!(
            interior_allowed(
                &pieces,
                &[at(1, "BaseFoundation", [0.0; 3])],
                &[],
                1,
                &radio,
                None
            )
            .is_err()
        );
        assert!(
            interior_allowed(
                &pieces,
                &[at(1, "BaseRoom", [0.0; 3])],
                &[],
                1,
                &solar,
                None
            )
            .is_err()
        );
    }
    #[test]
    fn large_room_partitions_and_doors_are_placeable() {
        let large = cell_piece("BaseLargeRoom", "LargeRoom", [6, 1, 3]);
        let partition = component("BasePartition", "partition");
        let door = component("BasePartitionDoor", "partition_door");
        let reactor = component("BaseBioReactor", "center");
        let pieces = vec![
            large.clone(),
            partition.clone(),
            door.clone(),
            reactor.clone(),
        ];
        let placed = vec![at(1, "BaseLargeRoom", [0.0; 3])];
        let cell = large
            .grid_cells
            .iter()
            .position(|c| *c == [1, 0, 1])
            .unwrap();
        let north = cell * 4;
        let south = north + 1;
        let doorway = north + 2;
        assert_eq!(slot_count(&large, &partition), 72);
        assert!(interior_allowed(&pieces, &placed, &[], 1, &partition, Some(north)).is_ok());
        let one = vec![attached(1, "BasePartition", north)];
        // A door needs two opposite partition halves first.
        assert!(interior_allowed(&pieces, &placed, &one, 1, &door, Some(doorway)).is_err());
        let mut both = vec![
            attached(1, "BasePartition", north),
            attached(2, "BasePartition", south),
        ];
        assert!(interior_allowed(&pieces, &placed, &both, 1, &door, Some(doorway)).is_ok());
        assert!(interior_allowed(&pieces, &placed, &both, 1, &reactor, Some(0)).is_err());
        both.push(attached(3, "BasePartitionDoor", doorway));
        assert!(interior_allowed(&pieces, &placed, &both, 1, &door, Some(doorway)).is_err());
        assert!(interior_allowed(&pieces, &placed, &both, 1, &partition, Some(north + 3)).is_err());
    }
    #[test]
    fn scanner_room_and_corridor_vertical_clearance_both_orders() {
        let map = cell_piece("BaseMapRoom", "MapRoom", [3, 1, 3]);
        let corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        let foundation = cell_piece("BaseFoundation", "Foundation", [2, 1, 2]);
        let pieces = vec![room(), map.clone(), corridor.clone(), foundation.clone()];
        let above = Candidate {
            position: [0.0, CELL_SIZE[1], 0.0],
            ..Default::default()
        };
        // Scanner room needs empty cells above and below its footprint.
        assert!(validate(&map, &pieces, &[at(1, "BaseRoom", [0.0; 3])], &above).is_err());
        assert!(validate(&room(), &pieces, &[at(1, "BaseMapRoom", [0.0; 3])], &above).is_err());
        assert!(validate(&map, &pieces, &[at(1, "BaseFoundation", [0.0; 3])], &above).is_err());
        // Corridor directly above or below a room, either order.
        assert!(validate(&corridor, &pieces, &[at(1, "BaseRoom", [0.0; 3])], &above).is_err());
        assert!(
            validate(
                &corridor,
                &pieces,
                &[at(1, "BaseRoom", [0.0, CELL_SIZE[1], 0.0])],
                &Candidate::default()
            )
            .is_err()
        );
        assert!(
            validate(
                &room(),
                &pieces,
                &[at(1, "BaseCorridorI", [0.0; 3])],
                &above
            )
            .is_err()
        );
        // A corridor over a foundation stays legal.
        assert!(
            validate(
                &corridor,
                &pieces,
                &[at(1, "BaseFoundation", [0.0; 3])],
                &above
            )
            .is_ok()
        );
    }
    #[test]
    fn hatch_front_and_connector_face_occupancy_are_checked() {
        let mut hatch = component("BaseHatch", "wall");
        hatch
            .extra
            .insert("face_type".into(), serde_json::json!("Hatch"));
        let corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        let pieces = vec![room(), corridor.clone(), hatch.clone()];
        // Diagonal room hatch (slot 1, cell (2,0,0) facing south):
        // a cell in front of it seals the hatch.
        let placed = vec![at(1, "BaseRoom", [0.0; 3])];
        let attachments = vec![attached(2, "BaseHatch", 1)];
        let front = Candidate {
            position: [10.0, 0.0, -5.0],
            ..Default::default()
        };
        assert!(
            validate_with_attachments(&corridor, &pieces, &placed, &attachments, &front).is_err()
        );
        let beside = Candidate {
            position: [15.0, 0.0, -5.0],
            ..Default::default()
        };
        assert!(
            validate_with_attachments(&corridor, &pieces, &placed, &attachments, &beside).is_ok()
        );
        // Corridor top hatch blocks a cell above; a fitted top window
        // blocks a vertical connector joining that face.
        let mut corridor_top = corridor.clone();
        corridor_top.walls = vec![Connector {
            position: [0.0, CELL_SIZE[1] * 0.5, 0.0],
            normal: [0, 1, 0],
            kind: "wall".into(),
            ..Default::default()
        }];
        corridor_top.connectors = vec![Connector {
            position: [0.0, CELL_SIZE[1] * 0.5, 0.0],
            normal: [0, 1, 0],
            kind: "connection".into(),
            ..Default::default()
        }];
        let mut connector = cell_piece("BaseConnector", "Connector", [1, 1, 1]);
        connector.connectors = vec![Connector {
            position: [0.0, -CELL_SIZE[1] * 0.5, 0.0],
            normal: [0, -1, 0],
            kind: "connection".into(),
            ..Default::default()
        }];
        let window = component("BaseWindow", "wall");
        let pieces = vec![
            corridor_top,
            corridor.clone(),
            connector.clone(),
            hatch,
            window,
        ];
        let placed = vec![at(1, "BaseCorridorI", [0.0; 3])];
        let above = Candidate {
            position: [0.0, CELL_SIZE[1], 0.0],
            ..Default::default()
        };
        assert!(
            validate_with_attachments(
                &corridor,
                &pieces,
                &placed,
                &[attached(2, "BaseHatch", 0)],
                &above
            )
            .is_err()
        );
        assert!(
            validate_with_attachments(
                &connector,
                &pieces,
                &placed,
                &[attached(2, "BaseWindow", 0)],
                &above
            )
            .is_err()
        );
        assert!(validate_with_attachments(&connector, &pieces, &placed, &[], &above).is_ok());
    }
    #[test]
    fn glass_i_connector_socket_is_below_only_and_center_slots_are_rooms_only() {
        let mut glass = cell_piece("BaseCorridorGlassI", "Corridor", [1, 1, 1]);
        normalize_piece(&mut glass);
        let normals: Vec<_> = glass.connectors.iter().map(|c| c.normal).collect();
        assert_eq!(normals, vec![[0, -1, 0]]);
        let mut corridor = cell_piece("BaseCorridorI", "Corridor", [1, 1, 1]);
        corridor.center_slots = 1;
        assert_eq!(center_count(&corridor), 0);
        let mut moonpool = cell_piece("BaseMoonpool", "Moonpool", [4, 1, 3]);
        moonpool.center_slots = 1;
        assert_eq!(center_count(&moonpool), 0);
        assert_eq!(center_count(&room()), 1);
    }
    #[test]
    fn ladder_and_filtration_conflict_in_both_orders() {
        let mut filtration = component("BaseFiltrationMachine", "wall");
        filtration.allowed_on = vec!["Room".into()];
        let mut ladder = component("BaseLadder", "ladder");
        ladder.allowed_on = vec!["Room".into()];
        let pieces = vec![room(), filtration.clone(), ladder.clone()];
        let placed = vec![
            at(1, "BaseRoom", [0.0; 3]),
            at(2, "BaseRoom", [0.0, CELL_SIZE[1], 0.0]),
        ];
        // Filtration wall slot 2 and ladder slot 1 share cell (1,0,0).
        assert!(
            interior_allowed(
                &pieces,
                &placed,
                &[attached(3, "BaseFiltrationMachine", 2)],
                1,
                &ladder,
                Some(1)
            )
            .is_err()
        );
        assert!(
            interior_allowed(
                &pieces,
                &placed,
                &[attached(3, "BaseLadder", 1)],
                1,
                &filtration,
                Some(2)
            )
            .is_err()
        );
    }
}
