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

/// Maximum expanded spare-list body height in Crafting Both.
/// Longer lists scroll inside the footer instead of taking more
/// height from the two panes.
pub(crate) const SPARE_ITEMS_MAX_BODY_HEIGHT: f32 = 180.0;

/// Stable, scope-independent collapsing identity for Crafting's
/// spare-items section, shared by Hierarchy, Materials by Step
/// and Both. Both reads its openness outside the footer scroll
/// area that renders the heading, so a scope-derived ID would
/// read a different (closed) state and clip the rows.
pub(crate) fn crafting_spare_items_id() -> eframe::egui::Id {
    eframe::egui::Id::new("atlas-crafting-spare-items")
}

/// Base Planner's spare-items section keeps its own open state,
/// independent of Crafting's.
pub(crate) fn base_planner_spare_items_id() -> eframe::egui::Id {
    eframe::egui::Id::new("atlas-base-planner-spare-items")
}

fn spare_item_rows(catalog: &Catalog, calculation: &Calculation) -> Vec<(String, u64)> {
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
    sorted.sort_by_key(|a| a.0.to_lowercase());
    sorted
}

fn spare_items_title(calculation: &Calculation) -> String {
    format!(
        "{} Spare Items",
        crate::format::grouped(calculation.spare_items)
    )
}

/// Exact footer height for the spare-items section at `width`,
/// plus the uncapped expanded body height. Collapsed, this is
/// only the heading; expanding adds only the measured plain-text
/// rows, capped at [`SPARE_ITEMS_MAX_BODY_HEIGHT`] so a long list
/// scrolls in the footer. `openness` follows the collapsing
/// animation, so the panes reclaim or yield space smoothly.
pub(crate) fn spare_items_height(
    ui: &eframe::egui::Ui,
    catalog: &Catalog,
    calculation: &Calculation,
    openness: f32,
    width: f32,
) -> (f32, f32) {
    use eframe::egui;
    let width = width.max(0.0);
    let title_height = crate::ui_polish::wrapped_text_height(
        ui,
        egui::RichText::new(spare_items_title(calculation))
            .color(crate::ui_polish::MUTED())
            .into(),
        (width - crate::ui_polish::COLLAPSING_INDENT).max(24.0),
        egui::TextStyle::Button,
    );
    let heading_height = crate::ui_polish::row_height(ui).max(title_height + 2.0);
    let rows = spare_item_rows(catalog, calculation);
    let row_width = (width - crate::ui_polish::COLLAPSING_INDENT).max(24.0);
    let mut body_height = 0.0;
    for (index, (name, count)) in rows.iter().enumerate() {
        if index > 0 {
            body_height += ui.spacing().item_spacing.y;
        }
        body_height += crate::ui_polish::wrapped_text_height(
            ui,
            egui::RichText::new(format!("{}x {}", crate::format::grouped(*count), name))
                .color(crate::ui_polish::MUTED())
                .into(),
            row_width,
            egui::TextStyle::Body,
        );
    }
    let openness = openness.clamp(0.0, 1.0);
    if openness <= 0.0 || rows.is_empty() {
        return (heading_height, body_height);
    }
    let expanded =
        heading_height + ui.spacing().item_spacing.y + body_height.min(SPARE_ITEMS_MAX_BODY_HEIGHT);
    let animated = heading_height + openness * (ui.spacing().item_spacing.y + body_height);
    (animated.min(expanded), body_height)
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
    id: eframe::egui::Id,
) -> bool {
    use eframe::egui;
    let sorted = spare_item_rows(catalog, calculation);
    crate::ui_polish::collapsing_header_plain_rich(
        ui,
        &spare_items_title(calculation),
        crate::ui_polish::MUTED(),
    )
    .id_override(id)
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
    crate::ui_polish::collapsing_is_open_id(ui.ctx(), id, false)
}
