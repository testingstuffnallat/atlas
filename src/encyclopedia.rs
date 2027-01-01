//! Local, game-extracted PDA encyclopedia. No game content is embedded in the app.
use crate::ui_polish::HoverTextOnce as _;
use eframe::egui::{self, RichText};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
struct Document {
    schema_version: u32,
    entries: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    id: String,
    title: String,
    category: Vec<String>,
    body: String,
    image: Option<String>,
    #[serde(default)]
    unused: bool,
    #[serde(default)]
    deprecated: bool,
    #[serde(default)]
    enabled: Option<bool>,
    /// PDAEncyclopedia.EntryData.Kind: 0 Encyclopedia,
    /// 1 Journal, 2 TimeCapsule. Absent in older imports and
    /// Object Reference rows.
    #[serde(default)]
    kind: Option<u32>,
    /// Serialized unlocked flag. PDAEncyclopedia.Initialize
    /// silently adds every unlocked entry at startup, so the
    /// entry is obtained from the start of the game.
    #[serde(default)]
    unlocked: bool,
    #[serde(default, flatten)]
    details: EntryDetails,
}
#[derive(Deserialize, Default)]
struct EntryDetails {
    #[serde(default)]
    sections: Vec<DetailSection>,
    #[serde(default)]
    acquisition: Vec<Acquisition>,
    #[serde(default)]
    techtypes: Vec<String>,
    /// Whether a details record was actually imported for this entry.
    /// Empty acquisition and TechType lists mean different things when
    /// the details import is missing: then they are unknown, not proof
    /// that no route exists.
    #[serde(skip)]
    present: bool,
}
#[derive(Deserialize)]
struct DetailsDocument {
    // schema_version is checked per part in read_details_value
    // before merging; the merged document does not carry it.
    #[serde(default)]
    provenance: DetailsProvenance,
    #[serde(default)]
    entries: HashMap<String, EntryDetails>,
    #[serde(default)]
    extra_entries: Vec<Entry>,
}
#[derive(Deserialize, Default)]
struct DetailsProvenance {
    #[serde(default)]
    acquisition_coverage: AcquisitionCoverage,
}
#[derive(Deserialize, Default, Clone, Copy)]
struct AcquisitionCoverage {
    /// Only a details import that proves every acquisition source
    /// was covered may hide entries for having no route. Absent or
    /// incomplete coverage keeps no-route entries visible.
    #[serde(default)]
    complete: bool,
}
#[derive(Debug)]
enum Node {
    Category {
        name: String,
        key: usize,
        children: Vec<Node>,
    },
    Entry(usize),
}

