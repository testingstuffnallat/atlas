//! Player-facing planning workspace. Views share imported data and use the same
//! panel vocabulary; expensive spatial comparisons run on a background worker.
#[path = "companion/commands.rs"]
mod commands;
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
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, Color32, Pos2, RichText, Stroke};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc,
};
// Shared palette and chrome helpers; submodules see them via `super::*`.
use crate::ui_polish::{ACCENT, GOLD, GREEN, MUTED, RED, badge, card, metric_row as metrics};
fn floorplan_plan_key(plan: &Value) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    plan.to_string().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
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
    Commands,
}
impl View {
    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Food => "Food",
            Self::Garden => "Garden",
            Self::Completion => "Completion",
            Self::Sites => "Base Locations",
            Self::Timeline => "Progression",
            Self::Resources => "Renewables",
            Self::SaveBases => "Saved Bases",
            Self::Sharing => "Base Sharing",
            Self::Blueprints => "Blueprints",
            Self::Fuel => "Power Generation",
            Self::Commands => "Commands",
        }
    }
    /// Capability filter: a view whose only data source the active
    /// game cannot provide is hidden, not a dead end. Saved Bases
    /// reads save files, which Below Zero does not support yet.
    pub(crate) fn available(self, capabilities: crate::game_profile::Capabilities) -> bool {
        self != Self::SaveBases || capabilities.save_files
    }
}
pub enum Action {
    Import(&'static str),
    Map {
        tech: Option<String>,
        position: Option<[f32; 3]>,
    },
    PickSite,
    /// Drop a named map marker at a scored site.
    Marker {
        name: String,
        position: [f32; 3],
    },
    /// Open Base Planning at a scored site's depth and solar
    /// daylight factor. Plans carry no world location, so only
    /// depth and daylight hand over; existing pieces stay put.
    PlanSite {
        depth: f32,
        daylight: Option<f32>,
    },
    Base {
        plan: Value,
        replace: bool,
    },
    ExportBaseModel {
        name: String,
        plan: Value,
        path: PathBuf,
    },
    Blueprint(String),
    /// Open a PDA entry in Encyclopedia (Completion row link).
    Entry(String),
    /// Open an event in Events (Completion row link).
    Event(String),
}
pub struct ShareInput {
    pub base: Value,
}
type PlacementCounts = (
    PathBuf,
    usize,
    std::sync::Arc<std::collections::BTreeMap<String, usize>>,
);
/// Floorplan catalogue path with the modification time and length
/// of each of its two source files.
type FloorplanStamp = (
    PathBuf,
    Option<std::time::SystemTime>,
    u64,
    Option<std::time::SystemTime>,
    u64,
);

pub struct Dashboard {
    pub view: View,
    /// Settings → Unfinished → Progression, synced by the app.
    /// Off by default: the Progression tool is hidden, while its
    /// event data keeps importing with Events as usual.
    pub progression_enabled: bool,
    pub farm: Farm,
    pub sites: Vec<Site>,
    cache: Cache,
    pub(crate) search: String,
    pub(crate) selected: String,
    selection_history: std::collections::BTreeMap<u8, String>,
    icons: crate::icon_cache::Cache,
    food_mode: u8,
    pub(crate) garden_hours: f64,
    pub(crate) age: f64,
    pub(crate) starting_food: f64,
    pub(crate) starting_water: f64,
    pub(crate) resource_filter: String,
    pub(crate) completion_group: String,
    pub(crate) only_missing: bool,
    manual: BTreeSet<String>,
    manual_loaded: bool,
    manual_path: PathBuf,
    /// Map visited store, loaded from visited.json only while the
    /// Map itself is not loaded. With the Map loaded, Completion
    /// reads and writes the Map's own visited set instead, so the
    /// two screens can never disagree in-session.
    visited_fallback: Option<BTreeSet<String>>,
    visited_path: PathBuf,
    event_filter: String,
    pub(crate) site_radius: f32,
    wanted_materials: BTreeSet<String>,
    pub(crate) wanted_only: bool,
    add_materials_open: bool,
    add_materials_search: String,
    add_materials_selected: BTreeSet<String>,
    /// Incremented on every Add Materials opening so the window
    /// gets a fresh identity and resets to its default size.
    add_materials_open_count: u64,
    /// Base Locations section filter: "All" or one section title.
    site_section_filter: String,
    sites_loaded: bool,
    sites_path: PathBuf,
    site_receiver: Option<mpsc::Receiver<sites::Comparison>>,
    comparison: Option<sites::Comparison>,
    site_error: Option<String>,
    share_path: String,
    share_name: String,
    picker: Option<mpsc::Receiver<Result<Option<String>, String>>>,
    picker_save: bool,
    picker_model: Option<(String, Value)>,
    shared: Option<SharedPlan>,
    replace: bool,
    status: crate::ui_polish::TransientStatus,
    pub(crate) base_index: usize,
    confirm_replace_base: bool,
    completion_closed: BTreeSet<String>,
    food_closed: BTreeSet<String>,
    resource_closed: BTreeSet<String>,
    /// Renewables items the user has expanded; every item
    /// starts collapsed, so this starts empty.
    resource_open_items: BTreeSet<String>,
    /// Fixed-placement counts by tech from the imported map,
    /// keyed by map root and placement count so a reimport or
    /// game switch recomputes instead of showing stale totals.
    placement_counts: Option<PlacementCounts>,
    progression: timeline::Cache,
    commands: Vec<commands::Command>,
    /// Path, modification time and length of the loaded
    /// commands.json, so a reimport replacing the file at the same
    /// path reloads instead of showing the previous catalogue.
    commands_stamp: Option<(PathBuf, Option<std::time::SystemTime>, u64)>,
    commands_error: Option<String>,
    commands_failures: usize,
    /// Search text per command parameter value list, keyed by
    /// command and parameter index.
    commands_value_search: std::collections::BTreeMap<String, String>,
    commands_closed_groups: std::collections::BTreeSet<String>,
    commands_heights: crate::ui_polish::HeightCache,
    timeline_heights: crate::ui_polish::HeightCache,
    /// Commands tool filter: include commands the game never
    /// registers (or registers with no handler). Hidden by default.
    floorplan_catalog: crate::base_planner_rules::PieceCatalog,
    floorplan_version: u64,
    floorplan_stamp: Option<FloorplanStamp>,
    saved_floorplan: crate::base_floorplan::FloorplanState,
    saved_floorplan_key: String,
    shared_floorplan: crate::base_floorplan::FloorplanState,
    shared_floorplan_key: String,
    pub(crate) show_unregistered_commands: bool,
    /// Commands tool filter, revealed only while the debug
    /// "Enable Show Only Unused" option is on: list only those
    /// unregistered commands.
    pub(crate) show_only_unregistered_commands: bool,
    pub(crate) nav_panel: crate::ui_polish::HideablePanel,
}
/// Finite world total line for a Renewables card. Always shown:
/// a zero placement count and an unavailable count are different
/// states, and neither hides the renewal state.
fn finite_total_label(renewable: bool, consumed: bool, placed: Option<usize>) -> String {
    let state = if renewable {
        "renewable routes listed below"
    } else if consumed {
        "does not respawn"
    } else {
        "renewal unknown"
    };
    match placed {
        Some(0) => format!("No fixed placements in imported map data, {state}"),
        Some(n) => format!("{} in world, {state}", crate::format::grouped(n)),
        None => format!("World count unavailable, {state}"),
    }
}
impl Default for Dashboard {
    fn default() -> Self {
        Self {
            view: View::Food,
            progression_enabled: false,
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
            resource_filter: String::new(),
            completion_group: "PDA Entries".into(),
            only_missing: false,
            manual: Default::default(),
            manual_loaded: false,
            manual_path: crate::game_profile::state_dir().join("completion.json"),
            visited_fallback: None,
            visited_path: crate::game_profile::state_dir().join("visited.json"),
            event_filter: String::new(),
            site_radius: 300.,
            wanted_materials: Default::default(),
            wanted_only: false,
            add_materials_open: false,
            add_materials_search: String::new(),
            add_materials_selected: Default::default(),
            add_materials_open_count: 0,
            site_section_filter: "All".into(),
            sites_loaded: false,
            sites_path: crate::game_profile::state_dir().join("base-sites.json"),
            site_receiver: None,
            comparison: None,
            site_error: None,
            share_path: String::new(),
            share_name: "My Atlas Plan".into(),
            picker: None,
            picker_save: false,
            picker_model: None,
            shared: None,
            replace: false,
            status: Default::default(),
            base_index: 0,
            confirm_replace_base: false,
            completion_closed: Default::default(),
            food_closed: Default::default(),
            resource_closed: Default::default(),
            resource_open_items: Default::default(),
            placement_counts: None,
            progression: Default::default(),
            commands: Vec::new(),
            commands_stamp: None,
            commands_error: None,
            commands_failures: 0,
            commands_value_search: Default::default(),
            commands_closed_groups: Default::default(),
            commands_heights: Default::default(),
            timeline_heights: Default::default(),
            floorplan_catalog: Default::default(),
            floorplan_version: 0,
            floorplan_stamp: None,
            saved_floorplan: Default::default(),
            saved_floorplan_key: String::new(),
            shared_floorplan: Default::default(),
            shared_floorplan_key: String::new(),
            show_unregistered_commands: false,
            show_only_unregistered_commands: false,
            nav_panel: crate::ui_polish::HideablePanel::new(crate::ui_polish::NAV_SIDEBAR.default),
        }
    }
}
impl Dashboard {
    pub(crate) fn clear_show_only_unregistered(&mut self) {
        self.show_only_unregistered_commands = false;
    }
    pub fn invalidate(&mut self) {
        // Per-game state files: reload manual/visited checkmarks
        // from the active game's state directory, so a game switch
        // never carries one game's marks into the other.
        self.manual_loaded = false;
        self.manual_path = crate::game_profile::state_dir().join("completion.json");
        self.visited_fallback = None;
        self.visited_path = crate::game_profile::state_dir().join("visited.json");
        self.cache.invalidate();
        self.progression.invalidate();
        self.icons.clear();
        self.comparison = None;
        self.placement_counts = None;
        self.commands_stamp = None;
        self.commands.clear();
        self.commands_error = None;
        self.commands_failures = 0;
        self.commands_value_search.clear();
        self.floorplan_catalog = Default::default();
        self.floorplan_version = 0;
        self.floorplan_stamp = None;
        self.saved_floorplan = Default::default();
        self.saved_floorplan_key.clear();
        self.shared_floorplan = Default::default();
        self.shared_floorplan_key.clear();
    }

