fn food_label(food: &crate::companion_data::Food) -> String {
    crate::identifiers::tech_label(&food.name, &food.tech)
}

/// Display name for a Food/Garden group. The internal group
/// strings stay as the grouping keys; only the header label
/// changes (Raw, Other Food, No Known Use).
fn food_group_label(group: &str) -> &str {
    match group {
        "Raw Fish" => "Raw",
        "Snacks and Rations" => "Other Food",
        "Miscellaneous" | "Decorative" => "No Known Use",
        other => other,
    }
}
use super::*;
use crate::companion_model::nutrition;
use crate::ui_polish::HoverTextOnce as _;
impl Dashboard {
    pub(super) fn food_ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        save: Option<&Value>,
        root: &Path,
        action: &mut Option<Action>,
    ) {
        // Food and Garden each need only their own part.
        let missing = if self.food_mode == 0 && !data.food_available {
            Some((
                "Import Food/Water from your game installation.",
                "food-rules",
            ))
        } else if self.food_mode != 0 && !data.garden_available {
            Some(("Import Garden from your game installation.", "garden-rules"))
        } else {
            None
        };
        if let Some((label, section)) = missing {
            Self::import_hint(ui, label, section, action);
            return;
        }
        ui.horizontal(|ui| {
            ui.label(if self.food_mode == 0 {
                "Trip Hours"
            } else {
                "Projection Hours"
            });
            ui.add(
                egui::DragValue::new(if self.food_mode == 0 {
                    &mut self.farm.hours
                } else {
                    &mut self.garden_hours
                })
                .range(0.1..=10000.)
                .speed(0.1),
            );
        });
        self.farm.people = 1; // Preserve old share-file schema while planning for one player.
        if self.food_mode == 0 {
            ui.horizontal(|ui| {
                ui.label("Food Age at Departure");
                crate::ui_polish::slider(
                    ui,
                    egui::Slider::new(&mut self.age, 0.0..=120.).suffix(" min"),
                    "",
                    "120 min",
                );
            });
        }
        self.search(
            ui,
            if self.food_mode == 0 {
                "Search food and drinks…"
            } else {
                "Search crops and seeds…"
            },
        );
        let query = crate::ui_polish::normalised_query(&self.search);
        // Harvest output by tech, built once instead of scanning
        // every resource for every garden row.
        let harvest_outputs: std::collections::BTreeMap<&str, &str> = if self.food_mode != 0 {
            data.guide
                .resources
                .iter()
                .filter(|r| r.category == "harvest")
                .filter_map(|r| {
                    r.statistics
                        .get("harvest_output_tech")
                        .and_then(Value::as_str)
                        .map(|output| (r.tech.as_str(), output))
                })
                .collect()
        } else {
            Default::default()
        };
        // Groups are computed once per row and carried with it;
        // sorting and bucketing reuse them instead of recomputing
        // (and rescanning resources) per comparison and per group.
        let mut rows: Vec<(&crate::companion_data::Food, Vec<&'static str>)> = data
            .guide
            .foods
            .iter()
            .enumerate()
            .filter(|(i, f)| {
                (query.is_empty()
                    || data
                        .food_search
                        .get(*i)
                        .is_some_and(|haystack| haystack.contains(&query))
                    || (data.food_search.len() != data.guide.foods.len()
                        && f.name.to_lowercase().contains(&query)))
                    && if self.food_mode == 0 {
                        f.food.is_some() || f.water.is_some()
                    } else {
                        f.growth_seconds.is_some()
                            || f.land == Some(true)
                            || f.water_crop == Some(true)
                    }
            })
            .map(|(_, f)| {
                let groups = if self.food_mode != 0 {
                    crate::companion_data::garden_groups(
                        f,
                        &data.ingredient_techs,
                        harvest_outputs.get(f.tech.as_str()).copied(),
                    )
                } else {
                    vec![crate::companion_data::food_group(
                        f,
                        data.recipe_categories.get(&f.tech).map(String::as_str),
                        false,
                    )]
                };
                (f, groups)
            })
            .collect();
        rows.sort_by_cached_key(|(food, groups)| {
            (
                crate::companion_data::FOOD_GROUP_ORDER
                    .iter()
                    .position(|g| Some(g) == groups.first())
                    .unwrap_or(99),
                food.name.to_lowercase(),
            )
        });
        // Flatten group headers into the virtualised list; each header
        // occupies one exact-height row like the item cards. Groups
        // are collapsible: a closed group contributes only its header
        // row. While searching, matching groups are forced open and
        // the closed set is untouched, so clearing the search
        // restores the previous state exactly.
        let searching = !query.is_empty();
        let food_mode = self.food_mode;
        let group_key = move |group: &str| format!("{food_mode}|{group}");
        let group_open = |closed: &std::collections::BTreeSet<String>, group: &str| {
            searching || !closed.contains(&group_key(group))
        };
        enum Row<'a> {
            Header(&'static str, usize, bool),
            Item(&'static str, bool, &'a crate::companion_data::Food),
        }
        let mut buckets: std::collections::BTreeMap<
            &'static str,
            Vec<&crate::companion_data::Food>,
        > = Default::default();
        for (food, groups) in &rows {
            for group in groups {
                buckets.entry(group).or_default().push(food);
            }
        }
        let mut flat: Vec<Row> = Vec::new();
        let mut visible_groups: Vec<&'static str> = Vec::new();
        for group in crate::companion_data::FOOD_GROUP_ORDER {
            if let Some(items) = buckets.get(group) {
                visible_groups.push(group);
                let open = group_open(&self.food_closed, group);
                flat.push(Row::Header(group, items.len(), open));
                // Closed groups keep rows for shrink animation.
                flat.extend(items.iter().map(|f| Row::Item(group, open, f)));
            }
        }
        ui.horizontal(|ui| {
            ui.weak(format!("{} Matching Items", rows.len()));
            let mut expand_all = None;
            crate::ui_polish::expand_collapse_all_enabled(ui, &mut expand_all, !searching);
            if let Some(open) = expand_all {
                for group in &visible_groups {
                    if open {
                        self.food_closed.remove(&group_key(group));
                    } else {
                        self.food_closed.insert(group_key(group));
                    }
                }
            }
        });
        // List/detail split matching the other Tools tabs, widened for
        // the card contents: icon, name/badges and the count control
        // each get a reserved width, so nothing overflows the pane or
        // ratchets it wider after a resize. The list takes the full
        // remaining height instead of the old 50/50 columns, whose
        // height left the list cut off above the window bottom.
        let gap = ui.spacing().item_spacing;
        let count_width = crate::ui_polish::text_width(ui, "× 100000")
            + ui.spacing().button_padding.x * 2.0
            + 4.0;
        let badges_width = crate::ui_polish::text_width(ui, "Food -100")
            + crate::ui_polish::text_width(ui, "Water -100")
            + crate::ui_polish::BADGE_HORIZONTAL_PADDING * 2.0
            + gap.x;
        let detail_line_width = crate::ui_polish::text_width(ui, "Underwater, 1 h 30 min");
        let min_list_width = crate::ui_polish::COLLAPSING_INDENT
            + crate::ui_polish::ICON_SLOT
            + badges_width.max(detail_line_width)
            + count_width
            + gap.x * 2.0
            + CARD_MARGIN * 2.0
            + crate::ui_polish::SCROLLBAR_INSET;
        let labels: Vec<String> = data.guide.foods.iter().map(food_label).collect();
        let auto_fit = min_list_width.max(
            crate::ui_polish::COLLAPSING_INDENT
                + crate::ui_polish::ICON_SLOT
                + crate::ui_polish::longest_text_width(ui, labels.iter().map(String::as_str))
                + count_width
                + gap.x * 2.0
                + CARD_MARGIN * 2.0
                + crate::ui_polish::SCROLLBAR_INSET,
        );
        let panel_id = if self.food_mode == 0 {
            "tools-food"
        } else {
            "tools-garden"
        };
        crate::ui_polish::resizable_split_panel(ui, panel_id, auto_fit, |ui, side| {
            match side {
                crate::ui_polish::SplitSide::Left => {
                    // Measured badge height: frame margins plus the small-text
                    // galley. `text_style_height(Small)` underestimates the
                    // rendered badge, which let wrapped-badge cards paint over
                    // the next row at large text.
                    let badge_height = (crate::ui_polish::wrapped_text_height(
                        ui,
                        "Food".into(),
                        1000.0,
                        egui::TextStyle::Small,
                    ) + 6.0)
                        .max(ui.text_style_height(&egui::TextStyle::Body));
                    let row_height = food_row_height(
                        ui.text_style_height(&egui::TextStyle::Body),
                        badge_height,
                        gap.y,
                        ui.spacing().interact_size.y,
                    ) * crate::ui_polish::list_entry_scale();
                    let list_width = ui.available_width();
                    let text_width = (list_width
                        - crate::ui_polish::COLLAPSING_INDENT
                        - crate::ui_polish::SCROLLBAR_INSET
                        - CARD_MARGIN * 2.0
                        - crate::ui_polish::ICON_SLOT
                        - count_width
                        - gap.x * 2.0)
                        .max(40.0);
                    let row_heights: Vec<f32> = flat
                        .iter()
                        .map(|row| match row {
                            Row::Header(group, count, _) => crate::ui_polish::group_header_height(
                                ui,
                                food_group_label(group),
                                *count,
                                (list_width - crate::ui_polish::SCROLLBAR_INSET).max(24.0),
                            ),
                            Row::Item(_, _, food) => {
                                // Garden cards carry Food/Water badges
                                // under the habitat/growth line, each
                                // only when that value is known. At
                                // narrow widths the two badges stack
                                // instead of forcing the panel wider.
                                let garden_badges = if self.food_mode == 0 {
                                    Vec::new()
                                } else {
                                    garden_nutrition_badges(food)
                                };
                                let garden_badge_height = match garden_badges.len() {
                                    0 => 0.0,
                                    1 => badge_height,
                                    _ if badges_width > text_width => badge_height * 2.0 + gap.y,
                                    _ => badge_height,
                                };
                                let detail = if self.food_mode == 0 {
                                    String::new()
                                } else {
                                    garden_detail(food)
                                };
                                if !crate::ui_polish::list_entry_wrap() {
                                    // With no detail line the badges
                                    // take its slot in the baseline
                                    // height; with one they need an
                                    // extra line below it.
                                    return if garden_badges.is_empty() || detail.is_empty() {
                                        row_height
                                    } else {
                                        row_height + gap.y + garden_badge_height
                                    };
                                }
                                let name_height = crate::ui_polish::wrapped_text_height(
                                    ui,
                                    food_label(food).into(),
                                    text_width,
                                    egui::TextStyle::Body,
                                );
                                let second_height = if self.food_mode == 0 {
                                    // At narrow widths the two badges wrap onto
                                    // two lines; the declared row height must
                                    // include the second badge line or cards
                                    // paint over the next row.
                                    if badges_width > text_width {
                                        badge_height * 2.0 + gap.y
                                    } else {
                                        badge_height
                                    }
                                } else if detail.is_empty() {
                                    0.0
                                } else {
                                    crate::ui_polish::wrapped_text_height(
                                        ui,
                                        detail.into(),
                                        text_width,
                                        egui::TextStyle::Body,
                                    )
                                };
                                // Badges below a detail line add a
                                // line; badges with no detail line
                                // are that second line, so they add
                                // no blank gap of their own.
                                let badge_extra = if garden_badges.is_empty() {
                                    0.0
                                } else if second_height == 0.0 {
                                    garden_badge_height
                                } else {
                                    gap.y + garden_badge_height
                                };
                                // Entry scale already applies to the baseline
                                // row_height; scaling the wrapped content too
                                // made multi-line cards several lines too tall.
                                row_height.max(
                                    name_height
                                        + gap.y
                                        + second_height
                                        + badge_extra
                                        + CARD_MARGIN * 2.0,
                                )
                            }
                        })
                        .collect();
                    let spacing_y = ui.spacing().item_spacing.y;
                    let row_heights: Vec<f32> = flat
                        .iter()
                        .zip(row_heights.iter())
                        .map(|(row, base)| match row {
                            Row::Item(group, open, _) => {
                                crate::ui_polish::animated_group_row_height(
                                    *base,
                                    crate::ui_polish::group_openness(
                                        ui,
                                        ("food", self.food_mode, group),
                                        *open,
                                    ),
                                    spacing_y,
                                )
                            }
                            Row::Header(..) => *base,
                        })
                        .collect();
                    crate::ui_polish::bounded_variable_virtual_list_scroll(
                        ui,
                        "food-catalog",
                        &row_heights,
                        |ui, range| {
                            for i in range {
                                let (group, food) = match flat[i] {
                                    Row::Header(group, count, open) => {
                                        let clicked = crate::ui_polish::exact_height_row(
                                            ui,
                                            ("food-group", self.food_mode, group),
                                            row_heights[i],
                                            |ui| {
                                                crate::ui_polish::group_header_row(
                                                    ui,
                                                    ("food", self.food_mode, group),
                                                    food_group_label(group),
                                                    count,
                                                    open,
                                                )
                                            },
                                        );
                                        if clicked && !searching {
                                            let key = group_key(group);
                                            if !self.food_closed.remove(&key) {
                                                self.food_closed.insert(key);
                                            }
                                        }
                                        continue;
                                    }
                                    Row::Item(group, _, food) => (group, food),
                                };
                                // Allocate exactly the declared row
                                // height: the virtualised scroll area
                                // positions rows and sizes its extent
                                // from it, so a shorter card would
                                // leave a blank band at the bottom.
                                crate::ui_polish::exact_height_row(
                                    ui,
                                    (group, &food.tech),
                                    row_heights[i],
                                    |ui| {
                                        // Rows indent by the group header's
                                        // triangle slot, like every other
                                        // collapsing list.
                                        ui.horizontal_top(|ui| {
                                        ui.add_space(crate::ui_polish::COLLAPSING_INDENT);
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing = crate::ui_polish::ITEM_SPACING;
                                        // Whole card selects: icon, name,
                                        // detail/badges and padding, not
                                        // just the name text. Registered
                                        // before the contents so the
                                        // count DragValue drawn later
                                        // stays on top and keeps its own
                                        // clicks and drags.
                                        let row_rect = ui.max_rect();
                                        let row_response = ui
                                            .interact(
                                                row_rect,
                                                ui.id().with("food-row-select"),
                                                egui::Sense::click(),
                                            )
                                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                                        crate::ui_polish::selectable_frame(
                                            ui,
                                            self.selected == food.tech,
                                            crate::ui_polish::CARD_FILL(),
                                            CARD_MARGIN,
                                            |ui| {
                                                // Fill the declared row height
                                                // exactly; text-style heights
                                                // overestimate the rendered
                                                // label/badge heights slightly.
                                                ui.set_min_height(row_heights[i] - CARD_MARGIN * 2.0);
                                                let inner_width = ui.available_width();
                                                let text_width = (inner_width
                                                    - crate::ui_polish::ICON_SLOT
                                                    - count_width
                                                    - gap.x * 2.0)
                                                    .max(40.0);
                                                ui.horizontal(|ui| {
                                                    self.item_icon(
                                                        ui, data, root, &food.tech, "food",
                                                    );
                                                    ui.allocate_ui_with_layout(
                                                        egui::vec2(
                                                            text_width,
                                                            row_heights[i] - CARD_MARGIN * 2.0,
                                                        ),
                                                        egui::Layout::top_down(egui::Align::Min),
                                                        |ui| {
                                                            ui.add(
                                                                egui::Label::new(crate::ui_polish::wrapped_list_text(ui, food_label(food), text_width, egui::TextStyle::Body))
                                                                    .wrap_mode(if crate::ui_polish::list_entry_wrap() { egui::TextWrapMode::Extend } else { egui::TextWrapMode::Truncate })
                                                                    .halign(egui::Align::Min)
                                                                    .selectable(false),
                                                            )
                                                            .hover_text_once(food_label(food));
                                                            if self.food_mode == 0 {
                                                                let at_age = |v| {
                                                                    nutrition(
                                                                        v,
                                                                        food.decay_rate,
                                                                        food.decomposes,
                                                                        self.age * 60.,
                                                                        data.guide
                                                                            .survival
                                                                            .decay_floor,
                                                                    )
                                                                };
                                                                let f = at_age(food.food);
                                                                let w = at_age(food.water);
                                                                // Side by side when they fit,
                                                                // stacked when they do not:
                                                                // a wrapped row reserves
                                                                // interact-height rows and
                                                                // outgrows the declared
                                                                // card height.
                                                                let badges = |ui: &mut egui::Ui| {
                                                                    badge(
                                                                        ui,
                                                                        &format!(
                                                                            "Food {}",
                                                                            amount(f, "")
                                                                        ),
                                                                        if f.is_some_and(|v| v < 0.)
                                                                        {
                                                                            RED()
                                                                        } else {
                                                                            GREEN()
                                                                        },
                                                                    );
                                                                    badge(
                                                                        ui,
                                                                        &format!(
                                                                            "Water {}",
                                                                            amount(w, "")
                                                                        ),
                                                                        if w.is_some_and(|v| v < 0.)
                                                                        {
                                                                            RED()
                                                                        } else {
                                                                            ACCENT()
                                                                        },
                                                                    );
                                                                };
                                                                if badges_width > text_width {
                                                                    ui.vertical(|ui| {
                                                                        ui.spacing_mut()
                                                                            .item_spacing
                                                                            .y = gap.y;
                                                                        badges(ui);
                                                                    });
                                                                } else {
                                                                    ui.horizontal(|ui| {
                                                                        badges(ui);
                                                                    });
                                                                }
                                                            } else {
                                                                let detail = garden_detail(food);
                                                                if !detail.is_empty() {
                                                                    ui.add(
                                                                        egui::Label::new(crate::ui_polish::wrapped_list_text(ui, detail.clone(), text_width, egui::TextStyle::Body))
                                                                            .wrap_mode(if crate::ui_polish::list_entry_wrap() { egui::TextWrapMode::Extend } else { egui::TextWrapMode::Truncate })
                                                                            .halign(egui::Align::Min)
                                                                            .selectable(false),
                                                                    )
                                                                    .hover_text_once(detail);
                                                                }
                                                                // Same Food/Water badges
                                                                // as the Food tool, but
                                                                // each only when known:
                                                                // an unavailable value
                                                                // shows no badge at all
                                                                // instead of "Food –".
                                                                let badges =
                                                                    garden_nutrition_badges(food);
                                                                if !badges.is_empty() {
                                                                    let show_badges =
                                                                        |ui: &mut egui::Ui| {
                                                                            for (label, value) in
                                                                                &badges
                                                                            {
                                                                                badge(
                                                                                    ui,
                                                                                    &format!(
                                                                                        "{label} {}",
                                                                                        amount(
                                                                                            Some(*value),
                                                                                            ""
                                                                                        )
                                                                                    ),
                                                                                    if *value < 0. {
                                                                                        RED()
                                                                                    } else if *label
                                                                                        == "Food"
                                                                                    {
                                                                                        GREEN()
                                                                                    } else {
                                                                                        ACCENT()
                                                                                    },
                                                                                );
                                                                            }
                                                                        };
                                                                    if badges.len() > 1
                                                                        && badges_width
                                                                            > text_width
                                                                    {
                                                                        ui.vertical(|ui| {
                                                                            ui.spacing_mut()
                                                                                .item_spacing
                                                                                .y = gap.y;
                                                                            show_badges(ui);
                                                                        });
                                                                    } else {
                                                                        ui.horizontal(|ui| {
                                                                            show_badges(ui);
                                                                        });
                                                                    }
                                                                }
                                                            }
                                                        },
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let count = if self.food_mode == 0 {
                                                                self.farm
                                                                    .packed
                                                                    .entry(food.tech.clone())
                                                                    .or_default()
                                                            } else {
                                                                self.farm
                                                                    .crops
                                                                    .entry(food.tech.clone())
                                                                    .or_default()
                                                            };
                                                            ui.add_sized(
                                                                [
                                                                    count_width,
                                                                    ui.spacing().interact_size.y,
                                                                ],
                                                                egui::DragValue::new(count)
                                                                    .range(0..=100000)
                                                                    .prefix("× "),
                                                            );
                                                        },
                                                    );
                                                });
                                            },
                                        );
                                        if row_response.has_focus() {
                                            ui.painter().rect_stroke(
                                                row_rect,
                                                crate::ui_polish::ROW_RADIUS,
                                                egui::Stroke::new(
                                                    1_f32,
                                                    crate::ui_polish::ACCENT(),
                                                ),
                                                egui::StrokeKind::Inside,
                                            );
                                        }
                                        if row_response.clicked() {
                                            self.selected = food.tech.clone();
                                        }
                                        });
                                      });
                                    },
                                );
                            }
                        },
                    );
                }
                crate::ui_polish::SplitSide::Right => {
                    crate::ui_polish::central_scroll(ui, "food-plan-detail", |ui| {
                        let selected = data.guide.foods.iter().find(|f| f.tech == self.selected);
                        if let Some(food) = selected {
                            card(ui, |ui| {
                                ui.strong(food_label(food));
                                crate::ui_polish::stat_grid(ui, "food-statistics", |ui| {
                                    for (label, value) in food_detail_rows(food, self.food_mode) {
                                        ui.weak(label);
                                        ui.label(value);
                                        ui.end_row();
                                    }
                                });
                                if self.food_mode == 0 && food.decomposes.is_none() {
                                    ui.weak("Spoilage Unknown");
                                }
                                if self.food_mode == 0 && food.decomposes == Some(true) {
                                    ui.add_space(crate::ui_polish::SPACE_SM);
                                    ui.strong("During Trip");
                                    crate::ui_polish::stat_grid_columns(
                                        ui,
                                        "food-spoilage-timeline",
                                        3,
                                        |ui| {
                                            ui.weak("");
                                            ui.weak("Departure");
                                            ui.weak("Arrival");
                                            ui.end_row();
                                            for (label, fresh) in
                                                [("Food", food.food), ("Water", food.water)]
                                            {
                                                ui.label(label);
                                                for seconds in [
                                                    self.age * 60.,
                                                    self.age * 60. + self.farm.hours * 3600.,
                                                ] {
                                                    let value = nutrition(
                                                        fresh,
                                                        food.decay_rate,
                                                        Some(true),
                                                        seconds,
                                                        data.guide.survival.decay_floor,
                                                    );
                                                    ui.colored_label(
                                                        if value.is_some_and(|v| v < 0.) {
                                                            RED()
                                                        } else {
                                                            ACCENT()
                                                        },
                                                        amount(value, ""),
                                                    );
                                                }
                                                ui.end_row();
                                            }
                                        },
                                    );
                                }
                                if ui.small_button("Find on Map").clicked() {
                                    *action = Some(Action::Map {
                                        tech: Some(map_tech(food).to_owned()),
                                        position: None,
                                    })
                                }
                            });
                        }
                        if self.food_mode == 0 {
                            self.meal_summary(ui, data, save)
                        } else {
                            self.garden_summary(ui, data)
                        }
                    });
                }
            }
        });
    }
    fn meal_summary(&mut self, ui: &mut egui::Ui, data: &Knowledge, save: Option<&Value>) {
        let floor = data.guide.survival.decay_floor;
        let mut food = 0.;
        let mut water = 0.;
        let mut health = 0.;
        let mut cold = 0.;
        // Each axis is totalled on its own: a drink with no food
        // value still contributes its water, and only the axis
        // with a missing value is flagged incomplete.
        let mut food_incomplete = false;
        let mut water_incomplete = false;
        let mut health_known = false;
        let mut health_incomplete = false;
        let mut cold_known = false;
        let mut cold_incomplete = false;
        let mut charges_unknown = false;
        let mut spoilage_unknown = false;
        let mut units = 0;
        for item in &data.guide.foods {
            let n = *self.farm.packed.get(&item.tech).unwrap_or(&0);
            if n == 0 {
                continue;
            }
            units += n;
            spoilage_unknown |= item.decomposes.is_none();
            // A multi-charge item is eaten charge by charge, so
            // its uses spread through the trip like separate items.
            // Unknown charges count as one use and flag the total.
            let uses = match crate::companion_model::item_uses(item.charges) {
                Some(uses) => uses,
                None => {
                    if item.charges.is_some() {
                        charges_unknown = true;
                    }
                    1
                }
            };
            let count = n.saturating_mul(uses);
            let value = |v| {
                crate::companion_model::meal_nutrition(
                    v,
                    item.decay_rate,
                    item.decomposes,
                    self.age * 60.,
                    self.farm.hours * 3600.,
                    count,
                    floor,
                )
            };
            match value(item.food) {
                Some(f) => food += f,
                None => food_incomplete = true,
            }
            match value(item.water) {
                Some(w) => water += w,
                None => water_incomplete = true,
            }
            // Health and cold only join the summary when some
            // packed item is known to change them; a missing value
            // on another item then flags that axis incomplete.
            match item.health_value {
                Some(v) => {
                    health += v * count as f64;
                    health_known |= v != 0.;
                }
                None => health_incomplete = true,
            }
            match item.cold_meter_value {
                Some(v) => {
                    cold += v * count as f64;
                    cold_known |= v != 0.;
                }
                None => cold_incomplete = true,
            }
        }
        let mut summary = vec![
            ("Packed", units.to_string()),
            ("Food", format!("{food:.0}")),
            ("Water", format!("{water:.0}")),
        ];
        if health_known {
            summary.push(("Health", format!("{health:.0}")));
        }
        if cold_known {
            summary.push(("Cold Meter", format!("{cold:.0}")));
        }
        metrics(ui, &summary);
        card(ui, |ui| {
            ui.strong("Trip Supplies");
            ui.horizontal_wrapped(|ui| {
                ui.label("Starting Food");
                ui.add(
                    egui::DragValue::new(&mut self.starting_food)
                        .range(0.0..=data.guide.survival.food_cap.unwrap_or(200.)),
                );
                ui.label("Starting Water");
                ui.add(
                    egui::DragValue::new(&mut self.starting_water)
                        .range(0.0..=data.guide.survival.water_cap.unwrap_or(100.)),
                );
            });
            if let Some(s) = save
                && ui.button("Use Player Condition").clicked()
            {
                self.starting_food = s["condition"]["Food"]
                    .as_f64()
                    .unwrap_or(self.starting_food);
                self.starting_water = s["condition"]["Water"]
                    .as_f64()
                    .unwrap_or(self.starting_water);
            }
            for (label, rate, packed, starting, color) in [
                (
                    "Food",
                    data.guide.survival.food_per_second,
                    food,
                    self.starting_food,
                    GREEN(),
                ),
                (
                    "Water",
                    data.guide.survival.water_per_second,
                    water,
                    self.starting_water,
                    ACCENT(),
                ),
            ] {
                if let Some(rate) = rate {
                    let needed = (self.farm.hours * 3600. * rate - starting).max(0.);
                    let coverage = if needed > 0. {
                        (packed / needed).clamp(0., 1.)
                    } else {
                        1.
                    };
                    let status_color = if packed < needed { GOLD() } else { color };
                    // Keep status on the dark panel instead of crossing the bright
                    // filled and unfilled portions of the meter.
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{label}: {packed:.0} Packed / {needed:.0} Needed"));
                        ui.label(
                            RichText::new(if packed >= needed {
                                "Covered".into()
                            } else {
                                format!("{:.0} Short", needed - packed)
                            })
                            .strong()
                            .color(status_color),
                        );
                    });
                    // Shared painter, not egui::ProgressBar: its
                    // track is the panel fill, so an uncovered
                    // meter would show no visible track at all.
                    let (bar_rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), crate::ui_polish::BAR_HEIGHT_SM),
                        egui::Sense::hover(),
                    );
                    crate::ui_polish::paint_progress_bar_label(
                        ui,
                        bar_rect,
                        coverage as f32,
                        status_color,
                        None,
                    );
                    ui.add_space(crate::ui_polish::SPACE_XS);
                }
            }
            ui.weak("Spoilage Included")
                .hover_text_once("Spoilage included for food and water; meals spaced evenly through the trip. Health and Cold Meter totals are undecayed.");
            for (incomplete, message) in [
                (
                    food_incomplete,
                    "Food total incomplete: some packed items have no food value.",
                ),
                (
                    water_incomplete,
                    "Water total incomplete: some packed items have no water value.",
                ),
                (
                    health_known && health_incomplete,
                    "Health total incomplete: some packed items have no health value.",
                ),
                (
                    cold_known && cold_incomplete,
                    "Cold Meter total incomplete: some packed items have no Cold Meter value.",
                ),
                (
                    spoilage_unknown,
                    "Spoilage unknown for some packed items; counted at fresh value.",
                ),
                (
                    charges_unknown,
                    "Charge count unclear for some packed items; counted as one use each.",
                ),
            ] {
                if incomplete {
                    ui.colored_label(GOLD(), message);
                }
            }
        });
    }
    fn garden_summary(&mut self, ui: &mut egui::Ui, data: &Knowledge) {
        let planned = self.farm.crops.values().copied().sum::<u32>();
        let mut first: Option<f64> = None;
        let mut food_total = 0.;
        let mut water_total = 0.;
        let mut reserved_total = 0.;
        let mut incomplete = false;
        card(ui, |ui| {
            ui.strong("Harvest Plan");
            let chosen = self.farm.crops.clone();
            for (tech, count) in chosen.into_iter().filter(|(_, n)| *n > 0) {
                let Some(crop) = data.guide.foods.iter().find(|f| f.tech == tech) else {
                    incomplete = true;
                    continue;
                };
                ui.separator();
                ui.label(crate::format::quantity(&food_label(crop), count));
                // The imported harvest output wins over a stored
                // choice that disagrees with it; the mismatch is
                // flagged instead of silently changing the plan.
                let probe = crate::companion_data::garden_harvest(&data.guide, crop, "");
                let output = self.farm.outputs.entry(tech.clone()).or_insert_with(|| {
                    probe.imported_output.clone().unwrap_or_else(|| {
                        if crop.food.is_some() {
                            tech.clone()
                        } else {
                            String::new()
                        }
                    })
                });
                let selected = output.clone();
                let effective = probe
                    .imported_output
                    .clone()
                    .unwrap_or_else(|| selected.clone());
                let harvest = crate::companion_data::garden_harvest(&data.guide, crop, &effective);
                let selected_food = data
                    .guide
                    .foods
                    .iter()
                    .find(|f| f.tech == selected)
                    .map(food_label)
                    .unwrap_or_else(|| "Choose Harvested Food".into());
                crate::ui_polish::combo_box(ui, ("harvest-food", &tech), selected_food, |ui| {
                    for f in data.guide.foods.iter().filter(|f| {
                        (f.food.is_some() && (f.land == Some(true) || f.water_crop == Some(true)))
                            || f.tech == effective
                            || f.tech == selected
                    }) {
                        ui.selectable_value(output, f.tech.clone(), food_label(f));
                    }
                });
                if let Some(imported) = &harvest.imported_output
                    && *imported != selected
                {
                    incomplete = true;
                    let name = data
                        .guide
                        .foods
                        .iter()
                        .find(|f| f.tech == *imported)
                        .map(food_label)
                        .unwrap_or_else(|| imported.clone());
                    ui.colored_label(
                        GOLD(),
                        format!("Imported harvest output is {name}; totals use it."),
                    );
                }
                let quantity = self
                    .farm
                    .harvests
                    .entry(tech.clone())
                    .or_insert(harvest.imported_yield.unwrap_or(1));
                ui.horizontal(|ui| {
                    ui.label(if harvest.imported_yield.is_some() {
                        "Food At First Harvest"
                    } else {
                        "Food At First Harvest (Assumed, Edit If Known)"
                    });
                    ui.add(egui::DragValue::new(quantity).range(1..=100000));
                });
                if harvest.imported_yield.is_none() {
                    incomplete = true;
                } else if harvest.imported_yield != Some(*quantity) {
                    ui.weak(format!(
                        "Imported yield is {} per plant.",
                        harvest.imported_yield.unwrap_or_default()
                    ));
                }
                let growth = crop.growth_seconds;
                if let Some(growth) = growth.filter(|v| v.is_finite()) {
                    first = Some(first.map_or(growth, |known| known.max(growth)));
                }
                let product = data.guide.foods.iter().find(|f| f.tech == effective);
                let projection = crate::companion_model::garden_projection(
                    count,
                    *quantity,
                    growth,
                    crop.fruit_interval,
                    self.garden_hours,
                    harvest.reserve_per_plant,
                    product.and_then(|f| f.food),
                    product.and_then(|f| f.water),
                );
                match projection.cycles {
                    Some(n) => {
                        ui.weak(format!(
                            "First harvest {}, {} in this plan",
                            crate::format::duration_optional(growth),
                            crate::format::plural(n as usize, "harvest", "harvests")
                        ));
                    }
                    None => {
                        incomplete = true;
                        ui.colored_label(GOLD(), "Growth time unavailable.");
                    }
                }
                if crop.fruit_interval.is_none() {
                    ui.weak("One Harvest")
                        .hover_text_once("One harvest counted; regrowth is not assumed.");
                }
                if effective.is_empty() || product.is_none() {
                    incomplete = true;
                    ui.colored_label(GOLD(), "Harvest food not chosen or not imported.");
                } else {
                    // Unknown nutrition stays unknown per axis; it
                    // never silently totals as zero.
                    match projection.food {
                        Some(v) => food_total += v,
                        None => {
                            incomplete = true;
                            ui.colored_label(GOLD(), "Food value unknown for the harvested item.");
                        }
                    }
                    match projection.water {
                        Some(v) => water_total += v,
                        None => {
                            incomplete = true;
                            ui.colored_label(GOLD(), "Water value unknown for the harvested item.");
                        }
                    }
                }
                reserved_total += projection.reserved_items;
                if harvest.reserve_per_plant {
                    ui.weak(format!(
                        "{} reserved for replanting, {} left to eat",
                        crate::format::plural(projection.reserved_items as usize, "item", "items"),
                        projection.net_items as usize
                    ));
                } else if projection.cycles.is_some_and(|n| n > 0) {
                    incomplete = true;
                    ui.weak(
                        "Seed reserve not subtracted: no imported link shows this harvest replanting the crop.",
                    );
                }
            }
        });
        metrics(
            ui,
            &[
                ("Plants", planned.to_string()),
                ("Food", format!("{food_total:.0}")),
                ("Water", format!("{water_total:.0}")),
            ],
        );
        if planned > 0 {
            // No known growth time means no ready-by line at all,
            // rather than a misleading "ready by 0 seconds".
            if let Some(first) = first {
                ui.weak(format!(
                    "All known first harvests ready by {}",
                    crate::format::duration_optional(Some(first))
                ));
            }
            if reserved_total > 0. {
                ui.weak(format!(
                    "Totals are after reserving {} for replanting.",
                    crate::format::plural(reserved_total as usize, "item", "items")
                ));
            }
            if incomplete {
                ui.colored_label(
                    GOLD(),
                    "Estimate incomplete: check the flagged crops above.",
                );
            }
        }
    }
}

