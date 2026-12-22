use super::*;
#[derive(Clone)]
struct Row {
    id: String,
    title: String,
    display: String,
    category: String,
    obtained: Option<bool>,
    position: Option<[f32; 3]>,
    tech: Option<String>,
    manual: bool,
}
impl Dashboard {
    pub(super) fn completion_ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        rules: &crate::planning::Data,
        save: Option<&Value>,
        action: &mut Option<Action>,
    ) {
        crate::ui_polish::button_group(ui, |ui| {
            for group in [
                "PDA Entries",
                "Blueprints",
                "Story & radio",
                "PDAs",
                "Data Boxes",
            ] {
                ui.selectable_value(&mut self.completion_group, group.into(), group);
            }
        });
        if save.is_none() {
            ui.weak("Load a save for recorded progress, or mark items manually.");
        }
        if matches!(self.completion_group.as_str(), "PDA Entries" | "Blueprints") {
            ui.checkbox(&mut self.include_unknown,"Include Unverified Entries").on_hover_text("Includes database records without a recovered unlock route or active crafting recipe. Some may be unused.");
        }
        let group = self.completion_group.clone();
        // Save membership sets built once, instead of a linear scan
        // of the save arrays for every row on every frame.
        let save_set = |key: &str| -> std::collections::HashSet<String> {
            save.and_then(|s| s[key].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        };
        let encyclopedia = save_set("encyclopedia");
        let completed = save_set("completed_goals");
        let pda_log = save_set("pda_log");
        let known_ids = crate::planning::Data::known_ids(save);
        let mut rows = Vec::new();
        match group.as_str() {
            "PDA Entries" => {
                for e in &data.entries {
                    let id = label(e, "id");
                    let recorded = encyclopedia.contains(&id.to_lowercase());
                    if !self.include_unknown && !recorded && !data.acquisition.contains(&id) {
                        continue;
                    }
                    rows.push(Row {
                        id: format!("entry:{id}"),
                        title: label(e, "title"),
                        display: if let Some(tech) = id.strip_prefix("tech:") {
                            rules.display_name(tech)
                        } else {
                            crate::identifiers::id_label(&label(e, "title"), &id)
                        },
                        category: e["category"]
                            .as_array()
                            .map(|v| {
                                v.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(" › ")
                            })
                            .unwrap_or_default(),
                        obtained: if data.default_entries.contains(&id) {
                            Some(true)
                        } else {
                            save.map(|_| recorded)
                        },
                        position: None,
                        tech: None,
                        manual: false,
                    });
                }
            }
            "Blueprints" => {
                for tech in rules
                    .blueprints
                    .keys()
                    .chain(rules.default_blueprints.iter())
                    .collect::<BTreeSet<_>>()
                {
                    if !self.include_unknown && !data.craftable.contains(tech) {
                        continue;
                    }
                    rows.push(Row {
                        id: format!("blueprint:{tech}"),
                        title: rules.name(tech).into(),
                        display: rules.display_name(tech),
                        category: "Blueprints".into(),
                        obtained: if rules.known_with(&known_ids, tech) {
                            Some(true)
                        } else {
                            save.map(|_| false)
                        },
                        position: None,
                        tech: Some(tech.clone()),
                        manual: false,
                    });
                }
            }
            "Story & radio" => {
                for e in &data.events {
                    let category = label(e, "category");
                    if !matches!(category.as_str(), "Story" | "Radio" | "Contacts") {
                        continue;
                    }
                    let id = label(e, "id");
                    let title = crate::format::event_display_title(
                        &id,
                        &label(e, "title"),
                        e["message"].as_str().unwrap_or_default(),
                    );
                    rows.push(Row {
                        id: format!("event:{id}"),
                        display: crate::identifiers::id_label(&title, &id),
                        title,
                        category: category.clone(),
                        obtained: save.map(|_| {
                            let lower = id.to_lowercase();
                            (category != "Radio" && completed.contains(&lower))
                                || completed.contains(&format!("onplay{lower}"))
                                || pda_log.contains(&lower)
                        }),
                        position: None,
                        tech: None,
                        manual: false,
                    });
                }
            }
            _ => {
                let kind = if group == "PDAs" { "PDA" } else { "DataBox" };
                for site in data.sites.iter().filter(|s| s["kind"] == kind) {
                    let id = label(site, "id");
                    let log = site["properties"]["Story log key"].as_str();
                    let obtained = if kind == "PDA" {
                        save.zip(log)
                            .map(|(_, key)| pda_log.contains(&key.to_lowercase()))
                    } else {
                        None
                    };
                    rows.push(Row {
                        id: format!("site:{id}"),
                        title: label(site, "name"),
                        display: crate::identifiers::id_label(
                            &label(site, "name"),
                            if id.is_empty() {
                                label(site, "prefab")
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or_default()
                                    .trim_end_matches(".prefab")
                            } else {
                                &id
                            },
                        ),
                        category: group.clone(),
                        obtained,
                        position: point(site, "position_xyz"),
                        tech: None,
                        manual: false,
                    });
                }
            }
        }
        let prefix = save.and_then(|s| s["folder"].as_str()).unwrap_or("manual");
        for row in &mut rows {
            row.manual = self.manual.contains(&format!("{prefix}|{}", row.id));
        }
        if rows.is_empty() {
            if !self.include_unknown
                && ((group == "PDA Entries" && !data.entries.is_empty())
                    || (group == "Blueprints" && !rules.blueprints.is_empty()))
            {
                ui.weak("No verified routes are available. Include unverified entries or import Encyclopedia statistics and crafting recipes.");
                return;
            }
            Self::import_hint(
                ui,
                "Import this reference data to start tracking.",
                match group.as_str() {
                    "PDA Entries" => "encyclopedia-entries",
                    "Blueprints" => "planning",
                    "Story & radio" => "event-entries",
                    _ => "sites",
                },
                action,
            );
            return;
        }
        let recorded = rows.iter().filter(|r| r.obtained == Some(true)).count();
        let marked = rows
            .iter()
            .filter(|r| r.manual && r.obtained != Some(true))
            .count();
        let done = recorded + marked;
        let total = rows.len();
        metrics(
            ui,
            &[
                ("Recorded", recorded.to_string()),
                ("Manually Marked", marked.to_string()),
                ("Remaining", (total - done).to_string()),
            ],
        );
        crate::ui_polish::bar_row_fill(
            ui,
            None,
            Some(done as f32 / total.max(1) as f32),
            &format!("{done} / {total}"),
            crate::ui_polish::BAR_HEIGHT,
            Some(ACCENT()),
        );
        ui.horizontal(|ui|{ui.checkbox(&mut self.only_missing,"Show Remaining Only");if group=="Data Boxes"{ui.weak("Visited checkmarks are manual; an unlocked blueprint does not prove a particular box was opened.");}});
        self.search(ui, "Search progress…");
        let query = crate::ui_polish::normalised_query(&self.search);
        let searching = !query.is_empty();
        let mut categories = std::collections::BTreeMap::<String, Vec<Row>>::new();
        let mut shown = 0usize;
        for row in rows {
            if (!self.only_missing || !(row.obtained == Some(true) || row.manual))
                && (query.is_empty()
                    || format!("{} {} {} {}", row.title, row.display, row.id, row.category)
                        .to_lowercase()
                        .contains(&query))
            {
                shown += 1;
                categories
                    .entry(row.category.clone())
                    .or_default()
                    .push(row);
            }
        }
        for rows in categories.values_mut() {
            rows.sort_by_cached_key(|a| a.title.to_lowercase());
        }
        ui.horizontal(|ui| {
            ui.weak(format!(
                "{} of {} shown",
                crate::format::grouped(shown),
                crate::format::grouped(total)
            ));
        });
        // Expand/Collapse all for the category groups. While searching,
        // matching groups are forced open; the closed set is untouched,
        // so clearing the search restores the previous state exactly.
        let mut expand_all = None;
        ui.horizontal(|ui| {
            crate::ui_polish::expand_collapse_all_enabled(ui, &mut expand_all, !searching);
            ui.add_space(crate::ui_polish::SPACE_MD);
            ui.colored_label(GREEN(), "Recorded");
            ui.colored_label(GOLD(), "Marked");
            ui.label("Remaining");
        });
        if let Some(open) = expand_all {
            for category in categories.keys() {
                let key = format!("{group}|{category}");
                if open {
                    self.completion_closed.remove(&key);
                } else {
                    self.completion_closed.insert(key);
                }
            }
        }
        crate::ui_polish::central_scroll(ui, "completion-list", |ui| {
            for (category, rows) in categories {
                let key = format!("{group}|{category}");
                let open = searching || !self.completion_closed.contains(&key);
                let header = egui::CollapsingHeader::new(&category)
                    .id_salt(("completion", &group, &category))
                    .open(Some(open))
                    .show(ui, |ui| {
                        for row in rows {
                            ui.horizontal_top(|ui| {
                                let row_key = format!("{prefix}|{}", row.id);
                                let recorded = row.obtained == Some(true);
                                let mut checked = row.manual || recorded;
                                // Recorded rows are done: green, and the
                                // checkbox cannot un-record them.
                                let checkbox = ui
                                    .add_enabled(!recorded, egui::Checkbox::new(&mut checked, ""));
                                if recorded {
                                    checkbox.on_disabled_hover_text(
                                        "Recorded in your save; this cannot be unchecked here.",
                                    );
                                } else if checkbox.on_hover_text("Mark as done manually").changed()
                                {
                                    if checked {
                                        self.manual.insert(row_key.clone());
                                    } else {
                                        self.manual.remove(&row_key);
                                    }
                                    if let Err(e) = crate::persistence::write_json(
                                        &self.manual_path,
                                        &self.manual,
                                    ) {
                                        self.status = Some(format!("Cannot save checkmarks: {e}"));
                                    }
                                }
                                // Title click toggles the manual mark too.
                                // Measured reserve (Map only) so the
                                // title wraps instead of truncating when enabled.
                                // Status is shown by title colour and
                                // explained once in the legend above.
                                let reserved = if row.position.is_some() || row.tech.is_some() {
                                    crate::ui_polish::small_button_width(ui, "Map")
                                        + ui.spacing().item_spacing.x
                                } else {
                                    0.0
                                };
                                let title_color = if recorded {
                                    GREEN()
                                } else if row.manual {
                                    GOLD()
                                } else {
                                    ui.visuals().text_color()
                                };
                                let title_width = (ui.available_width() - reserved).max(60.0);
                                let title = crate::ui_polish::list_label(
                                    ui,
                                    title_width,
                                    RichText::new(&row.display).color(title_color),
                                    &row.display,
                                );
                                if recorded {
                                    title.on_hover_text(format!(
                                        "{}\nRecorded in your save.",
                                        row.display
                                    ));
                                } else if title
                                    .on_hover_text(format!(
                                        "{}\nClick to mark done manually",
                                        row.display
                                    ))
                                    .clicked()
                                {
                                    if row.manual {
                                        self.manual.remove(&row_key);
                                    } else {
                                        self.manual.insert(row_key.clone());
                                    }
                                    if let Err(e) = crate::persistence::write_json(
                                        &self.manual_path,
                                        &self.manual,
                                    ) {
                                        self.status = Some(format!("Cannot save checkmarks: {e}"));
                                    }
                                }
                                // Bound the right-aligned Map control
                                // to the row height: an unbounded
                                // right-to-left layout inside the
                                // scroll area inherits the full
                                // content height.
                                let row_height = crate::ui_polish::list_label_height(
                                    ui,
                                    RichText::new(&row.display),
                                    title_width,
                                );
                                ui.allocate_ui_with_layout(
                                    egui::vec2(ui.available_width(), row_height),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if (row.position.is_some() || row.tech.is_some())
                                            && ui
                                                .small_button("Map")
                                                .on_hover_text("Find on Map")
                                                .clicked()
                                        {
                                            *action = Some(Action::Map {
                                                tech: row.tech.clone(),
                                                position: row.position,
                                            });
                                        }
                                    },
                                );
                            });
                        }
                    });
                if header.header_response.clicked() && !searching {
                    if open {
                        self.completion_closed.insert(key);
                    } else {
                        self.completion_closed.remove(&key);
                    }
                }
            }
        });
    }
}
pub(super) fn point(value: &Value, key: &str) -> Option<[f32; 3]> {
    let p = value[key].as_array()?;
    if p.len() != 3 {
        return None;
    }
    let p = [
        p[0].as_f64()? as f32,
        p[1].as_f64()? as f32,
        p[2].as_f64()? as f32,
    ];
    p.iter().all(|v| v.is_finite()).then_some(p)
}
