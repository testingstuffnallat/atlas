//! Expected yields, not a promise of what an individual world will contain.
//! Keep fractions through every stage and floor only the final displayed totals.
use serde_json::Value;
use std::collections::BTreeMap;
#[derive(Clone, Debug, Default)]
pub struct Yield {
    pub outputs: BTreeMap<String, f64>,
}
fn numeric(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
/// Empty TechTypes occur on authored drillable prefabs (including kyanite).
pub fn is_deposit(info: &Value, tech: &str) -> bool {
    tech.starts_with("Drillable")
        || info["Acquisition method"] == "Drilling"
        || info.get("Deposit resources").is_some()
        || info.get("Yield per broken piece").is_some()
        || info.get("Deposit expected yield").is_some()
}
/// Compatibility path for already imported tech-info tables. Labels are resolved
/// through the game's localization table, never through English resource guesses.
pub fn from_info(info: &Value, names: &BTreeMap<String, String>) -> Option<Yield> {
    let resolve = |name: &str| resolve_name(name, names);
    if let Some(parameters) = info["Drop chance parameters"].as_str() {
        let mut remaining = 1.;
        let mut outputs = BTreeMap::new();
        let mut fallback = None;
        for part in parameters.split(';') {
            let (name, value) = part.trim().split_once(':')?;
            if name == "fallback" {
                fallback = resolve(value);
                continue;
            }
            let tech = resolve(name)?;
            let chance = value.trim().parse::<f64>().ok()?;
            if !chance.is_finite() {
                return None;
            }
            // The game tests chance directly: >= 1 always succeeds
            // and shadows later entries, <= 0 never does. Clamp
            // instead of rejecting the whole yield.
            let chance = chance.clamp(0., 1.);
            if remaining * chance > 0. {
                *outputs.entry(tech).or_default() += remaining * chance;
            }
            remaining *= 1. - chance;
        }
        let rolls = numeric(&info["Drop rolls"])?;
        if !rolls.is_finite() || !(1.0..=100.0).contains(&rolls) || rolls.fract() != 0. {
            return None;
        }
        for n in outputs.values_mut() {
            *n *= rolls;
        }
        if remaining > 0. {
            *outputs.entry(fallback?).or_default() += remaining.powf(rolls);
        }
        return Some(Yield { outputs });
    }
    // Structured expected yield from the Drillable component:
    // pieces x mean rolls x ordered-chance success probability,
    // aggregated per resource by the extractor. Covers
    // non-guaranteed and multi-resource deposits and both
    // empty-TechType kyanite prefabs (separate by_entity records
    // resolving to the loose Kyanite TechType).
    if let Some(expected) = info["Deposit expected yield"].as_str() {
        let mut outputs = BTreeMap::new();
        for part in expected.split(';') {
            let (name, value) = part.trim().rsplit_once(':')?;
            let tech = resolve(name)?;
            let value = value.trim().parse::<f64>().ok()?;
            if !value.is_finite() || value < 0. {
                return None;
            }
            *outputs.entry(tech).or_default() += value;
        }
        if !outputs.is_empty() {
            return Some(Yield { outputs });
        }
        return None;
    }
    // A measured whole-deposit range is available only for guaranteed single-
    // resource deposits. Missing geometry/chances stay unknown, not zero.
    let resource = info["Deposit resources"].as_str()?;
    if resource.contains(',') {
        return None;
    }
    let tech = resolve(resource)?;
    if let Some(parameters) = info["Deposit chance parameters"].as_str() {
        let (name, chance) = parameters.split_once(':')?;
        let chance = chance.trim().parse::<f64>().ok()?;
        if parameters.contains(';') || resolve(name)? != tech || !chance.is_finite() || chance < 1.
        {
            return None;
        }
    }
    let range = info["Whole deposit yield"].as_str()?;
    let (low, high) = range.split_once('–')?;
    let (low, high) = (low.parse::<f64>().ok()?, high.parse::<f64>().ok()?);
    if !low.is_finite() || !high.is_finite() || low < 0. || high < low {
        return None;
    }
    let expected = (low + high) * 0.5;
    Some(Yield {
        outputs: BTreeMap::from([(tech, expected)]),
    })
}
/// TechFragment placeholder distribution: ordered chance tests,
/// first success wins, fallback takes the remaining mass. Returns
/// None when any outcome is unknown, so callers keep the placeholder
/// rather than redistributing unknown mass to known TechTypes.
pub fn random_tech_distribution(
    info: &Value,
    names: &BTreeMap<String, String>,
) -> Option<Vec<(String, f64)>> {
    let parameters = info["Random tech parameters"].as_str()?;
    let mut remaining = 1.;
    let mut outputs: BTreeMap<String, f64> = BTreeMap::new();
    let mut fallback = None;
    for part in parameters.split(';') {
        let (name, value) = part.trim().split_once(':')?;
        if name == "fallback" {
            if value.trim() == "Unknown" {
                return None;
            }
            fallback = Some(resolve_name(value, names)?);
            continue;
        }
        if name == "Unknown" {
            return None;
        }
        let tech = resolve_name(name, names)?;
        let chance = value.trim().parse::<f64>().ok()?;
        if !chance.is_finite() {
            return None;
        }
        let chance = chance.clamp(0., 1.);
        if remaining * chance > 0. {
            *outputs.entry(tech).or_default() += remaining * chance;
        }
        remaining *= 1. - chance;
    }
    if remaining > 0. {
        *outputs.entry(fallback?).or_default() += remaining;
    }
    Some(outputs.into_iter().collect())
}
pub fn resolve_name(name: &str, names: &BTreeMap<String, String>) -> Option<String> {
    let name = name.trim();
    // Deposit TechTypes share localized names with their loose materials.
    // Prefer a literal TechType; localized resource labels resolve only to
    // a unique non-deposit item, never the first alphabetical match.
    if let Some((tech, _)) = names
        .iter()
        .find(|(tech, _)| tech.eq_ignore_ascii_case(name))
    {
        return Some(tech.clone());
    }
    let mut matches = names
        .iter()
        .filter(|(tech, title)| !tech.starts_with("Drillable") && title.eq_ignore_ascii_case(name));
    let (tech, _) = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(tech.clone())
    }
}

