//! Map panels, picking and interactive rendering.
use super::*;
pub(crate) fn derive_map_layer(
    small_caves: bool,
    biome_step: MapLayer,
    cave_step: usize,
    small_cave_count: usize,
) -> MapLayer {
    if small_caves {
        if cave_step == small_cave_count {
            MapLayer::HeightSlice
        } else {
            MapLayer::SmallCaves
        }
    } else {
        MapLayer::from_index(biome_step.index().clamp(1, 5)).unwrap_or(MapLayer::Surface)
    }
}
/// Footer height below the 2D map: exactly the one shared bottom
/// bar row (Fit Map, centred counter, Export Map PNG) plus the
/// spacing above it. Detail-tile and terrain-texture status lines
/// overlay the map only while they have something to say, instead
/// of reserving two permanently blank lines under it.
type SaveCandidate = (u8, f32, Pick, String);

/// Floor-plan entry pick: base and Cyclops pieces are
/// individually inspectable; other structures select whole.
fn piece_pick(
    structure: &crate::save_map::Structure,
    structure_index: usize,
    entry_index: usize,
    entry: &crate::save_map::GeometryEntry,
) -> Pick {
    if (structure.is_base() || structure.kind == "Cyclops")
        && !matches!(
            entry.class,
            crate::save_map::EntryClass::Join | crate::save_map::EntryClass::Deck
        )
    {
        Pick::BasePiece {
            structure: structure_index,
            entry: entry_index,
        }
    } else {
        Pick::SaveStructure(structure_index)
    }
}

fn better_candidate(current: &mut Option<SaveCandidate>, candidate: SaveCandidate) {
    if current
        .as_ref()
        .is_none_or(|old| (candidate.0, candidate.1) < (old.0, old.1))
    {
        *current = Some(candidate);
    }
}

/// Label placement with collision avoidance. Candidates ring the
/// anchor at growing distances; the first rect inside the clip with
/// zero overlap against obstacles (icons, markers, already placed
/// labels) wins. Permanent labels hide when nothing fits, so two
/// permanent labels can never overlap; the hover caption may fall
/// back to the least-overlap candidate.
fn place_label(
    anchor: egui::Pos2,
    size: Vec2,
    clip: egui::Rect,
    obstacles: &[egui::Rect],
    allow_least_overlap: bool,
) -> Option<egui::Rect> {
    let overlap = |rect: egui::Rect| -> f32 {
        obstacles
            .iter()
            .map(|other| {
                let hit = rect.intersect(*other);
                if hit.is_positive() {
                    hit.width() * hit.height()
                } else {
                    0.0
                }
            })
            .sum()
    };
    let mut best: Option<(f32, egui::Rect)> = None;
    for gap in [12.0_f32, 24.0, 40.0, 60.0] {
        // (direction, rect min relative to anchor)
        let candidates = [
            Vec2::new(gap, -size.y / 2.0),
            Vec2::new(-gap - size.x, -size.y / 2.0),
            Vec2::new(-size.x / 2.0, -gap - size.y),
            Vec2::new(-size.x / 2.0, gap),
            Vec2::new(gap, -gap - size.y),
            Vec2::new(gap, gap),
            Vec2::new(-gap - size.x, -gap - size.y),
            Vec2::new(-gap - size.x, gap),
        ];
        for offset in candidates {
            let rect = egui::Rect::from_min_size(anchor + offset, size);
            if !clip.contains_rect(rect) {
                continue;
            }
            let hit = overlap(rect);
            if hit <= 0.0 {
                return Some(rect);
            }
            if best.is_none_or(|(old, _)| hit < old) {
                best = Some((hit, rect));
            }
        }
    }
    if allow_least_overlap {
        best.map(|(_, rect)| rect)
    } else {
        None
    }
}

fn map_bottom_reserve(ui: &egui::Ui) -> f32 {
    crate::ui_polish::map_bottom_bar_height(ui) + ui.spacing().item_spacing.y
}

