//! Global search: one centred overlay over every tab, with
//! Game Content and Atlas Actions in two stacked panels.
//!
//! The index is built lazily on first open and rebuilt when the
//! game, imported data or loaded save changes. Entries are game
//! content (Map objects, Inspect data, Crafting, Base Planning,
//! Tools, Encyclopedia, Events, saved bases/vehicles/signals/
//! player) and Atlas actions (hand-registered toggles, buttons
//! and sliders in `actions`). Activation performs the entry's
//! default click action on its own screen; it never moves the
//! map camera. Desktop only: Cmd/Ctrl+K and the tab-bar button.

use crate::app::{AppScreen, DistributionApp};
use eframe::egui;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Section {
    #[default]
    Content,
    Actions,
}

impl Section {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Content => "Game Content",
            Self::Actions => "Atlas Actions",
        }
    }
    fn index(self) -> usize {
        match self {
            Self::Content => 0,
            Self::Actions => 1,
        }
    }
    fn other(self) -> Self {
        match self {
            Self::Content => Self::Actions,
            Self::Actions => Self::Content,
        }
    }
}

/// Where activating an entry goes. Content targets carry the
/// imported identity (entity index, tech, entry id), never a
/// display name, so a rename in the data cannot break the jump.
#[derive(Clone, Debug)]
pub(crate) enum Target {
    /// Show these entity types on the map and inspect the first.
    MapObject {
        ids: Vec<usize>,
        name: String,
    },
    /// Show one entity's data in Inspect.
    InspectEntity {
        entity: usize,
    },
    InspectSite {
        index: usize,
    },
    InspectPin {
        index: usize,
    },
    InspectBiome {
        index: usize,
    },
    InspectSaveStructure {
        index: usize,
    },
    InspectSaveSignal {
        index: usize,
    },
    InspectSaveObject {
        index: usize,
    },
    Crafting {
        id: String,
    },
    BasePiece {
        key: String,
    },
    Tool {
        view: crate::companion::View,
        selected: String,
        search: String,
    },
    Blueprint {
        tech: String,
    },
    Fuel {
        kind: String,
        tech: String,
    },
    Encyclopedia {
        id: String,
    },
    Event {
        id: String,
    },
    Completion {
        group: String,
        title: String,
    },
    SavedBase {
        index: usize,
    },
    Action(crate::global_search_actions::ActionTarget),
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub(crate) title: String,
    pub(crate) breadcrumb: String,
    pub(crate) section: Section,
    pub(crate) badge: Option<&'static str>,
    /// Legacy/unused content: indexed only where its own screen
    /// has a toggle that can reveal it, and labelled as such.
    pub(crate) legacy: bool,
    pub(crate) title_lower: String,
    pub(crate) haystack: String,
    pub(crate) target: Target,
}

impl Entry {
    pub(crate) fn new(
        title: String,
        breadcrumb: String,
        section: Section,
        badge: Option<&'static str>,
        legacy: bool,
        extra: &str,
        target: Target,
    ) -> Self {
        let title_lower = title.to_lowercase();
        let haystack = format!(
            "{}\n{}\n{}",
            title_lower,
            breadcrumb.to_lowercase(),
            extra.to_lowercase()
        );
        Self {
            title,
            breadcrumb,
            section,
            badge,
            legacy,
            title_lower,
            haystack,
            target,
        }
    }
}

/// Identity of everything the index was built from. Any change
/// rebuilds on next open (or immediately while open, when async
/// reference data lands).
#[derive(Clone, PartialEq)]
struct BuiltKey {
    game: crate::game_profile::Game,
    data_dir: std::path::PathBuf,
    save_ptr: usize,
    atlas_types: usize,
    atlas_objects: usize,
    atlas_groups: usize,
    atlas_sites: usize,
    atlas_pins: usize,
    atlas_layer: usize,
    knowledge: (usize, usize, usize, usize, u64),
    planning: (usize, usize, u64),
    slots: Vec<String>,
}

/// Destination icon for one result, derived from its
/// breadcrumb destination. Imported icons resolve through the
/// crafting-icons import; a missing import leaves the same-size
/// slot empty rather than borrowing a related icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DestIcon {
    Map,
    Crafting,
    BasePlanning,
    Food,
    Garden,
    BaseLocations,
    Blueprints,
    PowerGeneration,
    Completion,
    Renewables,
    Commands,
    SavedBases,
    BaseSharing,
    Encyclopedia,
    Events,
    ImportData,
    Saves,
    Settings,
    None,
}

fn destination_icon(entry: &Entry) -> DestIcon {
    let mut parts = entry.breadcrumb.split(" -> ");
    match parts.next().unwrap_or_default() {
        "Map" | "3D Map" => DestIcon::Map,
        "Crafting" => DestIcon::Crafting,
        "Base Planning" => DestIcon::BasePlanning,
        "Encyclopedia" => DestIcon::Encyclopedia,
        "Events" => DestIcon::Events,
        "Import Data" => DestIcon::ImportData,
        "Saves" => DestIcon::Saves,
        "Settings" => DestIcon::Settings,
        "Tools" => match parts.next().unwrap_or_default() {
            "Food" => DestIcon::Food,
            "Garden" => DestIcon::Garden,
            "Base Locations" => DestIcon::BaseLocations,
            "Blueprints" => DestIcon::Blueprints,
            "Power Generation" => DestIcon::PowerGeneration,
            "Completion" => DestIcon::Completion,
            "Renewables" => DestIcon::Renewables,
            "Commands" => DestIcon::Commands,
            "Saved Bases" => DestIcon::SavedBases,
            "Base Sharing" => DestIcon::BaseSharing,
            // Progression is the event timeline, so it shares
            // the Events destination icon.
            "Progression" => DestIcon::Events,
            _ => DestIcon::None,
        },
        _ => DestIcon::None,
    }
}

