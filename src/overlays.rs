//! Optional authored geometry and point overlays, independent of object selection.
use crate::ui_polish::HoverTextOnce as _;
use atlas_core::{MapLayer, Metadata, Placement, classify_layer};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Deserialize)]
struct Radiation {
    center_xyz: [f32; 3],
    start_radius: f32,
    max_radius: f32,
    #[serde(default)]
    growth_per_second: f32,
    #[serde(default)]
    dissipation_per_second: f32,
}
#[derive(Default, Deserialize)]
struct Explosion {
    center_xyz: [f32; 3],
    damage_radius: f32,
    force_radius: f32,
}
#[derive(Default, Deserialize)]
struct Hazards {
    radiation: Radiation,
    explosion: Explosion,
}
#[derive(Deserialize)]
struct Route {
    points_xyz: Vec<[f32; 3]>,
    #[serde(default)]
    grazing_ranges: Vec<f32>,
    #[serde(default)]
    grazing_times: Vec<f32>,
}
impl Route {
    /// Authored waypoint leash radius: `max(grazingRange, minLeashDistance)`.
    fn grazing_radius(&self, index: usize, min_leash: f32) -> f32 {
        self.grazing_ranges
            .get(index)
            .copied()
            .unwrap_or(0.0)
            .max(min_leash)
    }
}
#[derive(Default, Deserialize)]
struct Routes {
    paths: Vec<Route>,
    #[serde(default)]
    min_leash_distance: f32,
}
#[derive(Deserialize)]
struct BuildMap {
    width: usize,
    height: usize,
    world_size: f32,
    origin_xz: [f32; 2],
    mask_orientation: String,
}
#[derive(Default, Deserialize)]
struct WorldFeatures {
    arches: Vec<Arch>,
    brine_pools: Vec<BrinePool>,
}
#[derive(Deserialize)]
struct Arch {
    id: String,
    name: String,
    position_xyz: [f32; 3],
    destination_xyz: Option<[f32; 3]>,
    identifier: String,
    #[serde(default)]
    always_on: bool,
    #[serde(default)]
    endpoint_only: bool,
    prefab: String,
    source: String,
}
#[derive(Deserialize)]
struct BrinePool {
    id: String,
    name: String,
    corners_xyz: [[f32; 3]; 8],
    acidic: bool,
    bounds_source: String,
    prefab: String,
    source: String,
    #[serde(default)]
    damage_per_second: Option<f32>,
    #[serde(default)]
    damage_type: Option<String>,
}
impl BrinePool {
    fn center(&self) -> [f32; 3] {
        std::array::from_fn(|i| self.corners_xyz.iter().map(|p| p[i]).sum::<f32>() / 8.0)
    }
}
/// Muted categorical overlay colours (map data, exempt from the
/// chrome palette; desaturated toward it like `map_category`).
pub(crate) const ARCH_COLOR: Color32 = Color32::from_rgb(178, 150, 222);
pub(crate) const BRINE_COLOR: Color32 = Color32::from_rgb(140, 214, 110);
pub(crate) const BLUE_BRINE_COLOR: Color32 = Color32::from_rgb(110, 190, 222);
const VISITED_COLOR: Color32 = Color32::from_rgb(140, 155, 165);
const RADIATION_COLOR: Color32 = Color32::from_rgb(216, 150, 216);
const EXPLOSION_COLOR: Color32 = Color32::from_rgb(232, 140, 124);
const TREADER_COLORS: [Color32; 2] = [
    Color32::from_rgb(238, 212, 140),
    Color32::from_rgb(232, 176, 128),
];
#[derive(Deserialize)]
pub struct Site {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub position_xyz: [f32; 3],
    pub prefab: String,
    pub source: String,
    pub properties: BTreeMap<String, String>,
    #[serde(skip)]
    visit_alias: Option<String>,
    #[serde(skip)]
    visit_index: Option<usize>,
}
impl Site {
    pub fn visit_key(&self) -> String {
        if let Some(alias) = &self.visit_alias {
            return alias.clone();
        }
        if self.id.starts_with("object:") || self.id.starts_with("obj:") {
            self.id.clone()
        } else {
            format!("site:{}", self.id)
        }
    }
}
/// One colour rule for 2D and 3D. Unknown kinds are skipped in
/// both, never drawn with another kind's colour.
fn site_color(kind: &str, acidic: Option<bool>) -> Option<Color32> {
    Some(match kind {
        "ThermalVent" => SITE_COLORS[0],
        "Geyser" => SITE_COLORS[1],
        "PDA" => SITE_COLORS[2],
        "DataBox" => SITE_COLORS[3],
        "AlienArch" => ARCH_COLOR,
        "BrinePool" => {
            if acidic == Some(false) {
                BLUE_BRINE_COLOR
            } else {
                BRINE_COLOR
            }
        }
        _ => return None,
    })
}
/// XZ convex hull of all eight box corners. The top face alone
/// understates the footprint of a rotated pool.
fn brine_hull(corners: &[[f32; 3]; 8]) -> Vec<[f32; 2]> {
    let mut points: Vec<[f32; 2]> = corners.iter().map(|p| [p[0], p[2]]).collect();
    points.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let cross = |o: [f32; 2], a: [f32; 2], b: [f32; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut hull: Vec<[f32; 2]> = vec![];
    for point in points.iter().chain(points.iter().rev()) {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], *point) <= 0. {
            hull.pop();
        }
        hull.push(*point);
    }
    hull.pop();
    hull
}
const SITE_COLORS: [Color32; 6] = [
    crate::map_category::THERMAL_VENT,
    crate::map_category::GEYSER,
    crate::map_category::PDA,
    crate::map_category::DATA_BOX,
    ARCH_COLOR,
    BRINE_COLOR,
];
#[derive(Deserialize)]
struct Sites {
    sites: Vec<Site>,
}
pub struct Overlays {
    pub marker_scale: f32,
    selected_prefabs: BTreeSet<String>,
    pub sites: Vec<Site>,
    site_layers: Vec<MapLayer>,
    pub(crate) radiation: bool,
    pub(crate) radiation_radius: f32,
    pub(crate) explosion: bool,
    pub(crate) treaders: bool,
    pub(crate) grazing: bool,
    pub(crate) build_area: bool,
    pub(crate) hazards_available: bool,
    pub(crate) routes_available: bool,
    pub(crate) build_available: bool,
    hazards: Hazards,
    routes: Routes,
    build_map: BuildMap,
    build_texture: egui::TextureHandle,
    features: WorldFeatures,
    arch_layers: Vec<MapLayer>,
    brine_layers: Vec<MapLayer>,
    pub(crate) arches: bool,
    pub(crate) brine: bool,
}
/// Databox labels use an en dash, other joined labels a comma;
/// older imports generated middle dots.
pub fn site_display_name(name: &str) -> String {
    if let Some(rest) = name
        .strip_prefix("Data box · ")
        .or_else(|| name.strip_prefix("Data Box · "))
    {
        return format!("Data Box – {rest}");
    }
    name.replace(" · ", ", ")
}
impl Overlays {
    pub fn new(ctx: &egui::Context, meta: &Metadata, batches: &BTreeMap<[i32; 3], String>) -> Self {
        let mut sites: Sites = serde_json::from_str(atlas_core::assets::text("overlay-sites.json"))
            .expect("Authored overlay sites");
        for site in &mut sites.sites {
            site.name = site_display_name(&site.name);
        }
        // Split arch/brine files, one part each. An
        // unparseable part degrades alone.
        let feature_value = |name: &str| {
            atlas_core::assets::optional_bytes(name)
                .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
        };
        let merged = crate::split_data::merge_world_features(
            feature_value("alien-arch-links.json").as_ref(),
            feature_value("brine-pools.json").as_ref(),
        );
        let features: WorldFeatures = serde_json::from_value(merged).unwrap_or_default();
        let arch_layers = features
            .arches
            .iter()
            .map(|a| classify_layer(meta, batches, a.position_xyz, None))
            .collect();
        let brine_layers = features
            .brine_pools
            .iter()
            .map(|p| classify_layer(meta, batches, p.center(), Some("LostRiver")))
            .collect();
        for arch in &features.arches {
            let mut properties = BTreeMap::from([
                ("Teleporter identifier".into(), arch.identifier.clone()),
                (
                    "Location Source".into(),
                    if arch.endpoint_only {
                        "Authored warp destination (exit point)"
                    } else {
                        "Serialized arch prefab"
                    }
                    .into(),
                ),
            ]);
            if let Some(p) = arch.destination_xyz {
                properties.insert(
                    "Destination XYZ".into(),
                    format!("{:.2}, {:.2}, {:.2}", p[0], p[1], p[2]),
                );
                properties.insert(
                    "Activation".into(),
                    if arch.always_on {
                        "Always on"
                    } else {
                        "TeleporterManager activation by identifier"
                    }
                    .into(),
                );
            }
            sites.sites.push(Site {
                id: arch.id.clone(),
                kind: "AlienArch".into(),
                name: site_display_name(&arch.name),
                position_xyz: arch.position_xyz,
                prefab: arch.prefab.clone(),
                source: arch.source.clone(),
                properties,
                visit_alias: None,
                visit_index: None,
            });
        }
        for pool in &features.brine_pools {
            sites.sites.push(Site {
                id: pool.id.clone(),
                kind: "BrinePool".into(),
                name: pool.name.clone(),
                position_xyz: pool.center(),
                prefab: pool.prefab.clone(),
                source: pool.source.clone(),
                properties: {
                    let mut properties = BTreeMap::from([
                        ("Bounds".into(), pool.bounds_source.clone()),
                        ("Acidic".into(), pool.acidic.to_string()),
                    ]);
                    if let (Some(damage), Some(kind)) = (pool.damage_per_second, &pool.damage_type)
                    {
                        properties.insert("Damage".into(), format!("{damage} {kind} per Second"));
                    }
                    properties
                },
                visit_alias: None,
                visit_index: None,
            });
        }
        let site_layers = sites
            .sites
            .iter()
            .map(|s| classify_layer(meta, batches, s.position_xyz, None))
            .collect();
        let hazards_available = atlas_core::assets::optional_bytes("aurora-hazards.json").is_some();
        let routes_available =
            atlas_core::assets::optional_bytes("sea-treader-paths.json").is_some();
        let mut build_available = atlas_core::assets::optional_bytes("mvb-placement.json")
            .is_some()
            && atlas_core::assets::optional_bytes("mvb-placement-mask.bin").is_some();
        let hazards: Hazards = atlas_core::assets::optional_bytes("aurora-hazards.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();
        let routes: Routes = atlas_core::assets::optional_bytes("sea-treader-paths.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or_default();
        let build_map: BuildMap = atlas_core::assets::optional_bytes("mvb-placement.json")
            .and_then(|b| serde_json::from_slice(b).ok())
            .unwrap_or(BuildMap {
                width: 1,
                height: 1,
                world_size: 4096.0,
                origin_xz: [-2048.0, -2048.0],
                mask_orientation: "row0-maxZ".into(),
            });
        let mask = atlas_core::assets::optional_bytes("mvb-placement-mask.bin").unwrap_or(&[1]);
        // A mismatched lone mask disables the overlay instead of
        // panicking on a partially reimported dataset.
        let mask_valid = mask.len() == build_map.width * build_map.height
            && build_map.mask_orientation == "row0-maxZ"
            && build_map.width > 0
            && build_map.height > 0;
        if !mask_valid {
            build_available = false;
        }
        let (mask, build_map) = if mask_valid {
            (mask, build_map)
        } else {
            (
                &[1u8][..],
                BuildMap {
                    width: 1,
                    height: 1,
                    world_size: 4096.0,
                    origin_xz: [-2048.0, -2048.0],
                    mask_orientation: "row0-maxZ".into(),
                },
            )
        };
        let pixels = mask
            .iter()
            .map(|v| {
                if *v > 0 {
                    Color32::TRANSPARENT
                } else {
                    Color32::from_rgba_unmultiplied(247, 124, 128, 90)
                }
            })
            .collect();
        let build_texture = ctx.load_texture(
            "Vehicle Bay build mask",
            egui::ColorImage::new([build_map.width, build_map.height], pixels),
            egui::TextureOptions::NEAREST,
        );
        Self {
            marker_scale: 1.0,
            selected_prefabs: BTreeSet::new(),
            sites: sites.sites,
            site_layers,
            radiation: false,
            radiation_radius: hazards.radiation.max_radius,
            explosion: false,
            treaders: false,
            grazing: false,
            build_area: false,
            hazards_available,
            routes_available,
            build_available,
            hazards,
            routes,
            build_map,
            build_texture,
            features,
            arch_layers,
            brine_layers,
            arches: false,
            brine: false,
        }
    }
    // Share visited-state keys between overlay sites and matching static object placements.
    pub fn link_placements(
        &mut self,
        meta: &Metadata,
        objects: &[Placement],
        visited: &mut BTreeSet<String>,
    ) {
        let prefabs: BTreeSet<_> = self.sites.iter().map(|s| s.prefab.as_str()).collect();
        let mut positions: std::collections::BTreeMap<&str, Vec<(usize, [f32; 3])>> =
            std::collections::BTreeMap::new();
        for (i, object) in objects.iter().enumerate() {
            let prefab = meta.types[object.entity].prefab.as_str();
            if prefabs.contains(prefab) {
                positions
                    .entry(prefab)
                    .or_default()
                    .push((i, object.position));
            }
        }
        for site in &mut self.sites {
            if site.id.starts_with("object:") || site.id.starts_with("obj:") {
                continue;
            }
            if let Some((index, _)) = positions
                .get(site.prefab.as_str())
                .into_iter()
                .flatten()
                .find(|(_, p)| {
                    p.iter()
                        .zip(site.position_xyz)
                        .all(|(a, b)| (*a - b).abs() < 0.02)
                })
            {
                let old = site.visit_key();
                let key = atlas_core::assets::object_key(*index);
                site.visit_index = Some(*index);
                if visited.remove(&old) {
                    visited.insert(key.clone());
                }
                site.visit_alias = Some(key);
            }
        }
    }
    #[cfg(test)]
    pub fn none_selected(&self) -> bool {
        !(self.radiation
            || self.explosion
            || self.treaders
            || self.grazing
            || self.build_area
            || self.arches
            || self.brine
            || !self.selected_prefabs.is_empty())
    }
    /// Reuse Objects selection instead of maintaining a second set of point toggles.
    pub fn select_prefabs(&mut self, prefabs: BTreeSet<String>) {
        self.selected_prefabs = prefabs;
    }
    /// The 3D view consumes the same enabled overlays and site selections as the map.
    pub(crate) fn append_3d(
        &self,
        scene: &mut crate::map3d::Scene,
        layer: MapLayer,
        range: [f32; 2],
        visible: impl Fn([f32; 3], MapLayer) -> bool,
    ) {
        for (i, site) in self.sites.iter().enumerate() {
            if !self.site_enabled(site)
                || (layer.is_major() && self.site_layers[i] != layer)
                || !visible(site.position_xyz, self.site_layers[i])
                || site.position_xyz[1] < range[0]
                || site.position_xyz[1] > range[1]
            {
                continue;
            }
            let Some(c) = site_color(
                &site.kind,
                site.properties.get("Acidic").map(|v| v != "false"),
            ) else {
                continue;
            };
            scene.point(
                site.position_xyz,
                c,
                5.0 * self.marker_scale,
                Some(crate::Pick::Site(i)),
            );
        }
        if self.radiation {
            scene.sphere(
                self.hazards.radiation.center_xyz,
                self.radiation_radius,
                crate::ui_polish::GREEN(),
            );
        }
        if self.explosion {
            scene.sphere(
                self.hazards.explosion.center_xyz,
                self.hazards.explosion.damage_radius,
                EXPLOSION_COLOR,
            );
        }
        if self.treaders && layer == MapLayer::Surface {
            for route in &self.routes.paths {
                for p in route.points_xyz.windows(2) {
                    scene.line(p[0], p[1], TREADER_COLORS[0]);
                }
            }
        }
        if self.grazing && layer == MapLayer::Surface {
            for (index, route) in self.routes.paths.iter().enumerate() {
                let color = TREADER_COLORS[index.min(1)];
                for (i, point) in route.points_xyz.iter().enumerate() {
                    let radius = route.grazing_radius(i, self.routes.min_leash_distance);
                    if radius > 0.0 {
                        scene.sphere(*point, radius, color);
                    }
                }
            }
        }
        if self.build_area && self.build_available && layer == MapLayer::Surface {
            let mask = atlas_core::assets::optional_bytes("mvb-placement-mask.bin").unwrap_or(&[]);
            let m = &self.build_map;
            if mask.len() != m.width * m.height {
                return;
            }
            // Trace the actual exclusion-mask boundary on the water plane.
            for z in 0..m.height {
                for x in 0..m.width {
                    let i = z * m.width + x;
                    if mask[i] > 0 {
                        continue;
                    }
                    let point = |x: usize, z: usize| {
                        [
                            m.origin_xz[0] + x as f32 * m.world_size / m.width as f32,
                            0.0,
                            m.origin_xz[1] + m.world_size
                                - z as f32 * m.world_size / m.height as f32,
                        ]
                    };
                    if x + 1 < m.width && mask[i + 1] > 0 {
                        scene.line(
                            point(x + 1, z),
                            point(x + 1, z + 1),
                            crate::ui_polish::RED(),
                        );
                    }
                    if z + 1 < m.height && mask[i + m.width] > 0 {
                        scene.line(
                            point(x, z + 1),
                            point(x + 1, z + 1),
                            crate::ui_polish::RED(),
                        );
                    }
                }
            }
        }
        if self.arches {
            for (i, arch) in self.features.arches.iter().enumerate() {
                let Some(destination) = arch.destination_xyz else {
                    continue;
                };
                let source_visible =
                    self.feature_in_layer(arch.position_xyz, self.arch_layers[i], layer, range)
                        && visible(arch.position_xyz, self.arch_layers[i]);
                let exit_visible = self.features.arches.iter().enumerate().any(|(j, a)| {
                    a.identifier.eq_ignore_ascii_case(&arch.identifier)
                        && self.feature_in_layer(a.position_xyz, self.arch_layers[j], layer, range)
                        && visible(a.position_xyz, self.arch_layers[j])
                });
                if source_visible || exit_visible {
                    scene.line(arch.position_xyz, destination, ARCH_COLOR);
                    let delta =
                        std::array::from_fn::<_, 3, _>(|j| destination[j] - arch.position_xyz[j]);
                    let length = delta.iter().map(|v| v * v).sum::<f32>().sqrt();
                    if length > 1.0 {
                        let d = delta.map(|v| v / length);
                        let tip = std::array::from_fn::<_, 3, _>(|j| {
                            arch.position_xyz[j] + delta[j] * 0.65
                        });
                        let mut side = [-d[2], 0.0, d[0]];
                        let side_length = side.iter().map(|v| v * v).sum::<f32>().sqrt();
                        if side_length < 0.01 {
                            side = [1.0, 0.0, 0.0];
                        } else {
                            side = side.map(|v| v / side_length);
                        }
                        for sign in [-1.0, 1.0] {
                            scene.line(
                                std::array::from_fn(|j| {
                                    tip[j] - d[j] * 12.0 + side[j] * 5.0 * sign
                                }),
                                tip,
                                ARCH_COLOR,
                            );
                        }
                    }
                }
            }
        }
        if self.brine {
            for (i, pool) in self.features.brine_pools.iter().enumerate() {
                if !self.feature_in_layer(pool.center(), self.brine_layers[i], layer, range)
                    || !visible(pool.center(), self.brine_layers[i])
                {
                    continue;
                }
                let color = if pool.acidic {
                    BRINE_COLOR
                } else {
                    BLUE_BRINE_COLOR
                };
                for v in 0..8 {
                    for axis in [1, 2, 4] {
                        if v & axis == 0 {
                            scene.line(pool.corners_xyz[v], pool.corners_xyz[v | axis], color);
                        }
                    }
                }
            }
        }
    }
    fn feature_in_layer(
        &self,
        position: [f32; 3],
        known: MapLayer,
        layer: MapLayer,
        range: [f32; 2],
    ) -> bool {
        (!layer.is_major() || known == layer) && position[1] >= range[0] && position[1] <= range[1]
    }
    fn site_enabled(&self, site: &Site) -> bool {
        match site.kind.as_str() {
            "AlienArch" => self.arches,
            "BrinePool" => self.brine,
            _ => self.selected_prefabs.contains(&site.prefab),
        }
    }
    pub fn disable_arches(&mut self) {
        self.arches = false;
    }
    pub fn disable_brine(&mut self) {
        self.brine = false;
    }
    pub fn disable_hazards(&mut self) {
        self.radiation = false;
        self.explosion = false;
    }
    pub fn disable_treaders(&mut self) {
        self.treaders = false;
        self.grazing = false;
    }
    pub fn disable_build_area(&mut self) {
        self.build_area = false;
    }
    /// Marker Colours legend entries for overlays: only overlays
    /// that are enabled and have imported data to draw. Brine
    /// splits by acidity actually present in the import.
    pub(crate) fn legend_entries(&self) -> (bool, bool, bool) {
        (
            self.arches && !self.features.arches.is_empty(),
            self.brine && self.features.brine_pools.iter().any(|pool| pool.acidic),
            self.brine && self.features.brine_pools.iter().any(|pool| !pool.acidic),
        )
    }
    pub fn arch_controls(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.features.arches.is_empty(), |ui| {
            let arches = ui.checkbox(&mut self.arches, "Precursor Arches and Links");
            if self.features.arches.is_empty() {
                arches.disabled_hover_text_once(
                    "Import Precursor Arch Links in Import Data to show precursor arches.",
                );
            }
        });
    }
    pub fn brine_controls(&mut self, ui: &mut egui::Ui) {
        ui.add_enabled_ui(!self.features.brine_pools.is_empty(), |ui| {
            let brine = ui.checkbox(&mut self.brine, "Brine Pools");
            if self.features.brine_pools.is_empty() {
                brine.disabled_hover_text_once(
                    "Import Brine Pools in Import Data to show brine pools.",
                );
            } else {
                brine.hover_text_once("Green is acidic, blue is non-acidic.");
            }
        });
    }
    pub fn hazard_controls(&mut self, ui: &mut egui::Ui, aurora_exploded: bool) {
        if self.hazards_available {
            ui.checkbox(&mut self.radiation,"Radiation Radius").hover_text_once("Sphere silhouette: maximum horizontal reach. Reach at a given depth is smaller. Does not read your save.");
            if self.radiation {
                crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(
                        &mut self.radiation_radius,
                        0.0..=self.hazards.radiation.max_radius,
                    )
                    .suffix(" m"),
                    "",
                    "2000 m",
                );
                let radiation = &self.hazards.radiation;
                let growth_seconds = (radiation.growth_per_second > 0.).then(|| {
                    (radiation.max_radius - radiation.start_radius) / radiation.growth_per_second
                });
                let dissipation_seconds = (radiation.dissipation_per_second < 0.)
                    .then(|| radiation.max_radius / -radiation.dissipation_per_second);
                crate::ui_polish::button_group(ui, |ui| {
                    if ui.button("Initial").clicked() {
                        self.radiation_radius = self.hazards.radiation.start_radius;
                    }
                    let maximum = ui.button("Maximum");
                    if let Some(seconds) = growth_seconds {
                        maximum.clone().hover_text_once(format!(
                            "Initial to Maximum in {seconds:.0} s of leaking."
                        ));
                    }
                    if maximum.clicked() {
                        self.radiation_radius = self.hazards.radiation.max_radius;
                    }
                    let cleared = ui.button("Cleared");
                    if let Some(seconds) = dissipation_seconds {
                        cleared.clone().hover_text_once(format!(
                            "Maximum to Cleared in {seconds:.0} s after repairs."
                        ));
                    }
                    if cleared.clicked() {
                        self.radiation_radius = 0.0;
                    }
                });
                if !aurora_exploded {
                    crate::ui_polish::badge(
                        ui,
                        "Maximum Is Post-Explosion",
                        crate::ui_polish::MUTED(),
                    );
                }
            }
            ui.checkbox(&mut self.explosion, "Explosion Damage Radius")
                .hover_text_once(format!(
                    "One-time {} m damage sphere silhouette: maximum horizontal reach, smaller at other depths. The {} m force wave is not drawn.",
                    self.hazards.explosion.damage_radius, self.hazards.explosion.force_radius
                ));
        }
    }
    pub fn treader_controls(&mut self, ui: &mut egui::Ui) {
        if self.routes_available {
            ui.checkbox(&mut self.treaders, "Sea Treader Path")
                .hover_text_once("The path Sea Treaders walk back and forth. Surface layer only.");
            let grazing_time = self
                .routes
                .paths
                .iter()
                .flat_map(|route| route.grazing_times.iter().copied())
                .fold(0.0_f32, f32::max);
            ui.checkbox(&mut self.grazing, "Sea Treader Grazing Zones")
                .hover_text_once(format!(
                    "Areas where Sea Treaders stop to graze. Longest grazing time {grazing_time:.0} s. Surface layer only."
                ));
        }
    }
    pub fn vehicle_controls(&mut self, ui: &mut egui::Ui) {
        if !self.build_available {
            ui.weak("Vehicle Bay Placement Needs Live Obstacle Clearance");
        }
        if self.build_available {
            ui.checkbox(&mut self.build_area, "Vehicle Bay Exclusion Zone")
                .hover_text_once(
                    "Red is excluded for Cyclops and Neptune rocket launches; Seamoth and Prawn Suit bypass this.",
                );
        }
    }
    pub fn paint_sites(
        &self,
        painter: &egui::Painter,
        screen: impl Fn(f32, f32) -> Pos2,
        mouse: Option<Pos2>,
        view: (MapLayer, [f32; 2]),
        visited: &BTreeSet<String>,
        visible: impl Fn([f32; 3]) -> bool,
    ) -> (Option<(f32, usize)>, usize, BTreeSet<usize>) {
        let (layer, range) = view;
        if self.arches {
            for (i, arch) in self.features.arches.iter().enumerate() {
                let Some(destination) = arch.destination_xyz else {
                    continue;
                };
                if !(self.feature_in_layer(arch.position_xyz, self.arch_layers[i], layer, range)
                    && visible(arch.position_xyz)
                    || self.features.arches.iter().enumerate().any(|(j, a)| {
                        a.identifier.eq_ignore_ascii_case(&arch.identifier)
                            && self.feature_in_layer(
                                a.position_xyz,
                                self.arch_layers[j],
                                layer,
                                range,
                            )
                    }))
                {
                    continue;
                }
                let a = screen(arch.position_xyz[0], arch.position_xyz[2]);
                let b = screen(destination[0], destination[2]);
                painter.line_segment(
                    [a, b],
                    Stroke::new(1.2_f32, ARCH_COLOR.gamma_multiply(0.65)),
                );
                let direction = b - a;
                if direction.length() > 1.0 {
                    let tip = a + direction * 0.65;
                    let d = direction.normalized() * 6.0;
                    let side = egui::vec2(-d.y, d.x) * 0.5;
                    painter.line_segment([tip - d + side, tip], Stroke::new(1.2_f32, ARCH_COLOR));
                    painter.line_segment([tip - d - side, tip], Stroke::new(1.2_f32, ARCH_COLOR));
                }
            }
        }
        if self.brine {
            for (i, pool) in self.features.brine_pools.iter().enumerate() {
                if !self.feature_in_layer(pool.center(), self.brine_layers[i], layer, range)
                    || !visible(pool.center())
                {
                    continue;
                }
                let color = if pool.acidic {
                    BRINE_COLOR
                } else {
                    BLUE_BRINE_COLOR
                };
                let points: Vec<_> = brine_hull(&pool.corners_xyz)
                    .iter()
                    .map(|p| screen(p[0], p[1]))
                    .collect();
                painter.add(egui::Shape::convex_polygon(
                    points,
                    color.gamma_multiply(0.15),
                    Stroke::new(0.8_f32, color.gamma_multiply(0.65)),
                ));
            }
        }
        let mut nearest = None;
        let mut count = 0;
        let mut placements = BTreeSet::new();
        for (i, site) in self.sites.iter().enumerate() {
            let index = match site.kind.as_str() {
                "ThermalVent" => 0,
                "Geyser" => 1,
                "PDA" => 2,
                "DataBox" => 3,
                "AlienArch" => 4,
                "BrinePool" => 5,
                _ => continue,
            };
            if !self.site_enabled(site)
                || (layer.is_major() && self.site_layers[i] != layer)
                || !visible(site.position_xyz)
                || site.position_xyz[1] < range[0]
                || site.position_xyz[1] > range[1]
            {
                continue;
            }
            let p = screen(site.position_xyz[0], site.position_xyz[2]);
            if !painter.clip_rect().contains(p) {
                continue;
            }
            count += 1;
            // The site carries richer inspection data; suppress its duplicate static dot.
            if let Some(index) = site.visit_index {
                placements.insert(index);
            }
            let color = if visited.contains(&site.visit_key()) {
                VISITED_COLOR
            } else {
                if index == 5 && site.properties.get("Acidic").is_some_and(|v| v == "false") {
                    BLUE_BRINE_COLOR
                } else {
                    SITE_COLORS[index]
                }
            };
            if index == 0 {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        p + egui::vec2(0.0, -3.5) * self.marker_scale,
                        p + egui::vec2(-3.0, 2.5) * self.marker_scale,
                        p + egui::vec2(3.0, 2.5) * self.marker_scale,
                    ],
                    color,
                    Stroke::NONE,
                ));
            } else if index == 1 {
                painter.circle_filled(p, 3.0 * self.marker_scale, color);
            } else {
                painter.rect_filled(
                    Rect::from_center_size(p, egui::vec2(5.0, if index == 2 { 7.0 } else { 5.0 })),
                    0.5,
                    color,
                );
            }
            if let Some(mouse) = mouse {
                let distance = mouse.distance_sq(p);
                if distance < 100.0 && nearest.is_none_or(|(d, _)| distance < d) {
                    nearest = Some((distance, i));
                }
            }
        }
        (nearest, count, placements)
    }
    pub fn paint(
        &self,
        painter: &egui::Painter,
        screen: impl Fn(f32, f32) -> Pos2,
        scale: f32,
        layer: MapLayer,
    ) {
        if self.build_area && layer == MapLayer::Surface {
            let [x, z] = self.build_map.origin_xz;
            let span = self.build_map.world_size;
            painter.image(
                self.build_texture.id(),
                Rect::from_min_max(screen(x, z + span), screen(x + span, z)),
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        {
            for (enabled, pos, radius, color) in [
                (
                    self.radiation,
                    self.hazards.radiation.center_xyz,
                    self.radiation_radius,
                    RADIATION_COLOR,
                ),
                (
                    self.explosion,
                    self.hazards.explosion.center_xyz,
                    self.hazards.explosion.damage_radius,
                    EXPLOSION_COLOR,
                ),
            ] {
                if !enabled || radius <= 0.0 {
                    continue;
                }
                let point = screen(pos[0], pos[2]);
                let r = radius * scale;
                painter.circle_filled(point, r, color.gamma_multiply(0.10));
                painter.circle_stroke(point, r, Stroke::new(1.4_f32, color));
            }
        }
        if self.grazing && layer == MapLayer::Surface {
            for (index, route) in self.routes.paths.iter().enumerate() {
                let color = TREADER_COLORS[index.min(1)];
                for (i, point) in route.points_xyz.iter().enumerate() {
                    let radius = route.grazing_radius(i, self.routes.min_leash_distance) * scale;
                    if radius > 0.0 {
                        let centre = screen(point[0], point[2]);
                        painter.circle_filled(centre, radius, color.gamma_multiply(0.10));
                        painter.circle_stroke(
                            centre,
                            radius,
                            Stroke::new(1.0_f32, color.gamma_multiply(0.55)),
                        );
                    }
                }
            }
        }
        if self.treaders && layer == MapLayer::Surface {
            for (index, route) in self.routes.paths.iter().enumerate() {
                let color = if index == 0 {
                    TREADER_COLORS[0]
                } else {
                    TREADER_COLORS[1]
                };
                let points: Vec<_> = route
                    .points_xyz
                    .iter()
                    .map(|p| screen(p[0], p[2]))
                    .collect();
                for p in &points {
                    painter.circle_filled(*p, 1.5 * self.marker_scale, color);
                }
                painter.add(egui::Shape::line(points, Stroke::new(1.6_f32, color)));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brine_hull_covers_rotated_box_footprint() {
        // Rotated box: XZ corners form a diamond wider than any face.
        let corners = [
            [0., 0., -2.],
            [2., 0., 0.],
            [0., 0., 2.],
            [-2., 0., 0.],
            [0., 1., -2.],
            [2., 1., 0.],
            [0., 1., 2.],
            [-2., 1., 0.],
        ];
        let hull = brine_hull(&corners);
        assert_eq!(hull.len(), 4);
        assert!(hull.contains(&[2., 0.]) && hull.contains(&[-2., 0.]));
        assert!(site_color("UnknownKind", None).is_none());
        assert_eq!(site_color("DataBox", None), Some(SITE_COLORS[3]));
    }
    #[test]
    fn grazing_radius_uses_authored_range_with_min_leash_floor() {
        let route = Route {
            points_xyz: vec![[0.0; 3], [1.0; 3], [2.0; 3]],
            grazing_ranges: vec![5.0, 35.0],
            grazing_times: vec![10.0, 20.0],
        };
        assert_eq!(route.grazing_radius(0, 20.0), 20.0);
        assert_eq!(route.grazing_radius(1, 20.0), 35.0);
        // Old caches without grazing fields fall back to the leash floor.
        assert_eq!(route.grazing_radius(2, 20.0), 20.0);
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn new_features_are_opt_in_and_old_cache_still_opens() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let ctx = egui::Context::default();
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let overlays = Overlays::new(&ctx, &meta, &BTreeMap::new());
        assert!(!overlays.arches && !overlays.brine);
        assert!(overlays.none_selected());
        for site in overlays
            .sites
            .iter()
            .filter(|s| matches!(s.kind.as_str(), "AlienArch" | "BrinePool"))
        {
            assert!(!overlays.site_enabled(site));
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn enabled_overlays_render_finite_geometry() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let ctx = egui::Context::default();
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let mut overlays = Overlays::new(&ctx, &meta, &BTreeMap::new());
        overlays.radiation = true;
        overlays.explosion = true;
        overlays.treaders = true;
        overlays.grazing = true;
        overlays.build_area = true;
        overlays.select_prefabs(
            overlays
                .sites
                .iter()
                .map(|site| site.prefab.clone())
                .collect(),
        );
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(600.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let (_, painter) =
                        ui.allocate_painter(egui::vec2(580.0, 580.0), egui::Sense::hover());
                    let screen = |x: f32, z: f32| Pos2::new(300.0 + x * 0.14, 300.0 - z * 0.14);
                    overlays.paint(&painter, screen, 0.14, MapLayer::Surface);
                    let (_, count, _) = overlays.paint_sites(
                        &painter,
                        screen,
                        None,
                        (MapLayer::Surface, [-2200.0, 200.0]),
                        &BTreeSet::new(),
                        |_| true,
                    );
                    assert!(count > 100);
                });
            },
        );
        let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
        assert!(!primitives.is_empty());
        for primitive in primitives {
            if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                assert!(
                    mesh.vertices
                        .iter()
                        .all(|v| v.pos.x.is_finite() && v.pos.y.is_finite())
                );
            }
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn promoted_pda_visits_sync_with_object_placements_and_keep_old_checks() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let objects = atlas_core::placements(atlas_core::assets::bytes("objects.bin")).unwrap();
        let mut overlays = Overlays::new(&egui::Context::default(), &meta, &BTreeMap::new());
        let site = overlays
            .sites
            .iter()
            .position(|s| s.kind == "PDA" && !s.id.starts_with("object:"))
            .unwrap();
        let old = overlays.sites[site].visit_key();
        let mut visited = BTreeSet::from([old.clone()]);
        overlays.link_placements(&meta, &objects, &mut visited);
        let key = overlays.sites[site].visit_key();
        assert!(key.starts_with("obj:") || key.starts_with("object:"));
        assert!(visited.contains(&key) && !visited.contains(&old));
        let index = overlays.sites[site].visit_index.unwrap();
        assert_eq!(
            meta.types[objects[index].entity].prefab,
            overlays.sites[site].prefab
        );
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn source_overlays_load_without_default_selection() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let meta: Metadata =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        let overlays = Overlays::new(&egui::Context::default(), &meta, &BTreeMap::new());
        assert!(overlays.none_selected());
        assert_eq!(overlays.routes.paths.len(), 2);
        assert!(overlays.routes.paths.iter().all(|r| r.points_xyz.len() > 2));
        assert!(overlays.hazards.radiation.max_radius > overlays.hazards.radiation.start_radius);
        assert!(overlays.hazards.explosion.force_radius > overlays.hazards.explosion.damage_radius);
    }
}