impl Atlas {
    pub(crate) fn interface(&mut self, ctx: &egui::Context) {
        self.interface_shared(ctx, None);
    }
    /// Both map views own the same controls and inspection state.
    pub(crate) fn interface_shared(
        &mut self,
        ctx: &egui::Context,
        view: Option<(&mut map3d::Viewer, &eframe::Frame)>,
    ) -> bool {
        self.interface_maps(ctx, view, None)
    }
    pub(crate) fn interface_maps(
        &mut self,
        ctx: &egui::Context,
        view: Option<(&mut map3d::Viewer, &eframe::Frame)>,
        mut terrain_view: Option<(&mut map3d::Viewer, &eframe::Frame)>,
    ) -> bool {
        // Find in Save owns Cmd/Ctrl+F on the 2D Map screen,
        // replacing search-field focus there only; other screens
        // keep the focus binding. With no save loaded the key
        // does nothing on Map. Escape closes the popup before
        // any Map panel can consume it.
        let is_2d_map = view.is_none();
        if is_2d_map {
            self.find_in_save.close_on_escape(ctx);
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
                && self.save.is_some()
            {
                self.find_in_save.toggle();
            }
        }
        if !self.grids_available {
            self.layer = MapLayer::Surface;
            self.biome_step = MapLayer::Surface;
            self.small_caves = false;
            self.selected_biome = None;
            self.hover_biome = None;
            self.highlight = None;
            self.hover_highlight = None;
        }
        if !self.terrain_textures_available {
            self.terrain_colours = false;
        }
        if view.is_none() {
            self.ensure_save_map_imported();
            self.map_planner.keys(ctx, self.center);
        }
        if self.object_renders_enabled
            && self.aurora_visible
            && self.aurora_texture
            && self.layer.is_surface_or_land()
        {
            self.aurora_models.ensure(ctx, self.aurora_exploded);
        }
        if self.object_renders_enabled
            && (self.alien_bases
                || self.degasi_bases
                || self.render_wrecks
                || self.render_lifepods
                || self.render_props)
        {
            self.base_models.poll(ctx);
            let ids: Vec<_> = self
                .base_models
                .records()
                .iter()
                .filter(|r| r.visible(self) && r.textured(self))
                .map(|r| r.id.clone())
                .collect();
            self.base_models.ensure_images(ctx, &ids);
        }
        // Panel state copied out: the content closure borrows
        // the rest of the screen mutably.
        let mut left_panel = self.left_panel;
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("controls"),
            crate::ui_polish::PanelSide::Left,
            &mut left_panel,
            crate::ui_polish::LIST_SIDEBAR
                .responsive_range(crate::ui_polish::window_width(ctx), 0.42),
            "Show Display Panel",
            |ui| {
                // Go To is pinned below the scrolling sections: a
                // single non-collapsible, non-resizable row stuck to
                // the bottom of the left pane, separated by a
                // full-width line.
                // Clean, even spacing: SPACE_SM above and below
                // the separator bar, one control row at the current
                // text size, and SPACE_SM below it (plus the panel
                // frame's own margin) so the controls never sit
                // flush with the window edge. Reserve the separator
                // and vertical item spacing too: under-reserving
                // clipped the bottom margin out of the allocated
                // height.
                // At the panel minimum the label, two fields and
                // both buttons cannot share one row: the buttons
                // stack onto a second row (see below), so reserve
                // its height here. This row sits outside the
                // scrolling column, so any overflow would expand
                // the panel frame past its clipped rect and leave
                // an unpainted gap beside the map.
                let goto_reserved = crate::ui_polish::text_width(ui, "Go To")
                    + crate::ui_polish::button_width(ui, "Go")
                    + crate::ui_polish::button_width(ui, "Clear")
                    + crate::ui_polish::SPACE_SM * 4.0;
                let goto_stacked =
                    ui.available_width() - crate::ui_polish::SCROLLBAR_INSET < goto_reserved + 96.0;
                let goto_height = crate::ui_polish::row_height(ui)
                    * if goto_stacked { 2.0 } else { 1.0 }
                    + crate::ui_polish::SPACE_SM * 3.0
                    + ui.spacing().item_spacing.y * if goto_stacked { 5.0 } else { 4.0 }
                    + 1.0;
                let scroll_height = (ui.available_height() - goto_height).max(0.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), scroll_height), |ui| {
                crate::ui_polish::sidebar_scroll_pill(ui, "controls_scroll", false, |ui| {
                        // Selecting a marker on the map (2D or 3D)
                        // reveals it here: force the section open
                        // once and scroll the highlighted entry into
                        // view. Clicking Select in this list sets
                        // revealed_pin itself, so it does not scroll.
                        let selected_pin = match self.pick {
                            Some(Pick::Pin(i)) => Some(i),
                            _ => None,
                        };
                        let reveal_pin = selected_pin.filter(|i| self.revealed_pin != Some(*i));
                        if selected_pin.is_none() {
                            self.revealed_pin = None;
                        }
                        crate::ui_polish::resizable_section_state(
                            ui, "map-markers", "Markers", crate::ui_polish::SECTION_HEIGHT_SM, crate::ui_polish::SECTION_MIN_HEIGHT, false, reveal_pin.map(|_| true), |ui| {
                            crate::ui_polish::checkbox_top(ui, &mut self.show_markers, "Show Markers");
                            if ui.toggle_value(&mut self.placing_pin, "Place Marker").changed() && self.placing_pin { self.show_markers = true; }
                            let mut remove = None;
                            let mut pin_nav = None;
                            for (index, pin) in self.pins.iter_mut().enumerate() {
                                let selected = selected_pin == Some(index);
                                let frame = if selected {
                                    egui::Frame::new()
                                        .fill(ui.visuals().selection.bg_fill)
                                        .stroke(egui::Stroke::new(1.0_f32, crate::ui_polish::ACCENT()))
                                        .inner_margin(egui::Margin::same(4))
                                        .corner_radius(4.0)
                                } else {
                                    egui::Frame::new().inner_margin(egui::Margin::same(4))
                                };
                                // Whole row selects the marker; the
                                // sense sits behind the frame so the
                                // Show/Remove buttons keep their clicks.
                                // A wrapped long name makes the frame
                                // taller than the buttons; size the
                                // whole-row target to the wrapped
                                // name so its lower lines select too.
                                let name_width = (ui.available_width()
                                    - 10.0
                                    - crate::ui_polish::RIGHT_CHECKBOX_TARGET * 2.0
                                    - ui.spacing().item_spacing.x * 3.0
                                    - 8.0)
                                    .max(40.0);
                                // Constant height for a one-line name,
                                // growing only when the name wraps.
                                let inner_height = crate::ui_polish::list_label_height(
                                    ui,
                                    egui::RichText::new(&pin.name),
                                    name_width,
                                )
                                .max(crate::ui_polish::RIGHT_CHECKBOX_TARGET);
                                let row_height = inner_height + 8.0;
                                let row_rect = egui::Rect::from_min_size(
                                    ui.cursor().min,
                                    egui::vec2(ui.available_width().max(0.0), row_height),
                                );
                                let row_response = ui
                                    .interact(
                                        row_rect,
                                        ui.id().with(("marker-row", index)),
                                        egui::Sense::click(),
                                    )
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                                if row_response.clicked() {
                                    pin_nav = Some(index);
                                }
                                let response = frame.show(ui, |ui| {
                                    // Same full-width box as every
                                    // other selectable list row: the
                                    // selected highlight spans the
                                    // panel however short the name is.
                                    ui.set_min_width(ui.available_width().max(0.0));
                                    ui.push_id(index, |ui| {
                                        // Bounded centred row: the
                                        // right-aligned buttons must
                                        // not stretch the row to the
                                        // section height.
                                        crate::ui_polish::centered_row(
                                            ui,
                                            ui.available_width(),
                                            inner_height,
                                            |ui| {
                                            let (dot, _) = ui.allocate_exact_size(
                                                egui::vec2(10.0, 10.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                dot.center(),
                                                5.0,
                                                pin.color32(),
                                            );
                                            // Clicking the name selects the
                                            // marker (same Inspect panel as a
                                            // map click); no separate Select
                                            // button.
                                            if crate::ui_polish::list_label(
                                                ui,
                                                name_width,
                                                egui::RichText::new(&pin.name),
                                                &pin.name,
                                            )
                                            .clicked()
                                            {
                                                pin_nav = Some(index);
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    // Icons are drawn, not font
                                                    // glyphs: the multiplication
                                                    // and target symbols are not
                                                    // in egui's bundled font and
                                                    // rendered as missing-glyph
                                                    // boxes.
                                                    let size = egui::vec2(
                                                        crate::ui_polish::RIGHT_CHECKBOX_TARGET,
                                                        crate::ui_polish::RIGHT_CHECKBOX_TARGET,
                                                    );
                                                    let remove_button = ui
                                                        .add_sized(
                                                            size,
                                                            egui::Button::new(""),
                                                        )
                                                        .hover_text_once("Remove");
                                                    let rect = remove_button
                                                        .rect
                                                        .shrink(6.0);
                                                    let stroke = egui::Stroke::new(
                                                        1.5_f32,
                                                        crate::ui_polish::TEXT(),
                                                    );
                                                    let remove_stroke = egui::Stroke::new(
                                                        1.5_f32,
                                                        crate::ui_polish::RED(),
                                                    );
                                                    ui.painter().line_segment(
                                                        [rect.left_top(), rect.right_bottom()],
                                                        remove_stroke,
                                                    );
                                                    ui.painter().line_segment(
                                                        [rect.left_bottom(), rect.right_top()],
                                                        remove_stroke,
                                                    );
                                                    if remove_button.clicked() {
                                                        remove = Some(index);
                                                    }
                                                    let show_button = ui
                                                        .add_sized(
                                                            size,
                                                            egui::Button::new(""),
                                                        )
                                                        .hover_text_once("Show");
                                                    let centre = show_button.rect.center();
                                                    ui.painter().circle_stroke(
                                                        centre,
                                                        5.0,
                                                        stroke,
                                                    );
                                                    ui.painter().circle_filled(
                                                        centre,
                                                        1.5,
                                                        crate::ui_polish::TEXT(),
                                                    );
                                                    if show_button.clicked() {
                                                        self.show_markers = true;
                                                        self.center = pin.position;
                                                        self.zoom = 5.0;
                                                    }
                                                },
                                            );
                                            },
                                        );
                                    });
                                }).response;
                                if reveal_pin == Some(index) {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                    self.revealed_pin = Some(index);
                                }
                            }
                            if let Some(index) = pin_nav {
                                self.navigate_pick(Some(Pick::Pin(index)));
                                self.revealed_pin = Some(index);
                            }
                            if let Some(index) = remove {
                                self.remove_pin(index);
                            }
                            },
                        );
                        crate::ui_polish::resizable_section_state(
                            ui, "map-layer", "Map Settings", crate::ui_polish::SECTION_HEIGHT_LG, crate::ui_polish::SECTION_MIN_HEIGHT, true, None, |ui| {
                                let old_layer = self.layer;
                                let old_mode = self.small_caves;
                                let old_cave = self.cave_step;
                                let names = maps::small_cave_names_for(&self.meta);
                                // Height Slice is its own mode beside
                                // Small Caves, not a dropdown entry:
                                // cave_step == names.len() encodes it
                                // in saved view state.
                                let height_slice =
                                    self.small_caves && self.cave_step >= names.len();
                                if !self.grids_available {
                                    ui.weak("No Terrain Grid");
                                }
                                // Whole buttons stack onto the next
                                // row as the panel narrows; labels
                                // never wrap inside a button.
                                crate::ui_polish::button_group(ui, |ui| {
                                    if ui
                                        .add_enabled(
                                            self.grids_available,
                                            egui::Button::selectable(
                                                !self.small_caves,
                                                "Biomes",
                                            ),
                                        )
                                        .clicked()
                                    {
                                        self.small_caves = false;
                                    }
                                    if ui
                                        .add_enabled(
                                            self.grids_available,
                                            egui::Button::selectable(
                                                self.small_caves && !height_slice,
                                                "Small Caves",
                                            ),
                                        )
                                        .clicked()
                                    {
                                        self.small_caves = true;
                                        if self.cave_step >= names.len() {
                                            self.cave_step = 0;
                                        }
                                    }
                                    if ui
                                        .add_enabled(
                                            self.grids_available,
                                            egui::Button::selectable(
                                                height_slice,
                                                "Height Slice",
                                            ),
                                        )
                                        .clicked()
                                    {
                                        self.small_caves = true;
                                        self.cave_step = names.len();
                                    }
                                });
                                if self.small_caves {
                                    if !height_slice {
                                    crate::ui_polish::combo_box(
                                        ui,
                                        "small_caves_selector",
                                        names.get(self.cave_step).copied().unwrap_or(""),
                                        |ui| {
                                            for (index, name) in names.iter().enumerate() {
                                                ui.selectable_value(&mut self.cave_step, index, *name);
                                            }
                                        }).response.hover_text_once("Named cave outlines combine game meshes with authored cave/deep spawn tags. Boundaries outside directly tagged batches are sampled estimates.");
                                    }
                                    self.layer = derive_map_layer(true, self.biome_step, self.cave_step, names.len());
                                    if self.layer == MapLayer::SmallCaves
                                        && (old_layer != MapLayer::SmallCaves
                                            || old_mode != self.small_caves
                                            || old_cave != self.cave_step)
                                    {
                                        let view = self.cave_intervals.small_view(
                                            ctx,
                                            &self.meta,
                                            &self.batches,
                                            self.cave_step,
                                        );
                                        if self.maps.len() == 7 {
                                            self.maps.push(view);
                                        } else {
                                            self.maps[MapLayer::SmallCaves.index()] = view;
                                        }
                                    }
                                } else {
                                    // Surface includes land. The slider is
                                    // numeric; the step itself is a layer.
                                    let mut step = self.biome_step.index().clamp(1, 5);
                                    self.biome_step =
                                        derive_map_layer(false, self.biome_step, self.cave_step, 0);
                                    // Compact rail with the layer name
                                    // to its right, reserving room for
                                    // the longest biome layer name so
                                    // the rail does not resize between
                                    // layers.
                                    let layer_name = self.meta.layer_name(self.biome_step);
                                    let widest_layer_name = MapLayer::BIOME
                                        .iter()
                                        .map(|layer| {
                                            crate::ui_polish::text_width(
                                                ui,
                                                &self.meta.layer_name(*layer),
                                            )
                                        })
                                        .fold(0.0_f32, f32::max);
                                    crate::ui_polish::compact_slider_with_side_label(
                                        ui,
                                        egui::Slider::new(&mut step, 1..=5)
                                            .integer()
                                            .step_by(1.0)
                                            .show_value(false),
                                        &layer_name,
                                        widest_layer_name,
                                        "Map Layer",
                                    );
                                    self.biome_step = MapLayer::from_index(step)
                                        .unwrap_or(MapLayer::Surface);
                                    self.layer = derive_map_layer(
                                        false,
                                        self.biome_step,
                                        self.cave_step,
                                        0,
                                    );
                                }
                                let view_changed = old_layer != self.layer
                                    || old_mode != self.small_caves
                                    || old_cave != self.cave_step;
                                if self.layer == MapLayer::HeightSlice {
                                    let cave_y_sample = format!("{} m", MAP_DEPTH_MIN_Y as i32);
                                    let changed = crate::ui_polish::compact_slider(
                                        ui,
                                        egui::Slider::new(
                                            &mut self.cave_height,
                                            MAP_DEPTH_MIN_Y..=CAVE_HEIGHT_MAX_Y,
                                        )
                                        .step_by(5.0)
                                        .text("Cave Y")
                                        .suffix(" m"),
                                        "Cave Y",
                                        &cave_y_sample,
                                    )
                                    .changed();
                                    if changed || view_changed {
                                        self.maps[MapLayer::HeightSlice.index()] = self.cave_intervals.view(
                                            ctx,
                                            &self.meta,
                                            &self.batches,
                                            self.cave_height,
                                        );
                                        self.min_y = self.cave_height - 20.0;
                                        self.max_y = self.cave_height + 20.0;
                                        self.reset_map_selection();
                                    }
                                } else if view_changed {
                                    self.min_y = MAP_DEPTH_MIN_Y;
                                    self.max_y = MAP_DEPTH_MAX_Y;
                                }
                                if view_changed {
                                    self.reset_map_selection();
                                }
                                crate::ui_polish::collapsing_header(ui, "Options").show(ui, |ui| {
                                    crate::ui_polish::checkbox_top(ui, &mut self.show_find_in_save, "Show Find in Save");
                                    crate::ui_polish::checkbox_top(ui, &mut self.show_legends, "Show Legends");
                                    if ui
                                        .checkbox(
                                            &mut self.group_markers,
                                            "Group Dense Objects",
                                        )
                                        .changed()
                                    {
                                        self.marker_grid = 0.0;
                                    }
                                    crate::ui_polish::checkbox_top(ui, &mut self.show_compass, "Show Compass");
                                    crate::ui_polish::checkbox_top(ui, &mut self.show_scale_bar, "Show Scale Bar");
                                    if ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut self.only_current_layer, "Current Layer Only")).changed() { self.reset_map_selection(); }
                                    let mut biome_highlights = self.biome_highlights;
                                    if ui
                                        .add_enabled(
                                            self.grids_available,
                                            egui::Checkbox::new(
                                                &mut biome_highlights,
                                                "Biome Highlights",
                                            ),
                                        )
                                        .hover_text_once("Highlight the biome under the pointer and the selected biome. Turning this off keeps biome information and selection.")
                                        .changed()
                                    {
                                        self.set_biome_highlights(ctx, biome_highlights);
                                    }
                                });
                                crate::ui_polish::collapsing_header(ui, "Render").show(ui, |ui| {
                                    let mut biome_map = self.biome_map;
                                    let mut toggles_changed = ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut biome_map, "Biome Map")).changed();
                                    if toggles_changed {
                                        self.set_biome_map(biome_map);
                                    }
                                    toggles_changed |= ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut self.depth_view, "Depth Map")).changed();
                                    let mut colour_depth = self.colour_depth();
                                    if ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut colour_depth, "Colour Depth")).changed() {
                                        self.set_colour_depth(colour_depth);
                                        toggles_changed = true;
                                    }
                                    if self.mesh_depth_enabled {
                                        self.refresh_mesh_depth();
                                        if ui.add_enabled(self.grids_available && self.mesh_available, egui::Checkbox::new(&mut self.mesh_depth_use, "Mesh Depth"))
                                            .hover_text_once("Shade the surface Depth Map from the imported mesh sidecar instead of the height grid. Surface only.")
                                            .changed()
                                        {
                                            toggles_changed = true;
                                        }
                                        ui.weak(self.mesh_depth_note());
                                    }
                                    let available = self.terrain_textures_available;
                                    // Short badge in the same wrapped row;
                                    // a disabled-hover tooltip overlapped
                                    // the Terrain LOD row below.
                                    ui.horizontal_wrapped(|ui| {
                                        let terrain = ui.add_enabled(available, egui::Checkbox::new(&mut self.terrain_colours, "Terrain Textures"));
                                        toggles_changed |= terrain.changed();
                                        if available {
                                            terrain.hover_text_once("Show the game's ground textures in both maps.");
                                        } else {
                                            crate::ui_polish::badge_wrapped(ui, "No Terrain Textures", crate::ui_polish::GOLD());
                                        }
                                    });
                                    toggles_changed |= ui.add_enabled(self.mesh_available, egui::Checkbox::new(&mut self.terrain_lod, "Terrain LOD"))
                                        .hover_text_once("Distance-based level of detail. Turn off to load and render every tile at the selected import’s full detail in both maps. This can use substantially more memory and take longer to load.")
                                        .changed();
                                    if toggles_changed {
                                        crate::runtime_log::event("map.toggles", || {
                                            serde_json::json!({
                                                "root": self.map_data_root.display().to_string(),
                                                "layer": self.layer.index(),
                                                "depth_view": self.depth_view,
                                                "biome_map": self.biome_map,
                                                "colour_depth": self.colour_depth(),
                                                "terrain_colours": self.terrain_colours,
                                                "terrain_textures_available": available,
                                                "terrain_lod": self.terrain_lod,
                                            })
                                        });
                                    }
                                    if self.meta.capabilities().floating_island { ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut self.render_floating_island, "Render Floating Island")); }
                                });
                                crate::ui_polish::collapsing_header(ui, "Overlays").id_salt("map-overlays").show(ui, |ui| {
                                    ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut self.biome_borders, "Biome Borders"));
                                    ui.add_enabled(self.grids_available, egui::Checkbox::new(&mut self.crater_outline, self.meta.capabilities().world_edge_label));
                                    self.overlays.hazard_controls(ui, self.aurora_exploded);
                                    self.overlays.treader_controls(ui);
                                    if self.meta.capabilities().lifepod_start {
                                        ui.add_enabled(self.start_area_available, egui::Checkbox::new(&mut self.start_area, "Lifepod Possible Start Area"));
                                    }
                                    self.overlays.vehicle_controls(ui);
                                    if self.brine_pools_enabled {self.overlays.brine_controls(ui);}
                                    if self.alien_arches_enabled {self.overlays.arch_controls(ui);}
                                    if self.meta.capabilities().aurora {
                                    ui.add_enabled(self.aurora_shape_available, egui::Checkbox::new(&mut self.aurora_visible, "Aurora Shape"));
                                    if self.aurora_visible
                                        && self.aurora_shape_available
                                        && self.aurora_shape.triangulation_degraded(self.aurora_exploded)
                                    {
                                        crate::ui_polish::badge(ui, "Outline Incomplete", crate::ui_polish::GOLD());
                                    }
                                    if let Some(error) = self.aurora_models.error.clone() {
                                        ui.colored_label(crate::ui_polish::RED(), error);
                                        if ui.button("Retry Aurora Models").clicked() {
                                            self.aurora_models.retry();
                                        }
                                    }
                                    if self.aurora_visible
                                        && !self.aurora_shape.intact_polygons.is_empty()
                                    {
                                        crate::ui_polish::button_group(ui, |ui| {
                                            for (value, label) in [
                                                (false, "Before Explosion"),
                                                (true, "After Explosion"),
                                            ] {
                                                if ui
                                                    .selectable_label(
                                                        self.aurora_exploded == value,
                                                        label,
                                                    )
                                                    .clicked()
                                                {
                                                    self.aurora_exploded = value;
                                                }
                                            }
                                        });
                                    }
                                    }
                                });
                                crate::ui_polish::collapsing_header(ui, "Grids").show(ui, |ui| {
                                    crate::ui_polish::checkbox_top(ui, &mut self.grids.grid, "Grid")
                                        .hover_text_once("Adaptive 500 m, 100 m or 50 m lines as you zoom.");
                                    crate::ui_polish::checkbox_top(ui, &mut self.grids.batch, "Batch Grid")
                                        .hover_text_once("160 m source batches, counted from the world origin. Labels show batch X and Z indices when zoomed in.");
                                    crate::ui_polish::checkbox_top(ui, &mut self.grids.coordinate, "Coordinate Grid")
                                        .hover_text_once("Fixed 500 m lines aligned to world zero, labelled with world X and Z coordinates.");
                                    crate::ui_polish::checkbox_top(ui, &mut self.grids.chunk, "Scanner Terrain Grid")
                                        .hover_text_once("128 m scanner terrain chunks, counted from the imported world origin. Labels show chunk X and Z indices when zoomed in.");
                                    // Availability is decided upfront, as on
                                    // the web map: a grid this import cannot
                                    // draw is disabled with its note visible,
                                    // not left tickable to explain itself
                                    // only after it is switched on. Derived
                                    // grids use the cheap availability
                                    // checks, so opening this section does
                                    // not derive every cell.
                                    let import_tiles_available = self
                                        .import_tiles()
                                        .is_some_and(|tiles| !tiles.is_empty());
                                    if !import_tiles_available {
                                        self.grids.import_tile = false;
                                    }
                                    ui.add_enabled(
                                        import_tiles_available,
                                        egui::Checkbox::new(
                                            &mut self.grids.import_tile,
                                            "Import Tile Grid",
                                        ),
                                    )
                                    .hover_text_once("Footprints of the imported detail tiles from the tile index, labelled with tile keys when zoomed in.")
                                    .disabled_hover_text_once("No imported detail tiles in this import.");
                                    if !import_tiles_available {
                                        ui.weak("No Detail Tiles");
                                    }
                                    let cave_batches_available =
                                        !self.cave_batch_cells.is_empty();
                                    if !cave_batches_available {
                                        self.grids.cave_batch = false;
                                    }
                                    ui.add_enabled(
                                        cave_batches_available,
                                        egui::Checkbox::new(
                                            &mut self.grids.cave_batch,
                                            "Cave Batch Grid",
                                        ),
                                    )
                                    .hover_text_once("Only the batches classified as caves in the imported data, labelled with their cave biome or layer when zoomed in.")
                                    .disabled_hover_text_once("No Cave Batches in This Import");
                                    if !cave_batches_available {
                                        ui.weak("No Cave Batches in This Import");
                                    }
                                    let height_slice_available = self.grids_available
                                        && crate::grids::height_slice_available(
                                            &self.meta,
                                            &self.map_biomes,
                                            &self.maps[MapLayer::Surface.index()].heights,
                                        );
                                    if !height_slice_available {
                                        self.grids.height_slice = false;
                                    }
                                    ui.add_enabled(
                                        height_slice_available,
                                        egui::Checkbox::new(
                                            &mut self.grids.height_slice,
                                            "Height Slice Grid",
                                        ),
                                    )
                                    .hover_text_once("Atlas-derived 128 m cells coloured by the 100 m surface height band containing most non-void samples in each cell, labelled with that band when zoomed in.")
                                    .disabled_hover_text_once("No usable surface heights in this import.");
                                    if !height_slice_available {
                                        ui.weak("No Terrain Grid");
                                    }
                                    let scanner_circles = self.planning.scanner_coverage_circles(ctx);
                                    ui.add_enabled(
                                        scanner_circles.is_some(),
                                        egui::Checkbox::new(
                                            &mut self.grids.scanner_coverage,
                                            "Scanner Coverage Grid",
                                        ),
                                    )
                                    .hover_text_once("128 m cells outlined where placed scanners reach in map view. Fill is clipped to each scanner disc and overlaps darken. Labels show scanners reaching the cell and the percentage covered by at least one disc. Actual scanner coverage is spherical, so height still matters.")
                                    .disabled_hover_text_once("Import the Tools section in Import data to read scanner rules.");
                                    if self.grids.scanner_coverage
                                        && scanner_circles.as_ref().is_some_and(Vec::is_empty)
                                    {
                                        ui.weak("No Scanners Placed");
                                    }
                                    let spawn_density_available =
                                        crate::grids::spawn_density_available(
                                            &self.meta,
                                            &self.slots,
                                        );
                                    if !spawn_density_available {
                                        self.grids.spawn_density = false;
                                    }
                                    ui.add_enabled(
                                        spawn_density_available,
                                        egui::Checkbox::new(
                                            &mut self.grids.spawn_density,
                                            "Spawn Slot Density Grid",
                                        ),
                                    )
                                    .hover_text_once("Atlas-derived 128 m cells shaded and labelled by eligible imported spawn slot count per cell, regardless of current object filters.")
                                    .disabled_hover_text_once("No Eligible Spawn Slots in This Import");
                                    if !spawn_density_available {
                                        ui.weak("No Eligible Spawn Slots in This Import");
                                    }
                                    let world_edge_available = self.grids_available
                                        && crate::grids::world_edge_available(
                                            &self.meta,
                                            &self.map_biomes,
                                        );
                                    if !world_edge_available {
                                        self.grids.world_edge = false;
                                    }
                                    ui.add_enabled(
                                        world_edge_available,
                                        egui::Checkbox::new(
                                            &mut self.grids.world_edge,
                                            "World Edge/Void Grid",
                                        ),
                                    )
                                    .hover_text_once("Atlas-derived 128 m cells shaded by the fraction of samples with imported void or world-edge biome in each cell, labelled with that percentage when zoomed in.")
                                    .disabled_hover_text_once("No void or world-edge cells in this import.");
                                    if !world_edge_available {
                                        ui.weak("No Terrain Grid");
                                    }
                                });
                                if self.object_renders_enabled {
                                  crate::ui_polish::collapsing_header(ui, "Object Renders").show(ui, |ui| {
                                    crate::ui_polish::checkbox_top(ui, &mut self.alien_bases,"Precursor Bases");
                                    if self.alien_bases {crate::ui_polish::checkbox_top(ui, &mut self.alien_base_textures,"Precursor Base Textures");}
                                    crate::ui_polish::checkbox_top(ui, &mut self.degasi_bases,"Degasi Bases");
                                    if self.degasi_bases {crate::ui_polish::checkbox_top(ui, &mut self.degasi_base_textures,"Degasi Base Textures");}
                                    if (self.alien_bases||self.degasi_bases)&&!storage::data_dir().join("base-models/index.json").is_file(){ui.weak("Import Precursor and Degasi Base Models in Import Data.");}
                                    if let Some(error)=&self.base_models.error {ui.weak(error);}
                                    if self.meta.capabilities().aurora { crate::ui_polish::checkbox_top(ui, &mut self.aurora_texture,"Aurora Model Textures"); }
                                    crate::ui_polish::checkbox_top(ui, &mut self.render_wrecks, "Wrecks");
                                    crate::ui_polish::checkbox_top(ui, &mut self.render_lifepods, "Lifepods");
                                    crate::ui_polish::checkbox_top(ui, &mut self.render_props, "Props");
                                    crate::ui_polish::checkbox_top(ui, &mut self.object_textures, "Object Model Textures");
                                    if (self.render_wrecks || self.render_lifepods || self.render_props) && !storage::data_dir().join("object-models/index.json").is_file() {ui.weak("Import Wreck, Lifepod and Prop Models in Import Data.");}
                                });
                                }
                                if view.is_none(){
                                    self.planning.scanner_controls(ui,&self.meta);
                                    if self.show_temperature {
                                        self.planning.temperature_controls(ui,&self.meta);
                                    }
                                }
                            },
                        );
                        if self.show_object_filter_list {
                            self.filter_panel(ui);
                        }
                        crate::ui_polish::resizable_section_state(
                            ui, "map-objects", "Objects", crate::ui_polish::SECTION_HEIGHT_XL, crate::ui_polish::SECTION_MIN_HEIGHT, true, None, |ui| {
                                self.dirty |= ui
                                    .checkbox(&mut self.placed, "Show Placed Objects")
                                    .changed();
                                self.dirty |= ui
                                    .checkbox(&mut self.spawn, "Show Spawn Slots")
                                    .changed();
                                ui.add_enabled_ui(self.spawn, |ui| {
                                    let all_slots =
                                        crate::ui_polish::checkbox_top(ui, &mut self.all_slots, "All Spawn Slots");
                                    if !self.spawn {
                                        all_slots.clone().disabled_hover_text_once(
                                            "Enable Show Spawn Slots first.",
                                        );
                                    }
                                    self.dirty |= all_slots.changed();
                                });
                                if ui.button("Clear Selection").clicked() {
                                    self.selected.clear();
                                    self.selected_biome = None;
                                    self.highlight = None;
                                    self.navigate_pick(None);
                                    self.dirty = true;
                                }
                                crate::ui_polish::search_field(ui, &mut self.search, "Search objects…");
                                let query = crate::ui_polish::normalised_query(&self.search);
                                let mut expand_all = None;
                                crate::ui_polish::expand_collapse_all_enabled(ui, &mut expand_all, query.is_empty());
                                if expand_all.is_some() {
                                    self.object_categories_expand = expand_all;
                                }
                                let mut matching_types = 0usize;
                                {
                                        for category in Kind::ALL {
                                            let matching: Vec<_> = self
                                                .groups
                                                .iter()
                                                .enumerate()
                                                .filter(|(index, (kind, _, ids, _, _))| {
                                                    *kind == category
                                                        && ids.iter().any(|i| {
                                                            self.filters
                                                                .matches(&self.meta.types[*i])
                                                        })
                                                        && (query.is_empty()
                                                            || self.group_search[*index]
                                                                .contains(&query))
                                                })
                                                .map(|(_, group)| group)
                                                .collect();
                                            matching_types += matching.len();
                                            if matching.is_empty() {
                                                continue;
                                            }
                                            let ids = self
                                                .groups
                                                .iter()
                                                .filter(|(k, _, _, _, _)| *k == category)
                                                .flat_map(|(_, _, ids, _, _)| ids.iter().copied())
                                                .filter(|i| {
                                                    self.filters.matches(&self.meta.types[*i])
                                                })
                                                .collect();
                                            let rows = matching
                                                .into_iter()
                                                .map(|(_, name, ids, placed, slots)| {
                                                    self.filtered_row(name, ids, *placed, *slots)
                                                })
                                                .collect::<Vec<_>>();
                                            self.category_rows(
                                                ui, category, &rows, &ids, "objects", false,
                                            );
                                        }
                                }
                                self.object_categories_expand = None;
                                ui.weak(format!("{matching_types} matching object types"));
                            },
                        );
                        // No Save Data section at all where save files
                        // are not supported: a permanently disabled
                        // section telling the user to load a save in a
                        // tab that does not exist is a dead end.
                        if self.meta.capabilities().save_files {
                        crate::ui_polish::resizable_section_enabled(
                            ui, "map-save-data", "Save Data", crate::ui_polish::SECTION_HEIGHT_MD, crate::ui_polish::SECTION_MIN_HEIGHT, false, None,
                            self.save.is_some(),
                            Some("load a save first"),
                            |ui| {
                            let active = self.save.is_some();
                            ui.add_enabled_ui(active, |ui| {
                                crate::ui_polish::checkbox_top(ui, &mut self.save_player, "Player");
                                crate::ui_polish::checkbox_top(ui, &mut self.separate_layers, "Separate Layers")
                                    .hover_text_once(
                                        "Show player and vehicles only on the current layer.",
                                    );
                                ui.add_enabled_ui(self.save.is_some(), |ui| {
                                    let slots =
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_slots, "Saved Slots");
                                    if self.save.is_none() {
                                        slots.disabled_hover_text_once(
                                            "Load a save in Saves first.",
                                        );
                                    } else {
                                        slots.hover_text_once(
                                            "Show saved slot locations.",
                                        );
                                    }
                                });
                                crate::ui_polish::collapsing_header(ui, "Overlays")
                                    .id_salt("save-overlays")
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_object_icons, "Object Icons");
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_radiation,
                                            "Current Radiation Radius",
                                        );
                                    });
                                crate::ui_polish::collapsing_header(ui, "Bases")
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_floor_plans, "Floor Plans");
                                        ui.add_enabled_ui(self.save_floor_plans, |ui| {
                                            crate::ui_polish::checkbox_top(ui, &mut self.save_show_interior,
                                                "Show Interior",
                                            );
                                        });
                                        crate::ui_polish::checkbox_top(
                                            ui,
                                            &mut self.save_freestanding,
                                            "Freestanding Pieces",
                                        );
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_storage, "Storage");
                                        if self.save_floor_plans
                                            && self.save_map.builder_catalogue_missing
                                        {
                                            crate::ui_polish::badge_wrapped(
                                                ui,
                                                "Reimport Builder Catalogue",
                                                crate::ui_polish::GOLD(),
                                            );
                                        }
                                        if self.save_floor_plans
                                            && self.save_map.save_floorplans_missing
                                        {
                                            crate::ui_polish::badge_wrapped(
                                                ui,
                                                "Reimport Map Objects",
                                                crate::ui_polish::GOLD(),
                                            );
                                        }
                                    });
                                crate::ui_polish::collapsing_header(ui, "Vehicles")
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_lifepod, "Lifepod");
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_vehicles, "Vehicles");
                                    });
                                crate::ui_polish::collapsing_header(ui, "Signals")
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        crate::ui_polish::checkbox_top(ui, &mut self.save_pda_signals, "PDA Signals");
                                        ui.add_enabled_ui(self.save_pda_signals, |ui| {
                                            crate::ui_polish::checkbox_top(ui, &mut self.save_show_hidden_signals,
                                                "Show Hidden Signals",
                                            );
                                        });
                                        if self.save_pda_signals
                                            && self.save_map.ping_icons_missing
                                        {
                                            crate::ui_polish::badge_wrapped(
                                                ui,
                                                "Reimport PDA Signal Icons",
                                                crate::ui_polish::GOLD(),
                                            );
                                        }
                                    });
                                crate::ui_polish::collapsing_header(ui, "Loaded Slots").show(ui, |ui| {
                                    crate::ui_polish::search_field_secondary(ui, &mut self.loaded_search, "Search loaded objects…");
                                    let query = crate::ui_polish::normalised_query(&self.loaded_search);
                                    for (category, rows) in &self.loaded_groups {
                                        let rows: BTreeMap<_, _> = rows.iter()
                                            .filter(|(key, (name, _))| loaded_matches(&query, category, key, name))
                                            .map(|(key, value)| (key.clone(), value.clone())).collect();
                                        if rows.is_empty() { continue; }
                                        let color = Kind::ALL.iter().find(|kind|kind.label()==category).map(|kind|kind_color(*kind)).unwrap_or_else(||kind_color(Kind::Other));
                                        let mut header =
                                            crate::ui_polish::CollapsingCustomHeader::new(
                                                ui,
                                                ("loaded_category", category),
                                                false,
                                            );
                                        header.show_header(ui, |ui| {
                                                let mut all = rows.keys().all(|key| self.selected_loaded_types.contains(key));
                                                let (changed, clicked) = right_check(ui, category, &mut all, color, false, "Click name to expand or collapse; checkbox shows or hides all loaded types in this category");
                                                if changed { for key in rows.keys() { if all { self.selected_loaded_types.insert(key.clone()); } else { self.selected_loaded_types.remove(key); } } }
                                                clicked
                                        });
                                        header.body(ui, |ui| {
                                            for (key, (name,count)) in &rows {
                                                ui.push_id(key, |ui| {
                                                    let mut checked = self.selected_loaded_types.contains(key);
                                                    let (changed, clicked) = right_check(ui, &format!("{name} ({count})"), &mut checked, color, false, "Click name or checkbox to show or hide loaded objects of this type");
                                                    if changed || clicked {
                                                        if clicked && !changed { checked = !checked; }
                                                        if checked { self.selected_loaded_types.insert(key.clone()); } else { self.selected_loaded_types.remove(key); }
                                                    }
                                                });
                                            }
                                        });
                                    }
                                });

                            });
                            },
                        );
                        }
                });
                });
                // Match the pinned row to the scrolling column's
                // scrollbar inset above it, so Clear lines up with
                // the rows instead of sliding to the panel edge.
                let goto_width =
                    (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET).max(0.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(goto_width, ui.available_height()),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.add_space(crate::ui_polish::SPACE_SM);
                        ui.separator();
                        ui.add_space(crate::ui_polish::SPACE_SM);
                        ui.horizontal_wrapped(|ui| {
                            // Inside padding matches every other button
                            // in the app: no button_padding override, and
                            // the fields use the same inset. Every
                            // control shares the row height so the fields
                            // and buttons line up.
                            ui.spacing_mut().item_spacing.x = crate::ui_polish::SPACE_SM;
                            let row_height = crate::ui_polish::row_height(ui);
                            ui.label("Go To");
                            let reserved = ui
                                .painter()
                                .layout_no_wrap(
                                    "Go To".to_owned(),
                                    egui::TextStyle::Body.resolve(ui.style()),
                                    egui::Color32::WHITE,
                                )
                                .size()
                                .x
                                + crate::ui_polish::button_width(ui, "Go")
                                + crate::ui_polish::button_width(ui, "Clear")
                                + ui.spacing().item_spacing.x * 4.0;
                            // Never let the row exceed the panel: overflow here
                            // feeds back into the stored panel width and
                            // expands it to maximum, defeating resizing.
                            // When stacked, the fields share the row with
                            // the label only and the wrapped layout moves
                            // Go/Clear below them.
                            let label_width = reserved
                                - crate::ui_polish::button_width(ui, "Go")
                                - crate::ui_polish::button_width(ui, "Clear")
                                - ui.spacing().item_spacing.x * 2.0;
                            let field_width = if goto_stacked {
                                ((goto_width - label_width) / 2.0).clamp(40.0, 240.0)
                            } else {
                                ((goto_width - reserved) / 2.0).clamp(0.0, 240.0)
                            };
                            let mut submit = false;
                            // Map centre is X/Z (Y is elevation), as on
                            // the web map's goto-x/goto-z fields.
                            for (index, hint) in ["X", "Z"].into_iter().enumerate() {
                                let field = ui.add_sized(
                                    [field_width, row_height],
                                    egui::TextEdit::singleline(&mut self.goto_text[index])
                                        .hint_text(hint)
                                        .margin(egui::Margin::symmetric(
                                            ui.spacing().button_padding.x as i8,
                                            ui.spacing().button_padding.y as i8,
                                        )),
                                );
                                submit |= field.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            }
                            let parsed = [
                                self.goto_text[0].trim().parse::<f32>(),
                                self.goto_text[1].trim().parse::<f32>(),
                            ];
                            let valid = parsed.iter().all(|v| matches!(v, Ok(v) if v.is_finite()));
                            let go = ui
                                .add_enabled_ui(valid, |ui| {
                                    ui.add_sized(
                                        [crate::ui_polish::button_width(ui, "Go"), row_height],
                                        egui::Button::new("Go"),
                                    )
                                })
                                .inner;
                            if !valid {
                                go.clone()
                                    .disabled_hover_text_once("Enter both coordinates first.");
                            }
                            if (go.clicked() || (submit && valid))
                                && let [Ok(x), Ok(z)] = parsed
                            {
                                self.goto = [x, z];
                                self.goto_marker = Some(self.goto);
                                self.center = self.goto;
                                self.zoom = 5.0;
                            }
                            let clear = ui
                                .add_enabled_ui(self.goto_marker.is_some(), |ui| {
                                    ui.add_sized(
                                        [crate::ui_polish::button_width(ui, "Clear"), row_height],
                                        egui::Button::new("Clear"),
                                    )
                                })
                                .inner;
                            if self.goto_marker.is_none() {
                                clear.disabled_hover_text_once("No marker is set. Use Go first.");
                            } else if clear.clicked() {
                                self.goto_marker = None;
                            }
                        });
                        ui.add_space(crate::ui_polish::SPACE_SM);
                    },
                );
            },
        );
        self.left_panel = left_panel;
        let mut right_panel = self.right_panel;
        crate::ui_polish::hideable_side_panel(
            ctx,
            egui::Id::new("inspector"),
            crate::ui_polish::PanelSide::Right,
            &mut right_panel,
            crate::ui_polish::INSPECTOR_SIDEBAR
                .responsive_range(crate::ui_polish::window_width(ctx), 0.42),
            "Show Information Panel",
            |ui| {
                crate::ui_polish::sidebar_scroll(ui, "inspector_scroll", |ui| {
                    crate::ui_polish::resizable_section_state(
                        ui,
                        "map-object-data",
                        "Inspect",
                        crate::ui_polish::SECTION_HEIGHT_LG,
                        crate::ui_polish::SECTION_MIN_HEIGHT,
                        true,
                        None,
                        |ui| {
                            crate::ui_polish::card(ui, |ui| {
                                self.details(ui);
                                if self.pick.is_some() || self.inspect_entity.is_some() {
                                    ui.separator();
                                    self.tech_panel(ui);
                                }
                            });
                        },
                    );
                    crate::ui_polish::resizable_section_state(
                        ui,
                        "map-biome",
                        "Biome",
                        crate::ui_polish::SECTION_HEIGHT_MD,
                        crate::ui_polish::SECTION_MIN_HEIGHT,
                        true,
                        None,
                        |ui| crate::ui_polish::card(ui, |ui| self.biome_panel(ui)),
                    );
                    if self.show_counts {
                        ui.label(
                            egui::RichText::new(format!(
                                "{}, {}",
                                crate::format::plural(
                                    self.objects.len(),
                                    "placement",
                                    "placements"
                                ),
                                crate::format::plural(self.slots.len(), "slot", "slots")
                            ))
                            .small()
                            .weak(),
                        );
                    }
                });
            },
        );
        self.right_panel = right_panel;
        if self.dirty {
            self.refresh();
        }
        if let Some((viewer, frame)) = view {
            return viewer.ui(ctx, frame, Some(self));
        }
        let mut map_rect = None;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.scope(|ui| {
                let status_reserve = map_bottom_reserve(ui);
                let map_size = ui.available_size() - Vec2::new(0.0, status_reserve);
                let (response, painter) = ui.allocate_painter(
                    Vec2::new(map_size.x.max(0.0), map_size.y.max(0.0)),
                    egui::Sense::click_and_drag(),
                );
                let rect = response.rect;
                map_rect = Some(rect);
                let mid = rect.center();
                let base = rect.width().min(rect.height()) / self.meta.world_size;
                let mut scale = base * self.zoom;
                let planner_root = self.map_data_root.clone();
                let planner_screen = |x: f32, z: f32| {
                    let p = project([x, z], self.center, scale);
                    mid + Vec2::new(p[0], p[1])
                };
                let planner_consumed = self.map_planner.pointer(
                    ctx,
                    &response,
                    &planner_root,
                    mid,
                    self.center,
                    scale,
                    &planner_screen,
                );
                if response.dragged() && !planner_consumed {
                    let d = ctx.input(|i| i.pointer.delta());
                    self.center[0] -= d.x / scale;
                    self.center[1] += d.y / scale;
                }
                if response.hovered() {
                    let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
                    if scroll != 0.0
                        && let Some(pos) = response.hover_pos()
                    {
                        let before = unproject([(pos - mid).x, (pos - mid).y], self.center, scale);
                        self.zoom = (self.zoom * (scroll * 0.002).exp()).clamp(0.4, 150.0);
                        scale = base * self.zoom;
                        let after = unproject([(pos - mid).x, (pos - mid).y], self.center, scale);
                        self.center[0] += before[0] - after[0];
                        self.center[1] += before[1] - after[1];
                    }
                }
                self.rebuild_markers(scale);
                let map_center = self.center;
                let screen = |x: f32, z: f32| {
                    let p = project([x, z], map_center, scale);
                    mid + Vec2::new(p[0], p[1])
                };
                let hovered = response
                    .hover_pos()
                    .and_then(|pos| {
                        let p = unproject([(pos - mid).x, (pos - mid).y], self.center, scale);
                        self.biome_at(p)
                    })
                    .filter(|r| Some(*r) != self.selected_biome);
                if hovered != self.hover_biome {
                    self.hover_biome = hovered;
                    let existing = self.hover_highlight.take();
                    self.hover_highlight = if !self.biome_highlights {
                        None
                    } else {
                        self.highlight_texture(ctx, hovered, 22, existing)
                    };
                }
                painter.rect_filled(rect, 0.0, crate::ui_polish::TEXT_EDIT_FILL());
                let minx = self.meta.origin[0];
                let minz = self.meta.origin[2];
                let maxx = minx + self.meta.world_size;
                let maxz = minz + self.meta.world_size;
                self.update_floating_island_depth(ctx);
                // Mesh Depth GPU prototype first: when it paints,
                // the sidecar is not shaded in the background at
                // all. Loading or unavailable falls through to the
                // sidecar, then the height grid, unchanged.
                // Terrain Textures wins over both Mesh Depth paths
                // through mesh_depth_gpu_effective.
                let gpu_depth = if self.mesh_depth_gpu_effective() {
                    let outcome = terrain_view.as_mut().map(|(viewer, frame)| {
                        viewer.paint_top_down_mode(
                            ctx,
                            frame,
                            &painter,
                            rect,
                            self.center,
                            scale,
                            self,
                            map3d::TopDownMode::MeshDepth,
                        )
                    });
                    self.mesh_depth_gpu_status = match outcome {
                        Some(map3d::TopDownOutcome::Painted {
                            detail_tiles,
                            loading,
                        }) => super::MeshDepthGpuStatus::Active {
                            detail_tiles,
                            loading,
                        },
                        Some(map3d::TopDownOutcome::Loading) => super::MeshDepthGpuStatus::Loading,
                        _ => super::MeshDepthGpuStatus::Fallback,
                    };
                    matches!(outcome, Some(map3d::TopDownOutcome::Painted { .. }))
                } else {
                    self.mesh_depth_gpu_status = super::MeshDepthGpuStatus::Idle;
                    false
                };
                // With Depth Map on, the base is the depth
                // shading (height grid or Mesh Depth sidecar),
                // tinted by Biome Map when that is on and neutral
                // otherwise; without it, the flat biome raster.
                let mesh_image = if !gpu_depth
                    && self.depth_view_effective()
                    && !self.terrain_textures_effective()
                {
                    self.mesh_depth_texture(ctx, !self.biome_map_effective())
                } else {
                    None
                };
                let image = if let Some(mesh_image) = mesh_image {
                    Some(mesh_image)
                } else if self.depth_view_effective() {
                    Some(if self.biome_map_effective() {
                        self.maps[self.layer.index()].depth_texture(ctx, &self.meta)
                    } else {
                        self.maps[self.layer.index()].neutral_depth(ctx, &self.meta)
                    })
                } else {
                    self.biome_map_effective()
                        .then(|| self.maps[self.layer.index()].biome.id())
                };
                let textured = !gpu_depth
                    && self.terrain_textures_effective()
                    && terrain_view.as_mut().is_some_and(|(viewer, frame)| {
                        viewer.paint_top_down(ctx, frame, &painter, rect, self.center, scale, self)
                    });
                if let Some(image) = image.filter(|_| !textured && !gpu_depth) {
                    // Flat biome fill (Biome Map without Depth Map)
                    // fades with Biome Shading; depth textures bake
                    // the strength in and draw at full alpha.
                    let flat_biome = !self.depth_view_effective();
                    let tint = if flat_biome {
                        Color32::from_white_alpha(
                            (255.0 * crate::maps::biome_shading()).round() as u8
                        )
                    } else {
                        Color32::WHITE
                    };
                    painter.image(
                        image,
                        Rect::from_min_max(screen(minx, maxz), screen(maxx, minz)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        tint,
                    );
                }
                // Depth Colouring displayed as depth shading (not
                // covered by Terrain Textures): finite terrain
                // keeps ramp and shading even in void biomes, the
                // legend bar shows below, and only Trim Map Edge
                // cuts the edge.
                let colour_depth_active = crate::maps::depth_params().depth_colouring
                    && self.depth_view_effective()
                    && !textured;
                if self.grids_available
                    && self.trim_map_edge
                    && (textured || gpu_depth || image.is_some())
                {
                    let mask = self.trim_mask_texture(ctx);
                    painter.image(
                        mask,
                        Rect::from_min_max(screen(minx, maxz), screen(maxx, minz)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                if !self.grids_available && !textured {
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        if self.mesh_available {
                            "No Terrain Grid"
                        } else {
                            "No Terrain Selected"
                        },
                        egui::TextStyle::Body.resolve(ui.style()),
                        crate::ui_polish::MUTED(),
                    );
                }
                if self.grids_available && self.biome_borders {
                    let segments: &[[[f32; 2]; 2]] = self.biome_border_segments();
                    for segment in segments {
                        let point = |p: [f32; 2]| {
                            let world = maps::contour_world(&self.meta, p);
                            screen(world[0], world[1])
                        };
                        let a = point(segment[0]);
                        let b = point(segment[1]);
                        if rect.intersects(Rect::from_two_pos(a, b)) {
                            painter.line_segment(
                                [a, b],
                                Stroke::new(
                                    maps::biome_border_width(self.zoom),
                                    Color32::from_rgba_unmultiplied(
                                        248,
                                        197,
                                        95,
                                        maps::BIOME_BORDER_ALPHA,
                                    ),
                                ),
                            );
                        }
                    }
                }
                if self.grids_available && self.biome_highlights {
                    // Rebuild any missing raster highlight textures
                    // so hover and selected highlights show at once.
                    if self.hover_highlight.is_none()
                        && let Some(region) = self.hover_biome
                    {
                        self.hover_highlight = self.highlight_texture(ctx, Some(region), 22, None);
                    }
                    if self.highlight.is_none()
                        && let Some(region) = self.selected_biome
                    {
                        self.highlight = self.highlight_texture(ctx, Some(region), 55, None);
                    }
                    if let Some(texture) = &self.hover_highlight {
                        painter.image(
                            texture.id(),
                            Rect::from_min_max(screen(minx, maxz), screen(maxx, minz)),
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                    if let Some(texture) = &self.highlight {
                        painter.image(
                            texture.id(),
                            Rect::from_min_max(screen(minx, maxz), screen(maxx, minz)),
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    }
                }
                if self.start_area && self.layer == MapLayer::Surface {
                    painter.image(
                        self.start_texture.id(),
                        Rect::from_min_max(screen(minx, maxz), screen(maxx, minz)),
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                }
                self.planning.paint(
                    ctx,
                    &painter,
                    screen,
                    scale,
                    &self.meta,
                    &self.maps[self.layer.index()],
                    self.layer,
                    &self.objects,
                    &self.slots,
                );
                self.overlays.marker_scale = self.marker_scale;
                self.overlays.paint(&painter, screen, scale, self.layer);
                if self.aurora_visible && self.layer.is_surface_or_land() {
                    let textured = self.object_renders_enabled
                        && self.aurora_texture
                        && self
                            .aurora_models
                            .paint(&painter, self.aurora_exploded, screen);
                    if !textured && self.aurora_shape_available {
                        let mut mesh = egui::Mesh::default();
                        for triangle in self.aurora_shape.triangles(self.aurora_exploded) {
                            let base = mesh.vertices.len() as u32;
                            for p in triangle {
                                mesh.colored_vertex(
                                    screen(p[0], p[1]),
                                    Color32::from_rgba_unmultiplied(248, 197, 95, 77),
                                );
                            }
                            mesh.indices.extend([base, base + 1, base + 2]);
                        }
                        painter.add(egui::Shape::mesh(mesh));
                    }
                }
                let mut painted_bases = std::collections::BTreeSet::new();
                for record in self
                    .base_models
                    .records()
                    .iter()
                    .filter(|r| r.visible(self))
                {
                    if !painted_bases.insert(record.key()) {
                        continue;
                    }
                    if !(record.textured(self) && self.base_models.paint(record, &painter, screen))
                    {
                        record.paint_fill(&painter, screen);
                    }
                }
                self.paint_grids(ctx, &painter, rect, screen, scale);
                let mouse = response.hover_pos();
                let (floor_candidate, label_obstacles, labelled_ids) =
                    self.paint_save_floor_plans(&painter, rect, screen, scale, mouse);
                let planner_root = self.map_data_root.clone();
                // Terrain repaint over buried placed plans: the
                // base raster when there is one, else the flat
                // biome raster, so a buried plan is covered even
                // with Depth Map and Biome Map off. On the
                // textured/GPU terrain paths this still repaints
                // the depth/biome raster, not the textured
                // terrain. No grids, no occlusion.
                let terrain_occlusion =
                    self.grids_available
                        .then(|| super::planner::TerrainOcclusion {
                            texture: image
                                .unwrap_or_else(|| self.maps[self.layer.index()].biome.id()),
                            min: [minx, minz],
                            size: self.meta.world_size,
                            heights: &self.maps[self.layer.index()].heights,
                            grid: [self.meta.width, self.meta.height],
                            layer: self.layer.index(),
                        });
                self.map_planner.paint(
                    &painter,
                    &planner_root,
                    &screen,
                    terrain_occlusion.as_ref(),
                );
                let (site_nearest, site_count, site_objects) = self.overlays.paint_sites(
                    &painter,
                    screen,
                    mouse,
                    (self.layer, [self.min_y, self.max_y]),
                    &self.visited,
                    |p| !self.layer.is_major() || self.in_layer(p, self.layer, None),
                );
                let site_candidate =
                    site_nearest.map(|(d, i)| (5, d, Pick::Site(i), String::new()));
                let mut nearest: Option<(f32, Pick)> = None;
                let mut drawn = site_count;
                let mut saved_drawn = 0;
                let mut saved_cells = std::collections::HashSet::new();
                // Thin dense clouds by screen cell, retaining the nearest raw point for inspection.
                for (is_slot, indices) in [(false, &self.draw_objects), (true, &self.draw_slots)] {
                    for &i in indices {
                        if !is_slot && site_objects.contains(&i) {
                            continue;
                        }
                        let p = if is_slot {
                            self.slots[i].position
                        } else {
                            self.objects[i].position
                        };
                        let xy = screen(p[0], p[2]);
                        if !rect.contains(xy) {
                            continue;
                        }
                        if let Some(mouse) = mouse {
                            let d = mouse.distance_sq(xy);
                            if d < (10.0 * self.marker_scale).powi(2)
                                && nearest.is_none_or(|(old, _)| d < old)
                            {
                                nearest = Some((
                                    d,
                                    if is_slot {
                                        Pick::Slot(i)
                                    } else {
                                        Pick::Object(i)
                                    },
                                ));
                            }
                        }
                        let key = format!("{}:{i}", if is_slot { "slot" } else { "object" });
                        let c = if self.visited.contains(&key) {
                            MAP_VISITED
                        } else if is_slot {
                            let slot = self.slots[i];
                            let kinds: BTreeSet<_> = self
                                .meta
                                .candidates
                                .get(&slot.biome.to_string())
                                .into_iter()
                                .flatten()
                                .filter(|c| {
                                    eligible(c, &slot)
                                        && (self.selected.contains(&c.entity) || self.all_slots)
                                })
                                .map(|c| kind(&self.meta.types[c.entity]))
                                .collect();
                            if kinds.len() == 1 {
                                kind_color(*kinds.first().unwrap())
                            } else {
                                crate::ui_polish::GOLD()
                            }
                        } else {
                            kind_color(kind(&self.meta.types[self.objects[i].entity]))
                        };
                        if is_slot {
                            painter.rect_filled(
                                Rect::from_center_size(xy, Vec2::splat(2.4 * self.marker_scale)),
                                0.0,
                                c,
                            );
                        } else {
                            painter.circle_filled(xy, 1.8 * self.marker_scale, c);
                        }
                        drawn += 1;
                    }
                }
                if let Some(save) = &self.save {
                    let objects = save["map_objects"].as_array();
                    // Player, Vehicle and Lifepod markers are
                    // exempt from Object Icons: they follow their
                    // own toggles, so the regular indices always
                    // iterate and the gate below skips the rest.
                    for &i in self.save_regular_indices.iter().chain(
                        self.save_object_icons
                            .then_some(&self.selected_loaded_types)
                            .into_iter()
                            .flatten()
                            .filter_map(|key| self.loaded_indices.get(key))
                            .flatten(),
                    ) {
                        let Some(object) = objects.and_then(|objects| objects.get(i)) else {
                            continue;
                        };
                        let category = object["category"].as_str().unwrap_or("Other");
                        let semantic_kind = object["object_kind"].as_str().unwrap_or(category);
                        if !self.save_object_icons
                            && !matches!(semantic_kind, "Player" | "Vehicle" | "Lifepod")
                        {
                            continue;
                        }
                        if self.save_floor_plans
                            && self.save_map.represented_objects.contains(&i)
                            && (self.save_show_interior
                                || !self.save_map.represented_interior_objects.contains(&i))
                        {
                            continue;
                        }
                        if !self.saved_object_enabled(semantic_kind, Some(i))
                            || !self.saved_position_visible(
                                saved_position(object),
                                self.save_object_layers[i],
                                semantic_kind,
                            )
                        {
                            continue;
                        }
                        let a = &object["position"];
                        let xy = screen(
                            a[0].as_f64().unwrap_or_default() as f32,
                            a[2].as_f64().unwrap_or_default() as f32,
                        );
                        if !rect.expand(16.0).contains(xy) {
                            continue;
                        }
                        let pick_radius = if semantic_kind == "Player" {
                            21.0
                        } else {
                            12.0
                        };
                        if mouse.is_some_and(|m| m.distance_sq(xy) < pick_radius * pick_radius) {
                            let d = mouse.unwrap().distance_sq(xy);
                            if nearest.is_none_or(|(old, _)| d < old) {
                                nearest = Some((d, Pick::SaveObject(i)));
                            }
                        }
                        let mut color = kind_color(
                            self.save_marker_kinds
                                .get(i)
                                .copied()
                                .unwrap_or(Kind::Other),
                        );
                        // Inactive saved entities are not live
                        // in the world; dim them like hidden
                        // signals instead of plotting them equal.
                        if object["active"].as_bool() == Some(false) {
                            color = color.gamma_multiply(0.35);
                        }
                        // Thin dense saved clouds too, while hit-testing every raw marker above.
                        if self.group_markers
                            && !matches!(semantic_kind, "Player" | "Vehicle")
                            && !saved_cells.insert((
                                self.save_entity_indices[i],
                                (xy.x / 12.0).floor() as i32,
                                (xy.y / 12.0).floor() as i32,
                            ))
                        {
                            continue;
                        }
                        saved_drawn += 1;
                        if matches!(semantic_kind, "Player" | "Vehicle" | "Lifepod") {
                            // Ping-shaped locator is intentionally distinct from static object dots.
                            // Player marker is larger so it stays findable.
                            let k = if semantic_kind == "Player" { 1.75 } else { 1.0 };
                            let head = xy - Vec2::new(0.0, 8.0 * k);
                            painter.add(egui::Shape::convex_polygon(
                                vec![
                                    xy,
                                    head + Vec2::new(-5.0 * k, 0.0),
                                    head + Vec2::new(5.0 * k, 0.0),
                                ],
                                color,
                                Stroke::NONE,
                            ));
                            painter.circle_filled(head, 5.0 * k, color);
                            painter.circle_filled(head, 2.0 * k, Color32::BLACK);
                        } else {
                            painter.circle_filled(xy, 1.8 * self.marker_scale, color);
                        }
                    }
                    if self.save_slots {
                        for (i, slot) in save["slots"].as_array().into_iter().flatten().enumerate()
                        {
                            if !self.saved_position_visible(
                                saved_position(slot),
                                self.save_slot_layers[i],
                                "Slot",
                            ) {
                                continue;
                            }
                            let a = &slot["position"];
                            let xy = screen(
                                a[0].as_f64().unwrap_or_default() as f32,
                                a[2].as_f64().unwrap_or_default() as f32,
                            );
                            if !rect.expand(8.0).contains(xy) {
                                continue;
                            }
                            if mouse.is_some_and(|m| m.distance_sq(xy) < 100.0) {
                                let d = mouse.unwrap().distance_sq(xy);
                                if nearest.is_none_or(|(old, _)| d < old) {
                                    nearest = Some((d, Pick::SaveSlot(i)));
                                }
                            }
                            saved_drawn += 1;
                            painter.rect_filled(
                                Rect::from_center_size(xy, Vec2::splat(4.0 * self.marker_scale)),
                                0.0,
                                MAP_SLOT,
                            );
                        }
                    }
                    if self.save_radiation
                        && let Some(rad) = save.get("radiation")
                    {
                        let a = &rad["position"];
                        let center = screen(
                            a[0].as_f64().unwrap_or_default() as f32,
                            a[2].as_f64().unwrap_or_default() as f32,
                        );
                        let radius =
                            rad["current_radius"].as_f64().unwrap_or_default() as f32 * scale;
                        painter.circle_stroke(
                            center,
                            radius,
                            Stroke::new(1.2_f32, crate::ui_polish::GREEN()),
                        );
                    }
                }
                let (signal_candidate, signal_drawn) =
                    self.paint_save_signals(ctx, &painter, rect, screen, mouse);
                saved_drawn += signal_drawn;
                // Custom markers are drawn on top, so they win ties
                // against object/slot/save markers underneath.
                let mut pin_candidate = None;
                if self.show_markers
                    && let Some(mouse) = mouse
                {
                    for (i, pin) in self.pins.iter().enumerate() {
                        let tip = screen(pin.position[0], pin.position[1]);
                        let head = tip - Vec2::new(0.0, 10.0);
                        let d = mouse.distance_sq(tip).min(mouse.distance_sq(head));
                        if d < 144.0 {
                            better_candidate(
                                &mut pin_candidate,
                                (0, d, Pick::Pin(i), pin.name.clone()),
                            );
                        }
                    }
                }
                let hover_candidate = [
                    pin_candidate.clone(),
                    signal_candidate.clone(),
                    nearest.map(|(d, pick)| (2, d, pick, String::new())),
                    floor_candidate.clone(),
                    site_candidate.clone(),
                ]
                .into_iter()
                .flatten()
                .min_by(|a, b| {
                    (a.0, a.1)
                        .partial_cmp(&(b.0, b.1))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                // Suppress the hover caption when the hovered entity
                // already carries its permanent label on the map.
                let hover_labelled = match &hover_candidate {
                    // Custom markers always draw their name beside
                    // the pin, so a hover caption only duplicates it.
                    Some((_, _, Pick::Pin(_), _)) => true,
                    Some((_, _, Pick::SaveStructure(index), _))
                    | Some((
                        _,
                        _,
                        Pick::BasePiece {
                            structure: index, ..
                        },
                        _,
                    )) => self
                        .save_map
                        .structures
                        .get(*index)
                        .is_some_and(|structure| labelled_ids.contains(&structure.id)),
                    Some((_, _, Pick::SaveSignal(index), _)) => self
                        .save_map
                        .signals
                        .get(*index)
                        .and_then(|signal| signal.owner_id.as_ref())
                        .is_some_and(|owner| labelled_ids.contains(owner)),
                    _ => false,
                };
                if let (Some(mouse), Some((_, _, _, label))) = (mouse, &hover_candidate)
                    && !hover_labelled
                    && !label.is_empty()
                    && !response.dragged()
                    && !self.placing_pin
                    && !self.placing_site
                    && !self.planning.placing
                {
                    let font = egui::TextStyle::Small.resolve(ui.style());
                    let size = crate::ui_polish::map_caption_size(&painter, label, &font);
                    if let Some(label_rect) = place_label(mouse, size, rect, &label_obstacles, true)
                    {
                        crate::ui_polish::map_caption_at(&painter, label_rect, label, font);
                    }
                }
                if response.clicked() && !planner_consumed && self.placing_site {
                    if let Some(mouse) = mouse {
                        let xz = unproject([(mouse - mid).x, (mouse - mid).y], self.center, scale);
                        let y = map_index(&self.meta, xz[0], xz[1])
                            .and_then(|i| self.maps[self.layer.index()].heights.get(i))
                            .copied()
                            .filter(|v| v.is_finite())
                            .unwrap_or(0.);
                        self.picked_site = Some([xz[0], y, xz[1]]);
                        self.placing_site = false;
                    }
                } else if response.clicked() && !planner_consumed && self.planning.placing {
                    if let Some(mouse) = mouse {
                        let xz = unproject([(mouse - mid).x, (mouse - mid).y], self.center, scale);
                        let height = map_index(&self.meta, xz[0], xz[1])
                            .and_then(|i| self.maps[self.layer.index()].heights.get(i))
                            .copied()
                            .filter(|h| h.is_finite())
                            .unwrap_or(0.);
                        self.planning.add([xz[0], height, xz[1]]);
                    }
                } else if response.clicked() && !planner_consumed && self.placing_pin {
                    if let Some(mouse) = mouse {
                        let position =
                            unproject([(mouse - mid).x, (mouse - mid).y], self.center, scale);
                        self.pins.push(CustomPin {
                            name: format!("Marker {}", self.pins.len() + 1),
                            position,
                            height: None,
                            color: crate::map_screen::default_pin_color(),
                        });
                        self.navigate_pick(Some(Pick::Pin(self.pins.len() - 1)));
                        self.placing_pin = false;
                    }
                } else if response.clicked() && !planner_consumed {
                    let target =
                        hover_candidate.map(|(_, _, pick, _)| self.resolve_candidate(pick));
                    self.navigate_pick(target);
                    if let Some(mouse) = mouse {
                        let pos = unproject([(mouse - mid).x, (mouse - mid).y], self.center, scale);
                        let region = self.biome_at(pos);
                        self.select_biome(ctx, region);
                    }
                    ctx.request_repaint();
                }
                for (index, pin) in self.pins.iter().enumerate().filter(|_| self.show_markers) {
                    let selected = matches!(self.pick, Some(Pick::Pin(i)) if i == index);
                    let p = screen(pin.position[0], pin.position[1]);
                    let head = p - Vec2::new(0.0, 10.0);
                    painter.add(egui::Shape::convex_polygon(
                        vec![p, head + Vec2::new(-5.0, 1.0), head + Vec2::new(5.0, 1.0)],
                        pin.color32(),
                        Stroke::NONE,
                    ));
                    painter.circle_filled(head, if selected { 7.5 } else { 6.0 }, pin.color32());
                    painter.circle_filled(head, 2.3, crate::ui_polish::PANEL_FILL());
                    painter.text(
                        head + Vec2::new(9.0, 0.0),
                        egui::Align2::LEFT_CENTER,
                        &pin.name,
                        egui::TextStyle::Small.resolve(ui.style()),
                        pin.color32(),
                    );
                }
                if let Some(p) = self.goto_marker {
                    let p = screen(p[0], p[1]);
                    for x in [-1.0, 1.0] {
                        for y in [-1.0, 1.0] {
                            painter.line_segment(
                                [
                                    p + Vec2::new(x * 4.0, y * 4.0),
                                    p + Vec2::new(x * 10.0, y * 10.0),
                                ],
                                Stroke::new(2.0_f32, Color32::WHITE),
                            );
                        }
                    }
                }
                if self.crater_outline {
                    for segment in self.crater_segments() {
                        painter.line_segment(
                            [
                                {
                                    let p = maps::contour_world(&self.meta, segment[0]);
                                    screen(p[0], p[1])
                                },
                                {
                                    let p = maps::contour_world(&self.meta, segment[1]);
                                    screen(p[0], p[1])
                                },
                            ],
                            Stroke::new(
                                maps::crater_outline_width(self.zoom),
                                crate::ui_polish::GOLD(),
                            ),
                        );
                    }
                }
                if let Some(pick) = self
                    .pick
                    .filter(|pick| self.show_markers || !matches!(pick, Pick::Pin(_)))
                {
                    let p = match pick {
                        Pick::Pin(i) => match self.pins.get(i) {
                            Some(pin) => {
                                [pin.position[0], pin.height.unwrap_or(0.0), pin.position[1]]
                            }
                            None => [0.0; 3],
                        },
                        Pick::Object(i) => self.objects[i].position,
                        Pick::Slot(i) => self.slots[i].position,
                        Pick::Site(i) => self.overlays.sites[i].position_xyz,
                        Pick::SaveObject(i) => {
                            self.save.as_ref().unwrap()["map_objects"][i]["position"]
                                .as_array()
                                .unwrap()
                                .iter()
                                .map(|v| v.as_f64().unwrap_or_default() as f32)
                                .collect::<Vec<_>>()
                                .try_into()
                                .unwrap_or([0.0; 3])
                        }
                        Pick::SaveSlot(i) => self.save.as_ref().unwrap()["slots"][i]["position"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_f64().unwrap_or_default() as f32)
                            .collect::<Vec<_>>()
                            .try_into()
                            .unwrap_or([0.0; 3]),
                        Pick::SaveStructure(i) => self
                            .save_map
                            .structures
                            .get(i)
                            .map(|structure| structure.position)
                            .unwrap_or([0.0; 3]),
                        Pick::SaveSignal(i) => self
                            .save_map
                            .signals
                            .get(i)
                            .map(|signal| signal.position)
                            .unwrap_or([0.0; 3]),
                        Pick::BasePiece { structure, entry } => self
                            .save_map
                            .structures
                            .get(structure)
                            .and_then(|structure| structure.entries.get(entry))
                            .map(|entry| entry.position)
                            .unwrap_or([0.0; 3]),
                    };
                    let point = screen(p[0], p[2]);
                    let radius = 6. + 2. * self.marker_scale;
                    painter.circle_stroke(
                        point,
                        radius,
                        Stroke::new(4_f32, Color32::from_rgba_unmultiplied(0, 12, 20, 220)),
                    );
                    painter.circle_stroke(
                        point,
                        radius,
                        Stroke::new(2_f32, crate::ui_polish::ACCENT()),
                    );
                    for dir in [Vec2::X, Vec2::Y] {
                        let points = [point - dir * 4., point + dir * 4.];
                        painter.line_segment(points, Stroke::new(3_f32, Color32::BLACK));
                        painter.line_segment(points, Stroke::new(1_f32, Color32::WHITE));
                    }
                }
                // Compass labels on each side: +Z is north (up) and
                // +X is east (right) in the map projection.
                if self.show_compass {
                    for (pos, anchor, label) in [
                        (
                            rect.center_top() + Vec2::new(0., 10.),
                            egui::Align2::CENTER_TOP,
                            "N",
                        ),
                        (
                            rect.right_center() + Vec2::new(-10., 0.),
                            egui::Align2::RIGHT_CENTER,
                            "E",
                        ),
                        (
                            rect.center_bottom() + Vec2::new(0., -10.),
                            egui::Align2::CENTER_BOTTOM,
                            "S",
                        ),
                        (
                            rect.left_center() + Vec2::new(10., 0.),
                            egui::Align2::LEFT_CENTER,
                            "W",
                        ),
                    ] {
                        crate::ui_polish::map_caption(
                            &painter,
                            pos,
                            anchor,
                            label,
                            egui::TextStyle::Small.resolve(ui.style()),
                        );
                    }
                }
                if colour_depth_active {
                    crate::maps::paint_depth_legend(
                        &painter,
                        rect,
                        crate::maps::depth_params(),
                        egui::TextStyle::Small.resolve(ui.style()),
                    );
                }
                let bar = 100.0 * scale;
                if self.show_scale_bar && bar < rect.width() * 0.8 {
                    let a = rect.left_bottom() + Vec2::new(16.0, -25.0);
                    painter.line_segment(
                        [a, a + Vec2::new(bar, 0.0)],
                        Stroke::new(2.0_f32, Color32::WHITE),
                    );
                    crate::ui_polish::map_caption(
                        &painter,
                        a + Vec2::new(0., -5.),
                        egui::Align2::LEFT_BOTTOM,
                        "100 m",
                        egui::TextStyle::Small.resolve(ui.style()),
                    );
                }
                if self.map_render_debug != debug::MapRenderDebug::Off
                    && let Some((viewer, _)) = terrain_view.as_mut()
                {
                    let snapshot = viewer.map_debug_snapshot(textured, Some(!self.terrain_lod));
                    debug::paint_map_render(
                        &snapshot,
                        &painter,
                        rect,
                        self.map_render_debug,
                        |p| Some(screen(p[0], p[2])),
                    );
                }
                let coords =
                    mouse.map(|m| unproject([(m - mid).x, (m - mid).y], self.center, scale));
                // Mouse location and terrain height overlay the map's
                // top-left corner, each line on the caption background
                // so it stays readable over pale terrain.
                if let Some(p) = coords {
                    let font = egui::TextStyle::Small.resolve(ui.style());
                    let line = font.size + 9.;
                    crate::ui_polish::map_caption(
                        &painter,
                        rect.left_top() + Vec2::new(14., 14.),
                        egui::Align2::LEFT_TOP,
                        &format!("X {:.0}, Z {:.0}", p[0], p[1]),
                        font.clone(),
                    );
                    let mut caption_line = 1.0;
                    if let Some(h) = self
                        .grids_available
                        .then(|| map_index(&self.meta, p[0], p[1]))
                        .flatten()
                        .map(|i| self.maps[self.layer.index()].heights[i])
                        .filter(|h| h.is_finite())
                    {
                        // The game floors depth; rounding read
                        // 10.6 m deep as 11M against its 10M.
                        let label = if h >= 0.0 {
                            format!("Elevation - {:.0}M", h.floor())
                        } else {
                            format!("Depth - {:.0}M", (-h).floor())
                        };
                        crate::ui_polish::map_caption(
                            &painter,
                            rect.left_top() + Vec2::new(14., 14. + line * caption_line),
                            egui::Align2::LEFT_TOP,
                            &label,
                            font.clone(),
                        );
                        caption_line += 1.0;
                    }
                    // Current hovered biome beneath the coordinate
                    // and depth labels, using the imported name.
                    // Computed directly so it still shows when the
                    // hovered biome is the selected one (hover_biome
                    // is filtered for highlight purposes).
                    if let Some(region) = self.biome_at(p)
                        && let Some(name) = self.maps[self.layer.index()].names.get(region)
                    {
                        crate::ui_polish::map_caption(
                            &painter,
                            rect.left_top() + Vec2::new(14., 14. + line * caption_line),
                            egui::Align2::LEFT_TOP,
                            &crate::identifiers::preferred_label(
                                name,
                                Some(name),
                                Some(region as u64),
                            ),
                            font,
                        );
                    }
                }
                self.status = format!(
                    "{} Objects – {} Spawn Slots – {} Shown{}",
                    crate::format::grouped(self.visible_objects.len()),
                    crate::format::grouped(self.visible_slots.len()),
                    crate::format::grouped(drawn),
                    if saved_drawn > 0 {
                        format!(" – {} Save Markers", crate::format::grouped(saved_drawn))
                    } else {
                        String::new()
                    }
                );
                // Conditional detail/terrain status overlays the map
                // just above the footer, so the footer itself stays
                // one row high in every toggle state.
                let mut status_lines = Vec::new();
                let map_debug = self.map_render_debug != debug::MapRenderDebug::Off;
                if self.mesh_available
                    && (!self.terrain_lod || self.terrain_textures_effective())
                    && let Some((viewer, _)) = terrain_view.as_ref()
                    && !viewer.visible_detail_status(map_debug).is_empty()
                {
                    status_lines.push(viewer.visible_detail_status(map_debug).to_owned());
                }
                if self.terrain_textures_effective()
                    && let Some((viewer, _)) = terrain_view.as_ref()
                    && let Some(status) = viewer.terrain_texture_status(map_debug)
                {
                    status_lines.push(status);
                }
                let mut caption_bottom = rect.bottom() - 10.0;
                for line in status_lines.iter().rev() {
                    let painted = crate::ui_polish::map_caption_wrapped(
                        &painter,
                        egui::pos2(rect.center().x, caption_bottom),
                        egui::Align2::CENTER_BOTTOM,
                        line,
                        egui::TextStyle::Small.resolve(ui.style()),
                        (rect.width() - 24.0).clamp(40.0, 720.0),
                    );
                    caption_bottom = painted.top() - 6.0;
                }
                let counter = if self.show_counts {
                    self.status.clone()
                } else {
                    String::new()
                };
                let counter_hover = if status_lines.is_empty() {
                    counter.clone()
                } else if counter.is_empty() {
                    status_lines.join("\n")
                } else {
                    format!("{counter}\n{}", status_lines.join("\n"))
                };
                let (fit_clicked, test_area_clicked, export_clicked) =
                    crate::ui_polish::map_bottom_bar(
                        ui,
                        &counter,
                        &counter_hover,
                        terrain_view.is_some(),
                        self.test_area.show_button,
                    );
                if test_area_clicked {
                    // Centre and zoom only: layer, overlays and
                    // every other map setting stay as they are.
                    self.center = [self.test_area.centre_x, self.test_area.centre_z];
                    self.zoom = self.test_area.zoom_for_world(self.meta.world_size);
                }
                if fit_clicked {
                    self.center = [0.0, 0.0];
                    self.zoom = 1.0;
                    if let Some((viewer, _)) = terrain_view.as_mut() {
                        viewer.reset();
                    }
                }
                if export_clicked && let Some((viewer, _)) = terrain_view.as_mut() {
                    viewer.request_export(self);
                }
            });
        });
        if let Some(rect) = map_rect {
            if self.show_legends {
                self.legend_ui(ctx, rect);
            } else {
                self.legend_panel = None;
            }
            if is_2d_map {
                let save_loaded = self.save.is_some() && self.show_find_in_save;
                let mut find = std::mem::take(&mut self.find_in_save);
                find.button_ui(ctx, rect, save_loaded);
                find.ui(self, ctx);
                self.find_in_save = find;
            }
        }
        false
    }

    fn marker_colours_content(&self, ui: &mut egui::Ui) {
        // Only categories actually enabled: a kind with a selected
        // type, plus overlays that are on and have data. An empty
        // legend says so instead of listing every colour.
        let mut any = false;
        for k in Kind::ALL {
            let enabled = self.groups.iter().any(|(kind, _, ids, _, _)| {
                *kind == k && ids.iter().any(|id| self.selected.contains(id))
            });
            if enabled {
                any = true;
                ui.colored_label(kind_color(k), k.label());
            }
        }
        if self.meta.capabilities().lifepod_start && self.start_area_available && self.start_area {
            any = true;
            ui.colored_label(map_category::LIFEPOD, "Lifepod Possible Start Area");
        }
        let (arches, acidic, non_acidic) = self.overlays.legend_entries();
        if arches && self.alien_arches_enabled {
            any = true;
            ui.colored_label(crate::overlays::ARCH_COLOR, "Precursor Arches and Links");
        }
        if acidic && self.brine_pools_enabled {
            any = true;
            ui.colored_label(crate::overlays::BRINE_COLOR, "Acidic Brine");
        }
        if non_acidic && self.brine_pools_enabled {
            any = true;
            ui.colored_label(crate::overlays::BLUE_BRINE_COLOR, "Non-Acidic Brine");
        }
        if !any {
            ui.weak("No marker categories enabled.");
        }
        ui.label(
            egui::RichText::new(
                "Dots = Placed Objects, Small Squares = Spawn Slots, Grey = Visited",
            )
            .small()
            .weak(),
        );
    }

    fn biome_legend_content(&self, ui: &mut egui::Ui) {
        if !self.grids_available {
            ui.weak("No Terrain Grid");
        }
        for (i, name) in self
            .grids_available
            .then(|| &self.maps[self.layer.index()].names)
            .into_iter()
            .flatten()
            .enumerate()
        {
            ui.colored_label(
                color(i),
                crate::identifiers::preferred_label(name, Some(name), Some(i as u64)),
            );
        }
    }

    /// Floating Biome Legend / Marker Colours buttons at the
    /// bottom-right of the map viewport: one connected pill in the
    /// game switcher's style, smaller, holding two round icon
    /// buttons. Clicking one opens its existing legend content in
    /// a floating panel above the pill; clicking it again (or
    /// Escape) closes the panel. The supplied icons are white on
    /// transparent, so only their alpha is kept and the theme
    /// colour tints them at draw time.
    fn legend_ui(&mut self, ctx: &egui::Context, rect: egui::Rect) {
        const BUTTON: f32 = 32.0;
        const PADDING: f32 = 5.0;
        const GAP: f32 = PADDING;
        const MARGIN: f32 = 12.0;
        const OUTER_RADIUS: f32 = (BUTTON + PADDING * 2.0) / 2.0;
        const INNER_RADIUS: f32 = OUTER_RADIUS - PADDING;
        if self.legend_icons.is_none() {
            let load = |name: &str, bytes: &[u8]| {
                let decoded = image::load_from_memory(bytes)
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
                ctx.load_texture(
                    name,
                    egui::ColorImage::from_rgba_unmultiplied(
                        [width.max(1) as usize, height.max(1) as usize],
                        &pixels,
                    ),
                    egui::TextureOptions::LINEAR,
                )
            };
            self.legend_icons = Some([
                load(
                    "biome-legend-icon",
                    include_bytes!("../../assets/biome-legend.png"),
                ),
                load(
                    "marker-colours-icon",
                    include_bytes!("../../assets/marker-colours.png"),
                ),
            ]);
        }
        if self.legend_panel.is_some()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.legend_panel = None;
        }
        let size = Vec2::new(
            PADDING * 2.0 + BUTTON * 3.0 + GAP * 2.0,
            PADDING * 2.0 + BUTTON,
        );
        let outer_min = (rect.max - Vec2::splat(MARGIN) - size).max(rect.min);
        let outer = egui::Rect::from_min_size(outer_min, size);
        let panels = [
            LegendPanel::BiomeLegend,
            LegendPanel::MarkerColours,
            LegendPanel::Planner,
        ];
        let icons = self.legend_icons.as_ref().unwrap();
        let mut clicked = None;
        egui::Area::new(egui::Id::new("map-legend-buttons"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(outer_min)
            .default_size(size)
            .fade_in(false)
            .interactable(true)
            .show(ctx, |ui| {
                ui.allocate_exact_size(size, egui::Sense::hover());
                let painter = ui.painter();
                painter.rect_filled(
                    outer.translate(Vec2::new(0.0, 3.0)),
                    OUTER_RADIUS,
                    Color32::from_black_alpha(90),
                );
                painter.rect_filled(outer, OUTER_RADIUS, crate::ui_polish::WINDOW_FILL());
                painter.rect_stroke(
                    outer,
                    OUTER_RADIUS,
                    Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()),
                    egui::StrokeKind::Inside,
                );
                for (index, panel) in panels.into_iter().enumerate() {
                    let button = egui::Rect::from_min_size(
                        outer_min + Vec2::new(PADDING + index as f32 * (BUTTON + GAP), PADDING),
                        Vec2::splat(BUTTON),
                    );
                    let response = ui.interact(
                        button,
                        egui::Id::new(("map-legend-button", panel.title())),
                        egui::Sense::click(),
                    );
                    if response.clicked() {
                        clicked = Some(panel);
                    }
                    let open = self.legend_panel == Some(panel);
                    let hovered = response.hovered();
                    if hovered {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    painter.rect_filled(
                        button,
                        INNER_RADIUS,
                        if open {
                            crate::ui_polish::SELECTED_FILL()
                        } else if hovered {
                            crate::ui_polish::WIDGET_HOVER_FILL()
                        } else {
                            crate::ui_polish::WIDGET_FILL()
                        },
                    );
                    let icon_rect = button.shrink(6.0);
                    if panel == LegendPanel::Planner {
                        // Drawn floor-plan squares; no supplied icon.
                        let colour = if open {
                            crate::ui_polish::ACCENT()
                        } else {
                            crate::ui_polish::TEXT()
                        };
                        for rect in [
                            egui::Rect::from_min_size(
                                icon_rect.min,
                                Vec2::new(icon_rect.width() * 0.62, icon_rect.height() * 0.62),
                            ),
                            egui::Rect::from_min_size(
                                icon_rect.min
                                    + Vec2::new(
                                        icon_rect.width() * 0.45,
                                        icon_rect.height() * 0.45,
                                    ),
                                Vec2::new(icon_rect.width() * 0.55, icon_rect.height() * 0.55),
                            ),
                        ] {
                            painter.rect_stroke(
                                rect,
                                2.0,
                                Stroke::new(1.6_f32, colour),
                                egui::StrokeKind::Inside,
                            );
                        }
                    } else {
                        painter.image(
                            icons[index].id(),
                            icon_rect,
                            egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            if open {
                                crate::ui_polish::ACCENT()
                            } else {
                                crate::ui_polish::TEXT()
                            },
                        );
                    }
                    if open {
                        painter.rect_stroke(
                            button.expand(2.0),
                            INNER_RADIUS + 2.0,
                            Stroke::new(1.5_f32, crate::ui_polish::ACCENT()),
                            egui::StrokeKind::Middle,
                        );
                    }
                    response.hover_text_once(panel.title().to_owned());
                }
            });
        if let Some(panel) = clicked {
            self.legend_panel = if self.legend_panel == Some(panel) {
                None
            } else {
                Some(panel)
            };
        }
        let Some(panel) = self.legend_panel else {
            return;
        };
        // Fixed legend size for both panels: never auto-resize
        // to content and stay stuck at that size.
        let width = 260.0_f32.min((rect.width() - MARGIN * 2.0).max(120.0));
        let max_height = (rect.height() - size.y - MARGIN * 3.0).max(80.0);
        let height = (rect.height() / 3.0).clamp(80.0, max_height);
        let pos = egui::pos2(
            (rect.right() - MARGIN - width).max(rect.left() + MARGIN),
            (outer.top() - GAP - height).max(rect.top() + MARGIN),
        );
        // Anchored directly above the pill, recomputed from the
        // viewport rect every frame; immovable so drags and
        // window resizes can never detach it mid-map.
        egui::Area::new(egui::Id::new("map-legend-panel"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(pos)
            .default_size(Vec2::new(width, height))
            .fade_in(false)
            .interactable(true)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(crate::ui_polish::WINDOW_FILL())
                    .stroke(Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()))
                    .corner_radius(crate::ui_polish::WINDOW_RADIUS)
                    .inner_margin(crate::ui_polish::CARD_MARGIN)
                    .shadow(egui::Shadow {
                        offset: [0, 3],
                        blur: 12,
                        spread: 0,
                        color: Color32::from_black_alpha(90),
                    })
                    .show(ui, |ui| {
                        ui.set_width(width - crate::ui_polish::CARD_MARGIN * 2.0);
                        ui.set_height(height - crate::ui_polish::CARD_MARGIN * 2.0);
                        ui.strong(panel.title());
                        crate::ui_polish::vertical_scroll_area()
                            .max_height((height - 40.0).max(40.0))
                            .auto_shrink([false, false])
                            .show(ui, |ui| match panel {
                                LegendPanel::BiomeLegend => self.biome_legend_content(ui),
                                LegendPanel::MarkerColours => self.marker_colours_content(ui),
                                LegendPanel::Planner => {
                                    let root = self.map_data_root.clone();
                                    let centre = self.center;
                                    self.map_planner.panel(ui, &root, centre);
                                }
                            });
                    });
            });
    }

    fn paint_save_floor_plans(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        screen: impl Fn(f32, f32) -> egui::Pos2,
        scale: f32,
        mouse: Option<egui::Pos2>,
    ) -> (
        Option<SaveCandidate>,
        Vec<egui::Rect>,
        std::collections::HashSet<String>,
    ) {
        // Obstacles for label placement: signal icon rects and
        // structure marker rects, then every placed label rect.
        let mut label_obstacles: Vec<egui::Rect> = Vec::new();
        // Entities already carrying a permanent label, by structure
        // id, so hover captions and duplicate entries do not label
        // the same vehicle/base/lifepod again.
        let mut labelled_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        if self.save_pda_signals {
            for signal in &self.save_map.signals {
                if !signal.visible && !self.save_show_hidden_signals {
                    continue;
                }
                let point = screen(signal.position[0], signal.position[2]);
                if rect.expand(30.0).contains(point) {
                    label_obstacles.push(egui::Rect::from_center_size(
                        point,
                        Vec2::splat(36.0 * self.marker_scale),
                    ));
                }
            }
        }
        if !self.save_floor_plans || self.save.is_none() {
            return (None, label_obstacles, std::collections::HashSet::new());
        }
        for structure in &self.save_map.structures {
            if !self.structure_enabled(structure) {
                continue;
            }
            let point = screen(structure.position[0], structure.position[2]);
            if rect.expand(18.0).contains(point) {
                label_obstacles.push(egui::Rect::from_center_size(
                    point,
                    Vec2::splat(16.0 * self.marker_scale),
                ));
            }
        }
        let mut candidate = None;
        let id_index: std::collections::HashMap<&str, usize> = self
            .save_map
            .structures
            .iter()
            .enumerate()
            .map(|(index, structure)| (structure.id.as_str(), index))
            .collect();
        let owner_depth = |mut index: usize| {
            let mut depth = 0usize;
            let mut seen = std::collections::HashSet::new();
            while seen.insert(index) {
                let Some(owner) = self.save_map.structures[index].owner_id.as_deref().or(self
                    .save_map
                    .structures[index]
                    .parent_id
                    .as_deref())
                else {
                    break;
                };
                let Some(next) = id_index.get(owner).copied() else {
                    break;
                };
                if next == index {
                    break;
                }
                depth += 1;
                index = next;
            }
            depth
        };
        let mut order: Vec<usize> = (0..self.save_map.structures.len()).collect();
        order.sort_by(|a, b| {
            owner_depth(*a).cmp(&owner_depth(*b)).then_with(|| {
                let area = |index: usize| {
                    let bounds = self.save_map.structures[index].bounds_xz;
                    (bounds[2] - bounds[0]).abs() * (bounds[3] - bounds[1]).abs()
                };
                area(*b).total_cmp(&area(*a))
            })
        });

        for index in order {
            let structure = &self.save_map.structures[index];
            // Category toggles hide the whole structure: floor
            // plan, marker, name tag and hover candidate.
            if !self.structure_enabled(structure) {
                continue;
            }
            // Signs get no circle marker at all.
            if structure.tech == "Sign" {
                continue;
            }
            // Storage-derived structures follow Storage.
            if structure.storage && !self.save_storage {
                continue;
            }
            let min = screen(structure.bounds_xz[0], structure.bounds_xz[3]);
            let max = screen(structure.bounds_xz[2], structure.bounds_xz[1]);
            let bounds = egui::Rect::from_min_max(
                egui::pos2(min.x.min(max.x), min.y.min(max.y)),
                egui::pos2(min.x.max(max.x), min.y.max(max.y)),
            )
            .expand(18.0);
            if !rect.intersects(bounds) {
                continue;
            }
            let selected = self.pick == Some(Pick::SaveStructure(index))
                || matches!(
                    self.pick,
                    Some(Pick::BasePiece { structure, .. }) if structure == index
                );
            let structure_alpha = self.save_dim_alpha(
                structure.position,
                structure.y_range,
                structure.layer,
                false,
                selected,
            );
            let lod = crate::save_map::lod_for_span(
                structure.span_points(scale),
                self.save_show_interior,
            );
            if lod == crate::save_map::Lod::Marker || structure.entries.is_empty() {
                let point = screen(structure.position[0], structure.position[2]);
                if rect.expand(18.0).contains(point) {
                    let colour = crate::ui_polish::ACCENT();
                    let colour = Color32::from_rgba_unmultiplied(
                        colour.r(),
                        colour.g(),
                        colour.b(),
                        (structure_alpha * 255.0).round() as u8,
                    );
                    painter.circle_filled(point, 4.5 * self.marker_scale, colour);
                    painter.circle_stroke(
                        point,
                        7.0 * self.marker_scale,
                        Stroke::new(1.4_f32, colour),
                    );
                    // One label per entity: prefer the owner's PDA
                    // signal name (the custom name, e.g. a renamed
                    // Cyclops) over the generic structure label.
                    let label = if self.save_pda_signals {
                        self.save_map
                            .signals
                            .iter()
                            .find(|signal| {
                                signal.owner_id.as_deref() == Some(structure.id.as_str())
                                    && (signal.visible || self.save_show_hidden_signals)
                            })
                            .map(|signal| signal.label.clone())
                            .unwrap_or_else(|| structure.label.clone())
                    } else {
                        structure.label.clone()
                    };
                    let font = egui::FontId::proportional(11.0);
                    let size = crate::ui_polish::map_caption_size(painter, &label, &font);
                    if !labelled_ids.contains(&structure.id)
                        && let Some(label_rect) =
                            place_label(point, size, rect, &label_obstacles, selected)
                    {
                        crate::ui_polish::map_caption_at(painter, label_rect, &label, font);
                        label_obstacles.push(label_rect);
                        labelled_ids.insert(structure.id.clone());
                    }
                    if let Some(mouse) = mouse {
                        let distance = mouse.distance_sq(point);
                        if distance < 144.0 {
                            better_candidate(
                                &mut candidate,
                                (
                                    4,
                                    distance,
                                    Pick::SaveStructure(index),
                                    structure.label.clone(),
                                ),
                            );
                        }
                    }
                }
                continue;
            }

            let depth_centre = (self.min_y + self.max_y) * 0.5;
            let deck_ranges: Vec<[f32; 2]> = structure
                .entries
                .iter()
                .filter(|entry| entry.class == crate::save_map::EntryClass::Deck)
                .map(|entry| entry.y_range)
                .collect();
            let nearest_deck = deck_ranges
                .iter()
                .min_by(|a, b| {
                    let distance = |range: &[f32; 2]| {
                        if depth_centre < range[0] {
                            range[0] - depth_centre
                        } else if depth_centre > range[1] {
                            depth_centre - range[1]
                        } else {
                            0.0
                        }
                    };
                    distance(a).total_cmp(&distance(b))
                })
                .copied();
            let levels: Vec<i32> = structure
                .entries
                .iter()
                .filter_map(|entry| entry.level)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect();
            let nearest_level = levels.iter().copied().min_by(|a, b| {
                ((*a as f32 * 3.5) - depth_centre)
                    .abs()
                    .total_cmp(&((*b as f32 * 3.5) - depth_centre).abs())
            });

            let mut entry_order: Vec<usize> = (0..structure.entries.len()).collect();
            entry_order.sort_by(|a, b| {
                let entry_a = &structure.entries[*a];
                let entry_b = &structure.entries[*b];
                (entry_a.y_range[0] + entry_a.y_range[1])
                    .total_cmp(&(entry_b.y_range[0] + entry_b.y_range[1]))
                    .then_with(|| entry_a.class.cmp(&entry_b.class))
            });
            for entry_index in entry_order {
                let entry = &structure.entries[entry_index];
                // Signs have no floor-plan shape and get no
                // fallback circle marker.
                if entry.tech == "Sign" {
                    continue;
                }
                // Storage fallback circles (filtration machine,
                // alien containment, lockers) follow Storage;
                // a real floor-plan shape still draws.
                if entry.storage && entry.polygons.is_empty() && !self.save_storage {
                    continue;
                }
                if entry.class.interior() && lod != crate::save_map::Lod::Interior {
                    continue;
                }
                let mut alpha = self.save_dim_alpha(
                    entry.position,
                    entry.y_range,
                    structure.layer,
                    false,
                    selected,
                );
                if entry.class == crate::save_map::EntryClass::Deck
                    && deck_ranges.len() > 1
                    && nearest_deck.is_some_and(|range| range != entry.y_range)
                {
                    alpha *= 0.45;
                }
                if levels.len() > 1 && entry.level.is_some() && entry.level != nearest_level {
                    alpha *= 0.55;
                }
                let base = match entry.class {
                    crate::save_map::EntryClass::Interior => crate::ui_polish::PINK(),
                    crate::save_map::EntryClass::Exterior => crate::ui_polish::GOLD(),
                    crate::save_map::EntryClass::Structural
                    | crate::save_map::EntryClass::Join
                    | crate::save_map::EntryClass::Deck => crate::ui_polish::ACCENT(),
                };
                let fill_alpha = if entry.class.interior() {
                    alpha * 0.72
                } else {
                    alpha * 0.42
                };
                let fill = Color32::from_rgba_unmultiplied(
                    base.r(),
                    base.g(),
                    base.b(),
                    (fill_alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                );
                let stroke = Color32::from_rgba_unmultiplied(
                    base.r(),
                    base.g(),
                    base.b(),
                    (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                );
                if entry.polygons.is_empty() {
                    let point = screen(entry.position[0], entry.position[2]);
                    if rect.expand(12.0).contains(point) {
                        if let Some(mouse) = mouse {
                            let distance = mouse.distance_sq(point);
                            if distance < 100.0 {
                                better_candidate(
                                    &mut candidate,
                                    (
                                        4,
                                        distance,
                                        piece_pick(structure, index, entry_index, entry),
                                        entry.name.clone(),
                                    ),
                                );
                            }
                        }
                    }
                    continue;
                }
                let mut mesh = egui::Mesh::default();
                for triangle in &entry.triangles {
                    let base_index = mesh.vertices.len() as u32;
                    for point in triangle {
                        mesh.colored_vertex(screen(point[0], point[1]), fill);
                    }
                    mesh.indices
                        .extend([base_index, base_index + 1, base_index + 2]);
                }
                if !mesh.indices.is_empty() {
                    painter.add(egui::Shape::mesh(mesh));
                }
                if lod != crate::save_map::Lod::Simplified {
                    // Explicit unfeathered outline quads: egui's
                    // feathered line_segment shoots anti-aliasing
                    // vertices far from sharp projected-geometry
                    // corners (Cyclops fins and hull slivers),
                    // drawing long spikes across the map.
                    let mut outline = egui::Mesh::default();
                    for polygon in &entry.polygons {
                        for ring in std::iter::once(&polygon.exterior).chain(polygon.holes.iter()) {
                            for (a, b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                                let a = screen(a[0], a[2]);
                                let b = screen(b[0], b[2]);
                                let delta = b - a;
                                let length = delta.length();
                                if length <= f32::EPSILON {
                                    continue;
                                }
                                let normal = Vec2::new(-delta.y, delta.x) / length * 0.6;
                                let base_index = outline.vertices.len() as u32;
                                for point in [a + normal, a - normal, b - normal, b + normal] {
                                    outline.colored_vertex(point, stroke);
                                }
                                outline.indices.extend([
                                    base_index,
                                    base_index + 1,
                                    base_index + 2,
                                    base_index,
                                    base_index + 2,
                                    base_index + 3,
                                ]);
                            }
                        }
                    }
                    if !outline.indices.is_empty() {
                        painter.add(egui::Shape::mesh(outline));
                    }
                }
                if let Some(mouse) = mouse
                    && rect.contains(mouse)
                {
                    let world = [
                        structure.position[0]
                            + (mouse.x - screen(structure.position[0], structure.position[2]).x)
                                / scale,
                        structure.position[2]
                            - (mouse.y - screen(structure.position[0], structure.position[2]).y)
                                / scale,
                    ];
                    if entry
                        .polygons
                        .iter()
                        .any(|polygon| crate::save_map::point_in_polygon(world, polygon))
                    {
                        // Smallest containing polygon wins, so a
                        // locker inside a room picks the locker,
                        // not whichever centre is nearer.
                        better_candidate(
                            &mut candidate,
                            (
                                3,
                                entry.area(),
                                piece_pick(structure, index, entry_index, entry),
                                entry.name.clone(),
                            ),
                        );
                    }
                }
            }
        }
        (candidate, label_obstacles, labelled_ids)
    }

    fn paint_save_signals(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        screen: impl Fn(f32, f32) -> egui::Pos2,
        mouse: Option<egui::Pos2>,
    ) -> (Option<SaveCandidate>, usize) {
        if !self.save_pda_signals || self.save.is_none() {
            return (None, 0);
        }
        let root = crate::storage::data_dir();
        let revision = self.save_map.icon_revision;
        let mut candidate = None;
        let mut drawn = 0usize;
        for index in 0..self.save_map.signals.len() {
            let signal = self.save_map.signals[index].clone();
            if !signal.visible && !self.save_show_hidden_signals {
                continue;
            }
            let point = screen(signal.position[0], signal.position[2]);
            if !rect.expand(30.0).contains(point) {
                continue;
            }
            let selected = self.pick == Some(Pick::SaveSignal(index));
            let alpha = self.save_dim_alpha(
                signal.position,
                [signal.position[1], signal.position[1]],
                signal.layer,
                !signal.visible,
                selected,
            );
            let colour = crate::save_map::pda_colour(signal.color_index, alpha);
            let icon = self.save_map.ping_icon(&signal.ping_type).cloned();
            let texture = icon.as_ref().and_then(|icon| {
                let file = if icon.file.contains('/') {
                    icon.file.clone()
                } else {
                    format!("ping-icons/{}", icon.file)
                };
                self.save_icons.get(ctx, &root, &file, revision)
            });
            let max_size = 36.0 * self.marker_scale;
            let size = icon.as_ref().map_or(Vec2::splat(max_size), |icon| {
                if icon.width == 0 || icon.height == 0 {
                    Vec2::splat(max_size)
                } else {
                    let scale = max_size / icon.width.max(icon.height) as f32;
                    Vec2::new(icon.width as f32 * scale, icon.height as f32 * scale)
                }
            });
            if let Some(texture) = texture {
                painter.image(
                    texture.id(),
                    egui::Rect::from_center_size(point, size),
                    egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    colour,
                );
            } else {
                painter.circle_stroke(point, max_size * 0.34, Stroke::new(1.6_f32, colour));
                painter.circle_filled(point, 2.2 * self.marker_scale, colour);
            }
            drawn += 1;
            if let Some(mouse) = mouse {
                let distance = mouse.distance_sq(point);
                if distance < (21.0 * self.marker_scale).powi(2) {
                    better_candidate(
                        &mut candidate,
                        (1, distance, Pick::SaveSignal(index), signal.label.clone()),
                    );
                }
            }
        }
        (candidate, drawn)
    }

    /// Paint the enabled Grids section overlays. Lines are one
    /// screen point wide at every zoom, matching the web map, and
    /// labels only appear once cells are wide enough on screen to
    /// hold them without crowding.
    fn paint_grids(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: egui::Rect,
        screen: impl Fn(f32, f32) -> egui::Pos2,
        scale: f32,
    ) {
        use crate::grids::{
            BATCH_GRID_SIZE, CHUNK_GRID_SIZE, COORDINATE_GRID_SIZE, batch_cell_rect, grid_index,
            grid_lines,
        };
        let grids = self.grids;
        if !grids.grid
            && !grids.batch
            && !grids.coordinate
            && !grids.chunk
            && !grids.import_tile
            && !grids.cave_batch
            && !grids.height_slice
            && !grids.scanner_coverage
            && !grids.spawn_density
            && !grids.world_edge
        {
            return;
        }
        let minx = self.meta.origin[0];
        let minz = self.meta.origin[2];
        let maxx = minx + self.meta.world_size;
        let maxz = minz + self.meta.world_size;
        let font = egui::FontId::proportional(10.0);
        // Derived optional grids first, so lattice lines and labels
        // from the other grids stay readable above their fills.
        let derived =
            |cells: &[crate::grids::DerivedGridCell],
             colour: &dyn Fn(&crate::grids::DerivedGridCell) -> Color32,
             label: &dyn Fn(&crate::grids::DerivedGridCell) -> String| {
                for cell in cells {
                    let a = screen(cell.bounds[0], cell.bounds[3]);
                    let b = screen(cell.bounds[2], cell.bounds[1]);
                    let cell_rect = egui::Rect::from_two_pos(a, b);
                    if !rect.intersects(cell_rect) {
                        continue;
                    }
                    let fill = colour(cell);
                    painter.rect_filled(cell_rect, 0.0, fill);
                    painter.rect_stroke(
                        cell_rect,
                        0.0,
                        Stroke::new(1.0_f32, fill.gamma_multiply(2.0)),
                        egui::StrokeKind::Inside,
                    );
                    if cell_rect.width() >= 56.0 && cell_rect.height() >= 18.0 {
                        painter.text(
                            cell_rect.min + Vec2::new(3.0, 3.0),
                            egui::Align2::LEFT_TOP,
                            label(cell),
                            font.clone(),
                            Color32::from_white_alpha(220),
                        );
                    }
                }
            };
        if grids.height_slice
            && let Some(cells) = self.height_slice_cells().map(<[_]>::to_vec)
        {
            derived(
                &cells,
                &|cell| {
                    let (r, g, b) = if cell.value <= -600.0 {
                        (120, 90, 220)
                    } else if cell.value <= -500.0 {
                        (70, 120, 230)
                    } else if cell.value <= -400.0 {
                        (50, 180, 210)
                    } else if cell.value <= -300.0 {
                        (60, 200, 150)
                    } else if cell.value <= -200.0 {
                        (130, 210, 90)
                    } else if cell.value <= -100.0 {
                        (230, 210, 80)
                    } else if cell.value < 0.0 {
                        (240, 150, 70)
                    } else {
                        (245, 240, 220)
                    };
                    Color32::from_rgba_unmultiplied(r, g, b, (45.0 + cell.share * 55.0) as u8)
                },
                &|cell| {
                    format!(
                        "{:.0} to {:.0}",
                        cell.value,
                        cell.value + crate::grids::HEIGHT_SLICE_BAND
                    )
                },
            );
        }
        if grids.scanner_coverage
            && let Some(circles) = self.planning.scanner_coverage_circles(ctx)
        {
            let cells = self.scanner_coverage_cells(&circles).to_vec();
            // Fill the actual horizontal discs, clipped to the
            // world, so partial cells are only shaded where
            // coverage reaches. Each disc uses the same alpha, so
            // overlaps darken. Cell outlines and labels sit above.
            let world_rect =
                egui::Rect::from_two_pos(screen(minx, maxz), screen(maxx, minz)).intersect(rect);
            let disc_painter = painter.with_clip_rect(world_rect);
            for (position, range) in &circles {
                if !position.iter().all(|value| value.is_finite())
                    || !range.is_finite()
                    || *range <= 0.0
                {
                    continue;
                }
                let centre = screen(position[0], position[1]);
                let radius = range * scale;
                if centre.x + radius < rect.min.x
                    || centre.x - radius > rect.max.x
                    || centre.y + radius < rect.min.y
                    || centre.y - radius > rect.max.y
                {
                    continue;
                }
                disc_painter.circle_filled(
                    centre,
                    radius,
                    Color32::from_rgba_unmultiplied(65, 211, 223, 64),
                );
            }
            for cell in &cells {
                let a = screen(cell.bounds[0], cell.bounds[3]);
                let b = screen(cell.bounds[2], cell.bounds[1]);
                let cell_rect = egui::Rect::from_two_pos(a, b);
                if !rect.intersects(cell_rect) {
                    continue;
                }
                painter.rect_stroke(
                    cell_rect,
                    0.0,
                    Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(65, 211, 223, 191)),
                    egui::StrokeKind::Inside,
                );
                if cell_rect.width() >= 56.0 && cell_rect.height() >= 18.0 {
                    let label = crate::grids::scanner_coverage_label(cell);
                    let galley =
                        painter.layout_no_wrap(label, font.clone(), Color32::from_white_alpha(235));
                    let label_rect = egui::Rect::from_min_size(
                        cell_rect.min + Vec2::new(1.0, 1.0),
                        galley.size() + Vec2::new(6.0, 4.0),
                    );
                    painter.rect_filled(
                        label_rect,
                        0.0,
                        Color32::from_rgba_unmultiplied(6, 21, 33, 184),
                    );
                    painter.galley(
                        label_rect.min + Vec2::new(3.0, 2.0),
                        galley,
                        Color32::from_white_alpha(235),
                    );
                }
            }
        }
        if grids.spawn_density {
            let cells = self.spawn_density_cells().to_vec();
            derived(
                &cells,
                &|cell| {
                    Color32::from_rgba_unmultiplied(
                        248,
                        197,
                        95,
                        (30.0 + 25.0 * (cell.value + 1.0).ln()).min(150.0) as u8,
                    )
                },
                &|cell| format!("{:.0}", cell.value),
            );
        }
        if grids.world_edge
            && let Some(cells) = self.world_edge_cells().map(<[_]>::to_vec)
        {
            derived(
                &cells,
                &|cell| {
                    Color32::from_rgba_unmultiplied(235, 80, 80, (35.0 + cell.value * 110.0) as u8)
                },
                &|cell| format!("{:.0}%", cell.value * 100.0),
            );
        }
        // One lattice of vertical and horizontal lines, optionally
        // labelled along the top and left edges of the map rect.
        let lattice = |size: f32,
                       phase_x: f32,
                       phase_z: f32,
                       colour: Color32,
                       label: &dyn Fn(bool, f32) -> Option<String>| {
            for x in grid_lines(minx, maxx, size, phase_x) {
                let a = screen(x, minz);
                let b = screen(x, maxz);
                if a.x >= rect.min.x - 1.0 && a.x <= rect.max.x + 1.0 {
                    painter.line_segment([a, b], Stroke::new(1.0_f32, colour));
                    if let Some(text) = label(true, x)
                        && a.x > rect.min.x + 2.0
                        && a.x < rect.max.x - 30.0
                    {
                        painter.text(
                            egui::Pos2::new(a.x + 3.0, rect.min.y + 3.0),
                            egui::Align2::LEFT_TOP,
                            text,
                            font.clone(),
                            colour,
                        );
                    }
                }
            }
            for z in grid_lines(minz, maxz, size, phase_z) {
                let a = screen(minx, z);
                let b = screen(maxx, z);
                if a.y >= rect.min.y - 1.0 && a.y <= rect.max.y + 1.0 {
                    painter.line_segment([a, b], Stroke::new(1.0_f32, colour));
                    if let Some(text) = label(false, z)
                        && a.y > rect.min.y + 14.0
                        && a.y < rect.max.y - 2.0
                    {
                        painter.text(
                            egui::Pos2::new(rect.min.x + 3.0, a.y - 12.0),
                            egui::Align2::LEFT_TOP,
                            text,
                            font.clone(),
                            colour,
                        );
                    }
                }
            }
        };
        if grids.grid {
            let step = if self.zoom > 12.0 {
                50.0
            } else if self.zoom > 4.0 {
                100.0
            } else {
                500.0
            };
            lattice(step, 0.0, 0.0, Color32::from_white_alpha(30), &|_, _| None);
        }
        if grids.coordinate {
            let colour = Color32::from_rgba_unmultiplied(87, 183, 214, 110);
            lattice(
                COORDINATE_GRID_SIZE,
                0.0,
                0.0,
                colour,
                &|vertical, value| {
                    Some(format!(
                        "{} {}",
                        if vertical { "X" } else { "Z" },
                        value.round() as i32
                    ))
                },
            );
            // World axes through zero, slightly stronger.
            let axis = Color32::from_rgba_unmultiplied(87, 183, 214, 190);
            painter.line_segment(
                [screen(0.0, minz), screen(0.0, maxz)],
                Stroke::new(1.5_f32, axis),
            );
            painter.line_segment(
                [screen(minx, 0.0), screen(maxx, 0.0)],
                Stroke::new(1.5_f32, axis),
            );
        }
        if grids.batch {
            let colour = Color32::from_rgba_unmultiplied(248, 197, 95, 140);
            let labelled = BATCH_GRID_SIZE * scale >= 36.0;
            lattice(BATCH_GRID_SIZE, minx, minz, colour, &|vertical, value| {
                labelled.then(|| {
                    format!(
                        "{} {}",
                        if vertical { "Batch X" } else { "Batch Z" },
                        grid_index(value, BATCH_GRID_SIZE, if vertical { minx } else { minz })
                    )
                })
            });
        }
        if grids.chunk {
            let colour = Color32::from_rgba_unmultiplied(178, 140, 255, 128);
            let labelled = CHUNK_GRID_SIZE * scale >= 36.0;
            lattice(CHUNK_GRID_SIZE, minx, minz, colour, &|vertical, value| {
                labelled.then(|| {
                    format!(
                        "{} {}",
                        if vertical { "Chunk X" } else { "Chunk Z" },
                        grid_index(value, CHUNK_GRID_SIZE, if vertical { minx } else { minz })
                    )
                })
            });
        }
        if grids.cave_batch {
            let colour = Color32::from_rgba_unmultiplied(255, 140, 190, 170);
            let labelled = BATCH_GRID_SIZE * scale >= 72.0;
            for cell in &self.cave_batch_cells {
                let bounds = batch_cell_rect(&self.meta, cell.batch_x, cell.batch_z);
                let a = screen(bounds[0], bounds[3]);
                let b = screen(bounds[2], bounds[1]);
                let cell_rect = egui::Rect::from_two_pos(a, b);
                if !rect.intersects(cell_rect) {
                    continue;
                }
                painter.rect_stroke(
                    cell_rect,
                    0.0,
                    Stroke::new(1.25_f32, colour),
                    egui::StrokeKind::Inside,
                );
                if labelled {
                    let name = if cell.biome.is_empty() {
                        cell.layer.as_deref().unwrap_or_default()
                    } else {
                        &cell.biome
                    };
                    if !name.is_empty() {
                        painter.text(
                            cell_rect.min + Vec2::new(3.0, 3.0),
                            egui::Align2::LEFT_TOP,
                            name,
                            font.clone(),
                            colour,
                        );
                    }
                }
            }
        }
        if grids.import_tile
            && let Some(tiles) = self.import_tiles().map(<[_]>::to_vec)
        {
            let colour = Color32::from_rgba_unmultiplied(120, 230, 160, 150);
            for tile in &tiles {
                let a = screen(tile.bounds[0], tile.bounds[3]);
                let b = screen(tile.bounds[2], tile.bounds[1]);
                let tile_rect = egui::Rect::from_two_pos(a, b);
                if !rect.intersects(tile_rect) {
                    continue;
                }
                painter.rect_stroke(
                    tile_rect,
                    0.0,
                    Stroke::new(1.0_f32, colour),
                    egui::StrokeKind::Inside,
                );
                if tile_rect.width() >= 72.0 && tile_rect.height() >= 18.0 {
                    painter.text(
                        tile_rect.min + Vec2::new(3.0, 3.0),
                        egui::Align2::LEFT_TOP,
                        &tile.key,
                        font.clone(),
                        colour,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{derive_map_layer, map_bottom_reserve};
    use crate::MapLayer;
    use eframe::egui;

    #[test]
    fn biome_mode_clamps_step_into_dataset_layers() {
        assert_eq!(derive_map_layer(false, MapLayer::Surface, 0, 0).index(), 1);
        assert_eq!(
            derive_map_layer(false, MapLayer::from_index(3).unwrap(), 0, 0).index(),
            3
        );
        assert_eq!(
            derive_map_layer(false, MapLayer::from_index(5).unwrap(), 0, 0).index(),
            5
        );
        assert_eq!(
            derive_map_layer(false, MapLayer::SmallCaves, 0, 0).index(),
            5
        );
    }

    #[test]
    fn small_caves_mode_uses_named_layer_then_height_slice() {
        assert_eq!(
            derive_map_layer(true, MapLayer::Surface, 0, 10),
            MapLayer::SmallCaves
        );
        assert_eq!(
            derive_map_layer(true, MapLayer::Surface, 9, 10),
            MapLayer::SmallCaves
        );
        assert_eq!(
            derive_map_layer(true, MapLayer::Surface, 10, 10),
            MapLayer::HeightSlice
        );
        assert_eq!(
            derive_map_layer(true, MapLayer::Surface, 0, 0),
            MapLayer::HeightSlice
        );
    }
    #[test]
    fn map_bottom_reserve_is_one_row_and_scales_with_text_size() {
        let reserve_at = |text_size: f32| {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, text_size);
            let mut reserve = 0.0;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    reserve = map_bottom_reserve(ui);
                });
            });
            reserve
        };
        let small = reserve_at(14.0);
        let large = reserve_at(26.0);
        assert!(large > small, "{small} -> {large}");
        // One button row plus spacing only: far less than the old
        // three-line reserve, even at the largest text size.
        assert!(large < 68.0, "{large}");
    }
}
