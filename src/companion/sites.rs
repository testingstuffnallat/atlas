use super::*;
use atlas_core::{Kind, Placement, Slot};
use std::collections::BTreeMap;
#[derive(Default, serde::Serialize)]
pub(super) struct SiteResult {
    site: Site,
    biome: String,
    temperature: Option<f32>,
    solar: Option<f32>,
    radiation: Option<bool>,
    nearest_heat: Option<f32>,
    nearest_wreck: Option<f32>,
    travel: Option<f32>,
    expected: f64,
    groups: [f64; 4],
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    resources: Vec<(String, String, f64, Vec<(String, String, f64)>)>,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    materials: Vec<(String, String, f64)>,
    unknown_yields: Vec<String>,
}
#[derive(serde::Serialize)]
pub(super) struct Comparison {
    results: Vec<SiteResult>,
    radius: f32,
}
#[derive(Clone)]
struct Entity {
    tech: String,
    name: String,
    kind: Kind,
}
fn in_range(a: [f32; 3], b: [f32; 3], radius: f32) -> bool {
    crate::planning::distance_squared(a, b) <= radius * radius
}
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // internal scoring helper with independent inputs
fn compare(
    sites: Vec<Site>,
    radius: f32,
    entities: Vec<Entity>,
    objects: Vec<Placement>,
    slots: Vec<Slot>,
    candidates: BTreeMap<u32, Vec<atlas_core::Candidate>>,
    yields: BTreeMap<usize, crate::resource_estimates::Yield>,
    names: BTreeMap<String, String>,
    background: Vec<(String, Option<f32>, Option<f32>, Option<bool>, Option<f32>)>,
) -> Comparison {
    let mut results = vec![];
    for (site, (biome, temperature, solar, radiation, travel)) in sites.into_iter().zip(background)
    {
        let mut counts = BTreeMap::<usize, f64>::new();
        let mut groups = [0.; 4];
        let mut expected = 0.;
        let mut nearest_heat: Option<f32> = None;
        let mut nearest_wreck: Option<f32> = None;
        for object in &objects {
            let Some(e) = entities.get(object.entity) else {
                continue;
            };
            let distance = crate::planning::distance_squared(site.position, object.position);
            if matches!(e.kind, Kind::ThermalVent | Kind::Geyser) {
                nearest_heat = Some(nearest_heat.unwrap_or(f32::INFINITY).min(distance));
            }
            if matches!(e.kind, Kind::LargeWreck | Kind::Base) {
                nearest_wreck = Some(nearest_wreck.unwrap_or(f32::INFINITY).min(distance));
            }
            if distance > radius * radius {
                continue;
            }
            expected += 1.;
            match e.kind {
                Kind::Material => groups[0] += 1.,
                Kind::Outcrop => groups[1] += 1.,
                Kind::Fauna => groups[2] += 1.,
                Kind::Wreck | Kind::LargeWreck | Kind::Base => groups[3] += 1.,
                _ => {}
            }
            if matches!(
                e.kind,
                Kind::Material | Kind::Outcrop | Kind::Flora | Kind::Food
            ) {
                *counts.entry(object.entity).or_default() += 1.;
            }
        }
        for slot in &slots {
            if slot.density <= 0. || !in_range(site.position, slot.position, radius) {
                continue;
            }
            if let Some(entries) = candidates.get(&slot.biome) {
                for (candidate, count) in atlas_core::expected_candidates(entries, slot) {
                    let Some(e) = entities.get(candidate.entity) else {
                        continue;
                    };
                    expected += count;
                    match e.kind {
                        Kind::Material => groups[0] += count,
                        Kind::Outcrop => groups[1] += count,
                        Kind::Fauna => groups[2] += count,
                        Kind::Wreck | Kind::LargeWreck | Kind::Base => groups[3] += count,
                        _ => {}
                    }
                    if matches!(
                        e.kind,
                        Kind::Material | Kind::Outcrop | Kind::Flora | Kind::Food
                    ) {
                        *counts.entry(candidate.entity).or_default() += count;
                    }
                }
            }
        }
        // Prefab variants with the same TechType share a player-facing resource row.
        let mut by_tech = BTreeMap::<String, (String, f64, BTreeMap<String, f64>, bool)>::new();
        let mut materials = BTreeMap::<String, f64>::new();
        for (entity, count) in counts {
            let e = &entities[entity];
            if e.tech.is_empty() && !yields.contains_key(&entity) {
                continue;
            }
            let identity = if e.tech.is_empty() {
                format!("prefab:{entity}")
            } else {
                e.tech.clone()
            };
            let row =
                by_tech
                    .entry(identity)
                    .or_insert((e.name.clone(), 0., BTreeMap::new(), false));
            row.1 += count;
            if let Some(yield_rule) = yields.get(&entity) {
                for (tech, per_object) in &yield_rule.outputs {
                    *row.2.entry(tech.clone()).or_default() += count * per_object;
                    *materials.entry(tech.clone()).or_default() += count * per_object;
                }
            } else if e.kind == Kind::Material && !e.tech.starts_with("Drillable") {
                row.3 = true;
                *materials.entry(e.tech.clone()).or_default() += count;
            }
            if yields.contains_key(&entity) {
                row.3 = true;
            }
        }
        // Resource types with no recovered yield rule are named rather
        // than silently contributing zero to Expected Materials.
        let mut unknown_yields = by_tech
            .values()
            .filter(|(_, count, drops, known)| *count > 0. && drops.is_empty() && !known)
            .map(|(name, _, _, _)| name.clone())
            .collect::<Vec<_>>();
        unknown_yields.sort();
        unknown_yields.dedup();
        let label = |tech: &String| names.get(tech).cloned().unwrap_or_else(|| pretty(tech));
        let mut resources = by_tech
            .into_iter()
            .map(|(t, (n, c, y, _))| {
                (
                    t,
                    n,
                    c,
                    y.into_iter()
                        .map(|(t, c)| {
                            let n = label(&t);
                            (t, n, c)
                        })
                        .collect(),
                )
            })
            .collect::<Vec<_>>();
        resources.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
        let materials = materials
            .into_iter()
            .map(|(t, c)| {
                let n = label(&t);
                (t, n, c)
            })
            .collect();
        results.push(SiteResult {
            site,
            biome,
            temperature,
            solar,
            radiation,
            nearest_heat: nearest_heat.map(f32::sqrt),
            nearest_wreck: nearest_wreck.map(f32::sqrt),
            travel,
            expected,
            materials,
            unknown_yields,
            groups,
            resources,
        });
    }
    Comparison { results, radius }
}
impl Dashboard {
    pub(super) fn poll_sites(&mut self) {
        if let Some(result) = crate::worker::poll(&mut self.site_receiver) {
            match result {
                Ok(result) => {
                    let matches =
                        result.radius == self.site_radius
                            && result.results.len() == self.sites.len()
                            && result.results.iter().zip(&self.sites).all(|(a, b)| {
                                a.site.name == b.name && a.site.position == b.position
                            });
                    if matches {
                        self.comparison = Some(result);
                    }
                }
                Err(error) => self.site_error = Some(error.into()),
            }
        }
    }
    pub(super) fn begin_compare(
        &mut self,
        ctx: &egui::Context,
        atlas: &crate::Atlas,
        rules: &crate::planning::Data,
        data: &Knowledge,
        save: Option<&Value>,
    ) {
        let sites = self.sites.clone();
        let radius = self.site_radius;
        let entities = atlas
            .meta
            .types
            .iter()
            .map(|e| Entity {
                tech: e.tech.clone(),
                name: if e.tech.starts_with("Drillable") {
                    format!("Large deposit — {}", e.name)
                } else {
                    e.name.clone()
                },
                kind: atlas_core::kind(e),
            })
            .collect();
        let objects = atlas.objects.clone();
        let slots = atlas.slots.clone();
        let candidates = atlas
            .meta
            .candidates
            .iter()
            .filter_map(|(id, entries)| Some((id.parse().ok()?, entries.clone())))
            .collect();
        let names = rules.names.clone();
        let yields = atlas
            .meta
            .types
            .iter()
            .enumerate()
            .filter_map(|(index, e)| {
                // Merge the per-TechType and per-entity tables the same
                // way the map inspector and MCP reports do. Reading only
                // by_entity dropped every yield whose rule was recorded
                // per TechType, leaving Expected Materials empty beside
                // hundreds of nearby outcrops.
                let mut fields = atlas.tech_info["by_tech"][&e.tech]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                if let Some(own) = atlas.tech_info["by_entity"][&e.id].as_object() {
                    fields.extend(own.clone());
                }
                let info = Value::Object(fields);
                crate::resource_estimates::for_entity(&info, &names, &e.tech, atlas_core::kind(e))
                    .map(|y| (index, y))
            })
            .collect();
        let background = sites
            .iter()
            .map(|site| {
                let index = atlas_core::map_index(&atlas.meta, site.position[0], site.position[2]);
                let biome = index
                    .and_then(|i| {
                        atlas
                            .maps
                            .iter()
                            .filter_map(|m| {
                                let h = *m.heights.get(i)?;
                                let region = *m.regions.get(i)?;
                                if !h.is_finite() {
                                    return None;
                                }
                                let name = m.names.get(region as usize)?;
                                Some(((h - site.position[1]).abs(), name.clone()))
                            })
                            .min_by(|a, b| a.0.total_cmp(&b.0))
                            .map(|(_, name)| name)
                    })
                    .unwrap_or_else(|| "Unknown biome".into());
                let depth = (-site.position[1]).max(0.);
                let temperature = rules
                    .base_temperature(&biome)
                    .map(|base| rules.adjusted_temperature(base, depth, 0.5));
                let solar = data.solar["max_depth"]
                    .as_f64()
                    .filter(|v| *v > 0.)
                    .and_then(|max| {
                        crate::base_planner_energy::curve(
                            &data.solar["curve"],
                            ((max as f32 - depth) / max as f32).clamp(0., 1.),
                        )
                    });
                let radiation = save.and_then(|s| {
                    let center = completion::point(&s["radiation"], "position")?;
                    let radius = s["radiation"]["current_radius"].as_f64()? as f32;
                    Some(in_range(site.position, center, radius))
                });
                let travel = save
                    .and_then(|s| s["locations"].as_array())
                    .and_then(|v| v.iter().find(|v| v["name"] == "Player"))
                    .and_then(|v| completion::point(v, "position"))
                    .map(|p| crate::planning::distance_squared(p, site.position).sqrt());
                (biome, temperature, solar, radiation, travel)
            })
            .collect();
        self.site_error = None;
        self.site_receiver = Some(crate::worker::spawn(ctx.clone(), move || {
            compare(
                sites, radius, entities, objects, slots, candidates, yields, names, background,
            )
        }));
    }

