//! Events and radio records extracted from the user's local game installation.
use eframe::egui::{self, RichText};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
pub(crate) struct Document {
    schema_version: u32,
    /// Legacy import marker. Trigger, delay and effects are
    /// shown for every import; this no longer gates them.
    #[serde(default)]
    #[allow(dead_code)]
    presentation_version: u32,
    #[serde(default)]
    media_version: u32,
    events: Vec<Event>,
}
#[derive(Deserialize)]
struct Event {
    id: String,
    title: String,
    category: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    trigger: String,
    #[serde(default)]
    audio: Vec<crate::audio::Track>,
    #[serde(default)]
    unavailable_audio: Vec<String>,
    #[serde(default)]
    conditions: Vec<String>,
    #[serde(default)]
    effects: Vec<String>,
    #[serde(default)]
    delay_seconds: Option<f64>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    code: String,
    /// Serialized StoryGoal.GoalType when the import proved it
    /// (PDA/Radio/Encyclopedia/Story); shown in Technical Details.
    #[serde(default)]
    goal_type: Option<i64>,
    /// Raw trigger routes: guard/kind narrative lives in
    /// Technical Details, not in the main Conditions list.
    #[serde(default)]
    routes: Vec<EventRoute>,
    /// Internal import metadata only: never shown as a tag, filter
    /// or bucket. Older imports keep whatever title/message they
    /// were imported with until Events is reimported.
    #[serde(default)]
    #[allow(dead_code)]
    placeholder: bool,
}

