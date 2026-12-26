use super::*;
use crate::ui_polish::HoverTextOnce as _;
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
    /// Nearest fixed placement whose imported tech info carries
    /// bite/attack/melee damage evidence. None means no such
    /// placement is in the imported data, not that the site is safe.
    nearest_predator: Option<f32>,
    /// Expected attack-capable fauna within the search radius,
    /// fixed placements plus normalised spawn-slot expectations.
    predator_expected: f64,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    predators: Vec<(String, String, f64, Option<f32>)>,
    /// Expected resource objects within the base and fully upgraded
    /// scanner radii. None when scanner rules were not imported.
    scanner_counts: Option<[f64; 2]>,
    /// No entrance records exist in the companion model, so this
    /// stays unknown rather than being guessed from terrain.
    nearest_entrance: Option<f32>,
    /// Expected material units weighted by distance decay, so a
    /// deposit beside the site counts for more than one at the
    /// edge of the search radius.
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    decayed_materials: Vec<(String, String, f64)>,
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
    /// Base and fully upgraded scanner radii from the imported
    /// scanner rules, when those rules are available.
    scanner_radii: Option<[f32; 2]>,
    /// Whether any imported entity carries attack damage evidence.
    /// Without it, predator safety is unknown, never perfect.
    attack_data_known: bool,
}
#[derive(Clone)]
struct Entity {
    tech: String,
    name: String,
    kind: Kind,
    /// Imported tech info carries bite/attack/melee damage
    /// evidence, the same evidence the MCP reports use. This is
    /// attack capability, not proof of hostility.
    attack: bool,
}