    #[allow(clippy::too_many_arguments)] // UI entry point mirroring caller state
    pub(super) fn sites_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        data: &Knowledge,
        rules: &crate::planning::Data,
        save: Option<&Value>,
        atlas: Option<&crate::Atlas>,
        action: &mut Option<Action>,
    ) {
        let mut changed = false;
        crate::ui_polish::button_group(ui, |ui| {
            let pick = ui.add_enabled(
                self.sites.len() < 4,
                egui::Button::new("Choose site on map"),
            );
            if self.sites.len() >= 4 {
                pick.on_disabled_hover_text(
                    "Four sites is the comparison limit. Remove one first.",
                );
            } else if pick.clicked() {
                *action = Some(Action::PickSite)
            }
            let add = ui.add_enabled(self.sites.len() < 4, egui::Button::new("Add Coordinates"));
            if self.sites.len() >= 4 {
                add.on_disabled_hover_text("Four sites is the comparison limit. Remove one first.");
            } else if add.clicked() {
                self.add_site([0., -100., 0.]);
                changed = true
            }
            if let Some(p) = save
                .and_then(|s| s["locations"].as_array())
                .and_then(|v| v.iter().find(|v| v["name"] == "Player"))
                .and_then(|v| completion::point(v, "position"))
            {
                let use_player = ui.add_enabled(
                    self.sites.len() < 4,
                    egui::Button::new("Use Player Location"),
                );
                if self.sites.len() >= 4 {
                    use_player.on_disabled_hover_text(
                        "Four sites is the comparison limit. Remove one first.",
                    );
                } else if use_player.clicked() {
                    self.add_site(p);
                    changed = true
                }
            }
            ui.label("Search Radius");
            changed |= crate::ui_polish::slider(
                ui,
                egui::Slider::new(&mut self.site_radius, 50.0..=1000.).suffix(" m"),
                "",
                "1000 m",
            )
            .changed();
        });
        let mut remove = None;
        crate::ui_polish::collapsing_header(ui, "Site coordinates")
            .default_open(true)
            .show(ui, |ui| {
                for (i, site) in self.sites.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            changed |= ui
                                .add(egui::TextEdit::singleline(&mut site.name).desired_width(130.))
                                .changed();
                            for (axis, label) in ["X", "Y", "Z"].iter().enumerate() {
                                ui.label(*label);
                                changed |= ui
                                    .add(
                                        egui::DragValue::new(&mut site.position[axis])
                                            .range(-100000.0..=100000.)
                                            .speed(1.),
                                    )
                                    .changed();
                            }
                            if ui
                                .add(crate::ui_polish::danger_small_button("Remove"))
                                .clicked()
                            {
                                remove = Some(i)
                            }
                        });
                    });
                }
            });
        if let Some(i) = remove {
            self.sites.remove(i);
            changed = true
        }
        if changed {
            self.comparison = None;
        }
        ui.horizontal(|ui| {
            let compare = ui.add_enabled(
                atlas.is_some() && !self.sites.is_empty() && self.site_receiver.is_none(),
                egui::Button::new("Compare Sites"),
            );
            if atlas.is_none() {
                compare.on_disabled_hover_text("Import a map first.");
            } else if self.sites.is_empty() {
                compare.on_disabled_hover_text("Add at least one site first.");
            } else if self.site_receiver.is_some() {
                compare.on_disabled_hover_text("A comparison is already running.");
            } else if compare.clicked()
                && let Some(atlas) = atlas
            {
                self.begin_compare(ctx, atlas, rules, data, save);
            }
            if self.site_receiver.is_some() {
                crate::ui_polish::loading_row(ui, "Comparing nearby resources…");
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        });
        if atlas.is_none() {
            Self::import_hint(ui, "Import a map to compare sites.", "map", action);
            return;
        }
        if let Some(error) = &self.site_error {
            crate::ui_polish::error_label(ui, error);
        }
        let Some(comparison) = &self.comparison else {
            if self.sites.is_empty() {
                card(ui, |ui| {
                    ui.strong("Compare up to four locations");
                    ui.weak("Choose sites on the map or use coordinates.");
                });
            }
            return;
        };
        ui.weak(format!(
            "Within {:.0} m in all directions, expected totals, noon temperature estimate",
            comparison.radius
        ));
        crate::ui_polish::central_scroll(ui, "site-comparison", |ui| {
            ui.columns(comparison.results.len().max(1), |cols| {
                for (col, result) in cols.iter_mut().zip(&comparison.results) {
                    card(col, |ui| {
                        ui.strong(&result.site.name);
                        ui.colored_label(
                            ACCENT(),
                            crate::identifiers::id_label(&pretty(&result.biome), &result.biome),
                        );
                        ui.label(format!("Depth {:.0} m", (-result.site.position[1]).max(0.)));
                        ui.label(format!(
                            "Water estimate {}",
                            amount(result.temperature.map(|v| v as f64), "°C")
                        ));
                        ui.label(format!(
                            "Solar depth factor {}",
                            result
                                .solar
                                .map(|v| format!("{:.0}%", v * 100.))
                                .unwrap_or_else(|| "—".into())
                        ));
                        ui.label(format!(
                            "Nearest vent / geyser: {}",
                            amount(result.nearest_heat.map(|v| v as f64), " m")
                        ));
                        ui.label(format!(
                            "Nearest wreck / base: {}",
                            amount(result.nearest_wreck.map(|v| v as f64), " m")
                        ));
                        if result.travel.is_some() {
                            ui.label(format!(
                                "From player (straight line): {}",
                                amount(result.travel.map(|v| v as f64), " m")
                            ));
                        }
                        badge(
                            ui,
                            match result.radiation {
                                Some(true) => "Inside saved radiation area",
                                Some(false) => "Outside saved radiation area",
                                None => "Radiation: no save reading",
                            },
                            if result.radiation == Some(true) {
                                RED()
                            } else {
                                MUTED()
                            },
                        );
                        if ui.small_button("Find on Map").clicked() {
                            *action = Some(Action::Map {
                                tech: None,
                                position: Some(result.site.position),
                            })
                        }
                        ui.separator();
                        ui.label(format!(
                            "Expected objects: {}",
                            floor_count(result.expected)
                        ));
                        ui.weak("Expected objects by type");
                        // Each axis scales to the largest compared site on
                        // that axis. A shared maximum let fauna counts in
                        // the thousands crush outcrops and wrecks to the
                        // centre even with square-root scaling; the counts
                        // beside each label stay absolute.
                        let mut maxima = [1_f64; 4];
                        for other in &comparison.results {
                            for (axis, value) in other.groups.iter().enumerate() {
                                maxima[axis] = maxima[axis].max(*value);
                            }
                        }
                        radar(ui, result.groups, maxima);
                        ui.weak("Each axis scaled to the largest compared site");
                        crate::ui_polish::collapsing_header(ui, "Nearby resources — most expected first")
                            .default_open(true)
                            .id_salt(("site-resources", &result.site.name))
                            .show(ui, |ui| {
                                for (tech, name, count, drops) in &result.resources {
                                    let heading = format!(
                                        "{} × {}",
                                        crate::identifiers::tech_label(
                                            name,
                                            tech.strip_prefix("prefab:").unwrap_or(tech),
                                        ),
                                        floor_count(*count)
                                    );
                                    if drops.is_empty() {
                                        if ui
                                            .small_button(&heading)
                                            .on_hover_text("Find on Map")
                                            .clicked()
                                        {
                                            *action = Some(Action::Map {
                                                tech: Some(tech.clone()),
                                                position: Some(result.site.position),
                                            });
                                        }
                                    } else {
                                        crate::ui_polish::collapsing_header(ui, &heading)
                                            .id_salt(("resource-yield", &result.site.name, tech))
                                            .default_open(true)
                                            .show(ui, |ui| {
                                                if ui.small_button("Find on Map").clicked() {
                                                    *action = Some(Action::Map {
                                                        tech: Some(tech.clone()),
                                                        position: Some(result.site.position),
                                                    });
                                                }
                                                for (tech, name, count) in drops {
                                                    ui.colored_label(
                                                        ACCENT(),
                                                        format!(
                                                            "{} × {}",
                                                            crate::identifiers::tech_label(
                                                                name, tech
                                                            ),
                                                            floor_count(*count)
                                                        ),
                                                    );
                                                }
                                            });
                                    }
                                }
                                ui.separator();
                                ui.strong("Expected Materials");
                                for (tech, name, count) in &result.materials {
                                    ui.label(format!(
                                        "{} × {}",
                                        crate::identifiers::tech_label(name, tech),
                                        floor_count(*count)
                                    ));
                                }
                                if !result.unknown_yields.is_empty() {
                                    ui.weak(format!(
                                        "No yield data for {}, excluded above. Reimport Map data if this persists.",
                                        result.unknown_yields.join(", ")
                                    ));
                                }
                                ui.weak("Estimates, rounded down. Actual finds vary.");
                            });
                    });
                }
            })
        });
    }
}
fn radar(ui: &mut egui::Ui, counts: [f64; 4], maxima: [f64; 4]) {
    let size = ui.available_width().clamp(70., 190.);
    let (r, _) = ui.allocate_exact_size(egui::vec2(size, size + 35.), egui::Sense::hover());
    let center = r.center() - egui::vec2(0., 12.);
    let radius = size * 0.31;
    let names = ["Loose Materials", "Outcrops", "Fauna", "Wrecks / Bases"];
    let mut points = vec![];
    for (i, n) in counts.iter().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::FRAC_PI_2;
        let dir = egui::vec2(angle.cos(), angle.sin());
        let edge = center + dir * radius;
        ui.painter().line_segment(
            [center, edge],
            Stroke::new(1_f32, crate::ui_polish::WIDGET_STROKE()),
        );
        crate::ui_polish::painted_label(
            ui.painter(),
            center + dir * (radius + 15.),
            egui::Align2::CENTER_CENTER,
            &format!("{}\n{}", names[i], floor_count(*n)),
            crate::ui_polish::diagram_font(ui, 0.56),
            MUTED(),
            size * 0.48,
        );
        points.push(center + dir * (radius * (*n / maxima[i].max(1.)).sqrt() as f32).max(2.));
    }
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        ACCENT().gamma_multiply(0.16),
        Stroke::new(1.5_f32, ACCENT()),
    ));
}
fn floor_count(value: f64) -> u64 {
    (value + 1e-7).floor().max(0.) as u64
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spatial_range_includes_depth() {
        assert!(!in_range([0., -100., 0.], [0., 0., 0.], 50.));
        assert!(in_range([0., -100., 0.], [0., -75., 0.], 50.));
    }
    #[test]
    fn shared_candidates_produce_expected_outcrops_and_materials() {
        let entities = vec![
            Entity {
                tech: "LimestoneChunk".into(),
                name: "Limestone".into(),
                kind: Kind::Outcrop,
            },
            Entity {
                tech: "SandstoneChunk".into(),
                name: "Sandstone".into(),
                kind: Kind::Outcrop,
            },
        ];
        let slot = Slot {
            position: [0.; 3],
            biome: 1,
            mask: 1,
            density: 1.,
            source: 0,
        };
        let candidates = vec![
            atlas_core::Candidate {
                entity: 0,
                slot: 0,
                weight: 0.1,
                count: 1,
            },
            atlas_core::Candidate {
                entity: 1,
                slot: 0,
                weight: 0.05,
                count: 1,
            },
        ];
        let yields = BTreeMap::from([
            (
                0,
                crate::resource_estimates::Yield {
                    outputs: BTreeMap::from([("Titanium".into(), 0.5), ("Copper".into(), 0.5)]),
                },
            ),
            (
                1,
                crate::resource_estimates::Yield {
                    outputs: BTreeMap::from([
                        ("Silver".into(), 1. / 3.),
                        ("Gold".into(), 1. / 3.),
                        ("Lead".into(), 1. / 3.),
                    ]),
                },
            ),
        ]);
        let result = compare(
            vec![Site {
                name: "Test".into(),
                position: [0.; 3],
            }],
            100.,
            entities,
            vec![],
            vec![slot; 500],
            BTreeMap::from([(1, candidates)]),
            yields,
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
        );
        let r = &result.results[0];
        assert_eq!(floor_count(r.groups[1]), 75);
        assert_eq!(
            floor_count(
                r.resources
                    .iter()
                    .find(|r| r.0 == "LimestoneChunk")
                    .unwrap()
                    .2
            ),
            50
        );
        assert_eq!(
            floor_count(
                r.resources
                    .iter()
                    .find(|r| r.0 == "SandstoneChunk")
                    .unwrap()
                    .2
            ),
            25
        );
        for (tech, _, n) in &r.materials {
            assert_eq!(
                floor_count(*n),
                if tech == "Titanium" || tech == "Copper" {
                    25
                } else {
                    8
                }
            );
        }
    }
    #[test]
    fn density_normalization_counts_competitors_and_spawn_groups() {
        let slot = Slot {
            position: [0.; 3],
            biome: 1,
            mask: 1,
            density: 0.5,
            source: 0,
        };
        let candidates = vec![
            atlas_core::Candidate {
                entity: 0,
                slot: 0,
                weight: 0.5,
                count: 1,
            },
            atlas_core::Candidate {
                entity: 1,
                slot: 0,
                weight: 1.5,
                count: 4,
            },
            atlas_core::Candidate {
                entity: 2,
                slot: 1,
                weight: 100.,
                count: 1,
            },
        ];
        let e = atlas_core::expected_candidates(&candidates, &slot);
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].1, 0.25);
        assert_eq!(e[1].1, 3.);
    }
    #[test]
    fn installed_world_has_nonzero_outcrops_and_deposit_yields() {
        let Some(root) = std::env::var_os("ATLAS_RESOURCE_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        let meta: atlas_core::Metadata =
            serde_json::from_slice(&std::fs::read(root.join("metadata.json")).unwrap()).unwrap();
        let info: Value =
            serde_json::from_slice(&std::fs::read(root.join("tech-info.json")).unwrap()).unwrap();
        let planning = crate::planning::load_for_test(
            &std::env::var_os("ATLAS_RESOURCE_TEST_RULES")
                .map(PathBuf::from)
                .unwrap(),
        );
        let entities = meta
            .types
            .iter()
            .map(|e| Entity {
                tech: e.tech.clone(),
                name: if e.tech.starts_with("Drillable") {
                    format!("Large deposit — {}", e.name)
                } else {
                    e.name.clone()
                },
                kind: atlas_core::kind(e),
            })
            .collect();
        let yields = meta
            .types
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                crate::resource_estimates::from_info(&info["by_entity"][&e.id], &planning.names)
                    .map(|y| (i, y))
            })
            .collect();
        let candidates = meta
            .candidates
            .into_iter()
            .filter_map(|(id, c)| Some((id.parse().ok()?, c)))
            .collect();
        let objects =
            atlas_core::placements(&std::fs::read(root.join("objects.bin")).unwrap()).unwrap();
        let slots = atlas_core::slots(&std::fs::read(root.join("slots.bin")).unwrap()).unwrap();
        let result = compare(
            vec![Site {
                name: "Local reference".into(),
                position: [0., -30., 0.],
            }],
            500.,
            entities,
            objects,
            slots,
            candidates,
            yields,
            planning.names.clone(),
            vec![("Biome".into(), None, None, None, None)],
        );
        let r = &result.results[0];
        assert!(r.groups[1] > 0.);
        assert!(
            r.materials
                .iter()
                .any(|(t, _, n)| t == "Titanium" && *n > 0.)
        );
        eprintln!(
            "Actual data: expected outcrops {}, materials {:?}",
            r.groups[1], r.materials
        );
    }
    #[test]
    fn candidate_variants_do_not_multiply_resource_slots() {
        let entities = vec![
            Entity {
                tech: "Ore".into(),
                name: "Ore".into(),
                kind: Kind::Material,
            },
            Entity {
                tech: "Ore".into(),
                name: "Ore variant".into(),
                kind: Kind::Material,
            },
            Entity {
                tech: "Vent".into(),
                name: "Vent".into(),
                kind: Kind::ThermalVent,
            },
            Entity {
                tech: "Wreck".into(),
                name: "Wreck".into(),
                kind: Kind::LargeWreck,
            },
        ];
        let objects = vec![
            Placement {
                position: [0., 0., 0.],
                entity: 0,
                source: 0,
            },
            Placement {
                position: [500., 0., 0.],
                entity: 2,
                source: 0,
            },
            Placement {
                position: [1000., 0., 0.],
                entity: 3,
                source: 0,
            },
        ];
        let slots = vec![
            Slot {
                position: [0., 0., 0.],
                biome: 1,
                mask: 1,
                density: 1.,
                source: 0,
            },
            Slot {
                position: [0., 0., 0.],
                biome: 1,
                mask: 2,
                density: 1.,
                source: 0,
            },
        ];
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0., 0., 0.],
            }],
            100.,
            entities,
            objects,
            slots,
            BTreeMap::from([(
                1,
                vec![
                    atlas_core::Candidate {
                        entity: 0,
                        slot: 0,
                        weight: 0.5,
                        count: 1,
                    },
                    atlas_core::Candidate {
                        entity: 1,
                        slot: 0,
                        weight: 0.5,
                        count: 1,
                    },
                ],
            )]),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), Some(20.), Some(1.), None, Some(10.))],
        );
        let row = &result.results[0];
        assert_eq!(row.expected, 2.);
        assert_eq!(row.resources[0].2, 2.);
        assert_eq!(row.nearest_heat, Some(500.));
        assert_eq!(row.nearest_wreck, Some(1000.));
    }
    #[test]
    fn bases_count_with_wrecks_and_set_nearest_site() {
        let entities = vec![Entity {
            tech: String::new(),
            name: "Alterra base".into(),
            kind: Kind::Base,
        }];
        let objects = vec![Placement {
            position: [30., 0., 40.],
            entity: 0,
            source: 0,
        }];
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            entities,
            objects,
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
        );
        let row = &result.results[0];
        assert_eq!(row.groups[3], 1.);
        assert_eq!(row.nearest_wreck, Some(50.));
    }
}