struct SearchText {
    fields: Vec<String>,
    unused: bool,
    reference: bool,
}
struct SearchMatches {
    pda: Vec<bool>,
    reference: Vec<bool>,
}
pub struct Encyclopedia {
    data_dir: PathBuf,
    pub save: Option<std::sync::Arc<serde_json::Value>>,
    pub display: crate::identifiers::DisplayOptions,
    entries: Vec<Entry>,
    tree: Vec<Node>,
    open: HashSet<usize>,
    selected: Option<usize>,
    pub(crate) search: String,
    pub(crate) show_unused: bool,
    pub(crate) show_only_unused: bool,
    reachability: crate::reachability::Evidence,
    acquisition_coverage: AcquisitionCoverage,
    audio: HashMap<String, Vec<crate::audio::Track>>,
    player: crate::audio::Player,
    last_query: String,
    search_index: Vec<SearchText>,
    search_cache: Option<(String, bool, bool, std::sync::Arc<SearchMatches>)>,
    saved_open: Option<HashSet<usize>>,
    error: Option<String>,
    image: Option<(String, Result<egui::TextureHandle, String>)>,
    enlarged: bool,
    pub(crate) zoom: f32,
    pub(crate) fit: bool,
    details_status: Option<String>,
    loaded: bool,
    pub(crate) panel: crate::ui_polish::HideablePanel,
}
impl Encyclopedia {
    #[cfg(test)]
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, true)
    }
    /// Constructor for app startup: defer reading the dataset until first use.
    pub fn new_lazy(data_dir: PathBuf) -> Self {
        Self::with_loading(data_dir, false)
    }
    fn with_loading(data_dir: PathBuf, load: bool) -> Self {
        let mut result = Self {
            data_dir,
            save: None,
            display: Default::default(),
            entries: vec![],
            tree: vec![],
            open: HashSet::new(),
            selected: None,
            search: String::new(),
            show_unused: false,
            show_only_unused: false,
            reachability: Default::default(),
            acquisition_coverage: Default::default(),
            audio: HashMap::new(),
            player: Default::default(),
            last_query: String::new(),
            search_index: vec![],
            search_cache: None,
            saved_open: None,
            error: None,
            image: None,
            enlarged: false,
            zoom: 1.0,
            fit: true,
            details_status: None,
            loaded: false,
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
    pub(crate) fn clear_show_only_unused(&mut self) {
        self.show_only_unused = false;
    }
    pub fn select_entry(&mut self, id: &str) -> bool {
        self.ensure_loaded();
        let selected = self.entries.iter().position(|e| e.id == id);
        if selected.is_none() {
            return false;
        }
        if self.selected != selected {
            self.player.stop();
            self.image = None;
            self.enlarged = false;
            self.selected = selected;
        }
        selected.is_some()
    }
    /// Global-search rows: (id, title, category path, unused).
    /// Empty when the encyclopedia is not imported.
    pub(crate) fn search_entries(&mut self) -> Vec<(String, String, Vec<String>, bool)> {
        self.ensure_loaded();
        if self.error.is_some() {
            return Vec::new();
        }
        self.entries
            .iter()
            .map(|entry| {
                (
                    entry.id.clone(),
                    entry.title.clone(),
                    entry.category.clone(),
                    entry_is_unused(entry, &self.reachability, self.acquisition_coverage),
                )
            })
            .collect()
    }
    /// Open one entry, revealing it in the list: clear the
    /// search and unused filters that could hide it and open
    /// its category path.
    pub(crate) fn reveal_entry(&mut self, id: &str) -> bool {
        if !self.select_entry(id) {
            return false;
        }
        self.search.clear();
        self.show_only_unused = false;
        if let Some(entry) = self.entries.iter().find(|entry| entry.id == id)
            && entry_is_unused(entry, &self.reachability, self.acquisition_coverage)
        {
            self.show_unused = true;
        }
        self.panel.open = true;
        true
    }
    pub fn stop_audio(&mut self) {
        self.player.stop();
    }
    pub fn reload(&mut self) {
        self.loaded = true;
        self.player.stop();
        self.reachability = crate::reachability::Evidence::load(&self.data_dir);
        self.audio = load_entry_audio(&self.data_dir);
        self.entries.clear();
        self.search_index.clear();
        self.search_cache = None;
        self.tree.clear();
        self.selected = None;
        self.image = None;
        self.enlarged = false;
        self.open.clear();
        self.last_query.clear();
        self.saved_open = None;
        match load_document(&self.data_dir) {
            Ok(mut doc) => {
                for entry in &mut doc.entries {
                    entry.details.present = !entry.details.sections.is_empty()
                        || !entry.details.acquisition.is_empty()
                        || !entry.details.techtypes.is_empty();
                }
                let loaded = load_details(&self.data_dir);
                self.acquisition_coverage = Default::default();
                if let Some(mut details) = loaded.doc {
                    self.acquisition_coverage = details.provenance.acquisition_coverage;
                    let mut ids: HashSet<String> =
                        doc.entries.iter().map(|entry| entry.id.clone()).collect();
                    doc.entries.extend(
                        details
                            .extra_entries
                            .drain(..)
                            .filter(|entry| ids.insert(entry.id.clone())),
                    );
                    for entry in &mut doc.entries {
                        entry.details.present = !entry.details.sections.is_empty()
                            || !entry.details.acquisition.is_empty()
                            || !entry.details.techtypes.is_empty();
                        if let Some(mut value) = details.entries.remove(&entry.id) {
                            // Present only for the parts that were
                            // imported: a statistics-only record
                            // must not read as proven no-acquisition.
                            value.present = loaded.parts.statistics || loaded.parts.acquisition;
                            // Keep any inline details the entry
                            // document itself carried for a part
                            // that was not imported.
                            if !loaded.parts.statistics && value.sections.is_empty() {
                                value.sections = std::mem::take(&mut entry.details.sections);
                            }
                            if !loaded.parts.acquisition && value.acquisition.is_empty() {
                                value.acquisition = std::mem::take(&mut entry.details.acquisition);
                            }
                            if value.techtypes.is_empty() {
                                value.techtypes = std::mem::take(&mut entry.details.techtypes);
                            }
                            entry.details = value;
                        }
                    }
                }
                self.details_status = if let Some(error) = loaded.error {
                    Some(format!(
                        "Game details unavailable: {error}. Import the affected section again."
                    ))
                } else if !loaded.parts.any() {
                    Some("Import Encyclopedia Statistics, Acquisition and Object Reference to add game statistics, behaviour and unlock information.".into())
                } else {
                    let missing: Vec<&str> = [
                        (!loaded.parts.statistics).then_some("Statistics"),
                        (!loaded.parts.acquisition).then_some("Acquisition"),
                        (!loaded.parts.game_reference).then_some("Object Reference"),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    (!missing.is_empty()).then(|| format!("Not imported: {}.", missing.join(", ")))
                };
                for entry in &mut doc.entries {
                    dedupe_alias_details(entry);
                }
                self.tree = build_tree(&doc.entries);
                self.entries = doc.entries;
                self.rebuild_search_index();
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
    fn rebuild_search_index(&mut self) {
        self.search_index = self
            .entries
            .iter()
            .map(|entry| SearchText {
                fields: search_fields(entry),
                unused: entry_is_unused(entry, &self.reachability, self.acquisition_coverage),
                reference: entry.id.starts_with("tech:"),
            })
            .collect();
        self.search_cache = None;
    }
    fn search_results(&mut self, query: &str) -> std::sync::Arc<SearchMatches> {
        if self.search_index.len() != self.entries.len() {
            self.rebuild_search_index();
        }
        if let Some((previous, unused, only_unused, matches)) = &self.search_cache
            && previous == query
            && *unused == self.show_unused
            && *only_unused == self.show_only_unused
        {
            return matches.clone();
        }
        let mut matches = SearchMatches {
            pda: Vec::with_capacity(self.entries.len()),
            reference: Vec::with_capacity(self.entries.len()),
        };
        for row in &self.search_index {
            let unused_visible = if self.show_only_unused {
                row.unused
            } else {
                self.show_unused || !row.unused
            };
            let visible = unused_visible
                && (query.is_empty() || row.fields.iter().any(|field| field.contains(query)));
            matches.pda.push(visible && !row.reference);
            matches.reference.push(visible && row.reference);
        }
        let matches = std::sync::Arc::new(matches);
        self.search_cache = Some((
            query.to_owned(),
            self.show_unused,
            self.show_only_unused,
            matches.clone(),
        ));
        matches
    }
    /// Returns true when the user requests extraction from their installation.
    #[cfg(test)]
    pub fn ui(&mut self, ctx: &egui::Context) -> bool {
        self.show(ctx, None, false, false)
    }
    pub fn ui_with_frame(
        &mut self,
        ctx: &egui::Context,
        frame: &eframe::Frame,
        curve_previews: bool,
        show_only_unused_enabled: bool,
    ) -> bool {
        self.show(ctx, frame.gl(), curve_previews, show_only_unused_enabled)
    }
    fn show(
        &mut self,
        ctx: &egui::Context,
        _gl: Option<&std::sync::Arc<eframe::glow::Context>>,
        curve_previews: bool,
        show_only_unused_enabled: bool,
    ) -> bool {
        if !show_only_unused_enabled {
            self.clear_show_only_unused();
        }
        self.ensure_loaded();
        let mut import = false;
        if let Some(error) = &self.error {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::ui_polish::page_header(ui, "Encyclopedia");
                crate::ui_polish::error_label(ui, error);
                ui.label(format!(
                    "Encyclopedia – not imported ({})",
                    crate::game_profile::active().label()
                ));
                import = ui.button("Import Encyclopedia").clicked();
            });
            return import;
        }
        let query = crate::ui_polish::normalised_query(&self.search);
        let query_changed = query != self.last_query;
        if query_changed {
            if query.is_empty() {
                if let Some(previous) = self.saved_open.take() {
                    self.open = previous;
                }
            } else {
                if self.last_query.is_empty() {
                    self.saved_open = Some(self.open.clone());
                }
                all_keys(&self.tree, &mut self.open);
            }
            self.last_query = query.clone();
        }
        if self.selected.is_some_and(|i| {
            let unused = entry_is_unused(
                &self.entries[i],
                &self.reachability,
                self.acquisition_coverage,
            );
            if self.show_only_unused {
                !unused
            } else {
                !self.show_unused && unused
            }
        }) {
            self.selected = None;
            self.player.stop();
        }
        let previous_selection = self.selected;
        let matches = self.search_results(&query);
        let mut panel = self.panel;
        panel.adopt_default_width(
            crate::ui_polish::LIST_SIDEBAR
                .responsive_default(crate::ui_polish::window_width(ctx), 0.45),
        );
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("encyclopedia_sidebar"),
            crate::ui_polish::PanelSide::Left,
            &mut panel,
            crate::ui_polish::LIST_SIDEBAR
                .responsive_range(crate::ui_polish::window_width(ctx), 0.45),
            "Show Encyclopedia Panel",
            |ui| {
                // Outer scroll so neither section is stranded off-panel
                // in a short window; left panel gets no pill clearance.
                crate::ui_polish::sidebar_scroll_pill(
                    ui,
                    "encyclopedia-sidebar-scroll",
                    false,
                    |ui| {
                        crate::ui_polish::page_header(ui, "Encyclopedia");
                        crate::ui_polish::search_field(ui, &mut self.search, "Search entries…");
                        ui.weak(crate::format::plural(
                            matches
                                .pda
                                .iter()
                                .chain(matches.reference.iter())
                                .filter(|m| **m)
                                .count(),
                            "matching entry",
                            "matching entries",
                        ));
                        // A one-frame override updates each header's own persistent state.
                        let mut panel_open = (query_changed && !query.is_empty()).then_some(true);
                        crate::ui_polish::button_group(ui, |ui| {
                            if ui.small_button("Expand All").clicked() {
                                all_keys(&self.tree, &mut self.open);
                                panel_open = Some(true);
                            }
                            if ui.small_button("Collapse All").clicked() {
                                self.open.clear();
                                panel_open = Some(false);
                            }
                        });
                        if ui
                            .checkbox(&mut self.show_unused, "Show Unused Entries")
                            .changed()
                            && !self.show_unused
                        {
                            self.show_only_unused = false;
                        }
                        if show_only_unused_enabled
                            && ui
                                .checkbox(&mut self.show_only_unused, "Show Only Unused")
                                .hover_text_once(
                                    "Show unused and unobtainable entries only, instead of adding them to the full list.",
                                )
                                .changed()
                            && self.show_only_unused
                        {
                            self.show_unused = true;
                        }
                        crate::ui_polish::classification_reimport_badge(ui, &self.reachability);
                        let pda_matches = &matches.pda;
                        let reference_matches = &matches.reference;
                        crate::ui_polish::resizable_section_state(
                            ui,
                            "encyclopedia-pda",
                            "PDA Entries",
                            crate::ui_polish::SECTION_HEIGHT_LG,
                            crate::ui_polish::SECTION_MIN_HEIGHT,
                            true,
                            panel_open,
                            |ui| {
                                if !pda_matches.iter().any(|m| *m) {
                                    crate::ui_polish::empty_state(ui, "No matching PDA entries.");
                                }
                                tree_ui(
                                    ui,
                                    &self.tree,
                                    &self.entries,
                                    pda_matches,
                                    &mut self.open,
                                    &mut self.selected,
                                    self.save.as_deref(),
                                    &self.reachability,
                                    self.acquisition_coverage,
                                );
                            },
                        );
                        crate::ui_polish::resizable_section_state(
                            ui,
                            "encyclopedia-reference",
                            "Object Reference",
                            crate::ui_polish::SECTION_HEIGHT_MD,
                            crate::ui_polish::SECTION_MIN_HEIGHT,
                            false,
                            panel_open,
                            |ui| {
                                if !reference_matches.iter().any(|m| *m) {
                                    crate::ui_polish::empty_state(
                                        ui,
                                        "No matching object reference entries.",
                                    );
                                }
                                for node in &self.tree {
                                    let nodes = match node {
                                        Node::Category { name, children, .. }
                                            if name.eq_ignore_ascii_case("Object Reference") =>
                                        {
                                            children.as_slice()
                                        }
                                        _ => std::slice::from_ref(node),
                                    };
                                    tree_ui(
                                        ui,
                                        nodes,
                                        &self.entries,
                                        reference_matches,
                                        &mut self.open,
                                        &mut self.selected,
                                        self.save.as_deref(),
                                        &self.reachability,
                                        self.acquisition_coverage,
                                    );
                                }
                            },
                        );
                    },
                );
            },
        );
        self.panel = panel;
        if self.selected != previous_selection {
            self.player.stop();
            self.enlarged = false;
            self.image = None;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_polish::central_scroll(ui, ("encyclopedia-detail", self.selected), |ui| {
                crate::ui_polish::reading_column(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8., 9.);
                    let Some(index) = self.selected else {
                        crate::ui_polish::empty_detail_state(ui, "Select an encyclopedia entry.");
                        return;
                    };
                    let entry = &self.entries[index];
                    ui.add_space(crate::ui_polish::PAGE_TOP_INSET);
                    crate::ui_polish::heading(ui, entry_label(entry));
                    if entry_is_unused(entry, &self.reachability, self.acquisition_coverage) {
                        crate::ui_polish::classification_badge(ui, "Unused");
                    }
                    if let Some(kind) = entry_kind_label(entry) {
                        crate::ui_polish::badge(ui, kind, crate::ui_polish::MUTED());
                    }
                    if entry.unlocked && self.save.is_none() {
                        crate::ui_polish::badge(ui, "Obtained", crate::ui_polish::GREEN());
                    }
                    if let Some(save) = &self.save {
                        let obtained = entry_obtained(save, entry);
                        crate::ui_polish::badge(
                            ui,
                            if obtained { "Obtained" } else { "Not Obtained" },
                            if obtained {
                                crate::ui_polish::GREEN()
                            } else {
                                crate::ui_polish::MUTED()
                            },
                        );
                    }
                    if !entry.category.is_empty() {
                        ui.label(RichText::new(entry.category.join(": ")).small().weak());
                    }
                    ui.separator();
                    let show_pda_image = !entry.id.starts_with("tech:") && entry.image.is_some();
                    let image_name = entry.image.clone().filter(|_| show_pda_image);
                    if let Some(name) = &image_name {
                        if self.image.as_ref().is_none_or(|(loaded, _)| loaded != name) {
                            self.image =
                                Some((name.clone(), load_texture(ctx, &self.data_dir, name)));
                        }
                    } else {
                        self.image = None;
                    }
                    // Media stays outside the text scroller so wheel gestures cannot move both.
                    if show_pda_image {
                        ui.columns(1, |columns| {
                            if show_pda_image {
                                let ui = &mut columns[0];

                                if let Some((_, image)) = &self.image {
                                    match image {
                                        Ok(texture) => {
                                            let size = fit_size(
                                                texture.size_vec2(),
                                                egui::vec2(ui.available_width(), 400.0),
                                            );
                                            if ui
                                                .add(
                                                    egui::Image::new(texture)
                                                        .fit_to_exact_size(size)
                                                        .corner_radius(8.0)
                                                        .sense(egui::Sense::click()),
                                                )
                                                .hover_text_once("Click to enlarge")
                                                .clicked()
                                            {
                                                self.enlarged = true;
                                                self.fit = true;
                                            }
                                            ui.add_space(crate::ui_polish::SPACE_MD);
                                        }
                                        Err(error) => {
                                            ui.colored_label(
                                                ui.visuals().error_fg_color,
                                                format!("Image unavailable: {error}"),
                                            );
                                        }
                                    }
                                }
                            }
                        });
                        ui.separator();
                    }
                    if let Some(tracks) = self.audio.get(&entry.id).filter(|v| !v.is_empty()) {
                        crate::ui_polish::card(ui, |ui| self.player.ui(ui, &self.data_dir, tracks));
                    }
                    {
                        ui.add_space(crate::ui_polish::SPACE_SM);
                        if !entry.body.trim().is_empty() {
                            crate::ui_polish::collapsing_header(ui, "PDA Entry")
                                .id_salt(("entry_body", &entry.id))
                                .default_open(true)
                                .show(ui, |ui| {
                                    crate::ui_polish::card(ui, |ui| {
                                        ui.allocate_ui_with_layout(
                                            egui::vec2(ui.available_width().min(850.), 0.),
                                            egui::Layout::top_down(egui::Align::Min),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(rich_text(&entry.body, ui))
                                                        .wrap(),
                                                );
                                            },
                                        );
                                    });
                                });
                        }
                        ui.add_space(crate::ui_polish::SPACE_MD);
                        ui.push_id(&entry.id, |ui| {
                            acquisition_ui(ui, &entry.details.acquisition, self.display.file_paths);
                            sections_ui(ui, &entry.details.sections, self.display, curve_previews);
                            if (self.display.tech_name || self.display.prefer_ids)
                                && !entry.details.techtypes.is_empty()
                            {
                                crate::ui_polish::collapsing_header(ui, "Technical Details")
                                    .id_salt("encyclopedia-technical-details")
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        ui.label(entry.details.techtypes.join(", "));
                                    });
                            }
                        });
                        if let Some(status) = &self.details_status {
                            ui.add_space(crate::ui_polish::SPACE_MD);
                            ui.weak(status);
                            if ui.button("Import Details").clicked() {
                                import = true;
                            }
                        }
                    }
                });
            });
        });
        if self.enlarged
            && let Some((_, Ok(texture))) = &self.image
        {
            crate::ui_polish::dialog_window(
                ctx,
                "Encyclopedia image",
                Some(&mut self.enlarged),
                crate::ui_polish::DialogOptions::default()
                    .resizable()
                    .id("encyclopedia_image_window")
                    .default_size([900.0, 650.0]),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_polish::button_group(ui, |ui| {
                            if ui.selectable_label(self.fit, "Fit").clicked() {
                                self.fit = true;
                            }
                            if ui.button("Actual Size").clicked() {
                                self.fit = false;
                                self.zoom = 1.0;
                            }
                        });
                        if crate::ui_polish::slider(
                            ui,
                            egui::Slider::new(&mut self.zoom, 0.25..=4.0)
                                .text("Zoom")
                                .suffix("×"),
                            "Zoom",
                            "4.00×",
                        )
                        .changed()
                        {
                            self.fit = false;
                        }
                    });
                    let mut size = if self.fit {
                        fit_size(texture.size_vec2(), ui.available_size())
                    } else {
                        texture.size_vec2() * self.zoom
                    };
                    // No horizontal scrollbar: cap the displayed
                    // width to the window and scroll vertically.
                    let max_width = ui.available_width().max(24.);
                    if size.x > max_width {
                        size *= max_width / size.x;
                    }
                    crate::ui_polish::vertical_scroll_area()
                        .id_salt("encyclopedia-image")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(egui::Image::new(texture).fit_to_exact_size(size));
                        });
                },
            );
        }
        import
    }
}
#[derive(Deserialize, Default)]
struct DetailSection {
    title: String,
    #[serde(default)]
    rows: Vec<DetailRow>,
    #[serde(default)]
    notes: Vec<DetailNote>,
    #[serde(default)]
    source: Option<String>,
}
#[derive(Deserialize)]
struct DetailRow {
    label: String,
    value: String,
    #[serde(default)]
    source: Option<String>,
}
#[derive(Deserialize)]
struct DetailNote {
    text: String,
    #[serde(default)]
    source: Option<String>,
}
#[derive(Deserialize)]
struct Acquisition {
    method: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    source: Option<String>,
}