/// Distance decay for the site score: 1 at the site, 0.5 at the
/// search radius. An Atlas heuristic, not a game rule; see
/// docs/TARGETED_RULES.md.
fn decay(distance: f32, radius: f32) -> f64 {
    let scaled = (distance / radius.max(1.)) as f64;
    1. / (1. + scaled * scaled)
}
fn is_resource(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Material | Kind::Outcrop | Kind::Flora | Kind::Food
    )
}
fn in_range(a: [f32; 3], b: [f32; 3], radius: f32) -> bool {
    crate::planning::distance_squared(a, b) <= radius * radius
}
#[allow(clippy::too_many_arguments, clippy::type_complexity)] // internal scoring helper with independent inputs
fn compare(
    sites: Vec<Site>,
    radius: f32,
    scanner_radii: Option<[f32; 2]>,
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
        let mut decayed_counts = BTreeMap::<usize, f64>::new();
        let mut predator_species = BTreeMap::<String, (String, f64, Option<f32>)>::new();
        let mut predator_expected = 0.;
        let mut nearest_predator: Option<f32> = None;
        let mut scanner_counts = scanner_radii.map(|_| [0.; 2]);
        let scan_limit = scanner_radii.map(|r| r[1]).unwrap_or(0.);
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
            if e.kind == Kind::Fauna && e.attack {
                nearest_predator = Some(nearest_predator.unwrap_or(f32::INFINITY).min(distance));
                if distance <= radius * radius {
                    predator_expected += 1.;
                    let row = predator_species.entry(e.tech.clone()).or_insert((
                        e.name.clone(),
                        0.,
                        None,
                    ));
                    row.1 += 1.;
                    let nearest = distance.sqrt();
                    row.2 = Some(row.2.map_or(nearest, |old| old.min(nearest)));
                }
            }
            if let (Some(radii), Some(counts)) = (scanner_radii, scanner_counts.as_mut())
                && is_resource(e.kind)
            {
                for (slot, limit) in counts.iter_mut().zip(radii) {
                    if distance <= limit * limit {
                        *slot += 1.;
                    }
                }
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
            if is_resource(e.kind) {
                *counts.entry(object.entity).or_default() += 1.;
                *decayed_counts.entry(object.entity).or_default() += decay(distance.sqrt(), radius);
            }
        }
        for slot in &slots {
            if slot.density <= 0. || !in_range(site.position, slot.position, radius.max(scan_limit))
            {
                continue;
            }
            let slot_distance =
                crate::planning::distance_squared(site.position, slot.position).sqrt();
            let within = slot_distance <= radius;
            if let Some(entries) = candidates.get(&slot.biome) {
                for (candidate, count) in atlas_core::expected_candidates(entries, slot) {
                    let Some(e) = entities.get(candidate.entity) else {
                        continue;
                    };
                    if let (Some(radii), Some(counts)) = (scanner_radii, scanner_counts.as_mut())
                        && is_resource(e.kind)
                    {
                        for (slot_count, limit) in counts.iter_mut().zip(radii) {
                            if slot_distance <= limit {
                                *slot_count += count;
                            }
                        }
                    }
                    if !within {
                        continue;
                    }
                    if e.kind == Kind::Fauna && e.attack {
                        predator_expected += count;
                        let row = predator_species.entry(e.tech.clone()).or_insert((
                            e.name.clone(),
                            0.,
                            None,
                        ));
                        row.1 += count;
                    }
                    expected += count;
                    match e.kind {
                        Kind::Material => groups[0] += count,
                        Kind::Outcrop => groups[1] += count,
                        Kind::Fauna => groups[2] += count,
                        Kind::Wreck | Kind::LargeWreck | Kind::Base => groups[3] += count,
                        _ => {}
                    }
                    if is_resource(e.kind) {
                        *counts.entry(candidate.entity).or_default() += count;
                        *decayed_counts.entry(candidate.entity).or_default() +=
                            count * decay(slot_distance, radius);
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
        let mut decayed = BTreeMap::<String, f64>::new();
        for (entity, count) in decayed_counts {
            let e = &entities[entity];
            if let Some(yield_rule) = yields.get(&entity) {
                for (tech, per_object) in &yield_rule.outputs {
                    *decayed.entry(tech.clone()).or_default() += count * per_object;
                }
            } else if e.kind == Kind::Material
                && !e.tech.is_empty()
                && !e.tech.starts_with("Drillable")
            {
                *decayed.entry(e.tech.clone()).or_default() += count;
            }
        }
        let mut decayed_materials = decayed
            .into_iter()
            .map(|(t, c)| {
                let n = label(&t);
                (t, n, c)
            })
            .collect::<Vec<_>>();
        decayed_materials.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
        let mut predators = predator_species
            .into_iter()
            .map(|(tech, (name, count, nearest))| (tech, name, count, nearest))
            .collect::<Vec<_>>();
        predators.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
        results.push(SiteResult {
            site,
            biome,
            temperature,
            solar,
            radiation,
            nearest_heat: nearest_heat.map(f32::sqrt),
            nearest_wreck: nearest_wreck.map(f32::sqrt),
            nearest_predator: nearest_predator.map(f32::sqrt),
            predator_expected,
            predators,
            scanner_counts,
            nearest_entrance: None,
            decayed_materials,
            travel,
            expected,
            materials,
            unknown_yields,
            groups,
            resources,
        });
    }
    Comparison {
        results,
        radius,
        scanner_radii,
        attack_data_known: entities.iter().any(|e| e.attack),
    }
}

/// One scored component: label, 0–100 value when known, and the
/// evidence behind it. Unknown components are excluded from the
/// total and the remaining weights renormalise, so missing data
/// never reads as a zero or a perfect score.
struct ScorePart {
    label: &'static str,
    value: Option<f64>,
    weight: f64,
    detail: String,
}
struct SiteScore {
    total: Option<f64>,
    parts: Vec<ScorePart>,
}
/// Transparent Atlas heuristic, not a game rule: resources 40,
/// solar 20, thermal 20, safety 20, each saturating rather than
/// linear. Depth, radiation and entrances are shown but not
/// scored, because no imported rule says what depth is best and
/// entrance data does not exist in the companion model. See
/// docs/TARGETED_RULES.md.
fn site_score(
    result: &SiteResult,
    attack_data_known: bool,
    wanted: &std::collections::BTreeSet<String>,
) -> SiteScore {
    let units: f64 = result
        .decayed_materials
        .iter()
        .filter(|(tech, _, _)| wanted.is_empty() || wanted.contains(tech))
        .map(|(_, _, count)| count)
        .sum();
    let parts = vec![
        ScorePart {
            label: if wanted.is_empty() {
                "All Materials"
            } else {
                "Wanted Materials"
            },
            value: Some(100. * (1. - (-units / 50.).exp())),
            weight: 40.,
            detail: format!("{units:.1} distance-weighted expected units"),
        },
        ScorePart {
            label: "Solar",
            value: result.solar.map(|v| (v as f64 * 100.).clamp(0., 100.)),
            weight: 20.,
            detail: result
                .solar
                .map(|v| format!("{:.0}% at depth", v * 100.))
                .unwrap_or_else(|| "Unknown".into()),
        },
        ScorePart {
            label: "Thermal",
            value: result
                .nearest_heat
                .map(|d| 100. * (-(d as f64) / 300.).exp()),
            weight: 20.,
            detail: result
                .nearest_heat
                .map(|d| format!("nearest vent {d:.0} m"))
                .unwrap_or_else(|| "No vent in imported data".into()),
        },
        ScorePart {
            label: "Safety",
            value: attack_data_known.then(|| 100. * (-result.predator_expected / 5.).exp()),
            weight: 20.,
            detail: if attack_data_known {
                format!(
                    "{:.1} attack-capable fauna expected",
                    result.predator_expected
                )
            } else {
                "No attack data imported".into()
            },
        },
    ];
    let known_weight: f64 = parts
        .iter()
        .filter(|part| part.value.is_some())
        .map(|part| part.weight)
        .sum();
    let total = (known_weight > 0.).then(|| {
        parts
            .iter()
            .filter_map(|part| part.value.map(|value| value * part.weight))
            .sum::<f64>()
            / known_weight
    });
    SiteScore { total, parts }
}
/// Sites, search radius and wanted materials survive a restart in
/// the game state directory, like manual completion marks. Only
/// user-authored choices are stored, never imported data.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct PersistedSites {
    sites: Vec<Site>,
    radius: f32,
    wanted: std::collections::BTreeSet<String>,
    wanted_only: bool,
}
impl Dashboard {
    pub(super) fn load_sites(&mut self) {
        if self.sites_loaded {
            return;
        }
        self.sites_loaded = true;
        let stored: PersistedSites =
            crate::persistence::load_state(&self.sites_path, PersistedSites::default());
        // A site picked before the first Tools render wins over the
        // stored list; wanted materials still load either way.
        if self.sites.is_empty() {
            self.sites = stored
                .sites
                .into_iter()
                .filter(|site| {
                    site.name.len() <= 256
                        && site
                            .position
                            .iter()
                            .all(|axis| axis.is_finite() && axis.abs() <= 100_000.)
                })
                .take(4)
                .collect();
        }
        if stored.radius.is_finite() && stored.radius > 0. {
            self.site_radius = stored.radius.clamp(50., 1000.);
        }
        self.wanted_materials = stored
            .wanted
            .into_iter()
            .filter(|tech| !tech.is_empty() && tech.len() <= 128)
            .take(1000)
            .collect();
        self.wanted_only = stored.wanted_only;
    }
    pub(super) fn save_sites(&mut self) {
        if !self.sites_loaded {
            self.load_sites();
        }
        crate::persistence::save(
            &self.sites_path,
            &PersistedSites {
                sites: self.sites.clone(),
                radius: self.site_radius,
                wanted: self.wanted_materials.clone(),
                wanted_only: self.wanted_only,
            },
        );
    }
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
                    format!("Large deposit – {}", e.name)
                } else {
                    e.name.clone()
                },
                kind: atlas_core::kind(e),
                attack: {
                    let mut fields = atlas.tech_info["by_tech"][&e.tech]
                        .as_object()
                        .cloned()
                        .unwrap_or_default();
                    if let Some(own) = atlas.tech_info["by_entity"][&e.id].as_object() {
                        fields.extend(own.clone());
                    }
                    fields.keys().any(|key| {
                        let key = key.to_lowercase();
                        key.contains("damage")
                            && (key.contains("bite")
                                || key.contains("attack")
                                || key.contains("melee"))
                    })
                },
            })
            .collect();
        let scanner_radii = rules.scan_rules(0, 0).map(|(base, _)| {
            let slots = rules.scanner.upgrade_slots.unwrap_or(0).min(100) as u32;
            let max = rules
                .scan_rules(slots, 0)
                .map(|(range, _)| range)
                .unwrap_or(base);
            [base, max]
        });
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
                sites,
                radius,
                scanner_radii,
                entities,
                objects,
                slots,
                candidates,
                yields,
                names,
                background,
            )
        }));
    }

    fn add_materials_window(&mut self, ctx: &egui::Context, rules: &crate::planning::Data) {
        if !self.add_materials_open {
            return;
        }
        let catalogue = filter_material_catalogue(
            material_catalogue(rules, self.comparison.as_ref(), &self.wanted_materials),
            &self.add_materials_search,
        );
        let wanted = self.wanted_materials.clone();
        let mut open = true;
        let mut action: Option<bool> = None;
        crate::ui_polish::dialog_window(
            ctx,
            "Add Materials",
            Some(&mut open),
            crate::ui_polish::DialogOptions::default()
                .resizable()
                .default_size([420., 520.])
                .min_size([300., 320.])
                .anchor_center()
                .id("add-materials"),
            |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_materials_search)
                        .hint_text("Search materials…")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(crate::ui_polish::SPACE_SM);
                let searching = !self.add_materials_search.trim().is_empty();
                egui::ScrollArea::vertical()
                    .id_salt("add-materials-list")
                    .max_height((ui.available_height() - 52.).max(120.))
                    .show(ui, |ui| {
                        if catalogue.is_empty() {
                            ui.weak("No materials found.");
                        }
                        for (category, items) in &catalogue {
                            crate::ui_polish::collapsing_header(
                                ui,
                                &format!("{} ({})", category, items.len()),
                            )
                            .id_salt(("add-materials-group", category))
                            .default_open(true)
                            .open(searching.then_some(true))
                            .show(ui, |ui| {
                                for (tech, name) in items {
                                    let already = wanted.contains(tech);
                                    let mut ticked =
                                        already || self.add_materials_selected.contains(tech);
                                    let label = crate::identifiers::tech_label(name, tech);
                                    if ui
                                        .add_enabled(
                                            !already,
                                            egui::Checkbox::new(&mut ticked, label),
                                        )
                                        .changed()
                                    {
                                        if ticked {
                                            self.add_materials_selected.insert(tech.clone());
                                        } else {
                                            self.add_materials_selected.remove(tech);
                                        }
                                    }
                                }
                            });
                            ui.add_space(crate::ui_polish::SPACE_XS);
                        }
                    });
                ui.add_space(crate::ui_polish::SPACE_SM);
                ui.separator();
                ui.add_space(crate::ui_polish::SPACE_SM);
                ui.horizontal_wrapped(|ui| {
                    let count = self.add_materials_selected.len();
                    if ui
                        .add_enabled(count > 0, egui::Button::new(format!("Add ({count})")))
                        .clicked()
                    {
                        action = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        action = Some(false);
                    }
                });
            },
        );
        match action {
            Some(true) => {
                self.wanted_materials
                    .extend(std::mem::take(&mut self.add_materials_selected));
                self.add_materials_open = false;
                self.save_sites();
            }
            Some(false) => {
                self.add_materials_selected.clear();
                self.add_materials_open = false;
            }
            None if !open => {
                self.add_materials_selected.clear();
                self.add_materials_open = false;
            }
            None => {}
        }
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
        card(ui, |ui| {
            ui.strong("Sites");
            crate::ui_polish::button_group(ui, |ui| {
                let pick = ui.add_enabled(
                    self.sites.len() < 4,
                    egui::Button::new("Choose site on map"),
                );
                if self.sites.len() >= 4 {
                    pick.disabled_hover_text_once(
                        "Four sites is the comparison limit. Remove one first.",
                    );
                } else if pick.clicked() {
                    *action = Some(Action::PickSite)
                }
                let add =
                    ui.add_enabled(self.sites.len() < 4, egui::Button::new("Add Coordinates"));
                if self.sites.len() >= 4 {
                    add.disabled_hover_text_once(
                        "Four sites is the comparison limit. Remove one first.",
                    );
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
                        use_player.disabled_hover_text_once(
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
                                    .add(
                                        egui::TextEdit::singleline(&mut site.name)
                                            .desired_width(130.),
                                    )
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
                self.save_sites();
            }
            ui.horizontal(|ui| {
                let compare = ui.add_enabled(
                    atlas.is_some() && !self.sites.is_empty() && self.site_receiver.is_none(),
                    egui::Button::new("Compare Sites"),
                );
                if atlas.is_none() {
                    compare.disabled_hover_text_once("Import a map first.");
                } else if self.sites.is_empty() {
                    compare.disabled_hover_text_once("Add at least one site first.");
                } else if self.site_receiver.is_some() {
                    compare.disabled_hover_text_once("A comparison is already running.");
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
        });
        if let Some(error) = &self.site_error {
            crate::ui_polish::error_label(ui, error);
        }
        card(ui, |ui| {
            ui.strong("Wanted Materials");
            ui.horizontal_wrapped(|ui| {
                if ui.checkbox(&mut self.wanted_only, "Wanted Only").changed() {
                    self.save_sites();
                }
                if ui.button("Add Materials...").clicked() {
                    self.add_materials_open = true;
                    self.add_materials_search.clear();
                    self.add_materials_selected.clear();
                }
                if self.wanted_materials.is_empty() {
                } else {
                    ui.weak(format!(
                        "{} wanted material{}",
                        self.wanted_materials.len(),
                        if self.wanted_materials.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ));
                    if ui.small_button("Clear Wanted").clicked() {
                        self.wanted_materials.clear();
                        self.save_sites();
                    }
                }
            });
            if !self.wanted_materials.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    for tech in &self.wanted_materials {
                        let name = rules
                            .names
                            .get(tech)
                            .cloned()
                            .unwrap_or_else(|| pretty(tech));
                        badge(ui, &crate::identifiers::tech_label(&name, tech), ACCENT());
                    }
                });
            }
        });
        self.add_materials_window(ctx, rules);
        if atlas.is_none() {
            Self::import_hint(ui, "Import a map to compare sites.", "map", action);
            return;
        }
        let wanted = self.wanted_materials.clone();
        let wanted_only = self.wanted_only;
        let mut wanted_toggles: Vec<String> = vec![];
        let Some(comparison) = &self.comparison else {
            if self.sites.is_empty() {
                card(ui, |ui| {
                    ui.strong("Compare up to four locations");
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
                        site_section(ui, "Overview", |ui| {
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
                                .unwrap_or_else(|| "–".into())
                        ));
                        ui.label(format!(
                            "Nearest Vent, Geyser: {}",
                            amount(result.nearest_heat.map(|v| v as f64), " m")
                        ));
                        ui.label(format!(
                            "Nearest Wreck, Base: {}",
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
                        ui.horizontal_wrapped(|ui| {
                            if ui.small_button("Find on Map").clicked() {
                                *action = Some(Action::Map {
                                    tech: None,
                                    position: Some(result.site.position),
                                })
                            }
                            if ui
                                .small_button("Add Marker")
                                .hover_text_once("Drop a named marker here on the map")
                                .clicked()
                            {
                                *action = Some(Action::Marker {
                                    name: result.site.name.clone(),
                                    position: result.site.position,
                                })
                            }
                            if ui
                                .small_button("Plan at Depth")
                                .hover_text_once(
                                    "Open Base Planning at this depth. Existing pieces stay put.",
                                )
                                .clicked()
                            {
                                // result.solar is the depth factor,
                                // which Base Planning applies itself
                                // from depth; passing it as daylight
                                // would count depth twice. Local
                                // light and biome sunlight are not
                                // imported, so daylight stays as set.
                                *action = Some(Action::PlanSite {
                                    depth: (-result.site.position[1]).max(0.),
                                    daylight: None,
                                })
                            }
                        });
                        });
                        let score = site_score(
                            result,
                            comparison.attack_data_known,
                            &wanted,
                        );
                        site_section(ui, "Site Score", |ui| {
                        ui.strong(match score.total {
                            Some(total) => format!("{total:.0} / 100"),
                            None => "Unknown".into(),
                        });
                        ui.weak("Heuristic");
                        for part in &score.parts {
                            ui.label(match part.value {
                                Some(value) => format!(
                                    "{} – {value:.0} (weight {:.0}, {})",
                                    part.label, part.weight, part.detail
                                ),
                                None => format!(
                                    "{} – Unknown (weight {:.0}, {})",
                                    part.label, part.weight, part.detail
                                ),
                            });
                        }
                        });
                        site_section(ui, "Scanner and Safety", |ui| {
                        match (comparison.scanner_radii, result.scanner_counts) {
                            (Some(radii), Some(counts)) => {
                                ui.label(format!(
                                    "Scanner Base – {} resource objects in {:.0} m",
                                    floor_count(counts[0]),
                                    radii[0]
                                ));
                                ui.label(format!(
                                    "Scanner Max – {} resource objects in {:.0} m",
                                    floor_count(counts[1]),
                                    radii[1]
                                ));
                            }
                            _ => {
                                ui.weak("Scanner – No Imported Rules");
                            }
                        }
                        ui.label(format!(
                            "Nearest Predator – {}",
                            result
                                .nearest_predator
                                .map(|d| format!("{d:.0} m"))
                                .unwrap_or_else(|| "None in imported placements".into())
                        ));
                        for (tech, name, count, nearest) in result.predators.iter().take(5) {
                            ui.weak(format!(
                                "{} × {} expected{}",
                                crate::identifiers::tech_label(name, tech),
                                floor_count(*count),
                                nearest
                                    .map(|d| format!(", nearest {d:.0} m"))
                                    .unwrap_or_default()
                            ));
                        }
                        ui.weak(match result.nearest_entrance {
                            Some(d) => format!("Nearest Entrance – {d:.0} m"),
                            None => {
                                "Nearest Entrance – Unknown, no imported entrance data".into()
                            }
                        });
                        });
                        site_section(ui, "Expected Objects", |ui| {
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
                        if comparison.results.len() > 1 {
                            radar(ui, result.groups, maxima);
                            ui.weak("Each axis scaled to the largest compared site");
                        } else {
                            // A one-site radar scales every axis to
                            // itself and always looks full, so the
                            // counts stand alone as text.
                            for (name, count) in [
                                "Loose Materials",
                                "Outcrops",
                                "Fauna",
                                "Wrecks, Bases",
                            ]
                            .iter()
                            .zip(result.groups)
                            {
                                ui.label(format!("{name} – {}", floor_count(count)));
                            }
                        }
                        });
                        site_section(ui, "Expected Materials", |ui| {
                        let mut shown = 0;
                        for (tech, name, count) in &result.materials {
                            if wanted_only
                                && !wanted.is_empty()
                                && !wanted.contains(tech)
                            {
                                continue;
                            }
                            shown += 1;
                            ui.horizontal_wrapped(|ui| {
                                let mut ticked = wanted.contains(tech);
                                if ui.checkbox(&mut ticked, "Wanted").changed() {
                                    wanted_toggles.push(tech.clone());
                                }
                                ui.label(format!(
                                    "{} × {}",
                                    crate::identifiers::tech_label(name, tech),
                                    floor_count(*count)
                                ));
                            });
                        }
                        if shown == 0 {
                            ui.weak(if wanted_only && !wanted.is_empty() {
                                "No wanted materials expected here."
                            } else {
                                "No known material yields here."
                            });
                        }
                        if !result.unknown_yields.is_empty() {
                            ui.weak(format!(
                                "No yield data for {}, excluded above. Reimport Map data if this persists.",
                                result.unknown_yields.join(", ")
                            ));
                        }
                        ui.weak("Estimates, rounded down. Actual finds vary.");
                        });
                        ui.add_space(crate::ui_polish::SPACE_MD);
                        ui.separator();
                        ui.add_space(crate::ui_polish::SPACE_SM);
                        crate::ui_polish::collapsing_header(ui, "Nearby resources – most expected first")
                            .default_open(true)
                            .id_salt(("site-resources", &result.site.name))
                            .show(ui, |ui| {
                                for (tech, name, count, drops) in &result.resources {
                                    if wanted_only
                                        && !wanted.is_empty()
                                        && !wanted.contains(tech)
                                        && !drops.iter().any(|(drop, _, _)| wanted.contains(drop))
                                    {
                                        continue;
                                    }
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
                                            .hover_text_once("Find on Map")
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
                            });
                    });
                }
            })
        });
        if !wanted_toggles.is_empty() {
            for tech in wanted_toggles {
                if !self.wanted_materials.remove(&tech) {
                    self.wanted_materials.insert(tech);
                }
            }
            self.save_sites();
        }
    }
}

