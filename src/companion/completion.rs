use super::*;
use crate::ui_polish::HoverTextOnce as _;
#[derive(Clone)]
enum Nav {
    Entry(String),
    Blueprint(String),
    Event(String),
}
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
    /// Marked visited in the shared Map visited store (PDAs and
    /// Data Boxes only).
    visited: bool,
    /// Key in the Map visited store for this row, when it has one.
    visit_key: Option<String>,
    nav: Option<Nav>,
}
/// Bucket for an event row: its normal category. Placeholder
/// metadata is internal only, so a placeholder radio entry counts
/// in the ordinary Radio bucket with no separate bucket or tag.
fn event_bucket(event: &Value) -> String {
    let category = label(event, "category");
    if category.is_empty() {
        "Other".to_owned()
    } else {
        category
    }
}
impl Dashboard {
    #[allow(clippy::too_many_arguments)] // UI entry point mirroring caller state
    pub(super) fn completion_ui(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        data: &Knowledge,
        rules: &crate::planning::Data,
        save: Option<&Value>,
        atlas: Option<&mut crate::Atlas>,
        action: &mut Option<Action>,
    ) {
        crate::ui_polish::button_group(ui, |ui| {
            for group in ["PDA Entries", "Blueprints", "Events", "PDAs", "Data Boxes"] {
                ui.selectable_value(&mut self.completion_group, group.into(), group);
            }
        });
        if save.is_none() {
            ui.weak("Load a save for recorded progress, or mark items manually.");
        }
        let group = self.completion_group.clone();
        // Each group gates on its own import section only, so a
        // failed source never presents as empty-but-available and
        // never closes the sibling groups.
        let gate_key = match group.as_str() {
            "PDA Entries" => "encyclopedia-entries",
            "Blueprints" => "blueprint-rules",
            "Events" => "event-entries",
            _ => "sites",
        };
        if crate::import_failures::failed_for_data(root, gate_key) {
            crate::ui_polish::heading(ui, format!("{group} – Failed Import"));
            ui.label("Failed Import – import again to use this section.");
            if ui.button("Import").clicked() {
                *action = Some(Action::Import(gate_key));
            }
            return;
        }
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
        let completed = save_set("completed_goals");
        let pda_log = save_set("pda_log");
        let known_ids = crate::planning::Data::known_ids(save);
        // The same obtained records Encyclopedia checks: PDA
        // dictionary, known/scanned/analyzed tech, inventory and
        // alias TechTypes.
        let entry_records = save.map(crate::encyclopedia::SaveEntryRecords::build);
        // Visited state is the Map's store. With the Map loaded its
        // own set is authoritative (including placement-alias
        // keys); without it, visited.json is read and written
        // directly, and the Map migrates site keys to placement
        // keys when it next loads.
        let site_group = matches!(group.as_str(), "PDAs" | "Data Boxes");
        if site_group && atlas.is_none() && self.visited_fallback.is_none() {
            self.visited_fallback = Some(crate::persistence::load_state(
                &self.visited_path,
                BTreeSet::new(),
            ));
        }
        let visit_keys: std::collections::BTreeMap<String, String> = atlas
            .as_deref()
            .map(|atlas| {
                atlas
                    .overlays
                    .sites
                    .iter()
                    .map(|site| (site.id.clone(), site.visit_key()))
                    .collect()
            })
            .unwrap_or_default();
        let visited_contains = |key: &str| -> bool {
            match &atlas {
                Some(atlas) => atlas.visited.contains(key),
                None => self
                    .visited_fallback
                    .as_ref()
                    .is_some_and(|visited| visited.contains(key)),
            }
        };
        let mut rows = Vec::new();
        match group.as_str() {
            "PDA Entries" => {
                for e in &data.entries {
                    let id = label(e, "id");
                    let title = label(e, "title");
                    rows.push(Row {
                        id: format!("entry:{id}"),
                        display: if let Some(tech) = id.strip_prefix("tech:") {
                            rules.display_name(tech)
                        } else {
                            crate::identifiers::id_label(&title, &id)
                        },
                        category: e["category"]
                            .as_array()
                            .map(|v| {
                                v.iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(": ")
                            })
                            .filter(|category| !category.is_empty())
                            .unwrap_or_else(|| "Other".into()),
                        obtained: if data.default_entries.contains(&id) {
                            Some(true)
                        } else {
                            entry_records.as_ref().map(|records| {
                                records.obtained(
                                    &id,
                                    &title,
                                    data.entry_techtypes
                                        .get(&id)
                                        .map(Vec::as_slice)
                                        .unwrap_or_default(),
                                )
                            })
                        },
                        position: None,
                        tech: None,
                        manual: false,
                        visited: false,
                        visit_key: None,
                        nav: Some(Nav::Entry(id)),
                        title,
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
                    // Partial fragment progress is not obtained,
                    // but it is progress: show it on the row
                    // instead of a bare not-obtained state.
                    let (state, progress) = rules.unlock_state(save, tech);
                    let display = match progress {
                        Some((done, required)) if required > 0 && done > 0 && state == "Locked" => {
                            format!(
                                "{} \u{2013} {done} of {required} Scans",
                                rules.display_name(tech)
                            )
                        }
                        _ => rules.display_name(tech),
                    };
                    rows.push(Row {
                        id: format!("blueprint:{tech}"),
                        title: rules.name(tech).into(),
                        display,
                        category: "Blueprints".into(),
                        obtained: if rules.known_with(&known_ids, tech) {
                            Some(true)
                        } else {
                            save.map(|_| false)
                        },
                        position: None,
                        tech: Some(tech.clone()),
                        manual: false,
                        visited: false,
                        visit_key: None,
                        nav: Some(Nav::Blueprint(tech.clone())),
                    });
                }
            }
            "Events" => {
                for e in &data.events {
                    let category = label(e, "category");
                    let id = label(e, "id");
                    let title = crate::format::event_display_title(
                        &id,
                        &label(e, "title"),
                        e["message"].as_str().unwrap_or_default(),
                    );
                    rows.push(Row {
                        id: format!("event:{id}"),
                        display: crate::identifiers::id_label(&title, &id),
                        category: event_bucket(e),
                        obtained: save.map(|_| {
                            let lower = id.to_lowercase();
                            // Radio goals complete via OnPlay<key>;
                            // the goal key itself completing only
                            // queues the message. Use the imported
                            // goal_type when present, category only
                            // as the older-import fallback.
                            let is_radio = match e["goal_type"].as_i64() {
                                Some(goal_type) => goal_type == 1,
                                None => category == "Radio",
                            };
                            (!is_radio && completed.contains(&lower))
                                || completed.contains(&format!("onplay{lower}"))
                                || pda_log.contains(&lower)
                        }),
                        position: None,
                        tech: None,
                        manual: false,
                        visited: false,
                        visit_key: None,
                        nav: Some(Nav::Event(id)),
                        title,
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
                    let title = label(site, "name");
                    let prefab = label(site, "prefab");
                    let internal = if id.is_empty() {
                        prefab
                            .rsplit('/')
                            .next()
                            .unwrap_or_default()
                            .trim_end_matches(".prefab")
                    } else {
                        &id
                    };
                    let visit_key = visit_keys
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| format!("site:{id}"));
                    let visited = visited_contains(&visit_key);
                    rows.push(Row {
                        id: format!("site:{id}"),
                        display: crate::identifiers::id_label(&title, internal),
                        title,
                        category: group.clone(),
                        obtained,
                        position: point(site, "position_xyz"),
                        tech: None,
                        manual: false,
                        visited,
                        visit_key: Some(visit_key),
                        nav: None,
                    });
                }
            }
        }
        let prefix = save.and_then(|s| s["folder"].as_str()).unwrap_or("manual");
        for row in &mut rows {
            row.manual = self.manual.contains(&format!("{prefix}|{}", row.id));
        }
        if rows.is_empty() {
            Self::import_hint(
                ui,
                "Import this reference data to start tracking.",
                gate_key,
                action,
            );
            return;
        }
        // The denominator is every imported record in the group,
        // placeholder-metadata and unverified records included in
        // their normal category, until reachability can prove which
        // ones are truly unreachable.
        let recorded = rows.iter().filter(|r| r.obtained == Some(true)).count();
        let marked = rows
            .iter()
            .filter(|r| (r.manual || r.visited) && r.obtained != Some(true))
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
            crate::ui_polish::standard_bar_height(ui),
            Some(ACCENT()),
        );
        ui.weak("100% may not be possible.");
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.only_missing, "Show Remaining Only");
        });
        self.search(ui, "Search progress…");
        let query = crate::ui_polish::normalised_query(&self.search);
        let searching = !query.is_empty();
        let mut categories = std::collections::BTreeMap::<String, Vec<Row>>::new();
        let mut shown = 0usize;
        for row in rows {
            if (!self.only_missing || !(row.obtained == Some(true) || row.manual || row.visited))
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
        // Visited toggles are collected and applied after the list
        // renders, so the row closure never borrows the Map.
        let mut visited_toggles: Vec<(String, bool)> = Vec::new();
        crate::ui_polish::central_scroll(ui, "completion-list", |ui| {
            for (category, rows) in categories {
                let key = format!("{group}|{category}");
                let open = searching || !self.completion_closed.contains(&key);
                let header = crate::ui_polish::collapsing_header(ui, &category)
                    .id_salt(("completion", &group, &category))
                    .open(Some(open))
                    .show(ui, |ui| {
                        for row in rows {
                            let mut toggle = false;
                            ui.horizontal_top(|ui| {
                                let recorded = row.obtained == Some(true);
                                let marked = row.manual || row.visited;
                                let mut checked = marked || recorded;
                                // Recorded rows are done: green, and the
                                // checkbox cannot un-record them.
                                let checkbox = ui
                                    .add_enabled(!recorded, egui::Checkbox::new(&mut checked, ""));
                                if recorded {
                                    checkbox.disabled_hover_text_once(
                                        "Recorded in your save; this cannot be unchecked here.",
                                    );
                                } else if checkbox
                                    .hover_text_once(if row.visit_key.is_some() {
                                        "Mark visited, synced with the Map"
                                    } else {
                                        "Mark as done manually"
                                    })
                                    .changed()
                                {
                                    toggle = true;
                                }
                                // Title click toggles the mark too.
                                // Measured reserve (Open/Map buttons)
                                // so the title wraps instead of
                                // truncating. Status is shown by title
                                // colour and explained once in the
                                // legend above.
                                let mut buttons: Vec<&str> = Vec::new();
                                if row.nav.is_some() {
                                    buttons.push("Open");
                                }
                                if row.position.is_some() || row.tech.is_some() {
                                    buttons.push("Map");
                                }
                                let reserved = buttons
                                    .iter()
                                    .map(|label| {
                                        crate::ui_polish::small_button_width(ui, label)
                                            + ui.spacing().item_spacing.x
                                    })
                                    .sum::<f32>();
                                let title_color = if recorded {
                                    GREEN()
                                } else if marked {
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
                                    title.hover_text_once(format!(
                                        "{}\nRecorded in your save.",
                                        row.display
                                    ));
                                } else if title
                                    .hover_text_once(format!(
                                        "{}\nClick to mark done manually",
                                        row.display
                                    ))
                                    .clicked()
                                {
                                    toggle = true;
                                }
                                // Bound the right-aligned controls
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
                                                .hover_text_once("Find on Map")
                                                .clicked()
                                        {
                                            *action = Some(Action::Map {
                                                tech: row.tech.clone(),
                                                position: row.position,
                                            });
                                        }
                                        if let Some(nav) = &row.nav
                                            && ui
                                                .small_button("Open")
                                                .hover_text_once(match nav {
                                                    Nav::Entry(_) => "Open in Encyclopedia",
                                                    Nav::Blueprint(_) => "Open in Blueprints",
                                                    Nav::Event(_) => "Open in Events",
                                                })
                                                .clicked()
                                        {
                                            *action = Some(match nav {
                                                Nav::Entry(id) => Action::Entry(id.clone()),
                                                Nav::Blueprint(tech) => {
                                                    Action::Blueprint(tech.clone())
                                                }
                                                Nav::Event(id) => Action::Event(id.clone()),
                                            });
                                        }
                                    },
                                );
                            });
                            if toggle {
                                let row_key = format!("{prefix}|{}", row.id);
                                if row.manual || row.visited {
                                    // Unmark everywhere the mark
                                    // could live: the per-save
                                    // manual set and the shared
                                    // visited store.
                                    if self.manual.remove(&row_key)
                                        && let Err(e) = crate::persistence::write_json(
                                            &self.manual_path,
                                            &self.manual,
                                        )
                                    {
                                        self.status.set(format!("Cannot save checkmarks: {e}"));
                                    }
                                    if let Some(visit_key) = &row.visit_key {
                                        visited_toggles.push((visit_key.clone(), false));
                                    }
                                } else if let Some(visit_key) = &row.visit_key {
                                    visited_toggles.push((visit_key.clone(), true));
                                } else {
                                    self.manual.insert(row_key);
                                    if let Err(e) = crate::persistence::write_json(
                                        &self.manual_path,
                                        &self.manual,
                                    ) {
                                        self.status.set(format!("Cannot save checkmarks: {e}"));
                                    }
                                }
                            }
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
        if !visited_toggles.is_empty() {
            match atlas {
                // The Map persists its visited set on exit, the
                // same as toggles made on the Map itself.
                Some(atlas) => {
                    for (key, visited) in visited_toggles {
                        if visited {
                            atlas.visited.insert(key);
                        } else {
                            atlas.visited.remove(&key);
                        }
                    }
                }
                None => {
                    let fallback = self.visited_fallback.get_or_insert_with(|| {
                        crate::persistence::load_state(&self.visited_path, BTreeSet::new())
                    });
                    for (key, visited) in visited_toggles {
                        if visited {
                            fallback.insert(key);
                        } else {
                            fallback.remove(&key);
                        }
                    }
                    if let Err(e) = crate::persistence::write_json(&self.visited_path, fallback) {
                        self.status
                            .set(format!("Cannot save visited checkmarks: {e}"));
                    }
                }
            }
        }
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
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn placeholder_events_merge_into_normal_bucket() {
        assert_eq!(
            event_bucket(&serde_json::json!({"category":"Story","title":"Repair"})),
            "Story"
        );
        // Internal placeholder metadata (and an older import's
        // appended title suffix) creates no separate bucket.
        assert_eq!(
            event_bucket(
                &serde_json::json!({"category":"Radio","title":"Test Radio1","placeholder":true})
            ),
            "Radio"
        );
        assert_eq!(
            event_bucket(
                &serde_json::json!({"category":"Radio","title":"Test Radio1 (Placeholder)","placeholder":true})
            ),
            "Radio"
        );
        assert_eq!(
            event_bucket(&serde_json::json!({"title":"World event"})),
            "Other"
        );
    }
}