/// Collapse duplicate acquisition routes and statistic sections
/// that differ only by which alias TechType they name. Two
/// TechTypes can point at one encyclopedia entry (for example a
/// creature and its leviathan variant), and the details import
/// then repeats the same scan route and item statistics once per
/// alias. The TechType list itself is kept whole, so Prefer IDs
/// and Technical Details still show every alias.
fn dedupe_alias_details(entry: &mut Entry) {
    let techtypes = entry.details.techtypes.clone();
    let normalised = |text: &str| {
        let mut text = text.to_owned();
        for tech in &techtypes {
            text = text.replace(tech.as_str(), "\u{1}");
        }
        text
    };
    let mut seen = HashSet::new();
    entry
        .details
        .acquisition
        .retain(|route| seen.insert((route.method.clone(), normalised(&route.description))));
    let mut seen = HashSet::new();
    entry.details.sections.retain(|section| {
        let suffix = section
            .title
            // Accept titles imported before the en-dash label change.
            .split_once(" – ")
            .or_else(|| section.title.split_once(" \u{2014} "))
            .map(|(_, suffix)| suffix.to_owned())
            .unwrap_or_else(|| section.title.clone());
        let rows: Vec<_> = section
            .rows
            .iter()
            .map(|row| (row.label.clone(), normalised(&row.value)))
            .collect();
        let notes: Vec<_> = section
            .notes
            .iter()
            .map(|note| normalised(&note.text))
            .collect();
        seen.insert((suffix, rows, notes))
    });
}

// Explicit flags and placeholder markers come first. A marker may be the
// whole field or an uppercase prefix followed by a separator and a short
// developer note, as in "CORRUPTED - Info moved elsewhere". A real story
// entry merely mentioning corrupted data stays visible.
//
// A PDA body that is exactly "STATIC" is placeholder text, never an
// in-game entry. Scanner records survive for creatures that cannot
// actually be scanned, so a blueprint scan route does not rescue it;
// only a route granting the entry itself (story, script grant, a
// scanner definition naming this entry, and the like) proves the
// entry is really obtainable. Default-unlocked entries and
// Journal/TimeCapsule kinds are exempt from the unused rules:
// the game adds the former at startup and the latter are not
// ordinary encyclopedia entries.
//
// The reachability graph is deliberately narrow. A PDA entry is only
// hidden as unobtainable when every recovered route is scanning, every
// scan target has resource components, and no target has a world,
// crafting, field-guide or blueprint route. That distinguishes orphaned
// resource prefabs from authored scene objects, creatures, fragments and
// story entries that also have no world-entity identifier.
fn entry_is_unused(
    entry: &Entry,
    evidence: &crate::reachability::Evidence,
    coverage: AcquisitionCoverage,
) -> bool {
    if entry.unused || entry.deprecated || entry.enabled == Some(false) {
        return true;
    }
    if entry.unlocked || matches!(entry.kind, Some(1 | 2)) {
        return false;
    }
    let placeholder = |s: &str| {
        let text = plain_text(s);
        let text = text.trim().trim_matches(['[', ']', '(', ')']).trim();
        [
            "CORRUPTED",
            "REMOVED",
            "UNUSED",
            "DEPRECATED",
            "OBSOLETE",
            "PLACEHOLDER",
        ]
        .iter()
        .any(|marker| {
            text == *marker
                || text
                    .strip_prefix(marker)
                    .is_some_and(|rest| rest.trim_start().starts_with(['-', '–', '—', ':', ';']))
        })
    };
    if placeholder(&entry.title) || placeholder(&entry.body) {
        return true;
    }
    if let Some(tech) = entry.id.strip_prefix("tech:") {
        return evidence.tech_is_unused(tech);
    }
    let body = plain_text(&entry.body);
    if body.trim().trim_matches(['[', ']', '(', ')']).trim() == "STATIC"
        && !entry.details.acquisition.iter().any(|route| {
            // Only a route that grants the entry itself rescues a
            // STATIC body. Blueprint routes (scanning fragments,
            // data box, analysis, compound, locked reveal, story
            // blueprint) grant a TechType, not this entry, and a
            // scanner record survives for creatures that cannot
            // actually be scanned.
            // A scanner definition naming this entry is not a
            // rescue: the extractor records every PDAData.scanner
            // encyclopedia key as a Scanning route, including for
            // creatures that cannot actually be scanned, whose
            // entries keep the STATIC placeholder body.
            matches!(
                route.method.as_str(),
                "Authored PDA / Terminal"
                    | "Game Script"
                    | "Story"
                    | "Contact"
                    | "Radio"
                    | "PDA"
                    | "Encyclopedia"
                    | "Item Analysis"
                    | "Default"
            )
        })
    {
        return true;
    }
    // No acquisition route in the details record is not proof that
    // a PDA entry is unobtainable. The details importer recovers
    // scanner, TechType, event and literal script grants,
    // but not every authored PDA pickup or terminal download: a
    // real-data audit on 23 December 2026 found 95 such entries,
    // most of them ordinary Degasi, Aurora and lifepod logs.
    // Hiding by that absence would hide obtainable entries, so
    // no-route PDA entries stay visible until the details import
    // proves acquisition coverage complete.
    if coverage.complete && entry.details.present && entry.details.acquisition.is_empty() {
        return true;
    }
    !entry.details.acquisition.is_empty()
        && entry
            .details
            .acquisition
            .iter()
            .all(|route| route.method == "Scanning")
        && !entry.details.techtypes.is_empty()
        && entry
            .details
            .techtypes
            .iter()
            .all(|tech| resource_components(entry, tech) && evidence.resource_is_unobtainable(tech))
}

fn resource_components(entry: &Entry, tech: &str) -> bool {
    let mut tracker = false;
    let mut harvestable = false;
    for section in &entry.details.sections {
        let Some(component) = section
            .title
            .strip_prefix(tech)
            // Accept titles imported before the en-dash label change.
            .and_then(|rest| {
                rest.strip_prefix(" – ")
                    .or_else(|| rest.strip_prefix(" — "))
            })
            .and_then(|rest| rest.strip_suffix(" defaults"))
        else {
            continue;
        };
        tracker |= component == "ResourceTracker";
        harvestable |= matches!(component, "Pickupable" | "BreakableResource");
    }
    tracker && harvestable
}
fn load_entry_audio(root: &Path) -> HashMap<String, Vec<crate::audio::Track>> {
    let mut result: HashMap<String, Vec<crate::audio::Track>> = HashMap::new();
    let read = |name: &str| -> serde_json::Value {
        let path = root.join(name);
        if !std::fs::metadata(&path).is_ok_and(|m| m.len() <= 64 * 1024 * 1024) {
            return serde_json::Value::Null;
        }
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    };
    let index = read("event-audio.json");
    if let Some(tracks) = index["tracks"].as_object() {
        for (id, row) in tracks {
            if let Ok(tracks) =
                serde_json::from_value::<Vec<crate::audio::Track>>(row["audio"].clone())
            {
                result.insert(id.clone(), tracks);
            }
        }
    }
    let events = read("events.json");
    for event in events["events"].as_array().into_iter().flatten() {
        let Some(id) = event["id"].as_str() else {
            continue;
        };
        let mut targets = vec![id];
        for effect in event["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            if let Some(key) = effect
                .strip_prefix("Add encyclopedia entry ")
                .and_then(|s| s.strip_suffix('.'))
            {
                targets.push(key);
            }
        }
        let mut tracks = serde_json::from_value::<Vec<crate::audio::Track>>(event["audio"].clone())
            .unwrap_or_default();
        if let Ok(indexed) =
            serde_json::from_value::<Vec<crate::audio::Track>>(index["tracks"][id]["audio"].clone())
        {
            for track in indexed {
                if !tracks.iter().any(|t| t.path == track.path) {
                    tracks.push(track);
                }
            }
        }
        for key in targets {
            let entry = result.entry(key.into()).or_default();
            for track in &tracks {
                if crate::common::valid_relative(&track.path)
                    && !entry.iter().any(|t| t.path == track.path)
                {
                    entry.push(track.clone());
                }
            }
        }
    }
    // Narration is a separate FMOD bank event, not PDAData's pickup sound.
    // Match the authored Ency_ identifier exactly; never guess from display titles.
    let narration: Vec<_> = result
        .values()
        .flatten()
        .filter_map(|track| {
            // Narration cues live under .../VO/Ency_<id> and, for a
            // few entries, directly under .../story/Ency_<id>.
            let key = track
                .source_event
                .rsplit_once("/Ency_")
                .map(|(_, key)| key)?;
            if key.is_empty() || !crate::common::valid_relative(&track.path) {
                return None;
            }
            let mut voice = track.clone();
            voice.label = "Voice Log".into();
            voice.kind = "voice".into();
            Some((key.to_owned(), voice))
        })
        .collect();
    for (key, track) in narration {
        let tracks = result.entry(key).or_default();
        if !tracks.iter().any(|t| t.path == track.path) {
            tracks.push(track);
        }
    }
    for tracks in result.values_mut() {
        tracks.retain(|track| {
            crate::common::valid_relative(&track.path)
                && !matches!(
                    track.source_event.as_str(),
                    "event:/loot/new_PDA_data" | "event:/tools/scanner/new_PDA_data"
                )
        });
    }
    result.retain(|_, tracks| !tracks.is_empty());
    result
}

/// Save records that prove a PDA entry was obtained, built once
/// so list screens can check every row with set lookups instead
/// of rescanning the save arrays per row. Shared by Encyclopedia
/// and Completion so both screens agree on what "obtained" means.
pub(crate) struct SaveEntryRecords {
    encyclopedia: HashSet<String>,
    tech_ids: HashSet<u64>,
    inventory_techs: HashSet<String>,
}
impl SaveEntryRecords {
    pub(crate) fn build(save: &serde_json::Value) -> Self {
        let encyclopedia: HashSet<String> = save["encyclopedia"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str())
            .map(str::to_lowercase)
            .collect();
        let tech_ids = ["known_tech", "scanned_tech", "analyzed_tech"]
            .iter()
            .flat_map(|field| {
                save[field]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_u64())
            })
            .collect();
        let inventory_techs = save["inventory_items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["tech"].as_str())
            .map(str::to_lowercase)
            .collect();
        Self {
            encyclopedia,
            tech_ids,
            inventory_techs,
        }
    }
    /// Whether these records show the entry as obtained.
    ///
    /// A real PDA entry is obtained only when its exact key is in
    /// the save's encyclopedia dictionary (matched
    /// case-insensitively, as the game mapping is). Knowing the
    /// blueprint, completing a fragment scan, analysing the item
    /// or holding it does not add the encyclopedia entry: in game
    /// code the entry is added by scanning the object itself, a
    /// story goal or a script grant, so counting those records
    /// marked entries obtained that the player had never
    /// unlocked. Default-unlocked entries are handled by
    /// `entry_obtained`, which knows the entry record. Object
    /// Reference `tech:` rows are
    /// Atlas records about a TechType rather than PDA entries, so
    /// for those the tech records are the right evidence.
    pub(crate) fn obtained(&self, id: &str, _title: &str, techtypes: &[String]) -> bool {
        if let Some(tech) = id.strip_prefix("tech:") {
            let mut keys: Vec<&str> = vec![tech];
            keys.extend(techtypes.iter().map(String::as_str));
            return keys
                .iter()
                .filter_map(|key| crate::identifiers::tech_id(key))
                .any(|tech_id| self.tech_ids.contains(&tech_id))
                || keys
                    .iter()
                    .any(|key| self.inventory_techs.contains(&key.to_lowercase()));
        }
        self.encyclopedia.contains(&id.to_lowercase())
    }
}
fn entry_obtained(save: &serde_json::Value, entry: &Entry) -> bool {
    // PDAEncyclopedia.Initialize adds unlocked entries at
    // startup, before any save record exists.
    entry.unlocked
        || SaveEntryRecords::build(save).obtained(&entry.id, &entry.title, &entry.details.techtypes)
}

