//! Conservative reachability evidence joined from files Atlas already
//! imports. This never deletes imported entries: it only decides whether
//! an entry belongs behind the unused-entry filters.
//!
//! A scanner prefab existing is not proof that the object can be found.
//! For a resource-like scanner target, Atlas therefore requires positive
//! evidence from at least one recovered route before treating it as
//! obtainable: a fixed world placement or spawn candidate, a current
//! crafting output or use, a field-guide source, or a blueprint route.
//! If any evidence file needed for that judgement is missing or
//! malformed, classification fails safe and nothing is hidden by this
//! graph. Authored scene objects, creatures, fragments and story objects
//! are not classified by absence from the world-entity list alone; the
//! Encyclopedia caller additionally requires resource components before
//! applying the resource rule.

use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

const MAX_EVIDENCE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub(crate) struct Evidence {
    complete: bool,
    world_techs: BTreeSet<String>,
    current_recipe_techs: BTreeSet<String>,
    current_crafted_techs: BTreeSet<String>,
    current_recipe_uses: BTreeSet<String>,
    legacy_recipe_techs: BTreeSet<String>,
    raw_recipe_techs: BTreeSet<String>,
    sourced_techs: BTreeSet<String>,
    blueprint_techs: BTreeSet<String>,
}

impl Evidence {
    pub(crate) fn load(root: &Path) -> Self {
        let metadata = read_json(root, "metadata.json");
        let identifiers = read_json(root, "entity-identifiers.json");
        let recipes = read_json(root, "recipes.json");
        let field_guide = read_json(root, "field-guide.json");
        let planning = read_json(root, "planning.json");
        let tech_info = read_json(root, "tech-info.json");
        Self::from_values(
            metadata.as_ref(),
            identifiers.as_ref(),
            recipes.as_ref(),
            field_guide.as_ref(),
            planning.as_ref(),
            tech_info.as_ref(),
        )
    }

    fn from_values(
        metadata: Option<&Value>,
        identifiers: Option<&Value>,
        recipes: Option<&Value>,
        field_guide: Option<&Value>,
        planning: Option<&Value>,
        tech_info: Option<&Value>,
    ) -> Self {
        let mut evidence = Self::default();
        let metadata_ok = metadata
            .is_some_and(|value| value["types"].is_array() && value["candidates"].is_object());
        let identifiers_ok = identifiers.is_some_and(Value::is_object);
        let recipes_ok = recipes.is_some_and(Value::is_array);
        let field_guide_ok = field_guide
            .is_some_and(|value| value["resources"].is_array() && value["foods"].is_array());
        let planning_ok = planning.is_some_and(|value| {
            value["blueprints"].is_object() && value["default_blueprints"].is_array()
        });
        let tech_info_ok = tech_info.is_some_and(|value| value["by_tech"].is_object());
        evidence.complete = metadata_ok
            && identifiers_ok
            && recipes_ok
            && field_guide_ok
            && planning_ok
            && tech_info_ok;

        if let Some(metadata) = metadata {
            let types = metadata["types"].as_array().into_iter().flatten();
            for entity in types.clone() {
                if let Some(tech) = entity["tech"].as_str().filter(|tech| !tech.is_empty()) {
                    evidence.world_techs.insert(tech.to_owned());
                }
            }
            let type_techs: Vec<Option<&str>> = types
                .map(|entity| entity["tech"].as_str().filter(|tech| !tech.is_empty()))
                .collect();
            for candidate in metadata["candidates"]
                .as_object()
                .into_iter()
                .flat_map(|candidates| candidates.values())
                .filter_map(Value::as_array)
                .flatten()
            {
                if let Some(tech) = candidate["entity"]
                    .as_u64()
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| type_techs.get(index))
                    .copied()
                    .flatten()
                {
                    evidence.world_techs.insert(tech.to_owned());
                }
            }
        }
        if let Some(identifiers) = identifiers.and_then(Value::as_object) {
            for identifier in identifiers.values() {
                if let Some(tech) = identifier["tech_name"]
                    .as_str()
                    .filter(|tech| !tech.is_empty())
                {
                    evidence.world_techs.insert(tech.to_owned());
                }
            }
        }

