//! Crafting screen: item selection, icon caching, and two views of one material plan.
use crate::crafting_model::{Catalog, Checklist, Item, Node, Plan};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, RichText};
use std::{path::PathBuf, sync::Arc};
mod cache;
use crate::ui_polish::{ACCENT, GOLD, MUTED};
struct CategoryNode {
    children: std::collections::BTreeMap<String, CategoryNode>,
    items: Vec<Arc<Item>>,
    /// Earliest authored/menu order of any item in this subtree:
    /// subcategory order follows the game's menu order (Fabricator
    /// and Builder Tool included), not the alphabet.
    order: u64,
}
impl Default for CategoryNode {
    fn default() -> Self {
        Self {
            children: Default::default(),
            items: Vec::new(),
            order: u64::MAX,
        }
    }
}
// Imported CraftTree hierarchy first, category fallback for older
// imports. Shared with Blueprints grouping.
fn category_path(item: &Item, legacy_group: bool) -> Vec<&str> {
    crate::crafting_model::item_category_path(item, legacy_group)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ViewMode {
    #[default]
    Hierarchy,
    MaterialsByStep,
    Both,
}

/// Exact halves for Crafting Both, with a 1pt divider between
/// them. Narrow central panes stack Hierarchy above Materials by
/// Step at exact half height instead of squeezing both columns.
fn crafting_both_rects(rect: egui::Rect) -> (egui::Rect, egui::Rect, bool) {
    const DIVIDER: f32 = 1.0;
    if rect.width() < 760.0 {
        let height = ((rect.height() - DIVIDER) / 2.0).max(0.0);
        (
            egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), height)),
            egui::Rect::from_min_size(
                egui::pos2(rect.left(), rect.top() + height + DIVIDER),
                egui::vec2(rect.width(), height),
            ),
            true,
        )
    } else {
        let width = ((rect.width() - DIVIDER) / 2.0).max(0.0);
        (
            egui::Rect::from_min_size(rect.min, egui::vec2(width, rect.height())),
            egui::Rect::from_min_size(
                egui::pos2(rect.left() + width + DIVIDER, rect.top()),
                egui::vec2(width, rect.height()),
            ),
            false,
        )
    }
}

