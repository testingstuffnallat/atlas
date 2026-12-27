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
    pub(crate) spare_breakdown: BTreeMap<String, u64>,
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
                .with_inventory_and_spare_breakdown(
                    plan,
                    if use_stock {
                        stock
                    } else {
                        const { &BTreeMap::new() }
                    },
                )
                .map(|(nodes, spare_breakdown)| {
                    let levels = catalog.remaining_levels(&nodes);
                    let spare_items = spare_breakdown.values().sum();
                    Arc::new(Calculation {
                        nodes,
                        levels,
                        spare_items,
                        spare_breakdown,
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

/// Collapsible spare-items list shared by Crafting (Hierarchy and
/// Materials by Step) and Base Planner materials: grey heading,
/// normal collapsing arrow, whole heading row toggles, plain grey
/// rows with no icons, badges or selection. Duplicates combined,
/// alphabetical by the displayed (Prefer IDs aware) name. A zero
/// total still shows the heading, with no rows.
pub(crate) fn spare_items_ui(
    ui: &mut eframe::egui::Ui,
    catalog: &Catalog,
    calculation: &Calculation,
    id_salt: &str,
) -> bool {
    use eframe::egui;
    let mut rows: BTreeMap<String, u64> = BTreeMap::new();
    for (id, count) in &calculation.spare_breakdown {
        if *count == 0 {
            continue;
        }
        let name = catalog.items.get(id).map_or_else(
            || crate::identifiers::id_label(id, id),
            |item| {
                if item.tech_type.trim().is_empty() {
                    crate::identifiers::id_label(&item.name, &item.id)
                } else {
                    crate::identifiers::tech_label(&item.name, &item.tech_type)
                }
            },
        );
        *rows.entry(name).or_default() += count;
    }
    let mut sorted: Vec<(String, u64)> = rows.into_iter().collect();
    sorted.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    crate::ui_polish::collapsing_header_plain_rich(
        ui,
        &format!(
            "{} Spare Items",
            crate::format::grouped(calculation.spare_items)
        ),
        crate::ui_polish::MUTED(),
    )
    .id_salt(id_salt)
    .show(ui, |ui| {
        for (name, count) in &sorted {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(format!("{}x {}", crate::format::grouped(*count), name))
                        .color(crate::ui_polish::MUTED()),
                )
                .selectable(false),
            );
        }
    });
    crate::ui_polish::collapsing_is_open(ui, id_salt, false)
}