/// A field value that carries no information: a dash (the grid
/// uses an en dash, list text a hyphen) or "Unknown".
fn unknown_field_value(value: &str) -> bool {
    let value = value.trim();
    matches!(value, "-" | "–" | "—") || value.eq_ignore_ascii_case("unknown")
}

/// Second line of a Garden list card: habitat and growth time,
/// each only when known. Unknown parts are omitted entirely, so
/// the line never reads "Habitat unknown, –" and a card with
/// neither known shows no second line at all.
fn garden_detail(food: &crate::companion_data::Food) -> String {
    let mut parts = Vec::new();
    if food.land == Some(true) {
        parts.push("Land".to_owned());
    } else if food.water_crop == Some(true) {
        parts.push("Underwater".to_owned());
    }
    if let Some(growth) = food.growth_seconds {
        parts.push(crate::format::duration_optional(Some(growth)));
    }
    parts.join(", ")
}

/// Food/Water values a Garden list card badges, in display
/// order. Unavailable values are omitted, never badged as a dash.
fn garden_nutrition_badges(food: &crate::companion_data::Food) -> Vec<(&'static str, f64)> {
    [("Food", food.food), ("Water", food.water)]
        .into_iter()
        .filter_map(|(label, value)| value.filter(|v| v.is_finite()).map(|v| (label, v)))
        .collect()
}