/// The common GUI/MCP expected-yield boundary. Unknown deposits are not pickups.
pub fn for_entity(
    info: &Value,
    names: &BTreeMap<String, String>,
    tech: &str,
    kind: atlas_core::Kind,
) -> Option<Yield> {
    // A creature's drop rule describes an event (walking, damage, death), not
    // a finite guaranteed yield for each initial member of its population.
    if matches!(kind, atlas_core::Kind::Fauna | atlas_core::Kind::Eggs) {
        return None;
    }
    from_info(info, names)
        .or_else(|| {
            // Harvestable flora and food (sulfur plants, creepvine) carry
            // their output in TechData rather than a drop rule. One unit
            // per expected plant is the estimate; regrowth is renewable
            // production, not part of this finite total.
            if matches!(
                kind,
                atlas_core::Kind::Flora | atlas_core::Kind::Food | atlas_core::Kind::Material
            ) && !is_deposit(info, tech)
                && let Some(output) = info["Harvest output"].as_str()
                && let Some(output) = resolve_name(output, names)
            {
                return Some(Yield {
                    outputs: BTreeMap::from([(output, 1.)]),
                });
            }
            None
        })
        .or_else(|| {
            (kind == atlas_core::Kind::Material && !tech.is_empty() && !is_deposit(info, tech))
                .then(|| Yield {
                    outputs: BTreeMap::from([(tech.into(), 1.)]),
                })
        })
}

