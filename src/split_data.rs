//! Runtime merging of v2 split import sections.
//!
//! The importer publishes independent section files
//! (`blueprint-rules.json`, `food-rules.json`,
//! `encyclopedia-statistics.json`, `alien-arch-links.json`, …).
//! Readers merge the split files back into the combined shapes
//! the rest of Atlas consumes, so each part can be imported,
//! deleted or fail without taking the others with it. There is
//! no legacy combined-file fallback: a missing part is absent.

use serde_json::{Map, Value};

fn object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value.and_then(Value::as_object)
}

fn present(value: Option<&Value>) -> bool {
    // Imported split documents always carry a schema version; an
    // empty object is a placeholder for absent, never a part.
    object(value).is_some_and(|value| !value.is_empty())
}

/// Remove explicit-null fields from one row object. Null means
/// "not recorded"; typed readers treat absent as unknown, while
/// a null collection field would fail deserialization outright.
fn strip_nulls(row: &mut Value) {
    if let Some(row) = row.as_object_mut() {
        row.retain(|_, value| !value.is_null());
    }
}

fn schema_of(value: Option<&Value>) -> Value {
    value
        .and_then(|value| value.get("schema_version").cloned())
        .unwrap_or_else(|| Value::from(1))
}

// ---- Planning: blueprint / scanner / temperature / fuel-power ----

pub const BLUEPRINT_FIELDS: &[&str] = &[
    "tech_ids",
    "names",
    "default_blueprints",
    "blueprints",
    "databox_sites_present",
    "source_enum_sha256",
];
pub const FUEL_POWER_FIELDS: &[&str] = &["fuels", "fuel_item_sizes", "reactor_rates", "day"];

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct PlanningParts {
    pub blueprint: bool,
    pub scanner: bool,
    pub temperature: bool,
    pub fuel_power: bool,
}

impl PlanningParts {
    pub fn any(self) -> bool {
        self.blueprint || self.scanner || self.temperature || self.fuel_power
    }
}

/// Merge the four planning split files. Returns the combined
/// document (the shape `planning::Data` deserializes) and which
/// parts were present.
pub fn merge_planning(
    blueprint: Option<&Value>,
    scanner: Option<&Value>,
    temperature: Option<&Value>,
    fuel_power: Option<&Value>,
) -> (Value, PlanningParts) {
    let parts = PlanningParts {
        blueprint: present(blueprint),
        scanner: present(scanner),
        temperature: present(temperature),
        fuel_power: present(fuel_power),
    };
    if !parts.any() {
        return (Value::Null, parts);
    }
    let mut out = Map::new();
    for (split, fields) in [
        (blueprint, BLUEPRINT_FIELDS),
        (scanner, &["scanner"][..]),
        (temperature, &["temperature"][..]),
        (fuel_power, FUEL_POWER_FIELDS),
    ] {
        if let Some(split) = object(split) {
            for field in fields {
                match split.get(*field).filter(|value| !value.is_null()) {
                    Some(value) => {
                        out.insert((*field).into(), value.clone());
                    }
                    // The split file is authoritative for its
                    // part: a field it omits is unknown.
                    None => {
                        out.remove(*field);
                    }
                }
            }
            if let Some(version) = split.get("schema_version") {
                out.insert("schema_version".into(), version.clone());
            }
        }
    }
    if !out.contains_key("schema_version") {
        out.insert("schema_version".into(), Value::from(1));
    }
    (Value::Object(out), parts)
}

// ---- Field guide: food / garden / renewable ----

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct FieldGuideParts {
    pub food: bool,
    pub garden: bool,
    pub renewable: bool,
}

impl FieldGuideParts {
    pub fn any(self) -> bool {
        self.food || self.garden || self.renewable
    }
    pub fn all(self) -> bool {
        self.food && self.garden && self.renewable
    }
}

/// One field-guide part as its split-file shape, when present.
pub fn field_guide_part(_part: &str, split: Option<&Value>) -> Option<Value> {
    present(split).then(|| split.cloned()).flatten()
}