/// Label/value rows for the selected Food/Garden item, in display
/// order. Filtering here, rather than while painting the grid,
/// means a hidden field leaves no label, value cell or blank row
/// behind: the rows below it simply move up.
fn food_detail_rows(
    food: &crate::companion_data::Food,
    food_mode: u8,
) -> Vec<(&'static str, String)> {
    let crop = food.land.is_some() || food.water_crop.is_some() || food.growth_seconds.is_some();
    let mut rows: Vec<(&'static str, String)> = [
        ("Food", amount(food.food, "")),
        ("Water", amount(food.water, "")),
        (
            "Charges",
            match (
                crate::companion_model::item_uses(food.charges),
                crate::companion_model::item_uses(food.max_charges),
            ) {
                (Some(uses), Some(max)) if max != uses => format!("{uses} of {max}"),
                (Some(uses), _) => uses.to_string(),
                _ => "–".into(),
            },
        ),
        ("Health", amount(food.health_value, "")),
        ("Cold Meter", amount(food.cold_meter_value, "")),
        (
            "Growth Time",
            crate::format::duration_optional(food.growth_seconds),
        ),
        (
            "Fruit Interval",
            crate::format::duration_optional(food.fruit_interval),
        ),
        (
            "Fruit Capacity",
            food.fruit_capacity
                .map(|n| n.to_string())
                .unwrap_or_else(|| "Unknown".into()),
        ),
        (
            "Items Per Harvest",
            food.harvest_count
                .map(|v| v.to_string())
                .unwrap_or_else(|| "–".into()),
        ),
        (
            "Spoilage",
            if food.decomposes == Some(false) {
                "Does Not Spoil".into()
            } else if food.decomposes == Some(true) {
                amount(food.decay_rate.map(|v| v * 60.), " / min")
            } else {
                "–".into()
            },
        ),
        (
            "Habitat",
            match (food.land, food.water_crop) {
                (Some(true), Some(true)) => "Land & Underwater",
                (Some(true), _) => "Land",
                (_, Some(true)) => "Underwater",
                _ => "Unknown",
            }
            .into(),
        ),
    ]
    .into_iter()
    .filter(|(label, value)| {
        // Harvest yield belongs to Garden planning, not the Food
        // tool, so Food never shows it even when it is known.
        if food_mode == 0 && *label == "Items Per Harvest" {
            return false;
        }
        // Garden hides every field whose value is only a dash or
        // "Unknown", label and value cell together.
        if food_mode != 0 && unknown_field_value(value) {
            return false;
        }
        if matches!(
            *label,
            "Growth Time" | "Fruit Interval" | "Fruit Capacity" | "Habitat"
        ) && !crop
        {
            return false;
        }
        // Imported extras only appear when known; unknown stays
        // off the card instead of reading as zero.
        !((*label == "Charges" && crate::companion_model::item_uses(food.charges).is_none())
            || (*label == "Health" && food.health_value.is_none_or(|v| v == 0.))
            || (*label == "Cold Meter" && food.cold_meter_value.is_none_or(|v| v == 0.)))
    })
    .collect();
    // Formerly behind a "More Statistics" collapsible, in both
    // tools: these are regular properties now, each only when
    // known, so unavailable values show no dash/Unknown row.
    // Stomach Volume is not shown in Food/Garden; it stays in
    // Technical Details elsewhere.
    if let Some(remove) = food.remove_on_use {
        rows.push(("On Use", if remove { "Removed" } else { "Kept" }.into()));
    }
    if food.growth_variants.len() > 1 {
        rows.push((
            "Growth Variants",
            food.growth_variants
                .iter()
                .map(|v| crate::format::duration_optional(Some(*v)))
                .collect::<Vec<_>>()
                .join(", "),
        ));
    }
    rows
}