/// Display label for non-encyclopedia PDA kinds; ordinary
/// encyclopedia entries (kind 0 or unknown) get no badge.
fn entry_kind_label(entry: &Entry) -> Option<&'static str> {
    match entry.kind {
        Some(1) => Some("Journal"),
        Some(2) => Some("Time Capsule"),
        _ => None,
    }
}

fn entry_label(entry: &Entry) -> String {
    if let Some(tech) = entry.id.strip_prefix("tech:") {
        crate::identifiers::tech_label(&entry.title, tech)
    } else {
        crate::identifiers::id_label(&entry.title, &entry.id)
    }
}
fn search_fields(entry: &Entry) -> Vec<String> {
    let mut fields = vec![
        entry.title.to_lowercase(),
        entry.id.to_lowercase(),
        plain_text(&entry.body).to_lowercase(),
    ];
    if let Some(tech) = entry.id.strip_prefix("tech:")
        && let Some(id) = crate::identifiers::tech_id(tech)
    {
        fields.push(id.to_string());
        fields.push(format!("[{id}]"));
    }
    if let Some(kind) = entry_kind_label(entry) {
        fields.push(kind.to_lowercase());
    }
    fields.extend(
        entry
            .category
            .iter()
            .chain(&entry.details.techtypes)
            .map(|s| s.to_lowercase()),
    );
    for item in &entry.details.acquisition {
        fields.push(item.method.to_lowercase());
        fields.push(item.description.to_lowercase());
    }
    for section in &entry.details.sections {
        fields.push(section.title.to_lowercase());
        for row in &section.rows {
            fields.push(row.label.to_lowercase());
            fields.push(row.value.to_lowercase());
        }
        fields.extend(section.notes.iter().map(|note| note.text.to_lowercase()));
    }
    fields
}
#[cfg(test)]
fn matches_query(entry: &Entry, query: &str) -> bool {
    let contains = |value: &str| value.to_lowercase().contains(query);
    query.is_empty()
        || contains(&entry.title)
        || contains(&entry.id)
        || contains(&plain_text(&entry.body))
        || entry.category.iter().any(|value| contains(value))
        || entry.details.techtypes.iter().any(|value| contains(value))
        || entry
            .details
            .acquisition
            .iter()
            .any(|item| contains(&item.method) || contains(&item.description))
        || entry.details.sections.iter().any(|section| {
            contains(&section.title)
                || section
                    .rows
                    .iter()
                    .any(|row| contains(&row.label) || contains(&row.value))
                || section.notes.iter().any(|note| contains(&note.text))
        })
}
fn source_label(ui: &mut egui::Ui, source: Option<&str>) {
    if let Some(source) = source.filter(|s| !s.trim().is_empty()) {
        ui.small("Source").hover_text_once(source);
    }
}
fn acquisition_ui(ui: &mut egui::Ui, items: &[Acquisition], paths: bool) {
    if items.is_empty() {
        return;
    }
    crate::ui_polish::collapsing_header(ui, "Acquisition and Unlock")
        .id_salt("entry_acquisition")
        .default_open(false)
        .show(ui, |ui| {
            for item in items {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(crate::format::friendly_script_refs(&item.method));
                    if paths {
                        source_label(ui, item.source.as_deref());
                    }
                });
                if !item.description.is_empty() {
                    let friendly = crate::format::friendly_script_refs(&item.description);
                    let response = ui.label(&friendly);
                    if friendly != item.description {
                        response.hover_text_once(&item.description);
                    }
                }
                ui.add_space(crate::ui_polish::SPACE_XS);
            }
        });
}
fn sections_ui(
    ui: &mut egui::Ui,
    sections: &[DetailSection],
    display: crate::identifiers::DisplayOptions,
    curve_previews: bool,
) {
    for (index, section) in sections.iter().enumerate() {
        crate::ui_polish::collapsing_header(ui, &section.title)
            .id_salt(("entry_details", index))
            .default_open(false)
            .show(ui, |ui| {
                let rows: Vec<_> = section
                    .rows
                    .iter()
                    .filter(|row| display.allows_field(&row.label, &row.value))
                    .collect();
                if curve_previews {
                    detail_rows_with_curves(ui, &rows, display.file_paths, index);
                } else {
                    detail_rows_grid(ui, &rows, display.file_paths, index);
                }
                for note in &section.notes {
                    ui.add_space(crate::ui_polish::SPACE_XS);
                    let friendly = crate::format::friendly_script_refs(&note.text);
                    let response = ui.label(&friendly);
                    if friendly != note.text {
                        response.hover_text_once(&note.text);
                    } else if let Some(source) = note.source.as_ref().filter(|_| display.file_paths)
                    {
                        response.hover_text_once(source);
                    }
                }
                if display.file_paths {
                    source_label(ui, section.source.as_deref());
                }
            });
        ui.add_space(crate::ui_polish::SPACE_SM);
    }
}

fn detail_rows_grid(
    ui: &mut egui::Ui,
    rows: &[&DetailRow],
    show_paths: bool,
    section_index: usize,
) {
    crate::ui_polish::stat_grid_capped(
        ui,
        ("entry_detail_rows", section_index),
        (ui.available_width() - 24.0) * 0.5,
        |ui| {
            for row in rows {
                detail_row(ui, row, show_paths);
            }
        },
    );
}

fn detail_row(ui: &mut egui::Ui, row: &DetailRow, show_paths: bool) {
    let response = ui.label(RichText::new(&row.label).weak());
    if let Some(source) = row.source.as_ref().filter(|_| show_paths) {
        response.hover_text_once(source);
    }
    let friendly = crate::format::friendly_script_refs(&row.value);
    let response = ui.label(&friendly);
    if friendly != row.value {
        response.hover_text_once(&row.value);
    } else if let Some(source) = row.source.as_ref().filter(|_| show_paths) {
        response.hover_text_once(source);
    }
    ui.end_row();
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CurveKey {
    time: f32,
    value: f32,
    in_slope: f32,
    out_slope: f32,
    weighted_mode: u32,
    in_weight: f32,
    out_weight: f32,
}

fn curve_field(label: &str) -> Option<(String, &'static str)> {
    let parts: Vec<_> = label.split(" / ").map(str::trim).collect();
    let field = parts.last()?.to_ascii_lowercase();
    let field = match field.as_str() {
        "time" => "time",
        "value" => "value",
        "in slope" => "in_slope",
        "out slope" => "out_slope",
        "weighted mode" => "weighted_mode",
        "in weight" => "in_weight",
        "out weight" => "out_weight",
        _ => return None,
    };
    let curve_end = parts.iter().position(|part| *part == "m_Curve")?;
    let curve = parts[..=curve_end]
        .iter()
        .filter(|part| {
            !(part.starts_with('[')
                && part.ends_with(']')
                && part[1..part.len() - 1].parse::<usize>().is_ok())
        })
        .copied()
        .collect::<Vec<_>>()
        .join(" / ");
    Some((curve, field))
}

fn curve_keys(rows: &[&DetailRow]) -> Vec<CurveKey> {
    let mut keys = Vec::new();
    for row in rows {
        let Some((_, field)) = curve_field(&row.label) else {
            continue;
        };
        let Ok(value) = row.value.parse::<f32>() else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        if field == "time" || keys.is_empty() {
            keys.push(CurveKey::default());
        }
        let key = keys.last_mut().expect("a curve field creates its key");
        match field {
            "time" => key.time = value,
            "value" => key.value = value,
            "in_slope" => key.in_slope = value,
            "out_slope" => key.out_slope = value,
            "weighted_mode" => key.weighted_mode = value.max(0.0) as u32,
            "in_weight" => key.in_weight = value,
            "out_weight" => key.out_weight = value,
            _ => {}
        }
    }
    keys
}

fn curve_segment(a: CurveKey, b: CurveKey, t: f32) -> (f32, f32) {
    let duration = b.time - a.time;
    let out_weight = if a.weighted_mode & 2 != 0 {
        a.out_weight
    } else {
        1.0 / 3.0
    };
    let in_weight = if b.weighted_mode & 1 != 0 {
        b.in_weight
    } else {
        1.0 / 3.0
    };
    let u = 1.0 - t;
    let time = u.powi(3) * a.time
        + 3.0 * u * u * t * (a.time + duration * out_weight)
        + 3.0 * u * t * t * (b.time - duration * in_weight)
        + t.powi(3) * b.time;
    let value = u.powi(3) * a.value
        + 3.0 * u * u * t * (a.value + duration * out_weight * a.out_slope)
        + 3.0 * u * t * t * (b.value - duration * in_weight * b.in_slope)
        + t.powi(3) * b.value;
    (time, value)
}

fn detail_rows_with_curves(
    ui: &mut egui::Ui,
    rows: &[&DetailRow],
    show_paths: bool,
    section_index: usize,
) {
    let mut index = 0;
    while index < rows.len() {
        let Some((curve, _)) = curve_field(&rows[index].label) else {
            crate::ui_polish::stat_grid_capped(
                ui,
                ("entry_detail_rows", section_index, index),
                (ui.available_width() - 24.0) * 0.5,
                |ui| detail_row(ui, rows[index], show_paths),
            );
            index += 1;
            continue;
        };
        let start = index;
        while index < rows.len()
            && curve_field(&rows[index].label).is_some_and(|(path, _)| path == curve)
        {
            index += 1;
        }
        let curve_rows = &rows[start..index];
        let keys = curve_keys(curve_rows);
        egui::Frame::group(ui.style())
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.strong(&curve);
                ui.horizontal_top(|ui| {
                    let available = ui.available_width();
                    let attributes_width = (available * 0.58).max(180.0).min(available);
                    ui.allocate_ui_with_layout(
                        egui::vec2(attributes_width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            crate::ui_polish::stat_grid_capped(
                                ui,
                                ("entry_curve_rows", section_index, start),
                                (attributes_width - 16.0).max(80.0),
                                |ui| {
                                    for row in curve_rows {
                                        detail_row(ui, row, show_paths);
                                    }
                                },
                            );
                        },
                    );
                    let graph_width = (ui.available_width() - 8.0).max(120.0);
                    let (rect, _) = ui
                        .allocate_exact_size(egui::vec2(graph_width, 132.0), egui::Sense::hover());
                    paint_curve_preview(ui, rect, &keys);
                });
            });
        ui.add_space(crate::ui_polish::SPACE_SM);
    }
}

fn paint_curve_preview(ui: &egui::Ui, rect: egui::Rect, keys: &[CurveKey]) {
    use egui::{Color32, Pos2, Stroke};

    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    painter.rect_filled(rect, 3.0, visuals.extreme_bg_color);
    painter.rect_stroke(
        rect,
        3.0,
        Stroke::new(1.0_f32, visuals.widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    if keys.is_empty() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "No curve keys",
            crate::ui_polish::diagram_font(ui, 0.72),
            visuals.weak_text_color(),
        );
        return;
    }

    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    let top = rect.top() + 8.0;
    let bottom = rect.bottom() - 8.0;
    let min_time = keys
        .iter()
        .map(|key| key.time)
        .fold(f32::INFINITY, f32::min);
    let max_time = keys
        .iter()
        .map(|key| key.time)
        .fold(f32::NEG_INFINITY, f32::max);
    let mut values: Vec<f32> = keys.iter().map(|key| key.value).collect();
    for pair in keys.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        for sample in 1..16 {
            let t = sample as f32 / 16.0;
            values.push(curve_segment(a, b, t).1);
        }
    }
    let min_value = values.iter().copied().fold(f32::INFINITY, f32::min);
    let max_value = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let value_padding = ((max_value - min_value) * 0.08).max(0.05);
    let min_value = min_value - value_padding;
    let max_value = max_value + value_padding;
    let point = |time: f32, value: f32| {
        Pos2::new(
            if max_time > min_time {
                egui::lerp(left..=right, (time - min_time) / (max_time - min_time))
            } else {
                (left + right) * 0.5
            },
            egui::lerp(bottom..=top, (value - min_value) / (max_value - min_value)),
        )
    };
    let grid = Color32::from_gray(65);
    for fraction in [0.25, 0.5, 0.75] {
        let x = egui::lerp(left..=right, fraction);
        let y = egui::lerp(top..=bottom, fraction);
        painter.line_segment(
            [Pos2::new(x, top), Pos2::new(x, bottom)],
            Stroke::new(0.5_f32, grid),
        );
        painter.line_segment(
            [Pos2::new(left, y), Pos2::new(right, y)],
            Stroke::new(0.5_f32, grid),
        );
    }
    let color = visuals.selection.bg_fill;
    for pair in keys.windows(2) {
        let a = pair[0];
        let b = pair[1];
        let duration = b.time - a.time;
        if duration <= 0.0 {
            continue;
        }
        let mut previous = point(a.time, a.value);
        for sample in 1..=32 {
            let t = sample as f32 / 32.0;
            let (time, value) = curve_segment(a, b, t);
            let current = point(time, value);
            painter.line_segment([previous, current], Stroke::new(2.0_f32, color));
            previous = current;
        }
    }
    for key in keys {
        painter.circle_filled(point(key.time, key.value), 3.5, color);
    }
}

