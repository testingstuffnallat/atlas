//! Small, lazily refreshed reference tables. A missing dataset is distinct from
//! a zero-valued statistic; generated game data stays outside the application.
use serde::Deserialize;
use serde_json::Value;
use std::{path::Path, sync::Arc};

/// Explicit null means "not recorded" in split import files;
/// collection and rule fields read it as their default.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Default, Deserialize, Clone)]
#[serde(default)]
pub struct Food {
    pub tech: String,
    pub name: String,
    pub food: Option<f64>,
    pub water: Option<f64>,
    pub stomach_volume: Option<f64>,
    /// Eatable fields the importer already emits. Absent stays
    /// unknown; it is never read as zero.
    pub charges: Option<f64>,
    pub max_charges: Option<f64>,
    pub health_value: Option<f64>,
    pub cold_meter_value: Option<f64>,
    pub remove_on_use: Option<bool>,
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
    #[serde(default, deserialize_with = "null_as_default")]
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
    #[serde(default, deserialize_with = "null_as_default")]
    pub statistics: std::collections::BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub inputs: Vec<ResourceLink>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub outputs: Vec<ResourceLink>,
    pub trigger: Option<String>,
    /// Importer provenance: the game components or code the rule
    /// was recovered from. Empty means none was recovered.
    #[serde(default, deserialize_with = "null_as_default")]
    pub source: Vec<String>,
}
/// Missing extracted rates remain unknown rather than becoming zero.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct SurvivalRules {
    pub food_per_second: Option<f64>,
    pub water_per_second: Option<f64>,
    pub decay_floor: Option<f64>,
    /// Survival clamp caps, imported from game code.
    pub food_cap: Option<f64>,
    pub water_cap: Option<f64>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Guide {
    pub schema_version: u32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub foods: Vec<Food>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub resources: Vec<Resource>,
    #[serde(default, deserialize_with = "null_as_default")]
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
    /// Entries unlocked from the start: PDAEncyclopedia
    /// .Initialize silently adds every entry whose serialized
    /// unlocked flag is set. Completion counts these obtained
    /// with or without a save.
    pub default_entries: std::collections::BTreeSet<String>,
    /// Alias TechTypes per encyclopedia entry id, from the details
    /// import. Completion checks obtained status through the same
    /// records as Encyclopedia, aliases included.
    pub entry_techtypes: std::collections::BTreeMap<String, Vec<String>>,
    pub recipe_categories: std::collections::BTreeMap<String, String>,
    pub ingredient_techs: std::collections::BTreeSet<String>,
    /// Ingredient TechTypes of Cooked Food / Cured Food recipes.
    /// Base Locations intersects this with fauna, so salt and other
    /// non-fauna cured ingredients never become food fauna.
    pub food_fauna_techs: std::collections::BTreeSet<String>,
    /// TechTypes whose encyclopedia category is Leviathans.
    pub leviathan_techs: std::collections::BTreeSet<String>,
    /// Fauna TechTypes with aggressive/attack behaviour components
    /// in the encyclopedia statistics import.
    pub hostile_fauna_techs: std::collections::BTreeSet<String>,
    /// Fauna TechTypes that only retaliate when provoked
    /// (AggressiveOnDamage with no proactive aggression). Shown
    /// with passive fauna under a Defensive badge, never counted
    /// as hostile for safety or nearest-hostile.
    pub defensive_fauna_techs: std::collections::BTreeSet<String>,
    /// Fauna TechTypes with any behaviour-component evidence in the
    /// details import. Absence means behaviour is unknown, not
    /// proven passive.
    pub known_fauna_techs: std::collections::BTreeSet<String>,
    /// Hostile only conditionally (infection-gated Warper
    /// behaviour). Still counted hostile, badged Conditional.
    pub conditional_fauna_techs: std::collections::BTreeSet<String>,
    /// Which field-guide parts were imported (directly or via the
    /// split part). Food, Garden and Renewables each
    /// degrade alone when their part is absent.
    pub food_available: bool,
    pub garden_available: bool,
    pub renewable_available: bool,
    /// Lowercase search haystacks parallel to guide foods/resources,
    /// built once at load instead of per frame.
    pub food_search: Vec<String>,
    pub resource_search: Vec<String>,
}
/// Reference files in load order: field-guide split parts, the
/// joined reference files, encyclopedia-details split parts,
/// then recipes.
const FILES: [&str; 13] = [
    "food-rules.json",
    "garden-rules.json",
    "renewable-rules.json",
    "encyclopedia.json",
    "events.json",
    "overlay-sites.json",
    "placement-rules.json",
    "crafting-icons.json",
    "encyclopedia-statistics.json",
    "encyclopedia-acquisition.json",
    "encyclopedia-game-reference.json",
    "recipes.json",
    "event-audio.json",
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
    // Each split part validates alone: an invalid part is
    // reported by the cache and treated as absent, never
    // blocking the other parts.
    match index {
        0..=2 => {
            let guide: Guide = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
            crate::reference_cache::check_schema_version(
                FILES[index],
                guide.schema_version,
                SUPPORTED_GUIDE_SCHEMA_VERSION,
            )
        }
        11 if value.is_array() => Ok(()),
        11 => Err("Expected a recipe list".into()),
        _ if value.is_object() => Ok(()),
        _ => Err("Expected a reference object".into()),
    }
}
fn assemble(values: &[Arc<Value>], revisions: &[u64]) -> Result<Knowledge, String> {
    let part = |index: usize| {
        values
            .get(index)
            .map(|value| value.as_ref())
            .filter(|value| !value.is_null())
            .filter(|value| {
                value["schema_version"].as_u64().unwrap_or(0)
                    <= u64::from(SUPPORTED_GUIDE_SCHEMA_VERSION)
            })
    };
    let (guide_value, guide_parts) =
        crate::split_data::merge_field_guide(part(0), part(1), part(2));
    let mut guide: Guide = if guide_value.is_null() {
        Guide::default()
    } else {
        serde_json::from_value(guide_value).unwrap_or_default()
    };
    if guide.schema_version > SUPPORTED_GUIDE_SCHEMA_VERSION {
        guide = Guide::default();
    }
    let list = |index: usize, key: &str| values[index][key].as_array().cloned().unwrap_or_default();
    let solar = values[6]["rules"]["energy"]["solar"].clone();
    let (details_value, _details_parts) =
        crate::split_data::merge_details(part(8), part(9), part(10));
    let details = &details_value;
    // Default-unlocked PDA entries: the authored unlocked flag
    // in encyclopedia.json, or a Default acquisition route in
    // the details import. Default blueprint routes (defaultTech)
    // are a different method and do not obtain the PDA entry.
    let mut default_entries: std::collections::BTreeSet<String> = list(3, "entries")
        .iter()
        .filter(|entry| entry["unlocked"] == true)
        .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
        .collect();
    if let Some(entries) = details["entries"].as_object() {
        for (id, entry) in entries {
            if entry["acquisition"]
                .as_array()
                .is_some_and(|routes| routes.iter().any(|route| route["method"] == "Default"))
            {
                default_entries.insert(id.clone());
            }
        }
    }
    let mut entry_techtypes = std::collections::BTreeMap::new();
    if let Some(entries) = details["entries"].as_object() {
        for (id, entry) in entries {
            let techtypes: Vec<String> = entry["techtypes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if !techtypes.is_empty() {
                entry_techtypes.insert(id.clone(), techtypes);
            }
        }
    }
    let mut events = list(4, "events");
    // Audio-only synthetic records (music/runtime/bank) live in
    // the audio section's owned index; join them here so
    // Completion/Timeline see the same records as Events.
    let mut event_ids: std::collections::BTreeSet<String> = events
        .iter()
        .filter_map(|event| event["id"].as_str().map(str::to_owned))
        .collect();
    for extra in values
        .get(12)
        .and_then(|value| value["extra_events"].as_array())
        .into_iter()
        .flatten()
    {
        if let Some(id) = extra["id"].as_str()
            && event_ids.insert(id.to_owned())
        {
            events.push(extra.clone());
        }
    }
    // Object Reference entries live in the game-reference part;
    // Encyclopedia
    // merges them into its list, and
    // Completion counts everything Encyclopedia shows.
    let mut entries = list(3, "entries");
    let mut entry_ids: std::collections::BTreeSet<String> = entries
        .iter()
        .filter_map(|entry| entry["id"].as_str().map(str::to_owned))
        .collect();
    for extra in details["extra_entries"].as_array().into_iter().flatten() {
        if let Some(id) = extra["id"].as_str()
            && entry_ids.insert(id.to_owned())
        {
            entries.push(extra.clone());
        }
    }
    let recipe_categories = values[11]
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
        let recipes = values[11].as_array().cloned().unwrap_or_default();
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
    let food_fauna_techs = {
        let recipes = values[11].as_array().cloned().unwrap_or_default();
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
            .filter(|r| {
                matches!(r["category"].as_str(), Some("Cooked Food" | "Cured Food"))
                    && !r["legacy"].as_bool().unwrap_or(false)
            })
            .flat_map(|r| r["ingredients"].as_array().cloned().unwrap_or_default())
            .filter_map(|i| tech_by_id.get(i["item"].as_str()?).cloned())
            .collect()
    };
    let leviathan_techs = entries
        .iter()
        .filter(|entry| {
            entry["category"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part == "Leviathans"))
        })
        .flat_map(|entry| {
            let id = entry["id"].as_str().unwrap_or_default();
            let mut techs = entry_techtypes.get(id).cloned().unwrap_or_default();
            if techs.is_empty() && !id.is_empty() {
                techs.push(id.to_owned());
            }
            techs
        })
        .collect();
    let (hostile_fauna_techs, defensive_fauna_techs, known_fauna_techs, conditional_fauna_techs) = {
        let mut hostile = std::collections::BTreeSet::new();
        let mut defensive = std::collections::BTreeSet::new();
        let mut known = std::collections::BTreeSet::new();
        let mut conditional = std::collections::BTreeSet::new();
        if let Some(entries) = details["entries"].as_object() {
            for entry in entries.values() {
                // Structured aggression evidence from the import
                // pipeline (tools/fauna_aggression.py) is primary.
                // Section titles are the fallback for older imports;
                // the extractor writes en dashes, so accept both.
                let structured = &entry["aggression"];
                let mut components: Vec<&str> = structured["components"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                if components.is_empty() {
                    components = entry["sections"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|section| section["title"].as_str())
                        .filter_map(|title| {
                            title
                                .rsplit_once(" – ")
                                .or_else(|| title.rsplit_once(" — "))
                        })
                        .filter_map(|(_, rest)| rest.strip_suffix(" defaults"))
                        .collect();
                }
                if components.is_empty() && structured.is_null() {
                    continue;
                }
                // Proactive aggression/attack behaviour, not merely
                // a melee damage component: peaceful leviathans such
                // as sea treaders carry a melee component for
                // collisions. AggressiveOnDamage alone is defensive
                // (retaliates only when provoked), never hostile.
                // Older structured imports recorded retaliatory-only
                // fauna as hostile with retaliatory_only set, so
                // that flag overrides hostile here.
                // Mirrors tools/fauna_aggression.py. Structured
                // hostile=false never vetoes a proactive component
                // the older extractor did not know about.
                let proactive = components.iter().any(|component| {
                    (component.starts_with("Aggressive") && *component != "AggressiveOnDamage")
                        || component.ends_with("AttackLastTarget")
                        || matches!(
                            *component,
                            "AttackCyclops"
                                | "AttackLargeTarget"
                                | "AttachAndSuck"
                                | "EMPAttack"
                                | "RangedAttack"
                                | "Crash"
                                | "PullCreatures"
                                | "MushroomAttack"
                                | "SeaDragonAggressiveTowardsSharks"
                                | "GhostLeviatanVoid"
                                | "RangedAttackLastTarget"
                                | "LavaLiazardRangedAttack"
                                | "RangeAttacker"
                                | "Warper"
                                | "WarperMeleeAttack"
                        )
                });
                let contact = structured["contact"].as_bool().unwrap_or(false)
                    || components.iter().any(|component| {
                        component.starts_with("DamagePlayer")
                            || matches!(
                                *component,
                                "SeaTreaderMeleeAttack"
                                    | "ShockerMeleeAttack"
                                    | "JuvenileEmperorMeleeAttack"
                                    | "HangingStinger"
                                    | "Floater"
                            )
                    });
                let is_conditional = structured["conditional"].as_bool().unwrap_or(false)
                    || components
                        .iter()
                        .any(|c| matches!(*c, "Warper" | "WarperMeleeAttack"));
                let retaliatory_only_flag =
                    structured["retaliatory_only"].as_bool().unwrap_or(false);
                let retaliatory = structured["defensive"].as_bool().unwrap_or(false)
                    || retaliatory_only_flag
                    || components.contains(&"AggressiveOnDamage");
                let aggressive = (structured["hostile"].as_bool().unwrap_or(false) || proactive)
                    && !retaliatory_only_flag;
                let defensive_only = (retaliatory || contact) && !aggressive;
                // Damage fields alone are not behaviour evidence.
                // A generic *MeleeAttack alone is not either; any
                // other recorded component is.
                let behaviour_known = structured["known"].as_bool().unwrap_or_else(|| {
                    aggressive
                        || defensive_only
                        || components.iter().any(|component| {
                            !component.ends_with("MeleeAttack")
                                || matches!(
                                    *component,
                                    "SeaTreaderMeleeAttack"
                                        | "ShockerMeleeAttack"
                                        | "JuvenileEmperorMeleeAttack"
                                        | "WarperMeleeAttack"
                                )
                        })
                });
                for tech in entry["techtypes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if behaviour_known {
                        known.insert(tech.to_owned());
                    }
                    if aggressive {
                        hostile.insert(tech.to_owned());
                        if is_conditional {
                            conditional.insert(tech.to_owned());
                        }
                    } else if defensive_only {
                        defensive.insert(tech.to_owned());
                    }
                }
            }
        }
        (hostile, defensive, known, conditional)
    };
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
        default_entries,
        entry_techtypes,
        recipe_categories,
        ingredient_techs,
        food_fauna_techs,
        leviathan_techs,
        hostile_fauna_techs,
        defensive_fauna_techs,
        known_fauna_techs,
        conditional_fauna_techs,
        entries,
        events,
        sites: list(5, "sites"),
        solar,
        icons: (*values[7]).clone(),
        icons_revision: revisions[7],
        events_revision: revisions[4] ^ revisions.get(12).copied().unwrap_or(0).rotate_left(32),
        food_available: guide_parts.food,
        garden_available: guide_parts.garden,
        renewable_available: guide_parts.renewable,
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
/// Imported harvest facts for one planned crop, resolved through
/// authored links only: the knife-harvest output recorded for the
/// crop or its plant, a yield from imported counts or knife cuts,
/// and whether the harvest can replant the crop.
#[derive(Clone, Default)]
pub struct GardenHarvest {
    /// Harvest output the imported data names, if any.
    pub imported_output: Option<String>,
    /// Items at first harvest from imported data, if proven.
    pub imported_yield: Option<u32>,
    /// The effective output can replant this crop, so one item
    /// per plant is reserved from the harvest.
    pub reserve_per_plant: bool,
}
fn harvest_output_of(guide: &Guide, tech: &str) -> Option<String> {
    guide
        .resources
        .iter()
        .filter(|r| r.category == "harvest" && r.tech == tech)
        .find_map(|r| {
            r.statistics
                .get("harvest_output_tech")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
}
pub fn garden_harvest(guide: &Guide, crop: &Food, effective_output: &str) -> GardenHarvest {
    let identities = [
        Some(crop.tech.as_str()),
        crop.plant_tech.as_deref(),
        crop.map_tech.as_deref(),
    ];
    let imported_output = identities
        .into_iter()
        .flatten()
        .find_map(|tech| harvest_output_of(guide, tech));
    let harvest_record = identities.into_iter().flatten().find_map(|tech| {
        guide
            .resources
            .iter()
            .find(|r| r.category == "harvest" && r.tech == tech)
    });
    // Yield, in order of directness: the crop's own imported
    // harvest count, an output link quantity, then knife cuts
    // plus the final-cut bonus when both are single known values.
    let link_yield = harvest_record.and_then(|r| {
        r.outputs
            .iter()
            .filter(|l| Some(&l.tech) == imported_output.as_ref())
            .find_map(|l| l.quantity)
            .and_then(|q| {
                (q.is_finite() && q >= 1. && q.fract() == 0. && q <= 100000.).then_some(q as u32)
            })
    });
    let knife_yield = harvest_record.and_then(|r| {
        let cuts: Vec<u64> = r
            .statistics
            .get("knife_cuts")?
            .as_array()?
            .iter()
            .filter_map(Value::as_u64)
            .collect();
        let bonus = r.statistics.get("final_cut_bonus")?.as_f64()?;
        if cuts.len() == 1 && bonus.is_finite() && bonus >= 0. && bonus.fract() == 0. {
            u32::try_from(cuts[0] + bonus as u64).ok()
        } else {
            None
        }
    });
    let imported_yield = crop.harvest_count.or(link_yield).or(knife_yield);
    let reserve_per_plant = !effective_output.is_empty()
        && (effective_output == crop.tech
            || harvest_output_of(guide, effective_output).as_deref() == Some(crop.tech.as_str()));
    GardenHarvest {
        imported_output,
        imported_yield,
        reserve_per_plant,
    }
}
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
        assert!(error.contains("food-rules.json"), "{error}");
        // A future-schema part degrades alone; the rest loads.
        let mut values: Vec<Arc<Value>> =
            (0..12).map(|_| Arc::new(serde_json::json!({}))).collect();
        values[0] = Arc::new(serde_json::json!({"schema_version": 2}));
        values[1] = Arc::new(serde_json::json!({"schema_version":1,"foods":[
            {"tech":"Seed","name":"Seed","growth_seconds":30}]}));
        values[3] = Arc::new(Value::Null);
        values[11] = Arc::new(serde_json::json!([]));
        let data = assemble(&values, &[0; 12]).unwrap();
        assert!(!data.food_available && data.garden_available);
        assert_eq!(data.guide.foods.len(), 1);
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
    fn garden_harvest_uses_imported_links_only() {
        let guide: Guide = serde_json::from_value(serde_json::json!({
            "schema_version": 1,
            "foods": [
                {"tech": "Seed", "name": "Seed", "plant_tech": "Plant", "growth_seconds": 60},
                {"tech": "Fruit", "name": "Fruit", "food": 10}
            ],
            "resources": [
                {"tech": "Plant", "name": "Plant", "category": "harvest", "rule": "Cut.",
                 "statistics": {"harvest_output_tech": "Fruit", "knife_cuts": [4],
                                "final_cut_bonus": 2},
                 "outputs": [{"tech": "Fruit", "name": "Fruit"}]},
                {"tech": "Fruit", "name": "Fruit", "category": "harvest", "rule": "Cut.",
                 "statistics": {"harvest_output_tech": "Seed"},
                 "outputs": [{"tech": "Seed", "name": "Seed"}]}
            ]
        }))
        .unwrap();
        let crop = &guide.foods[0];
        let harvest = garden_harvest(&guide, crop, "Fruit");
        assert_eq!(harvest.imported_output.as_deref(), Some("Fruit"));
        assert_eq!(harvest.imported_yield, Some(6));
        assert!(harvest.reserve_per_plant);
        let unlinked = garden_harvest(&guide, crop, "Other");
        assert!(!unlinked.reserve_per_plant);
    }
    #[test]
    fn fauna_sets_come_from_recipes_categories_and_components() {
        let mut values: Vec<Arc<Value>> =
            (0..12).map(|_| Arc::new(serde_json::json!({}))).collect();
        values[11] = Arc::new(serde_json::json!([]));
        values[3] = Arc::new(serde_json::json!({"entries":[
            {"id":"ReaperLeviathan","title":"Reaper leviathan","category":["Life","Fauna","Leviathans"],"body":""},
            {"id":"SeaTreader","title":"Sea treader","category":["Life","Fauna","Leviathans"],"body":""}
        ]}));
        values[8] = Arc::new(serde_json::json!({"entries":{
            "ReaperLeviathan":{"techtypes":["ReaperLeviathan"],"sections":[
                {"title":"ReaperLeviathan – AggressiveWhenSeeTarget defaults","rows":[]},
                {"title":"ReaperLeviathan – ReaperMeleeAttack defaults","rows":[]}]},
            "SeaTreader":{"techtypes":["SeaTreader"],"sections":[
                {"title":"SeaTreader – SeaTreaderMeleeAttack defaults","rows":[]}]},
            "Stalker":{"techtypes":["Stalker"],"sections":[],"aggression":{"hostile":true,"targets":["target"],"components":["AggressiveWhenSeeTarget","StalkerMeleeAttack"],"fields":{},"curves":{}}},
            "Peeper":{"techtypes":["Peeper"],"sections":[
                {"title":"Peeper – FleeWhenScared defaults","rows":[]}]},
            "Shuttlebug":{"techtypes":["Shuttlebug"],"sections":[
                {"title":"Shuttlebug – AggressiveOnDamage defaults","rows":[]},
                {"title":"Shuttlebug – ShuttlebugMeleeAttack defaults","rows":[]}]},
            "Gasopod":{"techtypes":["Gasopod"],"sections":[],"aggression":{"hostile":true,"retaliatory_only":true,"targets":["attacker"],"components":["AggressiveOnDamage"],"fields":{},"curves":{}}},
            "Crashfish":{"techtypes":["Crashfish"],"sections":[],"aggression":{"hostile":false,"targets":[],"components":["Crash"],"fields":{},"curves":{}}},
            "Warper":{"techtypes":["Warper"],"sections":[],"aggression":{"hostile":true,"conditional":true,"known":true,"targets":["player"],"components":["Warper"],"fields":{},"curves":{}}},
            "Floater":{"techtypes":["Floater"],"sections":[],"aggression":{"hostile":false,"defensive":true,"contact":true,"known":true,"targets":["player"],"components":["Floater"],"fields":{},"curves":{}}},
            "MysteryFish":{"techtypes":["MysteryFish"],"sections":[],"aggression":{"hostile":false,"known":false,"targets":[],"components":[],"fields":{"Creature":{"biteDamage":5}},"curves":{}}}
        }}));
        values[11] = Arc::new(serde_json::json!([
            {"id":"peeper","tech_type":"Peeper","category":"Raw materials","ingredients":[]},
            {"id":"salt","tech_type":"Salt","category":"Raw materials","ingredients":[]},
            {"id":"cooked_peeper","tech_type":"CookedPeeper","category":"Cooked Food","ingredients":[{"item":"peeper","quantity":1}]},
            {"id":"cured_peeper","tech_type":"CuredPeeper","category":"Cured Food","ingredients":[{"item":"peeper","quantity":1},{"item":"salt","quantity":1}]},
            {"id":"old","tech_type":"Old","category":"Cooked Food","legacy":true,"ingredients":[{"item":"salt","quantity":1}]}
        ]));
        let data = assemble(&values, &[0; 12]).unwrap();
        assert!(data.food_fauna_techs.contains("Peeper"));
        assert!(data.food_fauna_techs.contains("Salt"));
        assert!(data.leviathan_techs.contains("ReaperLeviathan"));
        assert!(data.leviathan_techs.contains("SeaTreader"));
        assert!(data.hostile_fauna_techs.contains("ReaperLeviathan"));
        assert!(!data.hostile_fauna_techs.contains("SeaTreader"));
        assert!(data.known_fauna_techs.contains("Peeper"));
        assert!(data.hostile_fauna_techs.contains("Stalker"));
        // Retaliatory-only evidence is defensive, never hostile,
        // from both section titles and older structured imports.
        assert!(!data.hostile_fauna_techs.contains("Shuttlebug"));
        assert!(data.defensive_fauna_techs.contains("Shuttlebug"));
        assert!(!data.hostile_fauna_techs.contains("Gasopod"));
        assert!(data.defensive_fauna_techs.contains("Gasopod"));
        assert!(!data.defensive_fauna_techs.contains("Stalker"));
        // Structured hostile=false does not veto a proactive
        // component; conditional and contact classify honestly;
        // damage fields alone stay unknown behaviour.
        assert!(data.hostile_fauna_techs.contains("Crashfish"));
        assert!(data.hostile_fauna_techs.contains("Warper"));
        assert!(data.conditional_fauna_techs.contains("Warper"));
        assert!(!data.hostile_fauna_techs.contains("Floater"));
        assert!(data.defensive_fauna_techs.contains("Floater"));
        assert!(data.known_fauna_techs.contains("Floater"));
        assert!(!data.known_fauna_techs.contains("MysteryFish"));
    }
    #[test]
    fn pda_unlocked_marks_default_entries() {
        // PDAEncyclopedia.Initialize adds unlocked entries at
        // startup: a Default acquisition route (and the authored
        // unlocked flag) marks the entry obtained by default,
        // while a Default Blueprint route alone does not.
        // Current-format categories and messages load exactly as
        // imported.
        let mut values: Vec<Arc<Value>> =
            (0..13).map(|_| Arc::new(serde_json::json!({}))).collect();
        values[11] = Arc::new(serde_json::json!([]));
        values[4] = Arc::new(serde_json::json!({"events":[
            {"id":"EmperorContact1","category":"Telepathy","message":""},
            {"id":"Call_Alan_1","category":"Calls"},
            {"id":"RadioA","category":"Radio"},
            {"id":"GoalA","category":"Story Goals"},
            {"id":"world:x","category":"World Events"},
            {"id":"music:x","category":"Audio"}
        ]}));
        values[9] = Arc::new(serde_json::json!({"entries":{
            "Seaglide":{"techtypes":["Seaglide"],"acquisition":[
                {"method":"Default","description":"Available by default in the PDA encyclopedia."},
                {"method":"Default Blueprint","description":"Blueprint available at the start of the game."}
            ]}
        }}));
        values[3] = Arc::new(serde_json::json!({"entries":[
            {"id":"AuthoredDefault","unlocked":true},
            {"id":"Ordinary","unlocked":false}
        ]}));
        let data = assemble(&values, &[0; 13]).unwrap();
        assert!(data.default_entries.contains("Seaglide"));
        assert!(data.default_entries.contains("AuthoredDefault"));
        assert!(!data.default_entries.contains("Ordinary"));
        let categories: Vec<&str> = data
            .events
            .iter()
            .map(|event| event["category"].as_str().unwrap())
            .collect();
        assert_eq!(
            categories,
            [
                "Telepathy",
                "Calls",
                "Radio",
                "Story Goals",
                "World Events",
                "Audio"
            ]
        );
        assert_eq!(data.events[0]["message"], "");
    }
    #[test]
    #[ignore = "requires a local field guide in ATLAS_FIELD_GUIDE_TEST"]
    fn selected_local_reference_deserializes() {
        if let Some(path) = std::env::var_os("ATLAS_FIELD_GUIDE_TEST") {
            let guide: Guide = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert!(!guide.foods.is_empty());
            assert!(!guide.resources.is_empty());
        }
    }
}
