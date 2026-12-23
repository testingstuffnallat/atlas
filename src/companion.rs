//! Player-facing planning workspace. Views share imported data and use the same
//! panel vocabulary; expensive spatial comparisons run on a background worker.
#[path = "companion/completion.rs"]
mod completion;
#[path = "companion/food.rs"]
mod food;
#[path = "companion/icons.rs"]
mod icons;
#[cfg(all(debug_assertions, feature = "game-data-tests"))]
#[path = "companion/review.rs"]
mod review;
#[path = "companion/sharing.rs"]
mod sharing;
#[path = "companion/sites.rs"]
mod sites;
#[path = "companion/timeline.rs"]
mod timeline;
use crate::companion_data::{Cache, Knowledge, label, pretty};
use crate::companion_model::{Farm, SharedPlan, Site};
use eframe::egui::{self, Color32, Pos2, RichText, Stroke};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc,
};
// Shared palette and chrome helpers; submodules see them via `super::*`.
use crate::ui_polish::{ACCENT, GOLD, GREEN, MUTED, RED, badge, card, metric_row as metrics};
#[derive(Default, Clone, Copy, PartialEq)]
pub enum View {
    #[default]
    Food,
    Garden,
    Completion,
    Sites,
    Timeline,
    Resources,
    SaveBases,
    Sharing,
    Blueprints,
    Fuel,
}
impl View {
    fn title(self) -> &'static str {
        match self {
            Self::Food => "Food",
            Self::Garden => "Garden",
            Self::Completion => "Completion",
            Self::Sites => "Base Locations",
            Self::Timeline => "Progression",
            Self::Resources => "Renewables",
            Self::SaveBases => "Saved Bases",
            Self::Sharing => "Base sharing",
            Self::Blueprints => "Blueprints",
            Self::Fuel => "Power Generation",
        }
    }
}
pub enum Action {
    Import(&'static str),
    Map {
        tech: Option<String>,
        position: Option<[f32; 3]>,
    },
    PickSite,
    Base {
        plan: Value,
        replace: bool,
    },
    Blueprint(String),
}
pub struct ShareInput {
    pub base: Value,
}
pub struct Dashboard {
    pub view: View,
    pub farm: Farm,
    pub sites: Vec<Site>,
    cache: Cache,
    search: String,
    selected: String,
    selection_history: std::collections::BTreeMap<u8, String>,
    icons: crate::icon_cache::Cache,
    food_mode: u8,
    garden_hours: f64,
    age: f64,
    starting_food: f64,
    starting_water: f64,
    resource_filter: String,
    completion_group: String,
    only_missing: bool,
    include_unknown: bool,
    manual: BTreeSet<String>,
    manual_loaded: bool,
    manual_path: PathBuf,
    event_filter: String,
    site_radius: f32,
    site_receiver: Option<mpsc::Receiver<sites::Comparison>>,
    comparison: Option<sites::Comparison>,
    site_error: Option<String>,
    share_path: String,
    share_name: String,
    picker: Option<mpsc::Receiver<Result<Option<String>, String>>>,
    picker_save: bool,
    shared: Option<SharedPlan>,
    replace: bool,
    status: Option<String>,
    base_index: usize,
    confirm_replace_base: bool,
    completion_closed: BTreeSet<String>,
    food_closed: BTreeSet<String>,
    resource_closed: BTreeSet<String>,
    progression: timeline::Cache,
}
impl Default for Dashboard {
    fn default() -> Self {
        Self {
            view: View::Food,
            farm: Farm {
                people: 1,
                hours: 1.,
                ..Default::default()
            },
            sites: vec![],
            cache: Default::default(),
            search: String::new(),
            selected: String::new(),
            selection_history: Default::default(),
            icons: Default::default(),
            food_mode: 0,
            garden_hours: 1.,
            age: 0.,
            starting_food: 100.,
            starting_water: 100.,
            resource_filter: "supported".into(),
            completion_group: "PDA Entries".into(),
            only_missing: false,
            include_unknown: false,
            manual: Default::default(),
            manual_loaded: false,
            manual_path: crate::game_profile::state_dir().join("completion.json"),
            event_filter: String::new(),
            site_radius: 300.,
            site_receiver: None,
            comparison: None,
            site_error: None,
            share_path: String::new(),
            share_name: "My Atlas Plan".into(),
            picker: None,
            picker_save: false,
            shared: None,
            replace: false,
            status: None,
            base_index: 0,
            confirm_replace_base: false,
            completion_closed: Default::default(),
            food_closed: Default::default(),
            resource_closed: Default::default(),
            progression: Default::default(),
        }
    }
}
impl Dashboard {
    pub fn invalidate(&mut self) {
        self.cache.invalidate();
        self.progression.invalidate();
        self.icons.clear();
        self.comparison = None;
    }