// Validate the entry document at the boundary, keeping rendering code focused on navigation.
fn load_document(root: &Path) -> Result<Document, String> {
    let path = safe_path(root, "encyclopedia.json")
        .map_err(|_| "Encyclopedia has not been imported yet.".to_string())?;
    if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err("The local encyclopedia file is too large. Import it again.".into());
    }
    let doc: Document = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map_err(|e| format!("Could not read the local encyclopedia: {e}. Import it again."))?;
    if doc.schema_version != 1 || doc.entries.is_empty() || doc.entries.len() > 20_000 {
        return Err(
            "The local encyclopedia format is unsupported or empty. Import it again.".into(),
        );
    }
    let mut ids = HashSet::new();
    for entry in &doc.entries {
        if entry.id.is_empty()
            || entry.title.is_empty()
            || !ids.insert(&entry.id)
            || entry.category.len() > 20
        {
            return Err("The local encyclopedia contains invalid entries. Import it again.".into());
        }
        if let Some(name) = &entry.image
            && (!crate::common::valid_relative(name) || !name.starts_with("encyclopedia-images/"))
        {
            return Err(
                "The local encyclopedia contains an invalid image path. Import it again.".into(),
            );
        }
    }
    Ok(doc)
}
struct LoadedDetails {
    doc: Option<DetailsDocument>,
    parts: crate::split_data::DetailsParts,
    /// First invalid part, when one degraded. The other parts
    /// still load; this only drives the status line.
    error: Option<String>,
}

/// Read one details file as a JSON value. Absent is `Ok(None)`;
/// present but unreadable, oversized, malformed or a future
/// schema is an error for that part alone.
fn read_details_value(root: &Path, name: &str) -> Result<Option<serde_json::Value>, String> {
    if !root.join(name).exists() {
        return Ok(None);
    }
    let path = safe_path(root, name).map_err(|error| format!("{name}: {error}"))?;
    if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err(format!("{name} is too large"));
    }
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| format!("{name}: {e}"))?;
    if !value.is_object() {
        return Err(format!("{name} is not an object"));
    }
    let version = value["schema_version"].as_u64().unwrap_or(1);
    if version > 1 {
        return Err(format!("{name} uses unsupported schema version {version}"));
    }
    // Shape per part: statistics/acquisition/legacy key entries
    // by id, object reference lists them.
    let entries_ok = match name {
        "encyclopedia-game-reference.json" => value
            .get("entries")
            .is_none_or(|entries| entries.is_array()),
        _ => value
            .get("entries")
            .is_none_or(|entries| entries.is_object()),
    };
    let extra_ok = value
        .get("extra_entries")
        .is_none_or(|entries| entries.is_array());
    if !entries_ok || !extra_ok {
        return Err(format!("{name} has invalid entries"));
    }
    Ok(Some(value))
}

