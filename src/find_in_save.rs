//! Find in Save: a Map-only popup for the loaded save, separate
//! from global Search. The top panel holds loaded-slot types and
//! individual saved objects/structures/signals; the bottom panel
//! holds storage contents ("where did I put X"). The index is
//! built lazily on first open and cached against the immutable
//! save snapshot identity, so a mature save's thousands of
//! instances are indexed once per load/refresh, never per frame.

use crate::map_screen::{Atlas, NavState, Pick};
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Panel {
    #[default]
    Save,
    Contents,
}

impl Panel {
    fn label(self) -> &'static str {
        match self {
            Self::Save => "Save Data",
            Self::Contents => "Contents",
        }
    }
    fn index(self) -> usize {
        match self {
            Self::Save => 0,
            Self::Contents => 1,
        }
    }
    fn other(self) -> Self {
        match self {
            Self::Save => Self::Contents,
            Self::Contents => Self::Save,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Host {
    Structure(usize),
    Object(usize),
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    LoadedType {
        key: String,
        label: String,
        first: Option<usize>,
    },
    Object(usize),
    Structure(usize),
    Signal(usize),
    Contents {
        host: Option<Host>,
        item_id: String,
    },
}

#[derive(Clone, Debug)]
struct Entry {
    title: String,
    breadcrumb: String,
    group: String,
    count: Option<usize>,
    title_lower: String,
    haystack: String,
    target: Target,
}

impl Entry {
    fn new(
        title: String,
        breadcrumb: String,
        group: String,
        count: Option<usize>,
        extra: &str,
        target: Target,
    ) -> Self {
        let title_lower = title.to_lowercase();
        let haystack = format!(
            "{}\n{}\n{}\n{}",
            title_lower,
            breadcrumb.to_lowercase(),
            group.to_lowercase(),
            extra.to_lowercase()
        );
        Self {
            title,
            breadcrumb,
            group,
            count,
            title_lower,
            haystack,
            target,
        }
    }
}

/// Identity of everything the index was built from. A new save
/// snapshot (load or refresh) is a new Arc; naming mode changes
/// loaded-type labels.
#[derive(Clone, PartialEq)]
struct BuiltKey {
    save_ptr: usize,
    name_mode: u8,
    structures: usize,
    signals: usize,
    objects: usize,
    loaded_types: usize,
}

type SplitResults = std::sync::Arc<(Vec<Entry>, Vec<Entry>)>;

#[derive(Default)]
pub(crate) struct FindInSave {
    pub(crate) open: bool,
    query: String,
    focused: Panel,
    selected: [usize; 2],
    entries: (Vec<Entry>, Vec<Entry>),
    built: Option<BuiltKey>,
    generation: u64,
    results_cache: Option<(String, u64, SplitResults)>,
    focus_pending: bool,
    scroll_pending: [bool; 2],
    icon: Option<egui::TextureHandle>,
}

impl FindInSave {
    pub(crate) fn toggle(&mut self) {
        if self.open {
            self.open = false;
        } else {
            self.open = true;
            self.query.clear();
            self.focused = Panel::Save;
            self.selected = [0, 0];
            self.focus_pending = true;
            self.scroll_pending = [true, true];
        }
    }

    /// Escape closes the popup before the Map screen can consume
    /// it for panels or deselection. Called at the top of the Map
    /// frame, mirroring global Search.
    pub(crate) fn close_on_escape(&mut self, ctx: &egui::Context) -> bool {
        if self.open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.open = false;
            true
        } else {
            false
        }
    }

    fn ensure_index(&mut self, atlas: &Atlas) {
        let Some(save) = &atlas.save else {
            self.entries = (Vec::new(), Vec::new());
            self.built = None;
            return;
        };
        let key = BuiltKey {
            save_ptr: std::sync::Arc::as_ptr(save) as usize,
            name_mode: atlas.loaded_name_mode,
            structures: atlas.save_map.structures.len(),
            signals: atlas.save_map.signals.len(),
            objects: atlas.save_map.objects.len(),
            loaded_types: atlas.loaded_groups.values().map(|types| types.len()).sum(),
        };
        if self.built.as_ref() == Some(&key) {
            return;
        }
        self.entries = build_index(atlas);
        self.built = Some(key);
        self.generation = self.generation.wrapping_add(1);
    }

    fn results(&mut self) -> SplitResults {
        let key = (self.query.clone(), self.generation);
        if let Some((query, generation, cached)) = &self.results_cache
            && *query == key.0
            && *generation == key.1
        {
            return cached.clone();
        }
        let ranked = std::sync::Arc::new((
            rank(&self.entries.0, &self.query),
            rank(&self.entries.1, &self.query),
        ));
        self.results_cache = Some((key.0, key.1, ranked.clone()));
        ranked
    }

    /// Floating Find button at the top right of the Map viewport,
    /// in the same pill style as the bottom-right legend buttons.
    /// Only drawn with a loaded save.
    pub(crate) fn button_ui(&mut self, ctx: &egui::Context, rect: egui::Rect, save_loaded: bool) {
        if !save_loaded {
            self.open = false;
            return;
        }
        if self.icon.is_none() {
            let decoded = image::load_from_memory(include_bytes!("../assets/find-in-save.png"))
                .map(|image| image.to_rgba8())
                .unwrap_or_default();
            let (width, height) = decoded.dimensions();
            let mut pixels = decoded.into_raw();
            // Colour-mask: keep alpha, force white so the
            // draw-time tint is exactly the theme colour.
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[0] = 255;
                pixel[1] = 255;
                pixel[2] = 255;
            }
            self.icon = Some(ctx.load_texture(
                "find-in-save-icon",
                egui::ColorImage::from_rgba_unmultiplied(
                    [width.max(1) as usize, height.max(1) as usize],
                    &pixels,
                ),
                egui::TextureOptions::LINEAR,
            ));
        }
        const BUTTON: f32 = 32.0;
        const PADDING: f32 = 5.0;
        const MARGIN: f32 = 12.0;
        let size = egui::Vec2::splat(BUTTON + PADDING * 2.0);
        let outer_min = egui::pos2(
            (rect.right() - MARGIN - size.x).max(rect.left()),
            rect.top() + MARGIN,
        );
        let outer = egui::Rect::from_min_size(outer_min, size);
        let button = egui::Rect::from_min_size(
            outer_min + egui::Vec2::splat(PADDING),
            egui::Vec2::splat(BUTTON),
        );
        let icon = self.icon.clone().unwrap();
        let open = self.open;
        let mut clicked = false;
        egui::Area::new(egui::Id::new("map-find-in-save-button"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(outer_min)
            .default_size(size)
            .fade_in(false)
            .interactable(true)
            .show(ctx, |ui| {
                ui.allocate_exact_size(size, egui::Sense::hover());
                let painter = ui.painter();
                let outer_radius = size.y / 2.0;
                painter.rect_filled(
                    outer.translate(egui::Vec2::new(0.0, 3.0)),
                    outer_radius,
                    egui::Color32::from_black_alpha(90),
                );
                painter.rect_filled(outer, outer_radius, crate::ui_polish::WINDOW_FILL());
                painter.rect_stroke(
                    outer,
                    outer_radius,
                    egui::Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()),
                    egui::StrokeKind::Inside,
                );
                let response = ui.interact(
                    button,
                    egui::Id::new("map-find-in-save"),
                    egui::Sense::click(),
                );
                if response.clicked() {
                    clicked = true;
                }
                let hovered = response.hovered();
                if hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                painter.rect_filled(
                    button,
                    outer_radius - PADDING,
                    if open {
                        crate::ui_polish::SELECTED_FILL()
                    } else if hovered {
                        crate::ui_polish::WIDGET_HOVER_FILL()
                    } else {
                        crate::ui_polish::WIDGET_FILL()
                    },
                );
                painter.image(
                    icon.id(),
                    button.shrink(6.0),
                    egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                    if open {
                        crate::ui_polish::ACCENT()
                    } else {
                        crate::ui_polish::TEXT()
                    },
                );
                if open {
                    painter.rect_stroke(
                        button.expand(2.0),
                        outer_radius - PADDING + 2.0,
                        egui::Stroke::new(1.5_f32, crate::ui_polish::ACCENT()),
                        egui::StrokeKind::Middle,
                    );
                }
                response.hover_text_once("Find in Save".to_owned());
            });
        if clicked {
            self.toggle();
        }
    }

    /// Draw the popup when open. Activation mutates the Map
    /// directly and closes the popup, like a regular map-object
    /// result in global Search.
    pub(crate) fn ui(&mut self, atlas: &mut Atlas, ctx: &egui::Context) {
        if !self.open {
            return;
        }
        if atlas.save.is_none() {
            self.open = false;
            return;
        }
        self.ensure_index(atlas);
        let results = self.results();
        for (index, list) in [&results.0, &results.1].into_iter().enumerate() {
            self.selected[index] = self.selected[index].min(list.len().saturating_sub(1));
        }
        // Keyboard first, before the text field can consume it:
        // Tab switches panel, arrows and Enter act on the focused
        // panel, typing still reaches the query field.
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
            Panel::Save => results.0.len(),
            Panel::Contents => results.1.len(),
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
                Panel::Save => &results.0,
                Panel::Contents => &results.1,
            };
            if let Some(entry) = list.get(self.selected[focused.index()]) {
                activate = Some(entry.clone());
            }
        }
        let screen = ctx.content_rect();
        let width = (screen.width() * 0.9).min(760.0);
        let height = (screen.height() * 0.85).min(600.0);
        let mut clicked: Option<(Panel, Entry)> = None;
        crate::ui_polish::dialog_window(
            ctx,
            "Find in Save",
            None,
            crate::ui_polish::DialogOptions::default()
                .anchor_center()
                .hide_title_bar()
                .fixed_size([width, height]),
            |ui| {
                ui.set_width(width - 16.0);
                let query_before = self.query.clone();
                let field =
                    crate::ui_polish::search_field_clear_only(ui, &mut self.query, "Find in Save");
                if self.focus_pending {
                    field.request_focus();
                    self.focus_pending = false;
                }
                if field.changed() || self.query != query_before {
                    self.selected = [0, 0];
                    self.scroll_pending = [true, true];
                }
                ui.add_space(crate::ui_polish::SPACE_SM);
                let gap = crate::ui_polish::SPACE_SM;
                let panel_height = ((ui.available_height() - gap) / 2.0).max(0.0);
                for panel in [Panel::Save, Panel::Contents] {
                    if panel == Panel::Contents {
                        ui.add_space(gap);
                    }
                    let list = match panel {
                        Panel::Save => &results.0,
                        Panel::Contents => &results.1,
                    };
                    let panel_focused = self.focused == panel;
                    crate::ui_polish::exact_height_row(
                        ui,
                        ("find-in-save-panel", panel.label()),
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
                                        egui::RichText::new(panel.label())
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
                                    self.focused = panel;
                                }
                                if list.is_empty() {
                                    ui.weak("No matching results.");
                                    return;
                                }
                                let heights: Vec<f32> = list
                                    .iter()
                                    .map(|entry| row_height(ui, entry))
                                    .collect();
                                let selected = self.selected[panel.index()];
                                let scroll_offset = if self.scroll_pending[panel.index()] {
                                    self.scroll_pending[panel.index()] = false;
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
                                    ("find-in-save-results", panel.label()),
                                    &heights,
                                    scroll_offset,
                                    |ui, range| {
                                        for index in range {
                                            crate::ui_polish::exact_height_row(
                                                ui,
                                                ("find-in-save-row", panel.label(), index),
                                                heights[index],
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
                                                            .fill(crate::ui_polish::WIDGET_FILL())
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
                                                            ui.vertical(|ui| {
                                                                ui.horizontal_wrapped(|ui| {
                                                                    ui.label(
                                                                        egui::RichText::new(
                                                                            &entry.title,
                                                                        )
                                                                        .strong(),
                                                                    );
                                                                    crate::ui_polish::badge(
                                                                        ui,
                                                                        "Save",
                                                                        crate::ui_polish::MUTED(),
                                                                    );
                                                                    if let Some(count) =
                                                                        entry.count
                                                                    {
                                                                        crate::ui_polish::badge(
                                                                            ui,
                                                                            &format!("×{count}"),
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
                                                                        crate::ui_polish::MUTED(
                                                                        ),
                                                                    ),
                                                                );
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
                                                        clicked = Some((panel, entry.clone()));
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
        if let Some((panel, entry)) = clicked {
            self.focused = panel;
            activate = Some(entry);
        }
        if let Some(entry) = activate {
            self.open = false;
            activate_entry(atlas, &entry);
        }
    }
}

fn row_height(ui: &egui::Ui, entry: &Entry) -> f32 {
    let width = (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET - 12.0).max(24.0);
    let body = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::TextStyle::Small.resolve(ui.style());
    let painter = ui.painter();
    let title = painter
        .layout(entry.title.clone(), body, egui::Color32::WHITE, width)
        .size()
        .y;
    let breadcrumb = painter
        .layout(entry.breadcrumb.clone(), small, egui::Color32::WHITE, width)
        .size()
        .y;
    12.0 + title + ui.spacing().item_spacing.y + breadcrumb + 2.0
}

/// Ranked matches, uncapped: exact title first, then score, then
/// group, then title, so grouped results stay together.
fn rank(entries: &[Entry], query: &str) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    let mut scored: Vec<(i64, &Entry)> = entries
        .iter()
        .filter_map(|entry| score(entry, &query).map(|score| (score, entry)))
        .collect();
    scored.sort_by(|(a_score, a), (b_score, b)| {
        b_score
            .cmp(a_score)
            .then_with(|| a.group.cmp(&b.group))
            .then_with(|| a.title_lower.cmp(&b.title_lower))
            .then_with(|| a.breadcrumb.cmp(&b.breadcrumb))
    });
    scored.into_iter().map(|(_, entry)| entry.clone()).collect()
}

fn score(entry: &Entry, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let mut total = 0i64;
    for token in query.split_whitespace() {
        total += token_score(entry, token)?;
    }
    if entry.title_lower == query {
        total += 1000;
    } else if entry.title_lower.starts_with(query) {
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

fn text(value: &serde_json::Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn breadcrumb(parts: &[&str]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn build_index(atlas: &Atlas) -> (Vec<Entry>, Vec<Entry>) {
    let mut top = Vec::new();
    let mut contents = Vec::new();
    let Some(save) = &atlas.save else {
        return (top, contents);
    };

    // Owner labels for grouping individual objects and contents
    // by base/vehicle/lifepod.
    let mut owner_labels: HashMap<String, String> = HashMap::new();
    for structure in &atlas.save_map.structures {
        if !structure.id.is_empty() {
            owner_labels.insert(structure.id.clone(), structure.label.clone());
        }
    }
    for object in &atlas.save_map.objects {
        if !object.id.is_empty() {
            let label = object
                .custom_name
                .clone()
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| object.name.clone());
            owner_labels.entry(object.id.clone()).or_insert(label);
        }
    }
    let owner_label = |owner_id: Option<&str>| -> Option<String> {
        owner_id.and_then(|id| owner_labels.get(id).cloned())
    };

    // Loaded-slot types, plain name with count, grouped by
    // category. These used to be global Search actions.
    for (category, types) in &atlas.loaded_groups {
        for (key, (label, count)) in types {
            top.push(Entry::new(
                label.clone(),
                breadcrumb(&["Map", "Save Data", "Loaded Slots", category]),
                format!("Loaded Slots -> {category}"),
                Some(*count),
                key,
                Target::LoadedType {
                    key: key.clone(),
                    label: label.clone(),
                    first: atlas
                        .loaded_indices
                        .get(key)
                        .and_then(|indices| indices.first().copied()),
                },
            ));
        }
    }

    // Structures: bases, vehicles, lifepod.
    for (index, structure) in atlas.save_map.structures.iter().enumerate() {
        let group = match structure.kind.as_str() {
            "Base" => "Bases",
            "Lifepod" => "Lifepod",
            _ => "Vehicles",
        };
        top.push(Entry::new(
            structure.label.clone(),
            breadcrumb(&["Map", "Save Data", group, &structure.label]),
            group.to_owned(),
            None,
            &format!("{} {}", structure.kind, structure.tech),
            Target::Structure(index),
        ));
    }

    // Signals.
    for (index, signal) in atlas.save_map.signals.iter().enumerate() {
        let name = signal
            .custom_name
            .clone()
            .unwrap_or_else(|| signal.label.clone());
        top.push(Entry::new(
            name.clone(),
            breadcrumb(&["Map", "Save Data", "Signals", &name]),
            "Signals".into(),
            None,
            &signal.ping_type,
            Target::Signal(index),
        ));
    }

    // Individual regular objects: storage, built pieces and
    // other constructed objects. Structures and player get their
    // own entries; container sub-hosts belong to their host
    // piece and never list separately.
    let structure_ids: BTreeSet<&str> = atlas
        .save_map
        .structures
        .iter()
        .map(|structure| structure.id.as_str())
        .collect();
    let objects_by_index: HashMap<usize, &crate::save_map::SaveObject> = atlas
        .save_map
        .objects
        .iter()
        .map(|object| (object.index, object))
        .collect();
    let mut player_index = None;
    for &index in &atlas.save_regular_indices {
        let Some(object) = objects_by_index.get(&index).copied() else {
            continue;
        };
        if object.category == "Player" || object.kind == "Player" {
            player_index = Some(index);
            continue;
        }
        if structure_ids.contains(object.id.as_str())
            || atlas.save_map.is_container_subhost(&object.id)
            || !object.active
        {
            continue;
        }
        let title = object
            .custom_name
            .clone()
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| {
                if object.name.is_empty() {
                    object.tech.clone()
                } else {
                    object.name.clone()
                }
            });
        if title.is_empty() {
            continue;
        }
        let owner = owner_label(object.owner_id.as_deref());
        let group = owner.clone().unwrap_or_else(|| object.category.clone());
        let mut parts = vec!["Map", "Save Data"];
        if let Some(owner) = &owner {
            parts.push(owner);
        } else if !object.category.is_empty() {
            parts.push(&object.category);
        }
        parts.push(&title);
        let crumb = breadcrumb(&parts);
        top.push(Entry::new(
            title,
            crumb,
            group,
            None,
            &format!(
                "{} {} {} {:.0} {:.0} {:.0}",
                object.tech,
                object.category,
                object.kind,
                object.position[0],
                object.position[1],
                object.position[2]
            ),
            Target::Object(index),
        ));
    }
    if let Some(index) = player_index {
        top.push(Entry::new(
            "Player".into(),
            breadcrumb(&["Map", "Save Data", "Player"]),
            "Player".into(),
            None,
            "",
            Target::Object(index),
        ));
    }

    // Contents: direct and nested container items aggregated by
    // container and item, player inventory/equipment, and
    // installed host equipment.
    let items: HashMap<String, &serde_json::Value> = save["inspect_items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let id = text(item, "id");
            (!id.is_empty()).then_some((id, item))
        })
        .collect();
    // (group, container label, item title, tech) -> (quantity,
    // first item id, host, breadcrumb)
    type ContentsKey = (String, String, String, String);
    let mut aggregated: BTreeMap<ContentsKey, (usize, String, Option<Host>, String)> =
        BTreeMap::new();
    let mut add_contents = |group: String,
                            container: String,
                            title: String,
                            tech: String,
                            item_id: String,
                            host: Option<Host>,
                            crumb: String| {
        if title.is_empty() || item_id.is_empty() {
            return;
        }
        let entry = aggregated
            .entry((group, container, title, tech))
            .or_insert_with(|| (0, item_id, host, crumb));
        entry.0 += 1;
    };

    let structure_by_id: HashMap<&str, usize> = atlas
        .save_map
        .structures
        .iter()
        .enumerate()
        .map(|(index, structure)| (structure.id.as_str(), index))
        .collect();
    let object_by_id: HashMap<&str, usize> = atlas
        .save_map
        .objects
        .iter()
        .map(|object| (object.id.as_str(), object.index))
        .collect();
    let host_for = |host_id: &str, owner_id: Option<&str>| -> Option<Host> {
        if let Some(index) = structure_by_id.get(host_id) {
            return Some(Host::Structure(*index));
        }
        if let Some(index) = object_by_id.get(host_id) {
            return Some(Host::Object(*index));
        }
        if let Some(owner) = owner_id {
            if let Some(index) = structure_by_id.get(owner) {
                return Some(Host::Structure(*index));
            }
            if let Some(index) = object_by_id.get(owner) {
                return Some(Host::Object(*index));
            }
        }
        None
    };
    // Nested items grouped by container once, not rescanned per
    // container on a mature save.
    let mut nested_by_container: HashMap<String, Vec<&serde_json::Value>> = HashMap::new();
    for item in save["inspect_items"].as_array().into_iter().flatten() {
        if text(item, "scope") == "nested" {
            nested_by_container
                .entry(text(item, "container_id"))
                .or_default()
                .push(item);
        }
    }

    for container in save["containers"].as_array().into_iter().flatten() {
        let host_id = text(container, "host_id");
        let owner_id = container["owner_id"].as_str();
        let owner = owner_label(owner_id).or_else(|| owner_label(Some(&host_id)));
        let container_name = {
            let name = text(container, "name");
            if name.is_empty() {
                text(container, "tech")
            } else {
                name
            }
        };
        if container_name.is_empty() {
            continue;
        }
        let group = owner.clone().unwrap_or_else(|| container_name.clone());
        let mut parts = vec!["Map", "Save Data", "Contents"];
        if let Some(owner) = &owner {
            parts.push(owner);
        }
        parts.push(&container_name);
        let crumb = breadcrumb(&parts);
        let host = host_for(&host_id, owner_id);
        for item_id in container["item_ids"].as_array().into_iter().flatten() {
            let Some(item_id) = item_id.as_str() else {
                continue;
            };
            let Some(item) = items.get(item_id) else {
                continue;
            };
            let title = {
                let name = text(item, "name");
                if name.is_empty() {
                    text(item, "tech")
                } else {
                    name
                }
            };
            add_contents(
                group.clone(),
                container_name.clone(),
                title,
                text(item, "tech"),
                item_id.to_owned(),
                host.clone(),
                crumb.clone(),
            );
        }
        // Nested items inside a direct item (battery in a tool)
        // belong to the same container for finding purposes.
        for item in nested_by_container
            .get(&text(container, "id"))
            .into_iter()
            .flatten()
            .chain(
                nested_by_container
                    .get(&host_id)
                    .into_iter()
                    .flatten()
                    .filter(|_| text(container, "id") != host_id),
            )
        {
            let title = {
                let name = text(item, "name");
                if name.is_empty() {
                    text(item, "tech")
                } else {
                    name
                }
            };
            add_contents(
                group.clone(),
                container_name.clone(),
                title,
                text(item, "tech"),
                text(item, "id"),
                host.clone(),
                crumb.clone(),
            );
        }
    }

    // Player inventory, equipment and pending items.
    if let Some(index) = player_index {
        for item in save["inspect_items"].as_array().into_iter().flatten() {
            let scope = text(item, "scope");
            let container = match scope.as_str() {
                "player" => "Inventory",
                "equipment" => "Equipment",
                "pending" => "Pending Items",
                _ => continue,
            };
            let title = {
                let name = text(item, "name");
                if name.is_empty() {
                    text(item, "tech")
                } else {
                    name
                }
            };
            add_contents(
                "Player".into(),
                container.into(),
                title,
                text(item, "tech"),
                text(item, "id"),
                Some(Host::Object(index)),
                breadcrumb(&["Map", "Save Data", "Contents", "Player", container]),
            );
        }
    }

    // Installed host equipment (vehicle modules, charger
    // batteries, reactor rods and the like).
    for record in save["host_equipment"].as_array().into_iter().flatten() {
        let host_id = text(record, "host_id");
        let owner_id = record["owner_id"].as_str();
        let owner = owner_label(owner_id).or_else(|| owner_label(Some(&host_id)));
        let container_name = owner_label(Some(&host_id)).unwrap_or_else(|| "Equipment".into());
        let group = owner.clone().unwrap_or_else(|| container_name.clone());
        let mut parts = vec!["Map", "Save Data", "Contents"];
        if let Some(owner) = &owner {
            parts.push(owner);
        }
        parts.push(&container_name);
        let crumb = breadcrumb(&parts);
        let title = {
            let name = text(record, "name");
            if name.is_empty() {
                text(record, "tech")
            } else {
                name
            }
        };
        add_contents(
            group,
            container_name,
            title,
            text(record, "tech"),
            text(record, "id"),
            host_for(&host_id, owner_id),
            crumb,
        );
    }

    for ((group, _container, title, tech), (quantity, item_id, host, crumb)) in aggregated {
        contents.push(Entry::new(
            title,
            crumb,
            group,
            Some(quantity),
            &tech,
            Target::Contents { host, item_id },
        ));
    }

    (top, contents)
}

fn activate_entry(atlas: &mut Atlas, entry: &Entry) {
    atlas.right_panel.open = true;
    match &entry.target {
        Target::LoadedType { key, label, first } => {
            // Like a regular map object result: enable the type,
            // reveal it in the left panel list, inspect the first
            // instance. Never toggles it back off.
            atlas.left_panel.open = true;
            atlas.selected_loaded_types.insert(key.clone());
            atlas.loaded_search = label.clone();
            if let Some(index) = first {
                atlas.navigate_pick(Some(Pick::SaveObject(*index)));
            }
            atlas.dirty = true;
        }
        Target::Object(index) => {
            let pick = atlas.resolve_candidate(Pick::SaveObject(*index));
            atlas.navigate_pick(Some(pick));
        }
        Target::Structure(index) => {
            atlas.navigate_pick(Some(Pick::SaveStructure(*index)));
        }
        Target::Signal(index) => {
            let pick = atlas.resolve_candidate(Pick::SaveSignal(*index));
            atlas.navigate_pick(Some(pick));
        }
        Target::Contents { host, item_id } => {
            let pick = match host {
                Some(Host::Structure(index)) => Some(Pick::SaveStructure(*index)),
                Some(Host::Object(index)) => {
                    Some(atlas.resolve_candidate(Pick::SaveObject(*index)))
                }
                None => atlas.pick,
            };
            atlas.navigate_to(NavState {
                pick,
                inspect_entity: None,
                inspect_item: Some(item_id.clone()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, group: &str) -> Entry {
        Entry::new(
            title.into(),
            format!("Map -> Save Data -> {group} -> {title}"),
            group.into(),
            None,
            "",
            Target::Object(0),
        )
    }

    #[test]
    fn rank_puts_exact_first_then_groups_together() {
        let entries = vec![
            entry("Titanium Ingot", "Base 1"),
            entry("Titanium", "Base 2"),
            entry("Titanium", "Base 1"),
            entry("Copper Ore", "Base 1"),
        ];
        let ranked = rank(&entries, "titanium");
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].title, "Titanium");
        assert_eq!(ranked[0].group, "Base 1");
        assert_eq!(ranked[1].title, "Titanium");
        assert_eq!(ranked[2].title, "Titanium Ingot");
    }

    #[test]
    fn panels_switch_with_tab() {
        assert_eq!(Panel::Save.other(), Panel::Contents);
        assert_eq!(Panel::Contents.other(), Panel::Save);
        assert_eq!(Panel::Save.label(), "Save Data");
        assert_eq!(Panel::Contents.label(), "Contents");
    }
}
