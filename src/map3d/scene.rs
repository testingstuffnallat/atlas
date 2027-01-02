//! CPU scene construction and map overlays.
use super::*;
/// Vertex colours use the same palettes and game-derived biome fields as the 2D map.
pub(crate) fn biome_color(a: &Atlas, p: V3) -> V3 {
    let layer = classify_layer(&a.meta, &a.batches, p, None);
    let c = if layer.is_deep() {
        let name = a.batches.get(&batch_at(&a.meta, p));
        let i = name
            .and_then(|n| a.maps[layer.index()].names.iter().position(|v| v == n))
            .unwrap_or(a.maps[layer.index()].names.len().saturating_sub(1));
        color(i)
    } else if let Some(group) = a.cave_intervals.small_group(&a.meta, p, None) {
        color(group + 4)
    } else {
        color(biome_at(&a.meta, &a.map_biomes, p[0], p[2]).unwrap_or(11))
    };
    [c.r(), c.g(), c.b()].map(|v| (0.22 + v as f32 / 255.0 * 1.15).min(0.95))
}
#[derive(Default)]
pub(crate) struct Scene {
    pub(crate) points: Vec<f32>,
    pub(crate) lines: Vec<f32>,
    pub(crate) borders: Vec<f32>,
    pub(crate) picks: Vec<(V3, Pick)>,
    pub(crate) fills: Vec<f32>,
    pub(crate) aurora: Option<bool>,
    pub(crate) structures: Vec<String>,
}
impl Scene {
    pub(crate) fn point(&mut self, p: V3, c: egui::Color32, size: f32, pick: Option<Pick>) {
        self.points.extend([
            p[0],
            p[1],
            p[2],
            c.r() as f32 / 255.0,
            c.g() as f32 / 255.0,
            c.b() as f32 / 255.0,
            size,
        ]);
        if let Some(pick) = pick {
            self.picks.push((p, pick));
        }
    }
    pub(crate) fn line(&mut self, a: V3, b: V3, c: egui::Color32) {
        for p in [a, b] {
            self.lines.extend([
                p[0],
                p[1],
                p[2],
                c.r() as f32 / 255.0,
                c.g() as f32 / 255.0,
                c.b() as f32 / 255.0,
                1.0,
            ]);
        }
    }
    pub(crate) fn from_atlas(a: &mut Atlas, distance: f32) -> Self {
        a.rebuild_markers(600.0 / distance.max(1.0));
        let mut scene = Self::default();
        let mut cells = std::collections::HashSet::new();
        for &i in &a.visible_objects {
            let object = a.objects[i];
            let cell = (distance / 150.0).clamp(2.0, 32.0);
            if a.group_markers
                && !cells.insert((
                    Some(object.entity),
                    (object.position[0] / cell).floor() as i32,
                    (object.position[1] / cell).floor() as i32,
                    (object.position[2] / cell).floor() as i32,
                ))
            {
                continue;
            }
            scene.point(
                object.position,
                kind_color(kind(&a.meta.types[object.entity])),
                3.6 * a.marker_scale,
                Some(Pick::Object(i)),
            );
        }
        cells.clear();
        for &i in &a.visible_slots {
            let slot = a.slots[i];
            let cell = (distance / 150.0).clamp(2.0, 32.0);
            if a.group_markers
                && !cells.insert((
                    Some(slot.biome as usize),
                    (slot.position[0] / cell).floor() as i32,
                    (slot.position[1] / cell).floor() as i32,
                    (slot.position[2] / cell).floor() as i32,
                ))
            {
                continue;
            }
            let kinds: std::collections::BTreeSet<_> = a
                .meta
                .candidates
                .get(&slot.biome.to_string())
                .into_iter()
                .flatten()
                .filter(|c| eligible(c, &slot) && (a.selected.contains(&c.entity) || a.all_slots))
                .map(|c| kind(&a.meta.types[c.entity]))
                .collect();
            let c = if kinds.len() == 1 {
                kind_color(*kinds.first().unwrap())
            } else {
                crate::ui_polish::GOLD()
            };
            scene.point(slot.position, c, 3.0 * a.marker_scale, Some(Pick::Slot(i)));
        }
        cells.clear();
        if let Some(save) = &a.save {
            // Player, Vehicle and Lifepod markers are exempt
            // from Object Icons, as on the 2D map.
            for (i, loaded_slot) in a.save_regular_indices.iter().map(|&i| (i, false)).chain(
                a.save_object_icons
                    .then_some(&a.selected_loaded_types)
                    .into_iter()
                    .flatten()
                    .filter_map(|k| a.loaded_indices.get(k))
                    .flatten()
                    .map(|&i| (i, true)),
            ) {
                let Some(object) = save["map_objects"].get(i) else {
                    continue;
                };
                let k = object["object_kind"]
                    .as_str()
                    .or(object["category"].as_str())
                    .unwrap_or("Other");
                if !a.save_object_icons && !matches!(k, "Player" | "Vehicle" | "Lifepod") {
                    continue;
                }
                let p = saved_position(object);
                if !a.saved_object_enabled(k, Some(i))
                    || !a.saved_position_visible(p, a.save_object_layers[i], k)
                {
                    continue;
                }
                if a.group_markers
                    && !matches!(k, "Player" | "Vehicle" | "Lifepod")
                    && !cells.insert((
                        a.save_entity_indices[i],
                        (p[0] / 8.0) as i32,
                        (p[1] / 8.0) as i32,
                        (p[2] / 8.0) as i32,
                    ))
                {
                    continue;
                }
                let color = save_marker_color(
                    a.save_marker_kinds[i],
                    object["active"].as_bool(),
                    loaded_slot,
                );
                scene.point(
                    p,
                    color,
                    if matches!(k, "Player" | "Vehicle" | "Lifepod") {
                        -12.0
                    } else {
                        3.6 * a.marker_scale
                    },
                    Some(Pick::SaveObject(i)),
                );
            }
            if a.save_slots {
                for (i, slot) in save["slots"].as_array().into_iter().flatten().enumerate() {
                    let p = saved_position(slot);
                    if a.saved_position_visible(p, a.save_slot_layers[i], "Slot") {
                        scene.point(
                            p,
                            crate::MAP_SLOT,
                            4.0 * a.marker_scale,
                            Some(Pick::SaveSlot(i)),
                        );
                    }
                }
            }
            if a.save_radiation
                && let Some(rad) = save.get("radiation")
            {
                scene.sphere(
                    saved_position(rad),
                    rad["current_radius"].as_f64().unwrap_or_default() as f32,
                    crate::ui_polish::GREEN(),
                );
            }
        }
        a.overlays
            .append_3d(&mut scene, a.layer, [a.min_y, a.max_y], |p, known| {
                a.in_layer(p, known, None)
            });
        let terrain_height = |p: [f32; 2]| -> Option<f32> {
            let x = ((p[0] - a.meta.origin[0]) / a.meta.world_size * a.meta.width as f32).floor();
            let z = ((p[1] - a.meta.origin[2]) / a.meta.world_size * a.meta.height as f32).floor();
            if x < 0.0 || z < 0.0 || x >= a.meta.width as f32 || z >= a.meta.height as f32 {
                return None;
            }
            let h = a.maps[a.layer.index()].heights[z as usize * a.meta.width + x as usize];
            h.is_finite().then_some(h + 3.0)
        };
        let terrain_y = |p| terrain_height(p).unwrap_or(0.0);
        if a.aurora_visible && a.layer.is_surface_or_land() {
            if a.object_renders_enabled && a.aurora_texture {
                scene.aurora = Some(a.aurora_exploded);
            } else if a.aurora_shape_available {
                for triangle in a.aurora_shape.triangles(a.aurora_exploded) {
                    for p in triangle {
                        scene
                            .fills
                            .extend([p[0], 1., p[1], 1., 193. / 255., 87. / 255., 1.]);
                    }
                }
            }
        }
        let mut filled_facilities = std::collections::BTreeSet::new();
        for record in a.base_models.records().iter().filter(|r| r.visible(a)) {
            if record.textured(a) {
                scene.structures.push(record.id.clone());
            } else {
                if !filled_facilities.insert(record.key()) {
                    continue;
                }
                let c = record.colour();
                let y = record.positions.iter().map(|p| p[1]).sum::<f32>()
                    / record.positions.len() as f32;
                for tri in record.triangles() {
                    for p in tri {
                        scene.fills.extend([
                            p[0],
                            y,
                            p[1],
                            c.r() as f32 / 255.,
                            c.g() as f32 / 255.,
                            c.b() as f32 / 255.,
                            1.,
                        ]);
                    }
                }
            }
        }
        if a.crater_outline {
            for segment in a.crater_segments() {
                let p = crate::maps::contour_world(&a.meta, segment[0]);
                let q = crate::maps::contour_world(&a.meta, segment[1]);
                scene.line([p[0], 0.0, p[1]], [q[0], 0.0, q[1]], crate::MAP_CRATER);
            }
        }
        if a.biome_borders {
            for segment in a.biome_border_segments() {
                let p = crate::maps::contour_world(&a.meta, segment[0]);
                let q = crate::maps::contour_world(&a.meta, segment[1]);
                if let (Some(py), Some(qy)) = (terrain_height(p), terrain_height(q))
                    && (py - qy).abs() < 64.0
                {
                    for point in [[p[0], py, p[1]], [q[0], qy, q[1]]] {
                        scene.borders.extend(point);
                    }
                }
            }
        }
        for (index, pin) in a.pins.iter().enumerate().filter(|_| a.show_markers) {
            let selected = matches!(a.pick, Some(Pick::Pin(i)) if i == index);
            scene.point(
                [
                    pin.position[0],
                    pin.height.unwrap_or_else(|| terrain_y(pin.position)),
                    pin.position[1],
                ],
                pin.color32(),
                if selected { -16.0 } else { -12.0 },
                Some(Pick::Pin(index)),
            );
        }
        if let Some(p) = a.goto_marker {
            let y = terrain_y(p);
            for d in [[8.0, 0.0, 8.0], [8.0, 0.0, -8.0]] {
                scene.line(
                    sub([p[0], y, p[1]], d),
                    add([p[0], y, p[1]], d),
                    egui::Color32::WHITE,
                );
            }
        }
        // Grids section lattices at sea level, in the 2D map's
        // colours. Labels are 2D only. Derived cells that carry a
        // value are filled as well as outlined where the fill can
        // encode it (height band and share, spawn count); Scanner
        // Coverage and World Edge/Void stay outlines here, so their
        // counts and fractions are 2D and web only.
        {
            use crate::grids::{
                BATCH_GRID_SIZE, CHUNK_GRID_SIZE, COORDINATE_GRID_SIZE, batch_cell_rect, grid_lines,
            };
            let minx = a.meta.origin[0];
            let minz = a.meta.origin[2];
            let maxx = minx + a.meta.world_size;
            let maxz = minz + a.meta.world_size;
            let mut lattice = |size: f32, phase_x: f32, phase_z: f32, colour: egui::Color32| {
                for x in grid_lines(minx, maxx, size, phase_x) {
                    scene.line([x, 0.0, minz], [x, 0.0, maxz], colour);
                }
                for z in grid_lines(minz, maxz, size, phase_z) {
                    scene.line([minx, 0.0, z], [maxx, 0.0, z], colour);
                }
            };
            if a.grids.grid {
                // Adaptive like the 2D Grid, by camera distance
                // instead of map zoom: the whole world at the
                // default distance keeps 500 m lines, closer views
                // step down to 100 m then 50 m.
                let step = if distance < 700.0 {
                    50.0
                } else if distance < 2000.0 {
                    100.0
                } else {
                    COORDINATE_GRID_SIZE
                };
                lattice(step, 0.0, 0.0, crate::MAP_GRID);
            }
            if a.grids.coordinate {
                lattice(
                    COORDINATE_GRID_SIZE,
                    0.0,
                    0.0,
                    egui::Color32::from_rgb(87, 183, 214),
                );
            }
            if a.grids.batch {
                lattice(
                    BATCH_GRID_SIZE,
                    minx,
                    minz,
                    egui::Color32::from_rgb(248, 197, 95),
                );
            }
            if a.grids.chunk {
                lattice(
                    CHUNK_GRID_SIZE,
                    minx,
                    minz,
                    egui::Color32::from_rgb(178, 140, 255),
                );
            }
            fn rect(scene: &mut Scene, bounds: [f32; 4], colour: egui::Color32) {
                let corners = [
                    [bounds[0], 0.0, bounds[1]],
                    [bounds[2], 0.0, bounds[1]],
                    [bounds[2], 0.0, bounds[3]],
                    [bounds[0], 0.0, bounds[3]],
                ];
                for i in 0..4 {
                    scene.line(corners[i], corners[(i + 1) % 4], colour);
                }
            }
            // Sea-level fill for a derived cell. The fill pass uses
            // one fixed alpha, so value is encoded in colour
            // intensity, scaled by the caller.
            fn fill(scene: &mut Scene, bounds: [f32; 4], colour: egui::Color32, intensity: f32) {
                let scale = intensity.clamp(0.0, 1.0);
                let rgb = [
                    colour.r() as f32 / 255.0 * scale,
                    colour.g() as f32 / 255.0 * scale,
                    colour.b() as f32 / 255.0 * scale,
                ];
                let corners = [
                    [bounds[0], 0.0, bounds[1]],
                    [bounds[2], 0.0, bounds[1]],
                    [bounds[2], 0.0, bounds[3]],
                    [bounds[0], 0.0, bounds[3]],
                ];
                for corner in [
                    corners[0], corners[1], corners[2], corners[0], corners[2], corners[3],
                ] {
                    scene
                        .fills
                        .extend([corner[0], corner[1], corner[2], rgb[0], rgb[1], rgb[2], 1.0]);
                }
            }
            if a.grids.cave_batch {
                let colour = egui::Color32::from_rgb(255, 140, 190);
                for cell in a.cave_batch_cells.clone() {
                    rect(
                        &mut scene,
                        batch_cell_rect(&a.meta, cell.batch_x, cell.batch_z),
                        colour,
                    );
                }
            }
            if a.grids.import_tile
                && let Some(tiles) = a.import_tiles().map(<[_]>::to_vec)
            {
                let colour = egui::Color32::from_rgb(120, 230, 160);
                for tile in &tiles {
                    rect(&mut scene, tile.bounds, colour);
                }
            }
            if a.grids.height_slice
                && let Some(cells) = a.height_slice_cells().map(<[_]>::to_vec)
            {
                for cell in &cells {
                    // Same band palette as the 2D map; brightness
                    // carries the dominant band's share, as alpha
                    // does there.
                    let colour = if cell.value <= -600.0 {
                        egui::Color32::from_rgb(120, 90, 220)
                    } else if cell.value <= -500.0 {
                        egui::Color32::from_rgb(70, 120, 230)
                    } else if cell.value <= -400.0 {
                        egui::Color32::from_rgb(50, 180, 210)
                    } else if cell.value <= -300.0 {
                        egui::Color32::from_rgb(60, 200, 150)
                    } else if cell.value <= -200.0 {
                        egui::Color32::from_rgb(130, 210, 90)
                    } else if cell.value <= -100.0 {
                        egui::Color32::from_rgb(230, 210, 80)
                    } else if cell.value < 0.0 {
                        egui::Color32::from_rgb(240, 150, 70)
                    } else {
                        egui::Color32::from_rgb(245, 240, 220)
                    };
                    fill(&mut scene, cell.bounds, colour, 0.35 + 0.65 * cell.share);
                    rect(&mut scene, cell.bounds, colour);
                }
            }
            let mut scanner_circles = Vec::new();
            if a.grids.scanner_coverage {
                scanner_circles = a.planning.cached_scanner_coverage_circles().to_vec();
                let circles = &scanner_circles;
                for cell in a.scanner_coverage_cells(circles).to_vec() {
                    rect(
                        &mut scene,
                        cell.bounds,
                        egui::Color32::from_rgb(65, 211, 223),
                    );
                }
            }
            if a.grids.spawn_density {
                for cell in a.spawn_density_cells().to_vec() {
                    // Brightness follows the 2D map's log-scaled
                    // alpha, so denser cells read brighter.
                    let intensity =
                        ((30.0 + 25.0 * (cell.value + 1.0).ln()) / 150.0).clamp(0.2, 1.0);
                    fill(
                        &mut scene,
                        cell.bounds,
                        egui::Color32::from_rgb(248, 197, 95),
                        intensity,
                    );
                    rect(
                        &mut scene,
                        cell.bounds,
                        egui::Color32::from_rgb(248, 197, 95),
                    );
                }
            }
            if a.grids.world_edge
                && let Some(cells) = a.world_edge_cells().map(<[_]>::to_vec)
            {
                for cell in &cells {
                    rect(
                        &mut scene,
                        cell.bounds,
                        egui::Color32::from_rgb(235, 80, 80),
                    );
                }
            }
            // Actual horizontal disc boundaries at sea level, so
            // partial cells do not read as fully covered in 3D.
            // Segments are clipped to the world rectangle; the
            // 48-segment outline is within about a metre of a
            // 500 m disc.
            for (position, range) in scanner_circles {
                if !position.iter().all(|value| value.is_finite())
                    || !range.is_finite()
                    || range <= 0.0
                {
                    continue;
                }
                let point = |index: usize| {
                    let angle = index as f32 * std::f32::consts::TAU / 48.0;
                    [
                        position[0] + range * angle.cos(),
                        position[1] + range * angle.sin(),
                    ]
                };
                for index in 0..48 {
                    let start = point(index);
                    let end = point(index + 1);
                    // Liang-Barsky clip to the world rectangle.
                    let delta = [end[0] - start[0], end[1] - start[1]];
                    let mut first = 0.0f32;
                    let mut last = 1.0f32;
                    let mut visible = true;
                    for (p, q) in [
                        (-delta[0], start[0] - minx),
                        (delta[0], maxx - start[0]),
                        (-delta[1], start[1] - minz),
                        (delta[1], maxz - start[1]),
                    ] {
                        if p == 0.0 {
                            visible &= q >= 0.0;
                        } else {
                            let ratio = q / p;
                            if p < 0.0 {
                                first = first.max(ratio);
                            } else {
                                last = last.min(ratio);
                            }
                        }
                    }
                    if !visible || first > last {
                        continue;
                    }
                    let clipped = |t: f32| [start[0] + delta[0] * t, 0.0, start[1] + delta[1] * t];
                    scene.line(
                        clipped(first),
                        clipped(last),
                        egui::Color32::from_rgb(65, 211, 223),
                    );
                }
            }
        }
        if a.start_area && a.layer == MapLayer::Surface {
            let mask = assets::optional_bytes("lifepod-start-mask.bin").unwrap_or(&[]);
            // RandomStart is its own north-first 512px mask, independent of terrain resolution.
            let side = (mask.len() as f64).sqrt() as usize;
            let step = 4;
            for z in (0..side).step_by(step) {
                for x in (0..side).step_by(step) {
                    let i = z * side + x;
                    if mask.get(i).is_some_and(|v| *v > 0) {
                        let p = north_mask_point(&a.meta, side, x, z);
                        scene.point(p, crate::map_category::LIFEPOD, 2.0, None);
                    }
                }
            }
        }
        scene
    }
    pub(crate) fn sphere(&mut self, center: V3, r: f32, c: egui::Color32) {
        for plane in 0..3 {
            for i in 0..96 {
                let p = |i: usize| {
                    let angle = i as f32 * std::f32::consts::TAU / 96.0;
                    let mut v = center;
                    v[(plane + 1) % 3] += r * angle.cos();
                    v[(plane + 2) % 3] += r * angle.sin();
                    v
                };
                self.line(p(i), p(i + 1), c);
            }
        }
    }
    pub(crate) fn nearest(
        &self,
        matrix: [f32; 16],
        rect: egui::Rect,
        mouse: egui::Pos2,
        ppp: f32,
    ) -> Option<(Pick, [i32; 2], f32)> {
        self.picks
            .iter()
            .filter_map(|(p, pick)| {
                let v = [p[0], p[1], p[2], 1.0];
                let clip: [f32; 4] =
                    std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * v[c]).sum());
                if clip[3] <= 0.0 {
                    return None;
                }
                let ndc = [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]];
                if ndc.iter().any(|v| v.abs() > 1.0) {
                    return None;
                }
                let xy = rect.center()
                    + egui::vec2(ndc[0] * rect.width() * 0.5, -ndc[1] * rect.height() * 0.5);
                let d = mouse.distance_sq(xy);
                (d < 100.0).then_some((
                    d,
                    ndc[2],
                    *pick,
                    [(xy.x - rect.left()) * ppp, (rect.bottom() - xy.y) * ppp],
                ))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)))
            .map(|(_, z, p, xy)| (p, xy.map(|v| v as i32), z * 0.5 + 0.5))
    }
}