/// Merge food, garden and renewable parts into the combined
/// guide shape. Food and garden rows for one TechType merge
/// field-wise (nutrition from food, growth from garden);
/// resources come from the renewable part when present, else
/// the garden subset.
pub fn merge_field_guide(
    food: Option<&Value>,
    garden: Option<&Value>,
    renewable: Option<&Value>,
) -> (Value, FieldGuideParts) {
    let parts = FieldGuideParts {
        food: present(food),
        garden: present(garden),
        renewable: present(renewable),
    };
    if !parts.any() {
        return (Value::Null, parts);
    }
    let food = field_guide_part("food-rules", food);
    let garden = field_guide_part("garden-rules", garden);
    let renewable = field_guide_part("renewable-rules", renewable);

    // Foods keyed by TechType, first-seen order preserved. A
    // garden-only import still lists its crops; a food-only
    // import lists its foods with growth fields unknown.
    let mut order: Vec<String> = Vec::new();
    let mut by_tech: Map<String, Value> = Map::new();
    let mut unkeyed: Vec<Value> = Vec::new();
    for part in [&food, &garden] {
        for row in part
            .as_ref()
            .and_then(|part| part["foods"].as_array())
            .into_iter()
            .flatten()
        {
            let Some(tech) = row["tech"].as_str().filter(|tech| !tech.is_empty()) else {
                unkeyed.push(row.clone());
                continue;
            };
            match by_tech.get_mut(tech) {
                Some(existing) => {
                    if let (Some(existing), Some(row)) = (existing.as_object_mut(), row.as_object())
                    {
                        for (key, value) in row {
                            // Null in one part means "not recorded
                            // here", never an override of a value
                            // the other part proved.
                            if !value.is_null() || !existing.contains_key(key) {
                                existing.insert(key.clone(), value.clone());
                            }
                        }
                    }
                }
                None => {
                    order.push(tech.to_owned());
                    by_tech.insert(tech.to_owned(), row.clone());
                }
            }
        }
    }
    let mut foods: Vec<Value> = order
        .iter()
        .filter_map(|tech| by_tech.remove(tech))
        .collect();
    foods.extend(unkeyed);
    for row in &mut foods {
        strip_nulls(row);
    }

    let mut resources = renewable
        .as_ref()
        .and_then(|part| part["resources"].as_array().cloned())
        .or_else(|| {
            garden
                .as_ref()
                .and_then(|part| part["resources"].as_array().cloned())
        })
        .unwrap_or_default();
    for row in &mut resources {
        strip_nulls(row);
    }
    let survival = food
        .as_ref()
        .map(|part| part["survival"].clone())
        .filter(Value::is_object)
        .unwrap_or_else(|| Value::Object(Map::new()));
    // Coverage counts describe the whole guide; the renewable
    // part carries the full resource count, so prefer it.
    let coverage = [&renewable, &food, &garden]
        .into_iter()
        .flatten()
        .map(|part| part["coverage"].clone())
        .find(|coverage| coverage.is_object())
        .unwrap_or_else(|| Value::Object(Map::new()));
    let schema = [&food, &garden, &renewable]
        .into_iter()
        .flatten()
        .map(|part| schema_of(Some(part)))
        .next()
        .unwrap_or_else(|| Value::from(1));
    (
        serde_json::json!({
            "schema_version": schema,
            "foods": foods,
            "resources": resources,
            "survival": survival,
            "coverage": coverage,
        }),
        parts,
    )
}

// ---- Encyclopedia details: statistics / acquisition / game reference ----

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct DetailsParts {
    pub statistics: bool,
    pub acquisition: bool,
    pub game_reference: bool,
}

impl DetailsParts {
    pub fn any(self) -> bool {
        self.statistics || self.acquisition || self.game_reference
    }
}

/// One encyclopedia-details part as its split-file shape, when
/// present. The game-reference split stores its entries under
/// `entries` (a list).
pub fn details_part(_part: &str, split: Option<&Value>) -> Option<Value> {
    present(split).then(|| split.cloned()).flatten()
}

