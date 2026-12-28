//! Shared OR-based capability filters used by object lists and biome summaries.
use atlas_core::{Entity, Kind, kind};
use std::collections::BTreeSet;

pub struct TypeFilters {
    pub selected: BTreeSet<String>,
    pub properties: serde_json::Value,
}
impl TypeFilters {
    pub fn load() -> Self {
        Self {
            selected: BTreeSet::new(),
            properties: serde_json::from_str(atlas_core::assets::text("object-capabilities.json"))
                .expect("Game object capabilities"),
        }
    }
    pub fn options() -> Vec<(&'static str, &'static str)> {
        let mut options = vec![
            ("Scannable", "Scannable"),
            ("Item", "Item"),
            ("Pickupable", "Pickupable"),
            ("Interactive", "Interactive"),
            ("Fragment", "Fragment"),
            ("PDA", "PDA"),
            ("DataBox", "Data Boxes"),
            ("Fauna", "Fauna"),
            ("Flora", "Flora"),
            ("SceneryTechnical", "Scenery, Technical"),
        ];
        for k in Kind::ALL {
            if !matches!(
                k,
                Kind::Fauna | Kind::Flora | Kind::Fragment | Kind::PDA | Kind::DataBox
            ) {
                options.push((k.label(), k.label()));
            }
        }
        options
    }
    // An empty selection admits everything; selected capabilities are combined with OR.
    /// Whether one filter key matches an entity. Scenery and
    /// Technical share one browsing classification in the UI, so
    /// their merged key matches either imported property.
    pub fn has(&self, entity: &Entity, key: &str) -> bool {
        if key == "SceneryTechnical" {
            return self.properties[&entity.id]["Scenery"].as_bool() == Some(true)
                || self.properties[&entity.id]["Technical"].as_bool() == Some(true);
        }
        self.properties[&entity.id][key].as_bool() == Some(true) || key == kind(entity).label()
    }
    pub fn matches(&self, entity: &Entity) -> bool {
        self.selected.is_empty() || self.selected.iter().any(|key| self.has(entity, key))
    }
    pub fn pickupable(&self, entity: &Entity) -> &'static str {
        match self.properties[&entity.id]["Pickupable"].as_bool() {
            Some(true) => "Yes",
            Some(false) => "No",
            None => "Not extracted",
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_are_union_and_empty_means_everything() {
        let a = Entity {
            id: "a".into(),
            name: "a".into(),
            tech: "".into(),
            prefab: "".into(),
        };
        let b = Entity {
            id: "b".into(),
            name: "b".into(),
            tech: "".into(),
            prefab: "".into(),
        };
        let c = Entity {
            id: "c".into(),
            name: "c".into(),
            tech: "".into(),
            prefab: "".into(),
        };
        let mut filters = TypeFilters {
            selected: BTreeSet::new(),
            properties: serde_json::json!({"a":{"Pickupable":true},"b":{"Scannable":true},"c":{"Pickupable":null}}),
        };
        assert!(filters.matches(&a) && filters.matches(&b) && filters.matches(&c));
        filters.selected.insert("Pickupable".into());
        assert!(filters.matches(&a) && !filters.matches(&b) && !filters.matches(&c));
        filters.selected.insert("Scannable".into());
        assert!(filters.matches(&a) && filters.matches(&b) && !filters.matches(&c));
        assert_eq!(filters.pickupable(&c), "Not extracted");
    }
}