    /// Open an event in Progression (blueprint cross-link). The id
    /// is normalised and validated against the imported events when
    /// Progression next renders, since they may not be loaded yet.
    pub fn select_event(&mut self, id: String) {
        self.view = View::Timeline;
        self.selected = id;
        self.search.clear();
        self.event_filter.clear();
    }
    pub fn report(&mut self, message: String) {
        self.status = Some(message);
    }
    pub fn sidebar(&mut self, ctx: &egui::Context) {
        // Fixed width: `exact_width` clamps any panel width stored by
        // older builds, so a previously dragged width is ignored
        // rather than restored. The groups are plain collapsing
        // headers (as in Events), not height-resizable sections with
        // their own nested scrollbars and drag dividers; any stored
        // section heights are simply unread.
        egui::SidePanel::left("planning_navigation")
            .exact_width(
                crate::ui_polish::NAV_SIDEBAR_WIDTH.min(crate::ui_polish::window_width(ctx) * 0.34),
            )
            .resizable(false)
            .show(ctx, |ui| {
                crate::ui_polish::sidebar_scroll_pill(ui, "planning-navigation", false, |ui| {
                    for (title, id, views) in [
                        (
                            "Plan",
                            "tools-nav-Plan",
                            &[
                                View::Food,
                                View::Garden,
                                View::Sites,
                                View::Blueprints,
                                View::Fuel,
                            ][..],
                        ),
                        (
                            "Discover",
                            "tools-nav-Discover",
                            &[View::Completion, View::Timeline, View::Resources][..],
                        ),
                        (
                            "Library",
                            "tools-nav-Library",
                            &[View::SaveBases, View::Sharing][..],
                        ),
                    ] {
                        crate::ui_polish::collapsing_header(ui, title)
                            .id_salt(("resizable-section", id))
                            .default_open(true)
                            .show(ui, |ui| {
                                for &view in views {
                                    if crate::ui_polish::selectable_row(
                                        ui,
                                        self.view == view,
                                        view.title(),
                                        view.title(),
                                    )
                                    .clicked()
                                        && self.view != view
                                    {
                                        self.selection_history
                                            .insert(self.view as u8, self.selected.clone());
                                        self.view = view;
                                        self.selected = self
                                            .selection_history
                                            .get(&(view as u8))
                                            .cloned()
                                            .unwrap_or_default();
                                        self.search.clear();
                                        self.status = None;
                                    }
                                }
                            });
                    }
                });
            });
    }
    pub fn add_site(&mut self, position: [f32; 3]) {
        self.sites.push(Site {
            name: format!("Site {}", self.sites.len() + 1),
            position,
        });
        self.view = View::Sites;
        self.comparison = None;
    }
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        save: Option<&Value>,
        atlas: Option<&crate::Atlas>,
        share: Option<ShareInput>,
    ) -> Option<Action> {
        let data = self.cache.get(root, ctx);
        let rules_reference = crate::planning::load_state(root, ctx);
        let rules = rules_reference.data;
        let mut action = None;
        if !self.manual_loaded {
            self.manual = std::fs::read(&self.manual_path)
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default();
            self.manual_loaded = true;
        }
        self.poll_picker();
        self.poll_sites();
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, self.view.title());
            if let Some(status) = &self.status {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(MUTED(), status);
                });
            }
            if let Some(error) = &self.cache.error {
                ui.collapsing("Tools data could not be refreshed", |ui| {
                    ui.label(error);
                });
            }
            if let Some(error) = &rules_reference.error {
                ui.collapsing("Tools rules could not be refreshed", |ui| {
                    ui.label(error);
                });
            }
            if !self.cache.ready || !rules_reference.ready {
                crate::ui_polish::loading_row(ui, "Loading tools data…");
                return;
            }
            match self.view {
                View::Food | View::Garden => {
                    self.food_mode = u8::from(self.view == View::Garden);
                    self.food_ui(ui, &data, save, root, &mut action);
                }
                View::Completion => self.completion_ui(ui, &data, &rules, save, &mut action),
                View::Sites => self.sites_ui(ui, ctx, &data, &rules, save, atlas, &mut action),
                View::Timeline => self.timeline_ui(ui, &data, save, &mut action),
                View::Resources => self.resources_ui(ui, &data, root, &mut action),
                View::SaveBases => self.saved_bases_ui(ui, save, &mut action),
                View::Sharing => self.sharing_ui(ui, ctx, share, &mut action),
                View::Blueprints | View::Fuel => {}
            }
        });
        action
    }
    fn search(&mut self, ui: &mut egui::Ui, hint: &str) {
        crate::ui_polish::search_field(ui, &mut self.search, hint);
        ui.add_space(crate::ui_polish::SPACE_SM);
    }
    fn import_hint(
        ui: &mut egui::Ui,
        text: &str,
        section: &'static str,
        action: &mut Option<Action>,
    ) {
        card(ui, |ui| {
            ui.label(text);
            if ui.button("Import data…").clicked() {
                *action = Some(Action::Import(section));
            }
        });
    }
    fn resources_ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &Path,
        action: &mut Option<Action>,
    ) {
        if data.guide.schema_version == 0 {
            Self::import_hint(
                ui,
                "Import food and resource rules from your game.",
                "field-guide",
                action,
            );
            return;
        }
        crate::ui_polish::button_group(ui, |ui| {
            for (key, name) in [
                ("", "All"),
                ("supported", "Known Methods"),
                ("grow", "Growable"),
                ("regrow", "Regrowing"),
                ("breeding", "Breeding"),
                ("hatching", "Hatching"),
                ("harvest", "Knife Harvest"),
                ("creature-produced", "Creature-produced"),
                ("consumed", "Consumed"),
                ("unknown", "Unknown"),
            ] {
                ui.selectable_value(&mut self.resource_filter, key.into(), name);
            }
        });
        self.search(ui, "Search resources…");
        let query = crate::ui_polish::normalised_query(&self.search);
        let rows: Vec<_> = data
            .guide
            .resources
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                (self.resource_filter.is_empty()
                    || (self.resource_filter == "supported" && r.category != "unknown")
                    || r.category == self.resource_filter)
                    && (query.is_empty()
                        || data
                            .resource_search
                            .get(*i)
                            .is_some_and(|haystack| haystack.contains(&query)))
            })
            .map(|(_, r)| r)
            .collect();
        // Group records by category in the filter order, so All and
        // Known Methods read as sections instead of one long list.
        // Groups are collapsible; searching forces matches open
        // without touching the closed set. One bucketing pass, with
        // unknown categories kept in first-seen order after the
        // known ones.
        const CATEGORY_ORDER: [&str; 8] = [
            "grow",
            "regrow",
            "breeding",
            "hatching",
            "harvest",
            "creature-produced",
            "consumed",
            "unknown",
        ];
        let mut buckets: Vec<(&str, Vec<_>)> = Vec::new();
        for r in &rows {
            match buckets.iter_mut().find(|(c, _)| *c == r.category) {
                Some((_, items)) => items.push(*r),
                None => buckets.push((r.category.as_str(), vec![*r])),
            }
        }
        buckets.sort_by_key(|(category, _)| {
            CATEGORY_ORDER
                .iter()
                .position(|known| known == category)
                .unwrap_or(CATEGORY_ORDER.len())
        });
        let groups = buckets;
        let searching = !query.is_empty();
        ui.horizontal(|ui| {
            ui.weak(crate::format::plural(
                rows.len(),
                "matching record",
                "matching records",
            ));
            let mut expand_all = None;
            crate::ui_polish::expand_collapse_all_enabled(ui, &mut expand_all, !searching);
            if let Some(open) = expand_all {
                for (category, _) in &groups {
                    if open {
                        self.resource_closed.remove(*category);
                    } else {
                        self.resource_closed.insert((*category).to_owned());
                    }
                }
            }
        });
        crate::ui_polish::central_scroll(ui, "resources-list", |ui| {
            for (category, items) in &groups {
                let open = searching || !self.resource_closed.contains(*category);
                let show_cards = |ui: &mut egui::Ui| {
                    for r in items {
                        card(ui, |ui| {
                            ui.horizontal_top(|ui| {
                                self.item_icon(ui, data, root, &r.tech, &r.category);
                                let reserved =
                                    crate::ui_polish::text_width(ui, &pretty(&r.category))
                                        + crate::ui_polish::BADGE_HORIZONTAL_PADDING
                                        + crate::ui_polish::small_button_width(ui, "Find on Map")
                                        + ui.spacing().item_spacing.x * 2.0;
                                let display = crate::identifiers::tech_label(&r.name, &r.tech);
                                crate::ui_polish::list_label(
                                    ui,
                                    (ui.available_width() - reserved).max(60.0),
                                    egui::RichText::new(&display).strong(),
                                    &display,
                                );
                                badge(
                                    ui,
                                    &crate::identifiers::id_label(
                                        &pretty(&r.category),
                                        &r.category,
                                    ),
                                    if r.category == "unknown" {
                                        MUTED()
                                    } else {
                                        ACCENT()
                                    },
                                );
                                if ui.small_button("Find on Map").clicked() {
                                    *action = Some(Action::Map {
                                        tech: Some(r.tech.clone()),
                                        position: None,
                                    });
                                }
                            });
                            ui.label(&r.rule);
                            if !r.inputs.is_empty() || !r.outputs.is_empty() {
                                let link_text =
                                    |links: &[crate::companion_data::ResourceLink]| {
                                        links
                                            .iter()
                                            .map(|l| {
                                                let mut text = crate::identifiers::tech_label(
                                                    &l.name, &l.tech,
                                                );
                                                if let Some(q) = l.quantity.filter(|q| *q != 1.0) {
                                                    text = format!("{q:.0} × {text}");
                                                }
                                                if let Some(h) = l.hardness {
                                                    text = format!("{text} (hardness {h})");
                                                }
                                                text
                                            })
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    };
                                let mut line = String::new();
                                if !r.inputs.is_empty() {
                                    line += &format!("Uses: {}", link_text(&r.inputs));
                                }
                                if !r.outputs.is_empty() {
                                    if !line.is_empty() {
                                        line += "  ·  ";
                                    }
                                    line += &format!("Produces: {}", link_text(&r.outputs));
                                }
                                ui.weak(line);
                            }
                            if let Some(trigger) = &r.trigger {
                                ui.weak(format!("Trigger: {trigger}"));
                            }
                            if !r.statistics.is_empty() {
                                crate::ui_polish::collapsing_header(ui, "Details")
                                    .id_salt(("renewal", &r.tech, &r.rule))
                                    .show(ui, |ui| {
                                        crate::ui_polish::stat_grid(
                                            ui,
                                            ("renewal-stats", &r.tech, &r.rule),
                                            |ui| {
                                                for (key, value) in &r.statistics {
                                                    let name = match key.as_str() {
                                                        "growth_seconds" => "Growth Time".into(),
                                                        "maturity_seconds" => {
                                                            "Time to maturity".into()
                                                        }
                                                        "interval_seconds"
                                                        | "breeding_interval_seconds" => {
                                                            "Interval".into()
                                                        }
                                                        "plant_tech" => "Plant grown".into(),
                                                        "output_tech" => "Produces".into(),
                                                        "hatch_seconds" => "Hatch Time".into(),
                                                        "knife_cuts" => {
                                                            "Survival Knife Cuts".into()
                                                        }
                                                        "thermoblade_cuts" => {
                                                            "Thermoblade Cuts".into()
                                                        }
                                                        "knife_damage" => {
                                                            "Survival Knife Damage".into()
                                                        }
                                                        "thermoblade_damage" => {
                                                            "Thermoblade Damage".into()
                                                        }
                                                        "plant_health" => "Plant Health".into(),
                                                        "final_cut_bonus" => {
                                                            "Final Cut Bonus".into()
                                                        }
                                                        "containment_slots" => {
                                                            "Containment Slots".into()
                                                        }
                                                        "containment_capacity" => {
                                                            "Containment Capacity".into()
                                                        }
                                                        "containment_capacity_large" => {
                                                            "Large Containment Capacity".into()
                                                        }
                                                        "chance_multiplier" => {
                                                            "Chance Multiplier".into()
                                                        }
                                                        _ => pretty(key),
                                                    };
                                                    ui.weak(name);
                                                    ui.label(if key.ends_with("_seconds") {
                                                        crate::format::duration_optional(value.as_f64())
                                                    } else {
                                                        match value {
                                                            Value::Null => "Unknown".into(),
                                                            Value::Bool(b) => {
                                                                if *b { "Yes" } else { "No" }.into()
                                                            }
                                                            Value::String(s) => {
                                                        if key.ends_with("_tech") {
                                                            crate::identifiers::tech_label(
                                                                &pretty(s),
                                                                s,
                                                            )
                                                        } else {
                                                            pretty(s)
                                                        }
                                                    }
                                                            Value::Array(items) => items
                                                                .iter()
                                                                .map(|item| match item {
                                                                    Value::String(s) => {
                                                                        if key.ends_with("_tech") {
                                                                            crate::identifiers::tech_label(
                                                                                &pretty(s),
                                                                                s,
                                                                            )
                                                                        } else {
                                                                            pretty(s)
                                                                        }
                                                                    }
                                                                    other => other.to_string(),
                                                                })
                                                                .collect::<Vec<_>>()
                                                                .join(", "),
                                                            _ => value.to_string(),
                                                        }
                                                    });
                                                    ui.end_row();
                                                }
                                            },
                                        );
                                    });
                            }
                        });
                    }
                };
                let header = crate::ui_polish::collapsing_header(
                    ui,
                    &format!(
                        "{} ({})",
                        crate::identifiers::id_label(&pretty(category), category),
                        items.len()
                    ),
                )
                .id_salt(("renewable-group", category))
                .open(Some(open))
                .show(ui, show_cards);
                if header.header_response.clicked() && !searching {
                    if open {
                        self.resource_closed.insert((*category).to_owned());
                    } else {
                        self.resource_closed.remove(*category);
                    }
                }
            }
        });
    }
    fn saved_bases_ui(
        &mut self,
        ui: &mut egui::Ui,
        save: Option<&Value>,
        action: &mut Option<Action>,
    ) {
        let Some(save) = save else {
            ui.weak("Load a save in Saves to bring your bases into the planner.");
            return;
        };
        let Some(bases) = save["base_plans"].as_array() else {
            ui.weak("Refresh your save to read its base designs.");
            return;
        };
        if bases.is_empty() {
            crate::ui_polish::empty_state(ui, "No player-built bases were found in this save.");
            return;
        }
        self.base_index = self.base_index.min(bases.len() - 1);
        let base_label =
            |b: &Value| crate::identifiers::id_label(&label(b, "name"), &label(b, "id"));
        crate::ui_polish::combo_box(
            ui,
            "saved-base-choice",
            base_label(&bases[self.base_index]),
            |ui| {
                for (i, b) in bases.iter().enumerate() {
                    ui.selectable_value(&mut self.base_index, i, base_label(b));
                }
            },
        );
        let base = &bases[self.base_index];
        let plan = &base["plan"];
        let rooms = plan["placements"].as_array().map(Vec::len);
        metrics(ui, &saved_base_metrics(base));
        sharing::base_diagram(ui, plan);
        if let Some(warnings) = base["warnings"].as_array() {
            for warning in warnings {
                if let Some(s) = warning.as_str() {
                    ui.colored_label(GOLD(), s);
                }
            }
        }
        if rooms.is_none_or(|rooms| rooms == 0) {
            ui.add_enabled(false, egui::Button::new("Add to current plan"))
                .on_disabled_hover_text(if plan.is_object() {
                    "This saved base has no rooms to import."
                } else {
                    "Atlas could not read this saved base, so it cannot be added."
                });
        } else if self.confirm_replace_base {
            ui.colored_label(
                crate::ui_polish::RED(),
                "Replace the current base plan with this saved base? Unsaved changes to it are discarded. You can undo with Ctrl/Cmd+Z in Base Planning.",
            );
            crate::ui_polish::button_group(ui, |ui| {
                if ui.button("Cancel").clicked() {
                    self.confirm_replace_base = false;
                }
                if ui
                    .add(crate::ui_polish::danger_button("Replace Current Plan"))
                    .clicked()
                {
                    self.confirm_replace_base = false;
                    *action = Some(Action::Base {
                        plan: plan.clone(),
                        replace: true,
                    });
                }
            });
        } else {
            crate::ui_polish::button_group(ui, |ui| {
                if ui.button("Add to current plan").clicked() {
                    *action = Some(Action::Base {
                        plan: plan.clone(),
                        replace: false,
                    });
                }
                if ui
                    .add(crate::ui_polish::danger_button(
                        "Replace current plan\u{2026}",
                    ))
                    .clicked()
                {
                    self.confirm_replace_base = true;
                }
            });
        }
    }
}
fn saved_base_metrics(base: &Value) -> [(&'static str, String); 3] {
    let plan = &base["plan"];
    let count = |key: &str| {
        plan[key]
            .as_array()
            .map(|items| items.len().to_string())
            .unwrap_or_else(|| "—".into())
    };
    let depth = if base["world_origin"].is_array() {
        plan["depth"]
            .as_f64()
            .filter(|depth| depth.is_finite())
            .map(|depth| format!("{depth:.0} m"))
            .unwrap_or_else(|| "—".into())
    } else {
        "—".into()
    };
    [
        ("Base Pieces", count("placements")),
        ("Interiors", count("attachments")),
        ("Depth", depth),
    ]
}
fn amount(value: Option<f64>, suffix: &str) -> String {
    value
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1}{suffix}"))
        .unwrap_or_else(|| "—".into())
}
#[cfg(test)]
#[path = "companion/tests.rs"]
mod tests;

