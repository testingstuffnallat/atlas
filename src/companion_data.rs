//! Small, lazily refreshed reference tables. A missing dataset is distinct from
//! a zero-valued statistic; generated game data stays outside the application.
use serde::Deserialize;
use serde_json::Value;
use std::{path::Path, sync::Arc};
#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct Food {
    pub tech: String,
    pub name: String,
    pub food: Option<f64>,
    pub water: Option<f64>,
    pub stomach_volume: Option<f64>,
    pub decay_rate: Option<f64>,
    pub decomposes: Option<bool>,
    pub growth_seconds: Option<f64>,
    pub plant_tech: Option<String>,
    pub map_tech: Option<String>,
    pub land: Option<bool>,
    pub water_crop: Option<bool>,
    pub seedling: Option<bool>,
    pub fruit_interval: Option<f64>,
    pub harvest_count: Option<u32>,
    pub fruit_capacity: Option<u32>,
    pub growth_variants: Vec<f64>,
}
#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct ResourceLink {
    pub tech: String,
    pub name: String,
    pub quantity: Option<f64>,
    pub hardness: Option<f64>,
}
#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct Resource {
    pub tech: String,
    pub name: String,
    pub category: String,
    pub rule: String,
    pub statistics: std::collections::BTreeMap<String, Value>,
    pub inputs: Vec<ResourceLink>,
    pub outputs: Vec<ResourceLink>,
    pub trigger: Option<String>,
}
/// Missing extracted rates remain unknown rather than becoming zero.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SurvivalRules {
    pub food_per_second: Option<f64>,
    pub water_per_second: Option<f64>,
    pub decay_floor: Option<f64>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Guide {
    pub schema_version: u32,
    pub foods: Vec<Food>,
    pub resources: Vec<Resource>,
    pub survival: SurvivalRules,
    pub coverage: Value,
}
#[derive(Default)]
pub struct Knowledge {
    pub guide: Guide,
    pub entries: Vec<Value>,
    pub events: Vec<Value>,
    pub sites: Vec<Value>,
    pub solar: Value,
    pub icons: Value,
    pub icons_revision: u64,
    /// Revision of events.json, for caches keyed on event data.
    pub events_revision: u64,
    pub acquisition: std::collections::BTreeSet<String>,
    pub default_entries: std::collections::BTreeSet<String>,
    pub craftable: std::collections::BTreeSet<String>,
    pub recipe_categories: std::collections::BTreeMap<String, String>,
    pub ingredient_techs: std::collections::BTreeSet<String>,
    /// Lowercase search haystacks parallel to guide foods/resources,
    /// built once at load instead of per frame.
    pub food_search: Vec<String>,
    pub resource_search: Vec<String>,
}
const FILES: [&str; 8] = [
    "field-guide.json",
    "encyclopedia.json",
    "events.json",
    "overlay-sites.json",
    "base-planner.json",
    "crafting-icons.json",
    "encyclopedia-details.json",
    "recipes.json",
];
#[derive(Default)]
pub struct Cache {
    inner: crate::reference_cache::Cache<Knowledge>,
    pub loading: bool,
    pub ready: bool,
    pub error: Option<String>,
}
impl Cache {
    pub fn invalidate(&mut self) {
        self.inner.invalidate();
    }
    pub fn get(&mut self, root: &Path, ctx: &eframe::egui::Context) -> Arc<Knowledge> {
        let state = self.inner.get(root, &FILES, ctx, assemble, validate);
        self.loading = state.loading;
        self.ready = state.ready;
        self.error = state.error;
        state.data
    }
}
pub(crate) const SUPPORTED_GUIDE_SCHEMA_VERSION: u32 = 1;
fn validate(index: usize, value: &Value) -> Result<(), String> {
    if value.is_null() {
        return Ok(());
    }
    match index {
        0 => {
            let guide: Guide = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            crate::reference_cache::check_schema_version(
                "field-guide.json",
                guide.schema_version,
                SUPPORTED_GUIDE_SCHEMA_VERSION,
            )
        }
        7 if value.is_array() => Ok(()),
        7 => Err("Expected a recipe list".into()),
        _ if value.is_object() => Ok(()),
        _ => Err("Expected a reference object".into()),
    }
}
fn assemble(values: &[Arc<Value>], revisions: &[u64]) -> Result<Knowledge, String> {
    let guide: Guide = if values[0].is_null() {
        Guide::default()
    } else {
        serde_json::from_value((*values[0]).clone()).map_err(|e| e.to_string())?
    };
    crate::reference_cache::check_schema_version(
        "field-guide.json",
        guide.schema_version,
        SUPPORTED_GUIDE_SCHEMA_VERSION,
    )?;
    let list = |index: usize, key: &str| values[index][key].as_array().cloned().unwrap_or_default();
    let solar = values[4]["rules"]["energy"]["solar"].clone();
    let details = &values[6];
    let mut acquisition = std::collections::BTreeSet::new();
    let mut default_entries = std::collections::BTreeSet::new();
    if let Some(entries) = details["entries"].as_object() {
        for (id, entry) in entries {
            if entry["acquisition"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
            {
                acquisition.insert(id.clone());
            }
            if entry["acquisition"]
                .as_array()
                .is_some_and(|v| v.iter().any(|a| a["method"] == "Default"))
            {
                default_entries.insert(id.clone());
            }
        }
    }
    let events = list(2, "events");
    for event in &events {
        for effect in event["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(id) = effect
                .strip_prefix("Add encyclopedia entry ")
                .and_then(|s| s.strip_suffix('.'))
            {
                acquisition.insert(id.to_owned());
            }
        }
    }
    let recipe_categories = values[7]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            Some((
                r["tech_type"].as_str()?.to_owned(),
                r["category"].as_str()?.to_owned(),
            ))
        })
        .collect();
    let ingredient_techs = {
        let recipes = values[7].as_array().cloned().unwrap_or_default();
        let tech_by_id: std::collections::BTreeMap<String, String> = recipes
            .iter()
            .filter_map(|r| {
                Some((
                    r["id"].as_str()?.to_owned(),
                    r["tech_type"].as_str()?.to_owned(),
                ))
            })
            .collect();
        recipes
            .iter()
            .flat_map(|r| r["ingredients"].as_array().cloned().unwrap_or_default())
            .filter_map(|i| tech_by_id.get(i["item"].as_str()?).cloned())
            .collect()
    };
    let craftable = values[7]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| {
            r["legacy"] != true && r["ingredients"].as_array().is_some_and(|v| !v.is_empty())
        })
        .filter_map(|r| r["tech_type"].as_str().map(str::to_owned))
        .collect();
    let food_search = guide
        .foods
        .iter()
        .map(|food| {
            format!(
                "{} {} {} {} {}",
                food.name,
                food.tech,
                food.plant_tech.as_deref().unwrap_or_default(),
                food.map_tech.as_deref().unwrap_or_default(),
                crate::identifiers::tech_id(&food.tech)
                    .map(|id| format!("{id} [{id}]"))
                    .unwrap_or_default()
            )
            .to_lowercase()
        })
        .collect();
    let resource_search = guide
        .resources
        .iter()
        .map(|resource| {
            format!(
                "{} {} {} {} {} {} {}",
                resource.name,
                resource.tech,
                crate::identifiers::tech_id(&resource.tech)
                    .map(|id| format!("{id} [{id}]"))
                    .unwrap_or_default(),
                resource.rule,
                resource.trigger.as_deref().unwrap_or_default(),
                resource
                    .inputs
                    .iter()
                    .map(|link| format!("{} {}", link.name, link.tech))
                    .collect::<Vec<_>>()
                    .join(" "),
                resource
                    .outputs
                    .iter()
                    .map(|link| format!("{} {}", link.name, link.tech))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase()
        })
        .collect();
    Ok(Knowledge {
        food_search,
        resource_search,
        guide,
        acquisition,
        default_entries,
        craftable,
        recipe_categories,
        ingredient_techs,
        entries: list(1, "entries"),
        events,
        sites: list(3, "sites"),
        solar,
        icons: (*values[5]).clone(),
        icons_revision: revisions[5],
        events_revision: revisions[2],
    })
}
/// Game-based Food/Garden group for an item. Recipe category is the
/// game's own classification; habitat/growth decide plant groups.
pub fn food_group(food: &Food, recipe_category: Option<&str>, garden: bool) -> &'static str {
    if garden {
        return "Decorative";
    }
    match recipe_category {
        Some("Cooked Food") => "Cooked",
        Some("Cured Food") => "Cured",
        Some("Water") => "Water and Drinks",
        _ if food.water.is_some_and(|w| w > 0.) && food.food.is_none_or(|f| f <= 0.) => {
            "Water and Drinks"
        }
        _ if food.growth_seconds.is_some()
            || food.land == Some(true)
            || food.water_crop == Some(true) =>
        {
            "Plants and Produce"
        }
        Some("Raw materials") => "Raw Fish",
        _ if food.food.is_some() => "Snacks and Rations",
        _ => "Miscellaneous",
    }
}
/// Garden groups: an item can be both a resource and edible.
/// Decorative is only for plants with neither use.
pub fn garden_groups(
    food: &Food,
    ingredient_techs: &std::collections::BTreeSet<String>,
    harvest_output: Option<&str>,
) -> Vec<&'static str> {
    let mut groups = Vec::new();
    let resource = ingredient_techs.contains(&food.tech)
        || food
            .plant_tech
            .as_deref()
            .is_some_and(|t| ingredient_techs.contains(t))
        || food
            .map_tech
            .as_deref()
            .is_some_and(|t| ingredient_techs.contains(t))
        || harvest_output.is_some_and(|t| ingredient_techs.contains(t));
    if resource {
        groups.push("Resource");
    }
    if food.food.is_some() || food.water.is_some() {
        groups.push("Edible");
    }
    if groups.is_empty() {
        groups.push("Decorative");
    }
    groups
}
pub const FOOD_GROUP_ORDER: [&str; 10] = [
    "Cooked",
    "Cured",
    "Raw Fish",
    "Plants and Produce",
    "Water and Drinks",
    "Snacks and Rations",
    "Resource",
    "Edible",
    "Decorative",
    "Miscellaneous",
];
pub fn label(row: &Value, key: &str) -> String {
    row[key].as_str().unwrap_or("").to_owned()
}
pub fn pretty(s: &str) -> String {
    let mut out = String::new();
    let mut previous = false;
    for c in s.chars() {
        if c == '_' {
            out.push(' ');
            previous = false;
            continue;
        }
        if c.is_uppercase() && previous {
            out.push(' ')
        }
        out.push(c);
        previous = c.is_lowercase() || c.is_ascii_digit();
    }
    if let Some(first) = out.chars().next() {
        out.replace_range(..first.len_utf8(), &first.to_uppercase().to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_reference_snapshot_when_requested() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(std::path::PathBuf::from) else {
            return;
        };
        let ctx = eframe::egui::Context::default();
        let mut cache = Cache::default();
        let start = std::time::Instant::now();
        cache.get(&root, &ctx);
        let handoff_us = start.elapsed().as_secs_f64() * 1e6;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let data = loop {
            let data = cache.get(&root, &ctx);
            if cache.ready && !cache.loading {
                break data;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert!(cache.error.is_none(), "{:?}", cache.error);
        assert!(!data.guide.foods.is_empty());
        assert!(!data.entries.is_empty());
        assert!(data.icons_revision > 0);
        assert!(std::sync::Arc::ptr_eq(&data, &cache.get(&root, &ctx)));
        let planning = crate::planning::load_for_test(&root);
        assert_eq!(planning.schema_version, 1);
        println!(
            "reference initial UI handoff: {handoff_us:.3} us; file reads and parsing completed on worker"
        );
    }
    #[test]
    fn future_field_guide_schema_is_rejected_but_absent_means_not_imported() {
        assert!(validate(0, &serde_json::json!({"schema_version": 1})).is_ok());
        assert!(validate(0, &serde_json::json!({})).is_ok());
        assert!(validate(0, &Value::Null).is_ok());
        let error = validate(0, &serde_json::json!({"schema_version": 2})).unwrap_err();
        assert!(error.contains("field-guide.json"), "{error}");
        let values: Vec<Arc<Value>> = (0..8)
            .map(|index| {
                Arc::new(if index == 0 {
                    serde_json::json!({"schema_version": 2})
                } else if index == 7 {
                    serde_json::json!([])
                } else {
                    serde_json::json!({})
                })
            })
            .collect();
        assert!(assemble(&values, &[0; 8]).is_err());
    }
    #[test]
    fn missing_survival_rates_remain_unknown() {
        let guide: Guide = serde_json::from_value(
            serde_json::json!({"survival":{"decay_floor":-25,"future_rate":1}}),
        )
        .unwrap();
        assert_eq!(guide.survival.decay_floor, Some(-25.));
        assert!(guide.survival.food_per_second.is_none());
        assert!(guide.survival.water_per_second.is_none());
    }
    #[test]
    fn unavailable_food_fields_are_not_a_broken_document() {
        let guide:Guide=serde_json::from_value(serde_json::json!({"schema_version":1,"foods":[{"tech":"Water","name":"Water","plant_tech":null,"food":0,"water":20,"growth_seconds":null,"harvest_count":null}]})).unwrap();
        assert_eq!(guide.foods.len(), 1);
        assert_eq!(guide.foods[0].water, Some(20.));
    }
    #[test]
    fn selected_local_reference_deserializes() {
        if let Some(path) = std::env::var_os("ATLAS_FIELD_GUIDE_TEST") {
            let guide: Guide = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert!(!guide.foods.is_empty());
            assert!(!guide.resources.is_empty());
        }
    }
}
