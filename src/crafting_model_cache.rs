//! Reusable material expansion and checklist caches for crafting and base planning.
use crate::crafting_model::{Catalog, Checklist, Node, Plan};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub(crate) struct Calculation {
    pub(crate) nodes: Vec<Node>,
    pub(crate) levels: BTreeMap<usize, BTreeMap<String, u64>>,
    pub(crate) spare_items: u64,
}
#[derive(Default)]
pub(crate) struct CalculationCache {
    key: Option<(BTreeMap<String, u64>, u64, bool)>,
    result: Option<Result<Arc<Calculation>, String>>,
}
impl CalculationCache {
    pub(crate) fn get(
        &mut self,
        catalog: &Catalog,
        plan: &Plan,
        stock: &BTreeMap<String, u64>,
        stock_revision: u64,
        use_stock: bool,
    ) -> Result<Arc<Calculation>, String> {
        if self.key.as_ref().is_none_or(|(selected, revision, used)| {
            selected != &plan.selected || *revision != stock_revision || *used != use_stock
        }) {
            let result = catalog
                .with_inventory_and_spare_items(
                    plan,
                    if use_stock {
                        stock
                    } else {
                        const { &BTreeMap::new() }
                    },
                )
                .map(|(nodes, spare_items)| {
                    let levels = catalog.remaining_levels(&nodes);
                    Arc::new(Calculation {
                        nodes,
                        levels,
                        spare_items,
                    })
                });
            self.key = Some((plan.selected.clone(), stock_revision, use_stock));
            self.result = Some(result);
        }
        self.result.as_ref().unwrap().clone()
    }
}
/// Derived remaining counts for one calculation and one set of explicit
/// check-offs. Keeping the calculation `Arc` alive in the cache makes the
/// pointer comparison a sound identity key: a replaced calculation cannot
/// reuse the address while the cache still holds the old one.
#[derive(Default)]
pub(crate) struct ChecklistCache {
    calculation: Option<Arc<Calculation>>,
    gathered: BTreeSet<String>,
    pub(crate) checklist: Checklist,
    pub(crate) remaining_levels: BTreeMap<usize, BTreeMap<String, u64>>,
}
impl ChecklistCache {
    pub(crate) fn refresh(
        &mut self,
        catalog: &Catalog,
        calculation: &Arc<Calculation>,
        gathered: &BTreeSet<String>,
    ) {
        if self
            .calculation
            .as_ref()
            .is_none_or(|previous| !Arc::ptr_eq(previous, calculation))
            || &self.gathered != gathered
        {
            self.checklist = Checklist::from_demand(&calculation.nodes, gathered);
            self.remaining_levels = catalog.deducted_levels(&calculation.nodes, gathered);
            self.calculation = Some(calculation.clone());
            self.gathered = gathered.clone();
        }
    }
}