        if let Some(recipes) = recipes.and_then(Value::as_array) {
            let tech_by_recipe: BTreeMap<&str, &str> = recipes
                .iter()
                .filter_map(|recipe| Some((recipe["id"].as_str()?, recipe["tech_type"].as_str()?)))
                .collect();
            for recipe in recipes {
                let Some(tech) = recipe["tech_type"].as_str().filter(|tech| !tech.is_empty())
                else {
                    continue;
                };
                let legacy = recipe["legacy"].as_bool().unwrap_or(false);
                let ingredients = recipe["ingredients"].as_array();
                if legacy {
                    evidence.legacy_recipe_techs.insert(tech.to_owned());
                } else {
                    evidence.current_recipe_techs.insert(tech.to_owned());
                    if ingredients.is_some_and(|ingredients| !ingredients.is_empty()) {
                        evidence.current_crafted_techs.insert(tech.to_owned());
                    }
                    for ingredient in ingredients.into_iter().flatten() {
                        if let Some(ingredient_tech) = ingredient["item"]
                            .as_str()
                            .and_then(|id| tech_by_recipe.get(id))
                        {
                            evidence
                                .current_recipe_uses
                                .insert((*ingredient_tech).to_owned());
                        }
                    }
                }
                if ingredients.is_some_and(|ingredients| ingredients.is_empty()) {
                    evidence.raw_recipe_techs.insert(tech.to_owned());
                }
            }
        }

        if let Some(field_guide) = field_guide {
            for resource in field_guide["resources"].as_array().into_iter().flatten() {
                let Some(tech) = resource["tech"].as_str().filter(|tech| !tech.is_empty()) else {
                    continue;
                };
                let has_source = resource["source"]
                    .as_array()
                    .is_some_and(|source| !source.is_empty());
                let category = resource["category"].as_str().unwrap_or("unknown");
                if has_source || category != "unknown" {
                    evidence.sourced_techs.insert(tech.to_owned());
                }
            }
            for food in field_guide["foods"].as_array().into_iter().flatten() {
                for key in ["tech", "plant_tech", "map_tech"] {
                    if let Some(tech) = food[key].as_str().filter(|tech| !tech.is_empty()) {
                        evidence.sourced_techs.insert(tech.to_owned());
                    }
                }
            }
        }

        if let Some(planning) = planning {
            for tech in planning["default_blueprints"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                evidence.blueprint_techs.insert(tech.to_owned());
            }
            if let Some(blueprints) = planning["blueprints"].as_object() {
                for (tech, routes) in blueprints {
                    if routes.as_array().is_some_and(|routes| !routes.is_empty()) {
                        evidence.blueprint_techs.insert(tech.clone());
                    }
                }
            }
        }
        if let Some(by_tech) = tech_info.and_then(|value| value["by_tech"].as_object()) {
            for (tech, info) in by_tech {
                if info.get("Blueprint unlocked").is_some()
                    || info.get("Fragments to unlock").is_some()
                {
                    evidence.blueprint_techs.insert(tech.clone());
                }
            }
        }
        evidence
    }

    /// A resource with a scanner/prefab record but no recovered normal
    /// route into the world or current crafting graph.
    pub(crate) fn resource_is_unobtainable(&self, tech: &str) -> bool {
        self.complete
            && !tech.is_empty()
            && !self.world_techs.contains(tech)
            && !self.current_crafted_techs.contains(tech)
            && !self.current_recipe_uses.contains(tech)
            && !self.sourced_techs.contains(tech)
            && !self.blueprint_techs.contains(tech)
    }

    /// Whether a TechType itself is only represented by legacy recipes
    /// or by an unobtainable raw-material record.
    pub(crate) fn tech_is_unused(&self, tech: &str) -> bool {
        (self.legacy_recipe_techs.contains(tech) && !self.current_recipe_techs.contains(tech))
            || (self.raw_recipe_techs.contains(tech) && self.resource_is_unobtainable(tech))
    }

    /// Crafting rows carry their own legacy flag; a current raw row can
    /// still be unused when the reachability graph finds no route to it.
    pub(crate) fn recipe_is_unused(&self, tech: &str, legacy: bool, has_ingredients: bool) -> bool {
        legacy || (!has_ingredients && self.resource_is_unobtainable(tech))
    }

    #[cfg(test)]
    pub(crate) fn complete_for_test(
        world_techs: &[&str],
        current_recipe_uses: &[&str],
        sourced_techs: &[&str],
        blueprint_techs: &[&str],
    ) -> Self {
        Self {
            complete: true,
            world_techs: world_techs.iter().map(|tech| (*tech).to_owned()).collect(),
            current_recipe_uses: current_recipe_uses
                .iter()
                .map(|tech| (*tech).to_owned())
                .collect(),
            sourced_techs: sourced_techs
                .iter()
                .map(|tech| (*tech).to_owned())
                .collect(),
            blueprint_techs: blueprint_techs
                .iter()
                .map(|tech| (*tech).to_owned())
                .collect(),
            ..Self::default()
        }
    }
}