/// Imported icon path for one destination, when the
/// crafting-icons import provided it. Exemplar items resolve
/// by exact imported display name first, then TechType.
fn destination_icon_path(dest: DestIcon, planning: &crate::planning::Data) -> Option<String> {
    let path = match dest {
        DestIcon::Crafting => planning.exemplar_icon("Fabricator", &["Fabricator"]),
        DestIcon::BasePlanning => planning.exemplar_icon("Habitat Builder", &["Builder"]),
        DestIcon::Garden => planning.exemplar_icon("Exterior growbed", &["FarmingTray"]),
        DestIcon::BaseLocations => planning.exemplar_icon("Multipurpose room", &["BaseRoom"]),
        DestIcon::PowerGeneration => {
            planning.exemplar_icon("Nuclear reactor", &["BaseNuclearReactor"])
        }
        DestIcon::Renewables => {
            planning.exemplar_icon("Bulbo tree", &["BulboTree", "BulboTreeSeed"])
        }
        DestIcon::Food => planning.exemplar_icon("Nutrient block", &["NutrientBlock"]),
        DestIcon::Blueprints => planning.ui_icon("blueprints"),
        DestIcon::Encyclopedia => planning.ui_icon("databank"),
        DestIcon::Events => planning.ui_icon("voice-log"),
        _ => None,
    };
    path.map(str::to_owned)
}

const IMPORTED_DESTINATIONS: [DestIcon; 10] = [
    DestIcon::Crafting,
    DestIcon::BasePlanning,
    DestIcon::Food,
    DestIcon::Garden,
    DestIcon::BaseLocations,
    DestIcon::Blueprints,
    DestIcon::PowerGeneration,
    DestIcon::Renewables,
    DestIcon::Encyclopedia,
    DestIcon::Events,
];

/// Measured row heights for one section's ranked results at
/// one width, so each panel's virtualised list only lays out
/// the visible slice however many results match.
struct RowsCache {
    key: (String, u64, u32, u32),
    heights: std::sync::Arc<Vec<f32>>,
}

/// Ranked results split by panel: Game Content, Atlas Actions.
type SplitResults = std::sync::Arc<(Vec<Entry>, Vec<Entry>)>;

#[derive(Default)]
pub(crate) struct GlobalSearch {
    pub(crate) open: bool,
    query: String,
    /// Panel keyboard focus. The query field keeps typing
    /// focus throughout, so typing filters both panels while
    /// Tab, arrows and Enter act on the focused panel.
    focused: Section,
    selected: [usize; 2],
    entries: Vec<Entry>,
    built: Option<BuiltKey>,
    /// Bumped on every index rebuild; part of the results cache
    /// key so a rebuilt index never serves stale rankings.
    generation: u64,
    /// Ranked results per section for one query and
    /// generation, reused across frames instead of re-ranking
    /// the full catalogue (and cloning every match) on each
    /// repaint.
    results_cache: Option<(String, u64, SplitResults)>,
    rows_cache: [Option<RowsCache>; 2],
    focus_pending: bool,
    scroll_pending: [bool; 2],
    icons: crate::icon_cache::Cache,
    icon_root: std::path::PathBuf,
    icon_revision: u64,
    icon_paths: std::collections::BTreeMap<DestIcon, Option<String>>,
    /// Theme-masked embedded icons: Map biome key, Commands
    /// terminal, Settings gear. Alpha only, tinted at draw
    /// time.
    masked_icons: Option<[egui::TextureHandle; 3]>,
}

impl GlobalSearch {
    pub(crate) fn invalidate(&mut self) {
        self.built = None;
    }