pub struct Crafting {
    pub snapshot: Option<std::sync::Arc<serde_json::Value>>,
    pub(crate) use_inventory: bool,
    pub(crate) player_stock: bool,
    pub(crate) storage_stock: bool,
    stock_key: (usize, bool, bool),
    stock_source: Option<Arc<serde_json::Value>>,
    stock_revision: u64,
    browse: cache::BrowseIndex,
    /// Reachability evidence behind the browse index, kept for
    /// the reimport notice when classification is incomplete.
    evidence: crate::reachability::Evidence,
    calculation: cache::CalculationCache,
    checklist: cache::ChecklistCache,
    stock: std::collections::BTreeMap<String, u64>,
    stock_locations: std::collections::BTreeMap<String, std::collections::BTreeMap<String, u64>>,
    data_dir: PathBuf,
    state_file: PathBuf,
    view_file: PathBuf,
    error: Option<String>,
    catalog: Catalog,
    plan: Plan,
    pub(crate) search: String,
    pub(crate) selected_only: bool,
    pub(crate) show_legacy: bool,
    pub(crate) show_only_unused: bool,
    pub(crate) show_icons: bool,
    pub(crate) view_mode: ViewMode,
    pub(crate) categories: bool,
    icons: crate::icon_cache::Cache,
    loaded: bool,
    confirm_reset: bool,
    confirm_clear_checklist: bool,
    category_closed: std::collections::BTreeSet<String>,
    pub(crate) panel: crate::ui_polish::HideablePanel,
}
/// Top level follows progression order (Legacy above Raw
/// Materials, Raw Materials last); subcategories follow the
/// game's menu order via each subtree's earliest item.
fn sorted_category_children(tree: &CategoryNode, top_level: bool) -> Vec<(&String, &CategoryNode)> {
    let mut children: Vec<(&String, &CategoryNode)> = tree.children.iter().collect();
    children.sort_by(|(a, node_a), (b, node_b)| {
        let rank = if top_level {
            crate::crafting_model::category_rank(a).cmp(&crate::crafting_model::category_rank(b))
        } else {
            std::cmp::Ordering::Equal
        };
        rank.then_with(|| node_a.order.cmp(&node_b.order))
            .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });
    children
}
fn item_label(item: &Item) -> String {
    if item.tech_type.trim().is_empty() {
        crate::identifiers::id_label(&item.name, &item.id)
    } else {
        crate::identifiers::tech_label(&item.name, &item.tech_type)
    }
}
impl Crafting {
    /// Resolve crafted food/equipment to gatherable ingredient TechTypes for map links.
    pub fn map_ingredients(&self, tech: &str) -> std::collections::BTreeSet<String> {
        fn walk(
            c: &Catalog,
            id: &str,
            seen: &mut std::collections::BTreeSet<String>,
            out: &mut std::collections::BTreeSet<String>,
        ) {
            if !seen.insert(id.into()) || seen.len() > 10000 {
                return;
            }
            let Some(item) = c.items.get(id) else { return };
            if item.ingredients.is_empty() {
                if !item.tech_type.is_empty() {
                    out.insert(item.tech_type.clone());
                }
            } else {
                for ingredient in &item.ingredients {
                    walk(c, &ingredient.item, seen, out)
                }
            }
        }
        let mut out = std::collections::BTreeSet::new();
        for item in self
            .catalog
            .items
            .values()
            .filter(|i| i.tech_type == tech && !i.legacy)
        {
            walk(&self.catalog, &item.id, &mut Default::default(), &mut out)
        }
        out
    }
    #[cfg(test)]
    pub fn new(data_dir: PathBuf, state_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, state_dir, true)
    }
    pub fn new_lazy(data_dir: PathBuf, state_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, state_dir, false)
    }
    fn with_loading(data_dir: PathBuf, state_dir: PathBuf, load: bool) -> Self {
        let state_file = state_dir.join("crafting.json");
        let view_file = state_dir.join("crafting-view.json");
        let view_mode = crate::persistence::load_state(&view_file, ViewMode::default());
        // Corrupt plan is backed up and reported, not silently replaced
        // with an empty plan that save-on-exit then writes over it.
        let plan = crate::persistence::load_state(&state_file, Plan::default());
        let mut app = Self {
            snapshot: None,
            use_inventory: false,
            player_stock: true,
            storage_stock: true,
            stock_key: (0, false, false),
            stock_source: None,
            stock_revision: 0,
            browse: Default::default(),
            evidence: Default::default(),
            calculation: Default::default(),
            checklist: Default::default(),
            stock: Default::default(),
            stock_locations: Default::default(),
            data_dir,
            state_file,
            view_file,
            error: None,
            catalog: Catalog {
                items: Default::default(),
            },
            plan,
            search: String::new(),
            selected_only: false,
            show_legacy: false,
            show_only_unused: false,
            show_icons: true,
            view_mode,
            categories: true,
            icons: Default::default(),
            loaded: false,
            confirm_reset: false,
            confirm_clear_checklist: false,
            category_closed: Default::default(),
            panel: crate::ui_polish::HideablePanel::new(400.0),
        };
        if load {
            app.reload();
        }
        app
    }
    #[cfg(all(debug_assertions, feature = "game-data-tests"))]
    pub fn review_select(&mut self, tech: &str) {
        if let Some(item) = self
            .catalog
            .items
            .values()
            .find(|i| i.tech_type == tech && !i.legacy)
        {
            self.plan.selected.entry(item.id.clone()).or_insert(1);
        }
    }
    /// Show a blueprint's recipe (Blueprints cross-link): search
    /// for its TechType and clear filters that could hide it,
    /// without adding anything to the crafting plan. Returns
    /// false when no recipe for the tech is imported.
    pub fn focus_tech(&mut self, tech: &str) -> bool {
        self.ensure_loaded();
        let item = self
            .catalog
            .items
            .values()
            .find(|i| i.tech_type == tech && !i.legacy)
            .or_else(|| self.catalog.items.values().find(|i| i.tech_type == tech));
        let Some(item) = item else {
            return false;
        };
        self.search = item.tech_type.clone();
        self.selected_only = false;
        self.show_only_unused = false;
        // Reveal by the same legacy-group classification the
        // list hides by, not the raw legacy flag: an unflagged
        // cut recipe is grouped too.
        self.show_legacy = self.browse.is_legacy_group(&item.id);
        true
    }
    /// Global-search catalogue rows: (id, label, tech, category
    /// path, legacy-group). Empty when recipes are not imported.
    pub(crate) fn search_items(&mut self) -> Vec<(String, String, String, Vec<String>, bool)> {
        self.ensure_loaded();
        if self.error.is_some() {
            return Vec::new();
        }
        self.catalog
            .items
            .values()
            .map(|item| {
                let legacy = self.browse.is_legacy_group(&item.id);
                (
                    item.id.clone(),
                    item_label(item),
                    item.tech_type.clone(),
                    category_path(item, legacy)
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    legacy,
                )
            })
            .collect()
    }
    /// Reveal one item in the list without changing the plan:
    /// search for it and clear filters that could hide it, the
    /// same reveal `focus_tech` performs for blueprints.
    pub(crate) fn reveal_item(&mut self, id: &str) -> bool {
        self.ensure_loaded();
        let Some(item) = self.catalog.items.get(id) else {
            return false;
        };
        self.search = if item.tech_type.is_empty() {
            item.name.clone()
        } else {
            item.tech_type.clone()
        };
        self.selected_only = false;
        self.show_only_unused = false;
        self.show_legacy = self.browse.is_legacy_group(id);
        self.panel.open = true;
        true
    }
    /// Add `quantity` of one item to the plan (the row stepper's
    /// + action, repeated) and reveal it.
    pub(crate) fn add_quantity(&mut self, id: &str, quantity: u64) -> bool {
        if !self.reveal_item(id) {
            return false;
        }
        let count = self.plan.selected.entry(id.to_owned()).or_insert(0);
        *count = count.saturating_add(quantity.max(1)).min(9999);
        self.save();
        true
    }
    pub fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.reload();
        }
    }
    pub fn invalidate(&mut self) {
        self.loaded = false;
    }
    pub(crate) fn clear_show_only_unused(&mut self) {
        self.show_only_unused = false;
    }
    pub fn reload(&mut self) {
        self.loaded = true;
        self.icons.clear();
        self.stock_key = (0, false, false);
        self.stock_source = None;
        self.calculation = Default::default();
        self.checklist = Default::default();
        match std::fs::metadata(self.data_dir.join("recipes.json"))
            .map_err(|e| e.to_string())
            .and_then(|meta| {
                if meta.len() > 32 * 1024 * 1024 {
                    Err("Recipes catalogue exceeds its supported size".into())
                } else {
                    std::fs::read_to_string(self.data_dir.join("recipes.json"))
                        .map_err(|e| e.to_string())
                }
            })
            .and_then(|s| Catalog::parse(&s))
        {
            Ok(mut catalog) => {
                if let Ok(index) =
                    std::fs::read_to_string(self.data_dir.join("crafting-icons.json"))
                {
                    catalog.apply_icon_index(&index);
                }
                let evidence = crate::reachability::Evidence::load(&self.data_dir);
                self.browse = cache::BrowseIndex::new(&catalog, &evidence);
                self.evidence = evidence;
                self.catalog = catalog;
                self.error = None;
                self.plan.selected.retain(|id, quantity| {
                    *quantity = (*quantity).min(9999);
                    *quantity > 0 && self.catalog.items.contains_key(id)
                });
                self.plan
                    .gathered
                    .retain(|id| self.catalog.items.contains_key(id));
            }
            Err(e) => self.error = Some(e),
        }
    }
    pub(crate) fn mcp_select(
        &mut self,
        selected: std::collections::BTreeMap<String, u64>,
    ) -> Result<(), String> {
        self.ensure_loaded();
        if selected.len() > 100 || selected.values().any(|n| *n == 0 || *n > 100000) {
            return Err("Use at most 100 recipe IDs with quantities 1–100000".into());
        }
        if let Some(id) = selected
            .keys()
            .find(|id| !self.catalog.items.contains_key(*id))
        {
            return Err(format!("Unknown recipe ID: {id}"));
        }
        self.plan.selected = selected;
        self.save();
        Ok(())
    }
    pub fn save(&self) {
        crate::persistence::save(&self.state_file, &self.plan);
        crate::persistence::save(&self.view_file, &self.view_mode);
    }
    fn icon(&mut self, ui: &mut egui::Ui, name: Option<&str>, size: f32) {
        if !self.show_icons {
            return;
        }
        // Always allocate the slot, even without a usable icon, so
        // rows with and without icons keep their text at the same x.
        let size = egui::vec2(size, size);
        let name = name.filter(|name| crate::crafting_model::valid_icon_path(name));
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if ui.is_rect_visible(rect)
            && let Some(name) = name
            && let Some(texture) = self.icons.get(ui.ctx(), &self.data_dir, name, 0)
        {
            crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
        }
    }
    fn item_text(&self, ui: &mut egui::Ui, item: &Item, width: f32, legacy: bool) {
        ui.vertical(|ui| {
            ui.set_width(width.max(24.0));
            ui.set_max_width(width.max(24.0));
            // Bounded list wrapping: a long unbreakable name or
            // category must break inside the row, not allocate
            // wider than it and expand the panel after searching
            // reveals that row.
            let wrap_mode = if crate::ui_polish::list_entry_wrap() {
                egui::TextWrapMode::Extend
            } else {
                egui::TextWrapMode::Truncate
            };
            ui.add(
                egui::Label::new(crate::ui_polish::wrapped_list_text(
                    ui,
                    RichText::new(item_label(item)).strong(),
                    width.max(24.0),
                    egui::TextStyle::Body,
                ))
                .wrap_mode(wrap_mode)
                .halign(egui::Align::Min)
                .selectable(false),
            )
            .hover_text_once(item_label(item));
            if legacy {
                crate::ui_polish::classification_badge(ui, "Legacy");
            }
            if let Some(issue) = &item.recipe_issue {
                crate::ui_polish::classification_badge(
                    ui,
                    match issue.as_str() {
                        "cyclic" => "Cyclic Recipe",
                        "unknown-ingredient" => "Unknown Ingredient",
                        "invalid-output" => "Invalid Output",
                        _ => "Recipe Issue",
                    },
                );
            }
        });
    }
    /// Height of the item name at `width`, so the icon slot can
    /// centre against the text instead of sitting at the top of a
    /// taller row.
    fn item_text_height(ui: &egui::Ui, item: &Item, width: f32, legacy: bool) -> f32 {
        crate::ui_polish::wrapped_text_height(
            ui,
            RichText::new(item_label(item)).strong().into(),
            width.max(24.0),
            egui::TextStyle::Body,
        ) + if legacy || item.recipe_issue.is_some() {
            // Badge pill plus the vertical item spacing above it.
            egui::TextStyle::Small.resolve(ui.style()).size * 1.3
                + 6.0
                + ui.spacing().item_spacing.y
        } else {
            0.0
        }
    }
    fn item_stepper(ui: &mut egui::Ui, item: &Item, count: &mut u64) {
        if crate::ui_polish::icon_button(
            ui,
            "\u{2212}",
            &format!("Remove one {}", item_label(item)),
        )
        .clicked()
        {
            *count = count.saturating_sub(1);
        }
        ui.add(egui::DragValue::new(count).range(0..=9999).speed(0.2))
            .hover_text_once(format!("Quantity of {} to craft", item_label(item)));
        if crate::ui_polish::icon_button(ui, "+", &format!("Add one {}", item_label(item)))
            .clicked()
        {
            *count = count.saturating_add(1).min(9999);
        }
    }
    fn item_row(&mut self, ui: &mut egui::Ui, item: &Item) {
        let mut count = self.plan.selected.get(&item.id).copied().unwrap_or(0);
        let legacy = self.browse.is_legacy_group(&item.id);
        ui.push_id(&item.id, |ui| {
            // Quantity steppers only: the row itself is not
            // selectable and never highlights, even with a count.
            crate::ui_polish::selectable_frame(
                ui,
                false,
                crate::ui_polish::ROW_FILL(),
                crate::ui_polish::SPACE_XS,
                |ui| {
                    // Measure every fixed part of the row. The old
                    // text width reserved only the stepper, then
                    // added the icon beside it, so the row's minimum
                    // width exceeded the panel and egui snapped the
                    // panel back when dragged narrower.
                    let icon = if self.show_icons {
                        crate::ui_polish::ICON_SLOT
                    } else {
                        0.0
                    };
                    let stepper = 28.0
                        + 28.0
                        + crate::ui_polish::text_width(ui, "9999")
                        + 24.0
                        + ui.spacing().item_spacing.x * 2.0;
                    let gap = ui.spacing().item_spacing.x;
                    let available = ui.available_width();
                    if crafting_item_row_stacked(available, icon, stepper, gap) {
                        ui.vertical(|ui| {
                            let text_width = available - icon - if icon > 0.0 { gap } else { 0.0 };
                            let height =
                                icon.max(Self::item_text_height(ui, item, text_width, legacy));
                            crate::ui_polish::centered_row(ui, available, height, |ui| {
                                self.icon(ui, item.icon.as_deref(), crate::ui_polish::ICON_SLOT);
                                self.item_text(ui, item, text_width, legacy);
                            });
                            ui.horizontal(|ui| {
                                Self::item_stepper(ui, item, &mut count);
                            });
                        });
                    } else {
                        let text_width =
                            available - icon - stepper - gap * if icon > 0.0 { 2.0 } else { 1.0 };
                        let height = icon
                            .max(Self::item_text_height(ui, item, text_width, legacy))
                            .max(28.0);
                        crate::ui_polish::centered_row(ui, available, height, |ui| {
                            self.icon(ui, item.icon.as_deref(), crate::ui_polish::ICON_SLOT);
                            self.item_text(ui, item, text_width, legacy);
                            Self::item_stepper(ui, item, &mut count);
                        });
                    }
                },
            );
        });
        if count == 0 {
            self.plan.selected.remove(&item.id);
        } else {
            self.plan.selected.insert(item.id.clone(), count);
        }
    }
    fn category_tree(
        &mut self,
        ui: &mut egui::Ui,
        tree: &CategoryNode,
        path: &str,
        searching: bool,
    ) {
        let children = sorted_category_children(tree, path == "categories");
        for (name, child) in children {
            let path = format!("{path}/{name}");
            // Closed-set model: searching forces groups open without
            // touching the set, so clearing restores them exactly.
            let open = searching || !self.category_closed.contains(&path);
            let header = crate::ui_polish::collapsing_header(ui, name)
                .id_salt(&path)
                .open(Some(open))
                .show(ui, |ui| self.category_tree(ui, child, &path, searching));
            if header.header_response.clicked() && !searching {
                if open {
                    self.category_closed.insert(path);
                } else {
                    self.category_closed.remove(&path);
                }
            }
        }
        for item in &tree.items {
            self.item_row(ui, item);
        }
    }
    /// One checklist row. `remaining`/`total` are this row's counts (one
    /// hierarchy occurrence, or one step's aggregate); the row is checked
    /// and struck through only when nothing remains. Toggling records or
    /// clears this item's own explicit mark only, so a row covered by a
    /// checked item above it stays deducted until that item is unchecked.
    #[allow(clippy::too_many_arguments)]
    fn check_item(
        &mut self,
        ui: &mut egui::Ui,
        calculation: &Arc<cache::Calculation>,
        id: &str,
        label: &str,
        remaining: u64,
        total: u64,
        icon_item: Option<&Item>,
        trailing_width: f32,
        trailing: impl FnOnce(&mut egui::Ui),
    ) {
        let explicit = self.plan.gathered.contains(id);
        let mut checked = total > 0 && remaining == 0;
        let hover = crate::format::checkoff_hover(explicit, total > 0 && remaining == 0);
        let mut changed = false;
        if let Some(item) = icon_item.filter(|_| self.show_icons) {
            // Hierarchy root: checkbox and name stay on the left,
            // any count/badge follows the name, and the icon sits
            // in the shared slot at the far right of the row.
            let height = crate::ui_polish::row_height(ui).max(crate::ui_polish::ICON_SLOT);
            let width = ui.available_width().max(0.0);
            let checkbox_width = ui.spacing().icon_width + ui.spacing().icon_spacing;
            let label_width = hierarchy_label_width(
                width,
                checkbox_width,
                trailing_width,
                ui.spacing().item_spacing.x,
            );
            crate::ui_polish::centered_row(ui, width, height, |ui| {
                // An empty-label checkbox already reserves
                // CHECKBOX_SPACING after its box; adding the row
                // item spacing too made the root name sit 8pt
                // farther right than every leaf checkbox row.
                ui.spacing_mut().item_spacing.x = 0.0;
                if ui
                    .checkbox(&mut checked, "")
                    .hover_text_once(hover)
                    .changed()
                {
                    changed = true;
                }
                ui.spacing_mut().item_spacing.x = crate::ui_polish::ITEM_SPACING.x;
                let text = RichText::new(label).color(if checked {
                    MUTED()
                } else {
                    ui.visuals().text_color()
                });
                let text = if checked { text.strikethrough() } else { text };
                let label_response = ui
                    .allocate_ui_with_layout(
                        egui::vec2(label_width, height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(text)
                                    .wrap_mode(egui::TextWrapMode::Truncate)
                                    .sense(egui::Sense::click()),
                            )
                        },
                    )
                    .inner;
                if label_response.hover_text_once(hover).clicked() {
                    checked = !checked;
                    changed = true;
                }
                trailing(ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    self.icon(ui, item.icon.as_deref(), crate::ui_polish::ICON_SLOT);
                });
            });
        } else {
            ui.horizontal(|ui| {
                let text = RichText::new(label).color(if checked {
                    MUTED()
                } else {
                    ui.visuals().text_color()
                });
                let text = if checked { text.strikethrough() } else { text };
                if crate::ui_polish::checkbox_row(ui, &mut checked, text)
                    .hover_text_once(hover)
                    .changed()
                {
                    changed = true;
                }
                trailing(ui);
            });
        }
        if changed {
            self.plan.set_checked(id, checked);
            self.checklist
                .refresh(&self.catalog, calculation, &self.plan.gathered);
        }
    }

    fn tree(
        &mut self,
        ui: &mut egui::Ui,
        calculation: &Arc<cache::Calculation>,
        node: &Node,
        path: String,
        root: bool,
        ancestor_covered: bool,
    ) {
        let item = self.browse.by_id[&node.id].clone();
        // Top-down deduction: this occurrence is deducted only when it or
        // an ancestor in this branch is checked, so a shared ingredient
        // keeps the quantity other branches still need.
        let covered =
            Checklist::occurrence_covered(&node.id, &self.plan.gathered, ancestor_covered);
        let remaining = if covered { 0 } else { node.quantity };
        if node.children.is_empty() {
            let badge_text = if item.ingredients.is_empty() {
                "Raw Material"
            } else {
                "Ready to Craft"
            };
            let badge_color = if covered {
                MUTED()
            } else if item.ingredients.is_empty() {
                GOLD()
            } else {
                crate::ui_polish::ACCENT()
            };
            let count_text = crate::format::times(remaining);
            let legacy = self.browse.is_legacy_group(&node.id);
            let trailing_width = crate::ui_polish::text_width(ui, &count_text)
                + crate::ui_polish::TEXT_PAD
                + crate::ui_polish::value_box_width(ui, badge_text)
                + ui.spacing().item_spacing.x
                + if legacy {
                    crate::ui_polish::value_box_width(ui, "Legacy") + ui.spacing().item_spacing.x
                } else {
                    0.0
                };
            self.check_item(
                ui,
                calculation,
                &node.id,
                &item_label(&item),
                remaining,
                node.quantity,
                root.then_some(&*item),
                trailing_width,
                |ui| {
                    let count = RichText::new(count_text)
                        .color(if covered { MUTED() } else { ACCENT() })
                        .strong();
                    ui.label(if covered {
                        count.strikethrough()
                    } else {
                        count
                    });
                    crate::ui_polish::badge(ui, badge_text, badge_color);
                    if legacy {
                        crate::ui_polish::classification_badge(ui, "Legacy");
                    }
                },
            );
        } else {
            let legacy = self.browse.is_legacy_group(&node.id);
            let trailing_width = if legacy {
                crate::ui_polish::value_box_width(ui, "Legacy")
            } else {
                0.0
            };
            let mut header = crate::ui_polish::CollapsingCustomHeader::new(ui, path.clone(), true);
            header.show_header(ui, |ui| {
                self.check_item(
                    ui,
                    calculation,
                    &node.id,
                    &crate::format::quantity(&item_label(&item), remaining),
                    remaining,
                    node.quantity,
                    root.then_some(&*item),
                    trailing_width,
                    |ui| {
                        if legacy {
                            crate::ui_polish::classification_badge(ui, "Legacy");
                        }
                    },
                );
                false
            });
            header.body(ui, |ui| {
                if !item.linked_items.is_empty() {
                    ui.label(
                        RichText::new(format!(
                            "Also Produces per Craft: {}",
                            item.linked_items
                                .iter()
                                .enumerate()
                                .map(|(index, title)| {
                                    item.linked_item_ids
                                        .get(index)
                                        .map(|id| crate::identifiers::id_label(title, id))
                                        .unwrap_or_else(|| title.clone())
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        ))
                        .small()
                        .color(MUTED()),
                    );
                }
                for (i, child) in node.children.iter().enumerate() {
                    self.tree(
                        ui,
                        calculation,
                        child,
                        format!("{path}/{i}"),
                        false,
                        covered,
                    );
                }
            });
        }
    }
}
/// Width left for a hierarchy root name after reserving the
/// checkbox on the left, any count/badge beside the name, and the
/// shared icon slot at the far right.
fn hierarchy_label_width(available: f32, checkbox: f32, trailing: f32, gap: f32) -> f32 {
    // Checkbox width already includes checkbox-to-name spacing;
    // remaining gaps are name-to-trailing and trailing-to-icon
    // (or name-to-icon with no trailing content).
    let gaps = gap * if trailing > 0.0 { 2.0 } else { 1.0 };
    (available - checkbox - trailing - crate::ui_polish::ICON_SLOT - gaps).max(0.0)
}
/// Whether a crafting item row must stack its quantity stepper
/// below the icon and text. Stacking keeps the row's minimum width
/// within the panel's stated minimum instead of forcing the panel
/// wider than the user dragged it.
fn crafting_item_row_stacked(available: f32, icon: f32, stepper: f32, gap: f32) -> bool {
    const MIN_TEXT_WIDTH: f32 = 72.0;
    let gaps = gap * if icon > 0.0 { 2.0 } else { 1.0 };
    available < icon + stepper + MIN_TEXT_WIDTH + gaps
}

impl Crafting {
    fn refresh_stock(&mut self) {
        let key = (
            self.snapshot
                .as_ref()
                .map(|s| std::sync::Arc::as_ptr(s) as usize)
                .unwrap_or(0),
            self.player_stock,
            self.storage_stock,
        );
        if key != self.stock_key {
            (self.stock, self.stock_locations) = self
                .snapshot
                .as_deref()
                .map(|s| {
                    crate::planning::inventory(
                        s,
                        &self.catalog,
                        self.player_stock,
                        self.storage_stock,
                    )
                })
                .unwrap_or_default();
            self.stock_source = self.snapshot.clone();
            self.stock_revision = self.stock_revision.wrapping_add(1);
            self.stock_key = key;
        }
    }

    fn supplies_content(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::resizable_section_state(
            ui,
            "crafting-supplies",
            "Available Supplies",
            crate::ui_polish::SECTION_HEIGHT_MD,
            crate::ui_polish::SECTION_MIN_HEIGHT,
            false,
            None,
            |ui| {
                for (id, locations) in &self.stock_locations {
                    if let Some(item) = self.catalog.items.get(id) {
                        crate::ui_polish::collapsing_header(
                            ui,
                            &format!("{}x {}", self.stock[id], item_label(item)),
                        )
                        .show(ui, |ui| {
                            for (owner, count) in locations {
                                let marker = self.snapshot.as_ref().and_then(|s| {
                                    s["map_objects"]
                                        .as_array()
                                        .and_then(|v| v.iter().find(|v| v["id"] == owner.as_str()))
                                });
                                let location = marker
                                    .map(|v| {
                                        format!(
                                            "{}, {}",
                                            v["name"].as_str().unwrap_or(owner),
                                            v["position"]
                                        )
                                    })
                                    .unwrap_or_else(|| owner.clone());
                                ui.label(format!("{count}x {location}"));
                            }
                        });
                    }
                }
            },
        );
    }

    fn hierarchy_content(
        &mut self,
        ui: &mut egui::Ui,
        calculation: &Arc<cache::Calculation>,
        nodes: &[Node],
    ) {
        for node in nodes {
            crate::ui_polish::card(ui, |ui| {
                self.tree(ui, calculation, node, node.id.clone(), true, false);
            });
        }
    }

    fn steps_content(&mut self, ui: &mut egui::Ui, calculation: &Arc<cache::Calculation>) {
        let levels = &calculation.levels;
        let highest_step = levels.keys().next_back().copied().unwrap_or(0);
        for (step, entries) in levels.iter().rev() {
            let indent = (highest_step - step) as f32 * 24.0;
            for (id, quantity) in entries {
                let name = self.catalog.items[id].name.clone();
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if indent > 0.0 {
                        ui.add_space(indent);
                    }
                    ui.spacing_mut().item_spacing = crate::ui_polish::ITEM_SPACING;
                    let remaining = self
                        .checklist
                        .remaining_levels
                        .get(step)
                        .and_then(|entries| entries.get(id))
                        .copied()
                        .unwrap_or(*quantity);
                    let legacy = self.browse.is_legacy_group(id);
                    self.check_item(
                        ui,
                        calculation,
                        id,
                        &crate::format::quantity(&name, remaining),
                        remaining,
                        *quantity,
                        None,
                        0.0,
                        |ui| {
                            if legacy {
                                crate::ui_polish::classification_badge(ui, "Legacy");
                            }
                        },
                    );
                });
            }
        }
        let clear = ui.add_enabled(
            !self.plan.gathered.is_empty(),
            crate::ui_polish::danger_button("Clear Checklist\u{2026}"),
        );
        if self.plan.gathered.is_empty() {
            clear.disabled_hover_text_once("Nothing is checked off yet.");
        } else if clear.clicked() {
            self.confirm_clear_checklist = true;
        }
    }

    #[allow(clippy::too_many_arguments)] // pane inputs mirror the split-view caller state
    fn both_pane(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        id: &str,
        title: &str,
        calculation: &Arc<cache::Calculation>,
        nodes: &[Node],
        steps: bool,
    ) {
        let mut pane = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(id)
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        pane.set_clip_rect(rect);
        let content_rect = rect.shrink2(egui::vec2(6.0, 0.0));
        let mut content = pane.new_child(
            egui::UiBuilder::new()
                .id_salt((id, "content"))
                .max_rect(content_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        crate::ui_polish::field_label(&mut content, title);
        let scroll_height = content.available_height().max(0.0);
        let scroll_width = content.available_width().max(0.0);
        crate::ui_polish::vertical_scroll_area()
            .id_salt((id, "scroll"))
            .auto_shrink([false, false])
            .max_width(scroll_width)
            .max_height(scroll_height)
            .show(&mut content, |ui| {
                let width = (scroll_width - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
                ui.set_width(width);
                ui.set_max_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                if steps {
                    self.steps_content(ui, calculation);
                } else {
                    self.hierarchy_content(ui, calculation, nodes);
                }
            });
    }

    fn both_content(
        &mut self,
        ui: &mut egui::Ui,
        calculation: &Arc<cache::Calculation>,
        nodes: &[Node],
        use_stock: bool,
    ) {
        if use_stock {
            self.supplies_content(ui);
        }
        if nodes.is_empty() {
            crate::ui_polish::empty_detail_state(
                ui,
                if use_stock && !self.plan.selected.is_empty() {
                    "Selected items are already available in the selected inventories."
                } else {
                    "Choose items on the left to see their ingredients and raw materials."
                },
            );
            return;
        }
        // Reserve only the spare section itself: heading height
        // while collapsed, then its measured rows while expanded
        // (capped, with the footer scrolling past the cap). The
        // floating switcher is avoided horizontally, not with a
        // permanent empty band beneath the heading.
        let footer_width = (ui.available_width()
            - crate::game_profile::switcher_width()
            - crate::ui_polish::SCROLLBAR_INSET)
            .max(24.0);
        let spare_openness = crate::ui_polish::collapsing_openness_id(
            ui.ctx(),
            crate::crafting_model_cache::crafting_spare_items_id(),
            false,
        );
        let (footer_height, spare_body_height) = crate::crafting_model_cache::spare_items_height(
            ui,
            &self.catalog,
            calculation,
            spare_openness,
            footer_width,
        );
        let spare_height = ui.spacing().item_spacing.y + footer_height;
        let split_height = (ui.available_height() - spare_height).max(0.0);
        let (split_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width().max(0.0), split_height),
            egui::Sense::hover(),
        );
        let (hierarchy_rect, steps_rect, stacked) = crafting_both_rects(split_rect);
        let divider_colour = ui.visuals().widgets.noninteractive.bg_stroke.color;
        if stacked {
            ui.painter().hline(
                split_rect.left()..=split_rect.right(),
                hierarchy_rect.bottom() + 0.5,
                egui::Stroke::new(1.0_f32, divider_colour),
            );
        } else {
            ui.painter().vline(
                hierarchy_rect.right() + 0.5,
                split_rect.top()..=split_rect.bottom(),
                egui::Stroke::new(1.0_f32, divider_colour),
            );
        }
        // Both panes read the same plan, checklist and calculation.
        // A check-off in Hierarchy refreshes the checklist before
        // Materials by Step renders in the same frame; a check-off
        // in Materials by Step is reflected in Hierarchy on the
        // next frame. Deduction remains top-down only.
        self.both_pane(
            ui,
            hierarchy_rect,
            "crafting-both-hierarchy",
            "Hierarchy",
            calculation,
            nodes,
            false,
        );
        self.both_pane(
            ui,
            steps_rect,
            "crafting-both-steps",
            "Materials by Step",
            calculation,
            nodes,
            true,
        );
        ui.add_space(ui.spacing().item_spacing.y);
        // One spare list beneath the split, in a footer exactly
        // as tall as the section currently is. Expanding keeps a
        // stable collapsing identity; only a list past the body
        // cap scrolls there instead of pushing the split away.
        crate::ui_polish::vertical_scroll_area()
            .id_salt("crafting-both-spare-scroll")
            .auto_shrink([false, false])
            .max_width(ui.available_width())
            .max_height(footer_height)
            .show(ui, |ui| {
                ui.set_width(footer_width);
                ui.set_max_width(footer_width);
                crate::crafting_model_cache::spare_items_ui(
                    ui,
                    &self.catalog,
                    calculation,
                    crate::crafting_model_cache::crafting_spare_items_id(),
                );
                if spare_body_height > crate::crafting_model_cache::SPARE_ITEMS_MAX_BODY_HEIGHT {
                    // Scrollable trailing clearance only: the last
                    // rows can scroll clear of the floating
                    // switcher without reserving visible height.
                    ui.add_space(crate::game_profile::switcher_clearance());
                }
            });
    }

    pub fn ui(&mut self, ctx: &egui::Context, show_only_unused_enabled: bool) -> bool {
        if !show_only_unused_enabled {
            self.clear_show_only_unused();
        }
        self.ensure_loaded();
        if self.error.is_some() {
            let mut import = false;
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_polish::page_header(ui, "Crafting");
                ui.label("Import recipes from your installed game to plan builds and materials.");
                import = ui.button("Import Recipes").clicked();
                if !self.data_dir.join("recipes.json").exists() {
                    return;
                }
                if let Some(error) = &self.error {
                    crate::ui_polish::error_label(ui, error);
                }
            });
            return import;
        }
        let mut import_icons = false;
        self.refresh_stock();
        // Wider than the list token: rows carry a quantity stepper.
        let mut panel = self.panel;
        panel.adopt_default_width(400.0_f32.min(crate::ui_polish::window_width(ctx) * 0.5));
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("catalog"),
            crate::ui_polish::PanelSide::Left,
            &mut panel,
            crate::ui_polish::LIST_SIDEBAR.min
                ..=(crate::ui_polish::window_width(ctx) * 0.55)
                    .clamp(crate::ui_polish::LIST_SIDEBAR.min, 650.0),
            "Show Crafting Panel",
            |ui| {
                crate::ui_polish::sidebar_scroll_pill(ui, "crafting-sidebar-scroll", false, |ui| {
                    crate::ui_polish::resizable_section_state(
                        ui,
                        "crafting-options",
                        "Options",
                        crate::ui_polish::SECTION_HEIGHT_LG,
                        crate::ui_polish::SECTION_MIN_HEIGHT,
                        true,
                        None,
                        |ui| {
                            // No save support (Below Zero): hide the
                            // inventory controls instead of a disabled
                            // dead end pointing at a missing Saves tab.
                            if crate::game_profile::capabilities().save_files {
                                let available = self
                                    .snapshot
                                    .as_ref()
                                    .is_some_and(|s| s["inventory_items"].is_array());
                                let inventory = ui.add_enabled(
                                    available,
                                    egui::Checkbox::new(
                                        &mut self.use_inventory,
                                        "Use Save Inventory",
                                    ),
                                );
                                if !available {
                                    inventory.disabled_hover_text_once(
                                        "Load a save with inventory data in Saves first.",
                                    );
                                }
                                if self.use_inventory && available {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.checkbox(&mut self.player_stock, "Player");
                                        ui.checkbox(
                                            &mut self.storage_stock,
                                            "Storage and Vehicles",
                                        );
                                    });
                                }
                                if self.snapshot.is_some() && !available {
                                    ui.weak("Refresh the selected save to read crafting stock.");
                                }
                                if self
                                    .snapshot
                                    .as_ref()
                                    .is_some_and(|s| s["coverage"]["partial"] == true)
                                {
                                    ui.weak(
                                        "Save coverage is partial; some supplies may be missing.",
                                    );
                                }
                            }
                            if !self.catalog.items.values().any(|item| item.icon.is_some()) {
                                import_icons = ui.button("Import Icons").clicked();
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(&mut self.show_icons, "Show Icons");
                                let reset = ui.add_enabled(
                                    !self.plan.selected.is_empty()
                                        || !self.plan.gathered.is_empty(),
                                    crate::ui_polish::danger_button("Reset All\u{2026}"),
                                );
                                if self.plan.selected.is_empty() && self.plan.gathered.is_empty() {
                                    reset.disabled_hover_text_once(
                                        "The crafting plan is already empty.",
                                    );
                                } else if reset.clicked() {
                                    self.confirm_reset = true;
                                }
                            });
                            crate::ui_polish::button_group(ui, |ui| {
                                ui.selectable_value(&mut self.categories, false, "All Items");
                                ui.selectable_value(&mut self.categories, true, "By Category");
                            });
                            ui.checkbox(&mut self.selected_only, "Show Selected Only");
                            if ui
                                .checkbox(&mut self.show_legacy, "Show Legacy Recipes")
                                .hover_text_once("Unused recipes: legacy and unobtainable items.")
                                .changed()
                                && !self.show_legacy
                            {
                                self.show_only_unused = false;
                            }
                            if show_only_unused_enabled
                                && ui
                                    .checkbox(&mut self.show_only_unused, "Show Only Unused")
                                    .hover_text_once(
                                        "Show legacy and unobtainable items only, instead of adding them to the full list.",
                                    )
                                    .changed()
                                && self.show_only_unused
                            {
                                self.show_legacy = true;
                            }
                            crate::ui_polish::classification_reimport_badge(ui, &self.evidence);
                        },
                    );
                    let query = crate::ui_polish::normalised_query(&self.search);
                    let browse = self.browse.filter(
                        &self.plan,
                        query.clone(),
                        self.show_legacy,
                        self.selected_only,
                        self.show_only_unused,
                    );
                    let items = &browse.items;
                    ui.label(
                        RichText::new(format!("{} Matching Items", items.len()))
                            .small()
                            .color(MUTED()),
                    );
                    crate::ui_polish::resizable_section_state(
                        ui,
                        "crafting-items",
                        "Items",
                        crate::ui_polish::SECTION_HEIGHT_XL,
                        crate::ui_polish::SECTION_MIN_HEIGHT,
                        true,
                        None,
                        |ui| {
                            crate::ui_polish::search_field(
                                ui,
                                &mut self.search,
                                "Search items or categories…",
                            );
                            if items.is_empty() {
                                crate::ui_polish::empty_state(ui, "No matching items.");
                            }
                            if self.categories {
                                let mut expand_all = None;
                                crate::ui_polish::expand_collapse_all_enabled(
                                    ui,
                                    &mut expand_all,
                                    query.is_empty(),
                                );
                                if let Some(open) = expand_all {
                                    fn paths(
                                        tree: &CategoryNode,
                                        path: &str,
                                        out: &mut Vec<String>,
                                    ) {
                                        for (name, child) in &tree.children {
                                            let path = format!("{path}/{name}");
                                            out.push(path.clone());
                                            paths(child, &path, out);
                                        }
                                    }
                                    let mut all = Vec::new();
                                    paths(&browse.tree, "categories", &mut all);
                                    if open {
                                        self.category_closed.clear();
                                    } else {
                                        self.category_closed.extend(all);
                                    }
                                }
                                self.category_tree(
                                    ui,
                                    &browse.tree,
                                    "categories",
                                    !query.is_empty(),
                                );
                            } else {
                                for item in items {
                                    self.item_row(ui, item);
                                }
                            }
                        },
                    );
                });
            },
        );
        self.panel = panel;
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, "Crafting");
            let use_stock = crate::game_profile::capabilities().save_files
                && self.use_inventory
                && self
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s["inventory_items"].is_array());
            self.refresh_stock();
            let calculation = match self.calculation.get(
                &self.catalog,
                &self.plan,
                &self.stock,
                self.stock_revision,
                use_stock,
            ) {
                Ok(value) => value,
                Err(error) => {
                    crate::ui_polish::error_label(ui, error);
                    return;
                }
            };
            self.checklist
                .refresh(&self.catalog, &calculation, &self.plan.gathered);
            let nodes = &calculation.nodes;
            let complete = self
                .checklist
                .checklist
                .total
                .keys()
                .filter(|id| self.checklist.checklist.is_complete(id))
                .count();
            let summary = if self.checklist.checklist.total.is_empty() {
                format!(
                    "{} Selected Items – {} Total Requested",
                    self.plan.selected.len(),
                    self.plan.selected.values().sum::<u64>()
                )
            } else {
                format!(
                    "{} Selected Items – {} Total Requested – {} of {} Complete",
                    self.plan.selected.len(),
                    self.plan.selected.values().sum::<u64>(),
                    complete,
                    self.checklist.checklist.total.len()
                )
            };
            ui.label(RichText::new(summary).color(MUTED()));
            if !nodes.is_empty() {
                let totals = self.catalog.plan_totals(nodes);
                let mut parts = vec![format!(
                    "Station Energy: {:.0}",
                    totals.station_energy
                )];
                parts.push(format!(
                    "Craft Time: {}",
                    crate::format::duration_seconds(totals.craft_seconds)
                ));
                if totals.unknown_batches > 0 {
                    parts.push(format!(
                        "{} Batches Without Station Evidence",
                        totals.unknown_batches
                    ));
                }
                ui.label(RichText::new(parts.join(" \u{2013} ")).color(MUTED()))
                    .hover_text_once(
                        "Station energy is 5 per station batch. Linked and spare items count only if they fit in your inventory.",
                    );
            }
            let previous_mode = self.view_mode;
            crate::ui_polish::button_group(ui, |ui| {
                ui.selectable_value(&mut self.view_mode, ViewMode::Hierarchy, "Hierarchy");
                ui.selectable_value(
                    &mut self.view_mode,
                    ViewMode::MaterialsByStep,
                    "Materials by Step",
                );
                ui.selectable_value(&mut self.view_mode, ViewMode::Both, "Both");
            });
            if self.view_mode != previous_mode {
                crate::persistence::save(&self.view_file, &self.view_mode);
            }
            if self.view_mode == ViewMode::Both {
                self.both_content(ui, &calculation, nodes, use_stock);
            } else {
                crate::ui_polish::central_scroll(ui, "crafting-plan", |ui| {
                    // Inside the central scroll: an auto-fitted supplies
                    // section taller than the panel must push the plan
                    // down within the scroll, not off the panel.
                    if use_stock {
                        self.supplies_content(ui);
                    }
                    if nodes.is_empty() {
                        crate::ui_polish::empty_detail_state(
                            ui,
                            if use_stock && !self.plan.selected.is_empty() {
                                "Selected items are already available in the selected inventories."
                            } else {
                                "Choose items on the left to see their ingredients and raw materials."
                            },
                        );
                    } else if self.view_mode == ViewMode::MaterialsByStep {
                        self.steps_content(ui, &calculation);
                    } else {
                        self.hierarchy_content(ui, &calculation, nodes);
                    }
                    if !nodes.is_empty() {
                        crate::crafting_model_cache::spare_items_ui(
                            ui,
                            &self.catalog,
                            &calculation,
                            crate::crafting_model_cache::crafting_spare_items_id(),
                        );
                    }
                });
            }
        });
        if self.confirm_reset {
            match crate::ui_polish::confirm_window(
                ctx,
                "Reset crafting plan?",
                "Clear every selected item and checklist mark? This cannot be undone.",
                "Reset All",
            ) {
                Some(true) => {
                    self.confirm_reset = false;
                    self.plan = Plan::default();
                    self.checklist = Default::default();
                }
                Some(false) => self.confirm_reset = false,
                None => {}
            }
        }
        if self.confirm_clear_checklist {
            match crate::ui_polish::confirm_window(
                ctx,
                "Clear Checklist?",
                "Uncheck every gathered item? Selected items and quantities are kept.",
                "Clear Checklist",
            ) {
                Some(true) => {
                    self.confirm_clear_checklist = false;
                    self.plan.gathered.clear();
                    self.checklist = Default::default();
                }
                Some(false) => self.confirm_clear_checklist = false,
                None => {}
            }
        }
        import_icons
    }
}

