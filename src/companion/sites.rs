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
    /// Nearest hostile spawn slot inside the search radius. Slot
    /// spawns are possible, not placed, so this is separate from
    /// the fixed-placement distance above.
    nearest_predator_slot: Option<f32>,
    /// Expected hostile fauna within the search radius,
    /// fixed placements plus normalised spawn-slot expectations.
    predator_expected: f64,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    predators: Vec<(String, String, f64, Option<f32>)>,
    /// Expected resource objects within the base and fully upgraded
    /// scanner radii. None when scanner rules were not imported.
    scanner_counts: Option<[f64; 2]>,
    /// Expected material units weighted by distance decay, so a
    /// deposit beside the site counts for more than one at the
    /// edge of the search radius.
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    decayed_materials: Vec<(String, String, f64)>,
    travel: Option<f32>,
    expected: f64,
    categories: Vec<CategoryResult>,
    /// Expected fauna with no imported behaviour evidence. They
    /// are listed with passive fauna, never proven passive.
    unknown_fauna: f64,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    resources: Vec<(String, String, f64, Vec<(String, String, f64)>)>,
    /// Expected raw materials: chunk and deposit yields at their
    /// expected amounts, conversions such as metal salvage to
    /// titanium, harvest outputs and loose raw singles combined.
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    materials: Vec<(String, String, f64)>,
    unknown_yields: Vec<String>,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum SiteCategory {
    Outcrops,
    Materials,
    Deposits,
    FoodFauna,
    PassiveFauna,
    HostileFauna,
    Leviathans,
    Eggs,
    TimeCapsules,
    Fragments,
    Databoxes,
    Wrecks,
    Lifepods,
    Flora,
    Other,
}
impl SiteCategory {
    const ALL: [Self; 15] = [
        Self::Outcrops,
        Self::Materials,
        Self::Deposits,
        Self::FoodFauna,
        Self::PassiveFauna,
        Self::HostileFauna,
        Self::Leviathans,
        Self::Eggs,
        Self::TimeCapsules,
        Self::Fragments,
        Self::Databoxes,
        Self::Wrecks,
        Self::Lifepods,
        Self::Flora,
        Self::Other,
    ];
    fn label(self) -> &'static str {
        match self {
            Self::Outcrops => "Outcrops",
            Self::Materials => "Materials",
            Self::Deposits => "Deposits",
            Self::FoodFauna => "Food Fauna",
            Self::PassiveFauna => "Passive Fauna",
            Self::HostileFauna => "Hostile Fauna",
            Self::Leviathans => "Leviathans",
            Self::Eggs => "Eggs",
            Self::TimeCapsules => "Time Capsules",
            Self::Fragments => "Fragments",
            Self::Databoxes => "Data Boxes",
            Self::Wrecks => "Wrecks",
            Self::Lifepods => "Lifepods",
            Self::Flora => "Flora",
            Self::Other => "Other",
        }
    }
    fn main(self) -> bool {
        matches!(
            self,
            Self::Outcrops
                | Self::Materials
                | Self::Deposits
                | Self::FoodFauna
                | Self::PassiveFauna
                | Self::HostileFauna
                | Self::Leviathans
        )
    }
}
#[derive(Default, serde::Serialize)]
struct CategoryResult {
    label: String,
    main: bool,
    /// Expected amount: fixed placements count once, spawn slots
    /// count slots × spawn chance × candidate count. Slot counts
    /// themselves are never shown as amounts.
    total: f64,
    /// Singular expected items only; yields are not folded into
    /// these counts. Flags mark hostile leviathans (Warning) and
    /// defensive retaliatory-only fauna (Defensive badge).
    items: Vec<(String, String, f64, bool, bool)>,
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
    /// A save's complete-fragment set filtered spawn amounts.
    fragment_filter_applied: bool,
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
    category: Option<SiteCategory>,
    /// Proactive aggression evidence, independent of the display
    /// category: a hostile food fish stays in Food Fauna but
    /// still counts for Safety and Nearest Hostile.
    hostile: bool,
    hostile_leviathan: bool,
    /// Retaliates only when provoked: listed with passive fauna
    /// under a Defensive badge, excluded from safety/nearest.
    defensive: bool,
    fauna_unknown: bool,
    fragment_state: atlas_core::FragmentState,
}
#[allow(clippy::too_many_arguments)] // classification evidence inputs
fn classify(
    kind: Kind,
    tech: &str,
    deposit: bool,
    food_fauna: bool,
    leviathan: bool,
    hostile: bool,
    fragment_blueprint: bool,
    fragment_evidence: bool,
) -> Option<SiteCategory> {
    // Kind first: a deposit flag on fauna/flora/a wreck must not
    // pull it into Deposits. Only material-like kinds are deposits.
    match kind {
        Kind::Fauna => Some(if leviathan {
            SiteCategory::Leviathans
        } else if food_fauna {
            SiteCategory::FoodFauna
        } else if hostile {
            SiteCategory::HostileFauna
        } else {
            SiteCategory::PassiveFauna
        }),
        Kind::Outcrop | Kind::Material if deposit => Some(SiteCategory::Deposits),
        Kind::Outcrop => Some(SiteCategory::Outcrops),
        Kind::Material if !tech.is_empty() => Some(SiteCategory::Materials),
        Kind::Fragment if fragment_blueprint || (!fragment_evidence && !tech.is_empty()) => {
            Some(SiteCategory::Fragments)
        }
        Kind::Eggs => Some(SiteCategory::Eggs),
        Kind::TimeCapsule => Some(SiteCategory::TimeCapsules),
        Kind::DataBox => Some(SiteCategory::Databoxes),
        Kind::Wreck | Kind::LargeWreck => Some(SiteCategory::Wrecks),
        Kind::Lifepod => Some(SiteCategory::Lifepods),
        Kind::Flora => Some(SiteCategory::Flora),
        Kind::Other if deposit => Some(SiteCategory::Deposits),
        Kind::Other | Kind::Terrain if tech.is_empty() => None,
        Kind::Fragment if tech.is_empty() => None,
        _ => Some(SiteCategory::Other),
    }
}