    /// Escape closes the overlay before any tab sees it. The
    /// overlay draws after the tab screens, so without this
    /// first claim a tab shortcut (planner deselect, map panel
    /// close, a focused search field) consumes Escape and the
    /// overlay stays open. Called at the top of the frame;
    /// consuming the key here means nothing else this frame
    /// can also act on it.
    pub(crate) fn close_on_escape(&mut self, ctx: &egui::Context) -> bool {
        if self.open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
            true
        } else {
            false
        }
    }

    pub(crate) fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open = true;
            self.query.clear();
            self.focused = Section::Content;
            self.selected = [0, 0];
            self.focus_pending = true;
            self.scroll_pending = [true, true];
        }
    }

    fn ensure_index(&mut self, app: &mut DistributionApp, ctx: &egui::Context) {
        let root = crate::storage::data_dir();
        let knowledge = app.companion.knowledge(&root, ctx);
        let planning = crate::planning::load(&root, ctx);
        let slots = if crate::game_profile::capabilities().save_files {
            app.saves
                .search_slots()
                .into_iter()
                .map(|(name, folder, _)| format!("{name}\n{folder}"))
                .collect()
        } else {
            Vec::new()
        };
        let key = BuiltKey {
            game: crate::game_profile::active(),
            data_dir: root.clone(),
            save_ptr: app
                .saves
                .snapshot_for_active()
                .map(|save| std::sync::Arc::as_ptr(&save) as usize)
                .unwrap_or(0),
            atlas_types: app.atlas.as_ref().map_or(0, |a| a.meta.types.len()),
            atlas_objects: app.atlas.as_ref().map_or(0, |a| a.objects.len()),
            atlas_groups: app.atlas.as_ref().map_or(0, |a| a.groups.len()),
            atlas_sites: app.atlas.as_ref().map_or(0, |a| a.overlays.sites.len()),
            atlas_pins: app.atlas.as_ref().map_or(0, |a| a.pins.len()),
            atlas_layer: app.atlas.as_ref().map_or(0, |a| a.layer.index()),
            knowledge: (
                knowledge.guide.foods.len(),
                knowledge.guide.resources.len(),
                knowledge.entries.len(),
                knowledge.events.len(),
                knowledge.events_revision,
            ),
            planning: (
                planning.all_blueprints.len(),
                planning.fuels.values().map(|f| f.len()).sum(),
                planning.icons_revision,
            ),
            slots,
        };
        if self.built.as_ref() == Some(&key) {
            return;
        }
        self.entries = build_index(app, ctx, &root, &knowledge, &planning);
        self.icon_root = root;
        self.icon_revision = planning.icons_revision;
        self.icon_paths = IMPORTED_DESTINATIONS
            .into_iter()
            .map(|dest| (dest, destination_icon_path(dest, &planning)))
            .collect();
        self.built = Some(key);
        self.generation = self.generation.wrapping_add(1);
    }

    fn masked_icons(&mut self, ctx: &egui::Context) -> [egui::TextureHandle; 3] {
        if self.masked_icons.is_none() {
            let load = |name: &str, bytes: &[u8]| {
                let decoded = image::load_from_memory(bytes)
                    .map(|image| image.to_rgba8())
                    .unwrap_or_default();
                let (width, height) = decoded.dimensions();
                let mut pixels = decoded.into_raw();
                // Colour-mask: keep alpha, force white so the
                // draw-time tint is exactly the theme colour,
                // as the map biome-legend button does.
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel[0] = 255;
                    pixel[1] = 255;
                    pixel[2] = 255;
                }
                ctx.load_texture(
                    name,
                    egui::ColorImage::from_rgba_unmultiplied(
                        [width.max(1) as usize, height.max(1) as usize],
                        &pixels,
                    ),
                    egui::TextureOptions::LINEAR,
                )
            };
            self.masked_icons = Some([
                load(
                    "global-search-biome-key",
                    include_bytes!("../assets/biome-legend.png"),
                ),
                load(
                    "global-search-terminal",
                    include_bytes!("../assets/terminal.png"),
                ),
                load(
                    "global-search-settings-gear",
                    include_bytes!("../assets/settings-gear.png"),
                ),
            ]);
        }
        self.masked_icons.clone().unwrap()
    }

    /// Draw the overlay when open. Returns nothing; activation
    /// mutates the app directly.
    pub(crate) fn ui(&mut self, app: &mut DistributionApp, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        self.ensure_index(app, ctx);
        let parsed = crate::global_search_query::parse(&self.query);
        // Every match, uncapped, ranked once per query/index
        // generation and cached across frames, split by section
        // with rank order kept inside each panel.
        let results_key = (self.query.clone(), self.generation);
        let results = match &self.results_cache {
            Some((query, generation, cached))
                if *query == results_key.0 && *generation == results_key.1 =>
            {
                cached.clone()
            }
            _ => {
                let ranked = rank(&self.entries, &parsed);
                let mut content = Vec::new();
                let mut actions = Vec::new();
                for entry in ranked {
                    match entry.section {
                        Section::Content => content.push(entry),
                        Section::Actions => actions.push(entry),
                    }
                }
                if let Some(coords) = parsed.coords {
                    actions.insert(
                        0,
                        Entry::new(
                            format!("Go to {}, {}", coords[0], coords[1]),
                            breadcrumb(&["Map", "Go To"]),
                            Section::Actions,
                            None,
                            false,
                            "coordinates",
                            Target::Action(crate::global_search_actions::ActionTarget::Button(
                                crate::global_search_actions::ButtonId::GoToCoords(coords),
                            )),
                        ),
                    );
                }
                let ranked = std::sync::Arc::new((content, actions));
                self.results_cache = Some((results_key.0.clone(), results_key.1, ranked.clone()));
                ranked
            }
        };
        for (index, list) in [&results.0, &results.1].into_iter().enumerate() {
            self.selected[index] = self.selected[index].min(list.len().saturating_sub(1));
        }
        // Keyboard first, before the text field can consume it.
        // Tab switches panel focus; arrows and Enter act on the
        // focused panel; typing still reaches the query field.
        let mut activate = None;
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Tab))
            || ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Tab))
        {
            self.focused = self.focused.other();
            self.scroll_pending[self.focused.index()] = true;
        }
        let focused = self.focused;
        let focused_len = match focused {
            Section::Content => results.0.len(),
            Section::Actions => results.1.len(),
        };
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
            let selected = &mut self.selected[focused.index()];
            *selected = (*selected + 1).min(focused_len.saturating_sub(1));
            self.scroll_pending[focused.index()] = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
            let selected = &mut self.selected[focused.index()];
            *selected = selected.saturating_sub(1);
            self.scroll_pending[focused.index()] = true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)) {
            let list = match focused {
                Section::Content => &results.0,
                Section::Actions => &results.1,
            };
            if let Some(entry) = list.get(self.selected[focused.index()]) {
                activate = Some(entry.clone());
            }
        }
        // Destination icon textures, resolved once per frame
        // for the ten imported destinations; the cache decodes
        // off-thread and repaints when each lands.
        let masked = self.masked_icons(ctx);
        let mut textures: std::collections::BTreeMap<DestIcon, egui::TextureHandle> =
            std::collections::BTreeMap::new();
        for (dest, path) in self.icon_paths.clone() {
            if let Some(path) = path
                && let Some(texture) =
                    self.icons
                        .get(ctx, &self.icon_root, &path, self.icon_revision)
            {
                textures.insert(dest, texture);
            }
        }
        let screen = ctx.content_rect();
        let width = (screen.width() * 0.9).min(760.0);
        let height = (screen.height() * 0.85).min(600.0);
        let mut clicked: Option<(Section, Entry)> = None;
        crate::ui_polish::dialog_window(
            ctx,
            "Search",
            None,
            crate::ui_polish::DialogOptions::default()
                .anchor_center()
                .hide_title_bar()
                .fixed_size([width, height]),
            |ui| {
                ui.set_width(width - 16.0);
                let query_before = self.query.clone();
                let field =
                    crate::ui_polish::search_field_clear_only(ui, &mut self.query, "Search");
                if self.focus_pending {
                    field.request_focus();
                    self.focus_pending = false;
                }
                if field.changed() || self.query != query_before {
                    self.selected = [0, 0];
                    self.scroll_pending = [true, true];
                }
                ui.add_space(crate::ui_polish::SPACE_SM);
                // Both panels always show, each half the
                // remaining height: Game Content on top, Atlas
                // Actions below.
                let gap = crate::ui_polish::SPACE_SM;
                let panel_height = ((ui.available_height() - gap) / 2.0).max(0.0);
                for section in [Section::Content, Section::Actions] {
                    if section == Section::Actions {
                        ui.add_space(gap);
                    }
                    let list = match section {
                        Section::Content => &results.0,
                        Section::Actions => &results.1,
                    };
                    let panel_focused = self.focused == section;
                    crate::ui_polish::exact_height_row(
                        ui,
                        ("global-search-panel", section.label()),
                        panel_height,
                        |ui| {
                            let frame = egui::Frame::new()
                                .fill(crate::ui_polish::WINDOW_FILL())
                                .stroke(egui::Stroke::new(
                                    if panel_focused { 1.5_f32 } else { 1.0_f32 },
                                    if panel_focused {
                                        crate::ui_polish::ACCENT()
                                    } else {
                                        crate::ui_polish::CARD_STROKE()
                                    },
                                ))
                                .inner_margin(egui::Margin::same(6))
                                .corner_radius(6.0);
                            frame.show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.set_min_height((panel_height - 14.0).max(0.0));
                                let header = ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(section.label())
                                            .strong()
                                            .color(if panel_focused {
                                                crate::ui_polish::ACCENT()
                                            } else {
                                                crate::ui_polish::TEXT()
                                            }),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!("({})", list.len()))
                                            .small()
                                            .color(crate::ui_polish::MUTED()),
                                    );
                                });
                                if header
                                    .response
                                    .interact(egui::Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    self.focused = section;
                                }
                                if list.is_empty() {
                                    ui.weak("No matching results.");
                                    return;
                                }
                                // Flatten to measured heights once
                                // per result set and width, then
                                // render only the visible slice:
                                // the full match list is uncapped
                                // and stays scrollable.
                                let list_width = ui.available_width();
                                let rows_key = (
                                    results_key.0.clone(),
                                    results_key.1,
                                    list_width.to_bits(),
                                    egui::TextStyle::Body.resolve(ui.style()).size.to_bits(),
                                );
                                if self.rows_cache[section.index()]
                                    .as_ref()
                                    .map(|cache| &cache.key)
                                    != Some(&rows_key)
                                {
                                    self.rows_cache[section.index()] = Some(measure_rows(
                                        ui,
                                        app,
                                        ctx,
                                        list,
                                        list_width,
                                        rows_key,
                                    ));
                                }
                                let heights = self.rows_cache[section.index()]
                                    .as_ref()
                                    .unwrap()
                                    .heights
                                    .clone();
                                let selected = self.selected[section.index()];
                                // Keyboard navigation centres the
                                // selected row, which may sit
                                // outside the rendered slice.
                                let scroll_offset =
                                    if self.scroll_pending[section.index()] {
                                        self.scroll_pending[section.index()] = false;
                                        let spacing_y = ui.spacing().item_spacing.y;
                                        let top: f32 = heights[..selected.min(heights.len())]
                                            .iter()
                                            .sum::<f32>()
                                            + spacing_y * selected as f32;
                                        Some((top - ui.available_height() / 2.0).max(0.0))
                                    } else {
                                        None
                                    };
                                crate::ui_polish::bounded_variable_virtual_list_scroll_offset(
                                    ui,
                                    ("global-search-results", section.label()),
                                    &heights,
                                    scroll_offset,
                                    |ui, range| {
                                        for index in range {
                                            let height = heights[index];
                                            crate::ui_polish::exact_height_row(
                                                ui,
                                                ("global-search-row", section.label(), index),
                                                height,
                                                |ui| {
                                                    let entry = &list[index];
                                                    let is_selected = index == selected;
                                                    let frame = if is_selected && panel_focused {
                                                        egui::Frame::new()
                                                            .fill(ui.visuals().selection.bg_fill)
                                                            .stroke(egui::Stroke::new(
                                                                1.0_f32,
                                                                crate::ui_polish::ACCENT(),
                                                            ))
                                                            .inner_margin(egui::Margin::same(6))
                                                            .corner_radius(4.0)
                                                    } else if is_selected {
                                                        egui::Frame::new()
                                                            .fill(
                                                                crate::ui_polish::WIDGET_FILL(),
                                                            )
                                                            .inner_margin(egui::Margin::same(6))
                                                            .corner_radius(4.0)
                                                    } else {
                                                        egui::Frame::new()
                                                            .inner_margin(egui::Margin::same(6))
                                                            .corner_radius(4.0)
                                                    };
                                                    let response = frame
                                                        .show(ui, |ui| {
                                                            ui.set_min_width(ui.available_width());
                                                            ui.horizontal_top(|ui| {
                                                                let (slot, _) = ui
                                                                    .allocate_exact_size(
                                                                        egui::Vec2::splat(
                                                                            crate::ui_polish::ICON_SLOT,
                                                                        ),
                                                                        egui::Sense::hover(),
                                                                    );
                                                                paint_destination_icon(
                                                                    ui,
                                                                    slot,
                                                                    destination_icon(entry),
                                                                    &textures,
                                                                    &masked,
                                                                );
                                                                ui.vertical(|ui| {
                                                                    ui.horizontal_wrapped(|ui| {
                                                                        ui.label(
                                                                            egui::RichText::new(
                                                                                &entry.title,
                                                                            )
                                                                            .strong(),
                                                                        );
                                                                        if let Some(badge) =
                                                                            entry.badge
                                                                        {
                                                                            crate::ui_polish::badge(
                                                                                ui,
                                                                                badge,
                                                                                crate::ui_polish::MUTED(),
                                                                            );
                                                                        }
                                                                        if entry.legacy {
                                                                            crate::ui_polish::classification_badge(
                                                                                ui, "Legacy",
                                                                            );
                                                                        }
                                                                        if let Some(state) =
                                                                            crate::global_search_actions::state_label(
                                                                                app, ctx, entry,
                                                                            )
                                                                        {
                                                                            crate::ui_polish::badge(
                                                                                ui,
                                                                                &state,
                                                                                crate::ui_polish::ACCENT(),
                                                                            );
                                                                        }
                                                                    });
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            &entry.breadcrumb,
                                                                        )
                                                                        .small()
                                                                        .color(
                                                                            crate::ui_polish::MUTED(),
                                                                        ),
                                                                    );
                                                                });
                                                            });
                                                        })
                                                        .response;
                                                    if response
                                                        .interact(egui::Sense::click())
                                                        .on_hover_cursor(
                                                            egui::CursorIcon::PointingHand,
                                                        )
                                                        .clicked()
                                                    {
                                                        clicked = Some((section, entry.clone()));
                                                    }
                                                },
                                            );
                                        }
                                    },
                                );
                            });
                        },
                    );
                }
            },
        );
        if let Some((section, entry)) = clicked {
            self.focused = section;
            activate = Some(entry);
        }
        if let Some(entry) = activate {
            self.activate(app, ctx, &entry, &parsed);
        }
    }

    fn activate(
        &mut self,
        app: &mut DistributionApp,
        ctx: &egui::Context,
        entry: &Entry,
        parsed: &crate::global_search_query::ParsedQuery,
    ) {
        // Toggles and sliders flip in place; everything else
        // closes the overlay and goes to its screen.
        let stay_open = crate::global_search_actions::stay_open(entry, parsed);
        if !stay_open {
            self.open = false;
        }
        crate::global_search_actions::activate(app, ctx, entry, parsed);
        if stay_open {
            // Titles and live state flip with the toggle; rebuild
            // on the next frame with the query kept.
            self.built = None;
        }
    }
}