#[cfg(test)]
mod acquisition_tests {
    use super::*;
    #[test]
    fn missing_deposit_yield_is_not_silently_one_loose_pickup() {
        let names = BTreeMap::new();
        assert!(
            for_entity(
                &Value::Null,
                &names,
                "DrillableCopper",
                atlas_core::Kind::Material
            )
            .is_none()
        );
        assert_eq!(
            for_entity(&Value::Null, &names, "Copper", atlas_core::Kind::Material)
                .unwrap()
                .outputs["Copper"],
            1.
        );
        assert!(for_entity(&Value::Null, &names, "Peeper", atlas_core::Kind::Fauna).is_none());
        let names = BTreeMap::from([("Sulfur".into(), "Sulfur".into())]);
        assert_eq!(
            for_entity(
                &serde_json::json!({"Harvest output": "Sulfur"}),
                &names,
                "SulfurPlant",
                atlas_core::Kind::Flora
            )
            .unwrap()
            .outputs["Sulfur"],
            1.
        );
        let names = BTreeMap::from([("Gold".into(), "Gold".into())]);
        assert!(
            for_entity(
                &serde_json::json!({"Drop chance parameters":"fallback: Gold","Drop rolls":"1"}),
                &names,
                "SeaTreader",
                atlas_core::Kind::Fauna
            )
            .is_none()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn ordered_chances_and_fallback() {
        let names = BTreeMap::from([
            ("Gold".into(), "Gold".into()),
            ("Silver".into(), "Silver ore".into()),
            ("Lead".into(), "Lead".into()),
        ]);
        let y=from_info(&json!({"Drop chance parameters":"Gold: 0.25; Silver ore: 0.5; fallback: Lead","Drop rolls":"1"}),&names).unwrap();
        assert_eq!(y.outputs["Gold"], 0.25);
        assert_eq!(y.outputs["Silver"], 0.375);
        assert_eq!(y.outputs["Lead"], 0.375);
    }
    #[test]
    fn localized_deposit_names_never_replace_loose_resource() {
        let names = BTreeMap::from([
            ("Titanium".into(), "Titanium".into()),
            ("DrillableTitanium".into(), "Titanium".into()),
            ("Copper".into(), "Copper ore".into()),
            ("DrillableCopper".into(), "Copper ore".into()),
        ]);
        let y=from_info(&json!({"Drop chance parameters":"Copper ore: 0.5; fallback: Titanium","Drop rolls":"1"}),&names).unwrap();
        assert_eq!(y.outputs["Copper"], 0.5);
        assert_eq!(y.outputs["Titanium"], 0.5);
        assert!(!y.outputs.contains_key("DrillableTitanium"));
    }
    #[test]
    fn chance_outside_unit_interval_clamps_like_the_game() {
        let names = BTreeMap::from([
            ("Gold".into(), "Gold".into()),
            ("Silver".into(), "Silver ore".into()),
            ("Lead".into(), "Lead".into()),
        ]);
        // Chance >= 1 always succeeds and shadows later entries.
        let y=from_info(&json!({"Drop chance parameters":"Gold: 1.5; Silver ore: 0.5; fallback: Lead","Drop rolls":"1"}),&names).unwrap();
        assert_eq!(y.outputs["Gold"], 1.);
        assert!(!y.outputs.contains_key("Silver"));
        let distribution = random_tech_distribution(
            &json!({"Random tech parameters":"Gold: 0.25; Silver: 2; fallback: Lead"}),
            &names,
        )
        .unwrap();
        assert_eq!(
            distribution,
            vec![("Gold".into(), 0.25), ("Silver".into(), 0.75)]
        );
        assert!(
            random_tech_distribution(
                &json!({"Random tech parameters":"Unknown: 0.5; fallback: Lead"}),
                &names,
            )
            .is_none()
        );
    }
    #[test]
    fn whole_deposit_average() {
        let names = BTreeMap::from([("Titanium".into(), "Titanium".into())]);
        let y = from_info(
            &json!({"Deposit resources":"Titanium","Whole deposit yield":"8–16"}),
            &names,
        )
        .unwrap();
        assert_eq!(y.outputs["Titanium"], 12.);
    }
    #[test]
    fn serialized_deposit_chance_guards_mean_and_empty_tech_equipment() {
        let names = BTreeMap::from([("Crystal".into(), "Crystal".into())]);
        let mut info = json!({"Deposit resources":"Crystal","Whole deposit yield":"6–12","Deposit chance parameters":"Crystal: 1"});
        assert!(is_deposit(&info, ""));
        assert_eq!(from_info(&info, &names).unwrap().outputs["Crystal"], 9.);
        info["Deposit chance parameters"] = json!("Crystal: 0.35");
        assert!(from_info(&info, &names).is_none());
        assert!(for_entity(&info, &names, "Crystal", atlas_core::Kind::Material).is_none());
    }
    #[test]
    fn deposit_expected_yield_covers_chance_and_kyanite() {
        // Both kyanite deposits have an empty TechType and resolve
        // to loose Kyanite; the large prefab simply carries a
        // larger expected value from its greater piece count.
        let names = BTreeMap::from([
            ("Kyanite".into(), "Kyanite".into()),
            ("Nickel".into(), "Nickel ore".into()),
        ]);
        let small = json!({"Deposit expected yield":"Kyanite: 3.15"});
        assert!(is_deposit(&small, ""));
        assert_eq!(from_info(&small, &names).unwrap().outputs["Kyanite"], 3.15);
        let large = json!({"Deposit expected yield":"Kyanite: 11.25; Nickel ore: 3.75"});
        let y = from_info(&large, &names).unwrap();
        assert_eq!(y.outputs["Kyanite"], 11.25);
        assert_eq!(y.outputs["Nickel"], 3.75);
        assert!(from_info(&json!({"Deposit expected yield":"Kyanite: -1"}), &names).is_none());
    }
}
