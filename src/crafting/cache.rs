//! Derived crafting data is rebuilt only when its input key changes.
use super::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
#[derive(Default)]
pub(super) struct BrowseIndex {
    ordered: Vec<Arc<Item>>,
    pub(super) by_id: BTreeMap<String, Arc<Item>>,
    text: BTreeMap<String, Vec<String>>,
    /// Rows hidden by default and grouped under Legacy Recipes when
    /// shown: classified unused, or flagged legacy while evidence is
    /// incomplete with no strong route (definite or potential) to
    /// rescue them. A legacy flag with route evidence is not in
    /// this set, so current items an older import mis-flagged (and
    /// scan-route rows awaiting fragment evidence) stay in their
    /// normal category, under the reimport notice.
    legacy_group: BTreeSet<String>,
    cached: Option<(FilterKey, Arc<BrowseResult>)>,
}
#[derive(PartialEq, Eq)]
struct FilterKey {
    query: String,
    legacy: bool,
    selected_only: bool,
    only_unused: bool,
    selected: BTreeSet<String>,
}
#[derive(Default)]
pub(super) struct BrowseResult {
    pub(super) items: Vec<Arc<Item>>,
    pub(super) tree: CategoryNode,
}
impl BrowseIndex {
    pub(super) fn new(catalog: &Catalog, evidence: &crate::reachability::Evidence) -> Self {
        let mut index = Self::default();
        for item in catalog.items.values() {
            let legacy_signal = item.legacy || item.blacklisted;
            let legacy_group = evidence.recipe_groups_as_legacy(
                &item.tech_type,
                legacy_signal,
                !item.ingredients.is_empty(),
            );
            if legacy_group {
                index.legacy_group.insert(item.id.clone());
            }
            index.text.insert(
                item.id.clone(),
                vec![
                    item.name.to_lowercase(),
                    item.id.to_lowercase(),
                    item.tech_type.to_lowercase(),
                    crate::identifiers::tech_id(&item.tech_type)
                        .map(|id| format!("{id} [{id}]"))
                        .unwrap_or_default(),
                    item.category.to_lowercase(),
                    item.group.clone().unwrap_or_default().to_lowercase(),
                    item.menu_node_ids.join(" ").to_lowercase(),
                    if item.blacklisted { "blacklisted" } else { "" }.into(),
                    if item.grouped { "grouped" } else { "" }.into(),
                    if item.station_craftable {
                        "station craftable"
                    } else {
                        ""
                    }
                    .into(),
                    if item.menu_paths_approximate {
                        "approximate menu"
                    } else {
                        ""
                    }
                    .into(),
                    category_path(item, legacy_group).join(" ").to_lowercase(),
                ],
            );
            let item = Arc::new(item.clone());
            index.by_id.insert(item.id.clone(), item.clone());
            index.ordered.push(item);
        }
        // Authored CraftData/menu order is the game's
        // presentation order; alphabetical only breaks ties and
        // covers older imports without authored indices.
        index.ordered.sort_by(|a, b| {
            let key = |item: &Item| item.authored_index.or(item.menu_index).unwrap_or(u64::MAX);
            key(a)
                .cmp(&key(b))
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
        index
    }
    pub(super) fn is_legacy_group(&self, id: &str) -> bool {
        self.legacy_group.contains(id)
    }
    pub(super) fn filter(
        &mut self,
        plan: &Plan,
        query: String,
        legacy: bool,
        selected_only: bool,
        only_unused: bool,
    ) -> Arc<BrowseResult> {
        let key = FilterKey {
            query,
            legacy,
            selected_only,
            only_unused,
            selected: plan.selected.keys().cloned().collect(),
        };
        if let Some((previous, result)) = &self.cached
            && previous == &key
        {
            return result.clone();
        }
        let mut result = BrowseResult::default();
        for item in &self.ordered {
            let selected = key.selected.contains(&item.id);
            // Show Legacy Recipes adds the legacy group to the
            // full list; Show Only Unused lists exactly that
            // group. Without either, legacy rows do not show at
            // all, selected or not.
            if (!self.legacy_group.contains(&item.id) || legacy || only_unused)
                && (!only_unused || self.legacy_group.contains(&item.id))
                && (!selected_only || selected)
                && self.text[&item.id]
                    .iter()
                    .any(|text| text.contains(&key.query))
            {
                result.items.push(item.clone());
                // Menu order first (the game's station menus),
                // authored CraftData order for Builder pieces and
                // other menu-less items.
                let order = item.menu_index.or(item.authored_index).unwrap_or(u64::MAX);
                let mut branch = &mut result.tree;
                branch.order = branch.order.min(order);
                for part in category_path(item, self.legacy_group.contains(&item.id)) {
                    branch = branch.children.entry(part.into()).or_default();
                    branch.order = branch.order.min(order);
                }
                branch.items.push(item.clone());
            }
        }
        let result = Arc::new(result);
        self.cached = Some((key, result.clone()));
        result
    }
}
pub(super) use crate::crafting_model_cache::{Calculation, CalculationCache, ChecklistCache};
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_calculation_benchmark_when_requested() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        let catalog =
            Catalog::parse(&std::fs::read_to_string(root.join("recipes.json")).unwrap()).unwrap();
        let mut plan = Plan::default();
        for item in catalog
            .items
            .values()
            .filter(|i| !i.legacy && !i.ingredients.is_empty())
            .take(40)
        {
            plan.selected.insert(item.id.clone(), 10);
        }
        let stock = BTreeMap::new();
        let start = std::time::Instant::now();
        for _ in 0..100 {
            let nodes = catalog.with_inventory(&plan, &stock).unwrap();
            std::hint::black_box(catalog.remaining_levels(&nodes));
        }
        let baseline = start.elapsed().as_secs_f64() * 1e6 / 100.;
        let mut cache = CalculationCache::default();
        cache.get(&catalog, &plan, &stock, 0, false).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(cache.get(&catalog, &plan, &stock, 0, false).unwrap());
        }
        println!(
            "crafting calculation: uncached {baseline:.3} us/call; cached {:.3} us/call",
            start.elapsed().as_secs_f64() * 1e6 / 1000.
        );
    }
    #[test]
    fn unchanged_inputs_reuse_results_and_edits_invalidate_the_right_cache() {
        let c=Catalog::parse(r#"[{"id":"a","name":"A","tech_type":"A","category":"Tools","ingredients":[{"item":"raw","quantity":2}]},{"id":"raw","name":"Raw","tech_type":"Raw","category":"Raw materials"},{"id":"orphan","name":"Orphan ore","tech_type":"OrphanOre","category":"Raw materials"},{"id":"old","name":"Old thing","tech_type":"OldThing","category":"Tools","legacy":true,"ingredients":[{"item":"raw","quantity":1}]},{"id":"cut","name":"Cut thing","tech_type":"CutThing","category":"Interior Module","ingredients":[{"item":"raw","quantity":1}]}]"#).unwrap();
        let mut p = Plan::default();
        p.selected.insert("a".into(), 1);
        let stock = BTreeMap::new();
        let mut cache = CalculationCache::default();
        let a = cache.get(&c, &p, &stock, 1, false).unwrap();
        let b = cache.get(&c, &p, &stock, 1, false).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        p.gathered.insert("a".into());
        assert!(Arc::ptr_eq(
            &a,
            &cache.get(&c, &p, &stock, 1, false).unwrap()
        ));
        p.selected.insert("a".into(), 2);
        let b = cache.get(&c, &p, &stock, 1, false).unwrap();
        assert!(!Arc::ptr_eq(&a, &b));
        assert_eq!(b.nodes[0].quantity, 2);
        let owned = BTreeMap::from([("a".into(), 2)]);
        assert!(cache.get(&c, &p, &owned, 2, true).unwrap().nodes.is_empty());
        assert!(
            !cache
                .get(&c, &p, &owned, 2, false)
                .unwrap()
                .nodes
                .is_empty()
        );
        let mut check = ChecklistCache::default();
        let calculation = cache.get(&c, &p, &stock, 1, false).unwrap();
        check.refresh(&c, &calculation, &p.gathered);
        // "a" x 2 is checked, so its 4 raw are deducted to zero.
        assert!(check.checklist.is_complete("a"));
        assert!(check.checklist.is_complete("raw"));
        assert_eq!(check.remaining_levels[&0]["raw"], 0);
        // Unchecking the covered raw does not uncheck "a" above it.
        p.set_checked("raw", false);
        check.refresh(&c, &calculation, &p.gathered);
        assert!(check.checklist.is_complete("a"));
        assert!(check.checklist.is_complete("raw"));
        // Unchecking "a" itself restores the raw count.
        p.set_checked("a", false);
        check.refresh(&c, &calculation, &p.gathered);
        assert_eq!(check.checklist.remaining("a"), 2);
        assert_eq!(check.checklist.remaining("raw"), 4);
        assert_eq!(check.remaining_levels[&0]["raw"], 4);
        let evidence = crate::reachability::Evidence::complete_for_test(&["Raw"], &[], &[], &["A"]);
        let mut index = BrowseIndex::new(&c, &evidence);
        let a = index.filter(&p, "".into(), false, false, false);
        let b = index.filter(&p, "".into(), false, false, false);
        assert!(Arc::ptr_eq(&a, &b));
        assert_eq!(
            a.items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "raw"]
        );
        let b = index.filter(&p, "raw".into(), false, false, false);
        assert_eq!(
            b.items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["raw"]
        );
        // The unflagged cut recipe and the unobtainable raw row are
        // hidden by default, grouped under Legacy Recipes when shown.
        assert!(index.is_legacy_group("cut"));
        assert!(index.is_legacy_group("orphan"));
        assert!(!index.is_legacy_group("a"));
        let shown = index.filter(&p, "".into(), true, false, false);
        assert_eq!(
            shown
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "cut", "old", "orphan", "raw"]
        );
        assert!(shown.tree.children.contains_key("Legacy Recipes"));
        let only_unused = index.filter(&p, "".into(), false, false, true);
        assert_eq!(
            only_unused
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["cut", "old", "orphan"]
        );
        // Exactly the legacy group: with incomplete evidence the
        // legacy flag alone groups "old", nothing is classified
        // unused, and the selected current row "a" stays out even
        // under Show Selected Only.
        let mut incomplete = BrowseIndex::new(&c, &crate::reachability::Evidence::default());
        let only_group = incomplete.filter(&p, "".into(), true, false, true);
        assert_eq!(
            only_group
                .items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["old"]
        );
        let selected_only = incomplete.filter(&p, "".into(), true, true, true);
        assert!(selected_only.items.is_empty());
        // A sourced legacy row (Below Zero cooked/cured shape)
        // stays in its normal category even while evidence is
        // incomplete: the flag alone does not group it.
        let sourced = crate::reachability::Evidence::sourced_incomplete_for_test(&["OldThing"]);
        let index = BrowseIndex::new(&c, &sourced);
        assert!(!index.is_legacy_group("old"));
    }

    #[test]
    fn blacklisted_rows_hide_without_show_legacy_even_when_selected() {
        let c = Catalog::parse(
            r#"[{"id":"a","name":"A","tech_type":"A","category":"Tools","ingredients":[{"item":"raw","quantity":1}]},{"id":"raw","name":"Raw","tech_type":"Raw","category":"Raw materials"},{"id":"black","name":"Black","tech_type":"Black","category":"Crafted items","blacklisted":true,"station_craftable":true,"ingredients":[{"item":"raw","quantity":1}]}]"#,
        )
        .unwrap();
        let evidence = crate::reachability::Evidence::complete_for_test(&["Raw"], &[], &[], &["A"]);
        let mut index = BrowseIndex::new(&c, &evidence);
        assert!(index.is_legacy_group("black"));
        let mut plan = Plan::default();
        plan.selected.insert("black".into(), 1);
        let hidden = index.filter(&plan, "".into(), false, false, false);
        assert!(!hidden.items.iter().any(|item| item.id == "black"));
        let shown = index.filter(&plan, "".into(), true, false, false);
        assert!(shown.items.iter().any(|item| item.id == "black"));
        assert!(shown.tree.children.contains_key("Legacy Recipes"));
        assert!(
            !shown
                .tree
                .children
                .get("Fabricator")
                .is_some_and(|fabricator| fabricator
                    .children
                    .values()
                    .any(|node| node.items.iter().any(|item| item.id == "black")))
        );
        let only = index.filter(&plan, "".into(), false, false, true);
        assert_eq!(
            only.items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["black"]
        );
    }
}