impl Dashboard {
    pub(crate) fn mcp_state(&mut self, args: &Value, root: &Path) -> Result<Value, String> {
        if let Some(view) = args["view"].as_str() {
            self.view = match view {
                "food" => View::Food,
                "garden" => View::Garden,
                "completion" => View::Completion,
                "sites" => View::Sites,
                "timeline" => View::Timeline,
                "resources" => View::Resources,
                "save-bases" => View::SaveBases,
                "sharing" => View::Sharing,
                "blueprints" => View::Blueprints,
                "fuel" => View::Fuel,
                _ => return Err("Unknown companion view".into()),
            };
        }
        let guide: Value = std::fs::read(root.join("field-guide.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut scenario = self.farm.clone();
        if let Some(hours) = args["hours"].as_f64() {
            scenario.hours = hours;
        }
        for (key, target) in [
            ("crops", &mut scenario.crops),
            ("packed", &mut scenario.packed),
        ] {
            if let Some(value) = args.get(key) {
                *target = serde_json::from_value(value.clone())
                    .map_err(|_| "Invalid scenario quantities")?;
            }
        }
        let selected = scenario.crops.keys().chain(scenario.packed.keys());
        for tech in selected {
            if !guide["foods"]
                .as_array()
                .is_some_and(|foods| foods.iter().any(|f| f["tech"] == *tech))
            {
                return Err(format!("Unknown food/crop TechType: {tech}"));
            }
        }
        let food=guide["foods"].as_array().into_iter().flatten().map(|f| {
            let tech=f["tech"].as_str().unwrap_or("");let growth=f["growth_seconds"].as_f64();let interval=f["fruit_interval"].as_f64();
            let harvests=crate::companion_model::harvests(growth,interval,scenario.hours);
            let packed=scenario.packed.get(tech).copied().unwrap_or(0);let plants=scenario.crops.get(tech).copied().unwrap_or(0);
            let nutrient=|field:&str|crate::companion_model::meal_nutrition(f[field].as_f64(),f["decay_rate"].as_f64(),f["decomposes"].as_bool().unwrap_or(true),self.age*60.,scenario.hours*3600.,packed,guide["survival"]["decay_floor"].as_f64());
            json!({"tech":f["tech"],"name":f["name"],"harvests_per_plant":harvests,"plants":plants,"harvest_count":f["harvest_count"],"fruit_capacity":f["fruit_capacity"],"projected_harvest_items":harvests.zip(f["harvest_count"].as_u64()).and_then(|(n,y)|(n as u64).checked_mul(y)?.checked_mul(plants as u64)),"packed":packed,"projected_packed_food":nutrient("food"),"projected_packed_water":nutrient("water"),"food_per_item":f["food"],"water_per_item":f["water"],"growth_seconds":growth,"fruit_interval":interval})
        }).collect::<Vec<_>>();
        Ok(
            json!({"game":crate::game_profile::active().id(),"view":self.view.title(),"sites":self.sites,"site_radius":self.site_radius,"site_comparison":self.comparison,"site_comparison_running":self.site_receiver.is_some(),"site_comparison_error":self.site_error,"current_farm":self.farm,"scenario":scenario,"food_projection_hours":scenario.hours,"garden_projection_hours":self.garden_hours,"food_age_minutes":self.age,"starting_food":self.starting_food,"starting_water":self.starting_water,"foods":food,"survival_rules":guide["survival"],"renewable_rules":guide["resources"],"coverage":guide["coverage"],"limitations":"Same harvest-cycle helper as the GUI; projections assume the supplied growing rules and do not count wild populations. Missing rates stay unknown."}),
        )
    }
}