    fn load_floorplan_catalog(&mut self, root: &Path) {
        let catalogue_path = root.join("builder-catalogue.json");
        let placement_path = root.join("placement-rules.json");
        let stamp_for = |path: &Path| {
            let metadata = std::fs::metadata(path).ok();
            (
                metadata.as_ref().and_then(|meta| meta.modified().ok()),
                metadata.map(|meta| meta.len()).unwrap_or(0),
            )
        };
        let catalogue_stamp = stamp_for(&catalogue_path);
        let placement_stamp = stamp_for(&placement_path);
        let stamp = (
            catalogue_path.clone(),
            catalogue_stamp.0,
            catalogue_stamp.1,
            placement_stamp.0,
            placement_stamp.1,
        );
        if self.floorplan_stamp.as_ref() == Some(&stamp) {
            return;
        }
        self.floorplan_stamp = Some(stamp);
        let read = |path: &Path| {
            std::fs::read(path)
                .ok()
                .filter(|bytes| bytes.len() <= 32 * 1024 * 1024)
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        };
        let prepared = read(&catalogue_path).and_then(|catalogue| {
            let placement = read(&placement_path);
            crate::base_planner_rules::prepare_catalogue_documents(&catalogue, placement.as_ref())
                .ok()
        });
        self.floorplan_version = prepared
            .as_ref()
            .map_or(0, |prepared| prepared.floorplan_version);
        self.floorplan_catalog = prepared.map_or_else(Default::default, |prepared| prepared.pieces);
    }