/// Paint one destination icon in its fixed slot. A missing
/// imported icon leaves the slot empty at the same size, so
/// row text never shifts between panels or results.
fn paint_destination_icon(
    ui: &egui::Ui,
    slot: egui::Rect,
    dest: DestIcon,
    textures: &std::collections::BTreeMap<DestIcon, egui::TextureHandle>,
    masked: &[egui::TextureHandle; 3],
) {
    let colour = crate::ui_polish::TEXT();
    let inner = slot.shrink(4.0);
    match dest {
        DestIcon::Map => {
            ui.painter().image(
                masked[0].id(),
                crate::ui_polish::aspect_fit_rect(masked[0].size_vec2(), inner),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                colour,
            );
        }
        DestIcon::Commands => {
            ui.painter().image(
                masked[1].id(),
                crate::ui_polish::aspect_fit_rect(masked[1].size_vec2(), inner),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                colour,
            );
        }
        DestIcon::Completion => {
            ui.painter().text(
                slot.center(),
                egui::Align2::CENTER_CENTER,
                "%",
                egui::TextStyle::Heading.resolve(ui.style()),
                colour,
            );
        }
        DestIcon::SavedBases | DestIcon::Saves => {
            crate::ui_polish::paint_base_icon(ui, inner, crate::ui_polish::BaseIcon::Save, colour);
        }
        DestIcon::BaseSharing => {
            crate::ui_polish::paint_base_icon(ui, inner, crate::ui_polish::BaseIcon::Share, colour);
        }
        DestIcon::ImportData => {
            // Folder: tab over a body outline.
            let stroke = egui::Stroke::new(1.4_f32, colour);
            let body = egui::Rect::from_min_max(
                egui::pos2(inner.left(), inner.top() + inner.height() * 0.28),
                inner.max,
            );
            ui.painter()
                .rect_stroke(body, 2.0, stroke, egui::StrokeKind::Inside);
            ui.painter().line_segment(
                [
                    egui::pos2(inner.left(), body.top()),
                    egui::pos2(inner.left(), inner.top() + inner.height() * 0.12),
                ],
                stroke,
            );
            ui.painter().line_segment(
                [
                    egui::pos2(inner.left(), inner.top() + inner.height() * 0.12),
                    egui::pos2(
                        inner.left() + inner.width() * 0.42,
                        inner.top() + inner.height() * 0.12,
                    ),
                ],
                stroke,
            );
            ui.painter().line_segment(
                [
                    egui::pos2(
                        inner.left() + inner.width() * 0.42,
                        inner.top() + inner.height() * 0.12,
                    ),
                    egui::pos2(inner.left() + inner.width() * 0.55, body.top()),
                ],
                stroke,
            );
        }
        DestIcon::Settings => {
            // Supplied gear artwork, theme-masked like the Map
            // and Commands icons.
            ui.painter().image(
                masked[2].id(),
                crate::ui_polish::aspect_fit_rect(masked[2].size_vec2(), inner),
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                colour,
            );
        }
        DestIcon::None => {}
        imported => {
            if let Some(texture) = textures.get(&imported) {
                crate::ui_polish::paint_icon_aspect(ui, texture, inner);
            }
        }
    }
}