/// Distance decay for the site score: 1 at the site, 0.5 at the
/// search radius. An Atlas estimate, not a game rule; see
/// docs/TARGETED_RULES.md.
fn decay(distance: f32, radius: f32) -> f64 {
    let scaled = (distance / radius.max(1.)) as f64;
    1. / (1. + scaled * scaled)
}
/// Layer-aware site biome from per-layer terrain heights at the
/// site column: the site sits in the layer whose floor is the
/// highest terrain at or below it (cave floor under a cave site,
/// surface floor under open water, land under an island site).
/// Closest-height alone can pick a ceiling or island layer above
/// the site. Only when every floor is above the site does the
/// closest floor win.
fn site_biome<'a>(layers: &[(f32, &'a str)], y: f32) -> Option<&'a str> {
    let finite = layers.iter().filter(|(h, _)| h.is_finite());
    finite
        .clone()
        .filter(|(h, _)| *h <= y)
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .or_else(|| finite.min_by(|a, b| (a.0 - y).abs().total_cmp(&(b.0 - y).abs())))
        .map(|(_, name)| *name)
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
    fragment_filter_applied: bool,
    // TechFragment placeholders expanded to their rolled TechTypes
    // with sequential probabilities, so a placeholder counts as
    // fractions of the fragments it can become, never as itself.
    expansions: BTreeMap<usize, Vec<(usize, f64)>>,
) -> Comparison {
    let expand = |entity: usize, count: f64| -> Vec<(usize, f64)> {
        match expansions.get(&entity) {
            Some(targets) => targets
                .iter()
                .map(|(target, probability)| (*target, count * probability))
                .collect(),
            None => vec![(entity, count)],
        }
    };
    let mut results = vec![];
    for (site, (biome, temperature, solar, radiation, travel)) in sites.into_iter().zip(background)
    {
        let mut counts = BTreeMap::<usize, f64>::new();
        let mut decayed_counts = BTreeMap::<usize, f64>::new();
        let mut predator_species = BTreeMap::<String, (String, f64, Option<f32>)>::new();
        let mut predator_expected = 0.;
        let mut nearest_predator: Option<f32> = None;
        let mut nearest_predator_slot: Option<f32> = None;
        let mut scanner_counts = scanner_radii.map(|_| [0.; 2]);
        let scan_limit = scanner_radii.map(|r| r[1]).unwrap_or(0.);
        let mut category_counts = BTreeMap::<(SiteCategory, usize), f64>::new();
        let mut expected = 0.;
        let mut unknown_fauna = 0.;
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
            if e.kind == Kind::LargeWreck {
                nearest_wreck = Some(nearest_wreck.unwrap_or(f32::INFINITY).min(distance));
            }
            if e.hostile || e.hostile_leviathan {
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
            if let (Some(radii), Some(counts)) = (scanner_radii, scanner_counts.as_mut()) {
                for (target, amount) in expand(object.entity, 1.) {
                    if entities.get(target).is_some_and(|t| is_resource(t.kind)) {
                        for (slot, limit) in counts.iter_mut().zip(radii) {
                            if distance <= limit * limit {
                                *slot += amount;
                            }
                        }
                    }
                }
            }
            if distance > radius * radius {
                continue;
            }
            for (target, amount) in expand(object.entity, 1.) {
                let Some(t) = entities.get(target) else {
                    continue;
                };
                if let Some(category) = t.category {
                    expected += amount;
                    *category_counts.entry((category, target)).or_default() += amount;
                    if t.fauna_unknown {
                        unknown_fauna += amount;
                    }
                }
                if is_resource(t.kind) {
                    *counts.entry(target).or_default() += amount;
                    *decayed_counts.entry(target).or_default() +=
                        amount * decay(distance.sqrt(), radius);
                }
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
                for (candidate, count) in atlas_core::expected_candidates_filtered(
                    entries,
                    slot,
                    |candidate| {
                        entities
                            .get(candidate.entity)
                            .map(|e| e.fragment_state)
                            .unwrap_or(atlas_core::FragmentState::NotFragment)
                    },
                ) {
                    let Some(e) = entities.get(candidate.entity) else {
                        continue;
                    };
                    if let (Some(radii), Some(counts)) = (scanner_radii, scanner_counts.as_mut()) {
                        for (target, amount) in expand(candidate.entity, count) {
                            if entities.get(target).is_some_and(|t| is_resource(t.kind)) {
                                for (slot_count, limit) in counts.iter_mut().zip(radii) {
                                    if slot_distance <= limit {
                                        *slot_count += amount;
                                    }
                                }
                            }
                        }
                    }
                    if !within {
                        continue;
                    }
                    if e.hostile || e.hostile_leviathan {
                        if count > 0. {
                            nearest_predator_slot = Some(
                                nearest_predator_slot
                                    .unwrap_or(f32::INFINITY)
                                    .min(slot_distance),
                            );
                        }
                        predator_expected += count;
                        // Spawn-slot fauna counts for nearest too:
                        // the slot is where it can appear.
                        nearest_predator = Some(
                            nearest_predator
                                .unwrap_or(f32::INFINITY)
                                .min(slot_distance * slot_distance),
                        );
                        let row = predator_species.entry(e.tech.clone()).or_insert((
                            e.name.clone(),
                            0.,
                            None,
                        ));
                        row.1 += count;
                        row.2 = Some(row.2.map_or(slot_distance, |old| old.min(slot_distance)));
                    }
                    // count is the expected amount for this slot:
                    // spawn chance × candidate count. A slot never
                    // guarantees the resource.
                    for (target, amount) in expand(candidate.entity, count) {
                        let Some(t) = entities.get(target) else {
                            continue;
                        };
                        if let Some(category) = t.category {
                            expected += amount;
                            *category_counts.entry((category, target)).or_default() += amount;
                            if t.fauna_unknown {
                                unknown_fauna += amount;
                            }
                        }
                        if is_resource(t.kind) {
                            *counts.entry(target).or_default() += amount;
                            *decayed_counts.entry(target).or_default() +=
                                amount * decay(slot_distance, radius);
                        }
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
            } else if e.category == Some(SiteCategory::Materials) {
                row.3 = true;
                *materials.entry(e.tech.clone()).or_default() += count;
            }
            if yields.contains_key(&entity) {
                row.3 = true;
            }
        }
        // Resource types with no recovered yield rule are named rather
        // than silently contributing zero to Expected Raw Materials.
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
        let mut materials = materials
            .into_iter()
            .map(|(t, c)| {
                let n = label(&t);
                (t, n, c)
            })
            .collect::<Vec<_>>();
        // Expected Raw Materials reads by count, largest first,
        // like every other expected list here.
        materials.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
        let mut decayed = BTreeMap::<String, f64>::new();
        for (entity, count) in decayed_counts {
            let e = &entities[entity];
            if let Some(yield_rule) = yields.get(&entity) {
                for (tech, per_object) in &yield_rule.outputs {
                    *decayed.entry(tech.clone()).or_default() += count * per_object;
                }
            } else if e.category == Some(SiteCategory::Materials) {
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
        let categories = SiteCategory::ALL
            .into_iter()
            .map(|category| {
                let mut items = BTreeMap::<String, (String, f64, bool, bool)>::new();
                for ((item_category, entity), count) in &category_counts {
                    if *item_category != category {
                        continue;
                    }
                    let e = &entities[*entity];
                    let identity = if e.tech.is_empty() {
                        format!("prefab:{entity}")
                    } else {
                        e.tech.clone()
                    };
                    let row = items.entry(identity).or_insert((
                        e.name.clone(),
                        0.,
                        e.hostile_leviathan,
                        e.defensive,
                    ));
                    row.1 += count;
                    row.2 |= e.hostile_leviathan;
                    row.3 |= e.defensive;
                }
                let mut items = items
                    .into_iter()
                    .map(|(tech, (name, count, warning, defensive))| {
                        (tech, name, count, warning, defensive)
                    })
                    .collect::<Vec<_>>();
                items.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
                CategoryResult {
                    label: category.label().into(),
                    main: category.main(),
                    total: items.iter().map(|item| item.2).sum(),
                    items,
                }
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
            nearest_predator: nearest_predator.map(f32::sqrt),
            nearest_predator_slot,
            predator_expected,
            predators,
            scanner_counts,
            decayed_materials,
            travel,
            expected,
            materials,
            unknown_yields,
            categories,
            unknown_fauna,
            resources,
        });
    }
    Comparison {
        results,
        radius,
        scanner_radii,
        attack_data_known: entities.iter().any(|e| e.attack || e.hostile),
        fragment_filter_applied,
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
}
struct SiteScore {
    total: Option<f64>,
    parts: Vec<ScorePart>,
}
/// Transparent Atlas estimate, not a game rule: resources 40,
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
        },
        ScorePart {
            label: "Solar",
            value: result.solar.map(|v| (v as f64 * 100.).clamp(0., 100.)),
            weight: 20.,
        },
        ScorePart {
            label: "Thermal",
            value: result
                .nearest_heat
                .map(|d| 100. * (-(d as f64) / 300.).exp()),
            weight: 20.,
        },
        ScorePart {
            label: "Safety",
            value: attack_data_known.then(|| 100. * (-result.predator_expected / 5.).exp()),
            weight: 20.,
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
        if stored.sites.len() > 4 || stored.wanted.len() > 1000 {
            crate::persistence::notice(
                "Base Locations stored data exceeded the comparison limits; extra entries were not loaded."
                    .into(),
            );
        }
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
        let scanned_tech: Option<std::collections::BTreeSet<u64>> = save
            .and_then(|s| s["scanned_tech"].as_array())
            .map(|values| values.iter().filter_map(Value::as_u64).collect());
        let fragment_filter_applied = scanned_tech.is_some();
        let fragment_techs: std::collections::BTreeSet<String> = rules
            .blueprints
            .values()
            .flatten()
            .filter(|route| route.is_fragment == Some(true) && !route.tech.is_empty())
            .map(|route| route.tech.clone())
            .collect();
        let mut entities: Vec<Entity> = atlas
            .meta
            .types
            .iter()
            .map(|e| {
                let mut fields = atlas.tech_info["by_tech"][&e.tech]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                if let Some(own) = atlas.tech_info["by_entity"][&e.id].as_object() {
                    fields.extend(own.clone());
                }
                let info = Value::Object(fields);
                let attack = info.as_object().is_some_and(|fields| {
                    fields.keys().any(|key| {
                        let key = key.to_lowercase();
                        key.contains("damage")
                            && (key.contains("bite")
                                || key.contains("attack")
                                || key.contains("melee"))
                    })
                });
                let kind = atlas_core::kind(e);
                let deposit = crate::resource_estimates::is_deposit(&info, &e.tech)
                    || e.prefab.to_lowercase().contains("/drillable/");
                let leviathan = data.leviathan_techs.contains(&e.tech);
                // Hostile is proactive aggression evidence only. Bite/
                // attack damage fields are capability, not hostility:
                // defensive fauna carry them too.
                let hostile = data.hostile_fauna_techs.contains(&e.tech);
                let defensive = !hostile && data.defensive_fauna_techs.contains(&e.tech);
                Entity {
                    tech: e.tech.clone(),
                    name: if deposit {
                        format!("Large Deposit – {}", e.name)
                    } else {
                        e.name.clone()
                    },
                    kind,
                    attack,
                    category: classify(
                        kind,
                        &e.tech,
                        deposit,
                        data.food_fauna_techs.contains(&e.tech),
                        leviathan,
                        hostile,
                        fragment_techs.contains(&e.tech),
                        !fragment_techs.is_empty(),
                    ),
                    // A melee component alone does not make a
                    // leviathan hostile; aggression evidence does.
                    hostile,
                    hostile_leviathan: leviathan && hostile,
                    defensive,
                    fragment_state: if !fragment_techs.contains(&e.tech) {
                        atlas_core::FragmentState::NotFragment
                    } else if scanned_tech.as_ref().is_some_and(|scanned| {
                        rules
                            .tech_ids
                            .get(&e.tech)
                            .is_some_and(|id| scanned.contains(id))
                    }) {
                        atlas_core::FragmentState::CompleteFragment
                    } else {
                        atlas_core::FragmentState::Fragment
                    },
                    fauna_unknown: kind == Kind::Fauna
                        && !data.known_fauna_techs.contains(&e.tech)
                        && !data.food_fauna_techs.contains(&e.tech)
                        && !leviathan
                        && !hostile
                        && !defensive,
                }
            })
            .collect();
        let expansions = {
            let mut expansions: BTreeMap<usize, Vec<(usize, f64)>> = BTreeMap::new();
            for (index, e) in atlas.meta.types.iter().enumerate() {
                let mut fields = atlas.tech_info["by_tech"][&e.tech]
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                if let Some(own) = atlas.tech_info["by_entity"][&e.id].as_object() {
                    fields.extend(own.clone());
                }
                let info = Value::Object(fields);
                let Some(distribution) =
                    crate::resource_estimates::random_tech_distribution(&info, &rules.names)
                else {
                    continue;
                };
                let mut targets = vec![];
                for (tech, probability) in distribution {
                    let target = entities
                        .iter()
                        .position(|t| t.tech == tech && t.kind == Kind::Fragment)
                        .or_else(|| entities.iter().position(|t| t.tech == tech))
                        .unwrap_or_else(|| {
                            entities.push(Entity {
                                tech: tech.clone(),
                                name: rules
                                    .names
                                    .get(&tech)
                                    .cloned()
                                    .unwrap_or_else(|| pretty(&tech)),
                                kind: Kind::Fragment,
                                attack: false,
                                category: Some(SiteCategory::Fragments),
                                hostile: false,
                                hostile_leviathan: false,
                                defensive: false,
                                fauna_unknown: false,
                                fragment_state: atlas_core::FragmentState::Fragment,
                            });
                            entities.len() - 1
                        });
                    targets.push((target, probability));
                }
                expansions.insert(index, targets);
            }
            expansions
        };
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
                // per TechType, leaving Expected Raw Materials empty beside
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
                // Small-cave vertical intervals are exact evidence;
                // otherwise pick the layer by floor height, not
                // closest terrain height.
                let biome = atlas
                    .cave_intervals
                    .small_group(&atlas.meta, site.position, None)
                    .and_then(|group| {
                        crate::maps::small_cave_names_for(&atlas.meta)
                            .get(group)
                            .map(|name| (*name).to_owned())
                    })
                    .or_else(|| {
                        atlas
                            .batches
                            .get(&atlas_core::batch_at(&atlas.meta, site.position))
                            .cloned()
                    })
                    .or_else(|| {
                        index.and_then(|i| {
                            let layers: Vec<(f32, &str)> = atlas
                                .maps
                                .iter()
                                .filter_map(|m| {
                                    let h = *m.heights.get(i)?;
                                    let region = *m.regions.get(i)?;
                                    let name = m.names.get(region as usize)?;
                                    Some((h, name.as_str()))
                                })
                                .collect();
                            site_biome(&layers, site.position[1]).map(str::to_owned)
                        })
                    })
                    .unwrap_or_else(|| "Unknown Biome".into());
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
                fragment_filter_applied,
                expansions,
            )
        }));
    }

    fn add_materials_window(
        &mut self,
        ctx: &egui::Context,
        rules: &crate::planning::Data,
        root: &std::path::Path,
    ) {
        if !self.add_materials_open {
            return;
        }
        let catalogue = filter_material_catalogue(
            material_catalogue(
                rules,
                self.comparison.as_ref(),
                &self.wanted_materials,
                &crate::reachability::Evidence::load(root),
            ),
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
                // Fresh identity per opening, so the window
                // resets to its default size every time instead
                // of remembering the last dragged size.
                .id_owned(format!("add-materials-{}", self.add_materials_open_count)),
            |ui| {
                crate::ui_polish::search_field(
                    ui,
                    &mut self.add_materials_search,
                    "Search materials…",
                );
                ui.add_space(crate::ui_polish::SPACE_SM);
                let searching = !self.add_materials_search.trim().is_empty();
                // auto_shrink off: the list fills the window the
                // user sized instead of reporting its full content
                // height, which grew the window frame by frame
                // until it filled the screen.
                crate::ui_polish::vertical_scroll_area()
                    .id_salt("add-materials-list")
                    .auto_shrink([false, false])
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
        root: &std::path::Path,
        action: &mut Option<Action>,
    ) {
        let mut changed = false;
        card(ui, |ui| {
            ui.strong("Sites");
            crate::ui_polish::button_group(ui, |ui| {
                let pick = ui.add_enabled(
                    self.sites.len() < 4,
                    egui::Button::new("Choose Site on Map"),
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
            crate::ui_polish::collapsing_header(ui, "Site Coordinates")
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
                if ui.button("Add Materials…").clicked() {
                    self.add_materials_open = true;
                    self.add_materials_open_count += 1;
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
        section_filter_buttons(ui, &mut self.site_section_filter);
        self.add_materials_window(ctx, rules, root);
        if atlas.is_none() {
            Self::import_hint(ui, "Import a map to compare sites.", "map", action);
            return;
        }
        let wanted = self.wanted_materials.clone();
        let wanted_only = self.wanted_only;
        let Some(comparison) = self.comparison.take() else {
            if self.sites.is_empty() {
                card(ui, |ui| {
                    ui.strong("Compare Up to Four Locations");
                });
            }
            return;
        };
        // One vertical stack of separate collapsible cards per
        // site. Every amount shown is an expected amount, rounded
        // up for display; the word itself appears once in card
        // titles instead of on every row.
        let attack_data_known = comparison.attack_data_known;
        ui.horizontal_wrapped(|ui| {
            badge(ui, "Unrestricted Spawn Amounts", MUTED())
                .hover_text_once("Spawn-restriction thinning is not modelled.");
            badge(
                ui,
                if comparison.fragment_filter_applied {
                    "Complete Fragments Filtered"
                } else {
                    "Fresh-World Fragments"
                },
                MUTED(),
            );
        });
        let scanner_radii = comparison.scanner_radii;
        let site_count = comparison.results.len();
        let section_filter = self.site_section_filter.clone();
        crate::ui_polish::central_scroll(ui, "site-comparison", |ui| {
            ui.columns(site_count.max(1), |cols| {
                for (col, result) in cols.iter_mut().zip(&comparison.results) {
                    let ui = col;
                    ui.horizontal(|ui| {
                        ui.strong(&result.site.name);
                        let [x, y, z] = result.site.position;
                        badge(ui, &format!("{x:.0}, {y:.0}, {z:.0}"), ACCENT())
                            .hover_text_once("Coordinates");
                    });
                    ui.add_space(crate::ui_polish::SPACE_SM);
                    let site = result.site.name.clone();
                    site_card(ui, &site, "Overview", true, None, &section_filter, |ui| {
                        ui.colored_label(
                            ACCENT(),
                            crate::identifiers::id_label(&pretty(&result.biome), &result.biome),
                        );
                        value_row(
                            ui,
                            "Depth",
                            &format!("{:.0} m", (-result.site.position[1]).max(0.)),
                        );
                        value_row(
                            ui,
                            "Water Temperature",
                            &amount(result.temperature.map(|v| v as f64), "°C"),
                        );
                        badge(ui, "Heat Areas Not Modelled", MUTED());
                        value_row(
                            ui,
                            "Solar Depth Factor",
                            &result
                                .solar
                                .map(|v| format!("{:.0}%", v * 100.))
                                .unwrap_or_else(|| "–".into()),
                        );
                        value_row(
                            ui,
                            "Nearest Vent or Geyser",
                            &amount(result.nearest_heat.map(|v| v as f64), " m"),
                        );
                        value_row(
                            ui,
                            "Nearest Wreck",
                            &amount(result.nearest_wreck.map(|v| v as f64), " m"),
                        );
                        if result.travel.is_some() {
                            value_row(
                                ui,
                                "Distance From Player",
                                &amount(result.travel.map(|v| v as f64), " m"),
                            );
                        }
                        badge(
                            ui,
                            match result.radiation {
                                Some(true) => "Inside Saved Radiation Area",
                                Some(false) => "Outside Saved Radiation Area",
                                None => "Radiation: No Save Reading",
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
                                *action = Some(Action::PlanSite {
                                    depth: (-result.site.position[1]).max(0.),
                                    daylight: None,
                                })
                            }
                        });
                        if site_count > 1 {
                            // Each axis scales to the largest compared
                            // site on that axis; a shared maximum let
                            // fauna in the thousands crush outcrops
                            // and deposits to the centre. Axis numbers
                            // stay absolute expected amounts.
                            let main: Vec<&CategoryResult> =
                                result.categories.iter().filter(|c| c.main).collect();
                            let mut maxima = vec![1_f64; main.len()];
                            for other in &comparison.results {
                                for (axis, category) in
                                    other.categories.iter().filter(|c| c.main).enumerate()
                                {
                                    maxima[axis] = maxima[axis].max(category.total);
                                }
                            }
                            radar(
                                ui,
                                &main.iter().map(|c| c.total).collect::<Vec<_>>(),
                                &maxima,
                                &main.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
                            );
                        }
                    });
                    let score = site_score(result, attack_data_known, &wanted);
                    site_card(
                        ui,
                        &site,
                        "Site Score",
                        true,
                        Some((
                            match score.total {
                                Some(total) => format!("{total:.0} / 100"),
                                None => "Unknown".into(),
                            },
                            ACCENT(),
                        )),
                        &section_filter,
                        |ui| {
                            for part in &score.parts {
                                value_row_hover(
                                    ui,
                                    part.label,
                                    &match part.value {
                                        Some(value) => format!("{value:.0}"),
                                        None => "Unknown".into(),
                                    },
                                    &format!(
                                        "Weight {:.0} of 100 in the Site Score. Unknown parts are left out and the remaining weights are rescaled.",
                                        part.weight
                                    ),
                                );
                            }
                        },
                    );
                    site_card(
                        ui,
                        &site,
                        "Scanner and Safety",
                        true,
                        None,
                        &section_filter,
                        |ui| {
                            match (scanner_radii, result.scanner_counts) {
                                (Some(radii), Some(counts)) => {
                                    value_row(
                                        ui,
                                        &format!("Scanner Base ({:.0} m)", radii[0]),
                                        &format_expected(counts[0]),
                                    );
                                    value_row(
                                        ui,
                                        &format!("Scanner Max ({:.0} m)", radii[1]),
                                        &format_expected(counts[1]),
                                    );
                                }
                                _ => {
                                    value_row(ui, "Scanner", "Not Imported");
                                }
                            }
                            value_row(
                                ui,
                                "Nearest Fixed Hostile Fauna",
                                &result
                                    .nearest_predator
                                    .map(|d| format!("{d:.0} m"))
                                    .unwrap_or_else(|| "None in Imported Placements".into()),
                            );
                            value_row(
                                ui,
                                "Nearest Hostile Spawn Slot",
                                &result
                                    .nearest_predator_slot
                                    .map(|d| format!("{d:.0} m"))
                                    .unwrap_or_else(|| "None in Radius".into()),
                            );
                            for (tech, name, count, nearest) in &result.predators {
                                ui.horizontal(|ui| {
                                    ui.label(crate::identifiers::tech_label(name, tech));
                                    if data.conditional_fauna_techs.contains(tech) {
                                        badge(ui, "Conditional", GOLD());
                                    }
                                    badge(ui, &format_expected(*count), RED());
                                    if let Some(d) = nearest {
                                        badge(ui, &format!("{d:.0} m"), MUTED());
                                    }
                                });
                            }
                        },
                    );
                    // No header total: unlike materials are not
                    // cross-totalled, and a wanted-only filter would
                    // make a summed badge describe hidden rows.
                    site_card(
                        ui,
                        &site,
                        "Expected Raw Materials",
                        true,
                        None,
                        &section_filter,
                        |ui| {
                            // Breakable rolls go through the
                            // game's pity-timer entropy, so these
                            // are independent-roll expectations,
                            // not long-run guarantees.
                            ui.weak("Independent-Roll Expectation");
                            let mut shown = 0;
                            for (tech, name, count) in &result.materials {
                                if wanted_only && !wanted.is_empty() && !wanted.contains(tech) {
                                    continue;
                                }
                                shown += 1;
                                self.expected_row(
                                    ui,
                                    data,
                                    root,
                                    tech,
                                    name,
                                    *count,
                                    false,
                                    false,
                                    wanted.contains(tech),
                                    action,
                                    result.site.position,
                                );
                            }
                            if shown == 0 {
                                ui.weak(if wanted_only && !wanted.is_empty() {
                                    "No wanted materials expected here."
                                } else {
                                    "No known material yields here."
                                });
                            }
                        },
                    );
                    // Every category is its own collapsible card,
                    // all expanded by default. No outer Other card.
                    for category in &result.categories {
                        self.category_card(
                            ui,
                            data,
                            root,
                            &site,
                            category,
                            result,
                            &section_filter,
                            &wanted,
                            action,
                        );
                    }
                }
            })
        });
        self.comparison = Some(comparison);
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
    evidence: &crate::reachability::Evidence,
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
        // Unused/legacy materials (cut raw records with no route,
        // crafted resources with no unlock route) are not offered.
        // Comparison-expected and already-wanted materials below
        // stay pickable: expected at a site is itself a route, and
        // wanted items must remain visible. Incomplete evidence
        // hides nothing, so sourced materials such as Cave Sulfur
        // stay.
        if matches!(category.as_str(), "Raw Materials" | "Fabricator: Resources")
            && !evidence.material_is_unused(tech)
        {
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

/// Section filter choices under Wanted Materials: All plus each
/// card section, in card order.
const SITE_SECTIONS: [&str; 20] = [
    "All",
    "Overview",
    "Site Score",
    "Scanner and Safety",
    "Expected Raw Materials",
    "Outcrops",
    "Materials",
    "Deposits",
    "Food Fauna",
    "Passive Fauna",
    "Hostile Fauna",
    "Leviathans",
    "Eggs",
    "Time Capsules",
    "Fragments",
    "Data Boxes",
    "Wrecks",
    "Lifepods",
    "Flora",
    "Other",
];
/// Section filter buttons spanning the full tab width: buttons
/// pack into rows by their natural label width, wrapping only
/// when the screen is too narrow, and each row distributes its
/// leftover width evenly so the row always reaches both edges.
fn section_filter_buttons(ui: &mut egui::Ui, selected: &mut String) {
    let available = ui.available_width().max(0.);
    let spacing = crate::ui_polish::SPACE_SM;
    let natural: Vec<f32> = SITE_SECTIONS
        .iter()
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    label.to_string(),
                    egui::TextStyle::Button.resolve(ui.style()),
                    egui::Color32::WHITE,
                )
                .size()
                .x
                + 24.
        })
        .collect();
    let mut rows: Vec<Vec<usize>> = vec![vec![]];
    let mut row_width = 0.;
    for (index, width) in natural.iter().enumerate() {
        let needed = if rows.last().is_some_and(|row| row.is_empty()) {
            *width
        } else {
            spacing + width
        };
        if row_width + needed > available && rows.last().is_some_and(|row| !row.is_empty()) {
            rows.push(vec![]);
            row_width = 0.;
        }
        row_width += if rows.last().is_some_and(|row| row.is_empty()) {
            *width
        } else {
            spacing + width
        };
        rows.last_mut().expect("row").push(index);
    }
    for row in rows {
        let gaps = spacing * row.len().saturating_sub(1) as f32;
        let natural_total: f32 = row.iter().map(|index| natural[*index]).sum();
        let extra = ((available - gaps - natural_total) / row.len() as f32).max(0.);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            for index in row {
                let label = SITE_SECTIONS[index];
                let width = natural[index] + extra;
                if ui
                    .add_sized(
                        [width, 28.],
                        egui::Button::new(label).selected(selected == label),
                    )
                    .clicked()
                {
                    *selected = label.to_owned();
                }
            }
        });
        ui.add_space(crate::ui_polish::SPACE_XS);
    }
}

/// One separate collapsible card in a site's vertical stack,
/// with an optional total badge at the right of its header.
fn site_card(
    ui: &mut egui::Ui,
    site_name: &str,
    title: &str,
    default_open: bool,
    total: Option<(String, egui::Color32)>,
    section_filter: &str,
    content: impl FnOnce(&mut egui::Ui),
) {
    // Section filter buttons show All sections or only the
    // selected one, across every compared site.
    if section_filter != "All" && section_filter != title {
        return;
    }
    card(ui, |ui| {
        let mut header = crate::ui_polish::CollapsingCustomHeader::new(
            ui,
            ("site-card", site_name, title),
            default_open,
        );
        header.show_header(ui, |ui| {
            let mut toggle = false;
            ui.horizontal(|ui| {
                toggle = ui
                    .add(
                        egui::Label::new(egui::RichText::new(title).strong())
                            .sense(egui::Sense::click()),
                    )
                    .clicked();
                if let Some((text, color)) = &total {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        badge(ui, text, *color);
                    });
                }
            });
            toggle
        });
        header.body(ui, content);
    });
}

/// Label left, value badge right, on one fixed-height row so
/// neighbouring rows can never paint over each other.
fn value_row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            badge(ui, value, ACCENT());
        });
    });
}
fn value_row_hover(ui: &mut egui::Ui, label: &str, value: &str, hover: &str) {
    ui.horizontal(|ui| {
        ui.label(label).hover_text_once(hover);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            badge(ui, value, ACCENT()).hover_text_once(hover);
        });
    });
}