    /// Open an event in Progression (blueprint cross-link). The id
    /// is normalised and validated against the imported events when
    /// Progression next renders, since they may not be loaded yet.
    /// While Progression is gated off this never opens the hidden
    /// tool; callers route to Events instead.
    pub fn select_event(&mut self, id: String) {
        self.view = if self.progression_enabled {
            View::Timeline
        } else {
            View::Completion
        };
        self.selected = id;
        self.search.clear();
        self.event_filter.clear();
    }
    pub fn report(&mut self, message: String) {
        self.status.set(message);
    }
    pub fn report_persistent(&mut self, message: String) {
        self.status.set_persistent(message);
    }
    /// Shared reference data for global search, through the same
    /// lazy cache the Tools screens read.
    pub(crate) fn knowledge(
        &mut self,
        root: &Path,
        ctx: &egui::Context,
    ) -> std::sync::Arc<Knowledge> {
        self.cache.get(root, ctx)
    }
    /// Global-search command rows: (name, group, unavailable).
    /// Empty when commands are not imported.
    pub(crate) fn search_commands(&mut self, root: &Path) -> Vec<(String, &'static str, bool)> {
        self.load_commands(root);
        self.commands
            .iter()
            .map(|command| {
                (
                    command.name.clone(),
                    commands::command_group(&command.name),
                    command.unavailable.is_some(),
                )
            })
            .collect()
    }
    /// Open one tool at one selection, revealing the navigation
    /// panel and clearing the tool search that could hide it.
    pub(crate) fn show_tool(&mut self, view: View, selected: &str) {
        self.view = view;
        self.selected = selected.to_owned();
        self.search.clear();
        self.nav_panel.open = true;
    }
    pub fn sidebar(&mut self, ctx: &egui::Context) {
        // Resizable, auto-fitting until dragged: the default width
        // is measured from the longest entry at the current text
        // size, so entries fit on one line without a fixed panel
        // wider than they need. The groups are plain collapsing
        // headers (as in Events), not height-resizable sections.
        let font = ctx.style().text_styles[&egui::TextStyle::Body].clone();
        let longest = [
            View::Food,
            View::Garden,
            View::Sites,
            View::Blueprints,
            View::Fuel,
            View::Completion,
            View::Timeline,
            View::Resources,
            View::SaveBases,
            View::Sharing,
            View::Commands,
        ]
        .iter()
        .map(|view| {
            ctx.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(view.title().to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            })
        })
        .fold(0.0_f32, f32::max);
        let auto_fit = crate::ui_polish::COLLAPSING_INDENT
            + longest
            + ctx.style().spacing.button_padding.x * 2.0
            + crate::ui_polish::SPACE_LG
            + crate::ui_polish::SCROLLBAR_INSET;
        let window = crate::ui_polish::window_width(ctx);
        let mut panel = self.nav_panel;
        panel.adopt_default_width(
            auto_fit
                .clamp(
                    crate::ui_polish::NAV_SIDEBAR.min,
                    crate::ui_polish::NAV_SIDEBAR.max,
                )
                .min(window * 0.34),
        );
        // Navigation minimum is only 128pt: a longer drag past it
        // (96pt, raw-width threshold 32pt) avoids accidental hiding
        // while narrowing to the minimum.
        crate::ui_polish::hideable_side_panel_drag(
            ctx,
            egui::Id::new("planning_navigation"),
            crate::ui_polish::PanelSide::Left,
            &mut panel,
            crate::ui_polish::NAV_SIDEBAR.responsive_range(window, 0.34),
            96.0,
            "Show Tools Panel",
            |ui| {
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
                            &[
                                View::Completion,
                                View::Timeline,
                                View::Resources,
                                View::Commands,
                            ][..],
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
                                for &view in views.iter().filter(|view| {
                                    view.available(crate::game_profile::capabilities())
                                        && (**view != View::Timeline || self.progression_enabled)
                                }) {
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
                                        self.status.clear();
                                    }
                                }
                            });
                    }
                });
            },
        );
        self.nav_panel = panel;
    }
    pub fn add_site(&mut self, position: [f32; 3]) {
        self.sites.push(Site {
            name: format!("Site {}", self.sites.len() + 1),
            position,
        });
        self.view = View::Sites;
        self.comparison = None;
        self.save_sites();
    }
    pub fn ui(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        save: Option<&Value>,
        atlas: Option<&mut crate::Atlas>,
        share: Option<ShareInput>,
        show_only_unused_enabled: bool,
    ) -> Option<Action> {
        if self.view == View::Timeline && !self.progression_enabled {
            // Progression was turned off (or never enabled) while
            // it was the open tool: land on its Discover sibling
            // instead of rendering a hidden tool.
            self.view = View::Completion;
        }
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
        self.poll_picker(&mut action);
        self.poll_sites();
        self.load_sites();
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::page_header(ui, self.view.title());
            if let Some(status) = self.status.visible(ui.ctx()) {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(MUTED(), status);
                });
            }
            if let Some(error) = &self.cache.error {
                crate::ui_polish::collapsing_header(ui, "Data Refresh Failed")
                    .id_salt("tools-data-refresh-failed")
                    .show(ui, |ui| {
                        crate::ui_polish::error_label(ui, error);
                    });
            }
            if let Some(error) = &rules_reference.error {
                crate::ui_polish::collapsing_header(ui, "Planning Data Refresh Failed").show(
                    ui,
                    |ui| {
                        crate::ui_polish::error_label(ui, error);
                    },
                );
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
                View::Completion => {
                    self.completion_ui(ui, root, &data, &rules, save, atlas, &mut action)
                }
                View::Sites => self.sites_ui(
                    ui,
                    ctx,
                    &data,
                    &rules,
                    save,
                    atlas.as_deref(),
                    root,
                    &mut action,
                ),
                View::Timeline => self.timeline_ui(ui, &data, save, &mut action),
                View::Resources => {
                    self.resources_ui(ui, &data, root, atlas.as_deref(), &mut action)
                }
                View::SaveBases => self.saved_bases_ui(ui, ctx, root, save, &mut action),
                View::Sharing => self.sharing_ui(ui, ctx, root, share, &mut action),
                View::Commands => self.commands_ui(ui, root, &mut action, show_only_unused_enabled),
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
            if ui.button("Import Data").clicked() {
                *action = Some(Action::Import(section));
            }
        });
    }
    fn resources_ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &Path,
        atlas: Option<&crate::Atlas>,
        action: &mut Option<Action>,
    ) {
        if !data.renewable_available {
            Self::import_hint(
                ui,
                "Import Resource Renewal from your game.",
                "renewable-rules",
                action,
            );
            return;
        }
        // Fixed-placement counts by tech, cached against the map
        // root and placement count. Spawn slots are not counted:
        // they are weighted chances, not finite totals.
        let counts = atlas.map(|atlas| {
            let key = (atlas.map_data_root.clone(), atlas.objects.len());
            let stale = self
                .placement_counts
                .as_ref()
                .is_none_or(|(root, len, _)| *root != key.0 || *len != key.1);
            if stale {
                let mut by_tech: std::collections::BTreeMap<String, usize> = Default::default();
                for object in &atlas.objects {
                    if let Some(entity) = atlas.meta.types.get(object.entity)
                        && !entity.tech.is_empty()
                    {
                        *by_tech.entry(entity.tech.clone()).or_default() += 1;
                    }
                }
                self.placement_counts = Some((key.0, key.1, std::sync::Arc::new(by_tech)));
            }
            self.placement_counts.as_ref().unwrap().2.clone()
        });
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
        // Known Methods means a renewable route is known. The
        // default All view also shows Consumed and Unknown items,
        // so finite world totals are visible without filtering.
        let category_matches = |category: &str| {
            self.resource_filter.is_empty()
                || (self.resource_filter == "supported"
                    && !matches!(category, "unknown" | "consumed"))
                || category == self.resource_filter
        };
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
        let category_rank = |category: &str| {
            CATEGORY_ORDER
                .iter()
                .position(|known| *known == category)
                .unwrap_or(CATEGORY_ORDER.len())
        };
        // Aggregate every record for one item into a single card,
        // so an item that is both consumed and growable shows its
        // full picture once instead of as separate catalogue rows.
        struct Item<'a> {
            tech: &'a str,
            name: &'a str,
            primary: &'a str,
            records: Vec<(usize, &'a crate::companion_data::Resource)>,
        }
        let mut items: Vec<Item> = Vec::new();
        let mut item_index: std::collections::BTreeMap<&str, usize> = Default::default();
        for (i, r) in data.guide.resources.iter().enumerate() {
            match item_index.get(r.tech.as_str()) {
                Some(&index) => items[index].records.push((i, r)),
                None => {
                    item_index.insert(&r.tech, items.len());
                    items.push(Item {
                        tech: &r.tech,
                        name: &r.name,
                        primary: &r.category,
                        records: vec![(i, r)],
                    });
                }
            }
        }
        let mut items: Vec<Item> = items
            .into_iter()
            .filter(|item| {
                item.records
                    .iter()
                    .any(|(_, r)| category_matches(&r.category))
                    && (query.is_empty()
                        || item.records.iter().any(|(index, _)| {
                            data.resource_search
                                .get(*index)
                                .is_some_and(|haystack| haystack.contains(&query))
                        }))
            })
            .collect();
        for item in &mut items {
            item.records
                .sort_by_key(|(_, r)| category_rank(&r.category));
            item.primary = item
                .records
                .iter()
                .find(|(_, r)| category_matches(&r.category))
                .map(|(_, r)| r.category.as_str())
                .unwrap_or(item.records[0].1.category.as_str());
        }
        items.sort_by(|a, b| {
            category_rank(a.primary)
                .cmp(&category_rank(b.primary))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let mut groups: Vec<(&str, Vec<&Item>)> = Vec::new();
        for item in &items {
            match groups.iter_mut().find(|(c, _)| *c == item.primary) {
                Some((_, group)) => group.push(item),
                None => groups.push((item.primary, vec![item])),
            }
        }
        let searching = !query.is_empty();
        ui.horizontal(|ui| {
            ui.weak(crate::format::plural(
                items.len(),
                "matching item",
                "matching items",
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
                // Expand/Collapse All covers the item cards as
                // well as their category groups.
                if open {
                    for item in &items {
                        self.resource_open_items.insert(item.tech.to_owned());
                    }
                } else {
                    self.resource_open_items.clear();
                }
            }
        });
        if counts.is_some() {
        } else {
            ui.weak("Import map data to see world counts.");
        }
        crate::ui_polish::central_scroll(ui, "resources-list", |ui| {
            for (category, group) in &groups {
                let open = searching || !self.resource_closed.contains(*category);
                let header = crate::ui_polish::collapsing_header(
                    ui,
                    &format!(
                        "{} ({})",
                        crate::identifiers::id_label(&pretty(category), category),
                        group.len()
                    ),
                )
                .id_salt(("renewable-group", category))
                .open(Some(open))
                .show(ui, |ui| {
                    for item in group {
                        card(ui, |ui| {
                            // Each item is its own collapsible
                            // card, collapsed by default, with
                            // the shared header/animation. The
                            // icon, name and Find on Map stay in
                            // the header and the badges sit
                            // between header and body, so both
                            // stay visible while collapsed;
                            // searching force-opens matching
                            // items without touching the
                            // remembered open set. One badge per
                            // distinct state, in catalogue order.
                            let mut categories: Vec<&str> = Vec::new();
                            for (_, r) in &item.records {
                                if !categories.contains(&r.category.as_str()) {
                                    categories.push(&r.category);
                                }
                            }
                            let mut item_header =
                                crate::ui_polish::CollapsingCustomHeader::with_open(
                                    ui,
                                    ("renewable-item", item.tech),
                                    false,
                                    Some(
                                        searching
                                            || self.resource_open_items.contains(item.tech),
                                    ),
                                    !searching,
                                );
                            // Keep the gap the badge row had
                            // inside the header (its content
                            // spacing), not the card's wider row
                            // spacing, so the card's total height
                            // is unchanged. Egui advances the
                            // cursor past a row by the spacing in
                            // force when the row is laid out, so
                            // this is set before the header and
                            // restored before the badge row.
                            let card_spacing = ui.spacing().item_spacing;
                            if !categories.is_empty() {
                                ui.spacing_mut().item_spacing.y =
                                    crate::ui_polish::ITEM_SPACING.y;
                            }
                            item_header.show_header(ui, |ui| {
                                let mut toggle = false;
                                ui.horizontal_top(|ui| {
                                    self.item_icon(ui, data, root, item.tech);
                                    let reserved =
                                        crate::ui_polish::small_button_width(ui, "Find on Map")
                                            + ui.spacing().item_spacing.x;
                                    let display =
                                        crate::identifiers::tech_label(item.name, item.tech);
                                    toggle = crate::ui_polish::list_label(
                                        ui,
                                        (ui.available_width() - reserved).max(60.0),
                                        egui::RichText::new(&display).strong(),
                                        &display,
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked();
                                    if ui.small_button("Find on Map").clicked() {
                                        *action = Some(Action::Map {
                                            tech: Some(item.tech.to_owned()),
                                            position: None,
                                        });
                                    }
                                });
                                toggle
                            });
                            ui.spacing_mut().item_spacing = card_spacing;
                            if item_header.toggled()
                                && !self.resource_open_items.remove(item.tech)
                            {
                                self.resource_open_items.insert(item.tech.to_owned());
                            }
                            // Badges stay visible while the item
                            // is collapsed, between the header
                            // and the body, indented to the
                            // header content and wrapping instead
                            // of widening the card. Inside the
                            // header closure they made the header
                            // taller than the name row, so the
                            // triangle centred on name-plus-badges
                            // instead of on the name.
                            if !categories.is_empty() {
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.add_space(crate::ui_polish::COLLAPSING_INDENT);
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing =
                                            crate::ui_polish::ITEM_SPACING;
                                        for category in &categories {
                                            badge(
                                                ui,
                                                &crate::identifiers::id_label(
                                                    &pretty(category),
                                                    category,
                                                ),
                                                match *category {
                                                    "unknown" => MUTED(),
                                                    "consumed" => GOLD(),
                                                    _ => ACCENT(),
                                                },
                                            );
                                        }
                                    });
                                });
                            }
                            item_header.body(ui, |ui| {
                                let renewable = categories
                                    .iter()
                                    .any(|c| !matches!(*c, "unknown" | "consumed"));
                                let consumed = categories.contains(&"consumed");
                                // A missing tech in available counts is a
                                // real zero, not an unavailable count.
                                let placed = counts.as_ref().map(|counts| {
                                    counts.get(item.tech).copied().unwrap_or(0)
                                });
                                ui.label(finite_total_label(renewable, consumed, placed));
                                for (_, r) in item.records.iter() {
                                    if item.records.len() > 1 {
                                        ui.separator();
                                        badge(
                                            ui,
                                            &crate::identifiers::id_label(
                                                &pretty(&r.category),
                                                &r.category,
                                            ),
                                            match r.category.as_str() {
                                                "unknown" => MUTED(),
                                                "consumed" => GOLD(),
                                                _ => ACCENT(),
                                            },
                                        );
                                    }
                                    ui.label(&r.rule);
                                    if !r.inputs.is_empty() || !r.outputs.is_empty() {
                                        let link_text =
                                            |links: &[crate::companion_data::ResourceLink]| {
                                                links
                                                    .iter()
                                                    .map(|l| {
                                                        let mut text =
                                                            crate::identifiers::tech_label(
                                                                &l.name, &l.tech,
                                                            );
                                                        if let Some(q) =
                                                            l.quantity.filter(|q| *q != 1.0)
                                                        {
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
                                        let mut parts = Vec::new();
                                        if !r.inputs.is_empty() {
                                            parts.push(format!("Uses: {}", link_text(&r.inputs)));
                                        }
                                        if !r.outputs.is_empty() {
                                            parts
                                                .push(format!("Produces: {}", link_text(&r.outputs)));
                                        }
                                        ui.weak(parts.join(", "));
                                    }
                                    if let Some(trigger) = &r.trigger {
                                        ui.weak(format!("Trigger: {trigger}"));
                                    }
                                    ui.weak(if r.source.is_empty() {
                                        "Source: none recovered".to_owned()
                                    } else {
                                        format!("Source: {}", r.source.join(", "))
                                    });
                                    if !r.statistics.is_empty() {
                                        crate::ui_polish::collapsing_header(ui, "Details")
                                            .id_salt(("renewal", &r.tech, &r.category, &r.rule))
                                            .show(ui, |ui| {
                                                crate::ui_polish::stat_grid(
                                                    ui,
                                                    ("renewal-stats", &r.tech, &r.category, &r.rule),
                                                    |ui| {
                                                        for (key, value) in &r.statistics {
                                                            let name = match key.as_str() {
                                                                "growth_seconds" => {
                                                                    "Growth Time".into()
                                                                }
                                                                "maturity_seconds" => {
                                                                    "Time to Maturity".into()
                                                                }
                                                                "interval_seconds"
                                                                | "breeding_interval_seconds" => {
                                                                    "Interval".into()
                                                                }
                                                                "plant_tech" => "Plant Grown".into(),
                                                                "output_tech" => "Produces".into(),
                                                                "harvest_output_tech" => {
                                                                    "Harvest Output".into()
                                                                }
                                                                "egg_tech" => "Egg".into(),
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
                                                                "plant_health" => {
                                                                    "Plant Health".into()
                                                                }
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
                                                                "maximum_fruits" => {
                                                                    "Maximum Fruits".into()
                                                                }
                                                                "regrowth_enabled_by_default" => {
                                                                    "Regrowth by Default".into()
                                                                }
                                                                _ => pretty(key),
                                                            };
                                                            ui.weak(name);
                                                            ui.label(if key.ends_with("_seconds") {
                                                                crate::format::duration_optional(
                                                                    value.as_f64(),
                                                                )
                                                            } else {
                                                                match value {
                                                                    Value::Null => "Unknown".into(),
                                                                    Value::Bool(b) => {
                                                                        if *b { "Yes" } else { "No" }
                                                                            .into()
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
                                                                                if key
                                                                                    .ends_with("_tech")
                                                                                {
                                                                                    crate::identifiers::tech_label(
                                                                                        &pretty(s),
                                                                                        s,
                                                                                    )
                                                                                } else {
                                                                                    pretty(s)
                                                                                }
                                                                            }
                                                                            other => {
                                                                                other.to_string()
                                                                            }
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
                                }
                            });
                        });
                    }
                });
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
        ctx: &egui::Context,
        root: &Path,
        save: Option<&Value>,
        action: &mut Option<Action>,
    ) {
        // Reached only via a stale view selection after a game
        // switch; the sidebar hides this view without save support.
        if !crate::game_profile::capabilities().save_files {
            badge(ui, "Subnautica Only", GOLD());
            return;
        }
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
        self.load_floorplan_catalog(root);
        metrics(ui, &saved_base_metrics(base, &self.floorplan_catalog));
        // Validate counts/structure before hashing or drawing the
        // preview; an invalid saved base cannot be added either.
        let preview_error = crate::companion_model::validate_base_value(plan).err();
        let floorplan_key = match &preview_error {
            Some(error) => format!("invalid:{}:{error}", self.base_index),
            None => format!(
                "{}:{}:{}",
                self.base_index,
                label(base, "id"),
                floorplan_plan_key(plan)
            ),
        };
        if self.saved_floorplan_key != floorplan_key {
            self.saved_floorplan_key = floorplan_key;
            self.saved_floorplan = Default::default();
        }
        sharing::base_floorplan(
            ui,
            &self.floorplan_catalog,
            self.floorplan_version,
            plan,
            &mut self.saved_floorplan,
            "saved-bases-floorplan",
        );
        if let Some(warnings) = base["warnings"].as_array()
            && !warnings.is_empty()
        {
            crate::ui_polish::collapsing_header(ui, &format!("Warnings ({})", warnings.len()))
                .id_salt("saved-base-warnings")
                .show(ui, |ui| {
                    for warning in warnings {
                        if let Some(s) = warning.as_str() {
                            ui.colored_label(GOLD(), s);
                        }
                    }
                });
        }
        if preview_error.is_some() || rooms.is_none_or(|rooms| rooms == 0) {
            ui.add_enabled(false, egui::Button::new("Add to Plan"))
                .disabled_hover_text_once(if preview_error.is_none() && plan.is_object() {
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
                if ui.button("Add to Plan").clicked() {
                    *action = Some(Action::Base {
                        plan: plan.clone(),
                        replace: false,
                    });
                }
                if ui
                    .add(crate::ui_polish::danger_button("Replace Plan\u{2026}"))
                    .clicked()
                {
                    self.confirm_replace_base = true;
                }
                let export = ui.add_enabled(self.picker.is_none(), egui::Button::new("Export 3D"));
                if self.picker.is_some() {
                    export
                        .clone()
                        .disabled_hover_text_once("A file picker is already open.");
                }
                if export.clicked() {
                    let name = label(base, "name");
                    let name = if name.is_empty() {
                        "Saved Base".into()
                    } else {
                        name
                    };
                    self.begin_model_picker(ctx, name, plan.clone());
                }
            });
            if self.picker.is_some() {
                ui.spinner();
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
    }
}
fn saved_base_metrics(
    base: &Value,
    catalogue: &crate::base_planner_rules::PieceCatalog,
) -> [(&'static str, String); 4] {
    let plan = &base["plan"];
    let count = |key: &str| {
        plan[key]
            .as_array()
            .map(|items| items.len().to_string())
            .unwrap_or_else(|| "–".into())
    };
    let depth = if base["world_origin"].is_array() {
        plan["depth"]
            .as_f64()
            .filter(|depth| depth.is_finite())
            .map(|depth| format!("{depth:.0} m"))
            .unwrap_or_else(|| "–".into())
    } else {
        "–".into()
    };
    let free_standing = if !plan.is_object() {
        "–".into()
    } else if let Some(free) = plan["free_placements"].as_array() {
        free.len().to_string()
    } else if plan.get("free_placements").is_none() {
        "0".into()
    } else {
        "–".into()
    };
    // Interiors are catalogue-classified interior attachments and
    // free placements only: exterior free-standing pieces (solar
    // panels and the like) and hatches are not interiors, and
    // unknown tech is not assumed interior.
    let interiors = if !plan.is_object() {
        "–".into()
    } else {
        let attachments = plan["attachments"].as_array();
        let free = plan["free_placements"].as_array();
        if (plan.get("attachments").is_some() && attachments.is_none())
            || (plan.get("free_placements").is_some() && free.is_none())
        {
            "–".into()
        } else {
            let items: Vec<&Value> = attachments
                .into_iter()
                .flatten()
                .chain(free.into_iter().flatten())
                .collect();
            if catalogue.is_empty() && !items.is_empty() {
                "–".into()
            } else {
                items
                    .iter()
                    .filter(|item| {
                        item["tech"].as_str().is_some_and(|tech| {
                            crate::base_planner_rules::find_piece(catalogue, tech)
                                .is_some_and(|piece| piece.is_interior_floorplan_piece())
                        })
                    })
                    .count()
                    .to_string()
            }
        }
    };
    [
        ("Base Pieces", count("placements")),
        ("Interiors", interiors),
        ("Free-standing", free_standing),
        ("Depth", depth),
    ]
}
fn amount(value: Option<f64>, suffix: &str) -> String {
    value
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1}{suffix}"))
        .unwrap_or_else(|| "–".into())
}
#[cfg(test)]
#[path = "companion/tests.rs"]
mod tests;

fn read_json(root: &Path, name: &str) -> Option<Value> {
    std::fs::read(root.join(name))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

impl Dashboard {
    pub(crate) fn mcp_state(&mut self, args: &Value, root: &Path) -> Result<Value, String> {
        if let Some(view) = args["view"].as_str() {
            self.view = match view {
                "food" => View::Food,
                "garden" => View::Garden,
                "completion" => View::Completion,
                "sites" => View::Sites,
                "commands" => View::Commands,
                "timeline" if self.progression_enabled => View::Timeline,
                "timeline" => {
                    return Err("Progression is disabled in Settings → Unfinished".into());
                }
                "resources" => View::Resources,
                "save-bases" => View::SaveBases,
                "sharing" => View::Sharing,
                "blueprints" => View::Blueprints,
                "fuel" => View::Fuel,
                _ => return Err("Unknown companion view".into()),
            };
        }
        let guide: Value = crate::split_data::merge_field_guide(
            read_json(root, "food-rules.json").as_ref(),
            read_json(root, "garden-rules.json").as_ref(),
            read_json(root, "renewable-rules.json").as_ref(),
        )
        .0;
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
        // Garden uses the GUI formula and helpers exactly: the
        // imported harvest output, imported or planned first
        // harvest, one item per regrowth cycle, and a seed
        // reserve only where an imported link proves replanting.
        // A supplied hours value drives both projections for the
        // scenario; otherwise garden keeps its own GUI hours.
        let garden_hours = args["hours"].as_f64().unwrap_or(self.garden_hours);
        let typed_guide: crate::companion_data::Guide =
            serde_json::from_value(guide.clone()).unwrap_or_default();
        let food = typed_guide
            .foods
            .iter()
            .map(|f| {
                let packed = scenario.packed.get(&f.tech).copied().unwrap_or(0);
                let plants = scenario.crops.get(&f.tech).copied().unwrap_or(0);
                let uses = crate::companion_model::item_uses(f.charges);
                let packed_uses = packed.saturating_mul(uses.unwrap_or(1));
                let nutrient = |value: Option<f64>| {
                    crate::companion_model::meal_nutrition(
                        value,
                        f.decay_rate,
                        f.decomposes,
                        self.age * 60.,
                        scenario.hours * 3600.,
                        packed_uses,
                        typed_guide.survival.decay_floor,
                    )
                };
                let probe = crate::companion_data::garden_harvest(&typed_guide, f, "");
                let selected_output = scenario.outputs.get(&f.tech).cloned().unwrap_or_else(|| {
                    probe.imported_output.clone().unwrap_or_else(|| {
                        if f.food.is_some() {
                            f.tech.clone()
                        } else {
                            String::new()
                        }
                    })
                });
                let effective_output = probe
                    .imported_output
                    .clone()
                    .unwrap_or_else(|| selected_output.clone());
                let harvest =
                    crate::companion_data::garden_harvest(&typed_guide, f, &effective_output);
                let first_harvest = scenario
                    .harvests
                    .get(&f.tech)
                    .copied()
                    .unwrap_or_else(|| harvest.imported_yield.unwrap_or(1));
                let product = typed_guide
                    .foods
                    .iter()
                    .find(|o| o.tech == effective_output);
                let projection = crate::companion_model::garden_projection(
                    plants,
                    first_harvest,
                    f.growth_seconds,
                    f.fruit_interval,
                    garden_hours,
                    harvest.reserve_per_plant,
                    product.and_then(|o| o.food),
                    product.and_then(|o| o.water),
                );
                let mut incomplete_reasons: Vec<&str> = Vec::new();
                if plants > 0 {
                    if harvest
                        .imported_output
                        .as_deref()
                        .is_some_and(|imported| imported != selected_output)
                    {
                        incomplete_reasons.push("selected_output_differs_from_imported");
                    }
                    if harvest.imported_yield.is_none() {
                        incomplete_reasons.push("first_harvest_yield_assumed");
                    }
                    if projection.cycles.is_none() {
                        incomplete_reasons.push("growth_time_unknown");
                    }
                    if product.is_none() {
                        incomplete_reasons.push("harvest_output_unknown");
                    } else {
                        if projection.food.is_none() {
                            incomplete_reasons.push("harvest_food_value_unknown");
                        }
                        if projection.water.is_none() {
                            incomplete_reasons.push("harvest_water_value_unknown");
                        }
                    }
                    if !harvest.reserve_per_plant && projection.cycles.is_some_and(|n| n > 0) {
                        incomplete_reasons.push("seed_reserve_not_subtracted_no_imported_link");
                    }
                }
                json!({
                    "tech": f.tech,
                    "name": f.name,
                    "harvests_per_plant": projection.cycles,
                    "plants": plants,
                    "harvest_count": f.harvest_count,
                    "fruit_capacity": f.fruit_capacity,
                    "imported_harvest_output_tech": harvest.imported_output,
                    "selected_output_tech": selected_output,
                    "effective_output_tech": effective_output,
                    "imported_first_harvest_yield": harvest.imported_yield,
                    "first_harvest_items_per_plant": first_harvest,
                    "reserve_per_plant": harvest.reserve_per_plant,
                    "projected_gross_harvest_items": projection.gross_items,
                    "projected_reserved_items": projection.reserved_items,
                    "projected_harvest_items": projection.net_items,
                    "projected_harvest_food": projection.food,
                    "projected_harvest_water": projection.water,
                    "garden_incomplete": !incomplete_reasons.is_empty(),
                    "garden_incomplete_reasons": incomplete_reasons,
                    "packed": packed,
                    "projected_packed_food": nutrient(f.food),
                    "projected_packed_water": nutrient(f.water),
                    "food_per_item": f.food,
                    "water_per_item": f.water,
                    "charges": f.charges,
                    "max_charges": f.max_charges,
                    "uses_per_item": uses,
                    "health_per_item": f.health_value,
                    "cold_per_item": f.cold_meter_value,
                    "projected_packed_health": f.health_value.map(|v| v * packed_uses as f64),
                    "projected_packed_cold": f.cold_meter_value.map(|v| v * packed_uses as f64),
                    "growth_seconds": f.growth_seconds,
                    "fruit_interval": f.fruit_interval
                })
            })
            .collect::<Vec<_>>();
        Ok(
            json!({"game":crate::game_profile::active().id(),"view":self.view.title(),"sites":self.sites,"site_radius":self.site_radius,"wanted_materials":self.wanted_materials,"wanted_only":self.wanted_only,"site_comparison":self.comparison,"site_comparison_running":self.site_receiver.is_some(),"site_comparison_error":self.site_error,"current_farm":self.farm,"scenario":scenario,"food_projection_hours":scenario.hours,"garden_projection_hours":garden_hours,"food_age_minutes":self.age,"starting_food":self.starting_food,"starting_water":self.starting_water,"foods":food,"survival_rules":guide["survival"],"renewable_rules":guide["resources"],"coverage":guide["coverage"],"limitations":"Same garden and meal helpers as the GUI, including imported harvest output, seed reserve where an imported link proves replanting, and per-axis unknown values. Projections do not count wild populations. Missing rates stay unknown."}),
        )
    }
}