// Synchronous decode is retained only for explicit fixture validation.
#[cfg(test)]
fn load_icon(
    ctx: &egui::Context,
    root: &std::path::Path,
    name: &str,
) -> Result<egui::TextureHandle, String> {
    if !crate::crafting_model::valid_icon_path(name) {
        return Err("Invalid icon path".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = root.join(name).canonicalize().map_err(|e| e.to_string())?;
    if !path.starts_with(&root)
        || std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024
    {
        return Err("Invalid icon file".into());
    }
    let decoded =
        crate::common::decode_image_path(&path, 2048, 32 * 1024 * 1024, Some("Expected PNG icon"))?;
    let decoded = decoded.thumbnail(128, 128).to_rgba8();
    let size = [decoded.width() as usize, decoded.height() as usize];
    Ok(ctx.load_texture(
        format!("crafting/{name}"),
        egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw()),
        egui::TextureOptions::LINEAR,
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_recipes_render_a_multiple_item_plan_at_large_text_size() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        if !root.join("recipes.json").is_file() {
            return;
        }
        let mut app = Crafting::new(
            root,
            std::env::temp_dir().join("atlas-crafting-readonly-integration"),
        );
        assert!(app.error.is_none(), "{:?}", app.error);
        app.plan.selected.clear();
        app.plan.selected.insert("titanium".into(), 5);
        app.plan.selected.insert("glass".into(), 2);
        let catalog = &app.catalog;
        let titanium = catalog.expand("titanium", 5).unwrap();
        assert_eq!(titanium.batches, 2);
        assert_eq!(titanium.children.iter().map(|n| n.quantity).sum::<u64>(), 2);
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 22.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1450.0, 930.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.ui(ctx, false);
            },
        );
        assert!(!output.shapes.is_empty());
        assert_eq!(app.plan.selected["titanium"], 5);
    }
    #[test]
    fn crafting_item_rows_stack_before_forcing_panel_wider() {
        // Panel minimum is 180pt; after panel, scroll and row-frame
        // insets the row sees roughly 140pt. It must stack there,
        // while the default-width panel keeps one row.
        assert!(crafting_item_row_stacked(140.0, 42.0, 110.0, 8.0));
        assert!(crafting_item_row_stacked(220.0, 42.0, 110.0, 8.0));
        assert!(!crafting_item_row_stacked(360.0, 42.0, 110.0, 8.0));
        assert!(!crafting_item_row_stacked(260.0, 0.0, 110.0, 8.0));
    }
    #[test]
    fn hierarchy_label_width_reserves_right_icon_slot() {
        assert_eq!(hierarchy_label_width(800.0, 24.0, 0.0, 8.0), 732.0);
        assert_eq!(hierarchy_label_width(800.0, 24.0, 120.0, 8.0), 604.0);
        assert_eq!(hierarchy_label_width(60.0, 24.0, 120.0, 8.0), 0.0);
    }
    #[test]
    fn crafting_item_row_click_does_not_select_or_highlight() {
        let root =
            std::env::temp_dir().join(format!("atlas-crafting-row-click-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("recipes.json"),
            r#"[{"id":"large","tech_type":"Large","name":"Large room","category":"Base Room"}]"#,
        )
        .unwrap();
        let mut app = Crafting::new(root.clone(), root.join("state"));
        let item = app.catalog.items["large"].clone();
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut output = None;
        for frame in 0..4 {
            let pos = egui::pos2(90.0, 24.0);
            let events = match frame {
                1 => vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                2 => vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                _ => Vec::new(),
            };
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420.0, 120.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| app.item_row(ui, &item));
                },
            ));
        }
        assert!(!app.plan.selected.contains_key("large"));
        let selected_fill = crate::ui_polish::SELECTED_FILL();
        assert!(!output.unwrap().shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Rect(rect) if rect.fill == selected_fill
        )));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn hierarchy_root_checkbox_name_gap_matches_leaf_rows() {
        let root = std::env::temp_dir().join(format!(
            "atlas-crafting-checkbox-gap-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("recipes.json"),
            r#"[{"id":"large","tech_type":"Large","name":"Large room","category":"Base Room"}]"#,
        )
        .unwrap();
        let mut app = Crafting::new(root.clone(), root.join("state"));
        let item = app.catalog.items["large"].clone();
        let calculation = Arc::new(cache::Calculation {
            nodes: Vec::new(),
            levels: Default::default(),
            spare_items: 0,
            spare_breakdown: Default::default(),
        });
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 120.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        app.check_item(
                            ui,
                            &calculation,
                            "large",
                            "Large room",
                            1,
                            1,
                            Some(&item),
                            0.0,
                            |_| {},
                        )
                    });
            },
        );
        let name_x = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Large room" => Some(text.pos.x),
                _ => None,
            })
            .expect("hierarchy root name painted");
        assert!(
            (name_x - 24.0).abs() < 0.5,
            "name x {name_x}, expected checkbox 18 + spacing 6"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn search_does_not_expand_the_item_panel() {
        // Searching forces category groups open and reveals rows
        // whose long unbreakable names used to allocate wider than
        // the row, expanding the scroll content and then the
        // stored panel width in steps as groups animated open.
        let root = std::env::temp_dir().join(format!(
            "atlas-crafting-search-panel-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let items: Vec<_> = (0..12)
            .map(|i| {
                serde_json::json!({
                    "id": format!("item{i}"),
                    "tech_type": format!("Item{i}"),
                    "name": format!("Verylongunbreakablecraftingitemname{i}"),
                    "category": "Tools",
                    "ingredients": []
                })
            })
            .collect();
        std::fs::write(
            root.join("recipes.json"),
            serde_json::Value::Array(items).to_string(),
        )
        .unwrap();
        let mut app = Crafting::new(root.clone(), root.join("state"));
        assert!(app.error.is_none(), "{:?}", app.error);
        app.search = "verylong".into();
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut widths = Vec::new();
        for frame in 0..12 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    time: Some(frame as f64 / 60.),
                    ..Default::default()
                },
                |ctx| {
                    app.ui(ctx, false);
                },
            );
            let rect = egui::containers::panel::PanelState::load(&ctx, egui::Id::new("catalog"))
                .unwrap()
                .rect;
            widths.push(rect.width());
        }
        assert!(
            widths.iter().all(|width| (*width - widths[0]).abs() <= 1.),
            "panel width changed after search: {widths:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn hierarchy_icons_are_root_only_and_respect_show_icons() {
        let root = std::env::temp_dir().join(format!("atlas-root-icons-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let icon = |letter: char| format!("crafting-icons/{}.png", letter.to_string().repeat(64));
        std::fs::write(root.join("recipes.json"),serde_json::json!([{"id":"raw","tech_type":"Raw","name":"Raw","category":"Materials","icon":icon('a')},{"id":"made","tech_type":"Made","name":"Made","category":"Tools","icon":icon('b'),"ingredients":[{"item":"raw","quantity":1}]}]).to_string()).unwrap();
        let mut app = Crafting::new(root.clone(), root.join("state"));
        app.plan.selected.insert("made".into(), 1);
        let node = app.catalog.expand("made", 1).unwrap();
        let calculation = Arc::new(cache::Calculation {
            nodes: Vec::new(),
            levels: Default::default(),
            spare_items: 0,
            spare_breakdown: Default::default(),
        });
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.tree(ui, &calculation, &node, "made".into(), true, false)
            });
        });
        assert!(app.icons.was_requested(&root, &icon('b')));
        assert!(!app.icons.was_requested(&root, &icon('a')));
        app.icons.clear();
        app.show_icons = false;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.tree(ui, &calculation, &node, "made".into(), true, false)
            });
        });
        assert!(app.icons.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn plan_rows_do_not_request_icons_but_selector_rows_do() {
        let root =
            std::env::temp_dir().join(format!("atlas-icon-placement-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let icon = format!("crafting-icons/{}.png", "a".repeat(64));
        std::fs::write(root.join("recipes.json"),serde_json::json!([{"id":"raw","tech_type":"Raw","name":"Raw","category":"Materials","icon":icon}]).to_string()).unwrap();
        let mut app = Crafting::new(root.clone(), root.join("state"));
        let item = app.catalog.items["raw"].clone();
        let calculation = Arc::new(cache::Calculation {
            nodes: Vec::new(),
            levels: Default::default(),
            spare_items: 0,
            spare_breakdown: Default::default(),
        });
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.check_item(ui, &calculation, "raw", "Raw", 1, 1, None, 0.0, |_| {})
            });
        });
        assert!(app.icons.is_empty());
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.item_row(ui, &item));
        });
        assert!(app.icons.was_requested(&root, &icon));
        app.icons.clear();
        app.show_icons = false;
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.item_row(ui, &item));
        });
        assert!(app.icons.is_empty(), "Hidden icons must not be loaded");
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn both_rects_are_exact_halves_and_stack_when_narrow() {
        let wide = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(1001.0, 600.0));
        let (left, right, stacked) = crafting_both_rects(wide);
        assert!(!stacked);
        assert_eq!(left.width(), 500.0);
        assert_eq!(right.width(), 500.0);
        assert_eq!(right.left() - left.right(), 1.0);
        assert_eq!(left.height(), right.height());
        let narrow = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(700.0, 601.0));
        let (top, bottom, stacked) = crafting_both_rects(narrow);
        assert!(stacked);
        assert_eq!(top.height(), 300.0);
        assert_eq!(bottom.height(), 300.0);
        assert_eq!(bottom.top() - top.bottom(), 1.0);
        assert_eq!(top.width(), bottom.width());
    }
    #[test]
    fn spare_items_footer_reserves_only_heading_then_measured_rows() {
        let catalog = Catalog {
            items: Default::default(),
        };
        let calculation = |rows: usize| cache::Calculation {
            nodes: Vec::new(),
            levels: Default::default(),
            spare_items: rows as u64,
            spare_breakdown: (0..rows)
                .map(|index| (format!("item-{index:02}"), 1))
                .collect(),
        };
        let heights = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = heights.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        let mut values = captured.lock().unwrap();
                        values.push(crate::ui_polish::row_height(ui));
                        values.push(ui.spacing().item_spacing.y);
                        for (rows, openness) in [(1, 0.0), (1, 1.0), (40, 1.0), (0, 1.0)] {
                            values.push(
                                crate::crafting_model_cache::spare_items_height(
                                    ui,
                                    &catalog,
                                    &calculation(rows),
                                    openness,
                                    600.0,
                                )
                                .0,
                            );
                        }
                    });
            },
        );
        let values = heights.lock().unwrap();
        let (heading, spacing, collapsed, one_row, many_rows, zero) = (
            values[0], values[1], values[2], values[3], values[4], values[5],
        );
        assert_eq!(collapsed, heading);
        assert!(one_row > collapsed && one_row < collapsed + 60.0);
        assert_eq!(
            many_rows,
            heading + spacing + crate::crafting_model_cache::SPARE_ITEMS_MAX_BODY_HEIGHT
        );
        assert_eq!(zero, heading);
    }
    #[test]
    fn spare_items_open_inside_both_footer_grows_reservation() {
        // Regression: Both reserves footer height outside the scroll
        // area that renders the heading. With a scope-derived ID the
        // reservation read a different, closed state, so clicking the
        // heading rotated the triangle but clipped the rows.
        let catalog = Catalog {
            items: Default::default(),
        };
        let calculation = cache::Calculation {
            nodes: Vec::new(),
            levels: Default::default(),
            spare_items: 2,
            spare_breakdown: [("item-00".to_string(), 1), ("item-01".to_string(), 1)]
                .into_iter()
                .collect(),
        };
        let ctx = egui::Context::default();
        let footer_height = std::cell::Cell::new(0.0);
        let heading_height = std::cell::Cell::new(0.0);
        let frame = |events: Vec<egui::Event>, time: f64| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            let openness = crate::ui_polish::collapsing_openness_id(
                                ui.ctx(),
                                crate::crafting_model_cache::crafting_spare_items_id(),
                                false,
                            );
                            let (height, _) = crate::crafting_model_cache::spare_items_height(
                                ui,
                                &catalog,
                                &calculation,
                                openness,
                                600.0,
                            );
                            footer_height.set(height);
                            heading_height.set(crate::ui_polish::row_height(ui));
                            crate::ui_polish::vertical_scroll_area()
                                .id_salt("crafting-both-spare-scroll")
                                .auto_shrink([false, false])
                                .max_width(600.0)
                                .max_height(height)
                                .show(ui, |ui| {
                                    ui.set_width(600.0);
                                    crate::crafting_model_cache::spare_items_ui(
                                        ui,
                                        &catalog,
                                        &calculation,
                                        crate::crafting_model_cache::crafting_spare_items_id(),
                                    );
                                });
                        });
                },
            )
        };
        frame(vec![], 0.0);
        assert_eq!(footer_height.get(), heading_height.get());
        let pos = egui::pos2(100.0, heading_height.get() / 2.0);
        frame(vec![egui::Event::PointerMoved(pos)], 0.01);
        frame(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
            0.02,
        );
        frame(
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
            0.03,
        );
        let mut output = frame(vec![], 0.2);
        for time in [0.4, 0.6, 0.8, 1.0, 1.5] {
            output = frame(vec![], time);
        }
        // The state read outside the footer scroll area is the one
        // the heading toggled, fully open after the animation.
        assert_eq!(
            crate::ui_polish::collapsing_openness_id(
                &ctx,
                crate::crafting_model_cache::crafting_spare_items_id(),
                false,
            ),
            1.0
        );
        assert!(
            footer_height.get() > heading_height.get(),
            "footer {} should exceed heading {}",
            footer_height.get(),
            heading_height.get()
        );
        for row in ["1x item-00", "1x item-01"] {
            let (text_pos, clip) = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == row => {
                        Some((text.pos, clipped.clip_rect))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{row} should render"));
            assert!(
                text_pos.y < footer_height.get() && text_pos.y < clip.bottom(),
                "{row} at y={} clipped by footer {} / clip {}",
                text_pos.y,
                footer_height.get(),
                clip.bottom()
            );
        }
        // Switching to a single-pane mode (different scroll scope)
        // keeps the same open state.
        let mut single_open = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                time: Some(2.0),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui_polish::vertical_scroll_area()
                        .id_salt("crafting-plan")
                        .show(ui, |ui| {
                            single_open = crate::crafting_model_cache::spare_items_ui(
                                ui,
                                &catalog,
                                &calculation,
                                crate::crafting_model_cache::crafting_spare_items_id(),
                            );
                        });
                });
            },
        );
        assert!(single_open);
        // Base Planner keeps an independent, still-closed state.
        assert_ne!(
            crate::crafting_model_cache::crafting_spare_items_id(),
            crate::crafting_model_cache::base_planner_spare_items_id()
        );
        assert!(!crate::ui_polish::collapsing_is_open_id(
            &ctx,
            crate::crafting_model_cache::base_planner_spare_items_id(),
            false,
        ));
    }
    #[test]
    fn game_categories_group_builder_modules_and_launch_parts() {
        let item = |category: &str, id: &str| Item {
            id: id.into(),
            name: "Synthetic item".into(),
            tech_type: String::new(),
            category: category.into(),
            menu_paths: vec![],
            icon: None,
            output: 1,
            ingredients: vec![],
            linked_items: vec![],
            linked_item_ids: vec![],
            legacy: false,
            ..Default::default()
        };
        assert_eq!(
            category_path(&item("Exterior Light", "light"), false),
            ["Builder Tool", "Exterior Modules"]
        );
        assert_eq!(
            category_path(&item("Constructor", "rocket_stage"), false),
            ["Neptune Launch Platform"]
        );
        assert_eq!(
            category_path(&item("Water", "drink"), false),
            ["Fabricator", "Water"]
        );
        // A row classified unused groups as legacy even when the
        // extractor did not flag the recipe itself.
        assert_eq!(
            category_path(&item("Interior Module", "cut"), true),
            ["Legacy Recipes", "Interior Module"]
        );
    }
    #[test]
    fn category_order_is_progression_with_legacy_above_raw() {
        let node = |order: u64| CategoryNode {
            order,
            ..Default::default()
        };
        let mut tree = CategoryNode::default();
        for (index, name) in [
            "Raw Materials",
            "Scanner Room",
            "Legacy Recipes",
            "Builder Tool",
            "Neptune Launch Platform",
            "Alan Parts",
            "Seatruck Fabricator",
            "Cyclops Fabricator",
            "Mobile Vehicle Bay",
            "Vehicle Upgrade Console",
            "Modification Station",
            "Fabricator",
            "Other",
            "Centrifuge",
        ]
        .into_iter()
        .enumerate()
        {
            tree.children.insert(name.into(), node(index as u64));
        }
        let names: Vec<&str> = sorted_category_children(&tree, true)
            .into_iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(
            names,
            [
                "Fabricator",
                "Modification Station",
                "Vehicle Upgrade Console",
                "Mobile Vehicle Bay",
                // Same progression slot: earliest item first.
                "Seatruck Fabricator",
                "Cyclops Fabricator",
                "Neptune Launch Platform",
                "Alan Parts",
                "Builder Tool",
                "Scanner Room",
                // Unknown categories: after Scanner Room,
                // before Legacy, by earliest item.
                "Other",
                "Centrifuge",
                "Legacy Recipes",
                "Raw Materials",
            ]
        );
        // Subcategories follow menu order, not the alphabet:
        // Fabricator's Resources, Survival, Personal, Machines.
        let mut fabricator = CategoryNode::default();
        for (name, order) in [
            ("Machines", 90),
            ("Personal", 50),
            ("Survival", 30),
            ("Resources", 0),
        ] {
            fabricator.children.insert(name.into(), node(order));
        }
        let names: Vec<&str> = sorted_category_children(&fabricator, false)
            .into_iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["Resources", "Survival", "Personal", "Machines"]);
    }
    #[test]
    fn search_bar_sits_above_expand_collapse_all() {
        let source = include_str!("crafting.rs");
        let items = source
            .find("\"crafting-items\"")
            .expect("items section present");
        let search = source[items..]
            .find("Search items or categories")
            .expect("search field in items section")
            + items;
        let expand = source[items..]
            .find("expand_collapse_all_enabled")
            .expect("expand/collapse in items section")
            + items;
        assert!(search < expand, "search must render above Expand All");
        // And it no longer lives in Options.
        let options = source.find("\"crafting-options\"").unwrap();
        assert!(
            !source[options..items].contains("Search items or categories"),
            "search field must not remain in Options"
        );
    }
    #[test]
    fn standalone_recipe_cache_and_state_render_without_map() {
        let temp = std::env::temp_dir().join(format!(
            "atlas-crafting-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let data = temp.join("data");
        let state = temp.join("state");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(
            data.join("recipes.json"),
            r#"[{"id":"raw","name":"Synthetic raw material","category":"Raw materials"}]"#,
        )
        .unwrap();
        let mut app = Crafting::new(data.clone(), state.clone());
        assert!(app.error.is_none());
        app.plan.selected.insert("raw".into(), 3);
        app.view_mode = ViewMode::Both;
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!app.ui(ctx, false));
        });
        app.save();
        let reloaded = Crafting::new(data, state.clone());
        assert_eq!(reloaded.plan.selected["raw"], 3);
        assert_eq!(reloaded.view_mode, ViewMode::Both);
        assert!(state.join("crafting.json").is_file());
        assert!(state.join("crafting-view.json").is_file());
        std::fs::remove_dir_all(temp).unwrap();
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_item_icons_decode_to_textures() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        let app = Crafting::new(
            root.clone(),
            std::env::temp_dir().join("atlas-icon-test-state"),
        );
        let ctx = egui::Context::default();
        for item in app.catalog.items.values() {
            if let Some(path) = &item.icon {
                assert!(load_icon(&ctx, &root, path).is_ok(), "{}", item.name);
            }
        }
    }
    #[test]
    fn missing_or_corrupt_cache_is_an_import_screen() {
        let temp =
            std::env::temp_dir().join(format!("atlas-crafting-missing-{}", std::process::id()));
        let mut app = Crafting::new(temp.join("data"), temp.join("state"));
        assert!(app.error.is_some());
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!app.ui(ctx, false));
        });
    }
}