/// Square map-marker button: white pin painted over the button,
/// right-aligned by the row layout. Disabled when the item has
/// no map tech to find.
fn marker_button(ui: &mut egui::Ui, enabled: bool) -> bool {
    let response = ui.add_enabled(
        enabled,
        egui::Button::new("").min_size(egui::vec2(28., 28.)),
    );
    let rect = response.rect;
    let color = if enabled {
        egui::Color32::WHITE
    } else {
        MUTED()
    };
    let center = rect.center() - egui::vec2(0., 3.);
    let painter = ui.painter();
    painter.circle_filled(center, 6.5, color);
    painter.add(egui::Shape::convex_polygon(
        vec![
            center + egui::vec2(-5., 3.),
            center + egui::vec2(5., 3.),
            rect.center() + egui::vec2(0., 11.),
        ],
        color,
        egui::Stroke::NONE,
    ));
    painter.circle_filled(center, 2.6, crate::ui_polish::CARD_FILL());
    response.hover_text_once("Find on Map").clicked()
}

impl Dashboard {
    /// One expected-object row: icon, name, optional Warning or
    /// Defensive badge, expected-number badge and the square
    /// marker button right-aligned. Wanted materials are
    /// highlighted; selection happens only in the Wanted
    /// Materials box and Add Materials picker, never in cards.
    /// The row itself is not selectable; only the marker button
    /// acts. Fixed row height reserves the full rectangle, so
    /// rows cannot overlap the card bottom.
    #[allow(clippy::too_many_arguments)] // one row's evidence
    fn expected_row(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &std::path::Path,
        tech: &str,
        name: &str,
        count: f64,
        warning: bool,
        defensive: bool,
        highlighted: bool,
        action: &mut Option<Action>,
        position: [f32; 3],
    ) {
        let width = ui.available_width().max(0.);
        let (row, _) = ui.allocate_exact_size(
            egui::vec2(width, crate::ui_polish::ICON_SLOT),
            egui::Sense::hover(),
        );
        let badge_text = format_expected(count);
        let badge_width = crate::ui_polish::value_box_width(ui, &badge_text);
        let tag = if warning {
            Some(("Warning", RED(), "Warning: Hostile Leviathan"))
        } else if defensive {
            Some(("Defensive", GOLD(), "Retaliates only when provoked"))
        } else {
            None
        };
        let tag_width = tag.map_or(0., |(text, _, _)| {
            crate::ui_polish::value_box_width(ui, text) + crate::ui_polish::SPACE_SM
        });
        let right_width = badge_width + tag_width + 28. + 2. * crate::ui_polish::SPACE_SM;
        if highlighted {
            ui.painter()
                .rect_filled(row, 4., ACCENT().gamma_multiply(0.14));
        }
        // No inventory icon means no placeholder symbol: the name
        // starts at the left edge (standard padding only) and
        // takes the icon slot's width.
        let icon_tech = tech.strip_prefix("prefab:").unwrap_or(tech);
        let has_icon = self.has_item_icon(ui.ctx(), data, root, icon_tech);
        let icon_width = if has_icon {
            crate::ui_polish::ICON_SLOT + crate::ui_polish::SPACE_SM
        } else {
            crate::ui_polish::SPACE_SM
        };
        let name_width = (width - icon_width - right_width).max(24.);
        let mut x = row.left();
        if has_icon {
            let icon_rect = egui::Rect::from_min_size(
                egui::pos2(x, row.top()),
                egui::vec2(crate::ui_polish::ICON_SLOT, row.height()),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(icon_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    self.item_icon(ui, data, root, icon_tech, "");
                },
            );
        }
        x += icon_width;
        let label =
            crate::identifiers::tech_label(name, tech.strip_prefix("prefab:").unwrap_or(tech));
        let name_rect = egui::Rect::from_min_size(
            egui::pos2(x, row.top()),
            egui::vec2(name_width, row.height()),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(name_rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.add(
                    egui::Label::new(if highlighted {
                        egui::RichText::new(&label)
                            .color(crate::ui_polish::ACCENT_TEXT())
                            .strong()
                    } else {
                        egui::RichText::new(&label)
                    })
                    .wrap_mode(egui::TextWrapMode::Truncate)
                    .selectable(false),
                )
                .hover_text_once(&label);
            },
        );
        let right_rect = egui::Rect::from_min_size(
            egui::pos2(row.right() - right_width, row.top()),
            egui::vec2(right_width, row.height()),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = crate::ui_polish::SPACE_SM;
                if marker_button(ui, !tech.starts_with("prefab:")) {
                    *action = Some(Action::Map {
                        tech: Some(tech.to_owned()),
                        position: Some(position),
                    });
                }
                badge(ui, &badge_text, ACCENT());
                if let Some((text, color, hover)) = tag {
                    badge(ui, text, color).hover_text_once(hover);
                }
            },
        );
    }

    #[allow(clippy::too_many_arguments)] // one card's evidence
    fn category_rows(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &std::path::Path,
        category: &CategoryResult,
        result: &SiteResult,
        wanted: &std::collections::BTreeSet<String>,
        action: &mut Option<Action>,
    ) {
        if category.items.is_empty() {
            ui.weak("None expected.");
        }
        for (tech, name, count, warning, defensive) in &category.items {
            // The Deposits card already says what these are, so
            // rows show the material name only.
            let name = if category.label == "Deposits" {
                deposit_display_name(name)
            } else {
                name
            };
            self.expected_row(
                ui,
                data,
                root,
                tech,
                name,
                *count,
                *warning,
                *defensive,
                wanted.contains(tech),
                action,
                result.site.position,
            );
        }
    }

    #[allow(clippy::too_many_arguments)] // one card's evidence
    fn category_card(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &std::path::Path,
        site_name: &str,
        category: &CategoryResult,
        result: &SiteResult,
        section_filter: &str,
        wanted: &std::collections::BTreeSet<String>,
        action: &mut Option<Action>,
    ) {
        site_card(
            ui,
            site_name,
            &category.label,
            true,
            Some((
                format_expected(category.total),
                if category.main { ACCENT() } else { MUTED() },
            )),
            section_filter,
            |ui| {
                if category.label == "Passive Fauna" && result.unknown_fauna > 0. {
                    ui.horizontal(|ui| {
                        badge(ui, "Unknown Behaviour", GOLD());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            badge(ui, &format_expected(result.unknown_fauna), GOLD());
                        });
                    });
                }
                self.category_rows(ui, data, root, category, result, wanted, action);
            },
        );
    }
}
fn radar(ui: &mut egui::Ui, counts: &[f64], maxima: &[f64], names: &[&str]) {
    let size = ui.available_width().clamp(70., 190.);
    let (r, _) = ui.allocate_exact_size(egui::vec2(size, size + 35.), egui::Sense::hover());
    let center = r.center() - egui::vec2(0., 12.);
    let radius = size * 0.31;
    let mut points = vec![];
    for (i, n) in counts.iter().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2
            + i as f32 * std::f32::consts::TAU / counts.len().max(1) as f32;
        let dir = egui::vec2(angle.cos(), angle.sin());
        let edge = center + dir * radius;
        ui.painter().line_segment(
            [center, edge],
            Stroke::new(1_f32, crate::ui_polish::WIDGET_STROKE()),
        );
        // Paint at the label's natural position without clamping
        // into the painter clip rect: that clip is the scroll
        // viewport, so clamping pulled every off-screen axis
        // label up to the viewport edge, overlapping in one line
        // at the bottom of the screen. The painter clips
        // naturally while scrolling.
        let font = crate::ui_polish::diagram_font(ui, 0.56);
        let text = format!("{}\n{}", names[i], format_expected(*n));
        let text = text
            .lines()
            .map(|line| crate::ui_polish::truncate_to_width(ui.painter(), line, &font, size * 0.42))
            .collect::<Vec<_>>()
            .join("\n");
        let galley = ui.painter().layout_no_wrap(text, font, MUTED());
        let rect =
            egui::Align2::CENTER_CENTER.anchor_size(center + dir * (radius + 15.), galley.size());
        ui.painter().galley(rect.min, galley, MUTED());
        points.push(center + dir * (radius * (*n / maxima[i].max(1.)).sqrt() as f32).max(2.));
    }
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        ACCENT().gamma_multiply(0.16),
        Stroke::new(1.5_f32, ACCENT()),
    ));
}
/// Material name for a deposit row: strips the redundant
/// "Large deposit – " prefix the Deposits card title replaces.
fn deposit_display_name(name: &str) -> &str {
    name.strip_prefix("Large Deposit – ")
        .or_else(|| name.strip_prefix("Large deposit – "))
        .or_else(|| name.strip_prefix("Large deposit - "))
        .unwrap_or(name)
}
/// Expected amounts always round up for display: 0.4 expected
/// shows as 1, never a misleading zero, and 2137.2 shows as 2138.
/// The underlying amounts stay fractional; only display rounds.
fn format_expected(value: f64) -> String {
    if !value.is_finite() || value <= 0. {
        return "0".into();
    }
    format!("{}", value.ceil() as i64)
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
                category: Some(SiteCategory::Outcrops),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
            },
            Entity {
                tech: "SandstoneChunk".into(),
                name: "Sandstone".into(),
                kind: Kind::Outcrop,
                attack: false,
                category: Some(SiteCategory::Outcrops),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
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
            false,
            BTreeMap::new(),
        );
        let r = &result.results[0];
        assert!((r.categories[0].total - 75.).abs() < 0.001);
        let limestone = r
            .resources
            .iter()
            .find(|r| r.0 == "LimestoneChunk")
            .unwrap()
            .2;
        assert!((limestone - 50.).abs() < 0.001);
        let sandstone = r
            .resources
            .iter()
            .find(|r| r.0 == "SandstoneChunk")
            .unwrap()
            .2;
        assert!((sandstone - 25.).abs() < 0.001);
        for (tech, _, n) in &r.materials {
            let expected = if tech == "Titanium" || tech == "Copper" {
                25.
            } else {
                25. / 3.
            };
            assert!((n - expected).abs() < 0.001, "{tech} {n}");
        }
        // Raw materials are ordered by count, largest first.
        assert!(
            r.materials.windows(2).all(|pair| pair[0].2 >= pair[1].2),
            "{:?}",
            r.materials
        );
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
    #[ignore = "requires imported world data in ATLAS_RESOURCE_TEST_DATA"]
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
                    format!("Large Deposit – {}", e.name)
                } else {
                    e.name.clone()
                },
                kind: atlas_core::kind(e),
                attack: false,
                category: classify(
                    atlas_core::kind(e),
                    &e.tech,
                    e.tech.starts_with("Drillable"),
                    false,
                    false,
                    false,
                    false,
                    false,
                ),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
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
            false,
            BTreeMap::new(),
        );
        let r = &result.results[0];
        assert!(r.categories[0].total > 0.);
        assert!(
            r.materials
                .iter()
                .any(|(t, _, n)| t == "Titanium" && *n > 0.)
        );
        eprintln!(
            "Actual data: expected outcrops {}, materials {:?}",
            r.categories[0].total, r.materials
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
                category: Some(SiteCategory::Materials),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
            },
            Entity {
                tech: "Ore".into(),
                name: "Ore variant".into(),
                kind: Kind::Material,
                attack: false,
                category: Some(SiteCategory::Materials),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
            },
            Entity {
                tech: "Vent".into(),
                name: "Vent".into(),
                kind: Kind::ThermalVent,
                attack: false,
                category: Some(SiteCategory::Other),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
            },
            Entity {
                tech: "Wreck".into(),
                name: "Wreck".into(),
                kind: Kind::LargeWreck,
                attack: false,
                category: Some(SiteCategory::Wrecks),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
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
            false,
            BTreeMap::new(),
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
                category: Some(SiteCategory::Materials),
                hostile: false,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
            },
            Entity {
                tech: "Biter".into(),
                name: "Biter".into(),
                kind: Kind::Fauna,
                attack: true,
                category: Some(SiteCategory::HostileFauna),
                hostile: true,
                hostile_leviathan: false,
                defensive: false,
                fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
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
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert!(result.attack_data_known);
        assert_eq!(row.scanner_counts, Some([1., 1.]));
        assert_eq!(row.nearest_predator, Some(50.));
        assert_eq!(row.predator_expected, 1.);
        assert_eq!(row.predators[0].1, "Biter");
        assert_eq!(row.decayed_materials[0].0, "Titanium");
        assert_eq!(row.decayed_materials[0].2, 1.);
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
    fn bases_do_not_count_as_nearest_wreck() {
        let entities = vec![Entity {
            tech: String::new(),
            name: "Alterra base".into(),
            kind: Kind::Base,
            attack: false,
            category: Some(SiteCategory::Other),
            hostile: false,
            hostile_leviathan: false,
            defensive: false,
            fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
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
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert_eq!(row.categories[14].total, 1.);
        // Alterra bases are not wrecks for Nearest Wreck.
        assert_eq!(row.nearest_wreck, None);
    }

    fn test_entity(tech: &str, name: &str, kind: Kind, category: Option<SiteCategory>) -> Entity {
        Entity {
            tech: tech.into(),
            name: name.into(),
            kind,
            attack: false,
            category,
            hostile: false,
            hostile_leviathan: false,
            defensive: false,
            fauna_unknown: false,
            fragment_state: atlas_core::FragmentState::NotFragment,
        }
    }
    #[test]
    fn expected_amounts_use_spawn_chance_not_slot_counts() {
        // 1000 acid mushroom slots at 1% spawn chance is
        // 10 expected, never 1000.
        let entities = vec![test_entity(
            "AcidMushroom",
            "Acid mushroom",
            Kind::Flora,
            Some(SiteCategory::Flora),
        )];
        let slot = Slot {
            position: [0.; 3],
            biome: 1,
            mask: 1,
            density: 1.,
            source: 0,
        };
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            None,
            entities,
            vec![],
            vec![slot; 1000],
            BTreeMap::from([(
                1,
                vec![atlas_core::Candidate {
                    entity: 0,
                    slot: 0,
                    weight: 0.01,
                    count: 1,
                }],
            )]),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
            false,
            BTreeMap::new(),
        );
        let flora = &result.results[0].categories[13];
        assert!((flora.total - 10.).abs() < 0.001, "{}", flora.total);
        assert!((flora.items[0].2 - 10.).abs() < 0.001);
        assert_eq!(SiteCategory::Outcrops.label(), "Outcrops");
        assert_eq!(format_expected(2.), "2");
        assert_eq!(format_expected(0.4), "1");
        assert_eq!(format_expected(2137.2), "2138");
        assert_eq!(format_expected(0.), "0");
        assert_eq!(format_expected(23.), "23");
    }
    #[test]
    fn raw_materials_combine_chunks_salvage_and_deposits() {
        // 10 expected limestone at 0.5 titanium each, 2 expected
        // metal salvage at 4 titanium each and 1 expected
        // drillable deposit at 10 titanium: 5 + 8 + 10 = 23
        // expected raw titanium. Category lists keep the singular
        // expected objects separate.
        let entities = vec![
            test_entity(
                "LimestoneChunk",
                "Limestone chunk",
                Kind::Outcrop,
                Some(SiteCategory::Outcrops),
            ),
            test_entity(
                "ScrapMetal",
                "Metal salvage",
                Kind::Material,
                Some(SiteCategory::Materials),
            ),
            test_entity(
                "DrillableTitanium",
                "Large deposit – Titanium",
                Kind::Outcrop,
                Some(SiteCategory::Deposits),
            ),
        ];
        let objects = (0..10)
            .map(|_| Placement {
                position: [0.; 3],
                entity: 0,
                source: 0,
            })
            .chain((0..2).map(|_| Placement {
                position: [0.; 3],
                entity: 1,
                source: 0,
            }))
            .chain([Placement {
                position: [0.; 3],
                entity: 2,
                source: 0,
            }])
            .collect();
        let yields = BTreeMap::from([
            (
                0,
                crate::resource_estimates::Yield {
                    outputs: BTreeMap::from([("Titanium".into(), 0.5)]),
                },
            ),
            (
                1,
                crate::resource_estimates::Yield {
                    outputs: BTreeMap::from([("Titanium".into(), 4.)]),
                },
            ),
            (
                2,
                crate::resource_estimates::Yield {
                    outputs: BTreeMap::from([("Titanium".into(), 10.)]),
                },
            ),
        ]);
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
            yields,
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert_eq!(row.categories[0].total, 10.);
        assert_eq!(row.categories[1].items[0].2, 2.);
        assert_eq!(row.categories[2].total, 1.);
        assert_eq!(row.materials.len(), 1);
        assert_eq!(row.materials[0].0, "Titanium");
        assert_eq!(row.materials[0].2, 23.);
    }
    #[test]
    fn section_filter_lists_all_and_every_section() {
        assert_eq!(SITE_SECTIONS[0], "All");
        for category in SiteCategory::ALL.iter() {
            assert!(
                SITE_SECTIONS.contains(&category.label()),
                "{}",
                category.label()
            );
        }
        assert_eq!(
            classify(
                Kind::Eggs,
                "PeeperEgg",
                false,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::Eggs)
        );
        assert_eq!(
            classify(
                Kind::TimeCapsule,
                "TimeCapsule",
                false,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::TimeCapsules)
        );
    }
    #[test]
    fn deposit_rows_show_material_name_only() {
        assert_eq!(
            deposit_display_name("Large deposit – Copper ore"),
            "Copper ore"
        );
        assert_eq!(deposit_display_name("Copper ore"), "Copper ore");
    }
    #[test]
    fn fauna_categories_and_hostile_leviathan_warning() {
        assert_eq!(
            classify(
                Kind::Fauna,
                "Peeper",
                false,
                true,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::FoodFauna)
        );
        assert_eq!(
            classify(
                Kind::Fauna,
                "RabbitRay",
                false,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::PassiveFauna)
        );
        assert_eq!(
            classify(
                Kind::Fauna,
                "Stalker",
                false,
                false,
                false,
                true,
                false,
                false
            ),
            Some(SiteCategory::HostileFauna)
        );
        assert_eq!(
            classify(
                Kind::Fauna,
                "ReaperLeviathan",
                false,
                false,
                true,
                true,
                false,
                false
            ),
            Some(SiteCategory::Leviathans)
        );
        let mut reaper = test_entity(
            "ReaperLeviathan",
            "Reaper leviathan",
            Kind::Fauna,
            Some(SiteCategory::Leviathans),
        );
        reaper.hostile_leviathan = true;
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            None,
            vec![reaper],
            vec![Placement {
                position: [0.; 3],
                entity: 0,
                source: 0,
            }],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert_eq!(row.categories[6].total, 1.);
        assert!(row.categories[6].items[0].3);
        assert_eq!(row.predator_expected, 1.);
        // Defensive retaliatory-only fauna stay in Passive Fauna
        // with the defensive flag and never count as predators
        // for safety or nearest-hostile.
        let mut defensive = test_entity(
            "Shuttlebug",
            "Shuttlebug",
            Kind::Fauna,
            Some(SiteCategory::PassiveFauna),
        );
        defensive.defensive = true;
        defensive.attack = true;
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            None,
            vec![defensive],
            vec![Placement {
                position: [0.; 3],
                entity: 0,
                source: 0,
            }],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert_eq!(row.categories[4].total, 1.);
        assert!(row.categories[4].items[0].4);
        assert_eq!(row.categories[5].total, 0.);
        assert_eq!(row.predator_expected, 0.);
        assert!(row.nearest_predator.is_none());
        assert!(row.predators.is_empty());
    }
    #[test]
    fn hostile_food_counts_for_safety_and_deposit_needs_material_kind() {
        // Food card kept, but safety/nearest count it as hostile.
        assert_eq!(
            classify(Kind::Fauna, "Biter", false, true, false, true, false, false),
            Some(SiteCategory::FoodFauna)
        );
        let mut biter = test_entity("Biter", "Biter", Kind::Fauna, Some(SiteCategory::FoodFauna));
        biter.hostile = true;
        let result = compare(
            vec![Site {
                name: "A".into(),
                position: [0.; 3],
            }],
            100.,
            None,
            vec![biter],
            vec![Placement {
                position: [30., 0., 40.],
                entity: 0,
                source: 0,
            }],
            vec![],
            BTreeMap::new(),
            BTreeMap::new(),
            BTreeMap::new(),
            vec![("Biome".into(), None, None, None, None)],
            false,
            BTreeMap::new(),
        );
        let row = &result.results[0];
        assert_eq!(row.categories[3].total, 1.);
        assert_eq!(row.predator_expected, 1.);
        assert_eq!(row.nearest_predator, Some(50.));
        // Deposit flag does not override kind.
        assert_eq!(
            classify(Kind::Fauna, "Fish", true, false, false, false, false, false),
            Some(SiteCategory::PassiveFauna)
        );
        assert_eq!(
            classify(
                Kind::Flora,
                "Plant",
                true,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::Flora)
        );
        assert_eq!(
            classify(
                Kind::Material,
                "DrillableCopper",
                true,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::Deposits)
        );
        assert_eq!(
            classify(
                Kind::Other,
                "DrillableSalt",
                true,
                false,
                false,
                false,
                false,
                false
            ),
            Some(SiteCategory::Deposits)
        );
    }
    #[test]
    fn site_biome_uses_floor_layer_not_closest_height() {
        let layers = [(5., "Island"), (-50., "Surface"), (-200., "Cave")];
        // Open water above surface floor, below island height:
        // closest height is the island, floor layer is Surface.
        assert_eq!(site_biome(&layers, -10.), Some("Surface"));
        // In the cave, under the surface floor.
        assert_eq!(site_biome(&layers, -120.), Some("Cave"));
        // On land.
        assert_eq!(site_biome(&layers, 10.), Some("Island"));
        // Below every floor: closest floor wins.
        assert_eq!(site_biome(&layers, -500.), Some("Cave"));
        assert_eq!(site_biome(&[], 0.), None);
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
            fragment_filter_applied: false,
        };
        let catalogue = material_catalogue(
            &rules,
            Some(&comparison),
            &Default::default(),
            &crate::reachability::Evidence::default(),
        );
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
    #[test]
    fn add_materials_hides_unused_legacy_but_keeps_sourced() {
        let rules = crate::planning::Data {
            names: BTreeMap::from([
                ("CaveSulfur".into(), "Cave Sulfur".into()),
                ("CartilaginousShell".into(), "Cartilaginous Shell".into()),
                ("ChelonianStructure".into(), "Chelonian Structure".into()),
            ]),
            categories: BTreeMap::from([
                ("CaveSulfur".into(), "Raw Materials".into()),
                ("CartilaginousShell".into(), "Raw Materials".into()),
                ("ChelonianStructure".into(), "Raw Materials".into()),
            ]),
            ..Default::default()
        };
        let evidence =
            crate::reachability::Evidence::complete_for_test(&[], &[], &["CaveSulfur"], &[]);
        let catalogue = material_catalogue(&rules, None, &Default::default(), &evidence);
        let techs: Vec<&str> = catalogue
            .iter()
            .flat_map(|(_, items)| items.iter().map(|(tech, _)| tech.as_str()))
            .collect();
        assert_eq!(techs, ["CaveSulfur"]);
        // Incomplete evidence hides nothing.
        let catalogue = material_catalogue(
            &rules,
            None,
            &Default::default(),
            &crate::reachability::Evidence::default(),
        );
        assert_eq!(catalogue[0].1.len(), 3);
    }
}
