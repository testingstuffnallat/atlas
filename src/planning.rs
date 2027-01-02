//! Pure planning calculations and compact tools using locally imported rules.
//! Missing rules stay unknown; estimates never become live-save claims.
use crate::ui_polish::HoverTextOnce as _;
use crate::ui_polish::{ACCENT, GOLD, GREEN, MUTED, RED};
/// Temperature-overlay legend endpoints (data scale, muted).
/// Text in light themes uses darker forms for contrast; the
/// overlay scale itself is data colour and does not change.
fn temp_cold() -> Color32 {
    if crate::ui_polish::current_palette().dark {
        Color32::from_rgb(90, 140, 220)
    } else {
        Color32::from_rgb(30, 80, 170)
    }
}
fn temp_hot() -> Color32 {
    if crate::ui_polish::current_palette().dark {
        Color32::from_rgb(232, 130, 90)
    } else {
        Color32::from_rgb(175, 70, 25)
    }
}
/// Temperature overlay scale in °C. Below Zero water goes below
/// freezing, so its scale extends under 0 °C far enough to cover the
/// coldest imported biome baseline, with room for depth and
/// day/night modifiers. The original game keeps the plain 0 to 100.
fn temperature_scale(data: &Data, subzero: bool) -> (f32, f32) {
    if !subzero {
        return (0., 100.);
    }
    let coldest = data.temperature["biomes"]
        .as_object()
        .into_iter()
        .flat_map(|biomes| biomes.values())
        .filter_map(Value::as_f64)
        .fold(f64::INFINITY, f64::min);
    let low = if coldest.is_finite() {
        (((coldest - 5.) / 10.).floor() * 10.) as f32
    } else {
        -10.
    };
    (low.min(-10.), 100.)
}
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

// The imported schema permits additional fields; UI consumers use these typed inputs.