#[derive(Deserialize, Default)]
struct EventRoute {
    #[serde(default)]
    condition: String,
    #[serde(default)]
    guard: String,
    #[serde(default)]
    kind: String,
}
#[derive(Clone)]
enum ListRow {
    Header {
        category: String,
        count: usize,
        open: bool,
    },
    Event {
        index: usize,
        title: String,
        category: String,
        open: bool,
    },
    Empty,
    Spacer,
}
struct ListCache {
    query: String,
    closed: HashSet<String>,
    rows: std::sync::Arc<Vec<ListRow>>,
    categories: Vec<String>,
    matching: usize,
    heights: std::sync::Arc<Vec<f32>>,
    height_key: Option<(u32, u32, u32, bool, u32, usize)>,
}
pub struct Events {
    data_dir: PathBuf,
    pub save: Option<std::sync::Arc<serde_json::Value>>,
    pub display: crate::identifiers::DisplayOptions,
    document: Option<Document>,
    error: Option<String>,
    pub(crate) search: String,
    selected: Option<usize>,
    closed: HashSet<String>,
    player: crate::audio::Player,
    playing_entry: Option<usize>,
    loaded: bool,
    prepared_key: Option<(usize, String, String, bool)>,
    prepared_titles: Vec<String>,
    prepared_search: Vec<String>,
    list_cache: Option<ListCache>,
    badge_save: Option<std::sync::Arc<serde_json::Value>>,
    badges: std::sync::Arc<Vec<Vec<(String, egui::Color32)>>>,
    pub(crate) panel: crate::ui_polish::HideablePanel,
}
impl Events {
    #[cfg(test)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, true)
    }
    pub fn new_lazy(data_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, false)
    }
    fn with_loading(data_dir: PathBuf, load: bool) -> Self {
        let mut result = Self {
            data_dir,
            save: None,
            display: Default::default(),
            document: None,
            error: None,
            search: String::new(),
            selected: None,
            closed: HashSet::new(),
            player: Default::default(),
            playing_entry: None,
            loaded: false,
            prepared_key: None,
            prepared_titles: Vec::new(),
            prepared_search: Vec::new(),
            list_cache: None,
            badge_save: None,
            badges: std::sync::Arc::new(Vec::new()),
            panel: crate::ui_polish::HideablePanel::new(crate::ui_polish::LIST_SIDEBAR.default),
        };
        if load {
            result.reload();
        }
        result
    }
    pub fn ensure_loaded(&mut self) {
        if !self.loaded {
            self.reload();
        }
    }
    pub fn invalidate(&mut self) {
        self.loaded = false;
    }
    pub fn select_entry(&mut self, id: &str) -> bool {
        self.ensure_loaded();
        let selected = self
            .document
            .as_ref()
            .and_then(|d| d.events.iter().position(|e| e.id == id));
        if let Some(index) = selected {
            self.selected = Some(index);
            true
        } else {
            false
        }
    }
    pub(crate) fn mcp_audio(&mut self, id: Option<&str>, index: usize) -> Result<(), String> {
        self.ensure_loaded();
        self.stop_audio();
        if let Some(id) = id {
            let row = self
                .document
                .as_ref()
                .and_then(|d| d.events.iter().position(|e| e.id == id))
                .ok_or("Unknown event")?;
            let track = self.document.as_ref().unwrap().events[row]
                .audio
                .get(index)
                .ok_or("No audio track at that index")?
                .clone();
            self.player.play(&self.data_dir, &track)?;
            self.selected = Some(row);
            self.playing_entry = Some(row);
        }
        Ok(())
    }
    /// Global-search rows: (id, title, category). Empty when
    /// events are not imported.
    pub(crate) fn search_entries(&mut self) -> Vec<(String, String, String)> {
        self.ensure_loaded();
        self.document
            .as_ref()
            .map(|document| {
                document
                    .events
                    .iter()
                    .map(|event| {
                        (
                            event.id.clone(),
                            crate::format::event_display_title(
                                &event.id,
                                &event.title,
                                &event.message,
                            ),
                            event.category.clone(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    /// Open one event, revealing it in the list.
    pub(crate) fn reveal_entry(&mut self, id: &str) -> bool {
        if !self.select_entry(id) {
            return false;
        }
        self.search.clear();
        if let Some(event) = self
            .document
            .as_ref()
            .and_then(|document| document.events.iter().find(|event| event.id == id))
        {
            self.closed.remove(&event.category);
        }
        self.panel.open = true;
        true
    }
    pub fn stop_audio(&mut self) {
        self.player.stop();
        self.playing_entry = None;
    }
    pub fn reload(&mut self) {
        self.loaded = true;
        self.stop_audio();
        self.selected = None;
        self.prepared_key = None;
        self.prepared_titles.clear();
        self.prepared_search.clear();
        self.list_cache = None;
        self.badge_save = None;
        self.badges = std::sync::Arc::new(Vec::new());
        match load_document(&self.data_dir) {
            Ok(document) => {
                self.document = Some(document);
                self.error = None;
            }
            Err(error) => {
                self.document = None;
                self.error = Some(error);
            }
        }
    }

    fn ensure_prepared(&mut self) {
        let Some(document) = &self.document else {
            return;
        };
        let key = (
            document.events.len(),
            document
                .events
                .first()
                .map(|event| event.id.clone())
                .unwrap_or_default(),
            document
                .events
                .last()
                .map(|event| event.id.clone())
                .unwrap_or_default(),
            crate::identifiers::prefer_ids(),
        );
        if self.prepared_key.as_ref() == Some(&key)
            && self.prepared_titles.len() == document.events.len()
        {
            return;
        }
        self.prepared_titles = document.events.iter().map(event_label).collect();
        self.prepared_search = document
            .events
            .iter()
            .map(|event| {
                let mut text = String::new();
                for part in [
                    &event.id,
                    &event.title,
                    &event.category,
                    &event.message,
                    &event.trigger,
                ] {
                    text.push_str(&part.to_lowercase());
                    text.push('\n');
                }
                for part in event.conditions.iter().chain(event.effects.iter()) {
                    text.push_str(&part.to_lowercase());
                    text.push('\n');
                }
                text
            })
            .collect();
        self.prepared_key = Some(key);
        self.list_cache = None;
        self.badge_save = None;
        self.badges = std::sync::Arc::new(Vec::new());
    }

    fn ensure_badges(&mut self) {
        let Some(document) = &self.document else {
            return;
        };
        let save_matches = match (&self.badge_save, &self.save) {
            (None, None) => true,
            (Some(cached), Some(save)) => std::sync::Arc::ptr_eq(cached, save),
            _ => false,
        };
        if save_matches && self.badges.len() == document.events.len() && !document.events.is_empty()
        {
            return;
        }
        if document.events.is_empty() && self.badges.is_empty() && save_matches {
            return;
        }
        self.badges = std::sync::Arc::new(
            document
                .events
                .iter()
                .map(|event| {
                    let mut badges = Vec::new();
                    if let Some(save) = &self.save {
                        badges.push(event_badge(save, &event.id));
                    }
                    badges
                })
                .collect(),
        );
        self.badge_save = self.save.clone();
        if let Some(cache) = &mut self.list_cache {
            cache.height_key = None;
        }
    }

    fn ensure_list(&mut self, query: &str) {
        if self
            .list_cache
            .as_ref()
            .is_some_and(|cache| cache.query == query && cache.closed == self.closed)
        {
            return;
        }
        let Some(document) = &self.document else {
            return;
        };
        let mut groups = BTreeMap::<String, Vec<usize>>::new();
        for (index, event) in document.events.iter().enumerate() {
            if !query.is_empty()
                && !self
                    .prepared_search
                    .get(index)
                    .is_some_and(|text| text.contains(query))
            {
                continue;
            }
            groups
                .entry(event.category.clone())
                .or_default()
                .push(index);
        }
        let matching = groups.values().map(Vec::len).sum();
        let categories: Vec<String> = groups.keys().cloned().collect();
        let mut rows = Vec::new();
        if groups.is_empty() {
            rows.push(ListRow::Empty);
        }
        for (category, indices) in groups {
            let open = !query.is_empty() || !self.closed.contains(&category);
            rows.push(ListRow::Header {
                category: category.clone(),
                count: indices.len(),
                open,
            });
            // Closed groups keep their rows so the shared group
            // animation can shrink them; heights scale to zero.
            // Duplicate occurrence suffixes are resolved once while
            // building the cached rows, not by rescanning the whole
            // category for every row on every frame.
            let mut totals = HashMap::<&str, usize>::new();
            for &index in &indices {
                *totals.entry(&self.prepared_titles[index]).or_default() += 1;
            }
            let mut seen = HashMap::<&str, usize>::new();
            for index in indices {
                let base = &self.prepared_titles[index];
                let occurrence = {
                    let entry = seen.entry(base).or_default();
                    *entry += 1;
                    *entry
                };
                let title = if totals[base.as_str()] > 1 {
                    format!("{base} ({occurrence})")
                } else {
                    base.clone()
                };
                rows.push(ListRow::Event {
                    index,
                    title,
                    category: category.clone(),
                    open,
                });
            }
        }
        rows.push(ListRow::Spacer);
        self.list_cache = Some(ListCache {
            query: query.to_owned(),
            closed: self.closed.clone(),
            rows: std::sync::Arc::new(rows),
            categories,
            matching,
            heights: std::sync::Arc::new(Vec::new()),
            height_key: None,
        });
    }

    /// Returns true when the user requests extraction from their installation.
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        self.ensure_loaded();
        if self.document.is_none() {
            let mut import = false;
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_polish::page_header(ui, "Events");
                if let Some(error) = &self.error {
                    crate::ui_polish::error_label(ui, error);
                }
                ui.label("Not Imported");
                import = ui.button("Import Events").clicked();
            });
            return import;
        }
        self.ensure_prepared();
        let mut import = false;
        let query = crate::ui_polish::normalised_query(&self.search);
        self.ensure_badges();
        self.ensure_list(&query);
        let (matching, categories, rows) = self
            .list_cache
            .as_ref()
            .map(|cache| (cache.matching, cache.categories.clone(), cache.rows.clone()))
            .unwrap_or_default();
        let badges = self.badges.clone();
        let document = self.document.as_ref().unwrap();
        let mut panel = self.panel;
        panel.adopt_default_width(
            crate::ui_polish::LIST_SIDEBAR
                .responsive_default(crate::ui_polish::window_width(ctx), 0.45),
        );
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("events_sidebar"),
            crate::ui_polish::PanelSide::Left,
            &mut panel,
            crate::ui_polish::LIST_SIDEBAR
                .responsive_range(crate::ui_polish::window_width(ctx), 0.45),
            "Show Events Panel",
            |ui| {
                // Pin the content to the panel width the user chose:
                // unpinned, the search hint, category headers and
                // badge rows report a minimum width at large text
                // sizes, so dragging the divider narrower only
                // shrank the panel part-way before content expanded
                // the frame back. Other list sidebars get this
                // pinning from `sidebar_scroll_pill`; Events keeps
                // its header fixed above the list scroll, so pin
                // here instead.
                let width = ui.available_width();
                ui.set_width(width);
                ui.set_max_width(width);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                crate::ui_polish::page_header(ui, "Events");
                if document.media_version == 0 {
                    import = ui.button("Import Audio").clicked();
                }
                crate::ui_polish::search_field(
                    ui,
                    &mut self.search,
                    "Search events, messages or triggers…",
                );
                ui.weak(format!("{matching} matching events"));
                crate::ui_polish::button_group(ui, |ui| {
                    if ui.small_button("Expand All").clicked() {
                        self.closed.clear();
                        self.list_cache = None;
                    }
                    if ui.small_button("Collapse All").clicked() {
                        self.closed.extend(categories.iter().cloned());
                        self.list_cache = None;
                    }
                });
                ensure_heights(&mut self.list_cache, &badges, ui, width);
                let base_heights = self
                    .list_cache
                    .as_ref()
                    .map(|cache| cache.heights.clone())
                    .unwrap_or_default();
                let spacing_y = ui.spacing().item_spacing.y;
                let heights: Vec<f32> = rows
                    .iter()
                    .zip(base_heights.iter())
                    .map(|(row, base)| match row {
                        ListRow::Event { category, open, .. } => {
                            crate::ui_polish::animated_group_row_height(
                                *base,
                                crate::ui_polish::group_openness(ui, ("events", category), *open),
                                spacing_y,
                            )
                        }
                        _ => *base,
                    })
                    .collect();
                // Only the visible slice is laid out. Titles, search
                // text, duplicate suffixes, badges and row heights
                // are cached above, so scrolling 968 Below Zero
                // events does not re-lowercase dialogue, rescan save
                // arrays or measure every row on every frame.
                crate::ui_polish::bounded_variable_virtual_list_scroll(
                    ui,
                    "events_list_scroll",
                    &heights,
                    |ui, range| {
                        for row_index in range {
                            let height = heights[row_index];
                            crate::ui_polish::exact_height_row(
                                ui,
                                ("event-row", row_index),
                                height,
                                |ui| match &rows[row_index] {
                                    ListRow::Header {
                                        category,
                                        count,
                                        open,
                                    } => {
                                        if crate::ui_polish::group_header_row(
                                            ui,
                                            ("events", category),
                                            category,
                                            *count,
                                            *open,
                                        ) && query.is_empty()
                                        {
                                            if *open {
                                                self.closed.insert(category.clone());
                                            } else {
                                                self.closed.remove(category);
                                            }
                                            self.list_cache = None;
                                        }
                                    }
                                    ListRow::Event { index, title, .. } => {
                                        let event = &document.events[*index];
                                        ui.horizontal_top(|ui| {
                                            // Rows indent by the header's
                                            // triangle slot, like every
                                            // other collapsing list.
                                            ui.add_space(crate::ui_polish::COLLAPSING_INDENT);
                                            ui.spacing_mut().item_spacing.x =
                                                crate::ui_polish::SPACE_SM;
                                            let row_badges =
                                                badges.get(*index).cloned().unwrap_or_default();
                                            let color = row_badges
                                                .last()
                                                .map(|(_, color)| *color)
                                                .unwrap_or(ui.visuals().text_color());
                                            let badge_text_widths: Vec<f32> = row_badges
                                                .iter()
                                                .map(|(text, badge_color)| {
                                                    ui.painter()
                                                        .layout_no_wrap(
                                                            text.clone(),
                                                            egui::TextStyle::Small
                                                                .resolve(ui.style()),
                                                            *badge_color,
                                                        )
                                                        .size()
                                                        .x
                                                })
                                                .collect();
                                            let width = event_row_width(
                                                ui.available_width(),
                                                &badge_text_widths,
                                                ui.spacing().item_spacing.x,
                                            );
                                            // One tooltip only: the complete
                                            // text goes into the row, which
                                            // attaches it. Adding a second
                                            // on_hover_text here stacked two
                                            // popups over the list.
                                            let tooltip = if crate::identifiers::prefer_ids() {
                                                title.clone()
                                            } else {
                                                format!("{title}\n{}", event.id)
                                            };
                                            let response = event_row(
                                                ui,
                                                width,
                                                self.selected == Some(*index),
                                                title,
                                                &tooltip,
                                                color,
                                            );
                                            if response.clicked() {
                                                self.selected = Some(*index);
                                            }
                                            for (badge, badge_color) in row_badges {
                                                crate::ui_polish::badge(ui, &badge, badge_color);
                                            }
                                        });
                                    }
                                    ListRow::Empty => {
                                        crate::ui_polish::empty_state(ui, "No matching events.");
                                    }
                                    ListRow::Spacer => {}
                                },
                            );
                        }
                    },
                );
            },
        );
        self.panel = panel;
        if self.playing_entry != self.selected {
            self.player.stop();
            self.playing_entry = self.selected;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::central_scroll(ui, ("events_detail_scroll", self.selected), |ui| {
                crate::ui_polish::reading_column(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8., 9.);
                    let Some(index) = self.selected else {
                        crate::ui_polish::empty_detail_state(ui, "Select an event.");
                        return;
                    };
                    let event = &document.events[index];
                    ui.add_space(crate::ui_polish::PAGE_TOP_INSET);
                    crate::ui_polish::heading(ui, event_label(event));
                    if let Some(save) = &self.save {
                        let (text, color) = event_badge(save, &event.id);
                        crate::ui_polish::badge(ui, &text, color);
                    }
                    ui.label(RichText::new(&event.category).weak());
                    ui.separator();
                    if let Some(save) = &self.save
                        && let Some(remaining) = crate::saves::scheduled_remaining(save, &event.id)
                    {
                        crate::ui_polish::badge(
                            ui,
                            &format!(
                                "{} remaining, saved clock",
                                crate::format::duration_seconds(remaining)
                            ),
                            crate::ui_polish::GOLD(),
                        );
                    }
                    let message = display_message(event);
                    if message.is_empty() {
                        // Empty state only: no invented sentence
                        // poses as this event's message.
                        crate::ui_polish::empty_state(ui, "No message.");
                    } else {
                        section(ui, "Message", message);
                    }
                    if !event.audio.is_empty() {
                        crate::ui_polish::card(ui, |ui| {
                            self.player.ui(ui, &self.data_dir, &event.audio)
                        });
                    }
                    for cue in &event.unavailable_audio {
                        ui.weak(format!("Audio Unavailable: {cue}"));
                    }
                    if !event.conditions.is_empty() {
                        crate::ui_polish::card(ui, |ui| {
                            ui.strong("Conditions");
                            for (i, condition) in event.conditions.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                ui.add(
                                    egui::Label::new(friendly_condition(
                                        condition,
                                        &document.events,
                                    ))
                                    .wrap()
                                    .halign(egui::Align::Min),
                                );
                                if let Some(save) = &self.save {
                                    for (label, state) in
                                        crate::saves::condition_checks(save, condition)
                                            .into_iter()
                                            .filter(|(_, state)| state.is_some())
                                    {
                                        ui.horizontal_wrapped(|ui| {
                                            crate::ui_polish::badge(
                                                ui,
                                                if state == Some(true) { "Met" } else { "Unmet" },
                                                if state == Some(true) {
                                                    crate::ui_polish::GREEN()
                                                } else {
                                                    crate::ui_polish::RED()
                                                },
                                            );
                                            ui.label(
                                                RichText::new(label)
                                                    .small()
                                                    .color(crate::ui_polish::MUTED()),
                                            );
                                        });
                                    }
                                }
                            }
                        });
                    }
                    if !event.trigger.starts_with("Alternative routes")
                        && event.trigger != "Serialized story condition:"
                    {
                        section(ui, "Trigger", &event.trigger);
                    }
                    if let Some(delay) = event.delay_seconds {
                        ui.label(format!("Delay: {}", crate::format::duration_seconds(delay)));
                        ui.add_space(crate::ui_polish::SPACE_SM);
                    }
                    if !event.effects.is_empty() {
                        crate::ui_polish::card(ui, |ui| {
                            ui.strong("Effects");
                            for (i, effect) in event.effects.iter().enumerate() {
                                if i > 0 {
                                    ui.separator();
                                }
                                ui.add(
                                    egui::Label::new(friendly_effect(effect, &document.events))
                                        .wrap()
                                        .halign(egui::Align::Min),
                                );
                            }
                        });
                    }
                    crate::ui_polish::resizable_section_state(
                        ui,
                        "event-game-data",
                        "Technical Details",
                        crate::ui_polish::SECTION_HEIGHT_MD,
                        crate::ui_polish::SECTION_MIN_HEIGHT,
                        false,
                        None,
                        |ui| {
                            ui.add(
                                egui::Label::new(format!("Record ID: {}", event.id))
                                    .wrap()
                                    .halign(egui::Align::Min),
                            );
                            if let Some(goal_type) = event.goal_type {
                                let name = match goal_type {
                                    0 => "PDA",
                                    1 => "Radio",
                                    2 => "Encyclopedia",
                                    3 => "Story",
                                    // SN GoalType has no 4; do not
                                    // invent a name for it.
                                    _ => "Unknown",
                                };
                                ui.add(
                                    egui::Label::new(format!("Goal Type: {name} ({goal_type})"))
                                        .wrap()
                                        .halign(egui::Align::Min),
                                );
                            }
                            for route in &event.routes {
                                for (label, text) in [
                                    ("Guard", &route.guard),
                                    ("Route Kind", &route.kind),
                                    ("Route Condition", &route.condition),
                                ] {
                                    if !text.trim().is_empty() {
                                        ui.add(
                                            egui::Label::new(format!("{label}: {text}"))
                                                .wrap()
                                                .halign(egui::Align::Min),
                                        );
                                    }
                                }
                            }
                            crate::ui_polish::collapsing_header(ui, "Raw Conditions and Effects")
                                .show(ui, |ui| {
                                    for text in event.conditions.iter().chain(&event.effects) {
                                        ui.add(
                                            egui::Label::new(text).wrap().halign(egui::Align::Min),
                                        );
                                    }
                                });
                            if self.display.file_paths && !event.source.is_empty() {
                                ui.add(
                                    egui::Label::new(&event.source)
                                        .wrap()
                                        .halign(egui::Align::Min),
                                );
                            }
                            if !event.code.is_empty() {
                                crate::ui_polish::collapsing_header(ui, "Extracted Trigger Code")
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&event.code).monospace(),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        },
                    );
                });
            });
        });
        if import {
            self.stop_audio();
        }
        import
    }
}
fn ensure_heights(
    list_cache: &mut Option<ListCache>,
    badges: &[Vec<(String, egui::Color32)>],
    ui: &egui::Ui,
    width: f32,
) {
    let key = (
        width.to_bits(),
        crate::ui_polish::row_height(ui).to_bits(),
        egui::TextStyle::Button.resolve(ui.style()).size.to_bits(),
        crate::ui_polish::list_entry_wrap(),
        crate::ui_polish::list_entry_scale().to_bits(),
        badges.len(),
    );
    let Some(cache) = list_cache else {
        return;
    };
    if cache.height_key == Some(key) && cache.heights.len() == cache.rows.len() {
        return;
    }
    let content_width = (width - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
    let heights = cache
        .rows
        .iter()
        .map(|row| match row {
            ListRow::Header {
                category, count, ..
            } => crate::ui_polish::group_header_height(ui, category, *count, content_width),
            ListRow::Event { index, title, .. } => {
                let badge_widths: Vec<f32> = badges
                    .get(*index)
                    .map(|row_badges| {
                        row_badges
                            .iter()
                            .map(|(text, color)| {
                                ui.painter()
                                    .layout_no_wrap(
                                        text.clone(),
                                        egui::TextStyle::Small.resolve(ui.style()),
                                        *color,
                                    )
                                    .size()
                                    .x
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let row_width = event_row_width(
                    (content_width
                        - crate::ui_polish::COLLAPSING_INDENT
                        - crate::ui_polish::SPACE_SM)
                        .max(24.0),
                    &badge_widths,
                    ui.spacing().item_spacing.x,
                );
                crate::ui_polish::text_list_row_height(ui, title.clone(), row_width, None)
                    .max(crate::ui_polish::row_height(ui))
            }
            ListRow::Empty => crate::ui_polish::row_height(ui) * 2.0,
            ListRow::Spacer => crate::game_profile::switcher_clearance(),
        })
        .collect();
    cache.heights = std::sync::Arc::new(heights);
    cache.height_key = Some(key);
}

fn display_title(event: &Event) -> String {
    crate::format::event_display_title(&event.id, &event.title, &event.message)
}

/// Full dialogue for the detail pane, shown once. Older imports can
/// carry the transcript only in `title`; newer ones carry it in
/// `message`. Either way the heading stays concise.
fn display_message(event: &Event) -> &str {
    if !event.message.trim().is_empty() {
        &event.message
    } else if display_title(event) != crate::format::event_title(event.title.trim()) {
        event.title.trim()
    } else {
        ""
    }
}

/// Width left for the title button beside an optional status badge.
/// The badge frame padding and the row item spacing must both be reserved:
/// under-reserving overflows the row, and an overflowing row inside the
/// sidebar scroll area expands the resizable panel frame, which egui
/// stores and re-applies wider on the next frame until the detail panel
/// is squeezed off-screen.
fn event_row_width(available: f32, badge_text_widths: &[f32], item_spacing: f32) -> f32 {
    let reserved: f32 = badge_text_widths
        .iter()
        .map(|text| text + crate::ui_polish::BADGE_HORIZONTAL_PADDING + item_spacing)
        .sum();
    (available - reserved).max(32.0)
}
/// Keep a full-width click target while the trailing spacer anchors text left.
fn event_row(
    ui: &mut egui::Ui,
    width: f32,
    selected: bool,
    title: &str,
    tooltip: &str,
    color: egui::Color32,
) -> egui::Response {
    crate::ui_polish::selectable_row_sized(
        ui,
        selected,
        RichText::new(title).color(color),
        tooltip,
        width,
        None,
    )
}
// Summarize saved evidence; queued radio messages must remain distinct from completed events.
fn event_badge(save: &serde_json::Value, id: &str) -> (String, egui::Color32) {
    let status = crate::saves::event_status(save, id);
    let (label, color) = match status {
        "Played" => ("Played", crate::ui_polish::GREEN()),
        "Recorded in PDA" => ("Recorded", crate::ui_polish::GREEN()),
        "Goal Completed" => ("Recorded", crate::ui_polish::GREEN()),
        "Queued on Radio" => ("Queued", crate::ui_polish::GOLD()),
        "Scheduled" => ("Scheduled", crate::ui_polish::GOLD()),
        "Not Tracked" => ("Unknown", crate::ui_polish::MUTED()),
        _ => ("Not Recorded", crate::ui_polish::RED()),
    };
    // Keep the status word beside the countdown: Queued and
    // Scheduled are different states and the badge must not
    // collapse them into a bare timer.
    let text = crate::saves::scheduled_remaining(save, id)
        .map(|seconds| {
            let seconds = seconds.ceil() as u64;
            let countdown = if seconds >= 3600 {
                format!("{}h {:02}m", seconds / 3600, seconds % 3600 / 60)
            } else if seconds >= 60 {
                format!("{}m {:02}s", seconds / 60, seconds % 60)
            } else {
                format!("{seconds}s")
            };
            format!("{label} \u{2013} {countdown}")
        })
        .unwrap_or_else(|| label.to_owned());
    (text, color)
}
// Presentation only: retain the source condition and saved-goal checks intact.
fn event_label(event: &Event) -> String {
    crate::identifiers::id_label(&display_title(event), &event.id)
}
fn goal_title(id: &str, events: &[Event]) -> String {
    if let Some(key) = id.strip_prefix("OnPlay") {
        return format!("Listen to {}", goal_title(key, events));
    }
    if crate::identifiers::prefer_ids() {
        return id.to_owned();
    }
    events
        .iter()
        .find(|e| e.id == id)
        .map(display_title)
        .unwrap_or_else(|| crate::companion_data::pretty(id))
}
fn friendly_condition(text: &str, events: &[Event]) -> String {
    let (body, delay) = text
        .split_once(" Then schedule after ")
        .unwrap_or((text, ""));
    let body = if let Some(keys) = body.strip_prefix("All prerequisite story goals completed: ") {
        format!(
            "Requires: {}",
            keys.trim_end_matches('.')
                .split(", ")
                .map(|id| goal_title(id, events))
                .collect::<Vec<_>>()
                .join(" + ")
        )
    } else if let Some(key) = body.strip_prefix("Story goal completed: ") {
        format!(
            "Complete: {}",
            goal_title(key.trim_end_matches('.'), events)
        )
    } else if let Some(tech) = body
        .strip_prefix("Add ")
        .and_then(|s| s.strip_suffix(" to inventory/equipment, or construct that TechType."))
    {
        format!("Obtain or build {tech}.")
    } else if body.starts_with("Authored interaction: serialized ") {
        // Component/field/path detail is raw serialized data;
        // it stays available under Technical Details.
        "Authored interaction.".to_string()
    } else if let Some(rest) = body.strip_prefix("Enter biome ID ") {
        // Older imports labelled the biome name string an ID.
        let (name, tail) = rest.split_once(';').unwrap_or((rest, ""));
        if name.chars().all(|c| c.is_ascii_digit()) {
            body.to_string()
        } else {
            format!(
                "Enter the {} biome{}",
                crate::companion_data::pretty(name.trim()),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(";{tail}")
                }
            )
        }
    } else {
        body.replace("TechType", "item")
    };
    let delay = delay
        .strip_suffix(" game-time seconds.")
        .and_then(|s| s.parse::<f64>().ok());
    if let Some(seconds) = delay {
        format!("{body}, after {}", crate::format::duration_seconds(seconds))
    } else if delay.is_none() && text.contains(" Then schedule after ") {
        text.to_string()
    } else {
        body
    }
}
fn friendly_effect(text: &str, events: &[Event]) -> String {
    if text.starts_with("Radio goal: ") && text.contains(" Playback goal: ") {
        return "Makes this message available on the radio.".into();
    }
    for (prefix, label) in [
        ("Add the PDA log entry ", "Adds PDA Log Entry"),
        ("Add PDA log entry ", "Adds PDA Log Entry"),
        ("Add encyclopedia entry ", "Adds Encyclopedia Entry"),
        ("Trigger contact call ", "Triggers Call"),
        ("Queue radio entry ", "Queues Radio Entry"),
    ] {
        if let Some(id) = text.strip_prefix(prefix).and_then(|s| s.strip_suffix('.')) {
            return format!("{label}: {}", goal_title(id, events));
        }
    }
    if let Some(id) = text
        .strip_prefix("Complete story goal ")
        .and_then(|s| s.strip_suffix('.'))
    {
        return format!("Completes: {}", goal_title(id, events));
    }
    // Mode 0 (Locked) only reveals the blueprint as locked in
    // the PDA at zero progress; it grants neither the blueprint
    // nor fragment progress. Older imports used other phrases for
    // the same mode, including one that wrongly implied progress.
    for prefix in [
        "Reveal locked blueprint in PDA: ",
        "Add blueprint to PDA list: ",
        "Add scanner blueprint progress/unlockable: ",
    ] {
        if let Some(name) = text.strip_prefix(prefix) {
            return format!("Reveals locked blueprint: {name}");
        }
    }
    for prefix in ["Unlock blueprint: ", "Make blueprint available: "] {
        if let Some(name) = text.strip_prefix(prefix) {
            return format!("Unlocks blueprint: {name}");
        }
    }
    text.to_owned()
}
fn section(ui: &mut egui::Ui, title: &str, body: &str) {
    crate::ui_polish::section(ui, title, body);
}

pub(crate) fn load_document(data_dir: &Path) -> Result<Document, String> {
    let path = data_dir.join("events.json");
    let metadata =
        std::fs::metadata(&path).map_err(|_| "Events have not been imported yet.".to_string())?;
    if metadata.len() > 32 * 1024 * 1024 {
        return Err("Event data is too large. Import it again.".into());
    }
    let root = data_dir
        .canonicalize()
        .map_err(|e| format!("Cannot open event data: {e}"))?;
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("Cannot open event data: {e}"))?;
    if !canonical.starts_with(root) {
        return Err("Event data must be inside the imported data folder.".into());
    }
    let mut document: Document = serde_json::from_slice(
        &std::fs::read(canonical).map_err(|e| format!("Cannot read events: {e}"))?,
    )
    .map_err(|e| format!("Cannot read event records: {e}. Import events again."))?;
    if document.schema_version != 1 {
        return Err("This event data version is unsupported. Import events again.".into());
    }
    // Older imports could publish one blank record for unset serialized
    // StoryGoal fields, notably data box onUseGoal values. That is not an
    // event and must not make every valid record unavailable. Genuinely
    // duplicate or malformed named records are still rejected below.
    document.events.retain(|event| !event.id.trim().is_empty());
    // Audio links live in the audio section's owned index; event
    // entries themselves carry no audio fields in format v2.
    #[derive(Deserialize, Default)]
    struct AudioIndex {
        #[serde(default)]
        tracks: BTreeMap<String, AudioRow>,
        #[serde(default)]
        extra_events: Vec<Event>,
        #[serde(default)]
        media_version: u32,
    }
    #[derive(Deserialize, Default)]
    struct AudioRow {
        #[serde(default)]
        audio: Vec<crate::audio::Track>,
        #[serde(default)]
        unavailable_audio: Vec<String>,
    }
    if let Ok(bytes) = std::fs::read(data_dir.join("event-audio.json"))
        && bytes.len() <= 64 * 1024 * 1024
        && let Ok(index) = serde_json::from_slice::<AudioIndex>(&bytes)
    {
        let existing: HashSet<String> = document
            .events
            .iter()
            .map(|event| event.id.clone())
            .collect();
        document.events.extend(
            index
                .extra_events
                .into_iter()
                .filter(|event| !existing.contains(&event.id)),
        );
        for event in &mut document.events {
            if let Some(row) = index.tracks.get(&event.id) {
                event.audio = row.audio.clone();
                event.unavailable_audio = row.unavailable_audio.clone();
            }
        }
        document.media_version = index.media_version;
    }
    for event in &mut document.events {
        if event.title.trim().is_empty() {
            event.title = crate::companion_data::pretty(&event.id);
        }
    }
    if document.events.is_empty() || document.events.len() > 20_000 {
        return Err("Event data contains no records or too many records.".into());
    }
    let mut ids = HashSet::new();
    for event in &document.events {
        if event.id.trim().is_empty()
            || event.title.trim().is_empty()
            || event.category.trim().is_empty()
            || !ids.insert(&event.id)
            || event
                .delay_seconds
                .is_some_and(|v| !v.is_finite() || v < 0.0)
        {
            return Err(
                "Event data contains invalid or duplicate records. Import events again.".into(),
            );
        }
    }
    Ok(document)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Document {
        serde_json::from_str(r#"{"schema_version":1,"events":[{"id":"signal","title":"Arrival","category":"Radio","message":"A transmission","trigger":"Reach goal-a","conditions":["Have a receiver"],"effects":["Unlock destination"]},{"id":"timer","title":"Countdown","category":"Story Goals","trigger":"Complete signal","delay_seconds":120},{"id":"placeholder","title":"Test Radio","category":"Radio","message":"","placeholder":true}]}"#).unwrap()
    }
    #[test]
    fn event_list_titles_share_a_left_edge_in_full_width_rows() {
        let ctx = egui::Context::default();
        let mut bounds = Vec::new();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for title in ["Short", "A much longer event title"] {
                    bounds
                        .push(event_row(ui, 300.0, false, title, title, egui::Color32::WHITE).rect);
                }
            });
        });
        let positions: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text)
                    if ["Short", "A much longer event title"].contains(&text.galley.text()) =>
                {
                    Some(text.pos.x)
                }
                _ => None,
            })
            .collect();
        assert_eq!(positions.len(), 2);
        assert!((positions[0] - positions[1]).abs() < 0.1);
        assert!(positions[0] < bounds[0].left() + 15.0);
        assert!(bounds.iter().all(|rect| rect.width() >= 299.0));
    }

    #[test]
    fn long_event_names_with_badges_do_not_expand_sidebar_over_detail() {
        // Regression: badge rows overflowed the sidebar by the badge padding
        // plus item spacing, the panel frame expanded to the content width,
        // and egui stored that wider rect for the next frame, pushing the
        // detail panel off-screen (black) within a few frames.
        assert_eq!(
            event_row_width(306.0, &[53.2], 8.0),
            306.0 - 53.2 - 14.0 - 8.0
        );
        assert_eq!(event_row_width(306.0, &[], 8.0), 306.0);
        assert_eq!(event_row_width(40.0, &[100.0], 8.0), 32.0);
        // Two save-status badges reserve both pills.
        assert_eq!(
            event_row_width(306.0, &[40.0, 53.2], 8.0),
            306.0 - 40.0 - 53.2 - 28.0 - 16.0
        );
        let mut app = Events::new(PathBuf::from("/no-events"));
        let mut events = String::new();
        for i in 0..30 {
            events.push_str(&format!(
                r#"{{"id":"e{i}","title":"A very long event name number {i} that keeps going and going with lots of words","category":"Radio messages and story events","message":"hello"}},"#
            ));
        }
        events.pop();
        app.document = Some(
            serde_json::from_str(&format!(r#"{{"schema_version":1,"events":[{events}]}}"#))
                .unwrap(),
        );
        app.error = None;
        app.selected = Some(0);
        // A loaded save adds a status badge beside every name.
        app.save = Some(std::sync::Arc::new(serde_json::json!({})));
        let ctx = egui::Context::default();
        for _ in 0..5 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 750.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    app.ui(ctx);
                },
            );
            let detail_x = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "hello" => Some(text.pos.x),
                    _ => None,
                })
                .expect("detail message is rendered");
            // Sidebar is 340 wide by default; detail must stay beside it,
            // not drift right frame after frame.
            assert!(detail_x < 420.0, "detail panel pushed to x={detail_x}");
        }
    }
    #[test]
    fn event_sidebar_can_be_dragged_narrower_without_content_expanding_it() {
        let mut app = Events::new(PathBuf::from("/no-events"));
        let mut events = String::new();
        for i in 0..30 {
            events.push_str(&format!(
                r#"{{"id":"e{i}","title":"A very long event name number {i} that keeps going and going with lots of words","category":"Radio messages and story events with a long category name","message":"hello"}},"#
            ));
        }
        events.pop();
        app.document = Some(
            serde_json::from_str(&format!(r#"{{"schema_version":1,"events":[{events}]}}"#))
                .unwrap(),
        );
        app.error = None;
        app.selected = Some(0);
        app.save = Some(std::sync::Arc::new(serde_json::json!({})));
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 26.0);
        let frame = |app: &mut Events, events: Vec<egui::Event>| {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 750.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.ui(ctx);
                },
            );
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "hello" => Some(text.pos.x),
                    _ => None,
                })
                .expect("detail message is rendered")
        };
        let before = frame(&mut app, Vec::new());
        // Drag the sidebar divider from its default edge to well past
        // the minimum width; the panel should shrink to the minimum
        // and stay there instead of content expanding it back.
        let start = egui::pos2(before - 12.0, 375.0);
        let end = egui::pos2(120.0, 375.0);
        frame(&mut app, vec![egui::Event::PointerMoved(start)]);
        frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(&mut app, vec![egui::Event::PointerMoved(end)]);
        frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let mut after = 0.0;
        for _ in 0..5 {
            after = frame(&mut app, Vec::new());
        }
        assert!(
            after < before - 40.0,
            "sidebar did not shrink when dragged: detail x {before} -> {after}"
        );
        assert!(
            after < crate::ui_polish::LIST_SIDEBAR.min + 60.0,
            "sidebar expanded back over detail: detail x={after}"
        );
    }
    #[test]
    fn message_paragraphs_are_left_aligned() {
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                section(ui, "Message", "First line\nA shorter line");
            });
        });
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().starts_with("First line") => {
                    Some(text)
                }
                _ => None,
            })
            .expect("message is rendered");
        assert_eq!(text.galley.job.halign, egui::Align::Min);
    }
    #[test]
    fn conditions_render_once_with_save_evidence() {
        let mut app = Events::new(std::env::temp_dir().join("atlas-no-event-fixtures"));
        let mut document = sample();
        document.presentation_version = 2;
        document.events[0].conditions=vec!["All prerequisite story goals completed: GoalA, GoalB. Then schedule after 10 game-time seconds.".into()];
        app.document = Some(document);
        app.selected = Some(0);
        app.save = Some(std::sync::Arc::new(
            serde_json::json!({"completed_goals":["GoalA"],"pending_radio":["signal"]}),
        ));
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            labels
                .iter()
                .filter(|label| **label == "Conditions")
                .count(),
            1
        );
        assert!(!labels.contains(&"Conditions and Prerequisites"));
        assert!(labels.contains(&"Met"));
        assert!(labels.contains(&"Unmet"));
        assert_eq!(
            event_badge(app.save.as_ref().unwrap(), "signal").0,
            "Queued"
        );
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_radio_and_world_events_render_at_large_text_size() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        if !root.join("events.json").is_file() {
            return;
        }
        let mut app = Events::new(root);
        assert!(app.error.is_none(), "{:?}", app.error);
        let document = app.document.as_ref().unwrap();
        assert!(
            document
                .events
                .iter()
                .any(|e| e.category == "Radio" && !e.message.is_empty())
        );
        app.selected = document
            .events
            .iter()
            .position(|e| e.id == "world:aurora-explosion");
        assert!(app.selected.is_some());
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 22.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 850.0),
                )),
                ..Default::default()
            },
            |ctx| {
                app.ui(ctx);
            },
        );
        assert!(output.shapes.iter().any(|shape|matches!(&shape.shape,egui::Shape::Text(text) if text.galley.job.text == "Aurora Explosion")));
    }
    #[test]
    fn legacy_explanations_and_coverage_are_not_displayed() {
        let mut app = Events::new(PathBuf::from("/no-events"));
        app.document=Some(serde_json::from_str(r#"{"schema_version":1,"coverage":"LEGACY_COVERAGE","limitations":["LEGACY_LIMIT"],"events":[{"id":"a","title":"A","category":"Radio","reason":"LEGACY_EXPLANATION","trigger":"Reach the signal"}]}"#).unwrap());
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        for shape in output.shapes {
            if let egui::Shape::Text(text) = shape.shape {
                assert!(!text.galley.text().contains("LEGACY_"));
                assert!(!text.galley.text().contains("Coverage limits"));
            }
        }
    }
    #[test]
    fn search_includes_conditions_effects_and_transcript() {
        let mut app = Events::new(PathBuf::from("/no-events"));
        app.document = Some(sample());
        app.ensure_prepared();
        let indices = |app: &Events| {
            app.list_cache
                .as_ref()
                .unwrap()
                .rows
                .iter()
                .filter_map(|row| match row {
                    ListRow::Event { index, .. } => Some(*index),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        for query in ["receiver", "destination", "transmission", "goal-a"] {
            app.ensure_list(query);
            assert_eq!(indices(&app), vec![0], "{query}");
        }
        app.ensure_list("unavailable");
        assert!(indices(&app).is_empty());
        app.ensure_list("story");
        assert_eq!(indices(&app), vec![1]);
        app.ensure_list("radio");
        assert_eq!(indices(&app), vec![0, 2]);
        // Every event shows by default, placeholder metadata included:
        // there is no only-unused filter to narrow the list.
        app.ensure_list("");
        assert_eq!(indices(&app), vec![0, 2, 1]);
    }
    #[test]
    fn synthetic_below_zero_list_virtualises_and_caches() {
        let mut app = Events::new(PathBuf::from("/no-events"));
        let mut events = String::new();
        for i in 0..1200 {
            let category = ["Telepathy", "Radio", "Story Goals"][i % 3];
            events.push_str(&format!(
                r#"{{"id":"Call_Alan_PrecursorArtifact_found{i}","title":"First dialogue line {i}\nSecond dialogue line {i}","category":"{category}","message":"First dialogue line {i}\nSecond dialogue line {i} uniquephrase{i}"}},"#
            ));
        }
        events.pop();
        app.document = Some(
            serde_json::from_str(&format!(r#"{{"schema_version":1,"events":[{events}]}}"#))
                .unwrap(),
        );
        app.error = None;
        app.selected = Some(3);
        app.save = Some(std::sync::Arc::new(serde_json::json!({
            "completed_goals": ["OnPlayCall_Alan_PrecursorArtifact_found3"]
        })));
        let ctx = egui::Context::default();
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 850.0),
            )),
            ..Default::default()
        };
        let started = std::time::Instant::now();
        let mut output = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        for _ in 0..20 {
            output = ctx.run(input(), |ctx| {
                app.ui(ctx);
            });
        }
        eprintln!(
            "synthetic 1200-event Events UI: 21 frames in {:?}",
            started.elapsed()
        );
        let cache = app.list_cache.as_ref().unwrap();
        assert_eq!(cache.matching, 1200);
        // 1,200 event rows, three category headers and the final
        // spacer. There is no empty-state row when events match.
        assert_eq!(cache.rows.len(), 1204);
        assert_eq!(
            cache
                .rows
                .iter()
                .filter(|row| matches!(row, ListRow::Event { .. }))
                .count(),
            1200
        );
        assert_eq!(
            cache
                .rows
                .iter()
                .filter(|row| matches!(row, ListRow::Header { .. }))
                .count(),
            3
        );
        assert!(matches!(cache.rows.last(), Some(ListRow::Spacer)));
        assert_eq!(cache.heights.len(), cache.rows.len());
        assert!(cache.heights.iter().all(|height| *height < 120.0));
        let laid_out_titles = output
            .shapes
            .iter()
            .filter(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text().starts_with("Call Alan Precursor Artifact found"))
            })
            .count();
        assert!(
            laid_out_titles < 80,
            "virtualised list laid out {laid_out_titles} event titles"
        );
        assert_eq!(app.selected, Some(3));
        let rows_before = cache.rows.clone();
        let _ = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        assert!(std::sync::Arc::ptr_eq(
            &rows_before,
            &app.list_cache.as_ref().unwrap().rows
        ));
        // Full dialogue remains searchable even though rows are concise.
        app.search = "uniquephrase1199".into();
        let _ = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        let _ = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        assert_eq!(app.list_cache.as_ref().unwrap().matching, 1);
        // Collapse state is honoured by the cached flattened rows.
        app.search.clear();
        app.closed.insert("Telepathy".into());
        let _ = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        let _ = ctx.run(input(), |ctx| {
            app.ui(ctx);
        });
        let cache = app.list_cache.as_ref().unwrap();
        assert_eq!(cache.matching, 1200);
        // Collapsing Telepathy keeps its 400 rows in the cache
        // at zero animated height, so the shrink can animate.
        assert_eq!(cache.rows.len(), 1204);
    }
    #[test]
    fn missing_data_and_selected_details_render() {
        let ctx = egui::Context::default();
        ctx.style_mut(|style| {
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(26.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(26.0));
        });
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1100.0, 750.0),
            )),
            ..Default::default()
        };
        let mut view = Events::new(std::env::temp_dir().join("atlas-nonexistent-events-test"));
        let _ = ctx.run(input(), |ctx| {
            assert!(!view.ui(ctx));
        });
        view.document = Some(sample());
        view.error = None;
        view.selected = Some(0);
        let output = ctx.run(input(), |ctx| {
            assert!(!view.ui(ctx));
        });
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text().contains("A transmission"))
        }), "Selected message must be visible in the event details");
        view.search = "not present".into();
        let _ = ctx.run(input(), |ctx| {
            assert!(!view.ui(ctx));
        });
    }
    #[test]
    fn load_document_discards_legacy_blank_goal_record() {
        let directory = std::env::temp_dir().join(format!(
            "atlas-event-blank-goal-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("events.json"),
            r#"{"schema_version":1,"events":[{"id":"","title":"","category":"Story Goals","effects":["Add the PDA log entry ."]},{"id":"real","title":"","category":"Story Goals"}]}"#,
        )
        .unwrap();
        let document = load_document(&directory).unwrap();
        assert_eq!(document.events.len(), 1);
        assert_eq!(document.events[0].id, "real");
        assert_eq!(document.events[0].title, "Real");
        assert_eq!(document.events[0].category, "Story Goals");
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn events_load_automatically_without_refresh_button() {
        let directory = std::env::temp_dir().join(format!(
            "atlas-event-no-refresh-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("events.json"),
            r#"{"schema_version":1,"media_version":1,"events":[{"id":"signal","title":"Arrival","category":"Radio","message":"A transmission"}]}"#,
        )
        .unwrap();
        let mut app = Events::new_lazy(directory.clone());
        assert!(app.document.is_none());
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 16.0);
        let mut import = true;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100.0, 750.0),
                )),
                ..Default::default()
            },
            |ctx| {
                import = app.ui(ctx);
            },
        );
        assert!(!import);
        assert_eq!(app.document.as_ref().unwrap().events.len(), 1);
        let labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(!labels.contains(&"Refresh Events"), "{labels:?}");
        assert!(labels.contains(&"Arrival"), "{labels:?}");
        assert!(
            labels
                .iter()
                .any(|label| label.contains("Search events, messages or triggers")),
            "{labels:?}"
        );
        std::fs::remove_dir_all(directory).unwrap();
    }
    #[test]
    fn reload_rejects_duplicate_ids_and_recovers_from_bad_import() {
        let directory = std::env::temp_dir().join(format!(
            "atlas-event-ui-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let file = directory.join("events.json");
        let valid = r#"{"schema_version":1,"coverage":"Local records","events":[{"id":"a","title":"A","category":"Radio"}]}"#;
        std::fs::write(&file, valid).unwrap();
        let mut view = Events::new(directory.clone());
        assert_eq!(view.document.as_ref().unwrap().events.len(), 1);
        view.selected = Some(0);
        std::fs::write(&file, r#"{"schema_version":1,"events":[{"id":"a","title":"A","category":"Radio"},{"id":"a","title":"B","category":"Story"}]}"#).unwrap();
        view.reload();
        assert!(view.document.is_none());
        assert!(view.selected.is_none());
        assert!(view.error.as_ref().unwrap().contains("duplicate"));
        std::fs::write(&file, valid).unwrap();
        view.reload();
        assert!(view.document.is_some());
        assert!(view.error.is_none());
        std::fs::remove_dir_all(directory).unwrap();
    }
}