fn load_details(root: &Path) -> LoadedDetails {
    let mut error = None;
    let mut read = |name: &str| match read_details_value(root, name) {
        Ok(value) => value,
        Err(part_error) => {
            // An invalid part degrades alone; the other parts
            // still load.
            if error.is_none() {
                error = Some(part_error);
            }
            None
        }
    };
    let statistics = read("encyclopedia-statistics.json");
    let acquisition = read("encyclopedia-acquisition.json");
    let game_reference = read("encyclopedia-game-reference.json");
    let (merged, parts) = crate::split_data::merge_details(
        statistics.as_ref(),
        acquisition.as_ref(),
        game_reference.as_ref(),
    );
    if merged.is_null() {
        return LoadedDetails {
            doc: None,
            parts,
            error,
        };
    }
    let doc: DetailsDocument = match serde_json::from_value(merged) {
        Ok(doc) => doc,
        Err(part_error) => {
            return LoadedDetails {
                doc: None,
                parts,
                error: Some(error.unwrap_or_else(|| part_error.to_string())),
            };
        }
    };
    if doc.extra_entries.len() > 20_000 {
        return LoadedDetails {
            doc: None,
            parts,
            error: Some("Too many object reference entries".into()),
        };
    }
    for entry in &doc.extra_entries {
        if entry.id.is_empty() || entry.title.is_empty() || entry.category.len() > 20 {
            return LoadedDetails {
                doc: None,
                parts,
                error: Some("Invalid object reference entry".into()),
            };
        }
        if let Some(image) = &entry.image
            && (!crate::common::valid_relative(image) || !image.starts_with("encyclopedia-images/"))
        {
            return LoadedDetails {
                doc: None,
                parts,
                error: Some("Invalid object reference image".into()),
            };
        }
    }
    LoadedDetails {
        doc: Some(doc),
        parts,
        error,
    }
}
// Resolve imported image paths inside the dataset directory before loading them.
fn safe_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    if !crate::common::valid_relative(name) {
        return Err("Invalid local file path".into());
    }
    let canonical_root = root.canonicalize().map_err(|e| e.to_string())?;
    let canonical = canonical_root
        .join(name)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !canonical.starts_with(&canonical_root) || !canonical.is_file() {
        return Err("File is outside the imported data folder".into());
    }
    Ok(canonical)
}
fn load_texture(
    ctx: &egui::Context,
    root: &Path,
    name: &str,
) -> Result<egui::TextureHandle, String> {
    let path = safe_path(root, name)?;
    if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
        return Err("Image is too large".into());
    }
    let decoded = crate::common::decode_image_path(
        &path,
        8192,
        256 * 1024 * 1024,
        Some("Expected a PNG image"),
    )?;
    let limit = ctx.input(|input| input.max_texture_side).clamp(1, 4096) as u32;
    let decoded = if decoded.width() > limit || decoded.height() > limit {
        decoded.thumbnail(limit, limit)
    } else {
        decoded
    }
    .to_rgba8();
    let size = [decoded.width() as usize, decoded.height() as usize];
    Ok(ctx.load_texture(
        format!("encyclopedia/{name}"),
        egui::ColorImage::from_rgba_unmultiplied(size, decoded.as_raw()),
        egui::TextureOptions::LINEAR,
    ))
}
fn fit_size(image: egui::Vec2, available: egui::Vec2) -> egui::Vec2 {
    image
        * (available.x.max(1.0) / image.x)
            .min(available.y.max(1.0) / image.y)
            .min(1.0)
}
fn build_tree(entries: &[Entry]) -> Vec<Node> {
    fn insert(nodes: &mut Vec<Node>, categories: &[String], entry: usize, key: &mut usize) {
        if categories.is_empty() {
            nodes.push(Node::Entry(entry));
            return;
        }
        let index = nodes
            .iter()
            .position(|n| matches!(n, Node::Category{name, ..} if name == &categories[0]));
        let index = index.unwrap_or_else(|| {
            let index = nodes.len();
            nodes.push(Node::Category {
                name: categories[0].clone(),
                key: *key,
                children: vec![],
            });
            *key += 1;
            index
        });
        if let Node::Category { children, .. } = &mut nodes[index] {
            insert(children, &categories[1..], entry, key);
        }
    }
    let mut result = vec![];
    let mut key = 0;
    for (index, entry) in entries.iter().enumerate() {
        insert(&mut result, &entry.category, index, &mut key);
    }
    fn sort_nodes(nodes: &mut [Node], entries: &[Entry]) {
        for node in nodes.iter_mut() {
            if let Node::Category { children, .. } = node {
                sort_nodes(children, entries);
            }
        }
        fn label<'a>(node: &'a Node, entries: &'a [Entry]) -> &'a str {
            match node {
                Node::Category { name, .. } => name,
                Node::Entry(index) => &entries[*index].title,
            }
        }
        nodes.sort_by_cached_key(|node| label(node, entries).to_lowercase());
    }
    sort_nodes(&mut result, entries);
    result
}
fn all_keys(nodes: &[Node], open: &mut HashSet<usize>) {
    for node in nodes {
        if let Node::Category { key, children, .. } = node {
            open.insert(*key);
            all_keys(children, open);
        }
    }
}
fn visible(node: &Node, matches: &[bool]) -> bool {
    match node {
        Node::Entry(index) => matches[*index],
        Node::Category { children, .. } => children.iter().any(|n| visible(n, matches)),
    }
}
#[allow(clippy::too_many_arguments)]
fn tree_ui(
    ui: &mut egui::Ui,
    nodes: &[Node],
    entries: &[Entry],
    matches: &[bool],
    open: &mut HashSet<usize>,
    selected: &mut Option<usize>,
    save: Option<&serde_json::Value>,
    evidence: &crate::reachability::Evidence,
    coverage: AcquisitionCoverage,
) {
    for node in nodes {
        if !visible(node, matches) {
            continue;
        }
        match node {
            Node::Entry(index) => {
                let entry = &entries[*index];
                let display = entry_label(entry);
                let label = if entry.unlocked && save.is_none() {
                    RichText::new(&display).color(crate::ui_polish::GREEN())
                } else if let Some(save) = save {
                    // Green means obtained (done) only; missing is muted,
                    // not red (red is for destructive actions).
                    let color = if entry_obtained(save, entry) {
                        crate::ui_polish::GREEN()
                    } else {
                        crate::ui_polish::MUTED()
                    };
                    RichText::new(&display).color(color)
                } else {
                    RichText::new(&display)
                };
                let unused = entry_is_unused(entry, evidence, coverage);
                if crate::ui_polish::selectable_row_tagged(
                    ui,
                    *selected == Some(*index),
                    label,
                    &display,
                    ui.available_width(),
                    unused.then_some("Unused"),
                )
                .clicked()
                {
                    *selected = Some(*index);
                }
            }
            Node::Category {
                name,
                key,
                children,
            } => {
                let expanded = open.contains(key);
                let response = crate::ui_polish::collapsing_header(ui, name)
                    .id_salt(("encyclopedia_category", key))
                    .open(Some(expanded))
                    .show(ui, |ui| {
                        tree_ui(
                            ui, children, entries, matches, open, selected, save, evidence,
                            coverage,
                        )
                    });
                if response.header_response.clicked() {
                    if expanded {
                        open.remove(key);
                    } else {
                        open.insert(*key);
                    }
                }
            }
        }
    }
}
/// Unity rich-text tags are presentation instructions, not text to display.
fn plain_text(body: &str) -> String {
    text_parts(body).into_iter().map(|(text, _)| text).collect()
}
fn text_parts(body: &str) -> Vec<(String, bool)> {
    let mut parts = vec![];
    let mut rest = body;
    let mut bold = false;
    while let Some(start) = rest.find('<') {
        if start > 0 {
            parts.push((rest[..start].to_string(), bold));
        }
        let tail = &rest[start..];
        let Some(end) = tail.find('>') else {
            parts.push((tail.to_string(), bold));
            return parts;
        };
        let tag = tail[1..end].trim().to_lowercase();
        match tag.as_str() {
            "b" => bold = true,
            "/b" => bold = false,
            "br" | "br/" | "br /" | "/p" => parts.push(("\n".into(), bold)),
            _ => {
                // Preserve ordinary comparisons, but omit Unity's formatting/sprite tags.
                if !(tag.starts_with("color")
                    || tag.starts_with("/color")
                    || tag.starts_with("size")
                    || tag.starts_with("/size")
                    || tag == "i"
                    || tag == "/i"
                    || tag == "p"
                    || tag.starts_with("sprite")
                    || tag.starts_with("align")
                    || tag.starts_with("/align"))
                {
                    parts.push((tail[..=end].to_string(), bold));
                }
            }
        }
        rest = &tail[end + 1..];
    }
    parts.push((rest.to_string(), bold));
    for (text, _) in &mut parts {
        *text = text
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
            .replace("&quot;", "\"")
            .replace("&nbsp;", " ");
    }
    parts
}
fn rich_text(body: &str, ui: &egui::Ui) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for (text, bold) in text_parts(body) {
        let mut font = egui::TextStyle::Body.resolve(ui.style());
        if bold {
            font.size += 1.0;
        }
        job.append(
            &text,
            0.0,
            egui::TextFormat {
                font_id: font,
                color: if bold {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().text_color()
                },
                ..Default::default()
            },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curve_key_parser_groups_indexed_animation_curve_fields() {
        let rows: Vec<_> = [
            ("pitchMultiplier / m_Curve / [0] / Time", "0"),
            ("pitchMultiplier / m_Curve / [0] / Value", "0"),
            ("pitchMultiplier / m_Curve / [0] / Out slope", "1"),
            ("pitchMultiplier / m_Curve / [0] / Weighted mode", "0"),
            ("pitchMultiplier / m_Curve / [1] / Time", "1"),
            ("pitchMultiplier / m_Curve / [1] / Value", "1"),
            ("pitchMultiplier / m_Curve / [1] / In slope", "1"),
        ]
        .into_iter()
        .map(|(label, value)| DetailRow {
            label: label.into(),
            value: value.into(),
            source: None,
        })
        .collect();
        let refs: Vec<_> = rows.iter().collect();

        assert_eq!(
            curve_field(&rows[0].label)
                .as_ref()
                .map(|(path, _)| path.as_str()),
            Some("pitchMultiplier / m_Curve")
        );
        assert_eq!(
            curve_keys(&refs),
            vec![
                CurveKey {
                    time: 0.0,
                    value: 0.0,
                    out_slope: 1.0,
                    weighted_mode: 0,
                    ..Default::default()
                },
                CurveKey {
                    time: 1.0,
                    value: 1.0,
                    in_slope: 1.0,
                    ..Default::default()
                },
            ]
        );
        assert!(curve_field("Health / Value").is_none());
    }

    fn labels(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn collect(shape: &egui::Shape, result: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(t) => {
                    result.push((t.galley.job.text.clone(), t.pos + t.galley.size() * 0.5))
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, result)
                    }
                }
                _ => {}
            }
        }
        let mut result = vec![];
        for s in &output.shapes {
            collect(&s.shape, &mut result);
        }
        result
    }
    fn render(
        app: &mut Encyclopedia,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 800.),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                app.ui(ctx);
            },
        )
    }
    fn click_label(app: &mut Encyclopedia, ctx: &egui::Context, label: &str) {
        let out = render(app, ctx, vec![]);
        let pos = labels(&out)
            .iter()
            .find(|(s, _)| s == label)
            .unwrap_or_else(|| panic!("Missing {label}"))
            .1;
        for pressed in [true, false] {
            render(
                app,
                ctx,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_search_benchmark_when_requested() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        let mut app = Encyclopedia::new(root);
        assert!(app.error.is_none());
        let start = std::time::Instant::now();
        for _ in 0..100 {
            std::hint::black_box(
                app.entries
                    .iter()
                    .filter(|e| matches_query(e, "fish"))
                    .count(),
            );
        }
        let baseline = start.elapsed().as_secs_f64() * 1e6 / 100.;
        app.search_results("fish");
        let start = std::time::Instant::now();
        for _ in 0..1000 {
            std::hint::black_box(app.search_results("fish"));
        }
        println!(
            "encyclopedia search: uncached {baseline:.3} us/call; cached {:.3} us/call",
            start.elapsed().as_secs_f64() * 1e6 / 1000.
        );
    }
    #[test]
    fn search_index_matches_original_predicates_and_reuses_results() {
        let mut app = Encyclopedia::new(std::env::temp_dir().join("atlas-no-search-inputs"));
        app.entries = vec![
            entry("Fish", &["Life"]),
            entry("tech:Knife", &["Object Reference", "Tools"]),
            entry("REMOVED", &[]),
        ];
        app.rebuild_search_index();
        for unused in [false, true] {
            for only_unused in [false, true] {
                app.show_unused = unused;
                app.show_only_unused = only_unused;
                for query in ["", "fish", "tools", "removed", "absent"] {
                    let a = app.search_results(query);
                    let b = app.search_results(query);
                    assert!(std::sync::Arc::ptr_eq(&a, &b));
                    for (i, e) in app.entries.iter().enumerate() {
                        let entry_unused =
                            entry_is_unused(e, &app.reachability, AcquisitionCoverage::default());
                        let unused_visible = if only_unused {
                            entry_unused
                        } else {
                            unused || !entry_unused
                        };
                        let expected = unused_visible && matches_query(e, query);
                        assert_eq!(a.pda[i] || a.reference[i], expected);
                    }
                }
            }
        }
    }
    #[test]
    fn unused_filter_preserves_real_corruption_text_and_unknown_routes() {
        let evidence = crate::reachability::Evidence::default();
        let mut valid = entry("Valid", &["Technical"]);
        valid.body = "The transmission was corrupted, but some data remains.".into();
        assert!(!entry_is_unused(
            &valid,
            &evidence,
            AcquisitionCoverage::default()
        ));
        let mut placeholder = entry("Placeholder", &["Technical"]);
        placeholder.body = "<b>CORRUPTED</b>".into();
        assert!(entry_is_unused(
            &placeholder,
            &evidence,
            AcquisitionCoverage::default()
        ));
        placeholder.body = "CORRUPTED - Info moved to display case".into();
        assert!(entry_is_unused(
            &placeholder,
            &evidence,
            AcquisitionCoverage::default()
        ));
        placeholder.body = "CORRUPTED data was recovered from the terminal.".into();
        assert!(!entry_is_unused(
            &placeholder,
            &evidence,
            AcquisitionCoverage::default()
        ));
        let mut removed = entry("Removed", &[]);
        removed.title = "REMOVED".into();
        assert!(entry_is_unused(
            &removed,
            &evidence,
            AcquisitionCoverage::default()
        ));
        valid.deprecated = true;
        assert!(entry_is_unused(
            &valid,
            &evidence,
            AcquisitionCoverage::default()
        ));
        valid.id = "tech:DebugThing".into();
        assert!(entry_is_unused(
            &valid,
            &evidence,
            AcquisitionCoverage::default()
        ));

        // Placeholder markers apply to tech: reference entries too;
        // they do not bypass classification by returning early.
        let mut tech_placeholder = entry("tech:RemovedThing", &["Object Reference"]);
        tech_placeholder.title = "REMOVED".into();
        let complete =
            crate::reachability::Evidence::complete_for_test(&["RemovedThing"], &[], &[], &[]);
        assert!(entry_is_unused(
            &tech_placeholder,
            &complete,
            AcquisitionCoverage::default()
        ));

        // A legacy-only tech: entry stays visible when reachability
        // evidence is incomplete.
        let mut legacy = entry("tech:LegacyThing", &["Object Reference"]);
        legacy.title = "Legacy Thing".into();
        assert!(!entry_is_unused(
            &legacy,
            &evidence,
            AcquisitionCoverage::default()
        ));
    }
    #[test]
    fn unused_filter_classifies_orphan_resources_without_hiding_authored_entries() {
        let evidence = crate::reachability::Evidence::complete_for_test(
            &["PlacedOre"],
            &["DroppedOre"],
            &["SourcedOre"],
            &["FragmentOre"],
        );
        let scanner_entry = |id: &str, tech: &str, components: &[&str]| {
            let mut value = entry(id, &["Geological Data"]);
            value.details.present = true;
            value.details.techtypes = vec![tech.into()];
            value.details.acquisition = vec![Acquisition {
                method: "Scanning".into(),
                description: format!("Scan {tech}."),
                source: None,
            }];
            value.details.sections = components
                .iter()
                .map(|component| DetailSection {
                    title: format!("{tech} – {component} defaults"),
                    rows: vec![],
                    notes: vec![],
                    source: None,
                })
                .collect();
            value
        };
        for (id, tech, components) in [
            (
                "Mercury",
                "MercuryOre",
                &["ResourceTracker", "Pickupable"][..],
            ),
            (
                "BasaltOutcrops",
                "BasaltChunk",
                &["ResourceTracker", "BreakableResource"][..],
            ),
        ] {
            assert!(
                entry_is_unused(
                    &scanner_entry(id, tech, components),
                    &evidence,
                    AcquisitionCoverage::default()
                ),
                "{id}"
            );
        }
        for (id, tech, components) in [
            (
                "Placed",
                "PlacedOre",
                &["ResourceTracker", "Pickupable"][..],
            ),
            (
                "Dropped",
                "DroppedOre",
                &["ResourceTracker", "Pickupable"][..],
            ),
            (
                "Sourced",
                "SourcedOre",
                &["ResourceTracker", "Pickupable"][..],
            ),
            ("Fragment", "FragmentOre", &["EntityTag", "TechTag"][..]),
            ("Authored", "PrecursorThing", &[][..]),
            ("Creature", "CuteFish", &["CreatureUtils", "LiveMixin"][..]),
            (
                "Flora",
                "BloodGrass",
                &["EntityTag", "LargeWorldEntity"][..],
            ),
        ] {
            assert!(
                !entry_is_unused(
                    &scanner_entry(id, tech, components),
                    &evidence,
                    AcquisitionCoverage::default()
                ),
                "{id}"
            );
        }
        let mut story = scanner_entry(
            "StoryResource",
            "MercuryOre",
            &["ResourceTracker", "Pickupable"],
        );
        story.details.acquisition.push(Acquisition {
            method: "Story".into(),
            description: "Granted by a story goal.".into(),
            source: None,
        });
        assert!(!entry_is_unused(
            &story,
            &evidence,
            AcquisitionCoverage::default()
        ));
    }
    #[test]
    fn static_body_is_placeholder_despite_scan_routes() {
        let evidence = crate::reachability::Evidence::default();
        let mut old = entry("OldEnzymes", &["Advanced Theories"]);
        old.body = "STATIC".into();
        assert!(entry_is_unused(
            &old,
            &evidence,
            AcquisitionCoverage::default()
        ));

        // Scanner records survive for creatures that cannot be
        // scanned, with one route per alias TechType; that is not
        // proof the entry is obtainable.
        let mut emperor = entry("EmperorLeviathan", &["Fauna", "Leviathans"]);
        emperor.body = "STATIC".into();
        emperor.details.present = true;
        emperor.details.techtypes = vec!["EmperorLeviathan".into(), "Emperor".into()];
        emperor.details.acquisition = vec![
            Acquisition {
                method: "Scanning".into(),
                description: "Scan EmperorLeviathan; scan duration 9 seconds.".into(),
                source: Some("PDAData.scanner".into()),
            },
            Acquisition {
                method: "Scanning".into(),
                description: "Scan Emperor; scan duration 9 seconds.".into(),
                source: Some("PDAData.scanner".into()),
            },
        ];
        assert!(entry_is_unused(
            &emperor,
            &evidence,
            AcquisitionCoverage::default()
        ));

        // A blueprint route grants the TechType, not the entry,
        // so it does not rescue a STATIC body either.
        emperor.details.acquisition.push(Acquisition {
            method: "Blueprint scanning".into(),
            description: "Scan EmperorFragment; 3 scans required.".into(),
            source: None,
        });
        assert!(entry_is_unused(
            &emperor,
            &evidence,
            AcquisitionCoverage::default()
        ));
        // An entry-granting route proves the entry is really granted.
        emperor.details.acquisition.push(Acquisition {
            method: "Story".into(),
            description: "Granted by a story goal.".into(),
            source: None,
        });
        assert!(!entry_is_unused(
            &emperor,
            &evidence,
            AcquisitionCoverage::default()
        ));
    }
    #[test]
    fn alias_techtypes_do_not_duplicate_routes_or_statistics() {
        let mut value = entry("EmperorLeviathan", &["Fauna", "Leviathans"]);
        value.details.techtypes = vec!["EmperorLeviathan".into(), "Emperor".into()];
        value.details.acquisition = vec![
            Acquisition {
                method: "Scanning".into(),
                description: "Scan EmperorLeviathan; scan duration 9 seconds.".into(),
                source: None,
            },
            Acquisition {
                method: "Scanning".into(),
                description: "Scan Emperor; scan duration 9 seconds.".into(),
                source: None,
            },
            Acquisition {
                method: "Scanning".into(),
                description: "Scan Emperor; scan duration 20 seconds.".into(),
                source: None,
            },
        ];
        let section = |tech: &str, health: &str| DetailSection {
            title: format!("{tech} – Item Statistics"),
            rows: vec![DetailRow {
                label: "Health".into(),
                value: health.into(),
                source: Some(format!("tech-info.json: {tech}")),
            }],
            notes: vec![],
            source: None,
        };
        value.details.sections = vec![
            section("EmperorLeviathan", "100"),
            section("Emperor", "100"),
            section("Emperor", "50"),
        ];
        dedupe_alias_details(&mut value);
        // Identical alias routes/sections collapse; genuinely
        // different durations and values stay.
        assert_eq!(value.details.acquisition.len(), 2);
        assert_eq!(value.details.sections.len(), 2);
        assert_eq!(value.details.techtypes.len(), 2);
    }
    #[test]
    fn pda_entry_without_any_acquisition_route_stays_visible() {
        let complete =
            crate::reachability::Evidence::complete_for_test(&["PlacedThing"], &[], &[], &[]);
        // Real PDA body and imported details, but no recovered
        // route. Authored PDA pickups and terminal downloads are
        // not recovered as acquisition routes yet, and ordinary
        // obtainable logs look exactly like this in real data, so
        // absence must not hide the entry even on complete
        // reachability evidence.
        let mut orphan = entry("OrphanTheory", &["Advanced Theories"]);
        orphan.body = "A real-sounding theory entry.".into();
        orphan.details.present = true;
        assert!(!entry_is_unused(
            &orphan,
            &complete,
            AcquisitionCoverage::default()
        ));
        assert!(entry_is_unused(
            &orphan,
            &complete,
            AcquisitionCoverage { complete: true }
        ));
        orphan.details.present = false;
        assert!(!entry_is_unused(
            &orphan,
            &complete,
            AcquisitionCoverage::default()
        ));
    }
    #[test]
    fn obtained_status_uses_exact_encyclopedia_key_for_pda_entries() {
        crate::identifiers::register_tech_ids([("SyntheticCutter", 424_242)]);
        let mut value = entry("SyntheticCutter", &["Equipment"]);
        value.title = "Synthetic Cutter".into();
        value.details.techtypes = vec!["SyntheticCutter".into()];
        // Exact encyclopedia key, matched case-insensitively as the
        // game mapping is.
        assert!(entry_obtained(
            &serde_json::json!({"encyclopedia": ["syntheticcutter"]}),
            &value
        ));
        // Blueprint known, scan completed, analysis done, item held
        // or equipped: none of these adds the encyclopedia entry in
        // game code, so none marks it obtained.
        for save in [
            serde_json::json!({"known_tech": [424242]}),
            serde_json::json!({"scanned_tech": [424242]}),
            serde_json::json!({"analyzed_tech": [424242]}),
            serde_json::json!({"inventory_items": [{"tech": "SyntheticCutter"}]}),
            serde_json::json!({"inventories": {"Equipment": ["Synthetic Cutter"]}}),
            serde_json::json!({"encyclopedia": ["Other/SyntheticCutter"]}),
        ] {
            assert!(!entry_obtained(&save, &value), "{save}");
        }
        // PDAEncyclopedia.Initialize adds unlocked entries at
        // startup, so the flag obtains the entry even with no
        // save records at all.
        value.unlocked = true;
        assert!(entry_obtained(&serde_json::json!({}), &value));
        assert!(entry_obtained(
            &serde_json::json!({"encyclopedia": ["SyntheticCutter"]}),
            &value
        ));
        // Object Reference tech: rows are TechType records, so tech
        // evidence is the right check there.
        let reference = entry("tech:SyntheticCutter", &["Object Reference"]);
        assert!(entry_obtained(
            &serde_json::json!({"known_tech": [424242]}),
            &reference
        ));
        assert!(entry_obtained(
            &serde_json::json!({"inventory_items": [{"tech": "SyntheticCutter"}]}),
            &reference
        ));
    }
    #[test]
    fn unused_toggle_reveals_entries_without_changing_imported_data() {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        let mut app = Encyclopedia::new(std::env::temp_dir().join("atlas-absent-polish-data"));
        app.error = None;
        app.entries = vec![entry("Normal", &[]), entry("REMOVED", &[])];
        app.tree = build_tree(&app.entries);
        app.rebuild_search_index();
        render(&mut app, &ctx, vec![]);
        let out = render(&mut app, &ctx, vec![]);
        assert!(labels(&out).iter().any(|(t, _)| t == "Normal"));
        assert!(!labels(&out).iter().any(|(t, _)| t == "REMOVED"));
        click_label(&mut app, &ctx, "Show Unused Entries");
        let out = render(&mut app, &ctx, vec![]);
        assert!(labels(&out).iter().any(|(t, _)| t == "REMOVED"));
        assert_eq!(app.entries.len(), 2);
    }
    #[test]
    fn pda_audio_joins_exact_ids_and_explicit_unlocks_only() {
        let root =
            std::env::temp_dir().join(format!("atlas-pda-audio-polish-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("event-audio.json"),serde_json::json!({"tracks":{"pda-log":{"audio":[{"path":"event-audio/test.wav","label":"Voice Log"}]}}}).to_string()).unwrap();
        std::fs::write(root.join("events.json"),serde_json::json!({"events":[{"id":"pda-log","audio":[{"path":"event-audio/test.wav"}]},{"id":"download","effects":["Add encyclopedia entry terminal."],"audio":[{"path":"event-audio/terminal.wav"}]}]}).to_string()).unwrap();
        let map = load_entry_audio(&root);
        assert_eq!(map["pda-log"].len(), 1);
        assert_eq!(map["terminal"][0].path, "event-audio/terminal.wav");
        assert!(!map.contains_key("pda-log-2"));
        let mut app = Encyclopedia::new(root.clone());
        app.error = None;
        app.entries = vec![entry("pda-log", &[])];
        app.tree = build_tree(&app.entries);
        app.rebuild_search_index();
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let out = render(&mut app, &ctx, vec![]);
        assert!(labels(&out).iter().any(|(t, _)| t == "Play"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn survivor_voice_logs_use_exact_bank_ids_and_exclude_pickup_cues() {
        let root =
            std::env::temp_dir().join(format!("atlas-survivor-audio-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("event-audio.json"), serde_json::json!({"tracks":{
            "Lifepod1":{"audio":[{"path":"event-audio/notification.wav","source_event":"event:/loot/new_PDA_data"}]},
            "bank-audio:aurora":{"audio":[{"path":"event-audio/aurora.wav","source_event":"event:/player/story/VO/Ency_Lifepod1"}]},
            "bank-audio:degasi":{"audio":[{"path":"event-audio/degasi.wav","source_event":"event:/player/story/VO/Ency_JellyPDAObservatory"}]},
            "text-only":{"audio":[{"path":"event-audio/notification.wav","source_event":"event:/tools/scanner/new_PDA_data"}]}
        }}).to_string()).unwrap();
        let map = load_entry_audio(&root);
        assert_eq!(map["Lifepod1"].len(), 1);
        assert_eq!(map["Lifepod1"][0].path, "event-audio/aurora.wav");
        assert_eq!(map["JellyPDAObservatory"][0].path, "event-audio/degasi.wav");
        assert_eq!(map["JellyPDAObservatory"][0].kind, "voice");
        assert!(!map.contains_key("text-only"));
        assert!(!map.contains_key("Lifepod12"));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn pda_and_reference_panels_expand_and_collapse_independently() {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut app = Encyclopedia::new(std::env::temp_dir().join("atlas-empty-panels-test"));
        app.error = None;
        app.entries = vec![
            entry("Fish", &["Life"]),
            entry("tech:Knife", &["Object Reference", "Tools"]),
        ];
        app.tree = build_tree(&app.entries);
        app.rebuild_search_index();
        render(&mut app, &ctx, vec![]);
        let out = render(&mut app, &ctx, vec![]);
        let text = labels(&out);
        assert!(text.iter().any(|(s, _)| s == "PDA Entries"));
        assert!(text.iter().any(|(s, _)| s == "Object Reference"));
        assert!(!text.iter().any(|(s, _)| s == "tech:Knife"));
        click_label(&mut app, &ctx, "Expand All");
        let out = render(&mut app, &ctx, vec![]);
        let text = labels(&out);
        assert!(text.iter().any(|(s, _)| s == "Life"));
        assert!(text.iter().any(|(s, _)| s == "tech:Knife"), "{text:?}");
        click_label(&mut app, &ctx, "Life");
        let out = render(&mut app, &ctx, vec![]);
        let text = labels(&out);
        assert!(text.iter().any(|(s, _)| s == "Life"));
        assert!(!text.iter().any(|(s, _)| s == "Fish"));
        assert!(text.iter().any(|(s, _)| s == "tech:Knife"), "{text:?}");
        click_label(&mut app, &ctx, "Collapse All");
        let out = render(&mut app, &ctx, vec![]);
        assert!(!labels(&out).iter().any(|(s, _)| s == "tech:Knife"));
    }
    fn entry(id: &str, category: &[&str]) -> Entry {
        Entry {
            id: id.into(),
            title: id.into(),
            category: category.iter().map(|s| s.to_string()).collect(),
            body: "Body".into(),
            image: None,
            unused: false,
            deprecated: false,
            enabled: None,
            kind: None,
            unlocked: false,
            details: EntryDetails::default(),
        }
    }
    #[test]
    fn tree_matches_game_alphabetical_sibling_order() {
        let entries = vec![
            entry("z", &["Life", "Fauna"]),
            entry("a", &["Technical"]),
            entry("b", &["Life", "Flora"]),
            entry("c", &["Life", "Fauna"]),
        ];
        let tree = build_tree(&entries);
        let Node::Category { name, children, .. } = &tree[0] else {
            panic!()
        };
        assert_eq!(name, "Life");
        let Node::Category { name, children, .. } = &children[0] else {
            panic!()
        };
        assert_eq!(name, "Fauna");
        assert!(matches!(children[..], [Node::Entry(3), Node::Entry(0)]));
        let mut open = HashSet::new();
        all_keys(&tree, &mut open);
        assert_eq!(open.len(), 4);
        assert!(visible(&tree[0], &[false, false, false, true]));
        assert!(!visible(&tree[1], &[false, false, false, true]));
    }
    #[test]
    fn unity_text_preserves_lines_unicode_and_comparisons() {
        assert_eq!(
            plain_text("<color=#fff><b>生命</b></color><br>One\nTwo &amp; Three < 5 > 2"),
            "生命\nOne\nTwo & Three < 5 > 2"
        );
        assert_eq!(text_parts("<b>Strong</b>")[0], ("Strong".into(), true));
    }
    #[test]
    fn paths_cannot_escape_cache() {
        for path in [
            "../secret",
            "/tmp/secret",
            "encyclopedia-images/../../secret",
            "C:\\secret",
            "encyclopedia-images\\x.png",
        ] {
            assert!(!crate::common::valid_relative(path), "{path}");
        }
        assert!(crate::common::valid_relative(
            "encyclopedia-images/fish.png"
        ));
    }
    #[test]
    fn missing_data_renders_import_action_without_map_data() {
        let mut app =
            Encyclopedia::new(std::env::temp_dir().join("atlas-nonexistent-encyclopedia-fixture"));
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(!app.ui(ctx));
        });
        assert!(app.error.is_some());
        assert!(!output.shapes.is_empty());
    }
    #[test]
    fn fit_image_preserves_aspect_and_never_upscales() {
        assert_eq!(
            fit_size(egui::vec2(200.0, 100.0), egui::vec2(100.0, 100.0)),
            egui::vec2(100.0, 50.0)
        );
        assert_eq!(
            fit_size(egui::vec2(200.0, 100.0), egui::vec2(1000.0, 1000.0)),
            egui::vec2(200.0, 100.0)
        );
    }
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "atlas-encyclopedia-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(path.join("encyclopedia-images")).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn local_png_decodes_to_texture_and_bad_images_fail() {
        let fixture = Fixture::new();
        let pixels = image::RgbaImage::from_pixel(4, 2, image::Rgba([10, 20, 30, 255]));
        pixels
            .save(fixture.0.join("encyclopedia-images/fish.png"))
            .unwrap();
        let ctx = egui::Context::default();
        let texture = load_texture(&ctx, &fixture.0, "encyclopedia-images/fish.png").unwrap();
        assert_eq!(texture.size(), [4, 2]);
        std::fs::write(fixture.0.join("encyclopedia-images/bad.png"), b"not a PNG").unwrap();
        assert!(load_texture(&ctx, &fixture.0, "encyclopedia-images/bad.png").is_err());
        assert!(load_texture(&ctx, &fixture.0, "../fish.png").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlink_to_outside_data_is_rejected() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        std::fs::write(outside.0.join("secret.png"), b"secret").unwrap();
        std::os::unix::fs::symlink(
            outside.0.join("secret.png"),
            fixture.0.join("encyclopedia-images/escape.png"),
        )
        .unwrap();
        assert!(safe_path(&fixture.0, "encyclopedia-images/escape.png").is_err());
    }
    #[test]
    fn category_name_click_opens_and_closes_children() {
        let ctx = egui::Context::default();
        let entries = vec![entry("Peeper", &["Life"])];
        let tree = build_tree(&entries);
        let mut open = HashSet::new();
        let mut selected = None;
        let mut render = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tree_ui(
                        ui,
                        &tree,
                        &entries,
                        &[true],
                        &mut open,
                        &mut selected,
                        None,
                        &crate::reachability::Evidence::default(),
                        AcquisitionCoverage::default(),
                    )
                });
            });
            !open.is_empty()
        };
        assert!(!render(vec![]));
        let click = || {
            vec![
                egui::Event::PointerMoved(egui::pos2(35.0, 18.0)),
                egui::Event::PointerButton {
                    pos: egui::pos2(35.0, 18.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: egui::pos2(35.0, 18.0),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };
        assert!(render(click()));
        // A second click closes it again; selection remains independent.
        assert!(!render(click()));
        assert!(open.is_empty());
        assert!(selected.is_none());
    }
    #[test]
    fn search_expands_categories_then_restores_user_collapse_state() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Peeper","category":["Life","Fauna"],"body":"Strong fins"}]}"#).unwrap();
        let mut app = Encyclopedia::new(fixture.0.clone());
        let ctx = egui::Context::default();
        assert!(app.open.is_empty());
        app.search = "fins".into();
        let _ = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert_eq!(app.open.len(), 2);
        app.search.clear();
        let _ = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(app.open.is_empty());
        assert!(app.error.is_none());
    }
    #[test]
    fn selected_entry_and_enlarged_image_render_from_local_files() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Peeper","category":["Life"],"body":"<b>Fins</b>\nStrong","image":"encyclopedia-images/fish.png"}]}"#).unwrap();
        image::RgbaImage::from_pixel(10, 5, image::Rgba([0, 100, 200, 255]))
            .save(fixture.0.join("encyclopedia-images/fish.png"))
            .unwrap();
        let mut app = Encyclopedia::new(fixture.0.clone());
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(matches!(app.image, Some((_, Ok(_)))));
        assert!(!output.textures_delta.set.is_empty());
        app.enlarged = true;
        app.fit = false;
        app.zoom = 2.0;
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(app.enlarged);
        assert!(!output.shapes.is_empty());
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn imported_game_entry_image_opens_by_clicking() {
        let Some(root) = std::env::var_os("ATLAS_TEST_DATA").map(PathBuf::from) else {
            return;
        };
        if !root.join("encyclopedia.json").is_file() {
            return;
        }
        let mut app = Encyclopedia::new(root);
        assert!(app.error.is_none(), "{:?}", app.error);
        app.selected = app.entries.iter().position(|entry| entry.id == "Peeper");
        assert!(app.selected.is_some());
        let ctx = egui::Context::default();
        let mut frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 930.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.ui(ctx);
                },
            )
        };
        frame(vec![]);
        let output = frame(vec![]);
        let position = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                    Some(mesh.calc_bounds().center())
                }
                egui::Shape::Rect(rect) if rect.brush.is_some() => Some(rect.rect.center()),
                _ => None,
            })
            .expect("Entry image must be displayed");
        frame(vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        }]);
        assert!(app.enlarged);
        assert!(matches!(app.image, Some((_, Ok(_)))));
    }
    #[test]
    fn duplicate_entries_and_invalid_image_paths_need_reimport() {
        let fixture = Fixture::new();
        for json in [
            r#"{"schema_version":1,"entries":[{"id":"A","title":"A","category":[],"body":"","image":"../secret.png"}]}"#,
            r#"{"schema_version":1,"entries":[{"id":"A","title":"A","category":[],"body":""},{"id":"A","title":"B","category":[],"body":""}]}"#,
        ] {
            std::fs::write(fixture.0.join("encyclopedia.json"), json).unwrap();
            assert!(load_document(&fixture.0).is_err());
        }
    }
    #[test]
    fn optional_sourced_details_merge_without_requiring_media() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Fish","category":["Life"],"body":"Entry"}]}"#).unwrap();
        std::fs::write(fixture.0.join("encyclopedia-statistics.json"), r#"{"schema_version":1,"entries":{"Fish":{"sections":[{"title":"Stats","rows":[{"label":"Health","value":"80","source":"Test fixture component"}],"notes":[{"text":"Synthetic rule","source":"Test fixture rule"}]}],"techtypes":["Fish"]}}}"#).unwrap();
        std::fs::write(fixture.0.join("encyclopedia-acquisition.json"), r#"{"schema_version":1,"entries":{"Fish":{"acquisition":[{"method":"Scan","description":"Synthetic scan target","source":"Test fixture scanner"}],"techtypes":["Fish"]}}}"#).unwrap();
        let mut app = Encyclopedia::new(fixture.0.clone());
        assert!(app.error.is_none());
        assert_eq!(
            app.details_status.as_deref(),
            Some("Not imported: Object Reference.")
        );
        assert_eq!(app.entries[0].details.sections[0].rows[0].value, "80");
        assert_eq!(app.entries[0].details.acquisition[0].method, "Scan");
        assert!(matches_query(&app.entries[0], "health"));
        assert!(matches_query(&app.entries[0], "synthetic rule"));
        assert!(!matches_query(&app.entries[0], "absentword"));
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(!output.shapes.is_empty());
        fn text(shape: &egui::epaint::Shape) -> String {
            match shape {
                egui::epaint::Shape::Text(shape) => shape.galley.job.text.clone(),
                egui::epaint::Shape::Vec(shapes) => {
                    shapes.iter().map(text).collect::<Vec<_>>().join("\n")
                }
                _ => String::new(),
            }
        }
        let rendered = output
            .shapes
            .iter()
            .map(|shape| text(&shape.shape))
            .collect::<Vec<_>>()
            .join("\n");
        // Fresh defaults: PDA Entry expanded, Acquisition and
        // detail sections collapsed until opened.
        for expected in ["PDA Entry", "Entry", "Acquisition and Unlock", "Stats"] {
            assert!(
                rendered.contains(expected),
                "missing visible {expected}: {rendered}"
            );
        }
        for collapsed in ["Scan", "Health", "Synthetic rule"] {
            assert!(
                !rendered.contains(collapsed),
                "collapsed section rendered {collapsed}: {rendered}"
            );
        }
    }
    #[test]
    fn invalid_optional_details_preserve_original_entry() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Fish","category":[],"body":"Original entry"}]}"#).unwrap();
        std::fs::write(
            fixture.0.join("encyclopedia-statistics.json"),
            r#"{"entries":[]}"#,
        )
        .unwrap();
        let app = Encyclopedia::new(fixture.0.clone());
        assert!(app.error.is_none());
        assert!(app.details_status.is_some());
        assert_eq!(app.entries[0].body, "Original entry");
    }
    #[test]
    fn object_reference_entries_without_pda_text_receive_stats() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Fish","category":[],"body":"Entry"}]}"#).unwrap();
        std::fs::write(fixture.0.join("encyclopedia-game-reference.json"), r#"{"schema_version":1,"entries":[{"id":"tech:Knife","title":"Knife","category":["Object Reference","Tools"],"body":"","image":null}]}"#).unwrap();
        std::fs::write(fixture.0.join("encyclopedia-statistics.json"), r#"{"schema_version":1,"entries":{"tech:Knife":{"sections":[{"title":"Tool","rows":[{"label":"Damage","value":"Synthetic value","source":"Test rule"}]}]}}}"#).unwrap();
        let mut app = Encyclopedia::new(fixture.0.clone());
        assert_eq!(app.entries.len(), 2);
        assert_eq!(
            app.details_status.as_deref(),
            Some("Not imported: Acquisition.")
        );
        assert_eq!(app.entries[1].details.sections[0].rows[0].label, "Damage");
        assert!(matches_query(&app.entries[1], "damage"));
        app.selected = Some(1);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(!output.shapes.is_empty());
    }
    #[test]
    fn split_details_parts_degrade_independently() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Fish","category":[],"body":"Entry"}]}"#).unwrap();
        // Statistics and object reference only: no acquisition part.
        std::fs::write(fixture.0.join("encyclopedia-statistics.json"), r#"{"schema_version":1,"entries":{"Fish":{"sections":[{"title":"Stats","rows":[{"label":"Health","value":"80","source":"Test"}],"notes":[]}],"techtypes":["Fish"]},"tech:Knife":{"sections":[{"title":"Tool","rows":[{"label":"Damage","value":"5","source":"Test"}]}]}}}"#).unwrap();
        std::fs::write(fixture.0.join("encyclopedia-game-reference.json"), r#"{"schema_version":1,"entries":[{"id":"tech:Knife","title":"Knife","category":["Object Reference","Tools"],"body":"","image":null}]}"#).unwrap();
        let app = Encyclopedia::new(fixture.0.clone());
        assert!(app.error.is_none());
        assert_eq!(app.entries.len(), 2);
        assert_eq!(app.entries[0].details.sections[0].rows[0].value, "80");
        assert!(app.entries[0].details.acquisition.is_empty());
        assert!(!app.acquisition_coverage.complete);
        assert_eq!(app.entries[1].details.sections[0].rows[0].label, "Damage");
        assert!(
            app.details_status
                .as_deref()
                .is_some_and(|status| status.contains("Acquisition")),
            "{:?}",
            app.details_status
        );
        // An invalid acquisition part degrades alone.
        std::fs::write(fixture.0.join("encyclopedia-acquisition.json"), "{not json").unwrap();
        let app = Encyclopedia::new(fixture.0.clone());
        assert!(app.error.is_none());
        assert_eq!(app.entries[0].details.sections[0].rows[0].value, "80");
        assert!(app.details_status.is_some());
    }
    #[test]
    fn obsolete_model_links_are_ignored_and_entry_stays_readable() {
        let fixture = Fixture::new();
        std::fs::write(fixture.0.join("encyclopedia.json"), r#"{"schema_version":1,"entries":[{"id":"Fish","title":"Fish","category":[],"body":"Original entry"}]}"#).unwrap();
        std::fs::write(
            fixture.0.join("encyclopedia-statistics.json"),
            r#"{"schema_version":1,"entries":{"Fish":{"model":"encyclopedia-models/fish.bin"}}}"#,
        )
        .unwrap();
        let mut app = Encyclopedia::new(fixture.0.clone());
        app.selected = Some(0);
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            app.ui(ctx);
        });
        assert!(app.error.is_none());
        assert!(!output.shapes.is_empty());
    }
}