/// Materials offered by the Add Materials picker, grouped by
/// category. Sources are imported recipe categories for raw and
/// crafted materials, plus every material the current comparison
/// expects, so a yield with no recipe category still appears
/// under Other Materials instead of being unpickable.
fn material_catalogue(
    rules: &crate::planning::Data,
    comparison: Option<&Comparison>,
    wanted: &std::collections::BTreeSet<String>,
) -> Vec<(String, Vec<(String, String)>)> {
    let mut by_tech: BTreeMap<String, (String, String)> = BTreeMap::new();
    let add = |tech: &str,
               name: &str,
               category: &str,
               by_tech: &mut BTreeMap<String, (String, String)>| {
        if tech.is_empty() || tech.starts_with("prefab:") {
            return;
        }
        let entry = by_tech
            .entry(tech.to_owned())
            .or_insert_with(|| (name.to_owned(), category.to_owned()));
        if entry.1 == "Other Materials" && category != "Other Materials" {
            entry.1 = category.to_owned();
        }
    };
    for (tech, category) in &rules.categories {
        if matches!(category.as_str(), "Raw Materials" | "Fabricator: Resources") {
            let name = rules
                .names
                .get(tech)
                .cloned()
                .unwrap_or_else(|| pretty(tech));
            add(tech, &name, category, &mut by_tech);
        }
    }
    if let Some(comparison) = comparison {
        for result in &comparison.results {
            for (tech, name, _) in result.materials.iter().chain(&result.decayed_materials) {
                let category = rules
                    .categories
                    .get(tech)
                    .map(String::as_str)
                    .unwrap_or("Other Materials");
                add(tech, name, category, &mut by_tech);
            }
            for (_, _, _, drops) in &result.resources {
                for (tech, name, _) in drops {
                    let category = rules
                        .categories
                        .get(tech)
                        .map(String::as_str)
                        .unwrap_or("Other Materials");
                    add(tech, name, category, &mut by_tech);
                }
            }
        }
    }
    for tech in wanted {
        let name = rules
            .names
            .get(tech)
            .cloned()
            .unwrap_or_else(|| pretty(tech));
        let category = rules
            .categories
            .get(tech)
            .map(String::as_str)
            .unwrap_or("Other Materials");
        add(tech, &name, category, &mut by_tech);
    }
    let mut groups: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for (tech, (name, category)) in by_tech {
        groups.entry(category).or_default().push((tech, name));
    }
    let rank = |category: &str| match category {
        "Raw Materials" => 0,
        "Fabricator: Resources" => 1,
        "Other Materials" => 3,
        _ => 2,
    };
    let mut groups: Vec<_> = groups.into_iter().collect();
    for (_, items) in &mut groups {
        items.sort_by(|a, b| {
            a.1.to_lowercase()
                .cmp(&b.1.to_lowercase())
                .then(a.0.cmp(&b.0))
        });
    }
    groups.sort_by(|a, b| rank(&a.0).cmp(&rank(&b.0)).then(a.0.cmp(&b.0)));
    groups
}
fn filter_material_catalogue(
    catalogue: Vec<(String, Vec<(String, String)>)>,
    query: &str,
) -> Vec<(String, Vec<(String, String)>)> {
    let query = crate::ui_polish::normalised_query(query);
    if query.is_empty() {
        return catalogue;
    }
    catalogue
        .into_iter()
        .filter_map(|(category, items)| {
            let items: Vec<_> = items
                .into_iter()
                .filter(|(tech, name)| {
                    crate::ui_polish::normalised_query(name).contains(&query)
                        || crate::ui_polish::normalised_query(tech).contains(&query)
                        || crate::ui_polish::normalised_query(&category).contains(&query)
                })
                .collect();
            (!items.is_empty()).then_some((category, items))
        })
        .collect()
}