/// Measure each row's height at the list width, mirroring the
/// rendered frame: 6pt margins, the fixed icon slot at the
/// left, strong title with any badges wrapping beside or
/// below it, small breadcrumb underneath.
fn measure_rows(
    ui: &egui::Ui,
    app: &mut DistributionApp,
    ctx: &egui::Context,
    results: &[Entry],
    list_width: f32,
    key: (String, u64, u32, u32),
) -> RowsCache {
    let content_width = (list_width - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
    let spacing = ui.spacing().item_spacing;
    let inner_width = (content_width - 12.0 - crate::ui_polish::ICON_SLOT - spacing.x).max(24.0);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    let painter = ui.painter();
    let badge_height = painter
        .layout_no_wrap("Legacy".into(), small.clone(), egui::Color32::WHITE)
        .size()
        .y
        + 6.0;
    let mut heights = Vec::with_capacity(results.len());
    for entry in results {
        let title = painter.layout(
            entry.title.clone(),
            body.clone(),
            egui::Color32::WHITE,
            inner_width,
        );
        let mut badges: Vec<String> = Vec::new();
        if let Some(badge) = entry.badge {
            badges.push(badge.to_owned());
        }
        if entry.legacy {
            badges.push("Legacy".into());
        }
        if let Some(state) = crate::global_search_actions::state_label(app, ctx, entry) {
            badges.push(state);
        }
        let badge_width: f32 = badges
            .iter()
            .map(|badge| {
                painter
                    .layout_no_wrap(badge.clone(), small.clone(), egui::Color32::WHITE)
                    .size()
                    .x
                    + crate::ui_polish::BADGE_HORIZONTAL_PADDING
                    + spacing.x
            })
            .sum();
        // Badges sit beside the title when they fit on its last
        // line, otherwise they wrap to a line of their own.
        let title_last_line = title
            .rows
            .last()
            .map_or(title.size().x, |row| row.rect().width());
        let title_height = if badges.is_empty() {
            title.size().y
        } else if title_last_line + badge_width <= inner_width {
            title.size().y.max(badge_height)
        } else {
            title.size().y + spacing.y + badge_height
        };
        let breadcrumb_height = painter
            .layout(
                entry.breadcrumb.clone(),
                small.clone(),
                egui::Color32::WHITE,
                inner_width,
            )
            .size()
            .y;
        let text_height = title_height + spacing.y + breadcrumb_height;
        heights.push(12.0 + text_height.max(crate::ui_polish::ICON_SLOT) + 2.0);
    }
    RowsCache {
        key,
        heights: std::sync::Arc::new(heights),
    }
}

/// Fuzzy score for one entry, or `None` when it does not match.
/// Every query token must match the title, breadcrumb or
/// haystack (substring, or subsequence for short tokens).
pub(crate) fn score(entry: &Entry, query: &str) -> Option<i64> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let mut total = 0i64;
    for token in query.split_whitespace() {
        total += token_score(entry, token)?;
    }
    if entry.title_lower == query {
        total += 1000;
    } else if entry.title_lower.starts_with(&query) {
        total += 500;
    }
    Some(total)
}

fn token_score(entry: &Entry, token: &str) -> Option<i64> {
    if entry.title_lower == token {
        Some(600)
    } else if entry.title_lower.starts_with(token) {
        Some(450)
    } else if entry
        .title_lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(token))
    {
        Some(380)
    } else if entry.title_lower.contains(token) {
        Some(320)
    } else if entry.breadcrumb.to_lowercase().contains(token) {
        Some(180)
    } else if entry.haystack.contains(token) {
        Some(120)
    } else if is_subsequence(token, &entry.title_lower) {
        Some(80)
    } else if is_subsequence(token, &entry.haystack) {
        Some(30)
    } else {
        None
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle
        .chars()
        .all(|wanted| chars.by_ref().any(|c| c == wanted))
}