fn read_json(root: &Path, name: &str) -> Option<Value> {
    let path = root.join(name);
    if !std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() <= MAX_EVIDENCE_BYTES) {
        return None;
    }
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence() -> Evidence {
        let metadata = serde_json::json!({
            "types": [
                {"tech": "PlacedOre"},
                {"tech": "CandidateOre"},
                {"tech": ""}
            ],
            "candidates": {"1": [{"entity": 1}]}
        });
        let identifiers = serde_json::json!({
            "a": {"tech_name": "PlacedOre"},
            "b": {"tech_name": null}
        });
        let recipes = serde_json::json!([
            {"id": "placed", "tech_type": "PlacedOre", "legacy": false, "ingredients": []},
            {"id": "candidate", "tech_type": "CandidateOre", "legacy": false, "ingredients": []},
            {"id": "orphan", "tech_type": "OrphanOre", "legacy": false, "ingredients": []},
            {"id": "legacy_use", "tech_type": "LegacyThing", "legacy": true,
             "ingredients": [{"item": "orphan", "quantity": 1}]},
            {"id": "dropped", "tech_type": "DroppedOre", "legacy": false, "ingredients": []},
            {"id": "current_use", "tech_type": "CurrentThing", "legacy": false,
             "ingredients": [{"item": "dropped", "quantity": 1}]},
            {"id": "crafted", "tech_type": "CraftedOre", "legacy": false,
             "ingredients": [{"item": "placed", "quantity": 1}]},
            {"id": "sourced", "tech_type": "SourcedOre", "legacy": false, "ingredients": []},
            {"id": "fragment", "tech_type": "FragmentOre", "legacy": false, "ingredients": []}
        ]);
        let field_guide = serde_json::json!({
            "resources": [
                {"tech": "OrphanOre", "category": "unknown", "source": []},
                {"tech": "SourcedOre", "category": "regrow", "source": ["FruitPlant"]}
            ],
            "foods": []
        });
        let planning = serde_json::json!({
            "blueprints": {},
            "default_blueprints": []
        });
        let tech_info = serde_json::json!({
            "by_tech": {
                "FragmentOre": {"Fragments to unlock": "2", "Blueprint unlocked": "Thing"}
            }
        });
        Evidence::from_values(
            Some(&metadata),
            Some(&identifiers),
            Some(&recipes),
            Some(&field_guide),
            Some(&planning),
            Some(&tech_info),
        )
    }

    #[test]
    fn resource_graph_requires_positive_route_evidence() {
        let evidence = evidence();
        assert!(evidence.resource_is_unobtainable("OrphanOre"));
        assert!(evidence.tech_is_unused("OrphanOre"));
        assert!(evidence.recipe_is_unused("OrphanOre", false, false));
        for tech in [
            "PlacedOre",
            "CandidateOre",
            "DroppedOre",
            "CraftedOre",
            "SourcedOre",
            "FragmentOre",
        ] {
            assert!(!evidence.resource_is_unobtainable(tech), "{tech}");
            assert!(!evidence.tech_is_unused(tech), "{tech}");
        }
        assert!(evidence.tech_is_unused("LegacyThing"));
        assert!(evidence.recipe_is_unused("LegacyThing", true, true));
    }

    #[test]
    fn incomplete_evidence_never_hides_a_resource() {
        let evidence = Evidence::from_values(None, None, None, None, None, None);
        assert!(!evidence.resource_is_unobtainable("OrphanOre"));
        assert!(!evidence.recipe_is_unused("OrphanOre", false, false));
        // The imported legacy flag is explicit evidence on its own.
        assert!(evidence.recipe_is_unused("LegacyThing", true, true));
    }
}