/// Inner margin of a Food/Garden list card.
const CARD_MARGIN: f32 = 9.0;

/// Exact height of a Food/Garden list card, derived from its
/// contents: name line, badge/detail line, icon and count control,
/// plus the card margins. The virtualised list declares this height,
/// so it must match what renders at every text size.
fn food_row_height(name_line: f32, second_line: f32, spacing_y: f32, interact: f32) -> f32 {
    let content = (name_line + spacing_y + second_line)
        .max(crate::ui_polish::ICON_SLOT)
        .max(interact);
    content + CARD_MARGIN * 2.0
}

/// Plantable's serialized target links cuttings and seeds to their wild plant.
/// Keep the original item when no relationship was recovered; names are not IDs.
fn map_tech(food: &crate::companion_data::Food) -> &str {
    food.map_tech
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(food.plant_tech.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or(&food.tech)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row_height_matches_card_contents() {
        // Default text: two lines plus spacing beat the icon.
        assert_eq!(food_row_height(22.0, 22.0, 6.0, 24.0), 68.0);
        // Small text: the shared 36pt icon slot is the tallest content.
        assert_eq!(food_row_height(16.0, 16.0, 6.0, 20.0), 56.0);
        // Large text: lines grow, height follows.
        assert_eq!(food_row_height(32.0, 32.0, 6.0, 34.0), 88.0);
    }
    #[test]
    fn food_tool_hides_items_per_harvest_but_garden_keeps_it() {
        let crop = crate::companion_data::Food {
            tech: "Crop".into(),
            food: Some(10.),
            growth_seconds: Some(120.),
            land: Some(true),
            harvest_count: Some(3),
            ..Default::default()
        };
        let food_rows = food_detail_rows(&crop, 0);
        assert!(
            !food_rows
                .iter()
                .any(|(label, _)| *label == "Items Per Harvest"),
            "Food rows: {food_rows:?}"
        );
        let garden_rows = food_detail_rows(&crop, 1);
        assert!(
            garden_rows
                .iter()
                .any(|(label, value)| *label == "Items Per Harvest" && value == "3"),
            "Garden rows: {garden_rows:?}"
        );
    }

    #[test]
    fn garden_hides_dash_and_unknown_detail_fields() {
        // A crop with almost nothing imported: every dash/Unknown
        // row must go, label included, leaving no blank rows.
        let sparse = crate::companion_data::Food {
            tech: "Sparse".into(),
            land: Some(true),
            ..Default::default()
        };
        let rows = food_detail_rows(&sparse, 1);
        assert_eq!(rows, vec![("Habitat", "Land".to_owned())]);
        // Known values stay, in the usual order.
        let known = crate::companion_data::Food {
            tech: "Known".into(),
            food: Some(10.),
            water: Some(5.),
            growth_seconds: Some(120.),
            fruit_capacity: Some(4),
            harvest_count: Some(3),
            decomposes: Some(false),
            land: Some(true),
            ..Default::default()
        };
        let labels: Vec<&str> = food_detail_rows(&known, 1)
            .iter()
            .map(|(label, _)| *label)
            .collect();
        assert_eq!(
            labels,
            [
                "Food",
                "Water",
                "Growth Time",
                "Fruit Capacity",
                "Items Per Harvest",
                "Spoilage",
                "Habitat",
            ]
        );
        // Food keeps its dash/Unknown rows; only Garden hides them.
        assert!(
            food_detail_rows(&sparse, 0)
                .iter()
                .any(|(label, value)| *label == "Water" && value == "–")
        );
        assert!(unknown_field_value("-"));
        assert!(unknown_field_value("–"));
        assert!(unknown_field_value("Unknown"));
        assert!(!unknown_field_value("-5.0"));
        assert!(!unknown_field_value("Land"));
    }
    #[test]
    fn garden_list_detail_omits_unknown_parts() {
        let both = crate::companion_data::Food {
            land: Some(true),
            growth_seconds: Some(5400.),
            ..Default::default()
        };
        assert_eq!(garden_detail(&both), "Land, 1.5 hours");
        let habitat_only = crate::companion_data::Food {
            water_crop: Some(true),
            ..Default::default()
        };
        assert_eq!(garden_detail(&habitat_only), "Underwater");
        let growth_only = crate::companion_data::Food {
            growth_seconds: Some(120.),
            ..Default::default()
        };
        assert_eq!(garden_detail(&growth_only), "2 minutes");
        let neither = crate::companion_data::Food::default();
        assert_eq!(garden_detail(&neither), "");
    }

    #[test]
    fn garden_badges_show_only_available_food_and_water() {
        let both = crate::companion_data::Food {
            food: Some(10.),
            water: Some(-5.),
            ..Default::default()
        };
        assert_eq!(
            garden_nutrition_badges(&both),
            vec![("Food", 10.), ("Water", -5.)]
        );
        let food_only = crate::companion_data::Food {
            food: Some(10.),
            ..Default::default()
        };
        assert_eq!(garden_nutrition_badges(&food_only), vec![("Food", 10.)]);
        let water_only = crate::companion_data::Food {
            water: Some(5.),
            ..Default::default()
        };
        assert_eq!(garden_nutrition_badges(&water_only), vec![("Water", 5.)]);
        assert!(garden_nutrition_badges(&crate::companion_data::Food::default()).is_empty());
    }

    #[test]
    fn on_use_and_growth_variants_are_regular_known_only_rows() {
        let known = crate::companion_data::Food {
            tech: "Known".into(),
            food: Some(10.),
            stomach_volume: Some(2.5),
            remove_on_use: Some(false),
            growth_variants: vec![120., 240.],
            ..Default::default()
        };
        for mode in [0, 1] {
            let rows = food_detail_rows(&known, mode);
            assert!(
                !rows.iter().any(|(label, _)| *label == "Stomach Volume"),
                "mode {mode} rows: {rows:?}"
            );
            for expected in [
                ("On Use", "Kept"),
                ("Growth Variants", "2 minutes, 4 minutes"),
            ] {
                assert_eq!(
                    rows.iter()
                        .filter(|(label, value)| *label == expected.0 && value == expected.1)
                        .count(),
                    1,
                    "mode {mode} rows: {rows:?}"
                );
            }
        }
        // Unavailable in both tools: no row, no dash/Unknown.
        let unknown = crate::companion_data::Food {
            tech: "Unknown".into(),
            food: Some(10.),
            growth_variants: vec![120.],
            ..Default::default()
        };
        for mode in [0, 1] {
            let rows = food_detail_rows(&unknown, mode);
            assert!(
                !rows
                    .iter()
                    .any(|(label, _)| matches!(*label, "On Use" | "Growth Variants")),
                "mode {mode} rows: {rows:?}"
            );
        }
    }
    #[test]
    fn planting_material_uses_serialized_plant_identity() {
        let seed = crate::companion_data::Food {
            tech: "Seed".into(),
            plant_tech: Some("WildPlant".into()),
            ..Default::default()
        };
        assert_eq!(map_tech(&seed), "WildPlant");
        let cutting = crate::companion_data::Food {
            tech: "Cutting".into(),
            map_tech: Some("WorldCluster".into()),
            plant_tech: Some("IndividualPlant".into()),
            ..Default::default()
        };
        assert_eq!(map_tech(&cutting), "WorldCluster");
        let cooked = crate::companion_data::Food {
            tech: "CookedFish".into(),
            ..Default::default()
        };
        assert_eq!(map_tech(&cooked), "CookedFish");
    }
}