/// Merge statistics, acquisition and game-reference parts into
/// the combined details shape: per-entry `sections`/`aggression` from
/// statistics, `acquisition` from acquisition, `techtypes` from
/// whichever part carries them, `extra_entries` from the
/// game-reference part, and acquisition coverage provenance from
/// the acquisition part.
pub fn merge_details(
    statistics: Option<&Value>,
    acquisition: Option<&Value>,
    game_reference: Option<&Value>,
) -> (Value, DetailsParts) {
    let parts = DetailsParts {
        statistics: present(statistics),
        acquisition: present(acquisition),
        game_reference: present(game_reference),
    };
    if !parts.any() {
        return (Value::Null, parts);
    }
    let statistics = details_part("encyclopedia-statistics", statistics);
    let acquisition = details_part("encyclopedia-acquisition", acquisition);
    let game_reference = details_part("encyclopedia-game-reference", game_reference);

    let mut entries: Map<String, Value> = Map::new();
    for (part, fields) in [
        (&statistics, &["sections", "techtypes", "aggression"][..]),
        (&acquisition, &["acquisition", "techtypes"][..]),
    ] {
        let Some(part_entries) = part.as_ref().and_then(|part| part["entries"].as_object()) else {
            continue;
        };
        for (id, entry) in part_entries {
            let merged = entries
                .entry(id.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(merged) = merged.as_object_mut() {
                for field in fields {
                    if let Some(value) = entry.get(*field) {
                        // techtypes appear in both parts; an empty
                        // list never erases a proven one.
                        let empty = value.as_array().is_some_and(|list| list.is_empty());
                        if !empty || !merged.contains_key(*field) {
                            merged.insert((*field).into(), value.clone());
                        }
                    }
                }
            }
        }
    }
    let extra_entries = game_reference
        .as_ref()
        .and_then(|part| part["entries"].as_array().cloned())
        .unwrap_or_default();
    let mut provenance = statistics
        .as_ref()
        .and_then(|part| part["provenance"].as_object().cloned())
        .unwrap_or_default();
    if let Some(coverage) = acquisition
        .as_ref()
        .and_then(|part| part.get("provenance"))
        .and_then(|provenance| provenance.get("acquisition_coverage"))
        .filter(|coverage| coverage.is_object())
    {
        provenance.insert("acquisition_coverage".into(), coverage.clone());
    }
    let schema = [&statistics, &acquisition, &game_reference]
        .into_iter()
        .flatten()
        .map(|part| schema_of(Some(part)))
        .next()
        .unwrap_or_else(|| Value::from(1));
    (
        serde_json::json!({
            "schema_version": schema,
            "entries": entries,
            "extra_entries": extra_entries,
            "provenance": provenance,
        }),
        parts,
    )
}

// ---- World features: alien arch links / brine pools ----

/// One world-feature part as its split-file shape, when present.
pub fn world_feature_part(_part: &str, split: Option<&Value>) -> Option<Value> {
    present(split).then(|| split.cloned()).flatten()
}

/// Merge alien-arch and brine-pool parts into the combined
/// shape. Each part is authoritative for its own list.
pub fn merge_world_features(arches: Option<&Value>, brine_pools: Option<&Value>) -> Value {
    if !present(arches) && !present(brine_pools) {
        return Value::Null;
    }
    let arches = world_feature_part("alien-arch-links", arches);
    let brine = world_feature_part("brine-pools", brine_pools);
    let schema = [&arches, &brine]
        .into_iter()
        .flatten()
        .map(|part| schema_of(Some(part)))
        .next()
        .unwrap_or_else(|| Value::from(1));
    serde_json::json!({
        "schema_version": schema,
        "arches": arches.as_ref().map(|part| part["arches"].clone()).unwrap_or_else(|| Value::Array(vec![])),
        "brine_pools": brine.as_ref().map(|part| part["brine_pools"].clone()).unwrap_or_else(|| Value::Array(vec![])),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn planning_parts_merge_only_present_splits() {
        let blueprint = json!({"schema_version":1,"tech_ids":{"B":2},"names":{"B":"B"},
            "default_blueprints":["B"],"blueprints":{}});
        let scanner = json!({"schema_version":1,"scanner":{"range":[1,2,3]}});
        let (merged, parts) = merge_planning(Some(&blueprint), Some(&scanner), None, None);
        assert!(parts.blueprint && parts.scanner && !parts.temperature && !parts.fuel_power);
        assert_eq!(merged["tech_ids"], json!({"B": 2}));
        assert_eq!(merged["scanner"]["range"], json!([1, 2, 3]));
        let (merged, parts) = merge_planning(
            None,
            None,
            Some(&json!({"schema_version":1,"temperature":{"biomes":{}}})),
            None,
        );
        assert!(parts.temperature && !parts.blueprint && !parts.scanner && !parts.fuel_power);
        assert!(merged.get("tech_ids").is_none());
        let (merged, parts) = merge_planning(None, None, None, None);
        assert!(merged.is_null() && !parts.any());
    }

    #[test]
    fn field_guide_foods_merge_and_resources_prefer_renewable() {
        let food = json!({"schema_version":1,"foods":[{"tech":"Fish","name":"Fish","food":10,"growth_seconds":null}],
            "survival":{"food_per_second":0.1},"coverage":{"foods":1,"resources":1}});
        let garden = json!({"schema_version":1,"foods":[{"tech":"Fish","name":"Fish","growth_seconds":60},
            {"tech":"Seed","name":"Seed","growth_seconds":30}],
            "resources":[{"tech":"Seed","category":"harvest"}]});
        let (merged, parts) = merge_field_guide(Some(&food), Some(&garden), None);
        assert!(parts.food && parts.garden && !parts.renewable);
        assert_eq!(merged["foods"].as_array().unwrap().len(), 2);
        assert_eq!(merged["foods"][0]["food"], json!(10));
        assert_eq!(merged["foods"][0]["growth_seconds"], json!(60));
        assert_eq!(merged["resources"][0]["category"], json!("harvest"));
        let (merged, parts) = merge_field_guide(None, None, None);
        assert!(merged.is_null() && !parts.any());
    }

    #[test]
    fn details_merge_keeps_each_part_in_its_lane() {
        let statistics = json!({"schema_version":1,"entries":{"Fish":{"sections":[{"title":"Stats"}],"techtypes":["Fish"],"aggression":{"hostile":true}}},
            "provenance":{"method":"m"}});
        let acquisition = json!({"schema_version":1,"entries":{"Fish":{"acquisition":[{"method":"Scan"}],"techtypes":["Fish"]}},
            "provenance":{"method":"m","acquisition_coverage":{"complete":true}}});
        let reference = json!({"schema_version":1,"entries":[{"id":"tech:Knife","title":"Knife"}]});
        let (merged, parts) =
            merge_details(Some(&statistics), Some(&acquisition), Some(&reference));
        assert!(parts.statistics && parts.acquisition && parts.game_reference);
        assert_eq!(
            merged["entries"]["Fish"]["sections"][0]["title"],
            json!("Stats")
        );
        assert_eq!(
            merged["entries"]["Fish"]["acquisition"][0]["method"],
            json!("Scan")
        );
        assert_eq!(merged["extra_entries"][0]["id"], json!("tech:Knife"));
        assert_eq!(
            merged["provenance"]["acquisition_coverage"]["complete"],
            json!(true)
        );
        let (merged, parts) = merge_details(Some(&statistics), None, None);
        assert!(parts.statistics && !parts.acquisition && !parts.game_reference);
        assert!(merged["entries"]["Fish"].get("acquisition").is_none());
        assert_eq!(merged["extra_entries"], json!([]));
    }

    #[test]
    fn world_features_merge_splits_only() {
        let arches = json!({"schema_version":1,"arches":[{"id":"new"}]});
        let brine = json!({"schema_version":1,"brine_pools":[{"id":"b"}]});
        let merged = merge_world_features(Some(&arches), Some(&brine));
        assert_eq!(merged["arches"][0]["id"], json!("new"));
        assert_eq!(merged["brine_pools"][0]["id"], json!("b"));
        let merged = merge_world_features(Some(&arches), None);
        assert_eq!(merged["brine_pools"], json!([]));
        assert!(merge_world_features(None, None).is_null());
    }
}