/// Explicit null means "not recorded" in split import files;
/// collection and rule fields read it as their default.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct BlueprintRoute {
    pub kind: String,
    pub tech: String,
    pub count: Option<u64>,
    pub seconds: Option<f64>,
    pub name: Option<String>,
    pub id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub requires: Vec<String>,
    pub is_fragment: Option<bool>,
    pub source: Option<String>,
    pub mode: Option<i64>,
    pub locked: Option<bool>,
    pub min_fragments: Option<u64>,
    pub max_fragments: Option<u64>,
    pub destroy_after_scan: Option<bool>,
    pub encyclopedia: Option<String>,
    pub unlock_story_goal: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub story_goals: Vec<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct ScannerRules {
    pub range: Option<[f64; 3]>,
    pub interval: Option<[f64; 3]>,
    pub upgrade_slots: Option<u64>,
    /// Techs a scanner room can target (ResourceTracker prefabs).
    #[serde(default)]
    pub targets: Vec<String>,
    /// Prefab classId -> scanner target techs its ResourceTracker
    /// registers. Large deposits carry their own Drillable tech
    /// but register under the small material (DrillableCopper
    /// tracks as Copper), so coverage matching needs this map.
    #[serde(default)]
    pub target_entities: BTreeMap<String, Vec<String>>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Data {
    pub schema_version: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub tech_ids: BTreeMap<String, u64>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub names: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub default_blueprints: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub blueprints: BTreeMap<String, Vec<BlueprintRoute>>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub scanner: ScannerRules,
    #[serde(default, deserialize_with = "null_as_default")]
    pub fuels: BTreeMap<String, BTreeMap<String, f64>>,
    /// Imported TechData item size per fuel tech, [width, height].
    #[serde(default, deserialize_with = "null_as_default")]
    pub fuel_item_sizes: BTreeMap<String, [u32; 2]>,
    /// Alias TechType -> canonical TechType for the same item in a
    /// different discovery state (undiscovered creature eggs), from
    /// field-guide hatching records. Fuel lists dedupe by canonical
    /// identity so one egg never appears twice.
    #[serde(skip)]
    pub fuel_aliases: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub reactor_rates: BTreeMap<String, Option<f64>>,
    pub day: Value,
    pub temperature: Value,
    #[serde(skip)]
    pub categories: BTreeMap<String, String>,
    /// Derived indexes built once when the data loads, so the
    /// blueprint list does not resort, recount names, recompute
    /// sources or rebuild search text on every frame.
    #[serde(skip)]
    pub all_blueprints: Vec<String>,
    #[serde(skip)]
    pub default_set: BTreeSet<String>,
    #[serde(skip)]
    pub blueprint_sources: BTreeMap<String, Vec<BlueprintSource>>,
    #[serde(skip)]
    pub blueprint_labels: BTreeMap<String, String>,
    #[serde(skip)]
    pub blueprint_search: BTreeMap<String, String>,
    /// Extracted item icon paths by TechType, from crafting-icons.json.
    #[serde(skip)]
    pub item_icons: BTreeMap<String, String>,
    /// Extracted UI sprite paths by key, from the reserved
    /// `__ui__/` entries in crafting-icons.json. Kept apart
    /// from item icons so a UI key never answers a TechType
    /// lookup, or the reverse.
    #[serde(skip)]
    pub ui_icons: BTreeMap<String, String>,
    /// Imported Base Planning rules, including solar and thermal
    /// generator rules. This is the same source Base Planning uses.
    #[serde(skip)]
    pub generator_rules: Value,
    #[serde(skip)]
    pub icons_revision: u64,
    /// Which split planning parts were imported (directly or via
    /// the legacy combined file). An absent part degrades only
    /// its own feature; the others keep working.
    #[serde(skip)]
    pub blueprint_available: bool,
    #[serde(skip)]
    pub scanner_available: bool,
    #[serde(skip)]
    pub temperature_available: bool,
    #[serde(skip)]
    pub fuel_power_available: bool,
}
static CACHE: OnceLock<Mutex<BTreeMap<std::path::PathBuf, crate::reference_cache::Cache<Data>>>> =
    OnceLock::new();
pub fn invalidate(root: &Path) {
    if let Some(cache) = CACHE.get()
        && let Some(cache) = cache.lock().unwrap().get_mut(root)
    {
        cache.invalidate();
    }
}
pub(crate) const SUPPORTED_SCHEMA_VERSION: u32 = 1;
/// Reference files in load order: the four planning split
/// files, the joins (recipes, icons, placement rules), then the
/// field-guide parts that carry fuel alias records.
const FILES: [&str; 9] = [
    "blueprint-rules.json",
    "scanner-rules.json",
    "temperature-rules.json",
    "fuel-power-rules.json",
    "recipes.json",
    "crafting-icons.json",
    "placement-rules.json",
    "renewable-rules.json",
    "garden-rules.json",
];
fn validate(index: usize, value: &Value) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    // Each planning part validates on its own: an invalid part
    // is reported by the cache and treated as absent, never
    // blocking the other parts.
    match index {
        0..=3 => {
            let data: Data = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            crate::reference_cache::check_schema_version(
                FILES[index],
                data.schema_version,
                SUPPORTED_SCHEMA_VERSION,
            )
        }
        7..=8 => {
            let guide: crate::companion_data::Guide =
                serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            crate::reference_cache::check_schema_version(
                FILES[index],
                guide.schema_version,
                SUPPORTED_SCHEMA_VERSION,
            )
        }
        _ => Ok(()),
    }
}
fn build(values: &[Arc<Value>], revisions: &[u64]) -> Result<Data, String> {
    let part = |index: usize| {
        values
            .get(index)
            .map(|value| value.as_ref())
            .filter(|value| !value.is_null())
            // A future-schema part degrades alone (validate
            // already reported it); it never blocks the rest.
            .filter(|value| {
                value["schema_version"].as_u64().unwrap_or(0) <= u64::from(SUPPORTED_SCHEMA_VERSION)
            })
    };
    let (merged, parts) = crate::split_data::merge_planning(part(0), part(1), part(2), part(3));
    let mut data: Data = if merged.is_null() {
        Data::default()
    } else {
        serde_json::from_value(merged).map_err(|e| e.to_string())?
    };
    crate::reference_cache::check_schema_version(
        "blueprint-rules.json",
        data.schema_version,
        SUPPORTED_SCHEMA_VERSION,
    )?;
    data.blueprint_available = parts.blueprint;
    data.scanner_available = parts.scanner;
    data.temperature_available = parts.temperature;
    data.fuel_power_available = parts.fuel_power;
    if !parts.any() {
        data.schema_version = 0;
    }
    // Old imports carried localized display names as blueprint
    // targets. Those routes are often the only copy of an event
    // locked-blueprint reveal (Lifepod 17's), so remap them to
    // the canonical tech instead of dropping them; only labels
    // that are ambiguous or unknown are dropped.
    data.remap_legacy_blueprints();
    // Construction grouping joins recipes at runtime; sections are
    // imported independently, so a missing recipes file just means
    // every blueprint falls into the Other group.
    if let Some(recipes) = values.get(4).and_then(|v| v.as_array()) {
        for recipe in recipes {
            let (Some(tech), Some(category)) =
                (recipe["tech_type"].as_str(), recipe["category"].as_str())
            else {
                continue;
            };
            let legacy = recipe["legacy"].as_bool().unwrap_or(false);
            let menu_paths: Vec<Vec<String>> =
                serde_json::from_value(recipe["menu_paths"].clone()).unwrap_or_default();
            let label = construction_source(
                category,
                recipe["id"].as_str().unwrap_or_default(),
                legacy,
                &menu_paths,
            );
            // Prefer a current recipe over a legacy one for the group.
            if !legacy || !data.categories.contains_key(tech) {
                data.categories.insert(tech.into(), label);
            }
        }
    }
    if let Some(icons) = values.get(5).and_then(|v| v.as_object()) {
        for (tech, path) in icons {
            let Some(path) = path
                .as_str()
                .filter(|path| crate::crafting_model::valid_icon_path(path))
            else {
                continue;
            };
            if let Some(key) = tech.strip_prefix("__ui__/") {
                data.ui_icons.insert(key.to_owned(), path.into());
            } else {
                data.item_icons.insert(tech.clone(), path.into());
            }
        }
    }
    if let Some(placement_rules) = values.get(6) {
        data.generator_rules = placement_rules["rules"].clone();
    }
    // Fuel aliases come from hatching records: the renewable
    // part carries them, the garden subset does not.
    let (guide, _) = crate::split_data::merge_field_guide(None, part(8), part(7));
    if let Some(resources) = guide["resources"].as_array() {
        for resource in resources {
            let (Some(canonical), Some(alias)) = (
                resource["tech"].as_str().filter(|tech| !tech.is_empty()),
                resource["statistics"]["undiscovered_egg_tech"]
                    .as_str()
                    .filter(|tech| !tech.is_empty()),
            ) else {
                continue;
            };
            if alias != canonical {
                data.fuel_aliases
                    .entry(alias.to_owned())
                    .or_insert_with(|| canonical.to_owned());
            }
        }
    }
    data.icons_revision = revisions.get(5).copied().unwrap_or(0);
    data.build_indexes();
    Ok(data)
}
/// Construction source label, from the shared Crafting mapping.
fn construction_source(
    category: &str,
    id: &str,
    legacy: bool,
    menu_paths: &[Vec<String>],
) -> String {
    crate::crafting_model::construction_label_with_paths(category, id, legacy, menu_paths)
}
/// How a blueprint can be unlocked. One blueprint can have several.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum BlueprintSource {
    Default,
    FragmentScan,
    ObjectScan,
    DataBox,
    Hand,
    Event,
    Compound,
    Other,
}
impl BlueprintSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::FragmentScan => "Scan Fragments",
            Self::ObjectScan => "Scan",
            Self::DataBox => "Databox",
            Self::Hand => "Analysis",
            Self::Event => "Story Event",
            Self::Compound => "Compound",
            Self::Other => "Other",
        }
    }
}
/// Lowercase search text for a blueprint's unlock routes: source
/// labels, construction group, scan targets, data-box locations
/// and event names/ids, so searching a place or event finds the
/// blueprints it unlocks.
fn blueprint_route_search(data: &Data, tech: &str) -> String {
    let mut parts: Vec<String> = data
        .sources(tech)
        .iter()
        .map(|source| source.label().to_lowercase())
        .collect();
    if let Some(category) = data.categories.get(tech) {
        parts.push(category.to_lowercase());
    }
    for route in data.blueprints.get(tech).into_iter().flatten() {
        parts.push(route.kind.clone());
        if !route.tech.is_empty() {
            parts.push(route.tech.clone());
            parts.push(data.name(&route.tech).to_owned());
        }
        if let Some(name) = &route.name {
            parts.push(name.clone());
        }
        if let Some(source) = &route.source {
            parts.push(source.clone());
        }
        if !route.id.is_empty() {
            parts.push(route.id.clone());
        }
        for required in &route.requires {
            parts.push(required.clone());
            parts.push(data.name(required).to_owned());
        }
        if let Some(encyclopedia) = &route.encyclopedia {
            parts.push(encyclopedia.clone());
        }
        if let Some(goal) = &route.unlock_story_goal {
            parts.push(goal.clone());
        }
        parts.extend(route.story_goals.iter().cloned());
        if route.kind == "event" {
            parts.push(
                if route.mode == Some(0) {
                    "pda listing locked blueprint"
                } else {
                    "story event unlock"
                }
                .into(),
            );
        }
    }
    // Search synonyms for the game-term labels above.
    parts.push(
        "data box databox analyse analysis compound combined default pda scanner scan".into(),
    );
    parts.join("\n").to_lowercase()
}
impl Data {
    pub fn sources(&self, tech: &str) -> Vec<BlueprintSource> {
        if let Some(sources) = self.blueprint_sources.get(tech) {
            return sources.clone();
        }
        self.compute_sources(tech)
    }
    /// Text labels for a blueprint's unlock sources. A compound
    /// unlock expands to the sources of each required blueprint
    /// (recursively, cycle-safe, de-duplicated by blueprint and
    /// source, so two required blueprints unlocked the same way
    /// both stay listed).
    pub fn source_labels(&self, tech: &str) -> Vec<String> {
        fn expand(
            data: &Data,
            tech: &str,
            via: Option<&str>,
            seen: &mut BTreeSet<String>,
            seen_sources: &mut BTreeSet<(String, BlueprintSource)>,
            out: &mut Vec<String>,
        ) {
            if !seen.insert(tech.to_owned()) {
                return;
            }
            for source in data.sources(tech) {
                if source == BlueprintSource::Compound {
                    for route in data.blueprints.get(tech).into_iter().flatten() {
                        if route.kind == "compound" {
                            for required in &route.requires {
                                expand(data, required, Some(tech), seen, seen_sources, out);
                            }
                        }
                    }
                } else {
                    let label = match via {
                        Some(_) => {
                            format!("Compound: {} ({})", data.display_name(tech), source.label())
                        }
                        None => source.label().to_owned(),
                    };
                    if seen_sources.insert((tech.to_owned(), source)) {
                        out.push(label);
                    }
                }
            }
            seen.remove(tech);
        }
        let mut out = Vec::new();
        expand(
            self,
            tech,
            None,
            &mut BTreeSet::new(),
            &mut BTreeSet::new(),
            &mut out,
        );
        out
    }
    fn compute_sources(&self, tech: &str) -> Vec<BlueprintSource> {
        let mut sources = BTreeSet::new();
        if self.default_set.contains(tech)
            || (self.default_set.is_empty() && self.default_blueprints.iter().any(|t| t == tech))
        {
            sources.insert(BlueprintSource::Default);
        }
        for route in self.blueprints.get(tech).into_iter().flatten() {
            // An event that only lists the blueprint in the PDA
            // (mode 0) is not an unlock source.
            if route.kind == "event" && route.mode == Some(0) {
                continue;
            }
            sources.insert(match route.kind.as_str() {
                "scan" => {
                    if route
                        .is_fragment
                        .unwrap_or_else(|| route.tech.to_ascii_lowercase().contains("fragment"))
                    {
                        BlueprintSource::FragmentScan
                    } else {
                        BlueprintSource::ObjectScan
                    }
                }
                "location" => BlueprintSource::DataBox,
                "analysis" => BlueprintSource::Hand,
                "event" => BlueprintSource::Event,
                "compound" => BlueprintSource::Compound,
                _ => BlueprintSource::Other,
            });
        }
        if sources.is_empty() {
            sources.insert(BlueprintSource::Other);
        }
        sources.into_iter().collect()
    }
    fn build_indexes(&mut self) {
        crate::identifiers::register_tech_ids(
            self.tech_ids.iter().map(|(tech, id)| (tech.as_str(), *id)),
        );
        self.default_set = self.default_blueprints.iter().cloned().collect();
        let mut all: Vec<String> = self
            .blueprints
            .keys()
            .chain(self.default_blueprints.iter())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .cloned()
            .collect();
        all.sort_by_cached_key(|tech| (self.name(tech).to_lowercase(), tech.clone()));
        self.blueprint_sources = all
            .iter()
            .map(|tech| (tech.clone(), self.compute_sources(tech)))
            .collect();
        let mut name_counts: BTreeMap<String, usize> = BTreeMap::new();
        for tech in &all {
            *name_counts
                .entry(self.name(tech).to_lowercase())
                .or_default() += 1;
        }
        self.blueprint_labels = all
            .iter()
            .map(|tech| {
                let duplicate = name_counts
                    .get(&self.name(tech).to_lowercase())
                    .is_some_and(|count| *count > 1);
                (tech.clone(), blueprint_label(self, tech, duplicate))
            })
            .collect();
        self.blueprint_search = all
            .iter()
            .map(|tech| {
                (
                    tech.clone(),
                    format!(
                        "{}\n{}\n{}\n{}",
                        self.blueprint_labels[tech].to_lowercase(),
                        tech.to_lowercase(),
                        self.tech_ids
                            .get(tech)
                            .map(|id| format!("{id} [{id}]"))
                            .unwrap_or_default(),
                        blueprint_route_search(self, tech)
                    ),
                )
            })
            .collect();
        self.all_blueprints = all;
    }
    /// Display label for a blueprint list row.
    pub fn blueprint_label(&self, tech: &str) -> String {
        if crate::identifiers::prefer_ids() {
            return self.display_name(tech);
        }
        self.blueprint_labels
            .get(tech)
            .cloned()
            .unwrap_or_else(|| blueprint_label(self, tech, false))
    }
    /// Lowercase search haystack for a blueprint row.
    pub fn blueprint_matches(&self, tech: &str, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        match self.blueprint_search.get(tech) {
            Some(haystack) => haystack.contains(query),
            None => {
                self.blueprint_label(tech).to_lowercase().contains(query)
                    || tech.to_lowercase().contains(query)
                    || blueprint_route_search(self, tech).contains(query)
            }
        }
    }
    /// Known tech ids from a save, as a set for repeated checks.
    pub fn known_ids(save: Option<&Value>) -> std::collections::HashSet<u64> {
        save.and_then(|s| s["known_tech"].as_array())
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .collect()
    }
    pub fn known_with(&self, known_ids: &std::collections::HashSet<u64>, tech: &str) -> bool {
        self.default_set.contains(tech)
            || (self.default_set.is_empty() && self.default_blueprints.iter().any(|t| t == tech))
            || self
                .tech_ids
                .get(tech)
                .is_some_and(|id| known_ids.contains(id))
    }
    /// Grouped blueprint rows. Unlock-type grouping duplicates a
    /// multi-source blueprint into each of its groups; every other
    /// grouping lists each blueprint once.
    pub fn grouped(
        &self,
        all: &[String],
        group: &str,
        known: impl Fn(&str) -> bool,
    ) -> Vec<(String, Vec<String>)> {
        let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for tech in all {
            match group {
                "unlock" => {
                    for source in self.sources(tech) {
                        groups
                            .entry(source.label().into())
                            .or_default()
                            .push(tech.clone());
                    }
                }
                "construction" => groups
                    .entry(
                        self.categories
                            .get(tech)
                            .cloned()
                            .unwrap_or_else(|| "Other".into()),
                    )
                    .or_default()
                    .push(tech.clone()),
                "availability" => groups
                    .entry(
                        if known(tech) {
                            "Unlocked"
                        } else {
                            "Not Unlocked"
                        }
                        .into(),
                    )
                    .or_default()
                    .push(tech.clone()),
                _ => groups
                    .entry("All Blueprints".into())
                    .or_default()
                    .push(tech.clone()),
            }
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        if group == "unlock" {
            let order = [
                BlueprintSource::Default,
                BlueprintSource::FragmentScan,
                BlueprintSource::ObjectScan,
                BlueprintSource::DataBox,
                BlueprintSource::Hand,
                BlueprintSource::Event,
                BlueprintSource::Compound,
                BlueprintSource::Other,
            ];
            groups.sort_by_key(|(label, _)| {
                order.iter().position(|s| s.label() == label).unwrap_or(99)
            });
        }
        groups
    }
}
pub(crate) fn load_state(root: &Path, ctx: &egui::Context) -> crate::reference_cache::State<Data> {
    CACHE
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap()
        .entry(root.to_path_buf())
        .or_default()
        .get(root, &FILES, ctx, build, validate)
}
pub fn load(root: &Path, ctx: &egui::Context) -> Arc<Data> {
    load_state(root, ctx).data
}
#[cfg(test)]
pub(crate) fn load_for_test(root: &Path) -> Arc<Data> {
    let ctx = egui::Context::default();
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(30);
    loop {
        let state = load_state(root, &ctx);
        if state.ready && !state.loading {
            return state.data;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "planning data under {} did not load after {:?}: ready={} loading={} error={:?}",
            root.display(),
            started.elapsed(),
            state.ready,
            state.loading,
            state.error
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}
impl Data {
    pub fn name<'a>(&'a self, tech: &'a str) -> &'a str {
        self.names.get(tech).map(String::as_str).unwrap_or(tech)
    }
    /// Display-only label honouring Prefer IDs; `name` stays the
    /// title used for sorting, search and identity resolution.
    pub fn display_name(&self, tech: &str) -> String {
        crate::identifiers::preferred_label(
            self.name(tech),
            Some(tech),
            self.tech_ids.get(tech).copied(),
        )
    }
    /// Imported icon for this exact TechType. A unique
    /// case-insensitive key is accepted because some imports lower-case
    /// keys, but a related item's icon is never borrowed.
    pub fn item_icon(&self, tech: &str) -> Option<&str> {
        if let Some(path) = self.item_icons.get(tech) {
            return Some(path);
        }
        let mut found = None;
        for (key, path) in &self.item_icons {
            if key.eq_ignore_ascii_case(tech) {
                if found.is_some() {
                    return None;
                }
                found = Some(path.as_str());
            }
        }
        found
    }
    /// Imported UI sprite for one reserved key, when the
    /// crafting-icons import provided it.
    pub fn ui_icon(&self, key: &str) -> Option<&str> {
        self.ui_icons.get(key).map(String::as_str)
    }
    /// Imported icon for the item with this exact imported
    /// display name, falling back to the given TechTypes in
    /// order. Used for destination exemplar icons, where the
    /// display name is the stable identity across games and a
    /// related item's icon is never borrowed.
    pub fn exemplar_icon(&self, display_name: &str, techs: &[&str]) -> Option<&str> {
        for (tech, name) in &self.names {
            if name.eq_ignore_ascii_case(display_name)
                && let Some(path) = self.item_icon(tech)
            {
                return Some(path);
            }
        }
        techs.iter().find_map(|tech| self.item_icon(tech))
    }
    /// Resolve a tech id or a legacy localized display name to the
    /// canonical tech. A label shared by several techs is ambiguous
    /// and resolves to nothing rather than guessing.
    pub fn resolve_tech(&self, name: &str) -> Option<String> {
        // A unique label wins over a same-named tech id: legacy
        // effect text was generated from the label, and a deprecated
        // tech can share its name with a current label ("Bioreactor"
        // the deprecated tech vs BaseBioReactor's label).
        let mut found: Option<&String> = None;
        for (tech, label) in &self.names {
            if label == name && self.tech_ids.contains_key(tech) {
                if found.is_some_and(|existing| existing != tech) {
                    return None;
                }
                found = Some(tech);
            }
        }
        if let Some(tech) = found {
            return Some(tech.clone());
        }
        self.tech_ids.contains_key(name).then(|| name.to_owned())
    }
    /// Whether imported planning data has a way to actually obtain
    /// this blueprint: default, scan, databox, analysis, compound,
    /// or an event that grants it (mode 1, Available). An event
    /// that only reveals it as locked (mode 0, Locked) does not
    /// count, and legacy
    /// event routes without a mode are unknown, so they do not
    /// count here either; callers with event data can check
    /// structured unlock modes separately.
    pub fn has_blueprint_unlock_route(&self, tech: &str) -> bool {
        self.default_set.contains(tech)
            || self.default_blueprints.iter().any(|t| t == tech)
            || self
                .blueprints
                .get(tech)
                .into_iter()
                .flatten()
                .any(|route| route.kind != "event" || route.mode == Some(1))
    }
    /// A blueprint row is unused when its only construction recipe is
    /// legacy, or when planning data recovered no route that actually
    /// unlocks it. A locked reveal alone is not an unlock route.
    /// With reachability evidence:
    /// when that evidence is complete, a route record alone is not
    /// enough, because cut content keeps its fragment scan record
    /// after the fragment stops being placed. The route must be
    /// reachable, matching Crafting and Encyclopedia. Incomplete
    /// evidence falls back to route presence, so missing evidence
    /// hides nothing.
    pub fn blueprint_is_unused_with(
        &self,
        tech: &str,
        evidence: &crate::reachability::Evidence,
    ) -> bool {
        self.categories
            .get(tech)
            .is_some_and(|category| category == "Legacy Recipes")
            || if evidence.is_complete() {
                !evidence.blueprint_is_reachable(tech)
            } else {
                !self.has_blueprint_unlock_route(tech)
            }
    }
    fn remap_legacy_blueprints(&mut self) {
        if self.tech_ids.is_empty() {
            return;
        }
        let legacy: Vec<String> = self
            .blueprints
            .keys()
            .filter(|tech| self.resolve_tech(tech).as_deref() != Some(tech.as_str()))
            .cloned()
            .collect();
        for label in legacy {
            let routes = self.blueprints.remove(&label).unwrap_or_default();
            if let Some(tech) = self.resolve_tech(&label) {
                let existing = self.blueprints.entry(tech).or_default();
                for route in routes {
                    let duplicate = existing.iter().any(|other| {
                        other.kind == route.kind
                            && other.id == route.id
                            && other.tech == route.tech
                            && other.name == route.name
                            && other.source == route.source
                    });
                    if !duplicate {
                        existing.push(route);
                    }
                }
            }
        }
        let mut defaults: Vec<String> = Vec::new();
        for tech in std::mem::take(&mut self.default_blueprints) {
            if let Some(resolved) = self.resolve_tech(&tech)
                && !defaults.contains(&resolved)
            {
                defaults.push(resolved);
            }
        }
        self.default_blueprints = defaults;
    }
    pub fn known(&self, save: Option<&Value>, tech: &str) -> bool {
        self.default_set.contains(tech)
            || (self.default_set.is_empty() && self.default_blueprints.iter().any(|t| t == tech))
            || self.tech_ids.get(tech).is_some_and(|id| {
                save.is_some_and(|s| {
                    s["known_tech"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|v| v.as_u64() == Some(*id)))
                })
            })
    }
    /// KnownTech unlock visibility: Available when known, Locked
    /// when a partial scanner entry (locked routes start partial
    /// at zero) or compound progress exists, otherwise Hidden.
    /// Returns the state and, for Locked, the largest partial
    /// scan progress as (done, required).
    pub fn unlock_state(
        &self,
        save: Option<&Value>,
        tech: &str,
    ) -> (&'static str, Option<(u64, u64)>) {
        if self.known(save, tech) {
            return ("Available", None);
        }
        let mut best: Option<(u64, u64)> = None;
        for route in self.blueprints.get(tech).into_iter().flatten() {
            if route.kind == "scan" {
                let required = route.count.unwrap_or(1).max(1);
                let done = self.scanned(save, &route.tech, tech).min(required);
                let partial = done > 0
                    || route.locked == Some(true)
                    || save.is_some_and(|s| {
                        s["partial_scans"].as_array().is_some_and(|rows| {
                            rows.iter().any(|row| {
                                [self.tech_ids.get(tech), self.tech_ids.get(&route.tech)]
                                    .into_iter()
                                    .flatten()
                                    .any(|id| row["tech"].as_u64() == Some(*id))
                            })
                        })
                    });
                if partial && best.is_none_or(|(_, total)| required > total) {
                    best = Some((done, required));
                }
            }
            if is_pda_listing(route) && best.is_none() {
                best = Some((0, 0));
            }
        }
        if let Some(progress) = best {
            return ("Locked", Some(progress));
        }
        for route in self.blueprints.get(tech).into_iter().flatten() {
            if route.kind == "compound"
                && route
                    .requires
                    .iter()
                    .any(|required| self.known(save, required))
            {
                return ("Locked", None);
            }
        }
        ("Hidden", None)
    }
    pub fn scanned(&self, save: Option<&Value>, tech: &str, target: &str) -> u64 {
        let ids = [self.tech_ids.get(tech), self.tech_ids.get(target)];
        save.and_then(|s| s["partial_scans"].as_array())
            .map(|v| {
                v.iter()
                    .filter(|v| {
                        ids.iter()
                            .flatten()
                            .any(|id| v["tech"].as_u64() == Some(**id))
                    })
                    .filter_map(|v| v["unlocked"].as_u64())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }
    pub fn scan_rules(&self, range: u32, speed: u32) -> Option<(f32, f32)> {
        let r = self.scanner.range?;
        let s = self.scanner.interval?;
        Some((
            (r[1] + range as f64 * r[2]).min(r[0]) as f32,
            (s[1] - speed as f64 * s[2]).max(s[0]) as f32,
        ))
    }
    pub fn base_temperature(&self, biome: &str) -> Option<f32> {
        let table = self.temperature["biomes"].as_object()?;
        let biome = biome.to_lowercase();
        table
            .iter()
            .filter(|(name, _)| biome.starts_with(&name.to_lowercase()))
            .max_by_key(|(name, _)| name.len())?
            .1
            .as_f64()
            .map(|v| v as f32)
    }
    pub fn adjusted_temperature(&self, base: f32, depth: f32, time: f32) -> f32 {
        let eval =
            |name: &str, t: f32| crate::base_planner_energy::curve(&self.temperature[name], t);
        base + eval("depth", depth).unwrap_or(0.)
            + eval("day", time).unwrap_or(0.) * eval("day_depth", depth).unwrap_or(0.)
    }
    #[cfg(test)]
    pub fn temperature(&self, biome: &str, depth: f32, time: f32) -> Option<f32> {
        Some(self.adjusted_temperature(self.base_temperature(biome)?, depth, time))
    }
}

/// Stock is opt-in, read-only and built from unique pickupable identities, not
/// vehicle aggregate inventories (which repeat their lockers' contents).
pub fn inventory(
    save: &Value,
    catalog: &crate::crafting_model::Catalog,
    player: bool,
    storage: bool,
) -> (
    BTreeMap<String, u64>,
    BTreeMap<String, BTreeMap<String, u64>>,
) {
    let mut totals = BTreeMap::new();
    let mut locations: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    if let Some(items) = save["inventory_items"].as_array() {
        for item in items {
            let scope = item["scope"].as_str().unwrap_or("");
            if !(scope == "player" && player || scope == "storage" && storage) {
                continue;
            }
            let Some(uid) = item["id"].as_str() else {
                continue;
            };
            if !seen.insert(uid) {
                continue;
            }
            let tech = item["tech"].as_str().unwrap_or("");
            let name = item["name"].as_str().unwrap_or("");
            let mut matches: Vec<_> = catalog
                .items
                .values()
                .filter(|v| {
                    !tech.is_empty() && v.tech_type == tech
                        || tech.is_empty() && v.name.eq_ignore_ascii_case(name)
                })
                .collect();
            if matches.len() > 1 {
                matches.retain(|v| !v.legacy);
            }
            if matches.len() != 1 {
                continue;
            }
            let id = matches[0].id.clone();
            let count = item["quantity"].as_u64().unwrap_or(1);
            *totals.entry(id.clone()).or_default() += count;
            *locations
                .entry(id)
                .or_default()
                .entry(item["owner"].as_str().unwrap_or("Unknown container").into())
                .or_default() += count;
        }
    }
    (totals, locations)
}

/// Fuel is consumed to meet demand, not continuously at the reactor's maximum rate.
fn fuel_required(load: f64, hours: f64, energy: f64) -> Option<f64> {
    if !load.is_finite()
        || !hours.is_finite()
        || !energy.is_finite()
        || load < 0.
        || hours < 0.
        || energy <= 0.
    {
        return None;
    }
    Some((load * hours * 3600. / energy).ceil())
}

fn resize_thermal_temperatures(temperatures: &mut Vec<f32>, count: usize) {
    temperatures.resize(count.clamp(1, 100), 75.);
    for temperature in temperatures {
        *temperature = temperature.clamp(0., 100.);
    }
}
fn thermal_totals(
    estimates: &[crate::base_planner_energy::ThermalEstimate],
    full_rate: f32,
) -> (f32, f32) {
    let total: f32 = estimates
        .iter()
        .map(|estimate| estimate.estimate.rate_per_second)
        .sum();
    let maximum = full_rate * estimates.len() as f32;
    (
        total,
        if maximum > 0. {
            (total / maximum).clamp(0., 1.)
        } else {
            0.
        },
    )
}

/// Whole units needed to meet a load target at a per-unit rate.
/// `None` when the rate is unknown or not positive and the target is
/// above zero, so the UI can say so instead of inventing a count.
fn units_needed(target: f64, per_unit: Option<f64>) -> Option<u64> {
    if !target.is_finite() || target < 0. {
        return None;
    }
    if target == 0. {
        return Some(0);
    }
    let per_unit = per_unit.filter(|rate| rate.is_finite() && *rate > 0.)?;
    Some((target / per_unit).ceil() as u64)
}
/// Mean of the smooth sunrise-to-sunset daylight profile over a full
/// game day, as a fraction of peak daylight. The profile is the sine
/// in `daylight_factor`; its integral over the lit phase is
/// `2 * (sunset - sunrise) / pi`. Sunrise and sunset are imported
/// day-cycle phases; anything outside a single lit interval within
/// the day is unknown rather than guessed.
fn solar_average_daylight(sunrise: f64, sunset: f64) -> Option<f64> {
    if !sunrise.is_finite()
        || !sunset.is_finite()
        || !(0. ..=1.).contains(&sunrise)
        || !(0. ..=1.).contains(&sunset)
        || sunset <= sunrise
    {
        return None;
    }
    Some(2. * (sunset - sunrise) / std::f64::consts::PI)
}
/// Seconds of darkness in one game day, from the imported day length
/// and sunrise/sunset phases.
fn night_seconds(day_seconds: f64, sunrise: f64, sunset: f64) -> Option<f64> {
    solar_average_daylight(sunrise, sunset)?;
    (day_seconds.is_finite() && day_seconds > 0.).then_some(day_seconds * (1. - (sunset - sunrise)))
}
/// How long an energy reserve lasts at a steady net drain, in game
/// seconds. `None` when there is no drain (the reserve is not being
/// used up) or the inputs are not usable; callers tell those apart
/// from the drain sign.
fn runtime_seconds(energy: f64, net_drain: f64) -> Option<f64> {
    (energy.is_finite() && energy >= 0. && net_drain.is_finite() && net_drain > 0.)
        .then_some(energy / net_drain)
}
/// Fuel items burned per game day at a steady net drain. Zero when
/// generation already covers the load on average.
fn fuel_items_per_day(net_drain: f64, day_seconds: f64, energy_per_item: f64) -> Option<f64> {
    if !net_drain.is_finite()
        || !day_seconds.is_finite()
        || day_seconds <= 0.
        || !energy_per_item.is_finite()
        || energy_per_item <= 0.
    {
        return None;
    }
    Some((net_drain.max(0.) * day_seconds / energy_per_item).ceil())
}
/// One deduped fuel row: canonical TechType, energy, unused flag.
#[derive(Clone, Debug, PartialEq)]
struct FuelEntry {
    tech: String,
    energy: f64,
    unused: bool,
}

/// Deduped, filtered, ranked fuel entries for a reactor kind.
/// Aliases of one item (undiscovered eggs) collapse to the
/// canonical TechType, preferring the canonical row's energy.
/// Unused fuels hide unless `show_unused`, and the selected fuel
/// then stays visible; `show_only_unused` lists exactly the
/// unused fuels, with no selected-used exception. Search matches
/// name, TechType and alias.
#[allow(clippy::too_many_arguments)]
fn fuel_entries(
    data: &Data,
    kind: &str,
    evidence: &crate::reachability::Evidence,
    show_unused: bool,
    show_only_unused: bool,
    selected: &str,
    query: &str,
    per_slot: bool,
    equipment: bool,
) -> Vec<FuelEntry> {
    let Some(fuels) = data.fuels.get(kind) else {
        return Vec::new();
    };
    let canonical = |tech: &str| {
        data.fuel_aliases
            .get(tech)
            .cloned()
            .unwrap_or_else(|| tech.to_owned())
    };
    let mut by_canonical: BTreeMap<String, FuelEntry> = BTreeMap::new();
    for (tech, energy) in fuels {
        if !energy.is_finite() || *energy <= 0. {
            continue;
        }
        let canon = canonical(tech);
        let entry = FuelEntry {
            unused: evidence.fuel_is_unused(&canon) && evidence.fuel_is_unused(tech),
            tech: canon.clone(),
            energy: *energy,
        };
        match by_canonical.get(&canon) {
            // Canonical row wins over its alias; otherwise keep first.
            Some(_) if tech != &canon => {}
            _ => {
                by_canonical.insert(canon, entry);
            }
        }
    }
    let query = query.trim().to_lowercase();
    let mut items: Vec<FuelEntry> = by_canonical
        .into_values()
        .filter(|entry| {
            if show_only_unused {
                entry.unused
            } else {
                show_unused || !entry.unused || entry.tech == selected
            }
        })
        .filter(|entry| {
            query.is_empty()
                || data.name(&entry.tech).to_lowercase().contains(&query)
                || entry.tech.to_lowercase().contains(&query)
                || data.fuel_aliases.iter().any(|(alias, canon)| {
                    canon == &entry.tech
                        && (alias.to_lowercase().contains(&query)
                            || data.name(alias).to_lowercase().contains(&query))
                })
        })
        .collect();
    let slots = |tech: &str| {
        if equipment {
            Some(1.)
        } else {
            data.fuel_item_sizes
                .get(tech)
                .filter(|size| size[0] > 0 && size[1] > 0)
                .map(|size| f64::from(size[0]) * f64::from(size[1]))
        }
    };
    items.sort_by(|a, b| {
        let key = |entry: &FuelEntry| {
            if per_slot {
                entry.energy / slots(&entry.tech).unwrap_or(1.)
            } else {
                entry.energy
            }
        };
        key(b)
            .total_cmp(&key(a))
            .then_with(|| data.name(&a.tech).cmp(data.name(&b.tech)))
            .then_with(|| a.tech.cmp(&b.tech))
    });
    items
}

/// One selectable row in the Load Planner: a count the user edits,
/// with the imported per-unit rate beside it when one is known.
fn planner_count_row(ui: &mut egui::Ui, label: &str, count: &mut u32, detail: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        ui.add(egui::DragValue::new(count).range(0..=1000));
        if !detail.is_empty() {
            ui.weak(detail);
        }
    });
}
/// Imported display name for a tech, or a plain fallback label when
/// the import carries no name for it. Labels only; never a rate.
fn planner_label(data: &Data, tech: &str, fallback: &str) -> String {
    // An unlocalized TechType imports its own raw name (the Below
    // Zero recharge platform in Subnautica); that is no name, so
    // the plain label wins over showing the raw TechType.
    match data.names.get(tech) {
        Some(name) if name != tech => data.display_name(tech),
        _ => fallback.into(),
    }
}
/// Generator display name resolved from imported names, with the
/// plain English name only when the import has no name for it.
fn generator_label(data: &Data, kind: &str) -> String {
    match kind {
        "bioreactor" => planner_label(data, "BaseBioReactor", "Bioreactor"),
        "nuclear" => planner_label(data, "BaseNuclearReactor", "Nuclear Reactor"),
        "thermal" => planner_label(data, "ThermalPlant", "Thermal Plant"),
        "solar" => planner_label(data, "SolarPanel", "Solar Panel"),
        _ => kind.into(),
    }
}

#[derive(Default)]
pub struct Tools {
    pub(crate) search: String,
    pub(crate) show_unused: bool,
    pub(crate) show_only_unused: bool,
    pub(crate) available_first: bool,
    pub(crate) group: String,
    closed_groups: BTreeSet<String>,
    blueprint_heights: crate::ui_polish::HeightCache,
    fuel_heights: crate::ui_polish::HeightCache,
    selected: String,
    /// A cross-link just selected a blueprint: open its group so
    /// the selection is visible in the list.
    reveal_selected: bool,
    fragment_rotation: BTreeMap<String, (f32, f32)>,
    fragment_meshes: BTreeMap<String, (FileStamp, Option<std::sync::Arc<FragmentMesh>>)>,
    fragment_index: Option<(
        std::path::PathBuf,
        FileStamp,
        BTreeMap<String, Vec<FragmentVariant>>,
    )>,
    icons: crate::icon_cache::Cache,
    pub(crate) fuel_kind: String,
    pub(crate) fuel: String,
    pub(crate) fuel_search: String,
    pub(crate) fuel_per_slot: bool,
    pub(crate) fuel_show_unused: bool,
    pub(crate) fuel_show_only_unused: bool,
    pub(crate) load: f64,
    pub(crate) hours: f64,
    reactors: u32,
    thermal_temperatures: Vec<f32>,
    pub(crate) solar_depth: f32,
    pub(crate) solar_time: f32,
    solar_count: u32,
    planner_init: bool,
    pub(crate) planner_target: f64,
    planner_solar: u32,
    planner_solar_depth: f32,
    planner_thermal: u32,
    planner_thermal_temperature: f32,
    planner_bioreactors: u32,
    planner_nuclear: u32,
    planner_initial_percent: f32,
    planner_filtration: u32,
    planner_scanner_active: u32,
    planner_scanner_idle: u32,
    planner_spotlights: u32,
    planner_floodlights: u32,
    planner_battery_chargers: u32,
    planner_power_cell_chargers: u32,
    planner_moonpools: u32,
    planner_recharge_platforms: u32,
    planner_vehicle_capacity: f64,
    planner_crafts_per_day: u32,
    planner_fuel_kind: String,
    planner_fuel: String,
    planner_fuel_items: u32,
    planner_renewable: bool,
}
pub enum Action {
    /// Import the named section (the absent part's own section).
    Import(&'static str),
    Map(String),
    Event(String),
    /// Open this blueprint's recipe in Crafting.
    Crafting(String),
}
/// Each tool has its own navigation entry; state is retained when switching pages.
#[derive(Clone, Copy)]
pub enum ToolPage {
    Blueprints,
    Fuel,
}
/// Opt-in Unfinished features affecting the blueprint tools.
#[derive(Clone, Copy, Default)]
pub struct ToolOptions {
    pub blueprint_fragments: bool,
    pub show_only_unused_enabled: bool,
    /// Settings → Unfinished → Progression. Event routes open
    /// Progression while it is on and Events while it is off,
    /// and the button label says which.
    pub progression_enabled: bool,
}

/// Button label for a blueprint event route, matching where
/// the app actually routes it.
fn event_open_label(progression_enabled: bool) -> &'static str {
    if progression_enabled {
        "Open in Progression"
    } else {
        "Open Events"
    }
}
/// A compact left-to-right route diagram, with geometric arrows that work with every font.
fn tool_route(ui: &mut egui::Ui, nodes: &[(String, String)], color: Color32) {
    if nodes.is_empty() {
        return;
    }
    let width = ui.available_width();
    let height = 78.;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let count = nodes.len();
    let gap = 22.;
    let cell = ((width - gap * (count - 1) as f32) / count as f32).max(10.);
    let p = ui.painter();
    for (i, (title, detail)) in nodes.iter().enumerate() {
        let r = Rect::from_min_size(
            rect.min + egui::vec2(i as f32 * (cell + gap), 5.),
            egui::vec2(cell, 66.),
        );
        p.rect_filled(
            r,
            crate::ui_polish::CARD_RADIUS,
            crate::ui_polish::CARD_FILL(),
        );
        p.rect_stroke(
            r,
            crate::ui_polish::CARD_RADIUS,
            Stroke::new(1_f32, color.gamma_multiply(0.6)),
            egui::StrokeKind::Inside,
        );
        crate::ui_polish::painted_label(
            p,
            r.center_top() + egui::vec2(0., 18.),
            egui::Align2::CENTER_CENTER,
            title,
            crate::ui_polish::diagram_font(ui, 0.89),
            color,
            (cell - 12.).max(1.),
        );
        let galley = p.layout(
            detail.clone(),
            crate::ui_polish::diagram_font(ui, 0.72),
            MUTED(),
            (cell - 12.).max(1.),
        );
        let pos = r.center_bottom() - egui::vec2(galley.size().x / 2., galley.size().y + 6.);
        p.with_clip_rect(r.shrink(4.)).galley(pos, galley, MUTED());
        if i + 1 < count {
            let start = r.right_center() + egui::vec2(3., 0.);
            p.arrow(start, egui::vec2(gap - 6., 0.), Stroke::new(1.5_f32, color));
        }
    }
}
/// Display name for a blueprint list row. Duplicate names (two
/// "Battery charger" entries) get their localised unlock source
/// in parentheses so the rows are distinguishable; unique names
/// stay plain, and so do duplicates whose source is missing or
/// has no localised name, rather than showing a raw TechType.
fn blueprint_label(data: &Data, tech: &str, duplicate: bool) -> String {
    let name = data.name(tech);
    if !duplicate {
        return name.to_owned();
    }
    let Some(source) = data
        .blueprints
        .get(tech)
        .and_then(|routes| routes.iter().find(|route| !route.tech.is_empty()))
        .map(|route| (route.tech.as_str(), data.name(&route.tech)))
        // `Data::name` falls back to the TechType itself when no
        // localised name was imported; that raw identifier is
        // not a label worth showing.
        .filter(|(source_tech, source)| !source.is_empty() && source != source_tech)
        .map(|(_, source)| source)
    else {
        return name.to_owned();
    };
    format!("{name} ({source})")
}

/// Software-rendered fragment preview mesh (ATLAS3D1 positions/normals).
pub struct FragmentMesh {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
    center: [f32; 3],
    radius: f32,
}
/// Preview rotation with the trigonometry computed once, not per
/// vertex. Points rotate about the mesh centre; normals are
/// directions and rotate without the centre translation.
struct PreviewRotation {
    sin_yaw: f32,
    cos_yaw: f32,
    sin_pitch: f32,
    cos_pitch: f32,
}
impl PreviewRotation {
    fn new(yaw: f32, pitch: f32) -> Self {
        let (sin_yaw, cos_yaw) = yaw.sin_cos();
        let (sin_pitch, cos_pitch) = pitch.sin_cos();
        Self {
            sin_yaw,
            cos_yaw,
            sin_pitch,
            cos_pitch,
        }
    }
    fn dir(&self, p: [f32; 3]) -> [f32; 3] {
        let [x, y, z] = p;
        let (x, z) = (
            x * self.cos_yaw - z * self.sin_yaw,
            x * self.sin_yaw + z * self.cos_yaw,
        );
        let (y, z) = (
            y * self.cos_pitch - z * self.sin_pitch,
            y * self.sin_pitch + z * self.cos_pitch,
        );
        [x, y, z]
    }
    fn point(&self, p: [f32; 3], center: [f32; 3]) -> [f32; 3] {
        self.dir([p[0] - center[0], p[1] - center[1], p[2] - center[2]])
    }
}
/// Stride that keeps drawn preview triangles at or under the cap.
fn preview_stride(faces: usize) -> usize {
    faces.div_ceil(6000).max(1)
}
impl FragmentMesh {
    fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 40 || &data[..8] != b"ATLAS3D1" {
            return None;
        }
        let nv = u32::from_le_bytes(data[8..12].try_into().ok()?) as u64;
        let ni = u32::from_le_bytes(data[12..16].try_into().ok()?) as u64;
        // Checked in u64 so a hostile header cannot overflow the
        // expected-length calculation on 32-bit targets.
        let expected = 40u64
            .checked_add(nv.checked_mul(24)?)?
            .checked_add(ni.checked_mul(4)?)?;
        if nv == 0 || ni == 0 || !ni.is_multiple_of(3) || data.len() as u64 != expected {
            return None;
        }
        let (nv, ni) = (nv as usize, ni as usize);
        let float =
            |offset: usize| f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap());
        let mut positions = Vec::with_capacity(nv);
        let mut normals = Vec::with_capacity(nv);
        for i in 0..nv {
            let base = 40 + i * 24;
            positions.push([float(base), float(base + 4), float(base + 8)]);
            normals.push([float(base + 12), float(base + 16), float(base + 20)]);
        }
        if positions
            .iter()
            .chain(&normals)
            .flatten()
            .any(|v| !v.is_finite())
        {
            return None;
        }
        // Unit normals, so lighting does not depend on the scale
        // the exporter happened to write; zero normals stay zero.
        for normal in &mut normals {
            let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
            if length > 0. && length.is_finite() {
                for v in normal.iter_mut() {
                    *v /= length;
                }
            } else if length != 0. {
                return None;
            }
        }
        let indices = (0..ni)
            .map(|i| {
                u32::from_le_bytes(
                    data[40 + nv * 24 + i * 4..44 + nv * 24 + i * 4]
                        .try_into()
                        .unwrap(),
                )
            })
            .collect::<Vec<_>>();
        if indices.iter().any(|i| *i as usize >= nv) {
            return None;
        }
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        for p in &positions {
            for axis in 0..3 {
                min[axis] = min[axis].min(p[axis]);
                max[axis] = max[axis].max(p[axis]);
            }
        }
        let center = std::array::from_fn(|axis| (min[axis] + max[axis]) / 2.);
        let radius = positions
            .iter()
            .map(|p| {
                (0..3)
                    .map(|axis| (p[axis] - center[axis]).powi(2))
                    .sum::<f32>()
                    .sqrt()
            })
            .fold(0.001_f32, f32::max);
        if !center.iter().all(|v| v.is_finite()) || !radius.is_finite() {
            return None;
        }
        Some(Self {
            positions,
            normals,
            indices,
            center,
            radius,
        })
    }
    fn draw(&self, painter: &egui::Painter, rect: Rect, rotation: (f32, f32)) {
        let rotation = PreviewRotation::new(rotation.0, rotation.1);
        let scale = rect.width().min(rect.height()) * 0.42 / self.radius;
        let project = |p: [f32; 3]| rect.center() + egui::vec2(p[0] * scale, -p[1] * scale);
        // Cap preview triangles; stride keeps the whole shape visible.
        let faces = self.indices.len() / 3;
        let stride = preview_stride(faces);
        let mut triangles: Vec<(f32, [Pos2; 3], f32)> = Vec::with_capacity(faces.div_ceil(stride));
        for face in (0..faces).step_by(stride) {
            let ids = &self.indices[face * 3..face * 3 + 3];
            let points: [[f32; 3]; 3] = std::array::from_fn(|corner| {
                rotation.point(self.positions[ids[corner] as usize], self.center)
            });
            let normal = rotation.dir(self.normals[ids[0] as usize]);
            let light =
                (normal[0] * 0.4 + normal[1] * 0.7 + normal[2] * 0.6).clamp(-1., 1.) * 0.5 + 0.5;
            triangles.push((
                points.iter().map(|p| p[2]).sum::<f32>(),
                points.map(project),
                light,
            ));
        }
        triangles.sort_by(|a, b| a.0.total_cmp(&b.0));
        // One mesh shape for the whole preview instead of a polygon
        // allocation per triangle per frame.
        let mut mesh = egui::Mesh::default();
        mesh.vertices.reserve(triangles.len() * 3);
        mesh.indices.reserve(triangles.len() * 3);
        for (_, points, light) in triangles {
            let shade = (70. + light * 150.) as u8;
            let color = Color32::from_rgb(shade / 2, shade, shade);
            let base = mesh.vertices.len() as u32;
            for point in points {
                mesh.colored_vertex(point, color);
            }
            mesh.indices.extend([base, base + 1, base + 2]);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
}
/// Largest fragment index/mesh file read into memory. Imported data
/// is local, but a corrupt or hostile index must not make the
/// preview read an unbounded file.
const FRAGMENT_INDEX_MAX_BYTES: u64 = 16 * 1024 * 1024;
const FRAGMENT_MESH_MAX_BYTES: u64 = 64 * 1024 * 1024;
fn read_capped(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    if std::fs::metadata(path).ok()?.len() > max_bytes {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= max_bytes).then_some(bytes)
}
/// Mesh path from the imported index, confined to the fragment
/// models folder: absolute paths and `..` components are rejected.
fn fragment_mesh_path(root: &Path, mesh: &str) -> Option<std::path::PathBuf> {
    let relative = Path::new(mesh);
    if mesh.is_empty() || !crate::common::all_components_normal(relative) {
        return None;
    }
    Some(root.join("fragment-models").join(relative))
}
/// Identity of a file on disk for cache invalidation: a reimport
/// rewrites the index and meshes, changing mtime and usually size.
type FileStamp = Option<(std::time::SystemTime, u64)>;
fn file_stamp(path: &Path) -> FileStamp {
    let metadata = std::fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

#[derive(Clone)]
struct FragmentVariant {
    key: String,
    label: String,
    mesh: Option<String>,
    reason: Option<String>,
}

/// Every fragment prefab variant in the model index, grouped by scan tech.
/// Built models and omitted variants both appear, so a variant whose mesh
/// could not be recovered is shown as "No model" rather than hidden. Older
/// indexes with one model per tech parse as a single variant.
fn fragment_variants(index: &Value) -> BTreeMap<String, Vec<FragmentVariant>> {
    let mut grouped: BTreeMap<String, Vec<FragmentVariant>> = BTreeMap::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for (field, built) in [("models", true), ("omitted", false)] {
        let Some(entries) = index[field].as_array() else {
            continue;
        };
        for entry in entries {
            let Some(tech) = entry["tech"].as_str() else {
                continue;
            };
            let prefab = entry["prefab"].as_str().unwrap_or_default();
            let class_id = entry["class_id"].as_str().unwrap_or_default();
            let identity = if prefab.is_empty() && class_id.is_empty() {
                format!(
                    "{tech}\0{}",
                    entry["variant_key"].as_str().unwrap_or_default()
                )
            } else {
                format!("{tech}\0{prefab}\0{class_id}")
            };
            if !seen.insert(identity.clone()) {
                continue;
            }
            let label = entry["variant"]
                .as_str()
                .filter(|label| !label.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    Path::new(prefab)
                        .file_stem()
                        .map(|stem| stem.to_string_lossy().into_owned())
                        .filter(|label| !label.is_empty())
                })
                .or_else(|| entry["name"].as_str().map(str::to_owned))
                .unwrap_or_else(|| tech.to_owned());
            grouped
                .entry(tech.into())
                .or_default()
                .push(FragmentVariant {
                    key: identity,
                    label,
                    mesh: built
                        .then(|| entry["mesh"].as_str().map(str::to_owned))
                        .flatten(),
                    reason: (!built)
                        .then(|| entry["reason"].as_str().map(str::to_owned))
                        .flatten(),
                });
        }
    }
    for variants in grouped.values_mut() {
        variants.sort_by(|a, b| {
            a.label
                .to_lowercase()
                .cmp(&b.label.to_lowercase())
                .then_with(|| a.key.cmp(&b.key))
        });
    }
    grouped
}

/// Whether a blueprint row is in the list at all. Show Only
/// Unused lists unused rows only; Show Unused adds them to the
/// used rows; with neither, unused rows hide except the current
/// selection, so a cross-link never lands on a hidden row.
fn blueprint_in_universe(
    data: &Data,
    evidence: &crate::reachability::Evidence,
    show_unused: bool,
    show_only_unused: bool,
    selected: &str,
    tech: &str,
) -> bool {
    if show_only_unused {
        data.blueprint_is_unused_with(tech, evidence)
    } else if show_unused {
        true
    } else {
        !data.blueprint_is_unused_with(tech, evidence) || tech == selected
    }
}
/// First group containing a blueprint, for revealing a cross-link
/// selection. Unlock grouping can list a blueprint in several
/// groups; opening the first is enough to show the selection.
fn reveal_group<'a>(groups: &'a [(String, Vec<String>)], selected: &str) -> Option<&'a str> {
    groups
        .iter()
        .find(|(_, techs)| techs.iter().any(|tech| tech == selected))
        .map(|(group, _)| group.as_str())
}
impl Tools {
    pub(crate) fn clear_show_only_unused(&mut self) {
        self.show_only_unused = false;
        self.fuel_show_only_unused = false;
    }
    /// Open a blueprint by tech (progression cross-link). The tech
    /// is validated against the imported blueprints when the list
    /// next renders, since the data may not be loaded yet here.
    pub fn select_blueprint(&mut self, tech: String) {
        self.selected = tech;
        self.search.clear();
        self.show_only_unused = false;
        self.reveal_selected = true;
    }
    /// Open one fuel in Power Generation, revealing it in the list.
    pub(crate) fn select_fuel(&mut self, kind: &str, tech: &str) {
        self.fuel_kind = kind.to_owned();
        self.fuel = tech.to_owned();
        self.fuel_search.clear();
        self.fuel_show_only_unused = false;
    }
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        save: Option<&Value>,
        base_load: f32,
        page: ToolPage,
        options: ToolOptions,
    ) -> Option<Action> {
        if !options.show_only_unused_enabled {
            self.clear_show_only_unused();
        }
        let reference = load_state(root, ctx);
        let data = reference.data;
        let mut action = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(
                ui,
                match page {
                    ToolPage::Blueprints => "Blueprints",
                    ToolPage::Fuel => "Power Generation",
                },
            );
            if let Some(error) = &reference.error {
                crate::ui_polish::collapsing_header(ui, "Data Refresh Failed")
                    .id_salt("planning-data-refresh-failed")
                    .show(ui, |ui| {
                        crate::ui_polish::error_label(ui, error);
                    });
            }
            if !reference.ready {
                crate::ui_polish::loading_row(ui, "Loading tools data…");
                return;
            }
            // Each page needs only its own part; an absent part
            // offers its own import instead of closing both pages.
            let missing = match page {
                ToolPage::Blueprints if !data.blueprint_available => {
                    Some(("Blueprints not imported.", "blueprint-rules"))
                }
                ToolPage::Fuel if !data.fuel_power_available => {
                    Some(("Fuel and Power not imported.", "fuel-power-rules"))
                }
                _ => None,
            };
            if let Some((label, section)) = missing {
                ui.weak(label);
                if ui.button("Import Data").clicked() {
                    action = Some(Action::Import(section));
                }
                return;
            }
            match page {
                ToolPage::Blueprints => {
                    self.blueprints(ui, &data, save, root, options, &mut action)
                }
                ToolPage::Fuel => self.fuel(ui, &data, root, base_load, options),
            }
        });
        action
    }
    fn blueprints(
        &mut self,
        ui: &mut egui::Ui,
        data: &Data,
        save: Option<&Value>,
        root: &Path,
        options: ToolOptions,
        action: &mut Option<Action>,
    ) {
        let known_ids = Data::known_ids(save);
        let known = |tech: &str| data.known_with(&known_ids, tech);
        // Reachability evidence is cached by file stamps, so this
        // is a stamp check per frame, not a re-read.
        let evidence = crate::reachability::Evidence::load(root);
        // Sorted blueprint list from the load-time index; only the
        // Available-first sort needs an owned copy.
        let fallback_all;
        let sorted_all;
        let all: &[String] = if self.available_first {
            sorted_all = {
                let mut all = data.all_blueprints.clone();
                if all.is_empty() {
                    all = data
                        .blueprints
                        .keys()
                        .chain(data.default_blueprints.iter())
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .cloned()
                        .collect();
                    all.sort_by_cached_key(|t| data.name(t).to_lowercase());
                }
                // Stable: available blueprints first, A-Z within each group.
                all.sort_by_key(|t| !known(t));
                all
            };
            &sorted_all
        } else if !data.all_blueprints.is_empty() {
            &data.all_blueprints
        } else {
            fallback_all = {
                let mut all: Vec<String> = data
                    .blueprints
                    .keys()
                    .chain(data.default_blueprints.iter())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .cloned()
                    .collect();
                all.sort_by_cached_key(|t| data.name(t).to_lowercase());
                all
            };
            &fallback_all
        };
        if self.group.is_empty() {
            self.group = "unlock".into();
        }
        // A cross-link (or a reimport) can leave a selection that
        // is not an imported blueprint; clear it rather than
        // showing a detail pane for a tech that does not exist.
        if !self.selected.is_empty() && !all.contains(&self.selected) {
            self.selected.clear();
            self.reveal_selected = false;
        }
        if self.show_only_unused
            && !self.selected.is_empty()
            && !data.blueprint_is_unused_with(&self.selected, &evidence)
        {
            self.selected.clear();
            self.reveal_selected = false;
        }
        // Unused blueprints (legacy-only or no recovered unlock
        // route) are hidden by default. Show Unused adds them,
        // the debug Show Only Unused filter shows only them, and
        // a cross-link selection stays visible with neither on,
        // so Open Blueprint from Progression never lands on a
        // hidden row. The counts below follow this universe, so
        // Available includes known unused rows while they show.
        let universe: Vec<&String> = all
            .iter()
            .filter(|tech| {
                blueprint_in_universe(
                    data,
                    &evidence,
                    self.show_unused,
                    self.show_only_unused,
                    &self.selected,
                    tech,
                )
            })
            .collect();
        let unlocked = universe.iter().filter(|t| known(t)).count();
        ui.horizontal_wrapped(|ui| {
            crate::ui_polish::metric_card(ui, "Blueprints", &universe.len().to_string(), ACCENT());
            // Available is not done: accent, not green.
            crate::ui_polish::metric_card(ui, "Unlocked", &unlocked.to_string(), ACCENT());
            if save.is_none() {
                ui.weak("Load a save for your unlock progress");
            }
        });
        ui.add_space(crate::ui_polish::SPACE_MD);
        let labels: Vec<String> = all.iter().map(|tech| data.blueprint_label(tech)).collect();
        let auto_fit = crate::ui_polish::COLLAPSING_INDENT
            + crate::ui_polish::longest_text_width(ui, labels.iter().map(String::as_str))
            + crate::ui_polish::text_width(ui, "Unlocked")
            + ui.spacing().item_spacing.x
            + crate::ui_polish::value_box_width(ui, "Unused")
            + ui.spacing().item_spacing.x
            + ui.spacing().button_padding.x * 2.0
            + crate::ui_polish::SPACE_LG
            + crate::ui_polish::SCROLLBAR_INSET;
        crate::ui_polish::resizable_split_panel(ui, "tools-blueprints", auto_fit, |ui, side| {
            match side {
                crate::ui_polish::SplitSide::Left => {
                    crate::ui_polish::search_field(ui, &mut self.search, "Search blueprints…");
                    ui.add_space(crate::ui_polish::SPACE_XS);
                    crate::ui_polish::button_group(ui, |ui| {
                        crate::ui_polish::field_label(ui, "Group");
                        for (key, label) in [
                            ("unlock", "Unlock Type"),
                            ("construction", "Construction"),
                            ("availability", "Availability"),
                            ("none", "None"),
                        ] {
                            ui.selectable_value(&mut self.group, key.into(), label);
                        }
                    });
                    ui.checkbox(&mut self.available_first, "Unlocked First");
                    if ui.checkbox(&mut self.show_unused, "Show Unused").changed()
                        && !self.show_unused
                    {
                        self.show_only_unused = false;
                    }
                    if options.show_only_unused_enabled
                        && ui
                            .checkbox(&mut self.show_only_unused, "Show Only Unused")
                            .hover_text_once(
                                "Show legacy blueprints and blueprints with no recovered unlock route only.",
                            )
                            .changed()
                        && self.show_only_unused
                    {
                        self.show_unused = true;
                    }
                    crate::ui_polish::classification_reimport_badge(ui, &evidence);
                    let query = crate::ui_polish::normalised_query(&self.search);
                    let filtered: Vec<String> = all
                        .iter()
                        .filter(|tech| {
                            data.blueprint_matches(tech, &query)
                                && blueprint_in_universe(
                                    data,
                                    &evidence,
                                    self.show_unused,
                                    self.show_only_unused,
                                    &self.selected,
                                    tech,
                                )
                        })
                        .cloned()
                        .collect();
                    let universe_len = all
                        .iter()
                        .filter(|tech| {
                            blueprint_in_universe(
                                data,
                                &evidence,
                                self.show_unused,
                                self.show_only_unused,
                                &self.selected,
                                tech,
                            )
                        })
                        .count();
                    ui.weak(format!("{} of {} Blueprints", filtered.len(), universe_len));
                    if filtered.is_empty() {
                        ui.weak(if self.show_only_unused {
                            "No unused blueprints match."
                        } else if self.show_unused {
                            "No matching blueprints."
                        } else {
                            "No matching blueprints. Unused blueprints are hidden."
                        });
                    }
                    let groups = data.grouped(&filtered, &self.group, |t| known(t));
                    if self.reveal_selected {
                        self.reveal_selected = false;
                        if let Some(group) = reveal_group(&groups, &self.selected) {
                            let key = format!("{}|{group}", self.group);
                            self.closed_groups.remove(&key);
                        }
                    }
                    if self.group != "none" {
                        let mut expand_all = None;
                        crate::ui_polish::expand_collapse_all_enabled(
                            ui,
                            &mut expand_all,
                            query.is_empty(),
                        );
                        if let Some(open) = expand_all {
                            for (group, _) in &groups {
                                let key = format!("{}|{group}", self.group);
                                if open {
                                    self.closed_groups.remove(&key);
                                } else {
                                    self.closed_groups.insert(key);
                                }
                            }
                        }
                    }
                    let searching = !query.is_empty();
                    enum Row {
                        Header(String, usize, bool),
                        Tech(String, String, bool),
                    }
                    let grouped = self.group != "none";
                    let mut flat: Vec<Row> = Vec::new();
                    for (group, techs) in &groups {
                        let key = format!("{}|{group}", self.group);
                        let open = searching || !self.closed_groups.contains(&key);
                        if grouped {
                            flat.push(Row::Header(group.clone(), techs.len(), open));
                        }
                        // Closed groups keep rows for shrink animation;
                        // ungrouped rows are always open.
                        flat.extend(
                            techs
                                .iter()
                                .cloned()
                                .map(|tech| Row::Tech(tech, group.clone(), open || !grouped)),
                        );
                    }
                    let content_width =
                        (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
                    let row_width = if grouped {
                        (content_width - crate::ui_polish::COLLAPSING_INDENT).max(24.0)
                    } else {
                        content_width
                    };
                    let identity: Vec<(u8, String, String, bool, bool)> = flat
                        .iter()
                        .map(|row| match row {
                            Row::Header(group, count, open) => {
                                (0, group.clone(), count.to_string(), *open, grouped)
                            }
                            Row::Tech(tech, ..) => (
                                1,
                                tech.clone(),
                                data.blueprint_label(tech),
                                known(tech),
                                data.blueprint_is_unused_with(tech, &evidence),
                            ),
                        })
                        .collect();
                    let heights = self.blueprint_heights.get(ui, content_width, identity, || {
                        flat.iter()
                            .map(|row| match row {
                                Row::Header(group, count, _) => {
                                    crate::ui_polish::group_header_height(
                                        ui,
                                        group,
                                        *count,
                                        content_width,
                                    )
                                }
                                Row::Tech(tech, ..) => {
                                    let display = data.blueprint_label(tech);
                                    crate::ui_polish::selectable_icon_row_height(
                                        ui,
                                        &display,
                                        row_width,
                                        0,
                                        0.,
                                        known(tech).then_some("Unlocked"),
                                        data.blueprint_is_unused_with(tech, &evidence)
                                            .then_some("Unused"),
                                    )
                                }
                            })
                            .collect()
                    });
                    let spacing_y = ui.spacing().item_spacing.y;
                    let heights: Vec<f32> = flat
                        .iter()
                        .zip(heights.iter())
                        .map(|(row, base)| match row {
                            Row::Tech(_, group, open) if grouped => {
                                crate::ui_polish::animated_group_row_height(
                                    *base,
                                    crate::ui_polish::group_openness(
                                        ui,
                                        ("blueprint-group", &self.group, group),
                                        *open,
                                    ),
                                    spacing_y,
                                )
                            }
                            _ => *base,
                        })
                        .collect();
                    crate::ui_polish::bounded_variable_virtual_list_scroll(
                        ui,
                        "blueprint-catalog",
                        &heights,
                        |ui, range| {
                            for row_index in range {
                                crate::ui_polish::exact_height_row(
                                    ui,
                                    ("blueprint-row", row_index),
                                    heights[row_index],
                                    |ui| match &flat[row_index] {
                                        Row::Header(group, count, open) => {
                                            if crate::ui_polish::group_header_row(
                                                ui,
                                                ("blueprint-group", &self.group, group),
                                                group,
                                                *count,
                                                *open,
                                            ) && !searching
                                            {
                                                let key = format!("{}|{group}", self.group);
                                                if *open {
                                                    self.closed_groups.insert(key);
                                                } else {
                                                    self.closed_groups.remove(&key);
                                                }
                                            }
                                        }
                                        Row::Tech(tech, ..) => {
                                            let known = known(tech);
                                            let display = data.blueprint_label(tech);
                                            let label = RichText::new(&display).color(if known {
                                                crate::ui_polish::ACCENT_TEXT()
                                            } else {
                                                ui.visuals().text_color()
                                            });
                                            let unused =
                                                data.blueprint_is_unused_with(tech, &evidence);
                                            let mut clicked = false;
                                            ui.horizontal_top(|ui| {
                                                if grouped {
                                                    ui.add_space(
                                                        crate::ui_polish::COLLAPSING_INDENT,
                                                    );
                                                }
                                                clicked = if unused {
                                                    crate::ui_polish::selectable_icon_row_tagged(
                                                        ui,
                                                        self.selected == *tech,
                                                        label,
                                                        &display,
                                                        ui.available_width(),
                                                        &[],
                                                        0.,
                                                        known.then_some(("Unlocked", ACCENT())),
                                                        Some("Unused"),
                                                    )
                                                    .clicked()
                                                } else {
                                                    crate::ui_polish::selectable_icon_row(
                                                        ui,
                                                        self.selected == *tech,
                                                        label,
                                                        &display,
                                                        ui.available_width(),
                                                        &[],
                                                        0.,
                                                        if known {
                                                            Some(("Unlocked", ACCENT()))
                                                        } else {
                                                            None
                                                        },
                                                    )
                                                    .clicked()
                                                };
                                            });
                                            if clicked {
                                                self.selected = tech.clone();
                                            }
                                        }
                                    },
                                );
                            }
                        },
                    );
                }
                crate::ui_polish::SplitSide::Right => {
                    if self.selected.is_empty() {
                        crate::ui_polish::empty_detail_state(ui, "Select a blueprint.");
                        return;
                    }
                    let known = known(&self.selected);
                    let routes = data.blueprints.get(&self.selected);
                    crate::ui_polish::heading(ui, data.blueprint_label(&self.selected));
                    if data.blueprint_is_unused_with(&self.selected, &evidence) {
                        crate::ui_polish::classification_badge(ui, "Unused");
                    }
                    let source_labels = data.source_labels(&self.selected);
                    if !source_labels.is_empty() {
                        ui.weak(source_labels.join(" \u{2013} "));
                    }
                    ui.colored_label(
                        if known {
                            crate::ui_polish::ACCENT_TEXT()
                        } else {
                            GOLD()
                        },
                        if known { "Unlocked" } else { "Unlock Plan" },
                    );
                    if !known {
                        let (state, progress) = data.unlock_state(save, &self.selected);
                        crate::ui_polish::badge(
                            ui,
                            match progress {
                                Some((done, required)) if required > 0 => {
                                    format!("{state} \u{2013} {done} of {required} Scans")
                                }
                                _ => state.to_owned(),
                            }
                            .as_str(),
                            GOLD(),
                        );
                    }
                    if data.categories.contains_key(&self.selected)
                        && ui
                            .small_button("Open in Crafting")
                            .hover_text_once(
                                "Show this recipe in Crafting, without changing your plan",
                            )
                            .clicked()
                    {
                        *action = Some(Action::Crafting(self.selected.clone()));
                    }
                    ui.add_space(crate::ui_polish::SPACE_SM);
                    {
                        let routes: &[BlueprintRoute] =
                            routes.map(Vec::as_slice).unwrap_or_default();
                        let unlock_routes: Vec<&BlueprintRoute> =
                            routes.iter().filter(|r| !is_pda_listing(r)).collect();
                        let location_counts: BTreeMap<String, usize> = routes
                            .iter()
                            .filter(|r| r.kind == "location")
                            .fold(BTreeMap::new(), |mut map, r| {
                                *map.entry(r.name.clone().unwrap_or_default()).or_default() += 1;
                                map
                            });
                        let mut shown_summaries = BTreeSet::new();
                        for route in &unlock_routes {
                            if route.kind == "scan" {
                                let source = route.tech.as_str();
                                let required = route.count.unwrap_or(1).max(1);
                                let done = if known {
                                    required
                                } else {
                                    data.scanned(save, source, &self.selected).min(required)
                                };
                                ui.label(format!("Scan {}", data.display_name(source)));
                                crate::ui_polish::bar_row(
                                    ui,
                                    None,
                                    Some(done as f32 / required as f32),
                                    &format!("{done} of {required} Scans"),
                                    crate::ui_polish::standard_bar_height(ui),
                                );
                                ui.add_space(crate::ui_polish::SPACE_SM);
                            } else {
                                let location_count = location_counts
                                    .get(route.name.as_deref().unwrap_or_default())
                                    .copied()
                                    .unwrap_or(1);
                                if let Some(summary) = blueprint_method_summary(
                                    data,
                                    save,
                                    known,
                                    route,
                                    location_count,
                                ) && shown_summaries.insert(summary.clone())
                                {
                                    ui.label(summary);
                                    ui.add_space(crate::ui_polish::SPACE_XS);
                                }
                            }
                        }
                        if unlock_routes.is_empty() {
                            if data
                                .sources(&self.selected)
                                .contains(&BlueprintSource::Default)
                            {
                                ui.label(format!(
                                    "Default \u{2013} {}",
                                    if known {
                                        "Unlocked"
                                    } else if save.is_none() {
                                        "Save Not Loaded"
                                    } else {
                                        "Not Unlocked"
                                    }
                                ));
                                ui.add_space(crate::ui_polish::SPACE_XS);
                            } else {
                                for route in routes.iter().filter(|r| is_pda_listing(r)) {
                                    if let Some(summary) =
                                        blueprint_method_summary(data, save, known, route, 1)
                                        && shown_summaries.insert(summary.clone())
                                    {
                                        ui.label(summary);
                                        ui.add_space(crate::ui_polish::SPACE_XS);
                                    }
                                }
                            }
                        }
                    }
                    crate::ui_polish::central_scroll(ui, "blueprint-routes", |ui| {
                        if options.blueprint_fragments {
                            self.fragment_list(ui, data, root, action);
                        }
                        blueprint_ui(
                            ui,
                            data,
                            save,
                            &self.selected,
                            &mut BTreeSet::new(),
                            options,
                            action,
                        );
                    });
                }
            }
        });
    }
    fn fragment_list(
        &mut self,
        ui: &mut egui::Ui,
        data: &Data,
        root: &Path,
        action: &mut Option<Action>,
    ) {
        let Some(routes) = data.blueprints.get(&self.selected) else {
            return;
        };
        let scans: Vec<_> = routes
            .iter()
            .filter(|r| r.kind == "scan")
            .map(|r| (r.tech.clone(), r.count, r.seconds))
            .collect();
        if scans.is_empty() {
            return;
        }
        ui.add_space(crate::ui_polish::SPACE_SM);
        ui.horizontal(|ui| {
            ui.strong("Fragment Models");
        });
        ui.separator();
        // Reload the fragment model index when the data root or the
        // index file changes, so a reimport in the same session is
        // picked up instead of serving the stale index and meshes.
        let index_path = root.join("fragment-models/index.json");
        let stamp = file_stamp(&index_path);
        if self
            .fragment_index
            .as_ref()
            .is_none_or(|(cached, cached_stamp, _)| cached != root || *cached_stamp != stamp)
        {
            let index = if crate::import_failures::failed_for_data(root, "fragment-models") {
                None
            } else {
                read_capped(&index_path, FRAGMENT_INDEX_MAX_BYTES)
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            };
            let map = index.as_ref().map(fragment_variants).unwrap_or_default();
            self.fragment_index = Some((root.to_path_buf(), stamp, map));
            self.fragment_meshes.clear();
        }
        let index_empty = self
            .fragment_index
            .as_ref()
            .is_none_or(|(_, _, map)| map.is_empty());
        if index_empty {
            ui.weak("Import Fragment Models to see 3D previews.");
        }
        for (tech, count, seconds) in scans {
            ui.add_space(crate::ui_polish::SPACE_XS);
            ui.horizontal_wrapped(|ui| {
                ui.label(data.display_name(&tech));
                ui.weak(format!(
                    "{} Scans, {}",
                    count.unwrap_or(1),
                    scan_time_label(seconds)
                ));
                if ui.small_button("Find on Map").clicked() {
                    *action = Some(Action::Map(tech.clone()));
                }
            });
            let variants = self
                .fragment_index
                .as_ref()
                .and_then(|(_, _, map)| map.get(&tech).cloned())
                .unwrap_or_default();
            if variants.is_empty() {
                if !index_empty {
                    ui.weak(
                        "No fragment variants in the imported models. Reimport Fragment Models.",
                    );
                }
                continue;
            }
            ui.horizontal_wrapped(|ui| {
                for variant in &variants {
                    ui.vertical(|ui| {
                        ui.set_width(120.);
                        self.fragment_preview(ui, root, variant);
                        ui.add_sized(
                            [120., crate::ui_polish::scaled_height(ui, 30.)],
                            egui::Label::new(&variant.label).wrap(),
                        )
                        .hover_text_once(match &variant.reason {
                            Some(reason) => format!("{}\n{reason}", variant.label),
                            None => variant.label.clone(),
                        });
                    });
                }
            });
        }
        ui.add_space(crate::ui_polish::SPACE_SM);
    }
    fn fragment_preview(&mut self, ui: &mut egui::Ui, root: &Path, variant: &FragmentVariant) {
        // Reload when the mesh file changes on disk, including a
        // mesh that was missing or unreadable last time.
        let path = variant
            .mesh
            .as_ref()
            .and_then(|mesh| fragment_mesh_path(root, mesh));
        let stamp = path.as_deref().and_then(file_stamp);
        let stale = self
            .fragment_meshes
            .get(&variant.key)
            .is_none_or(|(cached_stamp, _)| *cached_stamp != stamp);
        if stale {
            let mesh = path
                .as_deref()
                .and_then(|path| read_capped(path, FRAGMENT_MESH_MAX_BYTES))
                .and_then(|bytes| FragmentMesh::parse(&bytes))
                .map(std::sync::Arc::new);
            self.fragment_meshes
                .insert(variant.key.clone(), (stamp, mesh));
        }
        let mesh = self
            .fragment_meshes
            .get(&variant.key)
            .and_then(|(_, mesh)| mesh.clone());
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(120., 90.), egui::Sense::click_and_drag());
        let rotation = self
            .fragment_rotation
            .entry(variant.key.clone())
            .or_insert((0.6, 0.4));
        if response.dragged() {
            let delta = response.drag_delta();
            rotation.0 += delta.x * 0.02;
            rotation.1 = (rotation.1 + delta.y * 0.02).clamp(-1.4, 1.4);
        }
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4., crate::ui_polish::CARD_FILL());
        match &mesh {
            Some(mesh) => mesh.draw(&painter, rect, *rotation),
            None => {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "No model",
                    crate::ui_polish::diagram_font(ui, 0.72),
                    MUTED(),
                );
            }
        }
        response.hover_text_once(match &variant.reason {
            Some(reason) => format!("{}\n{reason}", variant.label),
            None => "Drag to rotate".into(),
        });
    }
    fn fuel(
        &mut self,
        ui: &mut egui::Ui,
        data: &Data,
        root: &Path,
        base_load: f32,
        options: ToolOptions,
    ) {
        if self.fuel_kind.is_empty() {
            self.fuel_kind = "bioreactor".into();
            self.hours = 1.;
            self.reactors = 1;
            self.load = 1.;
            self.thermal_temperatures = vec![75.];
            self.solar_depth = 0.;
            self.solar_time = 12.;
            self.solar_count = 1;
            self.fuel_per_slot = true;
        }
        crate::ui_polish::button_group(ui, |ui| {
            for (kind, label) in [
                ("bioreactor", generator_label(data, "bioreactor")),
                ("nuclear", generator_label(data, "nuclear")),
                ("thermal", generator_label(data, "thermal")),
                ("solar", generator_label(data, "solar")),
                ("planner", "Load Planner".into()),
            ] {
                if ui
                    .selectable_value(&mut self.fuel_kind, kind.into(), label.as_str())
                    .changed()
                {
                    self.fuel.clear()
                }
            }
        });
        ui.add_space(crate::ui_polish::SPACE_SM);
        match self.fuel_kind.as_str() {
            "thermal" => {
                self.thermal(ui, data);
                return;
            }
            "solar" => {
                self.solar(ui, data);
                return;
            }
            "planner" => {
                self.load_planner(ui, data, root, base_load, options);
                return;
            }
            _ => {}
        }
        let fuels = data.fuels.get(&self.fuel_kind);
        let evidence = crate::reachability::Evidence::load(root);
        let equipment = data.generator_rules["energy"][&self.fuel_kind]["equipment_slots"]
            .as_f64()
            .is_some_and(|slots| slots >= 1.);
        let slots = |tech: &str| {
            if equipment {
                Some(1.)
            } else {
                data.fuel_item_sizes
                    .get(tech)
                    .filter(|size| size[0] > 0 && size[1] > 0)
                    .map(|size| f64::from(size[0]) * f64::from(size[1]))
            }
        };
        let per_slot_possible = fuels.is_some_and(|fuels| {
            !fuels.is_empty()
                && fuels.keys().all(|tech| {
                    let canon = data
                        .fuel_aliases
                        .get(tech)
                        .map_or(tech.as_str(), String::as_str);
                    slots(canon).is_some() || slots(tech).is_some()
                })
        });
        let per_slot = self.fuel_per_slot && per_slot_possible;
        let items = fuel_entries(
            data,
            &self.fuel_kind,
            &evidence,
            self.fuel_show_unused,
            self.fuel_show_only_unused,
            &self.fuel,
            &self.fuel_search,
            per_slot,
            equipment,
        );
        let auto_fit = {
            let icon_size = crate::ui_polish::ICON_SLOT * crate::ui_polish::list_entry_scale();
            let longest_row = fuels
                .map(|fuels| {
                    fuels
                        .iter()
                        .map(|(tech, energy)| {
                            crate::ui_polish::text_width(ui, &data.display_name(tech))
                                + ui.spacing().item_spacing.x
                                + crate::ui_polish::text_width(ui, &format!("{energy:.0}"))
                        })
                        .fold(0.0_f32, f32::max)
                })
                .unwrap_or(0.0);
            icon_size
                + ui.spacing().item_spacing.x
                + longest_row
                + ui.spacing().button_padding.x * 2.0
                + crate::ui_polish::SPACE_LG
                + crate::ui_polish::SCROLLBAR_INSET
        };
        crate::ui_polish::resizable_split_panel(
            ui,
            "tools-fuel",
            auto_fit,
            |ui, side| match side {
                crate::ui_polish::SplitSide::Left => {
                    crate::ui_polish::search_field(ui, &mut self.fuel_search, "Search fuel…");
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_polish::button_group(ui, |ui| {
                            ui.selectable_value(&mut self.fuel_per_slot, true, "Per Slot");
                            ui.selectable_value(&mut self.fuel_per_slot, false, "Per Item");
                        });
                        if ui
                            .checkbox(&mut self.fuel_show_unused, "Show Unused")
                            .changed()
                            && !self.fuel_show_unused
                        {
                            self.fuel_show_only_unused = false;
                        }
                        if options.show_only_unused_enabled
                            && ui
                                .checkbox(&mut self.fuel_show_only_unused, "Show Only Unused")
                                .hover_text_once("Show unused fuels only.")
                                .changed()
                            && self.fuel_show_only_unused
                        {
                            self.fuel_show_unused = true;
                        }
                    });
                    if self.fuel_per_slot && !per_slot_possible {
                        ui.weak("Per Item, Sizes Unknown");
                    }
                    if items.is_empty() {
                        ui.weak("No fuel matches.");
                    }
                    let icon_size =
                        crate::ui_polish::ICON_SLOT * crate::ui_polish::list_entry_scale();
                    let rights: Vec<String> = items
                        .iter()
                        .map(|entry| {
                            if per_slot {
                                format!("{:.0}", entry.energy / slots(&entry.tech).unwrap_or(1.))
                            } else {
                                format!("{:.0}", entry.energy)
                            }
                        })
                        .collect();
                    let content_width =
                        (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
                    let identity: Vec<(String, String, String, bool)> = items
                        .iter()
                        .zip(&rights)
                        .map(|(entry, right)| {
                            (
                                entry.tech.clone(),
                                data.display_name(&entry.tech),
                                right.clone(),
                                entry.unused,
                            )
                        })
                        .collect();
                    let heights = self.fuel_heights.get(ui, content_width, identity, || {
                        items
                            .iter()
                            .zip(&rights)
                            .map(|(entry, right)| {
                                crate::ui_polish::selectable_icon_row_height(
                                    ui,
                                    &data.display_name(&entry.tech),
                                    content_width,
                                    1,
                                    icon_size,
                                    Some(right),
                                    entry.unused.then_some("Unused"),
                                )
                            })
                            .collect()
                    });
                    crate::ui_polish::bounded_variable_virtual_list_scroll(
                        ui,
                        "fuel-catalog",
                        &heights,
                        |ui, range| {
                            for row_index in range {
                                let entry = &items[row_index];
                                let tech = &entry.tech;
                                let icon_path = data.item_icon(tech);
                                let texture = icon_path.and_then(|path| {
                                    self.icons.get(ui.ctx(), root, path, data.icons_revision)
                                });
                                let hover = if icon_path.is_none() {
                                    format!("{}\nNo imported icon", data.display_name(tech))
                                } else {
                                    data.display_name(tech)
                                };
                                let right = &rights[row_index];
                                crate::ui_polish::exact_height_row(
                                    ui,
                                    ("fuel-row", row_index),
                                    heights[row_index],
                                    |ui| {
                                        let clicked = if entry.unused {
                                            crate::ui_polish::selectable_icon_row_tagged(
                                                ui,
                                                self.fuel == *tech,
                                                RichText::new(data.display_name(tech)),
                                                &hover,
                                                ui.available_width(),
                                                &[texture],
                                                icon_size,
                                                Some((right, GOLD())),
                                                Some("Unused"),
                                            )
                                            .clicked()
                                        } else {
                                            crate::ui_polish::selectable_icon_row(
                                                ui,
                                                self.fuel == *tech,
                                                RichText::new(data.display_name(tech)),
                                                &hover,
                                                ui.available_width(),
                                                &[texture],
                                                icon_size,
                                                Some((right, GOLD())),
                                            )
                                            .clicked()
                                        };
                                        if clicked {
                                            self.fuel = tech.clone();
                                        }
                                    },
                                );
                            }
                        },
                    );
                }
                crate::ui_polish::SplitSide::Right => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Power Use");
                        ui.add(
                            egui::DragValue::new(&mut self.load)
                                .range(0.0..=100000.)
                                .speed(0.05),
                        );
                        if ui.button("Use Base Plan").clicked() {
                            self.load = base_load as f64;
                        }
                        ui.label("Hours");
                        ui.add(
                            egui::DragValue::new(&mut self.hours)
                                .range(0.01..=10000.)
                                .speed(0.1),
                        );
                        ui.label("Reactors");
                        ui.add(egui::DragValue::new(&mut self.reactors).range(1..=10000));
                    });
                    ui.add_space(crate::ui_polish::SPACE_MD);
                    let Some(energy) = fuels.and_then(|f| f.get(&self.fuel)).filter(|v| **v > 0.)
                    else {
                        crate::ui_polish::empty_detail_state(ui, "Select a fuel.");
                        return;
                    };
                    crate::ui_polish::heading(ui, data.display_name(&self.fuel));
                    let required = self.load * self.hours * 3600.;
                    let items = fuel_required(self.load, self.hours, *energy).unwrap_or(0.);
                    let supply = items * energy;
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_polish::metric_card(
                            ui,
                            "Fuel Needed",
                            &crate::format::plural(items.round() as i128, "item", "items"),
                            ACCENT(),
                        );
                        crate::ui_polish::metric_card(
                            ui,
                            "Energy Required",
                            &crate::format::power(required),
                            GOLD(),
                        );
                        crate::ui_polish::metric_card(
                            ui,
                            "Energy Remaining",
                            &crate::format::power((supply - required).max(0.)),
                            GREEN(),
                        );
                    });
                    ui.add_space(crate::ui_polish::SPACE_MD);
                    tool_route(
                        ui,
                        &[
                            (
                                "Fuel".into(),
                                crate::format::plural(items.round() as i128, "item", "items"),
                            ),
                            ("Reactors".into(), self.reactors.to_string()),
                            ("Base".into(), crate::format::power_rate(self.load)),
                        ],
                        ACCENT(),
                    );
                    ui.add_space(crate::ui_polish::SPACE_SM);
                    crate::ui_polish::stat_grid(ui, "fuel-statistics", |ui| {
                        for (name, value) in [
                            ("Energy per Item", crate::format::power(*energy)),
                            (
                                "Duration",
                                crate::format::duration_seconds(self.hours * 3600.),
                            ),
                            (
                                "One Item Lasts",
                                if self.load > 0. {
                                    crate::format::duration_seconds(energy / self.load)
                                } else {
                                    "No Power Use".into()
                                },
                            ),
                        ] {
                            ui.weak(name);
                            ui.label(value);
                            ui.end_row();
                        }
                    });
                    if let Some(Some(rate)) = data.reactor_rates.get(&self.fuel_kind) {
                        let max = rate * self.reactors as f64;
                        ui.add_space(crate::ui_polish::SPACE_MD);
                        ui.colored_label(
                            if self.load > max { RED() } else { GREEN() },
                            format!("Generation Capacity: {}", crate::format::power_rate(max)),
                        );
                        crate::ui_polish::bar_row_fill(
                            ui,
                            None,
                            Some(if max > 0. {
                                (self.load / max).clamp(0., 1.) as f32
                            } else {
                                1.
                            }),
                            &format!(
                                "{:.0}% Load",
                                if max > 0. { self.load / max * 100. } else { 0. }
                            ),
                            crate::ui_polish::standard_bar_height(ui),
                            Some(if self.load > max { RED() } else { GREEN() }),
                        );
                        if self.load > max {
                            ui.colored_label(RED(), "Add reactors or reduce power use");
                        }
                    }
                    ui.add_space(crate::ui_polish::SPACE_SM);
                }
            },
        );
    }

    fn thermal(&mut self, ui: &mut egui::Ui, data: &Data) {
        let initial_count = self.thermal_temperatures.len().max(1);
        resize_thermal_temperatures(&mut self.thermal_temperatures, initial_count);
        let Some(reference) =
            crate::base_planner_energy::thermal_estimate(&data.generator_rules, 75.)
        else {
            crate::ui_polish::empty_state(
                ui,
                format!("{} – Failed Import", generator_label(data, "thermal")),
            );
            return;
        };
        let mut count = self.thermal_temperatures.len();
        crate::ui_polish::slider(
            ui,
            egui::Slider::new(&mut count, 1..=100).text("Plants"),
            "Plants",
            "100",
        );
        resize_thermal_temperatures(&mut self.thermal_temperatures, count);
        ui.add_space(crate::ui_polish::SPACE_XS);
        let mut estimates = Vec::with_capacity(self.thermal_temperatures.len());
        let scroll_height = (ui.available_height() * 0.45).clamp(120., 420.);
        crate::ui_polish::vertical_scroll_area()
            .id_salt("thermal-plant-temperatures")
            .max_height(scroll_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, temperature) in self.thermal_temperatures.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.horizontal(|ui| {
                            let output_width = 190.;
                            let slider_width = (ui.available_width() - output_width).max(220.);
                            ui.allocate_ui_with_layout(
                                egui::vec2(slider_width, ui.spacing().interact_size.y),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    crate::ui_polish::slider(
                                        ui,
                                        egui::Slider::new(temperature, 0.0..=100.0)
                                            .step_by(1.)
                                            .text(format!("Plant {}", index + 1))
                                            .suffix(" °C"),
                                        &format!("Plant {}", index + 1),
                                        "100 °C",
                                    );
                                },
                            );
                            let estimate = crate::base_planner_energy::thermal_estimate(
                                &data.generator_rules,
                                *temperature,
                            )
                            .expect("thermal rules checked above");
                            ui.label(format!(
                                "{}, {:.0}% Efficiency",
                                crate::format::power_rate(estimate.estimate.rate_per_second),
                                estimate.estimate.factor * 100.
                            ));
                            estimates.push(estimate);
                        });
                    });
                }
            });
        let full_rate = crate::base_planner_energy::thermal_estimate(
            &data.generator_rules,
            reference.max_temperature,
        )
        .map(|estimate| estimate.estimate.rate_per_second)
        .unwrap_or(0.);
        let (total, average_efficiency) = thermal_totals(&estimates, full_rate);
        ui.add_space(crate::ui_polish::SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            crate::ui_polish::metric_card(
                ui,
                "Total Power",
                &crate::format::power_rate(total),
                GREEN(),
            );
            crate::ui_polish::metric_card(
                ui,
                "Average Efficiency",
                &format!("{:.0}%", average_efficiency * 100.),
                GOLD(),
            );
        });
        ui.add_space(crate::ui_polish::SPACE_SM);
        crate::ui_polish::stat_grid(ui, "thermal-statistics", |ui| {
            for (name, value) in [
                ("Power per Minute", format!("{:.1} power/min", total * 60.)),
                (
                    "Storage per Plant",
                    reference
                        .estimate
                        .capacity
                        .map(crate::format::power)
                        .unwrap_or_else(|| "Unknown".into()),
                ),
                (
                    "Total Storage",
                    reference
                        .estimate
                        .capacity
                        .map(|capacity| crate::format::power(capacity * estimates.len() as f32))
                        .unwrap_or_else(|| "Unknown".into()),
                ),
                (
                    "Fill from Empty",
                    match reference.estimate.capacity {
                        Some(capacity)
                            if estimates
                                .iter()
                                .all(|estimate| estimate.estimate.rate_per_second > 0.) =>
                        {
                            crate::format::duration_seconds(
                                estimates
                                    .iter()
                                    .map(|estimate| capacity / estimate.estimate.rate_per_second)
                                    .fold(0., f32::max),
                            )
                        }
                        Some(_) => "Never".into(),
                        _ => "Unknown".into(),
                    },
                ),
            ] {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            }
        });
    }
    fn solar(&mut self, ui: &mut egui::Ui, data: &Data) {
        let (Some(rise), Some(set)) = (
            data.day["sunrise"].as_f64().map(|v| v as f32),
            data.day["sunset"].as_f64().map(|v| v as f32),
        ) else {
            crate::ui_polish::empty_state(
                ui,
                "Solar Panel timing is unavailable. Import Tools data to read sunrise and sunset from your installed game.",
            );
            return;
        };
        let daylight = daylight_factor(self.solar_time / 24., rise, set);
        let Some(estimate) = crate::base_planner_energy::solar_estimate(
            &data.generator_rules,
            self.solar_depth,
            daylight,
        ) else {
            crate::ui_polish::empty_state(
                ui,
                "Solar Panel rules are unavailable. Import Base Planning data to read the rate, depth curve, maximum depth and capacity from your installed game.",
            );
            return;
        };
        crate::ui_polish::slider(
            ui,
            egui::Slider::new(&mut self.solar_depth, -10.0..=estimate.max_depth)
                .step_by(1.)
                .text("Depth")
                .suffix(" m"),
            "Depth",
            &format!("{:.0} m", estimate.max_depth),
        );
        crate::ui_polish::slider(
            ui,
            egui::Slider::new(&mut self.solar_time, 0.0..=24.)
                .step_by(0.25)
                .text("Time of Day")
                .suffix(" h"),
            "Time of Day",
            "24 h",
        );
        crate::ui_polish::slider(
            ui,
            egui::Slider::new(&mut self.solar_count, 1..=100).text("Panels"),
            "Panels",
            "100",
        );
        let per_panel = estimate.estimate.rate_per_second;
        let total = per_panel * self.solar_count as f32;
        let hour = self.solar_time.floor() as u32 % 24;
        let minute = ((self.solar_time.fract() * 60.).round() as u32) % 60;
        ui.add_space(crate::ui_polish::SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            crate::ui_polish::metric_card(
                ui,
                "Power per Panel",
                &crate::format::power_rate(per_panel),
                ACCENT(),
            );
            crate::ui_polish::metric_card(
                ui,
                "Total Power",
                &crate::format::power_rate(total),
                GREEN(),
            );
            crate::ui_polish::metric_card(
                ui,
                "Output Factor",
                &format!("{:.0}%", estimate.estimate.factor * 100.),
                GOLD(),
            );
        });
        ui.add_space(crate::ui_polish::SPACE_SM);
        crate::ui_polish::stat_grid(ui, "solar-statistics", |ui| {
            for (name, value) in [
                ("Time", format!("{hour:02}:{minute:02}")),
                (
                    "Depth Factor",
                    format!("{:.1}%", estimate.depth_factor * 100.),
                ),
                (
                    "Daylight Factor",
                    format!("{:.1}%", estimate.daylight_factor * 100.),
                ),
                ("Power per Minute", format!("{:.1} power/min", total * 60.)),
                (
                    "Storage per Panel",
                    estimate
                        .estimate
                        .capacity
                        .map(crate::format::power)
                        .unwrap_or_else(|| "Unknown".into()),
                ),
                (
                    "Total Storage",
                    estimate
                        .estimate
                        .capacity
                        .map(|capacity| crate::format::power(capacity * self.solar_count as f32))
                        .unwrap_or_else(|| "Unknown".into()),
                ),
                (
                    "Fill from Empty",
                    match (estimate.estimate.capacity, per_panel > 0.) {
                        (Some(capacity), true) => {
                            crate::format::duration_seconds(capacity / per_panel)
                        }
                        (Some(_), false) => "No Generation".into(),
                        _ => "Unknown".into(),
                    },
                ),
            ] {
                ui.weak(name);
                ui.label(value);
                ui.end_row();
            }
        });
    }
    /// Prefilled Load Planner inputs, not read from a save or
    /// base plan. Clear zeroes them.
    fn planner_example(&mut self) {
        self.planner_target = 1.;
        self.planner_solar = 1;
        self.planner_solar_depth = 0.;
        self.planner_thermal = 1;
        self.planner_thermal_temperature = 75.;
        self.planner_bioreactors = 1;
        self.planner_nuclear = 0;
        self.planner_initial_percent = 100.;
        self.planner_filtration = 0;
        self.planner_scanner_active = 0;
        self.planner_scanner_idle = 0;
        self.planner_spotlights = 0;
        self.planner_floodlights = 0;
        self.planner_battery_chargers = 0;
        self.planner_power_cell_chargers = 0;
        self.planner_moonpools = 0;
        self.planner_recharge_platforms = 0;
        self.planner_vehicle_capacity = 0.;
        self.planner_crafts_per_day = 0;
        self.planner_fuel_kind = "bioreactor".into();
        self.planner_fuel.clear();
        self.planner_fuel_items = 1;
        self.planner_renewable = false;
    }
    /// Zero every Load Planner input. Temperature and depth keep
    /// their values: they only apply once a generator is counted.
    fn planner_clear(&mut self) {
        self.planner_target = 0.;
        self.planner_solar = 0;
        self.planner_thermal = 0;
        self.planner_bioreactors = 0;
        self.planner_nuclear = 0;
        self.planner_initial_percent = 0.;
        self.planner_filtration = 0;
        self.planner_scanner_active = 0;
        self.planner_scanner_idle = 0;
        self.planner_spotlights = 0;
        self.planner_floodlights = 0;
        self.planner_battery_chargers = 0;
        self.planner_power_cell_chargers = 0;
        self.planner_moonpools = 0;
        self.planner_recharge_platforms = 0;
        self.planner_vehicle_capacity = 0.;
        self.planner_crafts_per_day = 0;
        self.planner_fuel.clear();
        self.planner_fuel_items = 0;
        self.planner_renewable = false;
    }
    /// Power Load Planner: generators and appliance loads against a
    /// load target, with per-game-day energy, night survival over the
    /// imported day cycle and net fuel accounting. Every rate,
    /// capacity and timing comes from the imported Tools and Base
    /// Planning rules; anything the import does not carry stays
    /// unknown and is listed as such. The only modelled shapes are
    /// the smooth daylight profile already used by the Solar Panel
    /// tab and the day/night simulation, and constant loads.
    fn load_planner(
        &mut self,
        ui: &mut egui::Ui,
        data: &Data,
        root: &Path,
        base_load: f32,
        options: ToolOptions,
    ) {
        if !self.planner_init {
            self.planner_init = true;
            self.planner_example();
        }
        let energy = &data.generator_rules["energy"];
        let num = |kind: &str, field: &str| {
            energy[kind][field]
                .as_f64()
                .filter(|value| value.is_finite())
        };
        let day_seconds = data.day["seconds"].as_f64().filter(|v| *v > 0.);
        let sunrise = data.day["sunrise"].as_f64();
        let sunset = data.day["sunset"].as_f64();
        let average_daylight = match (sunrise, sunset) {
            (Some(rise), Some(set)) => solar_average_daylight(rise, set),
            _ => None,
        };
        let night = match (day_seconds, sunrise, sunset) {
            (Some(seconds), Some(rise), Some(set)) => night_seconds(seconds, rise, set),
            _ => None,
        };

        // Generator rates and storage, per unit, from imported rules.
        let solar_estimate = crate::base_planner_energy::solar_estimate(
            &data.generator_rules,
            self.planner_solar_depth,
            1.,
        );
        let solar_peak_per = solar_estimate.map(|e| e.estimate.rate_per_second as f64);
        let solar_average_per = match (solar_peak_per, average_daylight) {
            (Some(peak), Some(factor)) => Some(peak * factor),
            _ => None,
        };
        let thermal_estimate = crate::base_planner_energy::thermal_estimate(
            &data.generator_rules,
            self.planner_thermal_temperature,
        );
        let thermal_per = thermal_estimate.map(|e| e.estimate.rate_per_second as f64);
        let reactor_rate = |kind: &str| {
            num(kind, "rate").or_else(|| {
                data.reactor_rates
                    .get(kind)
                    .copied()
                    .flatten()
                    .filter(|rate| rate.is_finite())
            })
        };
        let bioreactor_rate = reactor_rate("bioreactor");
        let nuclear_rate = reactor_rate("nuclear");
        let solar_capacity = solar_estimate
            .and_then(|e| e.estimate.capacity)
            .map(f64::from);
        let thermal_capacity = thermal_estimate
            .and_then(|e| e.estimate.capacity)
            .map(f64::from);
        let bioreactor_capacity = num("bioreactor", "capacity");
        let nuclear_capacity = num("nuclear", "capacity");

        // Totals stay unknown when a counted generator has no imported
        // rate or capacity; a zero count contributes a known zero.
        let scaled = |per_unit: Option<f64>, count: u32| match (per_unit, count) {
            (_, 0) => Some(0.),
            (Some(value), count) => Some(value * count as f64),
            (None, _) => None,
        };
        let solar_average_total = scaled(solar_average_per, self.planner_solar);
        let thermal_total = scaled(thermal_per, self.planner_thermal);
        let bioreactor_total = scaled(bioreactor_rate, self.planner_bioreactors);
        let nuclear_total = scaled(nuclear_rate, self.planner_nuclear);
        let reactor_total = match (bioreactor_total, nuclear_total) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        let non_fuel_average = match (solar_average_total, thermal_total) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        let generation_average = match (non_fuel_average, reactor_total) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        let storage_parts = [
            (
                generator_label(data, "solar"),
                scaled(solar_capacity, self.planner_solar),
            ),
            (
                generator_label(data, "thermal"),
                scaled(thermal_capacity, self.planner_thermal),
            ),
            (
                generator_label(data, "bioreactor"),
                scaled(bioreactor_capacity, self.planner_bioreactors),
            ),
            (
                generator_label(data, "nuclear"),
                scaled(nuclear_capacity, self.planner_nuclear),
            ),
        ];
        let storage_total = storage_parts
            .iter()
            .try_fold(0., |total, (_, part)| part.map(|part| total + part));
        let initial_stored =
            storage_total.map(|total| total * self.planner_initial_percent as f64 / 100.);

        // Appliance loads, using the same imported fields and charger
        // arithmetic as Base Planning.
        let charger_rate = |tech: &str| {
            let charger = &energy["chargers"][tech];
            let field = |name: &str| charger[name].as_f64().filter(|v| v.is_finite());
            match (
                field("rate_fraction"),
                field("slots"),
                field("standard_cell_capacity"),
            ) {
                (Some(fraction), Some(slots), Some(capacity)) => Some(fraction * slots * capacity),
                _ => None,
            }
        };
        let vehicle_capacity = if self.planner_vehicle_capacity > 0. {
            Some(self.planner_vehicle_capacity)
        } else {
            num("moonpool", "standard_vehicle_capacity")
                .or_else(|| num("recharge_platform", "standard_vehicle_capacity"))
        };
        let vehicle_rate = |kind: &str| match (num(kind, "rate_fraction"), vehicle_capacity) {
            (Some(fraction), Some(capacity)) => Some(fraction * capacity),
            _ => None,
        };
        let filtration_tech = if data.names.contains_key("BaseFiltrationMachine") {
            "BaseFiltrationMachine"
        } else {
            "FiltrationMachine"
        };
        let scanner_label = planner_label(data, "BaseMapRoom", "Scanner Room");
        let appliances: Vec<(String, Option<f64>, u32)> = vec![
            (
                planner_label(data, filtration_tech, "Water Filtration Machine"),
                num("filtration", "rate"),
                self.planner_filtration,
            ),
            (
                format!("{scanner_label} (Active)"),
                num("scanner", "active_rate"),
                self.planner_scanner_active,
            ),
            (
                format!("{scanner_label} (Idle)"),
                num("scanner", "rate"),
                self.planner_scanner_idle,
            ),
            (
                planner_label(data, "Spotlight", "Spotlight"),
                num("spotlight", "rate"),
                self.planner_spotlights,
            ),
            (
                planner_label(data, "Techlight", "Floodlight"),
                num("floodlight", "rate"),
                self.planner_floodlights,
            ),
            (
                planner_label(data, "BatteryCharger", "Battery Charger"),
                charger_rate("BatteryCharger"),
                self.planner_battery_chargers,
            ),
            (
                planner_label(data, "PowerCellCharger", "Power Cell Charger"),
                charger_rate("PowerCellCharger"),
                self.planner_power_cell_chargers,
            ),
            (
                planner_label(data, "BaseMoonpool", "Moonpool"),
                vehicle_rate("moonpool"),
                self.planner_moonpools,
            ),
            (
                planner_label(data, "BaseRechargePlatform", "Recharge Platform"),
                vehicle_rate("recharge_platform"),
                self.planner_recharge_platforms,
            ),
        ];
        let appliance_load: f64 = appliances
            .iter()
            .map(|(_, rate, count)| rate.unwrap_or(0.) * *count as f64)
            .sum();
        let appliance_incomplete = appliances
            .iter()
            .any(|(_, rate, count)| *count > 0 && rate.is_none());
        let craft_energy = num("crafting", "energy_per_action");
        let crafting_per_day = match (craft_energy, self.planner_crafts_per_day) {
            (_, 0) => Some(0.),
            (Some(per_craft), crafts) => Some(per_craft * crafts as f64),
            (None, _) => None,
        };

        let target = self.planner_target.max(0.);
        let net_average = generation_average.map(|generation| generation - target);
        // Drain on stored power and fuel, after the generators that
        // need no fuel, averaged over the day cycle.
        let net_drain = non_fuel_average.map(|generation| target - generation);
        let per_day = |rate: Option<f64>| match (rate, day_seconds) {
            (Some(rate), Some(seconds)) => Some(rate * seconds),
            _ => None,
        };

        // Night survival: one full game day starting at sunset. Each
        // generator fills only its own imported capacity; demand
        // drains in the listed Solar, Thermal, Bioreactor, Nuclear
        // order because counted generators have no placement order.
        let simulation_generators = (|| {
            let mut generators: Vec<(&'static str, GeneratorForecast)> = Vec::new();
            let mut add = |kind: &'static str,
                           count: u32,
                           capacity: Option<f64>,
                           constant: Option<f64>,
                           solar: Option<f64>| {
                if count == 0 {
                    return Some(());
                }
                let generator = GeneratorForecast {
                    capacity: capacity? as f32,
                    constant: constant? as f32,
                    solar: solar? as f32,
                    fuel_energy: None,
                };
                generators.extend(std::iter::repeat_n((kind, generator), count as usize));
                Some(())
            };
            add(
                "solar",
                self.planner_solar,
                solar_capacity,
                Some(0.),
                solar_peak_per,
            )?;
            add(
                "thermal",
                self.planner_thermal,
                thermal_capacity,
                thermal_per,
                Some(0.),
            )?;
            add(
                "bioreactor",
                self.planner_bioreactors,
                bioreactor_capacity,
                bioreactor_rate,
                Some(0.),
            )?;
            add(
                "nuclear",
                self.planner_nuclear,
                nuclear_capacity,
                nuclear_rate,
                Some(0.),
            )?;
            Some(generators)
        })();
        let simulation = match (&simulation_generators, day_seconds, sunrise, sunset) {
            (Some(generators), Some(seconds), Some(rise), Some(set))
                if solar_average_daylight(rise, set).is_some() =>
            {
                let forecasts: Vec<_> = generators.iter().map(|(_, g)| *g).collect();
                Some(forecast_generators(
                    &forecasts,
                    target as f32,
                    self.planner_initial_percent / 100.,
                    set as f32,
                    1,
                    seconds as f32,
                    rise as f32,
                    set as f32,
                ))
            }
            _ => None,
        };

        // Fuel accounting for the chosen reactor kind.
        let fuel_kind = if self.planner_fuel_kind == "nuclear" {
            "nuclear"
        } else {
            "bioreactor"
        };
        let fuels = data.fuels.get(fuel_kind);
        let evidence = crate::reachability::Evidence::load(root);
        // Rank by energy per reactor slot when every ranked fuel has
        // an imported item size; otherwise per item. No size is
        // assumed for a fuel the import did not prove.
        let fuel_slots = |tech: &str| {
            data.fuel_item_sizes
                .get(tech)
                .filter(|size| size[0] > 0 && size[1] > 0)
                .map(|size| f64::from(size[0]) * f64::from(size[1]))
        };
        // Equipment-slot reactors hold one fuel item per slot
        // whatever its inventory size, so per item is per slot.
        let equipment_slots = num(fuel_kind, "equipment_slots")
            .filter(|slots| *slots >= 1. && slots.fract() == 0.)
            .map(|slots| slots as u32);
        let ranking_per_slot_possible = fuels.is_some_and(|fuels| {
            !fuels.is_empty()
                && (equipment_slots.is_some()
                    || fuels.keys().all(|tech| {
                        let canon = data
                            .fuel_aliases
                            .get(tech)
                            .map_or(tech.as_str(), String::as_str);
                        fuel_slots(canon).is_some() || fuel_slots(tech).is_some()
                    }))
        });
        let ranking_per_slot = self.fuel_per_slot && ranking_per_slot_possible;
        let ranking = fuel_entries(
            data,
            fuel_kind,
            &evidence,
            self.fuel_show_unused,
            self.fuel_show_only_unused,
            &self.planner_fuel,
            &self.fuel_search,
            ranking_per_slot,
            equipment_slots.is_some(),
        );
        let slot_area = |tech: &str| {
            if equipment_slots.is_some() {
                Some(1.)
            } else {
                fuel_slots(tech)
            }
        };
        let reactor_slots = match (
            num(fuel_kind, "storage_width"),
            num(fuel_kind, "storage_height"),
        ) {
            (Some(width), Some(height)) if width >= 1. && height >= 1. => {
                Some((width as u32, height as u32))
            }
            _ => None,
        };
        let selected_fuel_size = data
            .fuel_item_sizes
            .get(&self.planner_fuel)
            .copied()
            .filter(|size| size[0] > 0 && size[1] > 0);
        let fuel_items_fit_each = match (equipment_slots, reactor_slots, selected_fuel_size) {
            (Some(slots), _, _) => Some(slots),
            (None, Some((width, height)), Some(size)) => {
                Some((width / size[0]) * (height / size[1]))
            }
            _ => None,
        };
        let fuel_energy_per_item = fuels
            .and_then(|fuels| fuels.get(&self.planner_fuel))
            .copied()
            .filter(|energy| *energy > 0.);
        let fuel_energy_loaded =
            fuel_energy_per_item.map(|energy| energy * self.planner_fuel_items as f64);
        let (fuel_reactors, fuel_rate_per, fuel_capacity_per) = if fuel_kind == "nuclear" {
            (self.planner_nuclear, nuclear_rate, nuclear_capacity)
        } else {
            (
                self.planner_bioreactors,
                bioreactor_rate,
                bioreactor_capacity,
            )
        };
        let fuel_rate_total = scaled(fuel_rate_per, fuel_reactors);
        let fuel_storage_total = scaled(fuel_capacity_per, fuel_reactors);

        // Per-generator fuel burn: a reactor burns only energy it
        // actually accepts into its own storage, in drain order.
        // The first simulated day starts at sunset with the chosen
        // initial charge; later days carry charges forward until
        // the daily burn settles, giving the steady items-per-day.
        let fuel_burn: Option<(f64, f64)> = (|| {
            if fuel_reactors == 0 {
                return None;
            }
            let generators = simulation_generators.as_ref()?;
            let seconds = day_seconds?;
            let rise = sunrise?;
            let set = sunset?;
            solar_average_daylight(rise, set)?;
            let forecasts: Vec<_> = generators.iter().map(|(_, g)| *g).collect();
            let mut charges: Vec<f32> = forecasts
                .iter()
                .map(|g| g.capacity.max(0.) * (self.planner_initial_percent / 100.).clamp(0., 1.))
                .collect();
            let mut first = None;
            let mut steady = 0.;
            for _day in 0..14 {
                let result = forecast_generators_from_charges(
                    &forecasts,
                    target as f32,
                    &charges,
                    set as f32,
                    1,
                    seconds as f32,
                    rise as f32,
                    set as f32,
                );
                let burn: f64 = generators
                    .iter()
                    .zip(&result.accepted)
                    .filter(|((kind, _), _)| *kind == fuel_kind)
                    .map(|(_, accepted)| *accepted as f64)
                    .sum();
                if first.is_none() {
                    first = Some(burn);
                }
                let settled = (burn - steady).abs() <= 0.001 * burn.max(1.);
                steady = burn;
                charges = result.final_charges;
                if settled && _day > 0 {
                    break;
                }
            }
            Some((first?, steady))
        })();

        let mut unknowns: Vec<String> = Vec::new();
        if day_seconds.is_none() {
            unknowns.push("Day Length – Import Tools".into());
        }
        if average_daylight.is_none() {
            unknowns.push("Sunrise and Sunset – Import Tools".into());
        }
        if solar_estimate.is_none() && self.planner_solar > 0 {
            unknowns.push(format!(
                "{} – Import Base Planning",
                generator_label(data, "solar")
            ));
        }
        if thermal_estimate.is_none() && self.planner_thermal > 0 {
            unknowns.push(format!(
                "{} – Import Base Planning",
                generator_label(data, "thermal")
            ));
        }
        for (name, part) in &storage_parts {
            if part.is_none() {
                unknowns.push(format!("{name} Storage – Not Imported"));
            }
        }
        if appliance_incomplete {
            unknowns.push("Appliance Load – Incomplete".into());
        }
        if fuels.is_none_or(|fuels| fuels.is_empty()) {
            unknowns.push(format!(
                "{} Fuel – Import Tools",
                generator_label(data, fuel_kind)
            ));
        }

        let rate_text = |rate: Option<f64>| {
            rate.map(crate::format::power_rate)
                .unwrap_or_else(|| "Unknown".into())
        };
        let energy_text = |value: Option<f64>| {
            value
                .map(crate::format::power)
                .unwrap_or_else(|| "Unknown".into())
        };
        let units_text = |per_unit: Option<f64>| match units_needed(target, per_unit) {
            Some(units) => crate::format::grouped(units),
            None if per_unit.is_some() => "No Output".into(),
            None => "Unknown".into(),
        };

        crate::ui_polish::bounded_list_scroll(ui, "power-load-planner", None, |ui| {
            if ui.button("Clear").clicked() {
                self.planner_clear();
            }
            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Load Target");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Power Use");
                    ui.add(
                        egui::DragValue::new(&mut self.planner_target)
                            .range(0.0..=100000.)
                            .speed(0.05),
                    );
                    if ui.button("Use Appliances").clicked() {
                        self.planner_target = appliance_load;
                    }
                    if ui.button("Use Base Plan").clicked() {
                        self.planner_target = base_load as f64;
                    }
                });
                ui.add_space(crate::ui_polish::SPACE_SM);
                ui.horizontal_wrapped(|ui| {
                    crate::ui_polish::metric_card(
                        ui,
                        "Load Target",
                        &crate::format::power_rate(target),
                        ACCENT(),
                    );
                    crate::ui_polish::metric_card(
                        ui,
                        "Appliance Load",
                        &format!(
                            "{}{}",
                            crate::format::power_rate(appliance_load),
                            if appliance_incomplete { " or More" } else { "" }
                        ),
                        GOLD(),
                    );
                    crate::ui_polish::metric_card(
                        ui,
                        "Net Average",
                        &net_average
                            .map(crate::format::power_rate_signed)
                            .unwrap_or_else(|| "Unknown".into()),
                        if net_average.is_some_and(|net| net < 0.) {
                            RED()
                        } else {
                            GREEN()
                        },
                    );
                });
                ui.weak("Rates are per game second. Durations below are unpaused play time.");
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Generators");
                planner_count_row(
                    ui,
                    "Solar Panels",
                    &mut self.planner_solar,
                    &format!(
                        "Peak {}, Daily Average {}",
                        rate_text(solar_peak_per),
                        rate_text(solar_average_per)
                    ),
                );
                if let Some(estimate) = solar_estimate {
                    crate::ui_polish::slider(
                        ui,
                        egui::Slider::new(
                            &mut self.planner_solar_depth,
                            -10.0..=estimate.max_depth,
                        )
                        .step_by(1.)
                        .text("Solar Panel Depth")
                        .suffix(" m"),
                        "Solar Panel Depth",
                        &format!("{:.0} m", estimate.max_depth),
                    );
                }
                planner_count_row(
                    ui,
                    "Thermal Plants",
                    &mut self.planner_thermal,
                    &format!("Each {}", rate_text(thermal_per)),
                );
                crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut self.planner_thermal_temperature, 0.0..=100.0)
                        .step_by(1.)
                        .text("Water Temperature")
                        .suffix(" °C"),
                    "Water Temperature",
                    "100 °C",
                );
                planner_count_row(
                    ui,
                    "Bioreactors",
                    &mut self.planner_bioreactors,
                    &format!("Each {}", rate_text(bioreactor_rate)),
                );
                planner_count_row(
                    ui,
                    "Nuclear Reactors",
                    &mut self.planner_nuclear,
                    &format!("Each {}", rate_text(nuclear_rate)),
                );
                crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut self.planner_initial_percent, 0.0..=100.0)
                        .step_by(1.)
                        .text("Initial Stored")
                        .suffix(" %"),
                    "Initial Stored",
                    "100 %",
                );
                crate::ui_polish::stat_grid(ui, "planner-storage", |ui| {
                    for (name, part) in &storage_parts {
                        ui.weak(format!("{name} Storage"));
                        ui.label(energy_text(*part));
                        ui.end_row();
                    }
                    for (name, value) in [
                        ("Total Storage", energy_text(storage_total)),
                        ("Initial Stored", energy_text(initial_stored)),
                        ("Average Generation", rate_text(generation_average)),
                    ] {
                        ui.weak(name);
                        ui.label(value);
                        ui.end_row();
                    }
                });
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Appliances");
                let counts = [
                    &mut self.planner_filtration,
                    &mut self.planner_scanner_active,
                    &mut self.planner_scanner_idle,
                    &mut self.planner_spotlights,
                    &mut self.planner_floodlights,
                    &mut self.planner_battery_chargers,
                    &mut self.planner_power_cell_chargers,
                    &mut self.planner_moonpools,
                    &mut self.planner_recharge_platforms,
                ];
                for ((label, rate, _), count) in appliances.iter().zip(counts) {
                    planner_count_row(ui, label, count, &format!("Each {}", rate_text(*rate)));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label("Vehicle Capacity");
                    ui.add(
                        egui::DragValue::new(&mut self.planner_vehicle_capacity)
                            .range(0.0..=100000.)
                            .speed(1.),
                    );
                });
                planner_count_row(
                    ui,
                    "Crafts per Day",
                    &mut self.planner_crafts_per_day,
                    &match craft_energy {
                        Some(per_craft) => format!(
                            "{} per Craft, {} per Day",
                            crate::format::power(per_craft),
                            energy_text(crafting_per_day)
                        ),
                        None => "Per-Craft Energy Unknown".into(),
                    },
                );
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Units Needed");
                ui.horizontal_wrapped(|ui| {
                    crate::ui_polish::metric_card(
                        ui,
                        "Thermal Plants",
                        &units_text(thermal_per),
                        GREEN(),
                    );
                    crate::ui_polish::metric_card(
                        ui,
                        "Solar Panels – Daily Average",
                        &units_text(solar_average_per),
                        GOLD(),
                    );
                    crate::ui_polish::metric_card(
                        ui,
                        "Solar Panels – Peak Daylight",
                        &units_text(solar_peak_per),
                        ACCENT(),
                    );
                });
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Energy per Game Day");
                let rows: Vec<(String, String)> = vec![
                    (
                        "Solar Panels".into(),
                        energy_text(per_day(solar_average_total)),
                    ),
                    ("Thermal Plants".into(), energy_text(per_day(thermal_total))),
                    (
                        "Reactors at Most".into(),
                        energy_text(per_day(reactor_total)),
                    ),
                    (
                        "Total Generation".into(),
                        energy_text(per_day(generation_average)),
                    ),
                    ("Load Target".into(), energy_text(per_day(Some(target)))),
                    ("Crafting".into(), energy_text(crafting_per_day)),
                    (
                        "Net".into(),
                        match per_day(net_average) {
                            Some(net) => format!(
                                "{}{}",
                                if net < 0. { "-" } else { "+" },
                                crate::format::power(net.abs())
                            ),
                            None => "Unknown".into(),
                        },
                    ),
                ];
                crate::ui_polish::stat_grid(ui, "planner-per-day", |ui| {
                    for (name, value) in &rows {
                        ui.weak(name);
                        ui.label(value);
                        ui.end_row();
                    }
                });
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Night Survival");
                if let (Some(result), Some(night_seconds), Some(capacity)) =
                    (&simulation, night, storage_total)
                {
                    let survives_night = result
                        .first_empty
                        .is_none_or(|empty| empty as f64 >= night_seconds);
                    let lowest = result.stored.iter().copied().fold(f32::INFINITY, f32::min);
                    let sunrise_index = ((night_seconds / day_seconds.unwrap_or(1.) * 240.).round()
                        as usize)
                        .min(result.stored.len().saturating_sub(1));
                    let wasted = (result.generated
                        - (result.used - result.unmet)
                        - (result.stored.last().copied().unwrap_or(0.) - result.stored[0]))
                        .max(0.);
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_polish::metric_card(
                            ui,
                            "Survives Night",
                            if survives_night { "Yes" } else { "No" },
                            if survives_night { GREEN() } else { RED() },
                        );
                        crate::ui_polish::metric_card(
                            ui,
                            "Time to Empty",
                            &result
                                .first_empty
                                .map(|seconds| crate::format::duration_seconds(seconds as f64))
                                .unwrap_or_else(|| "–".into()),
                            if result.first_empty.is_some() {
                                RED()
                            } else {
                                GREEN()
                            },
                        );
                        crate::ui_polish::metric_card(
                            ui,
                            "Night Length",
                            &crate::format::duration_seconds(night_seconds),
                            GOLD(),
                        );
                    });
                    let rows: Vec<(String, String)> = vec![
                        (
                            "Stored at Sunset".into(),
                            format!(
                                "{} of {}",
                                crate::format::power(result.stored[0] as f64),
                                crate::format::power(capacity)
                            ),
                        ),
                        (
                            "Stored at Sunrise".into(),
                            crate::format::power(result.stored[sunrise_index] as f64),
                        ),
                        ("Lowest Stored".into(), crate::format::power(lowest as f64)),
                        (
                            "Stored at Day End".into(),
                            crate::format::power(result.stored.last().copied().unwrap_or(0.) as f64),
                        ),
                        (
                            "Unmet Energy".into(),
                            crate::format::power(result.unmet as f64),
                        ),
                        (
                            "Wasted at Storage Cap".into(),
                            crate::format::power(wasted as f64),
                        ),
                    ];
                    crate::ui_polish::stat_grid(ui, "planner-night", |ui| {
                        for (name, value) in &rows {
                            ui.weak(name);
                            ui.label(value);
                            ui.end_row();
                        }
                    });
                }
            });

            crate::ui_polish::card(ui, |ui| {
                crate::ui_polish::heading(ui, "Fuel Accounting");
                crate::ui_polish::button_group(ui, |ui| {
                    for (kind, label) in [
                        ("bioreactor", generator_label(data, "bioreactor")),
                        ("nuclear", generator_label(data, "nuclear")),
                    ] {
                        if ui
                            .selectable_value(
                                &mut self.planner_fuel_kind,
                                kind.into(),
                                label.as_str(),
                            )
                            .changed()
                        {
                            self.planner_fuel.clear();
                            self.planner_renewable = false;
                        }
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Fuel Items Loaded");
                    ui.add(egui::DragValue::new(&mut self.planner_fuel_items).range(0..=100000));
                    ui.checkbox(&mut self.planner_renewable, "Treat as Renewable")
                        .hover_text_once(
                            "Your setting for this calculation, not imported evidence",
                        );
                });
                if fuel_reactors == 0 {
                    ui.colored_label(
                        GOLD(),
                        "No reactor of this kind is counted above, so loaded fuel cannot generate yet.",
                    );
                }
                // Simulated burn is preferred. Initial charge offsets
                // (or adds to) first-day burn relative to steady burn,
                // so its fuel equivalent is that difference.
                let combined_energy = match (fuel_burn, fuel_energy_loaded) {
                    (Some((first, steady)), Some(fuel)) => Some((fuel + steady - first).max(0.)),
                    _ => match (initial_stored, fuel_energy_loaded) {
                        (Some(stored), Some(fuel)) => Some(stored + fuel),
                        _ => None,
                    },
                };
                let runtime_text = |energy: Option<f64>| {
                    if fuel_reactors == 0 {
                        return "Unknown".into();
                    }
                    match (energy, fuel_burn, day_seconds) {
                        (Some(energy), Some((_, steady)), Some(seconds)) => {
                            if steady > 0. {
                                crate::format::duration_seconds(energy / steady * seconds)
                            } else {
                                "No Fuel Burn".into()
                            }
                        }
                        (Some(energy), _, _) => match net_drain {
                            Some(drain) => match runtime_seconds(energy, drain) {
                                Some(seconds) => crate::format::duration_seconds(seconds),
                                None => "No Net Drain".into(),
                            },
                            None => "Unknown".into(),
                        },
                        _ => "Unknown".into(),
                    }
                };
                let items_per_day = match (fuel_burn, fuel_energy_per_item) {
                    (Some((_, steady)), Some(per_item)) if per_item > 0. => {
                        Some((steady / per_item).ceil())
                    }
                    _ => match (net_drain, day_seconds, fuel_energy_per_item) {
                        (Some(drain), Some(seconds), Some(per_item)) if fuel_reactors > 0 => {
                            fuel_items_per_day(drain, seconds, per_item)
                        }
                        _ => None,
                    },
                };
                let first_day_items = match (fuel_burn, fuel_energy_per_item) {
                    (Some((first, _)), Some(per_item)) if per_item > 0. => {
                        Some((first / per_item).ceil())
                    }
                    _ => match (net_drain, day_seconds, initial_stored, fuel_energy_per_item) {
                        (Some(drain), Some(seconds), Some(stored), Some(per_item))
                            if per_item > 0. && fuel_reactors > 0 =>
                        {
                            Some(((drain.max(0.) * seconds - stored).max(0.) / per_item).ceil())
                        }
                        _ => None,
                    },
                };
                let rows: Vec<(String, String)> = vec![
                    (
                        "Selected Fuel".into(),
                        if self.planner_fuel.is_empty() {
                            "Select Below".into()
                        } else {
                            data.display_name(&self.planner_fuel)
                        },
                    ),
                    ("Energy per Item".into(), energy_text(fuel_energy_per_item)),
                    ("Fuel Energy Loaded".into(), energy_text(fuel_energy_loaded)),
                    (
                        "Reactor Storage Each".into(),
                        energy_text(fuel_capacity_per),
                    ),
                    (
                        "Reactor Storage Total".into(),
                        energy_text(fuel_storage_total),
                    ),
                    (
                        "Reactor Slots Each".into(),
                        match (equipment_slots, reactor_slots) {
                            (Some(slots), _) => slots.to_string(),
                            (None, Some((width, height))) => {
                                format!("{} × {} – {}", width, height, width * height)
                            }
                            (None, None) => "Unknown – Reimport".into(),
                        },
                    ),
                    (
                        "Fuel Items Fit Each".into(),
                        fuel_items_fit_each
                            .map(|fit| crate::format::grouped(fit as u64))
                            .unwrap_or_else(|| "Unknown – Reimport".into()),
                    ),
                    (
                        "Full Load Energy Each".into(),
                        energy_text(match (fuel_items_fit_each, fuel_energy_per_item) {
                            (Some(fit), Some(per_item)) => Some(fit as f64 * per_item),
                            _ => None,
                        }),
                    ),
                    ("Initial Stored".into(), energy_text(initial_stored)),
                    (
                        "Net Drain".into(),
                        net_drain
                            .map(crate::format::power_rate_signed)
                            .unwrap_or_else(|| "Unknown".into()),
                    ),
                    ("Fuel Runtime".into(), runtime_text(fuel_energy_loaded)),
                    (
                        "Runtime with Initial Stored".into(),
                        runtime_text(combined_energy),
                    ),
                    (
                        "Fuel Items per Day".into(),
                        items_per_day
                            .map(|items| {
                                crate::format::plural(items.round() as i128, "item", "items")
                            })
                            .unwrap_or_else(|| "Unknown".into()),
                    ),
                    (
                        "First Day Fuel Items".into(),
                        first_day_items
                            .map(|items| {
                                crate::format::plural(items.round() as i128, "item", "items")
                            })
                            .unwrap_or_else(|| "Unknown".into()),
                    ),
                    (
                        "Renewable".into(),
                        if self.planner_renewable {
                            "Yes – Your Setting".into()
                        } else {
                            "Unknown – Not Imported".into()
                        },
                    ),
                ];
                crate::ui_polish::stat_grid(ui, "planner-fuel", |ui| {
                    for (name, value) in &rows {
                        ui.weak(name);
                        ui.label(value);
                        ui.end_row();
                    }
                });
                if let (Some(drain), Some(cap)) = (net_drain, fuel_rate_total)
                    && drain > cap
                    && fuel_reactors > 0
                {
                    ui.colored_label(
                        RED(),
                        format!(
                            "Net drain {} is above the reactor generation cap {}, so storage still empties with fuel loaded.",
                            crate::format::power_rate(drain),
                            crate::format::power_rate(cap)
                        ),
                    );
                    if let Some(seconds) =
                        initial_stored.and_then(|stored| runtime_seconds(stored, drain - cap))
                    {
                        ui.colored_label(
                            RED(),
                            format!(
                                "Storage empty in about {} on the daily average.",
                                crate::format::duration_seconds(seconds)
                            ),
                        );
                    }
                }
                ui.add_space(crate::ui_polish::SPACE_SM);
                crate::ui_polish::collapsing_header(
                    ui,
                    if ranking_per_slot {
                        "Fuel Ranking – Per Slot"
                    } else {
                        "Fuel Ranking – Per Item"
                    },
                )
                .show(ui, |ui| {
                    crate::ui_polish::search_field(ui, &mut self.fuel_search, "Search fuel…");
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_polish::button_group(ui, |ui| {
                            ui.selectable_value(&mut self.fuel_per_slot, true, "Per Slot");
                            ui.selectable_value(&mut self.fuel_per_slot, false, "Per Item");
                        });
                        if ui
                            .checkbox(&mut self.fuel_show_unused, "Show Unused")
                            .changed()
                            && !self.fuel_show_unused
                        {
                            self.fuel_show_only_unused = false;
                        }
                        if options.show_only_unused_enabled
                            && ui
                                .checkbox(&mut self.fuel_show_only_unused, "Show Only Unused")
                                .hover_text_once("Show unused fuels only.")
                                .changed()
                            && self.fuel_show_only_unused
                        {
                            self.fuel_show_unused = true;
                        }
                    });
                    for (index, entry) in ranking.iter().enumerate() {
                        let tech = &entry.tech;
                        let energy = &entry.energy;
                        let icon_size =
                            crate::ui_polish::ICON_SLOT * crate::ui_polish::list_entry_scale();
                        let texture = data
                            .item_icon(tech)
                            .and_then(|path| self.icons.get(ui.ctx(), root, path, data.icons_revision));
                        let per_item_runtime = match (fuel_burn, day_seconds) {
                            (Some((_, steady)), Some(seconds)) if steady > 0. => {
                                crate::format::duration_seconds(energy / steady * seconds)
                            }
                            (Some(_), _) => "No Fuel Burn".into(),
                            _ => match net_drain {
                                Some(drain) => match runtime_seconds(*energy, drain) {
                                    Some(seconds) => crate::format::duration_seconds(seconds),
                                    None => "No Net Drain".into(),
                                },
                                None => "Unknown".into(),
                            },
                        };
                        let slots = slot_area(tech);
                        let hover = match slots {
                            Some(slots) => format!(
                                "{}\n{} per item, {} per slot\nOne item covers the net drain for {}",
                                data.display_name(tech),
                                crate::format::power(*energy),
                                crate::format::power(energy / slots),
                                per_item_runtime
                            ),
                            None => format!(
                                "{}\n{} per item\nOne item covers the net drain for {}",
                                data.display_name(tech),
                                crate::format::power(*energy),
                                per_item_runtime
                            ),
                        };
                        let right = if ranking_per_slot {
                            format!("{:.0}", energy / slots.unwrap_or(1.))
                        } else {
                            format!("{energy:.0}")
                        };
                        let clicked = if entry.unused {
                            crate::ui_polish::selectable_icon_row_tagged(
                                ui,
                                self.planner_fuel == *tech,
                                RichText::new(format!("#{} {}", index + 1, data.display_name(tech))),
                                &hover,
                                ui.available_width(),
                                &[texture],
                                icon_size,
                                Some((&right, GOLD())),
                                Some("Unused"),
                            )
                            .clicked()
                        } else {
                            crate::ui_polish::selectable_icon_row(
                                ui,
                                self.planner_fuel == *tech,
                            RichText::new(format!("#{} {}", index + 1, data.display_name(tech))),
                            &hover,
                            ui.available_width(),
                            &[texture],
                            icon_size,
                                Some((&right, GOLD())),
                            )
                            .clicked()
                        };
                        if clicked {
                            self.planner_fuel = tech.clone();
                        }
                    }
                });
            });

            if !unknowns.is_empty() {
                crate::ui_polish::card(ui, |ui| {
                    crate::ui_polish::heading(ui, "Unknowns");
                    for unknown in &unknowns {
                        ui.weak(unknown);
                    }
                });
            }
        });
    }
}
/// Scan duration for a route, or unknown when the import did
/// not recover one. A missing duration is never shown as 0.0s.
fn scan_time_label(seconds: Option<f64>) -> String {
    match seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.) {
        Some(seconds) => format!("{seconds:.1}s per Scan"),
        None => "Scan Time Unknown".into(),
    }
}
/// An event route that only reveals the blueprint as locked in
/// the PDA (mode 0, Locked). It grants no unlock and no fragment
/// progress, so it is shown separately from the unlock routes.
fn is_pda_listing(route: &BlueprintRoute) -> bool {
    route.kind == "event" && route.mode == Some(0)
}
/// Compact method and status for a non-scan blueprint route.
/// Scan routes return `None`: they show a progress bar and counter
/// instead. Data-box, analysis, event, compound and other routes
/// have no meaningful scan fraction, so no bar is shown for them.
fn blueprint_method_summary(
    data: &Data,
    save: Option<&Value>,
    known: bool,
    route: &BlueprintRoute,
    location_count: usize,
) -> Option<String> {
    if route.kind == "scan" {
        return None;
    }
    let status = if known {
        "Unlocked".to_owned()
    } else if save.is_none() {
        "Save Not Loaded".to_owned()
    } else if route.kind == "event" && !route.id.is_empty() {
        crate::saves::event_status(save.unwrap(), route.id.as_str()).to_owned()
    } else {
        "Not Unlocked".to_owned()
    };
    let method = match route.kind.as_str() {
        "location" => format!(
            "Databox: {}{}",
            route.name.as_deref().unwrap_or("Databox"),
            if location_count > 1 {
                format!(", {location_count} Locations")
            } else {
                String::new()
            }
        ),
        "analysis" => format!("Analysis: {}", data.display_name(&route.tech)),
        "event" if is_pda_listing(route) => format!(
            "Locked in PDA: {}",
            route.name.as_deref().unwrap_or("Unknown")
        ),
        "event" => format!(
            "Story Event: {}",
            route.name.as_deref().unwrap_or("Unknown")
        ),
        "compound" => format!(
            "Compound: {}",
            route
                .requires
                .iter()
                .map(|required| data.display_name(required))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => {
            let label = route
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or_else(|| route.source.as_deref().filter(|source| !source.is_empty()))
                .unwrap_or(route.kind.as_str());
            format!("Other Route: {label}")
        }
    };
    Some(format!("{method} \u{2013} {status}"))
}
fn blueprint_ui(
    ui: &mut egui::Ui,
    data: &Data,
    save: Option<&Value>,
    tech: &str,
    seen: &mut BTreeSet<String>,
    options: ToolOptions,
    action: &mut Option<Action>,
) {
    if !seen.insert(tech.into()) {
        ui.weak("Prerequisite Cycle");
        return;
    }
    let known = data.known(save, tech);
    let top_level = seen.len() == 1;
    crate::ui_polish::collapsing_header_rich(
        ui,
        &data.display_name(tech),
        if known {
            ACCENT()
        } else {
            crate::ui_polish::TEXT()
        },
    )
    .id_salt(("unlock", tech))
    // Routes stay visible when unlocked; nested known
    // prerequisites start collapsed so a compound tree does not
    // unfold in full.
    .default_open(!known || top_level)
    .show(ui, |ui| {
        if known {
            ui.label("Unlocked");
        }
        let routes: &[BlueprintRoute] = data
            .blueprints
            .get(tech)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let unlock_routes: Vec<&BlueprintRoute> =
            routes.iter().filter(|r| !is_pda_listing(r)).collect();
        let listings: Vec<&BlueprintRoute> = routes.iter().filter(|r| is_pda_listing(r)).collect();
        // Identical data-box routes are separate locations of
        // the same box type; list them once with a count and
        // keep every location reachable from the map search.
        let location_counts: BTreeMap<String, usize> = routes
            .iter()
            .filter(|r| r.kind == "location")
            .fold(BTreeMap::new(), |mut map, r| {
                *map.entry(r.name.clone().unwrap_or_default()).or_default() += 1;
                map
            });
        if unlock_routes.is_empty() {
            crate::ui_polish::empty_state(ui, "No Unlock Route in Imported Data");
        } else {
            if unlock_routes.len() > 1 {
                ui.strong("Unlock Routes");
            }
            let mut shown_locations: BTreeMap<String, usize> = BTreeMap::new();
            // Identical routes recovered more than once list once;
            // data-box locations above keep their location count.
            let mut shown_routes: BTreeSet<String> = BTreeSet::new();
            for route in &unlock_routes {
                if route.kind == "location" {
                    let key = route.name.clone().unwrap_or_default();
                    let count = shown_locations.entry(key).or_default();
                    *count += 1;
                    if *count > 1 {
                        continue;
                    }
                } else if !shown_routes.insert(format!(
                    "{}\u{1}{}\u{1}{:?}\u{1}{}\u{1}{:?}\u{1}{:?}\u{1}{:?}",
                    route.kind,
                    route.tech,
                    route.name,
                    route.id,
                    route.requires,
                    route.source,
                    route.mode,
                )) {
                    continue;
                }
                blueprint_route_card(
                    ui,
                    data,
                    save,
                    tech,
                    route,
                    &location_counts,
                    seen,
                    options,
                    action,
                );
                ui.add_space(crate::ui_polish::SPACE_XS);
            }
        }
        if !listings.is_empty() {
            ui.add_space(crate::ui_polish::SPACE_SM);
            ui.strong("Locked in PDA");
            let mut shown_listings: BTreeSet<String> = BTreeSet::new();
            for route in &listings {
                if !shown_listings.insert(format!(
                    "{}\u{1}{:?}\u{1}{}",
                    route.kind, route.name, route.id
                )) {
                    continue;
                }
                blueprint_route_card(
                    ui,
                    data,
                    save,
                    tech,
                    route,
                    &location_counts,
                    seen,
                    options,
                    action,
                );
                ui.add_space(crate::ui_polish::SPACE_XS);
            }
        }
    });
    seen.remove(tech);
}
#[allow(clippy::too_many_arguments)]
fn blueprint_route_card(
    ui: &mut egui::Ui,
    data: &Data,
    save: Option<&Value>,
    tech: &str,
    route: &BlueprintRoute,
    location_counts: &BTreeMap<String, usize>,
    seen: &mut BTreeSet<String>,
    options: ToolOptions,
    action: &mut Option<Action>,
) {
    crate::ui_polish::card(ui, |ui| match route.kind.as_str() {
        "scan" => {
            let source = route.tech.as_str();
            let required = route.count.unwrap_or(1);
            let done = data.scanned(save, source, tech).min(required);
            ui.label(format!(
                "Scan {}, {done}/{required}, {}",
                data.display_name(source),
                scan_time_label(route.seconds)
            ));
            if route.locked == Some(true) {
                ui.weak("Listed Locked in PDA");
            }
            if let Some(goal) = &route.unlock_story_goal {
                ui.weak(format!("Unlock Story Goal: {goal}"));
            }
            if let (Some(min), Some(max)) = (route.min_fragments, route.max_fragments)
                && (min > 0 || max > 0)
            {
                ui.weak(format!("Fragments: {min} \u{2013} {max}"));
            }
            if route.destroy_after_scan == Some(true) {
                ui.weak("Destroyed After Scan \u{2013} Repeat Scans Give 2 Titanium");
            }
            if let Some(entry) = &route.encyclopedia {
                ui.weak(format!("Encyclopedia Entry: {entry}"));
            }
            if ui.button("Find on Map").clicked() {
                *action = Some(Action::Map(source.into()));
            }
        }
        "analysis" => {
            let source = route.tech.as_str();
            ui.label(format!("Analysis: {}", data.display_name(source)));
            if ui.button("Find on Map").clicked() {
                *action = Some(Action::Map(source.into()));
            }
        }
        "location" => {
            let locations = location_counts
                .get(route.name.as_deref().unwrap_or_default())
                .copied()
                .unwrap_or(1);
            ui.label(format!(
                "Find Databox: {}{}",
                route.name.as_deref().unwrap_or("Databox"),
                if locations > 1 {
                    format!(", {locations} Locations")
                } else {
                    String::new()
                }
            ));
            if ui.button("Find on Map").clicked() {
                *action = Some(Action::Map(format!("site:{}", route.id.as_str())));
            }
        }
        "event" => {
            ui.label(format!(
                "Story Event: {}{}",
                route.name.as_deref().unwrap_or("Unknown"),
                match route.mode {
                    Some(1) => ", Unlocks Blueprint",
                    // Mode 0 sits under Locked in PDA, whose
                    // heading already says it does not unlock.
                    Some(0) => "",
                    Some(_) => ", Unlocks Blueprint",
                    None => "",
                }
            ));
            if let Some(s) = save {
                ui.weak(crate::saves::event_status(s, route.id.as_str()));
            }
            if ui
                .button(event_open_label(options.progression_enabled))
                .clicked()
            {
                *action = Some(Action::Event(route.id.clone()));
            }
        }
        "compound" => {
            ui.label("Unlock All Prerequisites:");
            for name in &route.requires {
                blueprint_ui(ui, data, save, name, seen, options, action);
            }
        }
        _ => {
            let label = route
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or_else(|| route.source.as_deref().filter(|source| !source.is_empty()))
                .unwrap_or(route.kind.as_str());
            ui.label(format!("Other Route: {label}"));
        }
    });
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Scanner {
    position: [f32; 3],
    range: u32,
    speed: u32,
}
impl Default for Scanner {
    fn default() -> Self {
        Self {
            position: [0.; 3],
            range: 0,
            speed: 0,
        }
    }
}
/// Most scanners a restored preference may carry; placement is manual,
/// so anything beyond this is a corrupt or hand-edited file.
const MAX_PERSISTED_SCANNERS: usize = 512;
/// Entity indexes registering as the selected scanner target:
/// exact tech, plus every prefab whose ResourceTracker override
/// maps it to that target (large deposits track as the small
/// material). Slot candidates use the same set, so expected
/// coverage includes deposit slots too.
fn scanner_matching_entities(
    types: &[atlas_core::Entity],
    target: &str,
    target_entities: &BTreeMap<String, Vec<String>>,
) -> BTreeSet<usize> {
    types
        .iter()
        .enumerate()
        .filter(|(_, entity)| {
            entity.tech == target
                || target_entities
                    .get(&entity.id)
                    .is_some_and(|techs| techs.iter().any(|tech| tech == target))
        })
        .map(|(index, _)| index)
        .collect()
}
/// Every covered scanner target point, with no display cap. A cap
/// in iteration order silently dropped later points (slots are
/// collected after placed objects), so increasing range made the
/// centre of a disc emptier instead of fuller.
type ScannerCoveredPoints = (Vec<([f32; 3], bool)>, (usize, f64));

fn collect_scanner_covered(
    objects: &[atlas_core::Placement],
    slots: &[atlas_core::Slot],
    matching: &BTreeSet<usize>,
    candidates: &BTreeMap<u32, &[atlas_core::Candidate]>,
    covered: impl Fn([f32; 3]) -> bool,
) -> ScannerCoveredPoints {
    let mut points = Vec::new();
    let mut counts = (0, 0.);
    for object in objects {
        if matching.contains(&object.entity) && covered(object.position) {
            counts.0 += 1;
            points.push((object.position, false));
        }
    }
    for slot in slots {
        if !covered(slot.position) {
            continue;
        }
        let expected = candidates
            .get(&slot.biome)
            .map(|entries| {
                atlas_core::expected_candidates(entries, slot)
                    .into_iter()
                    .filter(|(c, _)| matching.contains(&c.entity))
                    .map(|(_, n)| n)
                    .sum::<f64>()
            })
            .unwrap_or(0.);
        if expected > 0. {
            counts.1 += expected;
            points.push((slot.position, true));
        }
    }
    (points, counts)
}
pub struct MapTools {
    pub placing: bool,
    pub(crate) enabled: bool,
    pub(crate) temperature: bool,
    pub(crate) hour: f32,
    pub(crate) opacity: f32,
    scanners: Vec<Scanner>,
    target: String,
    target_search: String,
    target_popup_open: bool,
    texture: Option<egui::TextureHandle>,
    texture_key: String,
    dirty: bool,
    covered: Vec<([f32; 3], bool)>,
    counts: (usize, f64),
    confirm_remove_scanners: bool,
    coverage_circles: Vec<([f32; 2], f32)>,
    scene_key: (usize, usize, usize),
}
impl Default for MapTools {
    fn default() -> Self {
        Self {
            placing: false,
            enabled: false,
            temperature: false,
            hour: 12.,
            opacity: 0.55,
            scanners: vec![],
            target: String::new(),
            target_search: String::new(),
            target_popup_open: false,
            texture: None,
            texture_key: String::new(),
            dirty: true,
            covered: vec![],
            counts: (0, 0.),
            confirm_remove_scanners: false,
            coverage_circles: Vec::new(),
            scene_key: (0, 0, 0),
        }
    }
}
/// Scanner target choices: unique techs, alphabetical by display name,
/// filtered by a case-insensitive search over name and tech id.
fn scanner_targets<'a>(
    techs: impl Iterator<Item = &'a str>,
    name: impl Fn(&str) -> String,
    search: &str,
) -> Vec<(String, String)> {
    let query = search.trim().to_lowercase();
    let mut seen = BTreeSet::new();
    let mut targets: Vec<(String, String)> = techs
        .filter(|tech| !tech.is_empty() && seen.insert(*tech))
        .map(|tech| (tech.to_owned(), name(tech)))
        .filter(|(tech, label)| {
            query.is_empty()
                || label.to_lowercase().contains(&query)
                || tech.to_lowercase().contains(&query)
        })
        .collect();
    targets.sort_by(|a, b| {
        a.1.to_lowercase()
            .cmp(&b.1.to_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });
    targets
}

impl MapTools {
    /// Scanner placements for preferences, so they survive a restart
    /// like pins and plans already do.
    pub fn scanners_value(&self) -> Value {
        serde_json::json!({
            "enabled": self.enabled,
            "target": self.target,
            "placed": self.scanners,
        })
    }
    /// Restore placements saved by `scanners_value`. Invalid entries are
    /// dropped individually rather than discarding the whole set, and
    /// upgrade counts are clamped to the imported capacity ceiling the
    /// controls already enforce.
    pub fn restore_scanners(&mut self, value: &Value) {
        let Some(placed) = value["placed"].as_array() else {
            return;
        };
        self.scanners = placed
            .iter()
            .filter_map(|entry| serde_json::from_value::<Scanner>(entry.clone()).ok())
            .filter(|scanner| {
                scanner
                    .position
                    .iter()
                    .all(|axis| axis.is_finite() && axis.abs() < 1_000_000.)
            })
            .take(MAX_PERSISTED_SCANNERS)
            .map(|mut scanner| {
                scanner.range = scanner.range.min(100);
                scanner.speed = scanner.speed.min(100 - scanner.range);
                scanner
            })
            .collect();
        self.enabled = value["enabled"].as_bool().unwrap_or(false) && !self.scanners.is_empty();
        if let Some(target) = value["target"].as_str() {
            self.target = target.to_owned();
        }
        self.dirty = true;
    }
    /// Placed scanner range discs for the Scanner Coverage Grid.
    /// None means imported scanner rules are unavailable; Some with
    /// no entries means rules exist but no scanner is placed.
    pub fn scanner_coverage_circles(
        &mut self,
        ctx: &egui::Context,
    ) -> Option<Vec<([f32; 2], f32)>> {
        let data = load(&crate::storage::data_dir(), ctx);
        data.scan_rules(0, 0)?;
        self.coverage_circles = self
            .scanners
            .iter()
            .filter_map(|scanner| {
                data.scan_rules(scanner.range, scanner.speed)
                    .map(|(range, _)| ([scanner.position[0], scanner.position[2]], range))
            })
            .collect();
        Some(self.coverage_circles.clone())
    }
    pub fn cached_scanner_coverage_circles(&self) -> &[([f32; 2], f32)] {
        &self.coverage_circles
    }
    pub fn add(&mut self, position: [f32; 3]) {
        self.scanners.push(Scanner {
            position,
            range: 0,
            speed: 0,
        });
        self.placing = false;
        self.enabled = true;
        self.dirty = true;
    }
    /// Force the temperature overlay off, used when its section is
    /// hidden from Settings so nothing renders behind hidden controls.
    pub fn disable_temperature(&mut self) {
        self.temperature = false;
    }
    /// Force scanner coverage off, used when the Scanner
    /// import last failed so stale rules never draw.
    pub fn disable_scanner(&mut self) {
        self.enabled = false;
        self.placing = false;
    }
    pub fn scanner_controls(&mut self, ui: &mut egui::Ui, _meta: &atlas_core::Metadata) {
        let data = load(&crate::storage::data_dir(), ui.ctx());
        crate::ui_polish::collapsing_header(ui, "Scanner Room Coverage").show(ui, |ui| {
            if data.scan_rules(0, 0).is_none() {
                ui.weak("Import Scanner in Import Data.");
                return;
            }
            ui.checkbox(&mut self.enabled, "Show Scanner Coverage");
            if ui.button("Place Scanner on Map").clicked() {
                self.placing = true;
            }
            if self.placing {
                ui.label("Click a position on the 2D map.");
                if ui.button("Cancel Placement").clicked() {
                    self.placing = false
                }
            }
            let remove_all = ui.add_enabled(
                !self.scanners.is_empty(),
                crate::ui_polish::danger_button("Remove Scanners\u{2026}"),
            );
            if self.scanners.is_empty() {
                remove_all.disabled_hover_text_once("No scanners are placed.");
            } else if remove_all.clicked() {
                self.confirm_remove_scanners = true;
            }
            if self.confirm_remove_scanners {
                match crate::ui_polish::confirm_window(
                    ui.ctx(),
                    "Remove Scanners?",
                    &format!(
                        "Remove all {} placed scanners? This cannot be undone.",
                        self.scanners.len()
                    ),
                    "Remove Scanners",
                ) {
                    Some(true) => {
                        self.confirm_remove_scanners = false;
                        self.scanners.clear();
                        self.dirty = true;
                    }
                    Some(false) => self.confirm_remove_scanners = false,
                    None => {}
                }
            }
            // Alphabetical by display name and searchable: the raw tech list is
            // hundreds of entries in game-data order.
            if data.scanner.targets.is_empty() {
                ui.weak("Reimport Scanner to read scanner targets.");
            }
            let targets = scanner_targets(
                data.scanner.targets.iter().map(|tech| tech.as_str()),
                |tech| data.display_name(tech),
                &self.target_search,
            );
            let selected_target = if self.target.is_empty() {
                "Select resource / object".to_owned()
            } else {
                data.display_name(&self.target)
            };
            let target_popup = crate::ui_polish::combo_box_searchable(
                ui,
                "scanner-target",
                selected_target,
                |ui| {
                    let search = crate::ui_polish::search_field_clear_only(
                        ui,
                        &mut self.target_search,
                        "Search scanner targets…",
                    );
                    if !self.target_popup_open {
                        // Just opened: focus the search so typing lands in it.
                        search.request_focus();
                    }
                    ui.weak(format!("{} targets", targets.len()));
                    if search.changed() {
                        // Keep the popup open while typing.
                        ui.ctx().request_repaint();
                    }
                    // Enter picks the first match.
                    if search.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        && let Some((tech, _)) = targets.first()
                    {
                        self.target = tech.clone();
                        self.dirty = true;
                        ui.close();
                    }
                    crate::ui_polish::vertical_scroll_area()
                        .auto_shrink([false, false])
                        .max_height(crate::ui_polish::scaled_height(ui, 320.))
                        .show(ui, |ui| {
                            for (tech, name) in &targets {
                                if ui
                                    .selectable_value(&mut self.target, tech.clone(), name)
                                    .changed()
                                {
                                    self.dirty = true;
                                    ui.close();
                                }
                            }
                            if targets.is_empty() {
                                crate::ui_polish::empty_state(ui, "No matching scanner targets.");
                            }
                        });
                },
            );
            self.target_popup_open = target_popup.inner.is_some();
            let capacity = data.scanner.upgrade_slots.unwrap_or(0).min(100) as u32;
            if capacity == 0 {
                ui.weak("Reimport Scanner to read upgrade capacity.");
            }
            let mut remove = None;
            for (i, scanner) in self.scanners.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    scanner.range = scanner.range.min(capacity);
                    ui.horizontal(|ui| {
                        ui.label(format!("Scanner {}", i + 1));
                        if ui
                            .add(crate::ui_polish::danger_small_button("Remove"))
                            .clicked()
                        {
                            remove = Some(i);
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        for axis in 0..3 {
                            ui.label(["X", "Y", "Z"][axis]);
                            self.dirty |= ui
                                .add(egui::DragValue::new(&mut scanner.position[axis]).speed(1.))
                                .changed();
                        }
                    });
                    self.dirty |= crate::ui_polish::slider(
                        ui,
                        egui::Slider::new(&mut scanner.range, 0..=capacity).text("Range upgrades"),
                        "Range upgrades",
                        "100",
                    )
                    .changed();
                    self.dirty |= crate::ui_polish::slider(
                        ui,
                        egui::Slider::new(&mut scanner.speed, 0..=capacity - scanner.range)
                            .text("Speed upgrades"),
                        "Speed upgrades",
                        "100",
                    )
                    .changed();
                    scanner.speed = scanner.speed.min(capacity - scanner.range);
                    if let Some((range, seconds)) = data.scan_rules(scanner.range, scanner.speed) {
                        ui.weak(format!("{range:.0} m range, {seconds:.0}s scan interval"));
                    }
                });
            }
            if let Some(i) = remove {
                self.scanners.remove(i);
                self.dirty = true;
            }
            ui.label(format!(
                "Expected in coverage: {}",
                (self.counts.0 as f64 + self.counts.1 + 1e-7).floor() as u64
            ));
        });
    }
    pub fn temperature_controls(&mut self, ui: &mut egui::Ui, meta: &atlas_core::Metadata) {
        let data = load(&crate::storage::data_dir(), ui.ctx());
        if !data.temperature_available {
            self.temperature = false;
            crate::ui_polish::collapsing_header(ui, "Temperature")
                .id_salt("temperature-controls")
                .id_salt("temperature-unavailable")
                .show(ui, |ui| {
                    ui.weak("Import Temperature in Import Data.");
                });
            return;
        }
        crate::ui_polish::collapsing_header(ui, "Temperature").show(ui,|ui|{
   ui.checkbox(&mut self.temperature,"Temperature Overlay")
       .hover_text_once("Estimated water temperature at this layer's terrain height. Local heat sources and Perlin variation are excluded.");
   crate::ui_polish::slider(ui, egui::Slider::new(&mut self.hour,0.0..=24.).text("Time of day"), "Time of day", "24.00");
   crate::ui_polish::slider(ui, egui::Slider::new(&mut self.opacity,0.1..=0.9).text("Opacity"), "Opacity", "0.90");
   if let Some(a)=data.temperature["noise_amplitude"].as_f64(){ui.weak(format!("±{:.1}°C local variation",a/2.));}
   if data.temperature["depth"].as_array().is_none_or(|v|v.is_empty()){ui.weak("Environment curves unavailable.");}
   let (low, high) = temperature_scale(&data, meta.capabilities().subzero_temperatures);
   ui.horizontal(|ui|{ui.colored_label(temp_cold(),"Cold");ui.label(format!("{low:.0}°C to {high:.0}°C"));ui.colored_label(temp_hot(),"Hot");});
  });
    }
    #[allow(clippy::too_many_arguments)] // render entry point mirroring caller state
    pub fn paint(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        screen: impl Fn(f32, f32) -> Pos2,
        scale: f32,
        meta: &atlas_core::Metadata,
        map: &crate::maps::MapView,
        layer: atlas_core::MapLayer,
        objects: &[atlas_core::Placement],
        slots: &[atlas_core::Slot],
    ) {
        let data = load(&crate::storage::data_dir(), ctx);
        if self.temperature {
            let key = format!(
                "{}:{}:{}:{}:{}:{}",
                layer.index(),
                map.heights.as_ptr() as usize,
                map.heights.len(),
                self.hour.to_bits(),
                self.opacity.to_bits(),
                Arc::as_ptr(&data) as usize
            );
            if key != self.texture_key {
                let n = 192;
                let mut pixels = Vec::with_capacity(n * n);
                let baselines: Vec<_> = map
                    .names
                    .iter()
                    .map(|name| data.base_temperature(name))
                    .collect();
                for row in 0..n {
                    for col in 0..n {
                        let x = col * meta.width / n;
                        let y = (n - 1 - row) * meta.height / n;
                        let index = y * meta.width + x;
                        let value = map
                            .regions
                            .get(index)
                            .and_then(|r| baselines.get(*r as usize))
                            .copied()
                            .flatten();
                        let height = map.heights.get(index).copied().unwrap_or(f32::NAN);
                        if !height.is_finite() || value.is_none() {
                            pixels.push(Color32::TRANSPARENT);
                            continue;
                        }
                        let t = data.adjusted_temperature(
                            value.unwrap(),
                            (-height).max(0.),
                            self.hour / 24.,
                        );
                        let (low, high) =
                            temperature_scale(&data, meta.capabilities().subzero_temperatures);
                        let a = ((t - low) / (high - low)).clamp(0., 1.);
                        pixels.push(Color32::from_rgba_unmultiplied(
                            (35. + 220. * a) as u8,
                            (95. + 100. * (1. - (2. * a - 1.).abs())) as u8,
                            (230. - 210. * a) as u8,
                            (255. * self.opacity) as u8,
                        ));
                    }
                }
                self.texture = Some(ctx.load_texture(
                    "Planning temperature",
                    egui::ColorImage::new([n, n], pixels),
                    egui::TextureOptions::LINEAR,
                ));
                self.texture_key = key;
            }
            if let Some(texture) = &self.texture {
                painter.image(
                    texture.id(),
                    Rect::from_min_max(
                        screen(meta.origin[0], meta.origin[2] + meta.world_size),
                        screen(meta.origin[0] + meta.world_size, meta.origin[2]),
                    ),
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                    Color32::WHITE,
                );
            }
        }
        if !self.enabled {
            return;
        }
        let scene = (
            objects.as_ptr() as usize,
            slots.as_ptr() as usize,
            Arc::as_ptr(&data) as usize,
        );
        if self.dirty || self.scene_key != scene {
            let covered = |p: [f32; 3]| {
                self.scanners.iter().any(|s| {
                    data.scan_rules(s.range, s.speed)
                        .is_some_and(|(r, _)| distance_squared(p, s.position) <= r * r)
                })
            };
            let matching =
                scanner_matching_entities(&meta.types, &self.target, &data.scanner.target_entities);
            let candidates: BTreeMap<_, _> = meta
                .candidates
                .iter()
                .map(|(id, entries)| (id.parse::<u32>().unwrap_or(u32::MAX), entries.as_slice()))
                .collect();
            (self.covered, self.counts) =
                collect_scanner_covered(objects, slots, &matching, &candidates, covered);
            self.scene_key = scene;
            self.dirty = false;
        }
        for scanner in &self.scanners {
            if let Some((r, _)) = data.scan_rules(scanner.range, scanner.speed) {
                let center = screen(scanner.position[0], scanner.position[2]);
                painter.circle_filled(
                    center,
                    r * scale,
                    Color32::from_rgba_unmultiplied(65, 211, 223, 18),
                );
                painter.circle_stroke(center, r * scale, Stroke::new(1.5_f32, ACCENT()));
                painter.circle_filled(center, 4., Color32::WHITE);
            }
        }
        for (p, slot) in &self.covered {
            painter.circle_filled(
                screen(p[0], p[2]),
                if *slot { 1.5 } else { 2.5 },
                if *slot { GOLD() } else { GREEN() },
            );
        }
    }
}
pub fn distance_squared(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum()
}