/// One clearly separated section inside a site card: consistent
/// space, rule and heading, so score, safety, expected materials
/// and nearby resources never run together as one block.
fn site_section(ui: &mut egui::Ui, title: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(crate::ui_polish::SPACE_MD);
    ui.separator();
    ui.add_space(crate::ui_polish::SPACE_SM);
    ui.strong(title);
    ui.add_space(crate::ui_polish::SPACE_XS);
    content(ui);
}
fn radar(ui: &mut egui::Ui, counts: [f64; 4], maxima: [f64; 4]) {
    let size = ui.available_width().clamp(70., 190.);
    let (r, _) = ui.allocate_exact_size(egui::vec2(size, size + 35.), egui::Sense::hover());
    let center = r.center() - egui::vec2(0., 12.);
    let radius = size * 0.31;
    let names = ["Loose Materials", "Outcrops", "Fauna", "Wrecks, Bases"];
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
                attack: false,
            },
            Entity {
                tech: "SandstoneChunk".into(),
                name: "Sandstone".into(),
                kind: Kind::Outcrop,
                attack: false,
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
            None,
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
                    format!("Large deposit – {}", e.name)
                } else {
                    e.name.clone()
                },
                kind: atlas_core::kind(e),
                attack: false,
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
            None,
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
                attack: false,
            },
            Entity {
                tech: "Ore".into(),
                name: "Ore variant".into(),
                kind: Kind::Material,
                attack: false,
            },
            Entity {
                tech: "Vent".into(),
                name: "Vent".into(),
                kind: Kind::ThermalVent,
                attack: false,
            },
            Entity {
                tech: "Wreck".into(),
                name: "Wreck".into(),
                kind: Kind::LargeWreck,
                attack: false,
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
            None,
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
    fn decay_halves_at_the_search_radius() {
        assert_eq!(decay(0., 300.), 1.);
        assert_eq!(decay(300., 300.), 0.5);
    }
    #[test]
    fn scanner_predator_and_decayed_evidence_come_from_imports() {
        let entities = vec![
            Entity {
                tech: "Titanium".into(),
                name: "Titanium".into(),
                kind: Kind::Material,
                attack: false,
            },
            Entity {
                tech: "Biter".into(),
                name: "Biter".into(),
                kind: Kind::Fauna,
                attack: true,
            },
        ];
        let objects = vec![
            Placement {
                position: [0.; 3],
                entity: 0,
                source: 0,
            },
            Placement {
                position: [30., 0., 40.],
                entity: 1,
                source: 0,
            },
        ];
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            Some([10., 100.]),
            entities,
            objects,
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
        );
        let row = &result.results[0];
        assert!(result.attack_data_known);
        assert_eq!(row.scanner_counts, Some([1., 1.]));
        assert_eq!(row.nearest_predator, Some(50.));
        assert_eq!(row.predator_expected, 1.);
        assert_eq!(row.predators[0].1, "Biter");
        assert_eq!(row.decayed_materials[0].0, "Titanium");
        assert_eq!(row.decayed_materials[0].2, 1.);
        assert_eq!(row.nearest_entrance, None);
    }
    #[test]
    fn unknown_score_parts_are_excluded_not_zeroed() {
        let result = SiteResult {
            decayed_materials: vec![("Titanium".into(), "Titanium".into(), 50.)],
            ..Default::default()
        };
        let score = site_score(&result, false, &Default::default());
        // Only resources are known, so the total is that part alone.
        assert!((score.total.unwrap() - score.parts[0].value.unwrap()).abs() < 1e-9);
        assert!(score.parts[1..].iter().all(|part| part.value.is_none()));
        let wanted = std::collections::BTreeSet::from(["Copper".to_string()]);
        let filtered = site_score(&result, false, &wanted);
        assert_eq!(filtered.parts[0].label, "Wanted Materials");
        assert_eq!(filtered.parts[0].value, Some(0.));
    }
    #[test]
    fn bases_count_with_wrecks_and_set_nearest_site() {
        let entities = vec![Entity {
            tech: String::new(),
            name: "Alterra base".into(),
            kind: Kind::Base,
            attack: false,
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
            None,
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

    #[test]
    fn add_materials_catalogue_groups_dedupes_and_filters() {
        let rules = crate::planning::Data {
            names: BTreeMap::from([
                ("Titanium".into(), "Titanium".into()),
                ("Copper".into(), "Copper Ore".into()),
                ("TitaniumIngot".into(), "Titanium Ingot".into()),
            ]),
            categories: BTreeMap::from([
                ("Titanium".into(), "Raw Materials".into()),
                ("Copper".into(), "Raw Materials".into()),
                ("TitaniumIngot".into(), "Fabricator: Resources".into()),
                ("Knife".into(), "Fabricator: Personal".into()),
            ]),
            ..Default::default()
        };
        let comparison = Comparison {
            results: vec![SiteResult {
                materials: vec![
                    ("Titanium".into(), "Titanium".into(), 3.),
                    (
                        "CreepvineSeedCluster".into(),
                        "Creepvine Seed Cluster".into(),
                        2.,
                    ),
                ],
                ..Default::default()
            }],
            radius: 100.,
            scanner_radii: None,
            attack_data_known: false,
        };
        let catalogue = material_catalogue(&rules, Some(&comparison), &Default::default());
        assert_eq!(
            catalogue
                .iter()
                .map(|(c, _)| c.as_str())
                .collect::<Vec<_>>(),
            ["Raw Materials", "Fabricator: Resources", "Other Materials"]
        );
        assert_eq!(catalogue[0].1.len(), 2);
        assert_eq!(catalogue[2].1[0].0, "CreepvineSeedCluster");
        let filtered = filter_material_catalogue(catalogue, "copper");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].1[0].0, "Copper");
    }
}
