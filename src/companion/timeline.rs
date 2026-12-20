//! Prerequisite groups remain separate: alternative triggers must never be
//! flattened into a fictitious all-required quest chain.
use super::*;
/// Each route is an alternative; keys inside a route are all required.
/// Older event imports remain usable until the player refreshes their data.
fn routes(event: &Value) -> Vec<Vec<String>> {
    if let Some(routes) = event["routes"].as_array() {
        return routes
            .iter()
            .filter_map(|r| r["required"].as_array())
            .map(|keys| {
                keys.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .collect();
    }
    event["conditions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|c| {
            let rest = c
                .strip_prefix("All prerequisite story goals completed: ")
                .or_else(|| c.strip_prefix("StoryGoalCustomEventHandler SunbeamGoal trigger: "))
                .or_else(|| c.strip_prefix("Listen to radio message "))?;
            Some(
                rest.split(". Then")
                    .next()
                    .unwrap_or(rest)
                    .trim_end_matches('.')
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect(),
            )
        })
        .collect()
}
/// Playback keys navigate to the radio entry, without changing saved-state checks.
fn display_id(data: &Knowledge, id: &str) -> String {
    id.strip_prefix("OnPlay")
        .filter(|key| data.events.iter().any(|e| e["id"] == *key))
        .unwrap_or(id)
        .to_owned()
}
fn earlier_steps(data: &Knowledge, selected: &str) -> Vec<String> {
    fn visit(data: &Knowledge, id: &str, seen: &mut BTreeSet<String>, out: &mut Vec<String>) {
        if seen.len() >= 64 || !seen.insert(id.to_owned()) {
            return;
        }
        let Some(event) = data.events.iter().find(|e| e["id"] == id) else {
            return;
        };
        for key in prerequisites(event) {
            let key = display_id(data, &key);
            if !seen.contains(&key) {
                visit(data, &key, seen, out);
                out.push(key);
            }
        }
    }
    let mut out = vec![];
    visit(data, selected, &mut BTreeSet::new(), &mut out);
    out
}
fn prerequisites(event: &Value) -> Vec<String> {
    routes(event)
        .into_iter()
        .flatten()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
fn complete(save: Option<&Value>, id: &str) -> bool {
    save.is_some_and(|s| {
        crate::saves::contains(s, "completed_goals", id)
            || crate::saves::contains(s, "completed_goals", &format!("OnPlay{id}"))
            || crate::saves::contains(s, "pda_log", id)
    })
}
fn event_complete(save: Option<&Value>, event: &Value) -> bool {
    let id = label(event, "id");
    if event["category"] == "Radio" {
        save.is_some_and(|s| {
            crate::saves::contains(s, "completed_goals", &format!("OnPlay{id}"))
                || crate::saves::contains(s, "pda_log", &id)
        })
    } else {
        complete(save, &id)
    }
}
fn title(data: &Knowledge, id: &str) -> String {
    if let Some(radio) = id.strip_prefix("OnPlay") {
        return format!("Listen to {}", title(data, radio));
    }
    let Some(event) = data.events.iter().find(|e| e["id"] == id) else {
        return pretty(id);
    };
    let name = label(event, "title");
    if event["category"] == "Radio"
        && name.starts_with("Radio ")
        && let Some(rest) = event["message"]
            .as_str()
            .and_then(|s| s.split_once("This is ").map(|(_, v)| v))
    {
        let speaker = rest
            .split(" from ")
            .next()
            .unwrap_or(rest)
            .split([',', '.', '!', '\n'])
            .next()
            .unwrap_or("")
            .trim();
        if !speaker.is_empty() && speaker.len() < 55 {
            return format!("Radio call: {speaker}");
        }
    }
    name
}
fn delay(condition: &str) -> Option<f64> {
    condition
        .split("schedule after ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}
fn condition_name(data: &Knowledge, condition: &str) -> String {
    if let Some(rest) = condition
        .strip_prefix("All prerequisite story goals completed: ")
        .or_else(|| condition.strip_prefix("StoryGoalCustomEventHandler SunbeamGoal trigger: "))
    {
        let group = rest
            .split(". Then")
            .next()
            .unwrap_or(rest)
            .trim_end_matches('.');
        return group
            .split(',')
            .map(str::trim)
            .map(|id| title(data, id))
            .collect::<Vec<_>>()
            .join(" + ");
    }
    if let Some(rest) = condition.strip_prefix("Add ")
        && let Some((item, _)) = rest.split_once(" to inventory")
    {
        return format!("Acquire {}", pretty(item));
    }
    condition
        .split(". Then")
        .next()
        .unwrap_or(condition)
        .replace("game-time seconds", "seconds")
        .replace("TechType", "item")
}
fn effect_name(data: &Knowledge, rules: &crate::planning::Data, text: &str) -> String {
    if text.starts_with("Radio goal:") {
        return "Makes this radio message available.".into();
    }
    if let Some(id) = text
        .strip_prefix("Add encyclopedia entry ")
        .map(|s| s.trim_end_matches('.'))
    {
        return format!(
            "Adds PDA entry: {}",
            data.entries
                .iter()
                .find(|e| e["id"] == id)
                .map(|e| label(e, "title"))
                .unwrap_or_else(|| pretty(id))
        );
    }
    if let Some(tech) = text
        .strip_prefix("Make blueprint available: ")
        .map(|s| s.trim_end_matches('.'))
    {
        return format!("Unlocks {}", rules.name(tech));
    }
    if let Some(tech) = text
        .strip_prefix("Add scanner blueprint progress/unlockable: ")
        .map(|s| s.trim_end_matches('.'))
    {
        return format!("Adds blueprint progress: {}", rules.name(tech));
    }
    text.replace("TechType", "item")
}
impl Dashboard {
    pub(super) fn timeline_ui(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        save: Option<&Value>,
        action: &mut Option<Action>,
    ) {
        if data.events.is_empty() {
            Self::import_hint(
                ui,
                "Import events to explore progression routes.",
                "event-entries",
                action,
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (key, name) in [
                ("", "All"),
                ("Radio", "Radio"),
                ("Story", "Story"),
                ("Contacts", "Contacts"),
            ] {
                ui.selectable_value(&mut self.event_filter, key.into(), name);
            }
        });
        self.search(ui, "Search events…");
        let rows = data
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e["category"].as_str(),
                    Some("Story" | "Radio" | "Contacts" | "World")
                ) && (self.event_filter.is_empty() || e["category"] == self.event_filter)
                    && title(data, e["id"].as_str().unwrap_or(""))
                        .to_lowercase()
                        .contains(&crate::ui_polish::normalised_query(&self.search))
            })
            .collect::<Vec<_>>();
        ui.weak(format!("{} matching events, in story order", rows.len()));
        if self.selected.is_empty()
            && let Some(e) = rows.first()
        {
            self.selected = label(e, "id");
        }
        if save.is_none() {
            ui.weak("Load a save to see your current progress.");
        }
        let stat = |n: usize| {
            if save.is_some() {
                n.to_string()
            } else {
                "—".into()
            }
        };
        metrics(
            ui,
            &[
                (
                    "Recorded Goals",
                    stat(
                        data.events
                            .iter()
                            .filter(|e| event_complete(save, e))
                            .count(),
                    ),
                ),
                (
                    "Scheduled",
                    stat(
                        save.and_then(|s| s["scheduled"].as_array())
                            .map(Vec::len)
                            .unwrap_or(0),
                    ),
                ),
                (
                    "Radio queue",
                    stat(
                        save.and_then(|s| s["pending_radio"].as_array())
                            .map(Vec::len)
                            .unwrap_or(0),
                    ),
                ),
            ],
        );
        let list_width = crate::ui_polish::list_split_width(ui);
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(list_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    crate::ui_polish::bounded_list_scroll(ui, "timeline-list", None, |ui| {
                        for event in rows {
                            let id = label(event, "id");
                            let color = if event_complete(save, event) {
                                GREEN
                            } else {
                                ui.visuals().text_color()
                            };
                            if crate::ui_polish::selectable_row(
                                ui,
                                self.selected == id,
                                RichText::new(title(data, &id)).color(color),
                                &title(data, &id),
                            )
                            .clicked()
                            {
                                self.selected = id;
                            }
                        }
                    });
                },
            );
            ui.separator();
            ui.vertical(|ui| {
                crate::ui_polish::central_scroll(ui, "timeline-detail", |ui| {
                    let Some(event) = data.events.iter().find(|e| e["id"] == self.selected) else {
                        crate::ui_polish::empty_detail_state(ui, "Select an event.");
                        return;
                    };
                    let rules = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
                    ui.heading(title(data, &self.selected));
                    if let Some(save) = save {
                        badge(
                            ui,
                            crate::saves::event_status(save, &self.selected),
                            if event_complete(Some(save), event) {
                                GREEN
                            } else {
                                GOLD
                            },
                        );
                    }
                    let conditions = event["conditions"].as_array().cloned().unwrap_or_default();
                    let alternative = event["trigger"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("Alternative routes"));
                    let next = data
                        .events
                        .iter()
                        .filter(|e| {
                            !label(e, "id").starts_with("OnPlay")
                                && prerequisites(e)
                                    .iter()
                                    .any(|key| display_id(data, key) == self.selected)
                        })
                        .map(|e| label(e, "id"))
                        .collect::<Vec<_>>();
                    self.progression_diagram(ui, data, save, &conditions, &next);
                    let earlier = earlier_steps(data, &self.selected);
                    if !earlier.is_empty() {
                        egui::CollapsingHeader::new("Earlier connections")
                            .default_open(true)
                            .show(ui, |ui| {
                                for (index, id) in earlier.iter().enumerate() {
                                    ui.horizontal(|ui| {
                                        let done = data
                                            .events
                                            .iter()
                                            .find(|e| e["id"] == *id)
                                            .is_some_and(|e| event_complete(save, e));
                                        badge(
                                            ui,
                                            &format!("{}", index + 1),
                                            if done { GREEN } else { MUTED },
                                        );
                                        if ui.link(title(data, id)).clicked() {
                                            self.selected = id.clone();
                                        }
                                    });
                                }
                            });
                    }

                    if let Some(seconds) =
                        save.and_then(|s| crate::saves::scheduled_remaining(s, &self.selected))
                    {
                        crate::ui_polish::metric_card(
                            ui,
                            "Remaining on the saved game clock",
                            &duration(Some(seconds)),
                            ACCENT,
                        );
                        ui.add_space(crate::ui_polish::SPACE_SM);
                    }
                    card(ui, |ui| {
                        ui.strong(if alternative {
                            "Trigger routes"
                        } else {
                            "Conditions"
                        });
                        if alternative {
                            ui.weak("Any listed route can schedule this event.");
                        }
                        if conditions.is_empty() {
                            ui.weak("No trigger condition was recovered for this entry.");
                        }
                        for (i, c) in conditions.iter().filter_map(Value::as_str).enumerate() {
                            ui.separator();
                            ui.horizontal_wrapped(|ui| {
                                if conditions.len() > 1 {
                                    badge(ui, &format!("Route {}", i + 1), ACCENT);
                                }
                                ui.label(condition_name(data, c));
                            });
                            if let Some(guard) = event["routes"]
                                .get(i)
                                .and_then(|r| r["guard"].as_str())
                                .filter(|s| !s.is_empty())
                            {
                                ui.weak(guard);
                            }
                            let goals = routes(&serde_json::json!({"conditions":[c]}))
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>();
                            for id in goals {
                                ui.horizontal(|ui| {
                                    badge(
                                        ui,
                                        if complete(save, &id) {
                                            "Met"
                                        } else if save.is_some() {
                                            "Not recorded"
                                        } else {
                                            ""
                                        },
                                        if complete(save, &id) { GREEN } else { MUTED },
                                    );
                                    if ui.link(title(data, &id)).clicked() {
                                        self.selected = display_id(data, &id);
                                    }
                                });
                            }
                            if let Some(seconds) = delay(c) {
                                ui.weak(format!("Then wait {}", duration(Some(seconds))));
                            }
                            if let Some(item) = c
                                .strip_prefix("Add ")
                                .and_then(|s| s.split_once(" to inventory").map(|(item, _)| item))
                                && ui.small_button("Find on Map").clicked()
                            {
                                *action = Some(Action::Map {
                                    tech: Some(item.into()),
                                    position: None,
                                });
                            }
                        }
                    });
                    if let Some(effects) = event["effects"].as_array().filter(|v| !v.is_empty()) {
                        card(ui, |ui| {
                            ui.strong("What Changes");
                            for effect in effects.iter().filter_map(Value::as_str) {
                                ui.label(effect_name(data, &rules, effect));
                            }
                        });
                    }
                    if !next.is_empty() {
                        egui::CollapsingHeader::new("Next events")
                            .default_open(true)
                            .show(ui, |ui| {
                                for id in &next {
                                    if ui.link(title(data, id)).clicked() {
                                        self.selected = id.clone();
                                    }
                                }
                            });
                    }
                });
            });
        });
    }
    fn progression_diagram(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        save: Option<&Value>,
        conditions: &[Value],
        next: &[String],
    ) {
        let h = (conditions.len().max(next.len()).clamp(1, 5) as f32 * 74.).max(120.);
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), h + 25.),
            egui::Sense::hover(),
        );
        let w = (rect.width() / 3. - 12.).max(35.);
        let mut nodes = vec![];
        for (i, c) in conditions
            .iter()
            .filter_map(Value::as_str)
            .take(5)
            .enumerate()
        {
            let r = egui::Rect::from_center_size(
                Pos2::new(
                    rect.left() + rect.width() / 6.,
                    rect.top() + h * (i as f32 + 0.5) / conditions.len().clamp(1, 5) as f32,
                ),
                egui::vec2(w, 62.),
            );
            let name = format!(
                "{}{}",
                condition_name(data, c),
                delay(c)
                    .map(|s| format!("\n+ {}", duration(Some(s))))
                    .unwrap_or_default()
            );
            let id = routes(&serde_json::json!({"conditions":[c]}))
                .first()
                .filter(|v| v.len() == 1)
                .map(|v| v[0].clone());
            nodes.push((0, id, name, r));
        }
        nodes.push((
            1,
            Some(self.selected.clone()),
            title(data, &self.selected),
            egui::Rect::from_center_size(
                Pos2::new(rect.center().x, rect.top() + h / 2.),
                egui::vec2(w, 62.),
            ),
        ));
        for (i, id) in next.iter().take(5).enumerate() {
            let r = egui::Rect::from_center_size(
                Pos2::new(
                    rect.right() - rect.width() / 6.,
                    rect.top() + h * (i as f32 + 0.5) / next.len().clamp(1, 5) as f32,
                ),
                egui::vec2(w, 62.),
            );
            nodes.push((2, Some(id.clone()), title(data, id), r));
        }
        let center = nodes.iter().find(|n| n.0 == 1).unwrap().3.center();
        for (col, _, _, r) in &nodes {
            if *col != 1 {
                let (a, b) = if *col == 0 {
                    (r.right_center(), center - egui::vec2(w / 2., 0.))
                } else {
                    (center + egui::vec2(w / 2., 0.), r.left_center())
                };
                ui.painter().arrow(
                    a,
                    b - a,
                    Stroke::new(1_f32, crate::ui_polish::WIDGET_HOVER_STROKE),
                );
            }
        }
        for (col, id, name, r) in nodes {
            let done = id.as_deref().is_some_and(|id| {
                data.events
                    .iter()
                    .find(|e| e["id"] == id)
                    .map(|e| event_complete(save, e))
                    .unwrap_or_else(|| complete(save, id))
            });
            let color = if done {
                GREEN
            } else if col == 1 {
                ACCENT
            } else {
                MUTED
            };
            ui.painter().rect_filled(
                r,
                crate::ui_polish::CARD_RADIUS,
                crate::ui_polish::CARD_FILL,
            );
            ui.painter().rect_stroke(
                r,
                crate::ui_polish::CARD_RADIUS,
                Stroke::new(1_f32, color),
                egui::StrokeKind::Inside,
            );
            let galley = ui.painter().layout(
                name,
                crate::ui_polish::diagram_font(ui, 0.72),
                color,
                w - 12.,
            );
            ui.painter().with_clip_rect(r.shrink(4.)).galley(
                r.min + egui::vec2(6., 5.),
                galley,
                color,
            );
            if let Some(id) = id
                && ui
                    .interact(
                        r,
                        ui.id().with(("progression", col, &id, r.top().to_bits())),
                        egui::Sense::click(),
                    )
                    .clicked()
            {
                self.selected = display_id(data, &id);
            }
        }
        ui.painter().text(
            rect.left_bottom(),
            egui::Align2::LEFT_BOTTOM,
            "Triggers / Selected / Next",
            crate::ui_polish::diagram_font(ui, 0.61),
            MUTED,
        );
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prerequisite_routes_remain_alternatives() {
        let e = serde_json::json!({"conditions":["All prerequisite story goals completed: A, B. Then schedule after 3 game-time seconds.","All prerequisite story goals completed: C. Then schedule after 5 game-time seconds."]});
        assert_eq!(routes(&e), vec![vec!["A", "B"], vec!["C"]]);
        assert_eq!(prerequisites(&e), vec!["A", "B", "C"]);
        assert_eq!(delay(e["conditions"][0].as_str().unwrap()), Some(3.));
    }
    #[test]
    fn queued_radio_is_not_a_played_message() {
        let save = serde_json::json!({"completed_goals":["RadioA"],"pending_radio":["RadioA"]});
        let event = serde_json::json!({"id":"RadioA","category":"Radio"});
        assert!(complete(Some(&save), "RadioA"));
        assert!(!event_complete(Some(&save), &event));
    }
    #[test]
    fn sunbeam_legacy_trigger_and_playback_links_are_recognized() {
        assert_eq!(
            routes(
                &serde_json::json!({"conditions":["StoryGoalCustomEventHandler SunbeamGoal trigger: OnPlayRadioTwo. Then schedule after 600 game-time seconds."]})
            ),
            vec![vec!["OnPlayRadioTwo"]]
        );
        assert_eq!(
            routes(&serde_json::json!({"conditions":["Listen to radio message RadioTwo."]})),
            vec![vec!["RadioTwo"]]
        );
    }
    #[test]
    fn structured_routes_preserve_empty_location_routes_and_alternatives() {
        let event = serde_json::json!({"routes":[{"required":["A","B"]},{"required":[]},{"required":["C"]}]});
        assert_eq!(
            routes(&event),
            vec![vec!["A", "B"], Vec::<&str>::new(), vec!["C"]]
        );
    }
    #[test]
    fn earlier_connections_include_complete_radio_chain_without_playback_duplicates() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"RadioOne","routes":[{"required":["Start"]}]}),
                serde_json::json!({"id":"RadioTwo","routes":[{"required":["OnPlayRadioOne"]}]}),
                serde_json::json!({"id":"RadioThree","routes":[{"required":["OnPlayRadioTwo"]}]}),
                serde_json::json!({"id":"Destroy","routes":[{"required":["OnPlayRadioThree"]}]}),
            ],
            ..Default::default()
        };
        assert_eq!(
            earlier_steps(&data, "Destroy"),
            vec!["Start", "RadioOne", "RadioTwo", "RadioThree"]
        );
    }
    #[test]
    fn cyclic_import_cannot_recurse_forever() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"A","routes":[{"required":["B"]}]}),
                serde_json::json!({"id":"B","routes":[{"required":["A"]}]}),
            ],
            ..Default::default()
        };
        assert_eq!(earlier_steps(&data, "A"), vec!["B"]);
    }
}