/// Every ranked result for a parsed query, uncapped; the
/// overlay virtualises rendering over the full list.
pub(crate) fn rank(
    entries: &[Entry],
    parsed: &crate::global_search_query::ParsedQuery,
) -> Vec<Entry> {
    crate::global_search_query::rank(entries, parsed)
}

fn breadcrumb(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn site_kind_label(kind: &str) -> &str {
    match kind {
        "PDA" => "PDAs",
        "DataBox" => "Data Boxes",
        "AlienArch" => "Precursor Arches",
        "BrinePool" => "Brine Pools",
        "ThermalVent" => "Thermal Vents",
        "Geyser" => "Geysers",
        other => other,
    }
}

fn build_index(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    root: &std::path::Path,
    knowledge: &crate::companion_data::Knowledge,
    planning: &crate::planning::Data,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    let save_loaded = app.saves.snapshot_for_active().is_some();

    // Map objects, Inspect data, sites, pins, biomes, save data.
    if let Some(atlas) = &app.atlas {
        for (kind, name, ids, _, _) in &atlas.groups {
            let extra = ids
                .iter()
                .filter_map(|id| atlas.meta.types.get(*id))
                .map(|entity| format!("{} {} {}", entity.name, entity.tech, entity.id))
                .collect::<Vec<_>>()
                .join("\n");
            entries.push(Entry::new(
                name.clone(),
                breadcrumb(&["Map", "Objects", kind.label(), name]),
                Section::Content,
                None,
                false,
                &extra,
                Target::MapObject {
                    ids: ids.clone(),
                    name: name.clone(),
                },
            ));
            if let Some(entity) = ids.first() {
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Map", "Inspect", kind.label(), name]),
                    Section::Content,
                    None,
                    false,
                    &extra,
                    Target::InspectEntity { entity: *entity },
                ));
            }
        }
        for (index, site) in atlas.overlays.sites.iter().enumerate() {
            let name = atlas.site_name(site);
            entries.push(Entry::new(
                name.clone(),
                breadcrumb(&[
                    "Map",
                    "Inspect",
                    "Site/Pin",
                    site_kind_label(&site.kind),
                    &name,
                ]),
                Section::Content,
                None,
                false,
                &format!("{} {}", site.id, site.prefab),
                Target::InspectSite { index },
            ));
        }
        for (index, pin) in atlas.pins.iter().enumerate() {
            entries.push(Entry::new(
                pin.name.clone(),
                breadcrumb(&["Map", "Inspect", "Site/Pin", &pin.name]),
                Section::Content,
                None,
                false,
                "",
                Target::InspectPin { index },
            ));
        }
        if let Some(view) = atlas.maps.get(atlas.layer.index()) {
            let mut seen = BTreeSet::new();
            for (index, name) in view.names.iter().enumerate() {
                if name.is_empty() || !seen.insert(name.clone()) {
                    continue;
                }
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Map", "Biomes", name]),
                    Section::Content,
                    None,
                    false,
                    "",
                    Target::InspectBiome { index },
                ));
            }
        }
        if save_loaded {
            for (index, structure) in atlas.save_map.structures.iter().enumerate() {
                let group = match structure.kind.as_str() {
                    "Base" => "Bases",
                    "Lifepod" => "Lifepod",
                    _ => "Vehicles",
                };
                entries.push(Entry::new(
                    structure.label.clone(),
                    breadcrumb(&["Map", "Save Data", group, &structure.label]),
                    Section::Content,
                    Some("Save"),
                    false,
                    &format!("{} {}", structure.kind, structure.tech),
                    Target::InspectSaveStructure { index },
                ));
            }
            for (index, signal) in atlas.save_map.signals.iter().enumerate() {
                let name = signal
                    .custom_name
                    .clone()
                    .unwrap_or_else(|| signal.label.clone());
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Map", "Save Data", "Signals", &name]),
                    Section::Content,
                    Some("Save"),
                    false,
                    &signal.ping_type,
                    Target::InspectSaveSignal { index },
                ));
            }
            if let Some(save) = app.saves.snapshot_for_active() {
                for (index, object) in save["map_objects"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    if object["category"].as_str() != Some("Player")
                        && object["object_kind"].as_str() != Some("Player")
                    {
                        continue;
                    }
                    entries.push(Entry::new(
                        "Player".into(),
                        breadcrumb(&["Map", "Save Data", "Player"]),
                        Section::Content,
                        Some("Save"),
                        false,
                        "",
                        Target::InspectSaveObject { index },
                    ));
                    break;
                }
                if let Some(bases) = save["base_plans"].as_array() {
                    for (index, base) in bases.iter().enumerate() {
                        let name = base["name"].as_str().unwrap_or("Base").to_owned();
                        entries.push(Entry::new(
                            name.clone(),
                            breadcrumb(&["Tools", "Saved Bases", &name]),
                            Section::Content,
                            Some("Save"),
                            false,
                            "",
                            Target::SavedBase { index },
                        ));
                    }
                }
            }
        }
    }

    // Crafting.
    for (id, label, tech, path, legacy) in app.crafting.search_items() {
        let mut parts = vec!["Crafting"];
        parts.extend(path.iter().map(String::as_str));
        parts.push(&label);
        entries.push(Entry::new(
            label.clone(),
            breadcrumb(&parts),
            Section::Content,
            None,
            legacy,
            &format!("{id} {tech}"),
            Target::Crafting { id },
        ));
    }

    // Base Planning pieces.
    for (key, label, category, interior) in app.base_planner.search_pieces() {
        let mut parts = vec!["Base Planning"];
        if interior {
            parts.push("Interior");
        }
        parts.extend(category.iter().map(String::as_str));
        parts.push(&label);
        entries.push(Entry::new(
            label.clone(),
            breadcrumb(&parts),
            Section::Content,
            None,
            false,
            &key,
            Target::BasePiece { key: key.clone() },
        ));
    }

    // Tools: Food, Garden, Renewables.
    if knowledge.food_available || knowledge.garden_available {
        for food in &knowledge.guide.foods {
            let name = if food.name.is_empty() {
                food.tech.clone()
            } else {
                food.name.clone()
            };
            if knowledge.food_available {
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Tools", "Food", &name]),
                    Section::Content,
                    None,
                    false,
                    &food.tech,
                    Target::Tool {
                        view: crate::companion::View::Food,
                        selected: food.tech.clone(),
                        search: String::new(),
                    },
                ));
            }
            if knowledge.garden_available {
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Tools", "Garden", &name]),
                    Section::Content,
                    None,
                    false,
                    &food.tech,
                    Target::Tool {
                        view: crate::companion::View::Garden,
                        selected: food.tech.clone(),
                        search: String::new(),
                    },
                ));
            }
        }
    }
    if knowledge.renewable_available {
        let mut seen = BTreeSet::new();
        for resource in &knowledge.guide.resources {
            if !seen.insert(resource.tech.clone()) {
                continue;
            }
            let name = if resource.name.is_empty() {
                resource.tech.clone()
            } else {
                resource.name.clone()
            };
            entries.push(Entry::new(
                name.clone(),
                breadcrumb(&["Tools", "Renewables", &name]),
                Section::Content,
                None,
                false,
                &format!("{} {}", resource.tech, resource.category),
                Target::Tool {
                    view: crate::companion::View::Resources,
                    selected: String::new(),
                    search: name.clone(),
                },
            ));
        }
    }

    // Tools: Blueprints, Power Generation, Commands.
    if planning.blueprint_available {
        for tech in &planning.all_blueprints {
            let name = planning.display_name(tech);
            let category = planning
                .categories
                .get(tech)
                .map(String::as_str)
                .unwrap_or("Blueprints");
            entries.push(Entry::new(
                name.clone(),
                breadcrumb(&["Tools", "Blueprints", category, &name]),
                Section::Content,
                None,
                false,
                tech,
                Target::Blueprint { tech: tech.clone() },
            ));
        }
    }
    if planning.fuel_power_available {
        for (kind, fuels) in &planning.fuels {
            let generator = match kind.as_str() {
                "bioreactor" => planning.display_name("BaseBioReactor"),
                "nuclear" => planning.display_name("BaseNuclearReactor"),
                "thermal" => planning.display_name("ThermalPlant"),
                "solar" => planning.display_name("SolarPanel"),
                other => other.to_owned(),
            };
            for tech in fuels.keys() {
                let name = planning.display_name(tech);
                entries.push(Entry::new(
                    name.clone(),
                    breadcrumb(&["Tools", "Power Generation", &generator, &name]),
                    Section::Content,
                    None,
                    false,
                    tech,
                    Target::Fuel {
                        kind: kind.clone(),
                        tech: tech.clone(),
                    },
                ));
            }
        }
    }
    for (name, group, unavailable) in app.companion.search_commands(root) {
        entries.push(Entry::new(
            name.clone(),
            breadcrumb(&["Tools", "Commands", group, &name]),
            Section::Content,
            unavailable.then_some("Unavailable"),
            false,
            "",
            Target::Tool {
                view: crate::companion::View::Commands,
                selected: name.clone(),
                search: String::new(),
            },
        ));
    }

    // Tools: Completion and Progression.
    for entry in &knowledge.entries {
        let id = entry["id"].as_str().unwrap_or_default();
        let title = entry["title"].as_str().unwrap_or_default();
        if id.is_empty() || title.is_empty() {
            continue;
        }
        entries.push(Entry::new(
            title.to_owned(),
            breadcrumb(&["Tools", "Completion", "PDA Entries", title]),
            Section::Content,
            None,
            false,
            id,
            Target::Completion {
                group: "PDA Entries".into(),
                title: title.to_owned(),
            },
        ));
    }
    for site in &knowledge.sites {
        let kind = site["kind"].as_str().unwrap_or_default();
        let group = match kind {
            "PDA" => "PDAs",
            "DataBox" => "Data Boxes",
            _ => continue,
        };
        let name = site["name"].as_str().unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        entries.push(Entry::new(
            name.to_owned(),
            breadcrumb(&["Tools", "Completion", group, name]),
            Section::Content,
            None,
            false,
            site["id"].as_str().unwrap_or_default(),
            Target::Completion {
                group: group.into(),
                title: name.to_owned(),
            },
        ));
    }
    if app.unfinished.progression {
        for event in &knowledge.events {
            let id = event["id"].as_str().unwrap_or_default();
            let title = crate::format::event_display_title(
                id,
                event["title"].as_str().unwrap_or_default(),
                event["message"].as_str().unwrap_or_default(),
            );
            if id.is_empty() || title.is_empty() {
                continue;
            }
            let category = event["category"].as_str().unwrap_or_default();
            entries.push(Entry::new(
                title.clone(),
                breadcrumb(&["Tools", "Progression", category, &title]),
                Section::Content,
                None,
                false,
                id,
                Target::Tool {
                    view: crate::companion::View::Timeline,
                    selected: id.to_owned(),
                    search: String::new(),
                },
            ));
        }
    }

    // Encyclopedia and Events.
    for (id, title, category, unused) in app.encyclopedia.search_entries() {
        let mut parts = vec!["Encyclopedia"];
        parts.extend(category.iter().map(String::as_str));
        parts.push(&title);
        entries.push(Entry::new(
            title.clone(),
            breadcrumb(&parts),
            Section::Content,
            unused.then_some("Unused"),
            unused,
            &id,
            Target::Encyclopedia { id: id.clone() },
        ));
    }
    for (id, title, category) in app.events.search_entries() {
        entries.push(Entry::new(
            title.clone(),
            breadcrumb(&["Events", &category, &title]),
            Section::Content,
            None,
            false,
            &id,
            Target::Event { id: id.clone() },
        ));
    }

    // Atlas actions (hand-registered toggles, buttons, sliders).
    entries.extend(crate::global_search_actions::action_entries(app, ctx));

    entries
}