#[derive(Clone, Debug)]
pub struct Forecast {
    pub stored: Vec<f32>,
    pub unmet: f32,
    pub generated: f32,
    /// Energy actually accepted by each generator, in slice order:
    /// generation that filled its own storage or met demand drained
    /// from it. Output wasted at a full generator is excluded, so
    /// reactor entries are fuel energy burned.
    pub accepted: Vec<f32>,
    pub final_charges: Vec<f32>,
    pub used: f32,
    pub first_empty: Option<f32>,
}
/// Smooth sunrise-to-sunset daylight estimate. This is an effective
/// daylight factor, not exact local light, biome sunlight or weather.
pub(crate) fn daylight_factor(phase: f32, rise: f32, set: f32) -> f32 {
    if phase > rise && phase < set && set > rise {
        (std::f32::consts::PI * (phase - rise) / (set - rise))
            .sin()
            .clamp(0., 1.)
    } else {
        0.
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeneratorForecast {
    pub capacity: f32,
    pub constant: f32,
    pub solar: f32,
    /// Total loaded fuel energy; generation stops when the energy
    /// accepted into this generator's own storage reaches it, which
    /// is how reactor fuel is consumed in game. None is unfuelled
    /// generation (solar, thermal) or an unchosen fuel amount.
    pub fuel_energy: Option<f32>,
}
/// Integrate energy in game seconds. Each generator fills only its
/// own storage; demand then drains generators in slice order. Solar
/// uses a smooth daylight profile, not an exact weather model.
#[allow(clippy::too_many_arguments)] // simulation inputs are independent scalars
pub fn forecast_generators(
    generators: &[GeneratorForecast],
    demand: f32,
    initial: f32,
    start: f32,
    days: u32,
    day_seconds: f32,
    rise: f32,
    set: f32,
) -> Forecast {
    let charges: Vec<f32> = generators
        .iter()
        .map(|generator| {
            (generator.capacity.max(0.) * initial.clamp(0., 1.))
                .clamp(0., generator.capacity.max(0.))
        })
        .collect();
    forecast_generators_from_charges(
        generators,
        demand,
        &charges,
        start,
        days,
        day_seconds,
        rise,
        set,
    )
}

#[allow(clippy::too_many_arguments)] // simulation inputs are independent scalars
pub fn forecast_generators_from_charges(
    generators: &[GeneratorForecast],
    demand: f32,
    initial_charges: &[f32],
    start: f32,
    days: u32,
    day_seconds: f32,
    rise: f32,
    set: f32,
) -> Forecast {
    let steps = 240 * days as usize;
    let dt = day_seconds / 240.;
    let mut stored: Vec<f32> = generators
        .iter()
        .enumerate()
        .map(|(index, generator)| {
            initial_charges
                .get(index)
                .copied()
                .unwrap_or(0.)
                .clamp(0., generator.capacity.max(0.))
        })
        .collect();
    let mut fuel_left: Vec<Option<f32>> = generators
        .iter()
        .map(|generator| generator.fuel_energy.map(|energy| energy.max(0.)))
        .collect();
    let mut out = Forecast {
        stored: vec![stored.iter().sum()],
        unmet: 0.,
        generated: 0.,
        accepted: vec![0.; generators.len()],
        final_charges: Vec::new(),
        used: 0.,
        first_empty: None,
    };
    for step in 0..steps {
        let phase = (start + (step as f32 + 0.5) / 240.).rem_euclid(1.);
        let daylight = daylight_factor(phase, rise, set);
        let mut remaining = demand.max(0.) * dt;
        out.used += remaining;
        for (index, (generator, charge)) in generators.iter().zip(&mut stored).enumerate() {
            let production = (generator.constant + generator.solar * daylight).max(0.);
            // Loaded fuel caps the energy this generator can still
            // accept into its own storage; output wasted at full
            // storage does not burn fuel.
            let produced = match fuel_left[index] {
                Some(left) => (production * dt).min(left),
                None => production * dt,
            };
            out.generated += produced;
            let before = *charge;
            // Generation and demand are simultaneous within a step:
            // a full generator whose output covers the demand drained
            // from it stays full, while unused output above its own
            // capacity is still wasted rather than filling another.
            let available = *charge + produced;
            let drained = remaining.min(available);
            remaining -= drained;
            *charge = (available - drained).clamp(0., generator.capacity.max(0.));
            let accepted = (*charge - before + drained).max(0.);
            out.accepted[index] += accepted;
            if let Some(left) = &mut fuel_left[index] {
                *left = (*left - accepted).max(0.);
            }
        }
        if remaining > 0. {
            out.unmet += remaining;
            if out.first_empty.is_none() {
                out.first_empty = Some(step as f32 * dt);
            }
        }
        out.stored.push(stored.iter().sum());
    }
    out.final_charges = stored;
    out
}
pub struct PowerSimulation {
    initial: f32,
    start: f32,
    days: u32,
}
impl Default for PowerSimulation {
    fn default() -> Self {
        Self {
            initial: 1.,
            start: 12.,
            days: 2,
        }
    }
}
impl PowerSimulation {
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Data,
        networks: &[(
            String,
            crate::base_planner_energy::Summary,
            crate::base_planner_energy::Summary,
        )],
    ) {
        crate::ui_polish::collapsing_header(ui, "Day and Night Power Simulation").show(ui, |ui| {
            let Some(seconds) = data.day["seconds"].as_f64().filter(|v| *v > 0.) else {
                ui.weak("Import the Tools section in Import data.");
                return;
            };
            let (Some(rise), Some(set)) =
                (data.day["sunrise"].as_f64(), data.day["sunset"].as_f64())
            else {
                ui.weak("Day/night timing unavailable.");
                return;
            };
            crate::ui_polish::slider(
                ui,
                egui::Slider::new(&mut self.initial, 0.0..=1.).text("Starting charge"),
                "Starting charge",
                "1.00",
            );
            crate::ui_polish::slider(
                ui,
                egui::Slider::new(&mut self.start, 0.0..=24.).text("Start time"),
                "Start time",
                "24.00",
            );
            crate::ui_polish::slider(
                ui,
                egui::Slider::new(&mut self.days, 1..=10).text("Game days"),
                "Game days",
                "10",
            );
            ui.weak("Solar \u{2013} Smooth Daylight Profile");
            for (name, dark, light) in networks {
                ui.strong(name);
                let generators: Vec<GeneratorForecast> = dark
                    .generators
                    .iter()
                    .map(|generator| {
                        let light_production = light
                            .generators
                            .iter()
                            .find(|candidate| candidate.id == generator.id)
                            .map_or(generator.production, |candidate| candidate.production);
                        GeneratorForecast {
                            capacity: generator.capacity.unwrap_or(0.),
                            constant: generator.production,
                            solar: (light_production - generator.production).max(0.),
                            fuel_energy: if generator.fuel.is_empty() || generator.fuel_items == 0 {
                                None
                            } else {
                                data.fuels
                                    .get(&generator.kind)
                                    .and_then(|fuels| fuels.get(&generator.fuel))
                                    .map(|energy| *energy as f32 * generator.fuel_items as f32)
                            },
                        }
                    })
                    .collect();
                let result = forecast_generators(
                    &generators,
                    dark.consumption,
                    self.initial,
                    self.start / 24.,
                    self.days,
                    seconds as f32,
                    rise as f32,
                    set as f32,
                );
                let max = light.capacity.max(1.);
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 90.),
                    egui::Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(
                    rect,
                    crate::ui_polish::BAR_RADIUS,
                    crate::ui_polish::TEXT_EDIT_FILL(),
                );
                let points: Vec<_> = result
                    .stored
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        Pos2::new(
                            rect.left()
                                + rect.width() * i as f32 / (result.stored.len() - 1).max(1) as f32,
                            rect.bottom() - rect.height() * (v / max),
                        )
                    })
                    .collect();
                painter.add(egui::Shape::line(points, Stroke::new(1.5_f32, ACCENT())));
                ui.label(format!(
                    "Stored: {:.0} to {} / {}",
                    result.stored[0],
                    crate::format::power(*result.stored.last().unwrap_or(&0.)),
                    crate::format::power(light.capacity)
                ));
                if let Some(t) = result.first_empty {
                    ui.colored_label(
                        RED(),
                        format!(
                            "Insufficient Power After {} of Unpaused Play, {} Unmet",
                            crate::format::duration_seconds(t),
                            crate::format::power(result.unmet)
                        ),
                    );
                } else {
                    ui.colored_label(GREEN(), "No Power Shortage in This Forecast");
                }
                if !dark.unknown.is_empty() || !light.unknown.is_empty() {
                    ui.colored_label(
                        GOLD(),
                        "Incomplete: Some Components Have Missing Power Rules.",
                    );
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn scanner_covered_points_are_not_capped_before_the_centre() {
        // More placed objects than the old 5000-point cap, then a
        // slot at the scanner centre: every point must survive, at
        // each imported range increment (300 m + 50 m per upgrade).
        let objects: Vec<_> = (0..6000)
            .map(|i| atlas_core::Placement {
                position: [i as f32 * 0.01, 0., 0.],
                entity: 1,
                source: 0,
            })
            .collect();
        let slots = [atlas_core::Slot {
            position: [0., 0., 0.],
            biome: 7,
            mask: 1,
            density: 1.,
            source: 0,
        }];
        let matching = BTreeSet::from([1]);
        let candidate = [atlas_core::Candidate {
            entity: 1,
            count: 1,
            weight: 1.,
            slot: 0,
        }];
        let candidates = BTreeMap::from([(7, candidate.as_slice())]);
        for range in [300., 350., 400., 450., 500.] {
            let (points, counts) =
                collect_scanner_covered(&objects, &slots, &matching, &candidates, |p| {
                    distance_squared(p, [0.; 3]) <= range * range
                });
            assert_eq!(points.len(), 6001, "range {range}");
            assert_eq!(points.last(), Some(&([0., 0., 0.], true)));
            assert_eq!(counts.0, 6000);
            assert!(counts.1 > 0.);
        }
    }
    #[test]
    fn scanner_target_includes_large_deposit_override_entities() {
        // DrillableCopper's own tech differs, but its
        // ResourceTracker override registers it as Copper.
        let types = [
            atlas_core::Entity {
                id: "small-copper".into(),
                name: "Copper ore".into(),
                prefab: "copper.prefab".into(),
                tech: "Copper".into(),
            },
            atlas_core::Entity {
                id: "large-copper".into(),
                name: "Copper ore".into(),
                prefab: "DrillableCopper.prefab".into(),
                tech: "DrillableCopper".into(),
            },
            atlas_core::Entity {
                id: "large-titanium".into(),
                name: "Titanium".into(),
                prefab: "DrillableTitanium.prefab".into(),
                tech: "DrillableTitanium".into(),
            },
        ];
        let target_entities = BTreeMap::from([
            ("large-copper".to_owned(), vec!["Copper".to_owned()]),
            ("large-titanium".to_owned(), vec!["Titanium".to_owned()]),
        ]);
        assert_eq!(
            scanner_matching_entities(&types, "Copper", &target_entities),
            BTreeSet::from([0, 1])
        );
    }
    #[test]
    fn item_icons_ignore_reserved_ui_keys() {
        let icon = format!("crafting-icons/{}.png", "a".repeat(64));
        let mut values: Vec<Arc<Value>> = (0..9).map(|_| Arc::new(Value::Null)).collect();
        values[0] = Arc::new(json!({"schema_version": 1}));
        values[5] = Arc::new(
            json!({"__ui__/default": icon.clone(), "__ui__/hand": "../bad.png", "ReactorRod": icon, "reactorrod": format!("crafting-icons/{}.png", "b".repeat(64)), "Other": "../bad.png"}),
        );
        let mut revisions = [0; 9];
        revisions[5] = 7;
        let data = build(&values, &revisions).unwrap();
        assert_eq!(data.item_icon("__ui__/default"), None);
        assert_eq!(data.ui_icon("default"), Some(icon.as_str()));
        assert_eq!(data.ui_icon("hand"), None);
        assert_eq!(data.item_icon("ReactorRod"), Some(icon.as_str()));
        assert_eq!(data.item_icon("REACTORROD"), None);
        assert_eq!(data.item_icon("Missing"), None);
        assert_eq!(data.icons_revision, 7);
    }
    #[test]
    fn combined_unlock_shows_required_blueprint_source_labels() {
        let mut data = Data::default();
        data.default_blueprints.push("Free".into());
        data.blueprints.insert(
            "ScanPart".into(),
            vec![BlueprintRoute {
                kind: "scan".into(),
                tech: "ScanPartFragment".into(),
                is_fragment: Some(true),
                ..Default::default()
            }],
        );
        data.blueprints.insert(
            "Combo".into(),
            vec![BlueprintRoute {
                kind: "compound".into(),
                requires: vec!["Free".into(), "ScanPart".into(), "Combo".into()],
                ..Default::default()
            }],
        );
        data.blueprints.insert(
            "EmptyCombo".into(),
            vec![BlueprintRoute {
                kind: "compound".into(),
                ..Default::default()
            }],
        );
        data.build_indexes();
        let shown = data.source_labels("Combo");
        assert_eq!(
            shown,
            vec![
                "Compound: Free (Default)".to_owned(),
                "Compound: ScanPart (Scan Fragments)".to_owned(),
            ]
        );
        assert!(data.source_labels("EmptyCombo").is_empty());
        // Two required blueprints unlocked the same way both stay
        // listed: de-duplication is by blueprint and source.
        data.blueprints.insert(
            "ScanPart2".into(),
            vec![BlueprintRoute {
                kind: "scan".into(),
                tech: "ScanPart2Fragment".into(),
                is_fragment: Some(true),
                ..Default::default()
            }],
        );
        data.blueprints.insert(
            "Combo2".into(),
            vec![BlueprintRoute {
                kind: "compound".into(),
                requires: vec!["ScanPart".into(), "ScanPart2".into()],
                ..Default::default()
            }],
        );
        data.build_indexes();
        assert_eq!(
            data.source_labels("Combo2"),
            vec![
                "Compound: ScanPart (Scan Fragments)".to_owned(),
                "Compound: ScanPart2 (Scan Fragments)".to_owned(),
            ]
        );
    }
    #[test]
    fn non_scan_blueprint_routes_show_method_and_status_not_progress() {
        let data = Data::default();
        let save = json!({});
        let databox = BlueprintRoute {
            kind: "location".into(),
            name: Some("Aurora".into()),
            ..Default::default()
        };
        assert_eq!(
            blueprint_method_summary(&data, Some(&save), false, &databox, 2).as_deref(),
            Some("Databox: Aurora, 2 Locations \u{2013} Not Unlocked")
        );
        assert_eq!(
            blueprint_method_summary(&data, Some(&save), true, &databox, 1).as_deref(),
            Some("Databox: Aurora \u{2013} Unlocked")
        );
        let scan = BlueprintRoute {
            kind: "scan".into(),
            tech: "PartFragment".into(),
            count: Some(3),
            ..Default::default()
        };
        assert_eq!(
            blueprint_method_summary(&data, Some(&save), false, &scan, 1),
            None
        );
        let other = BlueprintRoute {
            kind: "analysis".into(),
            tech: "Thing".into(),
            ..Default::default()
        };
        assert_eq!(
            blueprint_method_summary(&data, None, false, &other, 1).as_deref(),
            Some("Analysis: Thing \u{2013} Save Not Loaded")
        );
    }
    #[test]
    fn future_planning_schema_is_rejected_but_absent_means_not_imported() {
        assert!(validate(0, &json!({"schema_version": 1})).is_ok());
        // Absent/0 is the not-imported state the UI offers an import for.
        assert!(validate(0, &json!({})).is_ok());
        assert!(validate(0, &Value::Null).is_ok());
        let error = validate(0, &json!({"schema_version": 2})).unwrap_err();
        assert!(error.contains("blueprint-rules.json"), "{error}");
        // A future-schema part degrades alone instead of
        // blocking the whole load.
        let data = build(&[Arc::new(json!({"schema_version": 2}))], &[0]).unwrap();
        assert!(!data.blueprint_available);
        let absent: Vec<Arc<Value>> = (0..11).map(|_| Arc::new(Value::Null)).collect();
        let data = build(&absent, &[0; 11]).unwrap();
        assert_eq!(data.schema_version, 0);
        assert!(!data.blueprint_available && !data.fuel_power_available);
        // One split part alone loads; the rest degrade in place.
        let mut values = absent.clone();
        values[3] = Arc::new(json!({"schema_version":1,"fuels":{"bioreactor":{"Fuel":100}}}));
        let data = build(&values, &[0; 11]).unwrap();
        assert!(data.fuel_power_available && !data.blueprint_available);
        assert_eq!(data.fuels["bioreactor"]["Fuel"], 100.);
    }
    #[test]
    fn blueprint_grouping_duplicates_only_by_unlock_type() {
        let mut data = Data::default();
        data.default_blueprints.push("Part".into());
        data.blueprints.insert(
            "Part".into(),
            vec![
                BlueprintRoute {
                    kind: "scan".into(),
                    tech: "PartFragment".into(),
                    is_fragment: Some(true),
                    ..Default::default()
                },
                BlueprintRoute {
                    kind: "location".into(),
                    ..Default::default()
                },
                BlueprintRoute {
                    kind: "location".into(),
                    ..Default::default()
                },
            ],
        );
        data.categories
            .insert("Part".into(), "Fabricator: Personal".into());
        let all = vec!["Part".to_string()];
        let unlock = data.grouped(&all, "unlock", |_| false);
        assert_eq!(unlock.len(), 3);
        assert!(unlock.iter().all(|(_, techs)| techs.len() == 1));
        assert_eq!(data.sources("Part").len(), 3);
        let construction = data.grouped(&all, "construction", |_| false);
        assert_eq!(
            construction,
            vec![("Fabricator: Personal".into(), all.clone())]
        );
    }
    #[test]
    fn blueprint_indexes_are_built_once_at_load() {
        let values = vec![
            std::sync::Arc::new(serde_json::json!({
                "schema_version": 1,
                "tech_ids": {"Part": 7, "Free": 8},
                "names": {"Part": "Battery charger", "Free": "Battery charger"},
                "default_blueprints": ["Free"],
                "blueprints": {"Part": [{"kind": "scan", "tech": "PartFragment", "is_fragment": true}]}
            })),
            std::sync::Arc::new(serde_json::json!([])),
        ];
        let data = build(&values, &[1, 1]).unwrap();
        assert_eq!(data.all_blueprints.len(), 2);
        assert!(data.default_set.contains("Free"));
        assert_eq!(data.sources("Part"), vec![BlueprintSource::FragmentScan]);
        // Duplicate names get their localised source in the
        // label; PartFragment has no localised name here, so the
        // label stays plain rather than showing the raw TechType.
        // Search still matches label or tech without rebuilding
        // text per frame.
        assert_eq!(data.blueprint_label("Part"), "Battery charger");
        assert!(data.blueprint_matches("Part", "battery"));
        assert!(data.blueprint_matches("Part", "part"));
        assert!(!data.blueprint_matches("Part", "seamoth"));
        let save = serde_json::json!({"known_tech": [7]});
        let known_ids = Data::known_ids(Some(&save));
        assert!(data.known_with(&known_ids, "Part"));
        assert!(data.known_with(&known_ids, "Free"));
    }
    #[test]
    fn cross_link_reveals_the_first_group_containing_the_blueprint() {
        let groups = vec![
            ("Scan Fragments".to_owned(), vec!["Seamoth".to_owned()]),
            (
                "Story Event".to_owned(),
                vec!["Seamoth".to_owned(), "Prawn".to_owned()],
            ),
        ];
        assert_eq!(reveal_group(&groups, "Seamoth"), Some("Scan Fragments"));
        assert_eq!(reveal_group(&groups, "Prawn"), Some("Story Event"));
        assert_eq!(reveal_group(&groups, "Missing"), None);
        let mut tools = Tools::default();
        tools.select_blueprint("Seamoth".into());
        assert!(tools.reveal_selected);
        assert!(tools.search.is_empty());
    }
    #[test]
    fn fragment_mesh_parses_atlas3d1() {
        let mut bytes = b"ATLAS3D1".to_vec();
        bytes.extend(3u32.to_le_bytes());
        bytes.extend(3u32.to_le_bytes());
        bytes.extend([0f32; 6].iter().flat_map(|v| v.to_le_bytes()));
        for vertex in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
            for value in vertex.iter().chain([0f32, 0., 1.].iter()) {
                bytes.extend((*value).to_le_bytes());
            }
        }
        for index in [0u32, 1, 2] {
            bytes.extend(index.to_le_bytes());
        }
        let mesh = FragmentMesh::parse(&bytes).unwrap();
        assert_eq!(mesh.positions.len(), 3);
        assert!(FragmentMesh::parse(b"nope").is_none());
    }
    #[test]
    fn fragment_mesh_rejects_non_finite_normals_and_normalises() {
        let build = |normal: [f32; 3]| {
            let mut bytes = b"ATLAS3D1".to_vec();
            bytes.extend(3u32.to_le_bytes());
            bytes.extend(3u32.to_le_bytes());
            bytes.extend([0f32; 6].iter().flat_map(|v| v.to_le_bytes()));
            for vertex in [[0f32, 0., 0.], [1., 0., 0.], [0., 1., 0.]] {
                for value in vertex.iter().chain(normal.iter()) {
                    bytes.extend((*value).to_le_bytes());
                }
            }
            for index in [0u32, 1, 2] {
                bytes.extend(index.to_le_bytes());
            }
            bytes
        };
        assert!(FragmentMesh::parse(&build([0., 0., f32::NAN])).is_none());
        assert!(FragmentMesh::parse(&build([f32::INFINITY, 0., 0.])).is_none());
        let mesh = FragmentMesh::parse(&build([0., 0., 5.])).unwrap();
        assert_eq!(mesh.normals[0], [0., 0., 1.]);
    }
    #[test]
    fn fragment_normals_rotate_as_directions_not_points() {
        let rotation = PreviewRotation::new(std::f32::consts::FRAC_PI_2, 0.);
        // A direction is unaffected by where the mesh centre sits:
        // rotating +Z by a quarter turn of yaw gives -X.
        let dir = rotation.dir([0., 0., 1.]);
        assert!((dir[0] + 1.).abs() < 1e-6 && dir[2].abs() < 1e-6, "{dir:?}");
        let point = rotation.point([10., 0., 11.], [10., 0., 10.]);
        assert!(
            (point[0] + 1.).abs() < 1e-6 && point[2].abs() < 1e-6,
            "{point:?}"
        );
    }
    #[test]
    fn fragment_preview_stride_caps_triangles() {
        assert_eq!(preview_stride(0), 1);
        assert_eq!(preview_stride(6000), 1);
        assert_eq!(preview_stride(6001), 2);
        assert_eq!(preview_stride(11999), 2);
        assert_eq!(preview_stride(12001), 3);
        for faces in [1usize, 5999, 6001, 11999, 54321] {
            assert!(faces.div_ceil(preview_stride(faces)) <= 6000);
        }
    }
    #[test]
    fn fragment_mesh_paths_are_confined_and_reads_capped() {
        let root = Path::new("/data");
        assert_eq!(
            fragment_mesh_path(root, "seamoth.bin"),
            Some(root.join("fragment-models/seamoth.bin"))
        );
        assert!(fragment_mesh_path(root, "sub/seamoth.bin").is_some());
        for bad in ["", "../secret.bin", "sub/../../secret.bin", "/etc/passwd"] {
            assert!(fragment_mesh_path(root, bad).is_none(), "{bad}");
        }
        let path = std::env::temp_dir().join(format!("atlas-fragment-cap-{}", std::process::id()));
        std::fs::write(&path, [0u8; 32]).unwrap();
        assert_eq!(read_capped(&path, 32).map(|b| b.len()), Some(32));
        assert!(read_capped(&path, 31).is_none());
        let stamp = file_stamp(&path);
        assert!(stamp.is_some());
        std::fs::write(&path, [0u8; 48]).unwrap();
        assert_ne!(file_stamp(&path), stamp);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(file_stamp(&path), None);
    }
    #[test]
    fn fragment_index_lists_every_variant_including_omitted() {
        let grouped = fragment_variants(&json!({
            "models": [
                {"tech": "SeamothFragment", "name": "Seamoth fragment", "variant": "Seamoth fragment 2", "mesh": "b.bin", "prefab": "WorldEntities/Fragments/SeamothFragment2.prefab", "class_id": "b"},
                {"tech": "SeamothFragment", "name": "Seamoth fragment", "variant": "Seamoth fragment", "mesh": "a.bin", "prefab": "WorldEntities/Fragments/SeamothFragment.prefab", "class_id": "a"},
                {"tech": "OldFragment", "name": "Old fragment", "mesh": "old.bin"}
            ],
            "omitted": [
                {"tech": "SeamothFragment", "name": "Seamoth fragment", "variant": "Seamoth fragment 3", "prefab": "WorldEntities/Fragments/SeamothFragment3.prefab", "class_id": "c", "reason": "No static renderer mesh recovered"},
                {"tech": "SeamothFragment", "name": "Seamoth fragment", "variant": "Seamoth fragment", "prefab": "WorldEntities/Fragments/SeamothFragment.prefab", "class_id": "a", "reason": "duplicate"}
            ]
        }));
        let variants = &grouped["SeamothFragment"];
        assert_eq!(
            variants
                .iter()
                .map(|v| v.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Seamoth fragment",
                "Seamoth fragment 2",
                "Seamoth fragment 3"
            ]
        );
        assert_eq!(variants[0].mesh.as_deref(), Some("a.bin"));
        assert!(variants[2].mesh.is_none());
        assert!(variants[2].reason.is_some());
        assert_eq!(grouped["OldFragment"].len(), 1);
        assert_eq!(grouped["OldFragment"][0].label, "Old fragment");
    }
    #[test]
    fn duplicate_blueprint_names_show_unlock_source() {
        let mut data = Data::default();
        data.names
            .insert("ChargerA".into(), "Battery charger".into());
        data.names
            .insert("ChargerB".into(), "Battery charger".into());
        data.names
            .insert("Fragment".into(), "Battery charger fragment".into());
        data.blueprints.insert(
            "ChargerA".into(),
            vec![BlueprintRoute {
                kind: "scan".into(),
                tech: "Fragment".into(),
                ..Default::default()
            }],
        );
        assert_eq!(
            blueprint_label(&data, "ChargerA", true),
            "Battery charger (Battery charger fragment)"
        );
        // No route source: plain name, never the raw TechType.
        assert_eq!(blueprint_label(&data, "ChargerB", true), "Battery charger");
        // A source with no localised name is just as raw.
        data.blueprints.insert(
            "ChargerB".into(),
            vec![BlueprintRoute {
                kind: "scan".into(),
                tech: "UnlocalisedFragment".into(),
                ..Default::default()
            }],
        );
        assert_eq!(blueprint_label(&data, "ChargerB", true), "Battery charger");
        assert_eq!(blueprint_label(&data, "ChargerA", false), "Battery charger");
    }
    #[test]
    fn legacy_localized_blueprint_routes_remap_to_canonical_tech() {
        // Localized display names keyed some event routes;
        // dropping them hid Lifepod 17's PDA blueprint listing.
        let mut data: Data = serde_json::from_value(json!({
            "tech_ids": {"Constructor": 1, "BaseBioReactor": 2, "Bioreactor": 3,
                         "FiltrationMachine": 4, "BaseFiltrationMachine": 5},
            "names": {"Constructor": "Mobile vehicle bay",
                      "BaseBioReactor": "Bioreactor",
                      "Bioreactor": "Deprecated",
                      "FiltrationMachine": "Water filtration machine",
                      "BaseFiltrationMachine": "Water filtration machine"},
            "blueprints": {
                "Constructor": [{"kind": "scan", "tech": "ConstructorFragment"}],
                "Mobile vehicle bay": [{"kind": "event", "id": "LifepodSeaglide",
                                        "name": "Lifepod 17 Crew Log"}],
                "Bioreactor": [{"kind": "event", "id": "LifepodSeaglide",
                                "name": "Lifepod 17 Crew Log"}],
                "Water filtration machine": [{"kind": "event", "id": "Wreck",
                                              "name": "Wreck log"}]
            }
        }))
        .unwrap();
        data.remap_legacy_blueprints();
        data.build_indexes();
        assert!(!data.blueprints.contains_key("Mobile vehicle bay"));
        assert!(
            data.blueprints["Constructor"]
                .iter()
                .any(|r| r.kind == "event" && r.id == "LifepodSeaglide")
        );
        assert!(
            data.blueprints["BaseBioReactor"]
                .iter()
                .any(|r| r.kind == "event" && r.id == "LifepodSeaglide")
        );
        // Ambiguous label: dropped rather than guessed.
        assert!(!data.blueprints.contains_key("Water filtration machine"));
        assert_eq!(
            data.resolve_tech("Mobile vehicle bay").as_deref(),
            Some("Constructor")
        );
        assert_eq!(data.resolve_tech("Water filtration machine"), None);
        assert_eq!(
            data.resolve_tech("Constructor").as_deref(),
            Some("Constructor")
        );
    }
    #[test]
    fn blueprint_unused_means_legacy_only_or_no_unlock_route() {
        let mut data: Data = serde_json::from_value(json!({
            "default_blueprints": ["DefaultThing"],
            "blueprints": {
                "ScannedThing": [{"kind": "scan", "tech": "Fragment"}],
                "ListedThing": [{"kind": "event", "id": "Log", "mode": 0}],
                "GrantedThing": [{"kind": "event", "id": "Terminal", "mode": 1}],
                "LegacyThing": [{"kind": "scan", "tech": "LegacyFragment"}]
            }
        }))
        .unwrap();
        data.categories
            .insert("LegacyThing".into(), "Legacy Recipes".into());
        data.build_indexes();
        let incomplete = crate::reachability::Evidence::default();
        assert!(!data.blueprint_is_unused_with("DefaultThing", &incomplete));
        assert!(!data.blueprint_is_unused_with("ScannedThing", &incomplete));
        assert!(!data.blueprint_is_unused_with("GrantedThing", &incomplete));
        assert!(data.blueprint_is_unused_with("ListedThing", &incomplete));
        assert!(data.blueprint_is_unused_with("LegacyThing", &incomplete));
        // With complete reachability evidence a route record is
        // not enough: ScannedThing's fragment is placed nowhere,
        // so its blueprint is unused, while reachable default and
        // granted routes stay used. Incomplete evidence (the
        // default above) hides nothing on route presence alone.
        let evidence = crate::reachability::Evidence::complete_for_test(
            &[],
            &[],
            &[],
            &["DefaultThing", "GrantedThing"],
        );
        assert!(!data.blueprint_is_unused_with("DefaultThing", &evidence));
        assert!(data.blueprint_is_unused_with("ScannedThing", &evidence));
        assert!(!data.blueprint_is_unused_with("GrantedThing", &evidence));
        assert!(data.blueprint_is_unused_with("ListedThing", &evidence));
        assert!(data.blueprint_is_unused_with("LegacyThing", &evidence));
        // Universe: neither toggle shows used rows plus a
        // cross-linked unused selection; Show Unused adds every
        // unused row; Show Only Unused lists unused rows only,
        // with no selected used row leaking in.
        assert!(blueprint_in_universe(
            &data,
            &incomplete,
            false,
            false,
            "",
            "ScannedThing"
        ));
        assert!(!blueprint_in_universe(
            &data,
            &incomplete,
            false,
            false,
            "",
            "LegacyThing"
        ));
        assert!(blueprint_in_universe(
            &data,
            &incomplete,
            false,
            false,
            "LegacyThing",
            "LegacyThing"
        ));
        assert!(blueprint_in_universe(
            &data,
            &incomplete,
            true,
            false,
            "",
            "ScannedThing"
        ));
        assert!(blueprint_in_universe(
            &data,
            &incomplete,
            true,
            false,
            "",
            "LegacyThing"
        ));
        assert!(!blueprint_in_universe(
            &data,
            &incomplete,
            true,
            true,
            "ScannedThing",
            "ScannedThing"
        ));
        assert!(blueprint_in_universe(
            &data,
            &incomplete,
            true,
            true,
            "",
            "LegacyThing"
        ));
    }
    #[test]
    fn blueprint_search_covers_source_location_and_event() {
        let mut data: Data = serde_json::from_value(json!({
            "names": {"Part": "Test part", "Fragment": "Part fragment"},
            "blueprints": {
                "Part": [
                    {"kind": "scan", "tech": "Fragment", "count": 2},
                    {"kind": "location", "id": "box-1", "name": "Wreck near the Aurora"},
                    {"kind": "event", "id": "LifepodSeaglide", "name": "Lifepod 17 log", "mode": 0}
                ]
            }
        }))
        .unwrap();
        data.categories
            .insert("Part".into(), "Fabricator: Personal".into());
        data.build_indexes();
        for query in [
            "scan fragments",
            "data box",
            "wreck near the aurora",
            "lifepod 17",
            "lifepodseaglide",
            "pda listing",
            "fabricator: personal",
            "part fragment",
        ] {
            assert!(data.blueprint_matches("Part", query), "{query}");
        }
        assert!(!data.blueprint_matches("Part", "seamoth"));
    }
    #[test]
    fn missing_scan_time_is_unknown_not_zero() {
        assert_eq!(scan_time_label(None), "Scan Time Unknown");
        assert_eq!(scan_time_label(Some(0.)), "Scan Time Unknown");
        assert_eq!(scan_time_label(Some(3.04)), "3.0s per Scan");
        assert!(is_pda_listing(&BlueprintRoute {
            kind: "event".into(),
            mode: Some(0),
            ..Default::default()
        }));
        assert!(!is_pda_listing(&BlueprintRoute {
            kind: "event".into(),
            mode: Some(1),
            ..Default::default()
        }));
    }
    #[test]
    fn temperature_scale_goes_negative_for_below_zero() {
        let data: Data =
            serde_json::from_value(json!({"temperature":{"biomes":{"ice":-4,"vent":60}}})).unwrap();
        assert_eq!(temperature_scale(&data, false), (0., 100.));
        assert_eq!(temperature_scale(&data, true), (-10., 100.));
        let colder: Data =
            serde_json::from_value(json!({"temperature":{"biomes":{"ice":-23}}})).unwrap();
        assert_eq!(temperature_scale(&colder, true), (-30., 100.));
        assert_eq!(temperature_scale(&Data::default(), true), (-10., 100.));
    }
    #[test]
    fn scanner_placements_roundtrip_and_invalid_entries_drop() {
        let mut tools = MapTools::default();
        tools.restore_scanners(&json!({
            "enabled": true,
            "target": "titanium",
            "placed": [
                {"position": [10.0, -20.0, 30.0], "range": 2, "speed": 1},
                {"position": [1e9, 0.0, 0.0], "range": 0, "speed": 0},
                {"position": "garbage"},
                {"position": [0.0, 0.0, 0.0], "range": 500, "speed": 500}
            ]
        }));
        assert!(tools.enabled);
        assert_eq!(tools.target, "titanium");
        assert_eq!(tools.scanners.len(), 2);
        assert_eq!(tools.scanners[0].position, [10.0, -20.0, 30.0]);
        // Upgrade counts clamp to the same ceiling the controls enforce.
        assert_eq!((tools.scanners[1].range, tools.scanners[1].speed), (100, 0));
        let saved = tools.scanners_value();
        let mut restored = MapTools::default();
        restored.restore_scanners(&saved);
        assert_eq!(restored.scanners_value(), saved);
        // No placements: coverage cannot stay enabled.
        let mut empty = MapTools::default();
        empty.restore_scanners(&json!({"enabled": true, "placed": []}));
        assert!(!empty.enabled);
    }
    #[test]
    fn scanner_targets_alphabetical_and_searchable() {
        let names = [
            ("zinc", "Zinc"),
            ("titanium", "Titanium"),
            ("acid", "Acid mushroom"),
            ("titanium", "Titanium"),
            ("", ""),
        ];
        let name = |tech: &str| {
            names
                .iter()
                .find(|(t, _)| *t == tech)
                .map_or_else(|| tech.to_owned(), |(_, n)| (*n).to_owned())
        };
        let all = scanner_targets(names.iter().map(|(t, _)| *t), name, "");
        assert_eq!(
            all.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(),
            ["Acid mushroom", "Titanium", "Zinc"]
        );
        let found = scanner_targets(names.iter().map(|(t, _)| *t), name, "TITAN");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "titanium");
        assert!(scanner_targets(names.iter().map(|(t, _)| *t), name, "zzz").is_empty());
    }
    #[test]
    fn typed_imports_preserve_missing_rules_and_unknown_routes() {
        let data: Data = serde_json::from_value(serde_json::json!({
            "blueprints": {"Part": [{"kind": "future-route", "future_field": true}]},
            "scanner": {"range": null}
        }))
        .unwrap();
        assert_eq!(data.blueprints["Part"][0].kind, "future-route");
        assert!(data.blueprints["Part"][0].count.is_none());
        assert!(data.scan_rules(0, 0).is_none());
        assert!(
            serde_json::from_value::<Data>(serde_json::json!({"scanner":{"range":[1,2]}})).is_err()
        );
    }
    #[test]
    fn unlocks_scan_progress_and_temperature_follow_imported_rules() {
        let data:Data=serde_json::from_value(json!({"tech_ids":{"Part":7,"Fragment":9},"default_blueprints":["Free"],"scanner":{"range":[90,30,20],"interval":[2,12,3]},"temperature":{"biomes":{"cave":11,"cavehot":42},"depth":[{"time":0,"value":0,"inSlope":0,"outSlope":0},{"time":100,"value":10,"inSlope":0,"outSlope":0}]}})).unwrap();
        let save = json!({"known_tech":[7],"partial_scans":[{"tech":9,"unlocked":2}]});
        assert!(data.known(None, "Free"));
        assert!(!data.known(None, "Part"));
        assert!(data.known(Some(&save), "Part"));
        assert_eq!(data.scanned(Some(&save), "Fragment", "Part"), 2);
        assert_eq!(data.scan_rules(10, 10), Some((90., 2.)));
        assert_eq!(data.base_temperature("CaveHotTunnel"), Some(42.));
        assert_eq!(data.temperature("unknown", 0., 0.), None);
        assert_eq!(data.temperature("cave", 50., 0.), Some(16.));
        assert_eq!(distance_squared([0., -60., 0.], [0., 0., 0.]), 3600.);
    }
    #[test]
    fn inventory_deduplicates_and_respects_scopes() {
        let catalog=crate::crafting_model::Catalog::parse(r#"[{"id":"a","tech_type":"Ore","name":"Ore","category":"raw"},{"id":"old","tech_type":"Ore","name":"Old ore","category":"raw","legacy":true}]"#).unwrap();
        let save = json!({"inventory_items":[{"id":"1","tech":"Ore","scope":"player","owner":"Player"},{"id":"1","tech":"Ore","scope":"storage","owner":"Box"},{"id":"2","tech":"Ore","scope":"storage","owner":"Box"}]});
        let (stock, places) = inventory(&save, &catalog, true, true);
        assert_eq!(stock["a"], 2);
        assert_eq!(places["a"]["Box"], 1);
        assert_eq!(inventory(&save, &catalog, true, false).0["a"], 1);
    }
    #[test]
    fn simulation_clamps_storage_and_reports_night_shortages() {
        let one = |constant, solar, capacity| {
            [GeneratorForecast {
                capacity,
                constant,
                solar,
                fuel_energy: None,
            }]
        };
        let charged = forecast_generators(&one(4., 0., 20.), 1., 0., 0., 1, 100., 0.25, 0.75);
        assert_eq!(*charged.stored.last().unwrap(), 20.);
        assert_eq!(charged.unmet, 0.);
        let dark = forecast_generators(&one(0., 4., 20.), 1., 0., 0., 1, 100., 0.25, 0.75);
        assert_eq!(dark.first_empty, Some(0.));
        assert!(dark.unmet > 0.);
        assert!(dark.stored.iter().all(|v| *v >= 0. && *v <= 20.));
        let independent = forecast_generators(&one(0., 0., 20.), 1., 1., 0., 1, 100., 0.25, 0.75);
        assert!(independent.unmet > 79.);
        // A generator cannot fill another generator's storage.
        let separate = forecast_generators(
            &[
                GeneratorForecast {
                    capacity: 10.,
                    constant: 10.,
                    solar: 0.,
                    fuel_energy: None,
                },
                GeneratorForecast {
                    capacity: 100.,
                    constant: 0.,
                    solar: 0.,
                    fuel_energy: None,
                },
            ],
            0.,
            0.,
            0.,
            1,
            100.,
            0.25,
            0.75,
        );
        assert_eq!(*separate.stored.last().unwrap(), 10.);
        // Demand drains in slice order: draining the generating
        // unit first avoids wasting its output at full storage.
        let generating_first = forecast_generators(
            &[
                GeneratorForecast {
                    capacity: 10.,
                    constant: 1.,
                    solar: 0.,
                    fuel_energy: None,
                },
                GeneratorForecast {
                    capacity: 10.,
                    constant: 0.,
                    solar: 0.,
                    fuel_energy: None,
                },
            ],
            0.5,
            1.,
            0.,
            1,
            100.,
            0.25,
            0.75,
        );
        let generating_last = forecast_generators(
            &[
                GeneratorForecast {
                    capacity: 10.,
                    constant: 0.,
                    solar: 0.,
                    fuel_energy: None,
                },
                GeneratorForecast {
                    capacity: 10.,
                    constant: 1.,
                    solar: 0.,
                    fuel_energy: None,
                },
            ],
            0.5,
            1.,
            0.,
            1,
            100.,
            0.25,
            0.75,
        );
        assert!(generating_first.stored.last().unwrap() > generating_last.stored.last().unwrap());
        // Accepted generation excludes output wasted at full
        // storage: drained first, the generating unit burns the
        // full 50 demand; drained last, the other unit's stored
        // 10 meets demand first and only 40 is burned.
        assert!((generating_first.accepted[0] - 50.).abs() < 0.01);
        assert!((generating_last.accepted[1] - 40.).abs() < 0.01);
    }
    #[test]
    fn forecast_stops_generating_when_loaded_fuel_is_spent() {
        // 10 fuel energy at 1/s with 1/s demand: storage never
        // fills, generation stops after 10 s of the 100 s day.
        let result = forecast_generators(
            &[GeneratorForecast {
                capacity: 100.,
                constant: 1.,
                solar: 0.,
                fuel_energy: Some(10.),
            }],
            1.,
            0.,
            0.,
            1,
            100.,
            0.25,
            0.75,
        );
        assert!((result.accepted[0] - 10.).abs() < 0.01);
        assert!(result.unmet > 89. && result.unmet < 91.);
        // Output wasted at full storage does not burn fuel: with no
        // demand the reactor fills its 5 capacity and stops there.
        let idle = forecast_generators(
            &[GeneratorForecast {
                capacity: 5.,
                constant: 1.,
                solar: 0.,
                fuel_energy: Some(10.),
            }],
            0.,
            0.,
            0.,
            1,
            100.,
            0.25,
            0.75,
        );
        assert!((idle.accepted[0] - 5.).abs() < 0.01);
        assert_eq!(*idle.stored.last().unwrap(), 5.);
    }
    #[test]
    fn thermal_plants_sum_individual_temperatures() {
        let rules = serde_json::json!({"energy":{"thermal":{"rate":2,"capacity":200,"min_temperature":20,"max_temperature":100}}});
        let estimates: Vec<_> = [0., 60., 100.]
            .into_iter()
            .map(|temperature| {
                crate::base_planner_energy::thermal_estimate(&rules, temperature).unwrap()
            })
            .collect();
        assert_eq!(estimates[0].estimate.rate_per_second, 0.);
        assert_eq!(estimates[1].estimate.rate_per_second, 1.);
        assert_eq!(estimates[2].estimate.rate_per_second, 2.);
        assert_eq!(thermal_totals(&estimates, 2.), (3., 0.5));
    }
    #[test]
    fn thermal_plant_count_resize_preserves_temperatures() {
        let mut temperatures = vec![0., 60., 100.];
        resize_thermal_temperatures(&mut temperatures, 5);
        assert_eq!(temperatures, vec![0., 60., 100., 75., 75.]);
        resize_thermal_temperatures(&mut temperatures, 2);
        assert_eq!(temperatures, vec![0., 60.]);
        resize_thermal_temperatures(&mut temperatures, 100);
        assert_eq!(temperatures.len(), 100);
        assert_eq!(&temperatures[..2], &[0., 60.]);
        assert!(
            temperatures[2..]
                .iter()
                .all(|temperature| *temperature == 75.)
        );
    }
    #[test]
    fn event_route_label_matches_progression_gate() {
        assert_eq!(event_open_label(true), "Open in Progression");
        assert_eq!(event_open_label(false), "Open Events");
    }
    #[test]
    fn planner_panels_render_without_game_data() {
        let ctx = egui::Context::default();
        let mut tools = Tools::default();
        let root = std::env::temp_dir().join("atlas-missing-planning-ui-fixture");
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(
                tools
                    .ui(
                        ctx,
                        &root,
                        None,
                        0.,
                        ToolPage::Blueprints,
                        ToolOptions {
                            blueprint_fragments: true,
                            ..Default::default()
                        },
                    )
                    .is_none()
            );
        });
    }
    #[test]
    fn tool_pages_render_with_imported_rules() {
        let root = std::env::temp_dir().join(format!("atlas-planning-ui-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let blueprint = serde_json::json!({"schema_version":1,"tech_ids":{"Part":7},"blueprints":{"Part":[{"kind":"scan","tech":"Fragment","count":2,"seconds":3}]}});
        std::fs::write(root.join("blueprint-rules.json"), blueprint.to_string()).unwrap();
        let fuel = serde_json::json!({"schema_version":1,"fuels":{"bioreactor":{"Fuel":100}},"reactor_rates":{"bioreactor":2},"day":{"seconds":100,"sunrise":0.25,"sunset":0.75}});
        std::fs::write(root.join("fuel-power-rules.json"), fuel.to_string()).unwrap();
        std::fs::write(
            root.join("placement-rules.json"),
            serde_json::json!({"rules":{"energy":{"solar":{"rate":2,"capacity":80,"max_depth":200,"curve":[{"time":0,"value":0,"inSlope":1,"outSlope":1,"weightedMode":0},{"time":1,"value":1,"inSlope":1,"outSlope":1,"weightedMode":0}]},"thermal":{"rate":2,"capacity":200,"min_temperature":20,"max_temperature":100}}}})
                .to_string(),
        )
        .unwrap();
        let ctx = egui::Context::default();
        load_for_test(&root);
        let mut tools = Tools {
            selected: "Part".into(),
            ..Default::default()
        };
        let save = serde_json::json!({"known_tech":[]});
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            tools.ui(
                ctx,
                &root,
                Some(&save),
                1.,
                ToolPage::Blueprints,
                ToolOptions {
                    blueprint_fragments: true,
                    ..Default::default()
                },
            );
        });
        tools.fuel_kind = "bioreactor".into();
        tools.fuel = "Fuel".into();
        tools.hours = 1.;
        tools.load = 1.;
        tools.reactors = 1;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            tools.ui(ctx, &root, None, 1., ToolPage::Fuel, ToolOptions::default());
        });
        let text: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        for label in [
            "Power Generation",
            "Bioreactor",
            "Nuclear Reactor",
            "Thermal Plant",
            "Solar Panel",
            "Load Planner",
        ] {
            assert!(text.iter().any(|text| text == label), "missing {label}");
        }
        tools.thermal_temperatures = (0..100).map(|index| index as f32).collect();
        for kind in ["thermal", "solar", "planner"] {
            tools.fuel_kind = kind.into();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                tools.ui(ctx, &root, None, 1., ToolPage::Fuel, ToolOptions::default());
            });
        }
        let data = load_for_test(&root);
        let mut power = PowerSimulation::default();
        let summary = crate::base_planner_energy::Summary {
            production: 2.,
            capacity: 100.,
            consumption: 1.,
            ..Default::default()
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                power.ui(
                    ui,
                    &data,
                    &[("Test base".into(), summary.clone(), summary.clone())],
                );
            });
        });
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn daylight_factor_is_zero_at_night_and_peaks_at_midday() {
        assert_eq!(daylight_factor(0.0, 0.25, 0.75), 0.0);
        assert_eq!(daylight_factor(0.25, 0.25, 0.75), 0.0);
        assert!((daylight_factor(0.5, 0.25, 0.75) - 1.0).abs() < 0.0001);
        assert_eq!(daylight_factor(0.75, 0.25, 0.75), 0.0);
        assert_eq!(daylight_factor(0.9, 0.25, 0.75), 0.0);
    }
    #[test]
    fn load_planner_units_and_day_cycle_math() {
        assert_eq!(units_needed(0., None), Some(0));
        assert_eq!(units_needed(5., Some(2.)), Some(3));
        assert_eq!(units_needed(4., Some(2.)), Some(2));
        assert_eq!(units_needed(5., Some(0.)), None);
        assert_eq!(units_needed(5., None), None);
        // Half the day lit: mean sine daylight is 1/pi of peak.
        let average = solar_average_daylight(0.25, 0.75).unwrap();
        assert!((average - 1. / std::f64::consts::PI).abs() < 1e-12);
        assert_eq!(solar_average_daylight(0.75, 0.25), None);
        assert_eq!(solar_average_daylight(-0.1, 0.5), None);
        assert_eq!(night_seconds(100., 0.25, 0.75), Some(50.));
        assert_eq!(night_seconds(0., 0.25, 0.75), None);
    }
    #[test]
    fn load_planner_fuel_runtime_and_items_per_day() {
        assert_eq!(runtime_seconds(100., 2.), Some(50.));
        assert_eq!(runtime_seconds(100., 0.), None);
        assert_eq!(runtime_seconds(100., -1.), None);
        assert_eq!(fuel_items_per_day(2., 100., 30.), Some(7.));
        assert_eq!(fuel_items_per_day(0., 100., 30.), Some(0.));
        assert_eq!(fuel_items_per_day(-2., 100., 30.), Some(0.));
        assert_eq!(fuel_items_per_day(2., 100., 0.), None);
    }
    #[test]
    fn load_planner_prefilled_inputs_are_clearable() {
        let mut tools = Tools::default();
        tools.planner_example();
        assert_eq!(tools.planner_target, 1.);
        assert_eq!(tools.planner_solar + tools.planner_thermal, 2);
        tools.planner_clear();
        assert_eq!(tools.planner_target, 0.);
        assert_eq!(tools.planner_solar + tools.planner_thermal, 0);
        assert_eq!(tools.planner_bioreactors + tools.planner_nuclear, 0);
        assert_eq!(tools.planner_fuel_items, 0);
        assert!(tools.planner_fuel.is_empty());
    }
    #[test]
    fn fuel_entries_dedupe_aliases_hide_unused_and_rank() {
        let mut data = Data {
            names: BTreeMap::from([
                ("Egg".into(), "Creature egg".into()),
                ("EggUndiscovered".into(), "Creature egg".into()),
                ("BiomeEgg".into(), "Biome egg".into()),
                ("Fish".into(), "Fish".into()),
            ]),
            ..Data::default()
        };
        data.fuels = BTreeMap::from([(
            "bioreactor".into(),
            BTreeMap::from([
                ("Egg".into(), 100.),
                ("EggUndiscovered".into(), 100.),
                ("BiomeEgg".into(), 350.),
                ("Fish".into(), 420.),
            ]),
        )]);
        data.fuel_item_sizes = BTreeMap::from([
            ("Egg".into(), [2, 2]),
            ("BiomeEgg".into(), [1, 1]),
            ("Fish".into(), [1, 1]),
        ]);
        data.fuel_aliases = BTreeMap::from([("EggUndiscovered".into(), "Egg".into())]);
        let evidence =
            crate::reachability::Evidence::complete_for_test(&[], &[], &["Egg", "Fish"], &[]);
        let hidden = fuel_entries(
            &data,
            "bioreactor",
            &evidence,
            false,
            false,
            "",
            "",
            true,
            false,
        );
        assert_eq!(
            hidden.iter().map(|e| e.tech.as_str()).collect::<Vec<_>>(),
            ["Fish", "Egg"]
        );
        let shown = fuel_entries(
            &data,
            "bioreactor",
            &evidence,
            true,
            false,
            "",
            "egg",
            false,
            false,
        );
        assert_eq!(
            shown.iter().map(|e| e.tech.as_str()).collect::<Vec<_>>(),
            ["BiomeEgg", "Egg"]
        );
        assert!(shown[0].unused && !shown[1].unused);
        // Show Only Unused is exact: the selected used fuel does
        // not stay visible the way it does with both toggles off.
        let only = fuel_entries(
            &data,
            "bioreactor",
            &evidence,
            true,
            true,
            "Fish",
            "",
            false,
            false,
        );
        assert_eq!(
            only.iter().map(|e| e.tech.as_str()).collect::<Vec<_>>(),
            ["BiomeEgg"]
        );
    }
    #[test]
    fn fuel_rounds_up_and_rejects_unknown_capacity() {
        assert_eq!(fuel_required(2., 1., 1000.), Some(8.));
        assert_eq!(fuel_required(0., 24., 1000.), Some(0.));
        assert_eq!(fuel_required(2., 1., 0.), None);
    }
}
