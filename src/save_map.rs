//! Typed save-map snapshot, imported floorplan/icon cache and geometry.
//!
//! The snapshot is parsed once when `Atlas::set_save` receives a new
//! immutable value. Imported catalogue, vehicle/Lifepod footprint and
//! PDA icon documents are loaded lazily, only for a loaded save with
//! the corresponding display toggle enabled, and are invalidated by
//! path/mtime/length stamps. Painting consumes cached world-space
//! polygons; it never parses JSON or recomposes a base.

use crate::MapLayer;
use crate::base_floorplan;
use crate::base_planner_rules::{
    Attachment, CELL_SIZE, FLOORPLAN_VERSION, Floorplan, FloorplanClass, FreePlacement,
    PieceCatalog, Placement, PreparedCatalogue, find_piece, multiply_quaternions,
    normalize_quaternion, prepare_catalogue_documents, rotate_quaternion,
};
use eframe::egui::Color32;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const PDA_COLOURS: [(u8, u8, u8); 5] = [
    (73, 190, 255),
    (255, 146, 71),
    (219, 95, 64),
    (93, 205, 200),
    (255, 209, 0),
];

pub(crate) fn pda_colour(index: i64, alpha: f32) -> Color32 {
    let (r, g, b) = PDA_COLOURS
        .get(usize::try_from(index).unwrap_or(usize::MAX))
        .copied()
        .unwrap_or(PDA_COLOURS[0]);
    Color32::from_rgba_unmultiplied(r, g, b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// Shared dimming for floor plans and PDA signals. Object Icons keep
/// their existing hard depth/layer visibility in the map screen.
pub(crate) fn dim_alpha(
    in_depth: bool,
    in_layer: bool,
    hidden_in_pda: bool,
    emphasised: bool,
) -> f32 {
    let mut alpha: f32 = if in_depth && in_layer { 1.0 } else { 0.28 };
    if hidden_in_pda {
        // Still clearly distinguishable from visible signals, but
        // never compounded into near-invisibility out of layer.
        alpha = (alpha * 0.8).max(0.45);
    }
    if emphasised {
        alpha = alpha.max(0.85);
    }
    alpha
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lod {
    Marker,
    Simplified,
    Full,
    Interior,
}

pub(crate) fn lod_for_span(span_points: f32, show_interior: bool) -> Lod {
    if !span_points.is_finite() || span_points < 14.0 {
        Lod::Marker
    } else if span_points < 36.0 {
        Lod::Simplified
    } else if show_interior && span_points >= 48.0 {
        Lod::Interior
    } else {
        Lod::Full
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EntryClass {
    Structural,
    Join,
    Deck,
    Exterior,
    Interior,
}

impl EntryClass {
    pub(crate) fn interior(self) -> bool {
        self == Self::Interior
    }
    fn draw_order(self) -> u8 {
        match self {
            Self::Structural => 0,
            Self::Join | Self::Deck => 1,
            Self::Exterior => 2,
            Self::Interior => 3,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Polygon {
    pub(crate) exterior: Vec<[f32; 3]>,
    pub(crate) holes: Vec<Vec<[f32; 3]>>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // Snapshot contract fields retained for details/dedupe.
pub(crate) struct GeometryEntry {
    pub(crate) name: String,
    pub(crate) tech: String,
    pub(crate) class: EntryClass,
    pub(crate) polygons: Vec<Polygon>,
    /// Cached XZ fill triangles, in world metres.
    pub(crate) triangles: Vec<[[f32; 2]; 3]>,
    pub(crate) position: [f32; 3],
    pub(crate) y_range: [f32; 2],
    pub(crate) level: Option<i32>,
    pub(crate) deck: Option<String>,
    pub(crate) source_object_index: Option<usize>,
    /// Saved object id this piece came from, when the plan or a
    /// nearest same-TechType match identifies it. Storage hosts
    /// resolve through this id.
    pub(crate) source_object_id: Option<String>,
    /// Base-plan placement/attachment identity, when composed
    /// from a base plan.
    pub(crate) placement_id: Option<u64>,
    pub(crate) attachment_id: Option<u64>,
    pub(crate) category: Vec<String>,
    pub(crate) icon: String,
    pub(crate) integrity: f32,
    pub(crate) power: Value,
    pub(crate) missing_shape: bool,
    /// Saved object carries a storage container (filtration
    /// machine, alien containment, locker, ...). Its fallback
    /// circle marker follows the Storage toggle.
    pub(crate) storage: bool,
}

impl GeometryEntry {
    fn finish(&mut self) {
        self.triangles = self.polygons.iter().flat_map(triangulate_polygon).collect();
        let mut min_y = self.position[1];
        let mut max_y = self.position[1];
        for point in self
            .polygons
            .iter()
            .flat_map(|polygon| polygon.exterior.iter())
        {
            min_y = min_y.min(point[1]);
            max_y = max_y.max(point[1]);
        }
        if self.y_range[0].is_finite() && self.y_range[1].is_finite() {
            min_y = min_y.min(self.y_range[0]);
            max_y = max_y.max(self.y_range[1]);
        }
        self.y_range = [min_y, max_y];
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct BasePlan {
    pub(crate) placements: Vec<Placement>,
    pub(crate) attachments: Vec<Attachment>,
    pub(crate) free_placements: Vec<FreePlacement>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Module {
    pub(crate) slot: String,
    pub(crate) id: String,
    pub(crate) tech: String,
    pub(crate) name: String,
    pub(crate) state: Value,
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // Snapshot contract fields retained for details/dedupe.
pub(crate) struct Structure {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) tech: String,
    pub(crate) label: String,
    pub(crate) custom_name: Option<String>,
    pub(crate) class_id: String,
    pub(crate) health: Option<f64>,
    /// (energy, max_energy) from the structure's own saved
    /// EnergyMixin; absence is unknown, not zero.
    pub(crate) energy: Option<(f64, Option<f64>)>,
    pub(crate) position: [f32; 3],
    pub(crate) rotation: [f32; 4],
    pub(crate) scale: [f32; 3],
    pub(crate) parent_id: Option<String>,
    pub(crate) owner_id: Option<String>,
    pub(crate) inventory: Vec<String>,
    pub(crate) modules: Vec<Module>,
    pub(crate) layer: MapLayer,
    pub(crate) plan: Option<BasePlan>,
    pub(crate) warnings: Vec<String>,
    pub(crate) unsupported_count: usize,
    pub(crate) piece_count: usize,
    pub(crate) interior_count: usize,
    pub(crate) entries: Vec<GeometryEntry>,
    pub(crate) storage: bool,
    pub(crate) bounds_xz: [f32; 4],
    pub(crate) y_range: [f32; 2],
    pub(crate) missing_footprint: bool,
}

impl Structure {
    pub(crate) fn is_base(&self) -> bool {
        self.kind == "Base"
    }
    pub(crate) fn span_points(&self, scale: f32) -> f32 {
        let width = (self.bounds_xz[2] - self.bounds_xz[0]).abs();
        let depth = (self.bounds_xz[3] - self.bounds_xz[1]).abs();
        width.max(depth) * scale
    }
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // Snapshot contract fields retained for details/dedupe.
pub(crate) struct Signal {
    pub(crate) id: String,
    pub(crate) guid: Option<String>,
    pub(crate) owner_id: Option<String>,
    pub(crate) ping_type: String,
    pub(crate) ping_type_value: i64,
    pub(crate) label: String,
    pub(crate) position: [f32; 3],
    pub(crate) color_index: i64,
    pub(crate) visible: bool,
    pub(crate) display_in_manager: bool,
    pub(crate) source: String,
    pub(crate) parent_id: Option<String>,
    pub(crate) custom_name: Option<String>,
    pub(crate) layer: MapLayer,
}

#[derive(Clone, Debug)]
pub(crate) struct SaveObject {
    pub(crate) index: usize,
    pub(crate) id: String,
    pub(crate) parent_id: Option<String>,
    pub(crate) owner_id: Option<String>,
    pub(crate) tech: String,
    pub(crate) name: String,
    pub(crate) class_id: String,
    pub(crate) custom_name: Option<String>,
    pub(crate) state: Value,
    pub(crate) category: String,
    pub(crate) kind: String,
    pub(crate) position: [f32; 3],
    pub(crate) rotation: [f32; 4],
    pub(crate) scale: [f32; 3],
    pub(crate) active: bool,
    pub(crate) stored: bool,
    pub(crate) attached: bool,
    pub(crate) components: Vec<String>,
    pub(crate) layer: MapLayer,
}

impl SaveObject {
    /// StorageContainer/ItemsContainer in the save reader, so
    /// filtration machines and alien containments count too.
    pub(crate) fn is_storage(&self) -> bool {
        self.kind == "Storage" || self.category == "Storage"
    }
}

/// Base piece TechType against saved host TechType. Generator
/// children carry the unprefixed tech (FiltrationMachine) for
/// the Base-prefixed piece, so one optional Base prefix is the
/// general alias; nothing else is equated.
pub(crate) fn tech_matches(entry_tech: &str, object_tech: &str) -> bool {
    !entry_tech.is_empty()
        && !object_tech.is_empty()
        && (entry_tech == object_tech
            || entry_tech.strip_prefix("Base") == Some(object_tech)
            || object_tech.strip_prefix("Base") == Some(entry_tech))
}

/// Flag floor-plan entries whose saved object is storage, so
/// their fallback circle can follow the Storage toggle. Plan
/// entries carry no object link, so match by TechType, nearest
/// first, one entry per storage object.
fn mark_storage_entries(entries: &mut [GeometryEntry], objects: &[SaveObject]) {
    let mut claimed = vec![false; entries.len()];
    for object in objects.iter().filter(|object| object.is_storage()) {
        let nearest = entries
            .iter()
            .enumerate()
            .filter(|(index, entry)| !claimed[*index] && tech_matches(&entry.tech, &object.tech))
            .min_by(|(_, a), (_, b)| {
                distance(a.position, object.position)
                    .total_cmp(&distance(b.position, object.position))
            })
            .map(|(index, _)| index);
        if let Some(index) = nearest {
            claimed[index] = true;
            entries[index].storage = true;
        }
    }
}

/// Link plan/footprint entries to their saved object: nearest
/// unclaimed entry of the same TechType, one object per entry.
/// Plan entries carry no object id of their own, so this is the
/// same matching storage flagging already relied on; Inspect
/// storage hosts resolve through the linked id.
fn link_source_objects(entries: &mut [GeometryEntry], objects: &[SaveObject]) {
    for object in objects {
        if object.id.is_empty()
            || entries
                .iter()
                .any(|entry| entry.source_object_id.as_deref() == Some(object.id.as_str()))
        {
            continue;
        }
        let nearest = entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.source_object_id.is_none() && tech_matches(&entry.tech, &object.tech)
            })
            .min_by(|(_, a), (_, b)| {
                distance(a.position, object.position)
                    .total_cmp(&distance(b.position, object.position))
            })
            .map(|(index, _)| index);
        if let Some(index) = nearest {
            entries[index].source_object_id = Some(object.id.clone());
            entries[index].source_object_index = Some(object.index);
        }
    }
}

/// XZ area of one polygon (exterior minus holes), for
/// smallest-polygon-wins piece picking.
pub(crate) fn polygon_area(polygon: &Polygon) -> f32 {
    fn ring_area(ring: &[[f32; 3]]) -> f32 {
        let mut area = 0.0f32;
        for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            area += a[0] * b[2] - b[0] * a[2];
        }
        (area * 0.5).abs()
    }
    let holes: f32 = polygon.holes.iter().map(|hole| ring_area(hole)).sum();
    (ring_area(&polygon.exterior) - holes).max(0.0)
}

impl GeometryEntry {
    /// Total XZ footprint area across its polygons.
    pub(crate) fn area(&self) -> f32 {
        self.polygons.iter().map(polygon_area).sum()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PingIcon {
    pub(crate) file: String,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

type Stamp = (PathBuf, Option<SystemTime>, u64);
type GeometryStamp = (Option<(Stamp, Stamp)>, Option<Stamp>);

fn stamp(path: PathBuf) -> Stamp {
    let metadata = std::fs::metadata(&path).ok();
    (
        path,
        metadata.as_ref().and_then(|meta| meta.modified().ok()),
        metadata.map(|meta| meta.len()).unwrap_or(0),
    )
}

fn read_json(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 32 * 1024 * 1024 {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

#[derive(Default)]
pub(crate) struct Cache {
    pub(crate) structures: Vec<Structure>,
    pub(crate) signals: Vec<Signal>,
    pub(crate) objects: Vec<SaveObject>,
    /// Map-object indexes already represented by a floor-plan entry.
    /// Object Icons uses this only to avoid drawing the same saved
    /// object twice while Floor Plans is also enabled.
    pub(crate) represented_objects: HashSet<usize>,
    pub(crate) represented_interior_objects: HashSet<usize>,
    /// Container sub-host object ids proven by the snapshot's
    /// container records (see `container_subhost_ids`): planter
    /// beds, scanner storage, filtration children and the like.
    /// They belong to their host piece's plan entry and never
    /// draw or link as pieces of their own.
    container_subhost_ids: HashSet<String>,
    /// Map-object indexes classified as freestanding pieces for
    /// the Freestanding Pieces toggle; see
    /// `is_freestanding_piece`.
    pub(crate) freestanding_objects: HashSet<usize>,
    catalogue: Option<PreparedCatalogue>,
    footprints: Option<Value>,
    ping_icons: BTreeMap<String, PingIcon>,
    /// Optional ping types the imported atlas legitimately lacks
    /// (Base/Sunbeam/ControlRoom); not a reimport prompt.
    ping_icons_missing_optional: HashSet<String>,
    root: Option<PathBuf>,
    catalogue_stamp: Option<(Stamp, Stamp)>,
    footprint_stamp: Option<Stamp>,
    ping_stamp: Option<Stamp>,
    geometry_stamp: Option<GeometryStamp>,
    pub(crate) builder_catalogue_missing: bool,
    pub(crate) save_floorplans_missing: bool,
    pub(crate) ping_icons_missing: bool,
    pub(crate) icon_revision: u64,
}

impl Cache {
    /// Whether this object id is a proven container sub-host
    /// (planter bed, scanner storage, filtration child): it
    /// belongs to its host piece and never lists separately.
    pub(crate) fn is_container_subhost(&self, id: &str) -> bool {
        self.container_subhost_ids.contains(id)
    }

    pub(crate) fn set_snapshot(
        &mut self,
        snapshot: Option<&Value>,
        mut layer_for: impl FnMut([f32; 3]) -> MapLayer,
    ) {
        self.structures.clear();
        self.signals.clear();
        self.objects.clear();
        self.represented_objects.clear();
        self.represented_interior_objects.clear();
        self.container_subhost_ids.clear();
        self.freestanding_objects.clear();
        self.geometry_stamp = None;
        let Some(snapshot) = snapshot else {
            return;
        };

        // Structure contents, keyed by the structure's map
        // object id; the snapshot emits them only there.
        let mut object_inventories: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (index, object) in snapshot["map_objects"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(position) = vec3(&object["position"]) else {
                continue;
            };
            let inventory = string_list(&object["inventory"]);
            if !inventory.is_empty()
                && let Some(id) = id_string(&object["id"])
            {
                object_inventories.insert(id, inventory);
            }
            self.objects.push(SaveObject {
                index,
                id: id_string(&object["id"]).unwrap_or_default(),
                parent_id: id_string(&object["parent_id"]),
                owner_id: id_string(&object["owner_id"]),
                tech: string_field(object, &["tech", "tech_type", "prefab"]),
                name: string_field(object, &["name"]),
                class_id: string_field(object, &["class_id"]),
                custom_name: object["custom_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                state: object["state"].clone(),
                category: string_field(object, &["category"]),
                kind: string_field(object, &["object_kind", "kind", "category"]),
                position,
                rotation: rotation(&object["rotation"]),
                scale: scale(&object["scale"]),
                active: object["active"].as_bool().unwrap_or(true),
                stored: object["stored"].as_bool().unwrap_or(false),
                attached: object["attached"].as_bool().unwrap_or(false),
                components: string_list(&object["components"]),
                layer: layer_for(position),
            });
        }

        self.container_subhost_ids = container_subhost_ids(snapshot, &self.objects);

        for base in snapshot["base_plans"].as_array().into_iter().flatten() {
            let Some(position) = vec3(&base["world_origin"]) else {
                continue;
            };
            let plan_value = &base["plan"];
            let placements =
                serde_json::from_value::<Vec<Placement>>(plan_value["placements"].clone())
                    .unwrap_or_default();
            let attachments =
                serde_json::from_value::<Vec<Attachment>>(plan_value["attachments"].clone())
                    .unwrap_or_default();
            let free_placements =
                serde_json::from_value::<Vec<FreePlacement>>(plan_value["free_placements"].clone())
                    .unwrap_or_default();
            let piece_count = placements.len() + attachments.len() + free_placements.len();
            let name = string_field(base, &["name"]);
            self.structures.push(Structure {
                id: id_string(&base["id"]).unwrap_or_default(),
                kind: "Base".to_owned(),
                tech: String::new(),
                label: if name.is_empty() {
                    "Base".to_owned()
                } else {
                    name
                },
                custom_name: None,
                class_id: String::new(),
                health: None,
                energy: None,
                position,
                rotation: rotation(&base["world_rotation"]),
                scale: scale(&base["world_scale"]),
                parent_id: None,
                owner_id: None,
                inventory: Vec::new(),
                modules: Vec::new(),
                layer: layer_for(position),
                plan: Some(BasePlan {
                    placements,
                    attachments,
                    free_placements,
                }),
                warnings: string_list(&base["warnings"]),
                unsupported_count: base["unsupported_count"].as_u64().unwrap_or(0) as usize,
                piece_count,
                interior_count: 0,
                entries: Vec::new(),
                storage: false,
                bounds_xz: [position[0], position[2], position[0], position[2]],
                y_range: [position[1], position[1]],
                missing_footprint: false,
            });
        }

        for structure in snapshot["structures"].as_array().into_iter().flatten() {
            let Some(position) = vec3(&structure["position"]) else {
                continue;
            };
            let kind = string_field(structure, &["kind"]);
            if !matches!(
                kind.as_str(),
                "Seamoth" | "PrawnSuit" | "Cyclops" | "Lifepod"
            ) {
                continue;
            }
            let custom_name = structure["custom_name"]
                .as_str()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned);
            let name = string_field(structure, &["name"]);
            let label = custom_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| if name.is_empty() { kind.clone() } else { name });
            self.structures.push(Structure {
                id: id_string(&structure["id"]).unwrap_or_default(),
                kind,
                tech: string_field(structure, &["tech"]),
                label,
                custom_name,
                class_id: string_field(structure, &["class_id"]),
                health: structure["health"].as_f64().filter(|v| v.is_finite()),
                energy: structure["energy"]["energy"]
                    .as_f64()
                    .filter(|v| v.is_finite())
                    .map(|energy| {
                        (
                            energy,
                            structure["energy"]["max_energy"]
                                .as_f64()
                                .filter(|v| v.is_finite()),
                        )
                    }),
                position,
                rotation: rotation(&structure["rotation"]),
                scale: scale(&structure["scale"]),
                parent_id: id_string(&structure["parent_id"]),
                owner_id: id_string(&structure["owner_id"]),
                // Contents live on the structure's map object;
                // the duplicated structure list is only a
                // fallback for older snapshots.
                inventory: id_string(&structure["id"])
                    .and_then(|id| object_inventories.get(&id).cloned())
                    .unwrap_or_else(|| string_list(&structure["inventory"])),
                modules: module_list(&structure["modules"]),
                layer: layer_for(position),
                plan: None,
                warnings: Vec::new(),
                unsupported_count: 0,
                piece_count: 0,
                interior_count: 0,
                entries: Vec::new(),
                storage: false,
                bounds_xz: [position[0], position[2], position[0], position[2]],
                y_range: [position[1], position[1]],
                missing_footprint: false,
            });
        }

        self.freestanding_objects = freestanding_object_indexes(&self.objects, &self.structures);

        for signal in snapshot["signals"].as_array().into_iter().flatten() {
            let Some(position) = vec3(&signal["position"]) else {
                continue;
            };
            let ping_type = string_field(signal, &["ping_type"]);
            if ping_type.is_empty() || ping_type == "None" {
                continue;
            }
            let label = string_field(signal, &["label"]);
            self.signals.push(Signal {
                id: id_string(&signal["id"]).unwrap_or_default(),
                guid: id_string(&signal["guid"]),
                owner_id: id_string(&signal["owner_id"]),
                label: if label.is_empty() {
                    ping_type.clone()
                } else {
                    label
                },
                ping_type,
                ping_type_value: signal["ping_type_value"].as_i64().unwrap_or(-1),
                position,
                color_index: signal["color_index"].as_i64().unwrap_or(0),
                visible: signal["visible"].as_bool().unwrap_or(true),
                display_in_manager: signal["display_in_manager"].as_bool().unwrap_or(true),
                source: string_field(signal, &["source"]),
                parent_id: id_string(&signal["parent_id"]),
                custom_name: signal["custom_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                layer: layer_for(position),
            });
        }
    }

    /// Lazy imported-data load. Callers gate this on a loaded save and
    /// the relevant 2D display toggle, so opening the map or 3D view
    /// alone never reads the catalogue/footprint/icon documents.
    pub(crate) fn ensure_imported(
        &mut self,
        root: &Path,
        need_floor_plans: bool,
        need_signals: bool,
    ) {
        if self.root.as_deref() != Some(root) {
            self.root = Some(root.to_path_buf());
            self.catalogue = None;
            self.footprints = None;
            self.ping_icons.clear();
            self.ping_icons_missing_optional.clear();
            self.catalogue_stamp = None;
            self.footprint_stamp = None;
            self.ping_stamp = None;
            self.geometry_stamp = None;
            self.icon_revision = self.icon_revision.wrapping_add(1);
        }

        if need_floor_plans {
            let catalogue_path = root.join("builder-catalogue.json");
            let placement_path = root.join("placement-rules.json");
            let stamps = (stamp(catalogue_path.clone()), stamp(placement_path.clone()));
            if self.catalogue_stamp.as_ref() != Some(&stamps) {
                self.catalogue_stamp = Some(stamps);
                self.catalogue = read_json(&catalogue_path).and_then(|catalogue| {
                    let placement = read_json(&placement_path);
                    prepare_catalogue_documents(&catalogue, placement.as_ref()).ok()
                });
                self.geometry_stamp = None;
            }
            self.builder_catalogue_missing = self
                .catalogue
                .as_ref()
                .is_none_or(|catalogue| catalogue.floorplan_version != FLOORPLAN_VERSION);

            let footprint_path = root.join("save-floorplans.json");
            let footprint_stamp = stamp(footprint_path.clone());
            if self.footprint_stamp.as_ref() != Some(&footprint_stamp) {
                self.footprint_stamp = Some(footprint_stamp);
                self.footprints = read_json(&footprint_path);
                self.geometry_stamp = None;
            }
            // Only vehicle/Lifepod structures come from
            // save-floorplans.json. Standalone Constructables
            // (thermal plants and the like, added by the previous
            // geometry rebuild) take catalogue footprints, so
            // counting them prompted a Map Objects reimport that
            // could never clear the badge.
            self.save_floorplans_missing = self.footprints.is_none()
                || self.structures.iter().any(|structure| {
                    matches!(
                        structure.kind.as_str(),
                        "Seamoth" | "PrawnSuit" | "Cyclops" | "Lifepod"
                    ) && self.footprint_for(structure).is_none()
                });

            let geometry_stamp = (self.catalogue_stamp.clone(), self.footprint_stamp.clone());
            if self.geometry_stamp.as_ref() != Some(&geometry_stamp) {
                self.geometry_stamp = Some(geometry_stamp);
                self.rebuild_geometry();
            }
        }

        if need_signals {
            let ping_path = root.join("ping-icons.json");
            let ping_stamp = stamp(ping_path.clone());
            if self.ping_stamp.as_ref() != Some(&ping_stamp) {
                self.ping_stamp = Some(ping_stamp);
                (self.ping_icons, self.ping_icons_missing_optional) =
                    parse_ping_icons(read_json(&ping_path).as_ref());
                self.icon_revision = self.icon_revision.wrapping_add(1);
            }
            self.ping_icons_missing = self.signals.iter().any(|signal| {
                !self.ping_icons.contains_key(&signal.ping_type)
                    && !self.ping_icons_missing_optional.contains(&signal.ping_type)
            });
        }
    }

    pub(crate) fn catalogue_pieces(&self) -> Option<&PieceCatalog> {
        self.catalogue.as_ref().map(|catalogue| &catalogue.pieces)
    }

    pub(crate) fn ping_icon(&self, ping_type: &str) -> Option<&PingIcon> {
        self.ping_icons.get(ping_type)
    }

    fn footprint_for<'a>(&'a self, structure: &Structure) -> Option<&'a Value> {
        let structures = self.footprints.as_ref()?.get("structures")?;
        structures
            .get(&structure.kind)
            .or_else(|| structures.get(&structure.tech))
    }

    fn rebuild_geometry(&mut self) {
        self.structures.retain(|s| s.kind != "Constructable");
        self.represented_objects.clear();
        self.represented_interior_objects.clear();
        let catalogue = self.catalogue.as_ref().map(|catalogue| &catalogue.pieces);
        let floorplan_version = self
            .catalogue
            .as_ref()
            .map_or(0, |catalogue| catalogue.floorplan_version);
        let footprints = self.footprints.clone();
        let objects = self.objects.clone();
        let container_subhost_ids = self.container_subhost_ids.clone();

        // Resolve owner chains once. A player-built object belongs to
        // the nearest ancestor that is a base plan or a vehicle/Lifepod
        // structure; stored/attached inventory objects never become
        // floor-plan geometry.
        let object_by_id: HashMap<&str, &SaveObject> = objects
            .iter()
            .filter(|object| !object.id.is_empty())
            .map(|object| (object.id.as_str(), object))
            .collect();
        let structure_ids: HashSet<String> = self
            .structures
            .iter()
            .map(|structure| structure.id.clone())
            .filter(|id| !id.is_empty())
            .collect();
        let owner_structure = |object: &SaveObject| -> Option<String> {
            if let Some(owner) = &object.owner_id
                && structure_ids.contains(owner)
            {
                return Some(owner.clone());
            }
            let mut current = object.parent_id.as_deref();
            let mut seen = HashSet::new();
            while let Some(id) = current {
                if structure_ids.contains(id) {
                    return Some(id.to_owned());
                }
                if !seen.insert(id.to_owned()) {
                    break;
                }
                current = object_by_id
                    .get(id)
                    .and_then(|parent| parent.parent_id.as_deref());
            }
            None
        };
        let mut objects_by_owner: BTreeMap<String, Vec<SaveObject>> = BTreeMap::new();
        for object in &objects {
            if object.active
                && !object.stored
                && !object.attached
                && let Some(owner) = owner_structure(object)
                && owner != object.id
            {
                objects_by_owner
                    .entry(owner)
                    .or_default()
                    .push(object.clone());
            }
        }

        for structure in &mut self.structures {
            structure.entries.clear();
            structure.missing_footprint = false;
            if structure.is_base() {
                if let (Some(plan), Some(pieces)) = (&structure.plan, catalogue) {
                    structure.entries =
                        compose_base_entries(structure, plan, pieces, floorplan_version);
                } else {
                    structure.missing_footprint = structure.plan.is_some();
                }
            } else {
                let footprint = footprints
                    .as_ref()
                    .and_then(|document| document.get("structures"))
                    .and_then(|structures| {
                        structures
                            .get(&structure.kind)
                            .or_else(|| structures.get(&structure.tech))
                    });
                if let Some(footprint) = footprint {
                    structure.entries = compose_structure_entries(structure, footprint);
                }
                structure.missing_footprint = structure.entries.is_empty();
            }

            // Player-built/free objects owned by this structure. Base
            // free placements are already in the plan; map objects are
            // used for Cyclops/Lifepod interiors and for any base object
            // the plan could not represent. A catalogue footprint is
            // drawn when available; otherwise the entry is a marker
            // fallback at the exact saved position, never a rectangle.
            if let Some(owned) = objects_by_owner.get(&structure.id) {
                // Base plan entries already represent placements,
                // attachments and free placements. Match owned map
                // objects to that count by TechType (nearest first)
                // so Object Icons can dedupe without drawing the
                // same attachment again as a free object. Only excess
                // objects become additional floor-plan entries.
                let mut plan_counts: BTreeMap<String, usize> = BTreeMap::new();
                if let Some(plan) = &structure.plan {
                    for tech in plan
                        .placements
                        .iter()
                        .map(|placement| &placement.tech)
                        .chain(plan.attachments.iter().map(|attachment| &attachment.tech))
                        .chain(plan.free_placements.iter().map(|free| &free.tech))
                    {
                        *plan_counts.entry(tech.clone()).or_default() += 1;
                    }
                }
                let mut owned_order: Vec<usize> = (0..owned.len()).collect();
                owned_order.sort_by(|a, b| {
                    let nearest = |object: &SaveObject| {
                        structure
                            .entries
                            .iter()
                            .filter(|entry| entry.tech == object.tech)
                            .map(|entry| distance(entry.position, object.position))
                            .min_by(f32::total_cmp)
                            .unwrap_or(f32::INFINITY)
                    };
                    nearest(&owned[*a]).total_cmp(&nearest(&owned[*b]))
                });
                // Sub-hosts (the alien containment planter, scanner
                // storage, filtration child) carry their host piece's
                // TechType, derived from the ancestor in the save
                // reader, and no Constructable of their own. They are
                // part of the host piece the plan already draws, not
                // an excess piece: drawing one used the catalogue
                // default footprint (the round multipurpose-room
                // containment) over the authored variant shape.
                let mut represented_by_plan: HashSet<usize> = owned
                    .iter()
                    .filter(|object| {
                        // Container identity first: planter beds
                        // and other storage sub-hosts are marked
                        // before plan-count dedupe, so the host
                        // objects themselves consume the plan
                        // counts deterministically instead of an
                        // arbitrary co-located sub-host.
                        container_subhost_ids.contains(&object.id)
                            || is_subhost(object, &object_by_id)
                            // The planter host's serialized parent
                            // can be the base root, not the
                            // containment, so the ancestor check
                            // misses it. A storage object with no
                            // Constructable whose tech a plan
                            // entry already draws at that spot is
                            // that entry's sub-host.
                            || (object.is_storage()
                                && !object.components.iter().any(|component| {
                                    component == "Constructable"
                                        || component == "ConstructableBase"
                                })
                                && plan_counts
                                    .keys()
                                    .any(|tech| tech_matches(tech, &object.tech))
                                && owned.iter().any(|host| {
                                    host.index != object.index
                                        && host.components.iter().any(|component| {
                                            component == "Constructable"
                                                || component == "ConstructableBase"
                                        })
                                        && tech_matches(&host.tech, &object.tech)
                                        && distance(host.position, object.position) < 5.0
                                }))
                    })
                    .map(|object| object.index)
                    .collect();
                if structure.is_base() {
                    for index in owned_order {
                        let object = &owned[index];
                        if represented_by_plan.contains(&object.index) {
                            continue;
                        }
                        if let Some(count) = plan_counts.get_mut(&object.tech)
                            && *count > 0
                        {
                            *count -= 1;
                            represented_by_plan.insert(object.index);
                        }
                    }
                }
                for object in owned {
                    if represented_by_plan.contains(&object.index) {
                        self.represented_objects.insert(object.index);
                        let interior = catalogue
                            .and_then(|pieces| find_piece(pieces, &object.tech))
                            .is_some_and(|piece| {
                                piece.floorplan_class() == FloorplanClass::Interior
                            });
                        if interior {
                            self.represented_interior_objects.insert(object.index);
                        }
                        continue;
                    }
                    if structure.is_base()
                        && structure.plan.as_ref().is_some_and(|plan| {
                            plan.free_placements.iter().any(|free| {
                                free.tech == object.tech
                                    && distance(
                                        transform_point(
                                            free.position,
                                            structure.position,
                                            structure.rotation,
                                            structure.scale,
                                        ),
                                        object.position,
                                    ) < 0.05
                            })
                        })
                    {
                        self.represented_objects.insert(object.index);
                        let interior = catalogue
                            .and_then(|pieces| find_piece(pieces, &object.tech))
                            .is_some_and(|piece| {
                                piece.floorplan_class() == FloorplanClass::Interior
                            });
                        if interior {
                            self.represented_interior_objects.insert(object.index);
                        }
                        continue;
                    }
                    if !is_player_built_object(object) {
                        continue;
                    }
                    let piece = catalogue.and_then(|pieces| find_piece(pieces, &object.tech));
                    let class = match piece.map(|piece| piece.floorplan_class()) {
                        Some(FloorplanClass::Interior) => EntryClass::Interior,
                        Some(FloorplanClass::Structural) => EntryClass::Structural,
                        // Unknown tech is not known interior; its exact
                        // marker draws with Floor Plans.
                        _ => EntryClass::Exterior,
                    };
                    let polygons = piece
                        .map(|piece| {
                            catalogue_polygons_world(
                                &piece.floorplan,
                                object.position,
                                object.rotation,
                                object.scale,
                            )
                        })
                        .unwrap_or_default();
                    let missing_shape = polygons.is_empty();
                    let mut entry = GeometryEntry {
                        name: piece
                            .map(|piece| piece.display_label())
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| {
                                if object.name.is_empty() {
                                    object.tech.clone()
                                } else {
                                    object.name.clone()
                                }
                            }),
                        tech: object.tech.clone(),
                        class,
                        polygons,
                        triangles: Vec::new(),
                        position: object.position,
                        y_range: [object.position[1], object.position[1]],
                        level: None,
                        deck: None,
                        source_object_index: Some(object.index),
                        source_object_id: (!object.id.is_empty()).then(|| object.id.clone()),
                        placement_id: None,
                        attachment_id: None,
                        category: piece.map_or_else(Vec::new, |piece| piece.category.clone()),
                        icon: piece.map_or_else(String::new, |piece| piece.icon.clone()),
                        integrity: piece.map_or(0.0, |piece| piece.integrity),
                        power: piece.map_or(Value::Null, |piece| piece.power.clone()),
                        missing_shape,
                        storage: object.is_storage(),
                    };
                    entry.finish();
                    if class.interior() {
                        self.represented_interior_objects.insert(object.index);
                    }
                    structure.entries.push(entry);
                    self.represented_objects.insert(object.index);
                }
            }

            if let Some(owned) = objects_by_owner.get(&structure.id) {
                // Sub-hosts sit co-located with their host piece,
                // so nearest-match linking could claim a planter
                // bed or scanner storage as an entry's source
                // object; Inspect/storage resolution must land on
                // the host. Storage flagging likewise reads the
                // host object, not its sub-hosts.
                let hosts: Vec<SaveObject> = owned
                    .iter()
                    .filter(|object| !container_subhost_ids.contains(&object.id))
                    .cloned()
                    .collect();
                mark_storage_entries(&mut structure.entries, &hosts);
                link_source_objects(&mut structure.entries, &hosts);
            }
            structure
                .entries
                .sort_by_key(|entry| entry.class.draw_order());
            structure.interior_count = structure
                .entries
                .iter()
                .filter(|entry| entry.class.interior())
                .count();
            if structure.piece_count == 0 {
                structure.piece_count = structure.entries.len();
            }
            update_structure_bounds(structure);
        }

        // Freestanding pieces (thermal plants, transmitters,
        // floodlights, exterior growbeds and the like) and
        // standalone storage belong to no base or vehicle, so no
        // structure above represents them. Draw each catalogue
        // footprint under Floor Plans, gated by Freestanding
        // Pieces or Storage respectively, with the exact-position
        // marker fallback when no shape is imported.
        if let Some(pieces) = catalogue {
            let mut standalone = Vec::new();
            for object in &objects {
                if !object.active
                    || object.stored
                    || object.attached
                    // An owner that is not a structure does not
                    // veto standalone display; the ancestor
                    // structure match below still excludes
                    // pieces inside a base or vehicle.
                    || object
                        .owner_id
                        .as_deref()
                        .is_some_and(|owner| structure_ids.contains(owner))
                    || self.represented_objects.contains(&object.index)
                    || structure_ids.contains(object.id.as_str())
                    || owner_structure(object).is_some()
                    || !is_player_built_object(object)
                    || container_subhost_ids.contains(&object.id)
                    || is_subhost(object, &object_by_id)
                {
                    continue;
                }
                let Some(piece) = find_piece(pieces, &object.tech) else {
                    continue;
                };
                if piece.is_cell() || piece.occupancy == "wall" {
                    continue;
                }
                let polygons = catalogue_polygons_world(
                    &piece.floorplan,
                    object.position,
                    object.rotation,
                    object.scale,
                );
                let missing_shape = polygons.is_empty();
                let mut entry = GeometryEntry {
                    name: piece.display_label(),
                    tech: object.tech.clone(),
                    class: EntryClass::Exterior,
                    polygons,
                    triangles: Vec::new(),
                    position: object.position,
                    y_range: [object.position[1], object.position[1]],
                    level: None,
                    deck: None,
                    source_object_index: Some(object.index),
                    source_object_id: (!object.id.is_empty()).then(|| object.id.clone()),
                    placement_id: None,
                    attachment_id: None,
                    category: piece.category.clone(),
                    icon: piece.icon.clone(),
                    integrity: piece.integrity,
                    power: piece.power.clone(),
                    missing_shape,
                    storage: object.is_storage(),
                };
                entry.finish();
                self.represented_objects.insert(object.index);
                let mut structure = Structure {
                    id: object.id.clone(),
                    kind: "Constructable".to_owned(),
                    tech: object.tech.clone(),
                    label: piece.display_label(),
                    custom_name: object.custom_name.clone(),
                    class_id: object.class_id.clone(),
                    health: object.state["health"].as_f64().filter(|v| v.is_finite()),
                    energy: object.state["energy"]
                        .as_f64()
                        .filter(|v| v.is_finite())
                        .map(|energy| {
                            (
                                energy,
                                object.state["max_energy"]
                                    .as_f64()
                                    .filter(|v| v.is_finite()),
                            )
                        }),
                    position: object.position,
                    rotation: object.rotation,
                    scale: object.scale,
                    parent_id: object.parent_id.clone(),
                    owner_id: object.owner_id.clone(),
                    inventory: Vec::new(),
                    modules: Vec::new(),
                    layer: object.layer,
                    plan: None,
                    warnings: Vec::new(),
                    unsupported_count: 0,
                    piece_count: 1,
                    interior_count: 0,
                    entries: vec![entry],
                    storage: object.is_storage(),
                    bounds_xz: [
                        object.position[0],
                        object.position[2],
                        object.position[0],
                        object.position[2],
                    ],
                    y_range: [object.position[1], object.position[1]],
                    missing_footprint: missing_shape,
                };
                update_structure_bounds(&mut structure);
                standalone.push(structure);
            }
            self.structures.extend(standalone);
        }
    }
}

fn update_structure_bounds(structure: &mut Structure) {
    let mut bounds = [
        structure.position[0],
        structure.position[2],
        structure.position[0],
        structure.position[2],
    ];
    let mut y_range = [structure.position[1], structure.position[1]];
    for entry in &structure.entries {
        bounds[0] = bounds[0].min(entry.position[0]);
        bounds[1] = bounds[1].min(entry.position[2]);
        bounds[2] = bounds[2].max(entry.position[0]);
        bounds[3] = bounds[3].max(entry.position[2]);
        y_range[0] = y_range[0].min(entry.y_range[0]);
        y_range[1] = y_range[1].max(entry.y_range[1]);
        for point in entry
            .polygons
            .iter()
            .flat_map(|polygon| polygon.exterior.iter())
        {
            bounds[0] = bounds[0].min(point[0]);
            bounds[1] = bounds[1].min(point[2]);
            bounds[2] = bounds[2].max(point[0]);
            bounds[3] = bounds[3].max(point[2]);
            y_range[0] = y_range[0].min(point[1]);
            y_range[1] = y_range[1].max(point[1]);
        }
    }
    structure.bounds_xz = bounds;
    structure.y_range = y_range;
}

/// A freestanding piece: a player-built constructable standing
/// on its own in the world, defined from the save structure
/// rather than a piece list. The save reader records
/// `owner_id` as the nearest strict base, vehicle or Lifepod
/// ancestor, so a piece with no owner and no parent chain into
/// a known structure is freestanding (a thermal plant, solar
/// panel, floodlight, exterior growbed or power transmitter
/// placed away from a base). Interior modules and structural
/// pieces of a base, and fittings inside a vehicle or Lifepod,
/// all carry that owner and are excluded. Storage-classified
/// pieces are excluded here even when they stand alone (a
/// standalone locker, filtration machine or alien
/// containment): they follow the Storage toggle instead.
pub(crate) fn is_freestanding_piece(
    object: &SaveObject,
    structure_ids: &HashSet<String>,
    parent_of: &HashMap<&str, Option<&str>>,
) -> bool {
    if !object.active
        || object.stored
        || object.attached
        || object.is_storage()
        || !is_player_built_object(object)
        // Only a structure owner vetoes freestanding; a
        // non-structure owner link does not, and the parent
        // chain check below still excludes vehicle/base pieces.
        || object
            .owner_id
            .as_deref()
            .is_some_and(|owner| structure_ids.contains(owner))
        || structure_ids.contains(object.id.as_str())
    {
        return false;
    }
    // Belt and braces for a snapshot whose owner link is
    // missing: a parent chain into a base plan, vehicle or
    // Lifepod structure is not freestanding either.
    let mut current = object.parent_id.as_deref();
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if structure_ids.contains(id) {
            return false;
        }
        if !seen.insert(id) {
            break;
        }
        current = parent_of.get(id).copied().flatten();
    }
    true
}

fn freestanding_object_indexes(objects: &[SaveObject], structures: &[Structure]) -> HashSet<usize> {
    let structure_ids: HashSet<String> = structures
        .iter()
        .map(|structure| structure.id.clone())
        .filter(|id| !id.is_empty())
        .collect();
    let parent_of: HashMap<&str, Option<&str>> = objects
        .iter()
        .filter(|object| !object.id.is_empty())
        .map(|object| (object.id.as_str(), object.parent_id.as_deref()))
        .collect();
    objects
        .iter()
        .filter(|object| is_freestanding_piece(object, &structure_ids, &parent_of))
        .map(|object| object.index)
        .collect()
}

/// A container sub-host of another saved piece: no Constructable
/// component of its own, and an ancestor carrying the same
/// TechType (the save reader derives the sub-host's tech from
/// that ancestor). It belongs to the host piece's floor-plan
/// entry and never draws its own.
fn is_subhost(object: &SaveObject, object_by_id: &HashMap<&str, &SaveObject>) -> bool {
    if object
        .components
        .iter()
        .any(|component| component == "Constructable" || component == "ConstructableBase")
    {
        return false;
    }
    let mut current = object.parent_id.as_deref();
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            break;
        }
        let Some(parent) = object_by_id.get(id) else {
            break;
        };
        if tech_matches(&parent.tech, &object.tech) {
            return true;
        }
        current = parent.parent_id.as_deref();
    }
    false
}

/// Container sub-hosts proven by the snapshot's container
/// records. Each record carries its host object id, the tech
/// the save reader derived for that host, a planter flag for
/// alien-containment plant beds, and the host's full ancestor
/// chain — including intermediate nodes that are not map
/// objects, which is where the parent walk in `is_subhost`
/// breaks. A container host is a sub-host when it is a
/// planter, or when an ancestor is a map object or another
/// container host carrying the same tech: the reader derives
/// a sub-host's tech from its host piece (containment
/// planter, scanner-room storage, filtration child), while a
/// piece's own container sits under a different-tech ancestor
/// (a locker in a base or Lifepod, a built-in Cyclops locker,
/// a vehicle storage module), so those stay pieces. No
/// TechType or class list is consulted.
fn container_subhost_ids(snapshot: &Value, objects: &[SaveObject]) -> HashSet<String> {
    let records: Vec<&Value> = snapshot["containers"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    let object_tech: HashMap<&str, &str> = objects
        .iter()
        .filter(|object| !object.id.is_empty())
        .map(|object| (object.id.as_str(), object.tech.as_str()))
        .collect();
    let container_tech: HashMap<&str, &str> = records
        .iter()
        .filter_map(|record| {
            let host = record["host_id"].as_str().filter(|id| !id.is_empty())?;
            Some((host, record["tech"].as_str().unwrap_or_default()))
        })
        .collect();
    records
        .iter()
        .filter_map(|record| {
            let host = record["host_id"].as_str().filter(|id| !id.is_empty())?;
            let tech = record["tech"].as_str().unwrap_or_default();
            let planter = record["planter"].as_bool() == Some(true);
            let same_tech_ancestor = record["ancestor_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|ancestor| *ancestor != host)
                .any(|ancestor| {
                    object_tech
                        .get(ancestor)
                        .is_some_and(|ancestor_tech| tech_matches(tech, ancestor_tech))
                        || container_tech
                            .get(ancestor)
                            .is_some_and(|ancestor_tech| tech_matches(tech, ancestor_tech))
                });
            (planter || same_tech_ancestor).then(|| host.to_owned())
        })
        .collect()
}

fn is_player_built_object(object: &SaveObject) -> bool {
    object
        .components
        .iter()
        .any(|component| component == "Constructable" || component == "ConstructableBase")
        || matches!(object.kind.as_str(), "Base / constructed" | "Storage")
        || object.category == "Base / constructed"
}

/// Saved-base floor plan from the shared composer used by Saved
/// Bases/Base Sharing/planner preview, transformed to world space.
/// Authored collars and corridor-cap clipping match the preview;
/// join bridges and vertical diamonds are off everywhere by
/// default, so no bridge rectangle or diamond is composed here.
/// The map only adds its world transform, depth/level dimming
/// and LOD, which stay as they were.
/// Interiors are composed once and gated at paint time by class, so
/// toggling Show Interior never recomposes.
fn compose_base_entries(
    structure: &Structure,
    plan: &BasePlan,
    pieces: &PieceCatalog,
    floorplan_version: u64,
) -> Vec<GeometryEntry> {
    let composed = base_floorplan::compose(
        pieces,
        &plan.placements,
        &plan.attachments,
        &plan.free_placements,
        true,
        floorplan_version,
    );
    let mut entries = Vec::with_capacity(composed.entries.len() + composed.joins.len());
    for entry in &composed.entries {
        let class = match entry.class {
            FloorplanClass::Structural => EntryClass::Structural,
            FloorplanClass::Exterior => EntryClass::Exterior,
            FloorplanClass::Interior => EntryClass::Interior,
        };
        let polygons = world_polygons(structure, &entry.polygons, entry.position[1]);
        let missing_shape = entry.missing_shape || polygons.is_empty();
        entries.push(world_entry(
            structure,
            entry.name.clone(),
            entry.tech.clone(),
            class,
            polygons,
            entry.position,
            &entry.levels,
            missing_shape,
            Some(entry),
        ));
    }
    for join in &composed.joins {
        if join.vertical {
            continue;
        }
        // Authored collars from both sides only: no synthetic
        // bridge rectangle, matching normal floor-plan rendering.
        let polygons = world_polygons(structure, &join.collar, join.position[1]);
        if polygons.is_empty() {
            continue;
        }
        entries.push(world_entry(
            structure,
            structure.label.clone(),
            String::new(),
            EntryClass::Join,
            polygons,
            join.position,
            &join.levels,
            false,
            None,
        ));
    }
    entries
}

fn world_point(structure: &Structure, local: [f32; 3]) -> [f32; 3] {
    transform_point(
        local,
        structure.position,
        structure.rotation,
        structure.scale,
    )
}

fn world_polygons(
    structure: &Structure,
    local: &base_floorplan::Polygons,
    local_y: f32,
) -> Vec<Polygon> {
    local
        .iter()
        .map(|(exterior, holes)| Polygon {
            exterior: exterior
                .iter()
                .map(|point| world_point(structure, [point[0], local_y, point[1]]))
                .collect(),
            holes: holes
                .iter()
                .map(|hole| {
                    hole.iter()
                        .map(|point| world_point(structure, [point[0], local_y, point[1]]))
                        .collect()
                })
                .collect(),
        })
        .filter(|polygon| polygon.exterior.len() >= 3)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn world_entry(
    structure: &Structure,
    name: String,
    tech: String,
    class: EntryClass,
    polygons: Vec<Polygon>,
    local_position: [f32; 3],
    levels: &BTreeSet<i32>,
    missing_shape: bool,
    piece: Option<&base_floorplan::Entry>,
) -> GeometryEntry {
    let position = world_point(structure, local_position);
    let y_range = if levels.is_empty() {
        [position[1], position[1]]
    } else {
        let low_level = *levels.iter().next().unwrap() as f32;
        let high_level = *levels.iter().next_back().unwrap() as f32;
        let low = world_point(
            structure,
            [
                local_position[0],
                low_level * CELL_SIZE[1] - CELL_SIZE[1] * 0.5,
                local_position[2],
            ],
        )[1];
        let high = world_point(
            structure,
            [
                local_position[0],
                high_level * CELL_SIZE[1] + CELL_SIZE[1] * 0.5,
                local_position[2],
            ],
        )[1];
        [low.min(high), low.max(high)]
    };
    let mut entry = GeometryEntry {
        name,
        tech,
        class,
        polygons,
        triangles: Vec::new(),
        position,
        y_range,
        level: levels.iter().next().copied(),
        deck: None,
        source_object_index: None,
        source_object_id: None,
        placement_id: piece.and_then(|piece| piece.placement_id),
        attachment_id: piece.and_then(|piece| piece.attachment_id),
        category: piece.map_or_else(Vec::new, |piece| piece.identity.category.clone()),
        icon: piece.map_or_else(String::new, |piece| piece.identity.icon.clone()),
        integrity: piece.map_or(0.0, |piece| piece.identity.integrity),
        power: piece.map_or(Value::Null, |piece| piece.identity.power.clone()),
        missing_shape,
        storage: false,
    };
    entry.finish();
    entry
}

/// Deck names arrive as joined raw room enum names
/// ("Helm, BuildRoom, ..."); space them for display.
fn spaced_deck_names(raw: &str) -> String {
    raw.split(',')
        .map(|name| {
            let name = name.trim();
            let mut spaced = String::new();
            for (index, ch) in name.char_indices() {
                if index > 0 && ch.is_uppercase() {
                    spaced.push(' ');
                }
                spaced.push(ch);
            }
            spaced
        })
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

fn compose_structure_entries(structure: &Structure, record: &Value) -> Vec<GeometryEntry> {
    let footprint = record.get("footprint").unwrap_or(record);
    let mut entries = Vec::new();
    if let Some(decks) = footprint["decks"].as_array() {
        for deck in decks {
            let deck_name = spaced_deck_names(&string_field(deck, &["name"]));
            let level = deck["level"].as_i64().map(|level| level as i32);
            let y_range = vec2(&deck["y_range"]);
            let polygons = imported_polygons(deck, structure, [0.0; 3], identity(), [1.0; 3]);
            if !polygons.is_empty() {
                entries.push(imported_entry(
                    structure,
                    structure.label.clone(),
                    structure.tech.clone(),
                    EntryClass::Deck,
                    polygons,
                    y_range,
                    level,
                    (!deck_name.is_empty()).then_some(deck_name.clone()),
                ));
            }
            for interior in deck["interior"].as_array().into_iter().flatten() {
                entries.push(imported_interior_entry(
                    structure,
                    interior,
                    level,
                    (!deck_name.is_empty()).then_some(deck_name.clone()),
                ));
            }
        }
    }
    if entries
        .iter()
        .all(|entry| entry.class == EntryClass::Interior)
    {
        let polygons = imported_polygons(footprint, structure, [0.0; 3], identity(), [1.0; 3]);
        if !polygons.is_empty() {
            entries.insert(
                0,
                imported_entry(
                    structure,
                    structure.label.clone(),
                    structure.tech.clone(),
                    EntryClass::Deck,
                    polygons,
                    vec2(&footprint["y_range"]),
                    None,
                    None,
                ),
            );
        }
    }
    for interior in footprint["interior"].as_array().into_iter().flatten() {
        entries.push(imported_interior_entry(structure, interior, None, None));
    }
    collect_arm_entries(structure, &record["arms"], &mut entries);
    if record.get("arms").is_none() {
        collect_arm_entries(structure, &footprint["arms"], &mut entries);
    }
    entries.retain(|entry| !entry.polygons.is_empty() || entry.missing_shape);
    entries
}

fn imported_interior_entry(
    structure: &Structure,
    interior: &Value,
    level: Option<i32>,
    deck: Option<String>,
) -> GeometryEntry {
    let position = vec3(&interior["position"]).unwrap_or([0.0; 3]);
    let rotation = rotation(&interior["rotation"]);
    let scale = scale(&interior["scale"]);
    let polygons = imported_polygons(interior, structure, position, rotation, scale);
    let name = string_field(interior, &["name", "tech"]);
    let tech = string_field(interior, &["tech"]);
    let mut entry = imported_entry(
        structure,
        if name.is_empty() { tech.clone() } else { name },
        tech,
        EntryClass::Interior,
        polygons,
        vec2(&interior["y_range"]),
        level,
        deck,
    );
    entry.position = transform_point(
        position,
        structure.position,
        structure.rotation,
        structure.scale,
    );
    entry.missing_shape = entry.polygons.is_empty();
    entry.finish();
    entry
}

#[allow(clippy::too_many_arguments)]
fn imported_entry(
    structure: &Structure,
    name: String,
    tech: String,
    class: EntryClass,
    polygons: Vec<Polygon>,
    local_y_range: Option<[f32; 2]>,
    level: Option<i32>,
    deck: Option<String>,
) -> GeometryEntry {
    let y_range = local_y_range.map_or([structure.position[1], structure.position[1]], |range| {
        let low = transform_point(
            [0.0, range[0], 0.0],
            structure.position,
            structure.rotation,
            structure.scale,
        )[1];
        let high = transform_point(
            [0.0, range[1], 0.0],
            structure.position,
            structure.rotation,
            structure.scale,
        )[1];
        [low.min(high), low.max(high)]
    });
    let missing_shape = polygons.is_empty();
    let mut entry = GeometryEntry {
        name,
        tech,
        class,
        polygons,
        triangles: Vec::new(),
        position: structure.position,
        y_range,
        level,
        deck,
        source_object_index: None,
        source_object_id: None,
        placement_id: None,
        attachment_id: None,
        category: Vec::new(),
        icon: String::new(),
        integrity: 0.0,
        power: Value::Null,
        missing_shape,
        storage: false,
    };
    entry.finish();
    entry
}

fn collect_arm_entries(structure: &Structure, arms: &Value, entries: &mut Vec<GeometryEntry>) {
    // Imported arms are variants keyed by exact TechType and side.
    // A module record's slot selects the side, so a single equipped
    // arm draws on its real side; legacy string modules carry no
    // slot, so only a matched pair may draw both sides.
    let Some(map) = arms.as_object() else {
        return;
    };
    let mut drawn: Vec<(String, &'static str)> = Vec::new();
    let mut push_arm =
        |entries: &mut Vec<GeometryEntry>, tech: &str, side: &'static str, name: &str| {
            if drawn
                .iter()
                .any(|(drawn_tech, drawn_side)| drawn_tech == tech && *drawn_side == side)
            {
                return;
            }
            let Some(record) = map.get(tech).and_then(|sides| sides.get(side)) else {
                return;
            };
            let position = vec3(&record["position"]).unwrap_or([0.0; 3]);
            let polygons = imported_polygons(
                record,
                structure,
                position,
                rotation(&record["rotation"]),
                scale(&record["scale"]),
            );
            if polygons.is_empty() {
                return;
            }
            drawn.push((tech.to_owned(), side));
            let mut entry = imported_entry(
                structure,
                if name.is_empty() {
                    tech.to_owned()
                } else {
                    name.to_owned()
                },
                tech.to_owned(),
                EntryClass::Exterior,
                polygons,
                vec2(&record["y_range"]),
                None,
                None,
            );
            entry.position = transform_point(
                position,
                structure.position,
                structure.rotation,
                structure.scale,
            );
            entry.finish();
            entries.push(entry);
        };
    for module in &structure.modules {
        let side = match module.slot.as_str() {
            "ExosuitArmLeft" => Some("left"),
            "ExosuitArmRight" => Some("right"),
            _ => None,
        };
        if let Some(side) = side {
            push_arm(entries, &module.tech, side, &module.name);
        }
    }
    // Legacy string modules: tech only, no slot identity.
    let mut legacy_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for module in structure
        .modules
        .iter()
        .filter(|module| module.slot.is_empty())
    {
        *legacy_counts.entry(module.tech.as_str()).or_default() += 1;
    }
    for (tech, count) in legacy_counts {
        if count >= 2 {
            let name = structure
                .modules
                .iter()
                .find(|module| module.tech == tech)
                .map(|module| module.name.as_str())
                .unwrap_or(tech);
            push_arm(entries, tech, "left", name);
            push_arm(entries, tech, "right", name);
        }
    }
}

fn imported_polygons(
    record: &Value,
    structure: &Structure,
    local_position: [f32; 3],
    local_rotation: [f32; 4],
    local_scale: [f32; 3],
) -> Vec<Polygon> {
    let Some(polygons_value) = record.get("polygons") else {
        return Vec::new();
    };
    let mut polygons = parse_polygons(polygons_value);
    let holes = record.get("holes").map(parse_rings).unwrap_or_default();
    for hole in holes {
        let probe = hole.first().copied().unwrap_or([0.0, 0.0]);
        let index = polygons
            .iter()
            .position(|polygon| point_in_ring(probe, &polygon.exterior))
            .unwrap_or(0);
        if let Some(polygon) = polygons.get_mut(index) {
            polygon.holes.push(hole);
        }
    }
    let y = vec2(&record["y_range"])
        .map(|range| (range[0] + range[1]) * 0.5)
        .unwrap_or(0.0);
    polygons
        .into_iter()
        .map(|polygon| Polygon {
            exterior: polygon
                .exterior
                .into_iter()
                .map(|point| {
                    imported_point(
                        point,
                        y,
                        local_position,
                        local_rotation,
                        local_scale,
                        structure,
                    )
                })
                .collect(),
            holes: polygon
                .holes
                .into_iter()
                .map(|hole| {
                    hole.into_iter()
                        .map(|point| {
                            imported_point(
                                point,
                                y,
                                local_position,
                                local_rotation,
                                local_scale,
                                structure,
                            )
                        })
                        .collect()
                })
                .collect(),
        })
        .filter(|polygon| polygon.exterior.len() >= 3)
        .collect()
}

fn imported_point(
    point: [f32; 2],
    y: f32,
    local_position: [f32; 3],
    local_rotation: [f32; 4],
    local_scale: [f32; 3],
    structure: &Structure,
) -> [f32; 3] {
    let scaled = [
        point[0] * local_scale[0],
        y * local_scale[1],
        point[1] * local_scale[2],
    ];
    let rotated = rotate_quaternion(scaled, local_rotation);
    let local = [
        rotated[0] + local_position[0],
        rotated[1] + local_position[1],
        rotated[2] + local_position[2],
    ];
    transform_point(
        local,
        structure.position,
        structure.rotation,
        structure.scale,
    )
}

#[derive(Clone, Debug, Default)]
struct Polygon2 {
    exterior: Vec<[f32; 2]>,
    holes: Vec<Vec<[f32; 2]>>,
}

fn parse_polygons(value: &Value) -> Vec<Polygon2> {
    if let Some(items) = value.as_array() {
        if is_ring(value) {
            return vec![Polygon2 {
                exterior: parse_ring(value),
                holes: Vec::new(),
            }];
        }
        let mut polygons = Vec::new();
        for item in items {
            if is_ring(item) {
                polygons.push(Polygon2 {
                    exterior: parse_ring(item),
                    holes: Vec::new(),
                });
            } else if item.is_object() {
                let exterior = item
                    .get("exterior")
                    .or_else(|| item.get("points"))
                    .or_else(|| item.get("ring"))
                    .map(parse_ring)
                    .unwrap_or_default();
                if exterior.len() >= 3 {
                    polygons.push(Polygon2 {
                        exterior,
                        holes: item.get("holes").map(parse_rings).unwrap_or_default(),
                    });
                }
            }
        }
        return polygons
            .into_iter()
            .filter(|polygon| polygon.exterior.len() >= 3)
            .collect();
    }
    Vec::new()
}

fn parse_rings(value: &Value) -> Vec<Vec<[f32; 2]>> {
    if is_ring(value) {
        return vec![parse_ring(value)];
    }
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| is_ring(item))
        .map(parse_ring)
        .filter(|ring| ring.len() >= 3)
        .collect()
}

fn is_ring(value: &Value) -> bool {
    value.as_array().is_some_and(|items| {
        !items.is_empty()
            && items.iter().all(|item| {
                item.as_array().is_some_and(|point| {
                    point.len() >= 2
                        && point[0].as_f64().is_some_and(|value| value.is_finite())
                        && point[1].as_f64().is_some_and(|value| value.is_finite())
                })
            })
    })
}

fn parse_ring(value: &Value) -> Vec<[f32; 2]> {
    let mut ring: Vec<[f32; 2]> = value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|point| Some([point[0].as_f64()? as f32, point[1].as_f64()? as f32]))
        .filter(|point| point.iter().all(|value| value.is_finite()))
        .collect();
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    ring
}

fn catalogue_polygons_world(
    record: &Floorplan,
    position: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
) -> Vec<Polygon> {
    if !record.is_valid() || normalize_quaternion(rotation).is_none() {
        return Vec::new();
    }
    let centre_y = (record.y_bounds[0] + record.y_bounds[1]) * 0.5;
    record
        .polygons
        .iter()
        .map(|polygon| Polygon {
            exterior: polygon
                .exterior
                .iter()
                .map(|point| {
                    transform_point([point[0], centre_y, point[1]], position, rotation, scale)
                })
                .collect(),
            holes: polygon
                .holes
                .iter()
                .map(|hole| {
                    hole.iter()
                        .map(|point| {
                            transform_point(
                                [point[0], centre_y, point[1]],
                                position,
                                rotation,
                                scale,
                            )
                        })
                        .collect()
                })
                .collect(),
        })
        .collect()
}

pub(crate) fn transform_point(
    point: [f32; 3],
    origin: [f32; 3],
    rotation: [f32; 4],
    scale: [f32; 3],
) -> [f32; 3] {
    let scaled = [
        point[0] * scale[0],
        point[1] * scale[1],
        point[2] * scale[2],
    ];
    let rotated = rotate_quaternion(scaled, rotation);
    [
        rotated[0] + origin[0],
        rotated[1] + origin[1],
        rotated[2] + origin[2],
    ]
}

fn identity() -> [f32; 4] {
    [0.0, 0.0, 0.0, 1.0]
}

fn rotation(value: &Value) -> [f32; 4] {
    let Some(items) = value.as_array() else {
        return identity();
    };
    let values: Vec<f32> = items
        .iter()
        .filter_map(|item| item.as_f64().map(|value| value as f32))
        .collect();
    if values.len() == 4 {
        normalize_quaternion([values[0], values[1], values[2], values[3]]).unwrap_or_else(identity)
    } else if values.len() == 3 {
        // Euler degrees, XYZ order. Snapshot contract uses
        // quaternions; this only tolerates imported interior records.
        let x = crate::base_planner_rules::axis_angle_quaternion([1.0, 0.0, 0.0], values[0]);
        let y = crate::base_planner_rules::axis_angle_quaternion([0.0, 1.0, 0.0], values[1]);
        let z = crate::base_planner_rules::axis_angle_quaternion([0.0, 0.0, 1.0], values[2]);
        multiply_quaternions(multiply_quaternions(y, x), z)
    } else {
        identity()
    }
}

fn scale(value: &Value) -> [f32; 3] {
    if let Some(number) = value.as_f64() {
        let number = number as f32;
        return if number.is_finite() && number != 0.0 {
            [number; 3]
        } else {
            [1.0; 3]
        };
    }
    vec3(value)
        .map(|scale| {
            scale.map(|value| {
                if value.is_finite() && value != 0.0 {
                    value
                } else {
                    1.0
                }
            })
        })
        .unwrap_or([1.0; 3])
}

fn vec3(value: &Value) -> Option<[f32; 3]> {
    let items = value.as_array()?;
    if items.len() < 3 {
        return None;
    }
    let point = [
        items[0].as_f64()? as f32,
        items[1].as_f64()? as f32,
        items[2].as_f64()? as f32,
    ];
    point
        .iter()
        .all(|value| value.is_finite() && value.abs() <= 100_000.0)
        .then_some(point)
}

fn vec2(value: &Value) -> Option<[f32; 2]> {
    let items = value.as_array()?;
    if items.len() < 2 {
        return None;
    }
    let point = [items[0].as_f64()? as f32, items[1].as_f64()? as f32];
    point.iter().all(|value| value.is_finite()).then_some(point)
}

fn id_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn string_field(value: &Value, fields: &[&str]) -> String {
    fields
        .iter()
        .find_map(|field| value[*field].as_str())
        .unwrap_or_default()
        .to_owned()
}

fn string_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| match item {
            Value::String(text) if !text.is_empty() => Some(text.clone()),
            Value::Object(_) => ["name", "tech", "label", "id"]
                .iter()
                .find_map(|field| item[*field].as_str())
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
            _ => None,
        })
        .collect()
}

fn module_list(value: &Value) -> Vec<Module> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| match item {
            Value::Object(_) => {
                let tech = string_field(item, &["tech"]);
                let name = string_field(item, &["name", "label"]);
                if tech.is_empty() && name.is_empty() {
                    return None;
                }
                Some(Module {
                    slot: string_field(item, &["slot"]),
                    id: string_field(item, &["id"]),
                    state: item["state"].clone(),
                    tech: if tech.is_empty() { name.clone() } else { tech },
                    name: if name.is_empty() {
                        string_field(item, &["tech"])
                    } else {
                        name
                    },
                })
            }
            // Legacy snapshots stored display strings only.
            Value::String(text) if !text.is_empty() => Some(Module {
                slot: String::new(),
                id: String::new(),
                state: Value::Null,
                tech: text.clone(),
                name: text.clone(),
            }),
            _ => None,
        })
        .collect()
}

pub(crate) fn parse_ping_icons(
    document: Option<&Value>,
) -> (BTreeMap<String, PingIcon>, HashSet<String>) {
    let mut icons = BTreeMap::new();
    let missing_optional = document
        .map(|document| string_list(&document["missing_optional"]))
        .unwrap_or_default()
        .into_iter()
        .collect();
    let Some(map) = document.and_then(|document| document["icons"].as_object()) else {
        return (icons, missing_optional);
    };
    for (ping_type, record) in map {
        let file = string_field(record, &["file", "path", "image"]);
        if file.is_empty() {
            continue;
        }
        icons.insert(
            ping_type.clone(),
            PingIcon {
                file,
                width: record["width"].as_u64().unwrap_or(0) as u32,
                height: record["height"].as_u64().unwrap_or(0) as u32,
            },
        );
    }
    (icons, missing_optional)
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3)
        .map(|axis| (a[axis] - b[axis]).powi(2))
        .sum::<f32>()
        .sqrt()
}

pub(crate) fn point_in_polygon(point: [f32; 2], polygon: &Polygon) -> bool {
    let exterior: Vec<[f32; 2]> = polygon
        .exterior
        .iter()
        .map(|point| [point[0], point[2]])
        .collect();
    if !point_in_ring(point, &exterior) {
        return false;
    }
    !polygon.holes.iter().any(|hole| {
        let hole: Vec<[f32; 2]> = hole.iter().map(|point| [point[0], point[2]]).collect();
        point_in_ring(point, &hole)
    })
}

fn point_in_ring(point: [f32; 2], ring: &[[f32; 2]]) -> bool {
    if ring.len() < 3 {
        return false;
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

/// Exact slab decomposition for a simple polygon with holes. Between
/// consecutive vertex Z values, edge crossings keep their order, so
/// paired crossings form exact trapezoids. This preserves holes
/// without filling them or inventing a convex hull.
fn triangulate_polygon(polygon: &Polygon) -> Vec<[[f32; 2]; 3]> {
    let rings: Vec<Vec<[f32; 2]>> = std::iter::once(&polygon.exterior)
        .chain(polygon.holes.iter())
        .map(|ring| ring.iter().map(|point| [point[0], point[2]]).collect())
        .filter(|ring: &Vec<[f32; 2]>| ring.len() >= 3)
        .collect();
    if rings.is_empty() {
        return Vec::new();
    }
    let mut zs: Vec<f32> = rings
        .iter()
        .flatten()
        .map(|point| point[1])
        .filter(|value| value.is_finite())
        .collect();
    zs.sort_by(f32::total_cmp);
    zs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    let mut triangles = Vec::new();
    for slab in zs.windows(2) {
        let (z0, z1) = (slab[0], slab[1]);
        if z1 - z0 < 1e-7 {
            continue;
        }
        let mid = (z0 + z1) * 0.5;
        let mut crossings: Vec<(f32, f32, f32)> = Vec::new();
        for ring in &rings {
            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                if (a[1] <= mid && b[1] > mid) || (b[1] <= mid && a[1] > mid) {
                    let at = |z: f32| a[0] + (z - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
                    crossings.push((at(mid), at(z0), at(z1)));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        for pair in crossings.as_chunks::<2>().0 {
            let (left, right) = (pair[0], pair[1]);
            if right.0 - left.0 < 1e-7 {
                continue;
            }
            let quad = [[left.1, z0], [right.1, z0], [right.2, z1], [left.2, z1]];
            triangles.push([quad[0], quad[1], quad[2]]);
            triangles.push([quad[0], quad[2], quad[3]]);
        }
    }
    triangles
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshot_parsing_keeps_structures_signals_and_free_placements() {
        let snapshot = json!({
            "base_plans": [{
                "id": "base-1", "name": "Home",
                "plan": {
                    "placements": [{"id": 1, "tech": "BaseRoom", "position": [0,0,0], "yaw": 0}],
                    "attachments": [],
                    "free_placements": [{"id": 2, "tech": "Chair", "position": [1,0,2], "rotation": [0,0,0,1]}]
                },
                "world_origin": [10, -20, 30],
                "world_rotation": [0, std::f32::consts::FRAC_1_SQRT_2, 0, std::f32::consts::FRAC_1_SQRT_2],
                "world_scale": [1,1,1],
                "warnings": [], "unsupported_count": 0
            }],
            "structures": [{
                "id": "moth-1", "kind": "Seamoth", "tech": "Seamoth",
                "name": "Seamoth", "custom_name": "Peeper",
                "position": [1,2,3], "rotation": [0,0,0,1], "scale": [1,1,1],
                "parent_id": "cyclops-1", "owner_id": "cyclops-1",
                "inventory": ["Battery"],
                "modules": [{"slot": "SeamothModule1", "tech": "SeamothSolarCharge", "name": "Seamoth Solar Charger"}]
            }],
            "map_objects": [{
                "id": "chair-1", "parent_id": "base-1", "owner_id": "base-1",
                "tech": "Chair", "name": "Chair", "category": "Base / constructed",
                "object_kind": "Base / constructed", "position": [12,-20,29],
                "rotation": [0,0,0,1], "scale": [1,1,1], "active": true,
                "stored": false, "attached": false, "components": ["Constructable"]
            }],
            "signals": [{
                "id": "signal-1", "guid": "guid-1", "owner_id": "moth-1",
                "ping_type": "Seamoth", "ping_type_value": 2, "label": "Peeper",
                "position": [1,2,3], "color_index": 4, "visible": false,
                "display_in_manager": true, "source": "scene"
            }]
        });
        let mut cache = Cache::default();
        cache.set_snapshot(Some(&snapshot), |_| MapLayer::Surface);
        assert_eq!(cache.structures.len(), 2);
        assert_eq!(
            cache.structures[0]
                .plan
                .as_ref()
                .unwrap()
                .free_placements
                .len(),
            1
        );
        assert_eq!(cache.structures[1].label, "Peeper");
        assert_eq!(cache.structures[1].owner_id.as_deref(), Some("cyclops-1"));
        assert_eq!(
            cache.structures[1].modules,
            vec![Module {
                slot: "SeamothModule1".into(),
                id: String::new(),
                state: Value::Null,
                tech: "SeamothSolarCharge".into(),
                name: "Seamoth Solar Charger".into(),
            }]
        );
        assert_eq!(cache.signals[0].color_index, 4);
        assert!(!cache.signals[0].visible);
        assert_eq!(cache.objects[0].owner_id.as_deref(), Some("base-1"));
    }

    #[test]
    fn freestanding_pieces_are_ownerless_constructables_except_storage() {
        // Guardrail for the Freestanding Pieces definition: only
        // a player-built constructable with no base, vehicle or
        // Lifepod owner counts. Base interior/structural pieces
        // and vehicle fittings carry that owner; standalone
        // storage follows Storage instead.
        let object = |id: &str, tech: &str, kind: &str, owner: Option<&str>| {
            json!({
                "id": id, "parent_id": owner, "owner_id": owner,
                "tech": tech, "name": tech, "category": kind,
                "object_kind": kind, "position": [0,0,0],
                "rotation": [0,0,0,1], "scale": [1,1,1],
                "active": true, "stored": false, "attached": false,
                "components": ["Constructable"]
            })
        };
        let snapshot = json!({
            "base_plans": [{
                "id": "base-1", "name": "Home",
                "plan": {"placements": [], "attachments": [], "free_placements": []},
                "world_origin": [0,0,0], "world_rotation": [0,0,0,1],
                "world_scale": [1,1,1], "warnings": [], "unsupported_count": 0
            }],
            "structures": [{
                "id": "cyclops-1", "kind": "Cyclops", "tech": "Cyclops",
                "name": "Cyclops", "position": [0,0,0],
                "rotation": [0,0,0,1], "scale": [1,1,1]
            }],
            "map_objects": [
                object("thermal", "ThermalPlant", "Base / constructed", None),
                object("growbed", "FarmingTray", "Base / constructed", None),
                object("fabricator", "Fabricator", "Base / constructed", Some("base-1")),
                object("room", "BaseRoom", "Base / constructed", Some("base-1")),
                object("cyclops-fabricator", "Fabricator", "Base / constructed", Some("cyclops-1")),
                object("locker", "Locker", "Storage", None),
                object("filtration", "BaseFiltrationMachine", "Storage", None),
                object("base-locker", "Locker", "Storage", Some("base-1")),
                // A non-structure owner link does not veto
                // freestanding display.
                object("thermal-2", "ThermalPlant", "Base / constructed", Some("inner-node")),
                // Inside the Cyclops by parent chain, whatever
                // the owner link says: not freestanding.
                {
                    "id": "cyclops-chair", "parent_id": "cyclops-1",
                    "owner_id": "cyclops-inner", "tech": "Chair",
                    "name": "Chair", "category": "Base / constructed",
                    "object_kind": "Base / constructed",
                    "position": [0,0,0], "rotation": [0,0,0,1],
                    "scale": [1,1,1], "active": true, "stored": false,
                    "attached": false, "components": ["Constructable"]
                }
            ],
            "signals": []
        });
        let mut cache = Cache::default();
        cache.set_snapshot(Some(&snapshot), |_| MapLayer::Surface);
        assert_eq!(cache.freestanding_objects, HashSet::from([0, 1, 8]));
    }

    #[test]
    fn base_owned_objects_dedupe_against_plan_count() {
        let snapshot = json!({
            "base_plans": [{
                "id": "base-1", "name": "Home",
                "plan": {
                    "placements": [],
                    "attachments": [{"id": 1, "parent_id": 9, "tech": "Chair"}],
                    "free_placements": []
                },
                "world_origin": [0,0,0], "world_rotation": [0,0,0,1],
                "world_scale": [1,1,1], "warnings": [], "unsupported_count": 0
            }],
            "structures": [],
            "map_objects": [
                {"id":"a","parent_id":"base-1","owner_id":"base-1","tech":"Chair","name":"Chair","category":"Base / constructed","object_kind":"Base / constructed","position":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"active":true,"stored":false,"attached":false,"components":["Constructable"]},
                {"id":"b","parent_id":"base-1","owner_id":"base-1","tech":"Chair","name":"Chair","category":"Base / constructed","object_kind":"Base / constructed","position":[2,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"active":true,"stored":false,"attached":false,"components":["Constructable"]},
                // Sub-host of "a" (containment planter shape): same
                // TechType derived from its ancestor, Storage kind,
                // no Constructable. Represented by the host entry,
                // never an excess entry of its own.
                {"id":"c","parent_id":"base-1","owner_id":"base-1","tech":"Chair","name":"Chair","category":"Storage","object_kind":"Storage","position":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"active":true,"stored":false,"attached":false,"components":[]}
            ],
            "signals": []
        });
        let mut cache = Cache::default();
        cache.set_snapshot(Some(&snapshot), |_| MapLayer::Surface);
        cache.rebuild_geometry();
        assert_eq!(cache.represented_objects.len(), 3);
        assert_eq!(cache.structures[0].entries.len(), 1);
        assert_eq!(cache.structures[0].entries[0].source_object_index, Some(1));
    }

    #[test]
    fn container_subhosts_never_draw_or_link_as_excess_pieces() {
        // Real containment shape from slot0003: the host carries
        // no Constructable, and the planter bed's parent chain
        // runs through intermediate nodes that are not map
        // objects, so neither the parent walk nor the
        // Constructable-host fallback recognised it and the
        // excess entry drew the round default footprint over
        // the large-room capsule. Container records prove the
        // sub-hosts instead. Scanner storage and the filtration
        // child are the same mechanism; a Lifepod locker under
        // the pod's synthetic container is a piece, not a
        // sub-host, because its tech differs from the pod's.
        use crate::base_planner_rules::{FloorplanPolygon, Piece};
        let object = |id: &str,
                      parent: &str,
                      owner: &str,
                      tech: &str,
                      kind: &str,
                      x: i64,
                      components: serde_json::Value| {
            json!({
                "id": id, "parent_id": parent, "owner_id": owner,
                "tech": tech, "name": tech, "category": kind,
                "object_kind": kind, "position": [x, 0, 0],
                "rotation": [0,0,0,1], "scale": [1,1,1],
                "active": true, "stored": false, "attached": false,
                "components": components
            })
        };
        let container = |host: &str,
                         tech: &str,
                         component: &str,
                         ancestors: serde_json::Value,
                         planter: bool| {
            let mut record = json!({
                "id": host, "host_id": host, "tech": tech,
                "component": component, "ancestor_ids": ancestors,
                "owner_id": "base-1", "item_ids": []
            });
            if planter {
                record["planter"] = json!(true);
            }
            record
        };
        let snapshot = json!({
            "base_plans": [{
                "id": "base-1", "name": "Home",
                "plan": {
                    "placements": [], "attachments": [],
                    "free_placements": [
                        {"id": 1, "tech": "BaseWaterPark", "position": [0,0,0]},
                        {"id": 2, "tech": "BaseMapRoom", "position": [10,0,0]},
                        {"id": 3, "tech": "BaseFiltrationMachine", "position": [20,0,0]}
                    ]
                },
                "world_origin": [0,0,0], "world_rotation": [0,0,0,1],
                "world_scale": [1,1,1], "warnings": [], "unsupported_count": 0
            }],
            "structures": [],
            "map_objects": [
                // Sub-hosts listed before their hosts, co-located,
                // so order alone cannot save the linking.
                object("planter-1", "intermediate-1", "base-1",
                    "BaseWaterPark", "Storage", 0, json!(["StorageContainer"])),
                object("park-1", "base-1", "base-1",
                    "BaseWaterPark", "Storage", 0, json!(["LargeRoomWaterPark"])),
                object("scanner-storage", "scanner-func", "base-1",
                    "BaseMapRoom", "Storage", 10, json!(["StorageContainer"])),
                object("scanner-piece", "base-1", "base-1",
                    "BaseMapRoom", "Base / constructed", 10, json!(["Constructable"])),
                object("filtration-child", "filtration-piece", "base-1",
                    "BaseFiltrationMachine", "Storage", 20, json!(["StorageContainer"])),
                object("filtration-piece", "base-1", "base-1",
                    "BaseFiltrationMachine", "Storage", 20, json!(["Constructable"])),
                object("lifepod-locker", "pod", "pod",
                    "Locker", "Storage", 30, json!(["StorageContainer"]))
            ],
            "containers": [
                container("park-1", "BaseWaterPark", "LargeRoomWaterPark",
                    json!(["base-1"]), false),
                container("planter-1", "BaseWaterPark", "StorageContainer",
                    json!(["intermediate-1", "park-1", "base-1"]), true),
                container("scanner-storage", "BaseMapRoom", "StorageContainer",
                    json!(["scanner-func", "scanner-piece", "base-1"]), false),
                container("filtration-child", "BaseFiltrationMachine",
                    "StorageContainer", json!(["filtration-piece", "base-1"]), false),
                container("pod", "EscapePod", "EscapePod", json!([]), false),
                container("lifepod-locker", "Locker", "StorageContainer",
                    json!(["pod"]), false)
            ],
            "signals": []
        });
        let mut cache = Cache::default();
        cache.set_snapshot(Some(&snapshot), |_| MapLayer::Surface);
        assert_eq!(
            cache.container_subhost_ids,
            HashSet::from([
                "planter-1".to_owned(),
                "scanner-storage".to_owned(),
                "filtration-child".to_owned(),
            ])
        );
        let piece = |tech: &str| Piece {
            tech: tech.into(),
            name: tech.into(),
            floorplan: Floorplan {
                polygons: vec![FloorplanPolygon {
                    exterior: vec![[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]],
                    holes: Vec::new(),
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        cache.catalogue = Some(PreparedCatalogue {
            floorplan_version: FLOORPLAN_VERSION,
            pieces: PieceCatalog::from(vec![
                piece("BaseWaterPark"),
                piece("BaseMapRoom"),
                piece("BaseFiltrationMachine"),
            ]),
            ..Default::default()
        });
        cache.rebuild_geometry();
        let entries = &cache.structures[0].entries;
        assert_eq!(
            entries.len(),
            3,
            "plan entries only, no excess: {entries:?}"
        );
        let source = |tech: &str| {
            entries
                .iter()
                .find(|entry| entry.tech == tech)
                .and_then(|entry| entry.source_object_id.as_deref())
        };
        assert_eq!(source("BaseWaterPark"), Some("park-1"));
        assert_eq!(source("BaseMapRoom"), Some("scanner-piece"));
        assert_eq!(source("BaseFiltrationMachine"), Some("filtration-piece"));
        // Hosts and sub-hosts are all represented for Object
        // Icons dedupe; the Lifepod locker is not claimed.
        assert_eq!(cache.represented_objects, HashSet::from([0, 1, 2, 3, 4, 5]));
    }

    #[test]
    fn storage_objects_flag_their_floorplan_entries() {
        // Filtration machines and alien containments carry a
        // storage container, so the save reader kinds them
        // Storage; their plan entries must be flagged so the
        // fallback circle follows the Storage toggle.
        let entry = |tech: &str, x: f32| GeometryEntry {
            name: tech.into(),
            tech: tech.into(),
            class: EntryClass::Interior,
            polygons: Vec::new(),
            triangles: Vec::new(),
            position: [x, 0.0, 0.0],
            y_range: [0.0, 0.0],
            level: None,
            deck: None,
            source_object_index: None,
            source_object_id: None,
            placement_id: None,
            attachment_id: None,
            category: Vec::new(),
            icon: String::new(),
            integrity: 0.0,
            power: Value::Null,
            missing_shape: true,
            storage: false,
        };
        let object = |tech: &str, kind: &str, x: f32| SaveObject {
            index: 0,
            id: String::new(),
            parent_id: None,
            owner_id: None,
            tech: tech.into(),
            name: String::new(),
            class_id: String::new(),
            custom_name: None,
            state: Value::Null,
            category: kind.into(),
            kind: kind.into(),
            position: [x, 0.0, 0.0],
            rotation: identity(),
            scale: [1.0; 3],
            active: true,
            stored: false,
            attached: false,
            components: Vec::new(),
            layer: MapLayer::Surface,
        };
        let mut entries = vec![
            entry("BaseFiltrationMachine", 0.0),
            entry("BaseWaterPark", 10.0),
            entry("Chair", 20.0),
        ];
        mark_storage_entries(
            &mut entries,
            &[
                object("BaseFiltrationMachine", "Storage", 0.1),
                object("BaseWaterPark", "Storage", 9.9),
                object("Chair", "Base / constructed", 20.0),
            ],
        );
        assert!(entries[0].storage);
        assert!(entries[1].storage);
        assert!(!entries[2].storage);
    }

    #[test]
    fn floorplans_badge_ignores_standalone_constructables() {
        // Regression: a standalone Constructable (catalogue
        // footprint) counted as missing save-floorplans data, so
        // the reimport badge showed despite Map Objects being
        // imported and vehicle floor plans rendering.
        let root = crate::common::unique_test_dir("save-floorplans-badge");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("save-floorplans.json"),
            r#"{"version":1,"structures":{"Seamoth":{}}}"#,
        )
        .unwrap();
        let mut cache = Cache {
            structures: vec![test_structure("Seamoth"), test_structure("Constructable")],
            ..Default::default()
        };
        cache.ensure_imported(&root, true, false);
        assert!(!cache.save_floorplans_missing);
        // A vehicle kind with no imported footprint still prompts.
        cache.structures.push(test_structure("Cyclops"));
        cache.ensure_imported(&root, true, false);
        assert!(cache.save_floorplans_missing);
        std::fs::remove_dir_all(root).unwrap();
    }

    fn test_structure(kind: &str) -> Structure {
        Structure {
            id: "structure-1".into(),
            kind: kind.into(),
            tech: String::new(),
            label: "Home".into(),
            custom_name: None,
            class_id: String::new(),
            health: None,
            energy: None,
            position: [100.0, -20.0, 30.0],
            rotation: identity(),
            scale: [1.0; 3],
            parent_id: None,
            owner_id: None,
            inventory: Vec::new(),
            modules: Vec::new(),
            layer: MapLayer::Surface,
            plan: None,
            warnings: Vec::new(),
            unsupported_count: 0,
            piece_count: 0,
            interior_count: 0,
            entries: Vec::new(),
            storage: false,
            bounds_xz: [100.0, 30.0, 100.0, 30.0],
            y_range: [-20.0, -20.0],
            missing_footprint: false,
        }
    }

    #[test]
    fn prawn_single_arm_uses_exact_slot_and_tech() {
        let arms = json!({
            "ExosuitDrillArmModule": {
                "left": {"position": [-1,0,0], "rotation": [0,0,0,1],
                         "polygons": [[[-1,-0.5],[0,-0.5],[0,0.5],[-1,0.5]]]},
                "right": {"position": [1,0,0], "rotation": [0,0,0,1],
                          "polygons": [[[0,-0.5],[1,-0.5],[1,0.5],[0,0.5]]]}
            }
        });
        let mut structure = test_structure("PrawnSuit");
        structure.modules = vec![Module {
            slot: "ExosuitArmRight".into(),
            id: String::new(),
            state: Value::Null,
            tech: "ExosuitDrillArmModule".into(),
            name: "Prawn Suit Drill Arm".into(),
        }];
        let mut entries = Vec::new();
        collect_arm_entries(&structure, &arms, &mut entries);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].tech, "ExosuitDrillArmModule");
        assert_eq!(entries[0].name, "Prawn Suit Drill Arm");
        assert!(
            entries[0]
                .polygons
                .iter()
                .flat_map(|polygon| polygon.exterior.iter())
                .all(|point| point[0] >= 101.0),
            "single right arm must not draw the left variant"
        );

        // Legacy string modules have no slot: one is ambiguous, a
        // matched pair draws both sides.
        structure.modules = module_list(&json!(["ExosuitDrillArmModule"]));
        entries.clear();
        collect_arm_entries(&structure, &arms, &mut entries);
        assert!(entries.is_empty());
        structure.modules = module_list(&json!(["ExosuitDrillArmModule", "ExosuitDrillArmModule"]));
        collect_arm_entries(&structure, &arms, &mut entries);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn base_entries_use_shared_joins_collars_and_cap_clipping() {
        use crate::base_planner_rules::{Connector, FloorplanPolygon, Piece};
        let piece = |tech: &str,
                     cell_type: &str,
                     exterior: Vec<[f32; 2]>,
                     connector_x: f32,
                     normal_x: i32| Piece {
            tech: tech.into(),
            name: tech.into(),
            kind: "base_cell".into(),
            cell_type: cell_type.into(),
            grid_cells: vec![[0, 0, 0]],
            bounds: [-2.5, -1.75, -2.5, 2.5, 1.75, 2.5],
            connectors: vec![Connector {
                position: [connector_x, 0.0, 0.0],
                normal: [normal_x, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            }],
            floorplan: Floorplan {
                polygons: vec![FloorplanPolygon {
                    exterior,
                    holes: Vec::new(),
                }],
                y_bounds: [-1.75, 1.75],
                ..Default::default()
            },
            ..Default::default()
        };
        let mut room = piece(
            "BaseRoom",
            "Room",
            vec![[-2.5, -2.5], [2.5, -2.5], [2.5, 2.5], [-2.5, 2.5]],
            2.5,
            1,
        );
        room.opening_connection_floorplan = Floorplan {
            polygons: vec![FloorplanPolygon {
                exterior: vec![[2.2, -0.8], [2.9, -0.8], [2.9, 0.8], [2.2, 0.8]],
                holes: Vec::new(),
            }],
            y_bounds: [-1.75, 1.75],
            ..Default::default()
        };
        let corridor = piece(
            "BaseCorridorI",
            "Corridor",
            vec![[-5.0, -1.0], [2.5, -1.0], [2.5, 1.0], [-5.0, 1.0]],
            -2.5,
            -1,
        );
        let pieces = PieceCatalog::from(vec![room, corridor]);
        let plan = BasePlan {
            placements: vec![
                Placement {
                    id: 1,
                    base_id: 1,
                    tech: "BaseRoom".into(),
                    position: [0.0, 0.0, 0.0],
                    ..Default::default()
                },
                Placement {
                    id: 2,
                    base_id: 1,
                    tech: "BaseCorridorI".into(),
                    position: [5.0, 0.0, 0.0],
                    ..Default::default()
                },
            ],
            attachments: Vec::new(),
            free_placements: vec![FreePlacement {
                id: 3,
                base_id: 1,
                tech: "UnknownModdedPiece".into(),
                position: [1.0, 0.0, 7.0],
                ..Default::default()
            }],
        };
        let structure = test_structure("Base");
        let entries = compose_base_entries(&structure, &plan, &pieces, FLOORPLAN_VERSION);
        let joins: Vec<_> = entries
            .iter()
            .filter(|entry| entry.class == EntryClass::Join)
            .collect();
        assert_eq!(joins.len(), 1, "{entries:?}");
        assert_eq!(
            joins[0].polygons.len(),
            1,
            "authored collar only, no bridge rectangle: {:?}",
            joins[0].polygons
        );
        let corridor_entry = entries
            .iter()
            .find(|entry| entry.tech == "BaseCorridorI")
            .unwrap();
        assert!(
            corridor_entry
                .polygons
                .iter()
                .flat_map(|polygon| polygon.exterior.iter())
                .all(|point| point[0] >= 102.5 - 0.001),
            "corridor cap clipped at the join: {:?}",
            corridor_entry.polygons
        );
        let unknown = entries
            .iter()
            .find(|entry| entry.tech == "UnknownModdedPiece")
            .unwrap();
        assert_eq!(unknown.class, EntryClass::Exterior);
        assert!(unknown.polygons.is_empty() && unknown.missing_shape);
        assert_eq!(unknown.position, [101.0, -20.0, 37.0]);
    }

    #[test]
    fn alpha_lod_and_palette_are_exact() {
        assert_eq!(dim_alpha(true, true, false, false), 1.0);
        assert_eq!(dim_alpha(false, true, false, false), 0.28);
        assert!((dim_alpha(true, true, true, false) - 0.8).abs() < 1e-6);
        assert!((dim_alpha(false, false, true, false) - 0.45).abs() < 1e-6);
        assert_eq!(dim_alpha(false, false, true, true), 0.85);
        assert_eq!(lod_for_span(13.9, true), Lod::Marker);
        assert_eq!(lod_for_span(14.0, true), Lod::Simplified);
        assert_eq!(lod_for_span(36.0, false), Lod::Full);
        assert_eq!(lod_for_span(48.0, true), Lod::Interior);
        assert_eq!(pda_colour(0, 1.0), Color32::from_rgb(73, 190, 255));
        assert_eq!(pda_colour(99, 1.0), Color32::from_rgb(73, 190, 255));
    }

    #[test]
    fn polygon_triangulation_preserves_hole_area() {
        let polygon = Polygon {
            exterior: vec![
                [0.0, 0.0, 0.0],
                [10.0, 0.0, 0.0],
                [10.0, 0.0, 10.0],
                [0.0, 0.0, 10.0],
            ],
            holes: vec![vec![
                [3.0, 0.0, 3.0],
                [7.0, 0.0, 3.0],
                [7.0, 0.0, 7.0],
                [3.0, 0.0, 7.0],
            ]],
        };
        let area: f32 = triangulate_polygon(&polygon)
            .iter()
            .map(|triangle| {
                ((triangle[1][0] - triangle[0][0]) * (triangle[2][1] - triangle[0][1])
                    - (triangle[1][1] - triangle[0][1]) * (triangle[2][0] - triangle[0][0]))
                    .abs()
                    * 0.5
            })
            .sum();
        assert!((area - 84.0).abs() < 0.01, "{area}");
        assert!(point_in_polygon([1.0, 1.0], &polygon));
        assert!(!point_in_polygon([5.0, 5.0], &polygon));
    }

    #[test]
    fn imported_polygon_formats_and_holes_parse() {
        let record = json!({
            "polygons": [[[0,0],[4,0],[4,4],[0,4]]],
            "holes": [[[1,1],[3,1],[3,3],[1,3]]],
            "y_range": [-1, 1]
        });
        let structure = Structure {
            id: "pod".into(),
            kind: "Lifepod".into(),
            tech: "EscapePod".into(),
            label: "Lifepod".into(),
            custom_name: None,
            class_id: String::new(),
            health: None,
            energy: None,
            position: [10.0, 0.0, 20.0],
            rotation: identity(),
            scale: [1.0; 3],
            parent_id: None,
            owner_id: None,
            inventory: Vec::new(),
            modules: Vec::new(),
            layer: MapLayer::Surface,
            plan: None,
            warnings: Vec::new(),
            unsupported_count: 0,
            piece_count: 0,
            interior_count: 0,
            entries: Vec::new(),
            storage: false,
            bounds_xz: [10.0, 20.0, 10.0, 20.0],
            y_range: [0.0, 0.0],
            missing_footprint: false,
        };
        let polygons = imported_polygons(&record, &structure, [0.0; 3], identity(), [1.0; 3]);
        assert_eq!(polygons.len(), 1);
        assert_eq!(polygons[0].holes.len(), 1);
        assert_eq!(polygons[0].exterior[0], [10.0, 0.0, 20.0]);
    }
}