/// Activate one content entry on its own screen. Actions are
/// handled by the registry; this is the content half.
pub(crate) fn activate_content(
    app: &mut DistributionApp,
    ctx: &egui::Context,
    entry: &Entry,
    quantity: u64,
) {
    match &entry.target {
        Target::MapObject { ids, name } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.left_panel.open = true;
                atlas.filters.selected.clear();
                atlas.search = name.clone();
                for id in ids {
                    atlas.selected.insert(*id);
                }
                atlas.inspect_entity = ids.first().copied();
                atlas.dirty = true;
            }
        }
        Target::InspectEntity { entity } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.navigate_to(crate::map_screen::NavState {
                    pick: None,
                    inspect_entity: Some(*entity),
                    inspect_item: None,
                });
            }
        }
        Target::InspectSite { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.navigate_pick(Some(crate::map_screen::Pick::Site(*index)));
            }
        }
        Target::InspectPin { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.left_panel.open = true;
                atlas.navigate_pick(Some(crate::map_screen::Pick::Pin(*index)));
            }
        }
        Target::InspectBiome { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.select_biome(ctx, Some(*index));
            }
        }
        Target::InspectSaveStructure { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.navigate_pick(Some(crate::map_screen::Pick::SaveStructure(*index)));
            }
        }
        Target::InspectSaveSignal { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.navigate_pick(Some(crate::map_screen::Pick::SaveSignal(*index)));
            }
        }
        Target::InspectSaveObject { index } => {
            app.go_to_screen(AppScreen::Map);
            if let Some(atlas) = &mut app.atlas {
                atlas.right_panel.open = true;
                atlas.navigate_pick(Some(crate::map_screen::Pick::SaveObject(*index)));
            }
        }
        Target::Crafting { id } => {
            app.go_to_screen(AppScreen::Crafting);
            app.crafting.add_quantity(id, quantity);
        }
        Target::BasePiece { key } => {
            app.go_to_screen(AppScreen::BasePlanning);
            app.base_planner.place_piece(key);
        }
        Target::Tool {
            view,
            selected,
            search,
        } => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(*view, selected);
            if !search.is_empty() {
                app.companion.search = search.clone();
            }
            if *view == crate::companion::View::Resources {
                app.companion.resource_filter.clear();
            }
            if *view == crate::companion::View::Commands && entry.badge == Some("Unavailable") {
                app.companion.show_unregistered_commands = true;
            }
        }
        Target::Blueprint { tech } => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion
                .show_tool(crate::companion::View::Blueprints, "");
            app.planning_tools.select_blueprint(tech.clone());
        }
        Target::Fuel { kind, tech } => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion.show_tool(crate::companion::View::Fuel, "");
            app.planning_tools.select_fuel(kind, tech);
        }
        Target::Encyclopedia { id } => {
            app.go_to_screen(AppScreen::Encyclopedia);
            app.encyclopedia.reveal_entry(id);
        }
        Target::Event { id } => {
            app.go_to_screen(AppScreen::Events);
            app.events.reveal_entry(id);
        }
        Target::Completion { group, title } => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion
                .show_tool(crate::companion::View::Completion, "");
            app.companion.completion_group = group.clone();
            app.companion.only_missing = false;
            app.companion.search = title.clone();
        }
        Target::SavedBase { index } => {
            app.go_to_screen(AppScreen::PlanningTools);
            app.companion
                .show_tool(crate::companion::View::SaveBases, "");
            app.companion.base_index = *index;
        }
        Target::Action(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, breadcrumb: &str) -> Entry {
        Entry::new(
            title.into(),
            breadcrumb.into(),
            Section::Content,
            None,
            false,
            "",
            Target::Event { id: "x".into() },
        )
    }

    #[test]
    fn fuzzy_score_ranks_exact_then_prefix_then_subsequence() {
        let exact = entry("Titanium", "Crafting -> Titanium");
        let prefix = entry("Titanium Ingot", "Crafting -> Titanium Ingot");
        let sub = entry("Tritanium", "Crafting -> Tritanium");
        assert!(score(&exact, "titanium") > score(&prefix, "titanium"));
        assert!(score(&prefix, "titanium") > score(&sub, "titanium"));
        assert_eq!(score(&exact, "zzz"), None);
        assert!(score(&exact, "tit").is_some());
        assert!(score(&exact, "").is_some());
    }

    #[test]
    fn destination_icons_follow_the_breadcrumb_destination() {
        // Guardrail: the left icon is chosen by destination,
        // not by the result itself, in both panels.
        for (breadcrumb, dest) in [
            ("Map -> Objects -> Fauna -> Peeper", DestIcon::Map),
            ("3D Map", DestIcon::Map),
            ("Crafting -> Titanium", DestIcon::Crafting),
            ("Base Planning -> Multipurpose room", DestIcon::BasePlanning),
            ("Tools -> Food -> Peeper", DestIcon::Food),
            ("Tools -> Garden -> Bulbo tree", DestIcon::Garden),
            ("Tools -> Base Locations", DestIcon::BaseLocations),
            ("Tools -> Blueprints -> Fabricator", DestIcon::Blueprints),
            (
                "Tools -> Power Generation -> Nuclear reactor",
                DestIcon::PowerGeneration,
            ),
            ("Tools -> Completion -> PDA Entries", DestIcon::Completion),
            ("Tools -> Renewables -> Bulbo tree", DestIcon::Renewables),
            ("Tools -> Commands -> General -> day", DestIcon::Commands),
            ("Tools -> Saved Bases -> Home", DestIcon::SavedBases),
            ("Tools -> Base Sharing", DestIcon::BaseSharing),
            ("Encyclopedia -> Fauna -> Peeper", DestIcon::Encyclopedia),
            ("Events -> Radio -> Sunbeam", DestIcon::Events),
            ("Import Data -> Map -> Terrain Grid", DestIcon::ImportData),
            ("Saves -> slot0003", DestIcon::Saves),
            ("Settings -> Appearance", DestIcon::Settings),
            ("Game -> Subnautica", DestIcon::None),
        ] {
            assert_eq!(
                destination_icon(&entry("Result", breadcrumb)),
                dest,
                "{breadcrumb}"
            );
        }
    }

    #[test]
    fn escape_closes_search_before_any_tab_can_consume_it() {
        // Guardrail: the overlay claims Escape at the top of
        // the frame, so a tab shortcut running later in the
        // same frame finds the key already consumed and the
        // search closed. Closed search leaves Escape alone.
        let ctx = egui::Context::default();
        let escape = || egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let mut search = GlobalSearch {
            open: true,
            ..Default::default()
        };
        let mut tab_saw_escape = true;
        let _ = ctx.run(escape(), |ctx| {
            assert!(search.close_on_escape(ctx));
            tab_saw_escape =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        });
        assert!(!search.open);
        assert!(!tab_saw_escape);
        let mut tab_saw_escape = false;
        let _ = ctx.run(escape(), |ctx| {
            assert!(!search.close_on_escape(ctx));
            tab_saw_escape =
                ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        });
        assert!(tab_saw_escape);
    }

    #[test]
    fn breadcrumb_joins_nonempty_parts() {
        assert_eq!(
            breadcrumb(&["Map", "Objects", "Fragments", "Nuclear Reactor Fragment"]),
            "Map -> Objects -> Fragments -> Nuclear Reactor Fragment"
        );
        assert_eq!(breadcrumb(&["Events", "", "Radio"]), "Events -> Radio");
    }
}
