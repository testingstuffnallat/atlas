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

/// One alternative trigger route. Routes are OR; required and ordered
/// predecessors inside a route are AND; forbidden goals must not be
/// completed (Below Zero branching goals). Ordered predecessors must
/// complete in sequence before this route can fire.
#[derive(Clone, Debug, Default, PartialEq)]
struct Route {
    required: Vec<String>,
    forbidden: Vec<String>,
    ordered: Vec<String>,
    condition: String,
    guard: String,
    delay: Option<f64>,
    kind: String,
}
fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}
fn parse_routes(event: &Value) -> Vec<Route> {
    let mut parsed = parse_routes_raw(event);
    // Old imports can carry many textually identical routes (item
    // routes whose subject was collapsed into one condition string);
    // show each distinct route once.
    let mut seen = BTreeSet::new();
    parsed.retain(|route| {
        seen.insert(format!(
            "{:?}|{:?}|{:?}|{}|{}|{:?}",
            route.required,
            route.forbidden,
            route.ordered,
            route.condition,
            route.guard,
            route.delay
        ))
    });
    parsed
}
fn parse_routes_raw(event: &Value) -> Vec<Route> {
    if let Some(routes) = event["routes"].as_array() {
        return routes
            .iter()
            .map(|r| Route {
                required: strings(&r["required"]),
                forbidden: strings(&r["forbidden"]),
                ordered: strings(&r["ordered_predecessors"]),
                condition: r["condition"].as_str().unwrap_or_default().into(),
                guard: r["guard"].as_str().unwrap_or_default().into(),
                delay: r["delay_seconds"].as_f64().filter(|d| *d > 0.),
                kind: r["kind"].as_str().unwrap_or_default().into(),
            })
            .collect();
    }
    // Legacy imports: each condition is one alternative route.
    let conditions = event["conditions"].as_array().cloned().unwrap_or_default();
    conditions
        .iter()
        .filter_map(Value::as_str)
        .map(|c| Route {
            required: routes(&serde_json::json!({"conditions":[c]}))
                .into_iter()
                .flatten()
                .collect(),
            condition: c.into(),
            delay: delay(c),
            ..Default::default()
        })
        .collect()
}
impl Route {
    /// Goals that must complete for this route (AND inputs).
    fn inputs(&self) -> Vec<String> {
        let mut out = self.required.clone();
        for id in &self.ordered {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }
}
/// Blueprint techs this event unlocks, from structured unlock data with
/// the legacy effect text as fallback.
fn blueprint_unlocks(event: &Value) -> Vec<(String, Option<i64>)> {
    let mut out: Vec<(String, Option<i64>)> = vec![];
    for unlock in event["blueprint_unlocks"].as_array().into_iter().flatten() {
        if let Some(tech) = unlock["tech"].as_str() {
            let item = (tech.to_owned(), unlock["mode"].as_i64());
            if !out.contains(&item) {
                out.push(item);
            }
        }
    }
    if out.is_empty() {
        for effect in event["effects"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            for prefix in [
                "Make blueprint available: ",
                "Add scanner blueprint progress/unlockable: ",
            ] {
                if let Some(tech) = effect.strip_prefix(prefix) {
                    let item = (tech.trim_end_matches('.').to_owned(), None);
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
            }
        }
    }
    out
}
/// Playback keys navigate to the radio entry, without changing saved-state checks.
fn display_id(data: &Knowledge, id: &str) -> String {
    id.strip_prefix("OnPlay")
        .filter(|key| data.events.iter().any(|e| e["id"] == *key))
        .unwrap_or(id)
        .to_owned()
}
/// Layered DAG around the selected event: every ancestor (left) and
/// descendant (right), one node per event, no node cap.
#[derive(Clone, Debug, PartialEq)]
enum EdgeKind {
    Required,
    Forbidden,
    Ordered(usize),
}
#[derive(Clone, Debug)]
struct GraphEdge {
    from: String,
    to: String,
    route: usize,
    kind: EdgeKind,
}
fn progression_graph(data: &Knowledge, selected: &str) -> (Vec<(String, i32)>, Vec<GraphEdge>) {
    use std::collections::BTreeMap;
    let mut edges: Vec<GraphEdge> = vec![];
    for event in &data.events {
        let to = label(event, "id");
        if to.starts_with("OnPlay") {
            continue;
        }
        for (route_index, route) in parse_routes(event).iter().enumerate() {
            for id in &route.required {
                edges.push(GraphEdge {
                    from: display_id(data, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Required,
                });
            }
            for id in &route.forbidden {
                edges.push(GraphEdge {
                    from: display_id(data, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Forbidden,
                });
            }
            for (i, id) in route.ordered.iter().enumerate() {
                edges.push(GraphEdge {
                    from: display_id(data, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Ordered(i),
                });
                if i > 0 {
                    edges.push(GraphEdge {
                        from: display_id(data, &route.ordered[i - 1]),
                        to: display_id(data, id),
                        route: route_index,
                        kind: EdgeKind::Ordered(i),
                    });
                }
            }
        }
    }
    edges.retain(|e| e.from != e.to);
    edges.sort_by(|a, b| (&a.from, &a.to, a.route).cmp(&(&b.from, &b.to, b.route)));
    edges.dedup_by(|a, b| {
        a.from == b.from && a.to == b.to && a.route == b.route && a.kind == b.kind
    });
    // Longest-path distance in each direction, bounded by node count so
    // cyclic imports terminate.
    let bound = data.events.len() + edges.len() + 1;
    let mut ancestors: BTreeMap<String, i32> = BTreeMap::new();
    let mut descendants: BTreeMap<String, i32> = BTreeMap::new();
    for _ in 0..bound {
        let mut changed = false;
        for edge in &edges {
            let to_dist = if edge.to == selected {
                Some(0)
            } else {
                ancestors.get(&edge.to).copied()
            };
            if let Some(d) = to_dist {
                let entry = ancestors.entry(edge.from.clone()).or_insert(d + 1);
                if *entry < d + 1 {
                    *entry = d + 1;
                    changed = true;
                }
            }
            let from_dist = if edge.from == selected {
                Some(0)
            } else {
                descendants.get(&edge.from).copied()
            };
            if let Some(d) = from_dist {
                let entry = descendants.entry(edge.to.clone()).or_insert(d + 1);
                if *entry < d + 1 {
                    *entry = d + 1;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let mut layer: BTreeMap<String, i32> = BTreeMap::from([(selected.to_owned(), 0)]);
    for (id, d) in &ancestors {
        if id != selected {
            layer.insert(id.clone(), -*d);
        }
    }
    for (id, d) in &descendants {
        if id != selected && !ancestors.contains_key(id) {
            layer.insert(id.clone(), *d);
        }
    }
    let kept: BTreeSet<&str> = layer.keys().map(String::as_str).collect();
    edges.retain(|e| kept.contains(e.from.as_str()) && kept.contains(e.to.as_str()));
    (layer.into_iter().collect(), edges)
}
fn prerequisites(event: &Value) -> Vec<String> {
    parse_routes(event)
        .iter()
        .flat_map(Route::inputs)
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
                                GREEN()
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
                                GREEN()
                            } else {
                                GOLD()
                            },
                        );
                    }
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
                    self.progression_diagram(ui, data, save);
                    if let Some(seconds) =
                        save.and_then(|s| crate::saves::scheduled_remaining(s, &self.selected))
                    {
                        crate::ui_polish::metric_card(
                            ui,
                            "Remaining on the saved game clock",
                            &duration(Some(seconds)),
                            ACCENT(),
                        );
                        ui.add_space(crate::ui_polish::SPACE_SM);
                    }
                    card(ui, |ui| {
                        ui.strong("Trigger Routes");
                        ui.weak("Any one route can schedule this event. Inputs on a route are all required.");
                        self.progression_tree(ui, data, save, &rules, action);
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
    /// Full selected-centred DAG: all ancestors and descendants, OR
    /// routes converge on numbered junctions, AND inputs share a
    /// junction, forbidden edges are red, ordered edges gold numbered.
    fn progression_diagram(&mut self, ui: &mut egui::Ui, data: &Knowledge, save: Option<&Value>) {
        let (nodes, edges) = progression_graph(data, &self.selected);
        if nodes.len() <= 1 && edges.is_empty() {
            ui.weak("No progression connections were recovered for this event.");
            return;
        }
        use std::collections::BTreeMap;
        let min_layer = nodes.iter().map(|(_, l)| *l).min().unwrap_or(0);
        let max_layer = nodes.iter().map(|(_, l)| *l).max().unwrap_or(0);
        let mut columns: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        for (id, layer) in &nodes {
            columns.entry(*layer).or_default().push(id.clone());
        }
        for ids in columns.values_mut() {
            ids.sort_by_key(|id| title(data, id).to_lowercase());
        }
        let rows = columns.values().map(Vec::len).max().unwrap_or(1);
        let col_w = 196.;
        let row_h = 58.;
        let width = ((max_layer - min_layer + 1) as f32 * col_w).max(ui.available_width());
        let height = rows as f32 * row_h + 30.;
        ui.weak(format!(
            "{} connected events, {} connections. Routes are alternatives (OR), inputs on one route are all required (AND).",
            nodes.len(), edges.len()
        ));
        egui::ScrollArea::horizontal()
            .id_salt("progression-diagram")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
                let mut pos: BTreeMap<String, egui::Rect> = BTreeMap::new();
                for (layer, ids) in &columns {
                    let x = rect.left() + (layer - min_layer) as f32 * col_w + col_w / 2.;
                    let total = ids.len() as f32 * row_h;
                    for (i, id) in ids.iter().enumerate() {
                        let y = rect.top() + (height - 30. - total) / 2. + row_h * (i as f32 + 0.5);
                        pos.insert(id.clone(), egui::Rect::from_center_size(
                            Pos2::new(x, y), egui::vec2(col_w - 34., 46.)));
                    }
                }
                // Route junctions just left of each target node.
                let mut junctions: BTreeMap<(String, usize), Pos2> = BTreeMap::new();
                for edge in &edges {
                    if let Some(target) = pos.get(&edge.to) {
                        junctions.entry((edge.to.clone(), edge.route))
                            .or_insert(Pos2::new(target.left() - 13., target.center().y));
                    }
                }
                // Offset junctions when a target has several routes.
                let mut per_target: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                for (to, route) in junctions.keys() { per_target.entry(to.clone()).or_default().push(*route); }
                for (to, routes) in &per_target {
                    if routes.len() > 1 {
                        for (i, route) in routes.iter().enumerate() {
                            if let Some(point) = junctions.get_mut(&(to.clone(), *route)) {
                                point.y += (i as f32 - (routes.len() - 1) as f32 / 2.) * 16.;
                            }
                        }
                    }
                }
                for edge in &edges {
                    let (Some(from), Some(to)) = (pos.get(&edge.from), pos.get(&edge.to)) else { continue };
                    let junction = junctions[&(edge.to.clone(), edge.route)];
                    let done = data.events.iter().find(|e| e["id"] == edge.from)
                        .map(|e| event_complete(save, e))
                        .unwrap_or_else(|| complete(save, &edge.from));
                    let (color, width_px) = match &edge.kind {
                        EdgeKind::Forbidden => (RED(), 1.6_f32),
                        EdgeKind::Ordered(_) => (GOLD(), 1.6_f32),
                        EdgeKind::Required if done => (GREEN(), 2_f32),
                        EdgeKind::Required => (crate::ui_polish::WIDGET_HOVER_STROKE(), 1_f32),
                    };
                    let stroke = Stroke::new(width_px, color);
                    let a = from.right_center();
                    let mid_x = (a.x + junction.x) / 2.;
                    let painter = ui.painter();
                    if edge.kind == EdgeKind::Forbidden {
                        // Dashed red line with a cross at the junction.
                        let mut t = 0.;
                        let total = (junction - a).length();
                        while t < total {
                            let start = a + (junction - a) * (t / total.max(1.));
                            let end = a + (junction - a) * ((t + 7.).min(total) / total.max(1.));
                            painter.line_segment([start, end], stroke);
                            t += 12.;
                        }
                        painter.line_segment([junction + egui::vec2(-4., -4.), junction + egui::vec2(4., 4.)], stroke);
                        painter.line_segment([junction + egui::vec2(-4., 4.), junction + egui::vec2(4., -4.)], stroke);
                    } else {
                        painter.line_segment([a, Pos2::new(mid_x, a.y)], stroke);
                        painter.line_segment([Pos2::new(mid_x, a.y), Pos2::new(mid_x, junction.y)], stroke);
                        painter.line_segment([Pos2::new(mid_x, junction.y), junction], stroke);
                    }
                    if let EdgeKind::Ordered(index) = edge.kind {
                        painter.text(
                            Pos2::new(mid_x, (a.y + junction.y) / 2.),
                            egui::Align2::CENTER_CENTER,
                            format!("{}", index + 1),
                            crate::ui_polish::diagram_font(ui, 0.72),
                            GOLD(),
                        );
                    }
                    let _ = to;
                }
                for ((to, route), point) in &junctions {
                    let target = pos[to];
                    ui.painter().arrow(*point, target.left_center() - *point,
                        Stroke::new(1.4_f32, ACCENT()));
                    ui.painter().circle_filled(*point, 8., crate::ui_polish::CARD_FILL());
                    ui.painter().circle_stroke(*point, 8., Stroke::new(1_f32, ACCENT()));
                    ui.painter().text(*point, egui::Align2::CENTER_CENTER,
                        format!("{}", route + 1),
                        crate::ui_polish::diagram_font(ui, 0.66), ACCENT());
                }
                for (id, layer) in &nodes {
                    let r = pos[id];
                    let done = data.events.iter().find(|e| e["id"] == *id)
                        .map(|e| event_complete(save, e))
                        .unwrap_or_else(|| complete(save, id));
                    let color = if *layer == 0 { ACCENT() } else if done { GREEN() } else { MUTED() };
                    ui.painter().rect_filled(r, crate::ui_polish::CARD_RADIUS, crate::ui_polish::CARD_FILL());
                    ui.painter().rect_stroke(r, crate::ui_polish::CARD_RADIUS,
                        Stroke::new(if *layer == 0 { 2_f32 } else { 1_f32 }, color),
                        egui::StrokeKind::Inside);
                    let galley = ui.painter().layout(title(data, id),
                        crate::ui_polish::diagram_font(ui, 0.72), color, r.width() - 12.);
                    ui.painter().with_clip_rect(r.shrink(4.)).galley(
                        r.min + egui::vec2(6., 5.), galley, color);
                    if ui.interact(r, ui.id().with(("progression-node", id)), egui::Sense::click())
                        .on_hover_text(title(data, id)).clicked() {
                        self.selected = display_id(data, id);
                    }
                }
                ui.painter().text(rect.left_bottom(), egui::Align2::LEFT_BOTTOM,
                    "Earlier / Selected / Next, numbered circles are alternative routes, red dashed must not complete, gold numbered are ordered",
                    crate::ui_polish::diagram_font(ui, 0.61), MUTED());
            });
    }
    /// Recursive OR/AND tree for the selected event. Every connected
    /// event expands once; repeats link back instead of re-expanding,
    /// so shared prerequisites cannot blow up the tree.
    fn progression_tree(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        save: Option<&Value>,
        rules: &crate::planning::Data,
        action: &mut Option<Action>,
    ) {
        let mut expanded = BTreeSet::new();
        let selected = self.selected.clone();
        self.tree_event(
            ui,
            data,
            save,
            rules,
            action,
            &selected,
            0,
            &mut expanded,
            &mut vec![],
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn tree_event(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        save: Option<&Value>,
        rules: &crate::planning::Data,
        action: &mut Option<Action>,
        id: &str,
        depth: usize,
        expanded: &mut BTreeSet<String>,
        path: &mut Vec<String>,
    ) {
        let indent = depth as f32 * 18.;
        ui.horizontal(|ui| {
            ui.add_space(indent);
            let done = data
                .events
                .iter()
                .find(|e| e["id"] == id)
                .map(|e| event_complete(save, e))
                .unwrap_or_else(|| complete(save, id));
            badge(
                ui,
                if done {
                    "Done"
                } else if save.is_some() {
                    "Not recorded"
                } else {
                    ""
                },
                if done { GREEN() } else { MUTED() },
            );
            if ui.link(title(data, id)).clicked() {
                self.selected = display_id(data, id);
            }
        });
        if path.contains(&id.to_owned()) {
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.weak("Cycle in imported routes.");
            });
            return;
        }
        if !expanded.insert(id.to_owned()) {
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.weak("Shown above.");
            });
            return;
        }
        let Some(event) = data.events.iter().find(|e| e["id"] == id).cloned() else {
            return;
        };
        for (tech, mode) in blueprint_unlocks(&event) {
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.label(format!(
                    "{} {}",
                    if mode == Some(1) {
                        "Unlocks blueprint:"
                    } else {
                        "Blueprint progress:"
                    },
                    rules.name(&tech)
                ));
                if ui.small_button("Open Blueprint").clicked() {
                    *action = Some(Action::Blueprint(tech.clone()));
                }
            });
        }
        let routes = parse_routes(&event);
        if routes.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.weak("No trigger route recovered.");
            });
            return;
        }
        path.push(id.to_owned());
        for (index, route) in routes.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(indent + 18.);
                badge(ui, &format!("Route {}", index + 1), ACCENT());
                if routes.len() > 1 {
                    ui.weak("OR");
                }
                if !route.kind.is_empty() {
                    ui.weak(&route.kind);
                }
                let condition = if route.condition.is_empty() {
                    String::new()
                } else {
                    condition_name(data, &route.condition)
                };
                if !condition.is_empty() {
                    ui.label(condition);
                }
                if let Some(seconds) = route.delay {
                    ui.weak(format!("Then wait {}", duration(Some(seconds))));
                }
            });
            if !route.guard.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    ui.weak(&route.guard);
                });
            }
            if !route.required.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    ui.weak("All required (AND):");
                });
                for required in &route.required {
                    self.tree_event(
                        ui,
                        data,
                        save,
                        rules,
                        action,
                        &display_id(data, required),
                        depth + 2,
                        expanded,
                        path,
                    );
                }
            }
            if !route.ordered.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    ui.weak("In order:");
                });
                for (i, ordered) in route.ordered.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_space(indent + 54.);
                        badge(ui, &format!("{}", i + 1), GOLD());
                    });
                    self.tree_event(
                        ui,
                        data,
                        save,
                        rules,
                        action,
                        &display_id(data, ordered),
                        depth + 3,
                        expanded,
                        path,
                    );
                }
            }
            for forbidden in &route.forbidden {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    badge(ui, "Must not complete", RED());
                    if ui.link(title(data, forbidden)).clicked() {
                        self.selected = display_id(data, forbidden);
                    }
                });
            }
        }
        path.pop();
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
    fn cyclic_import_cannot_recurse_forever() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"A","routes":[{"required":["B"]}]}),
                serde_json::json!({"id":"B","routes":[{"required":["A"]}]}),
            ],
            ..Default::default()
        };
        let (nodes, _) = progression_graph(&data, "A");
        assert_eq!(nodes.len(), 2);
    }
    #[test]
    fn graph_has_no_node_cap_and_keeps_or_and_forbidden_ordered() {
        let mut events = vec![serde_json::json!({"id":"Target","routes":[
            {"required":["A","B"],"forbidden":["X"],"ordered_predecessors":["O1","O2"]},
            {"required":["C"]}
        ],"blueprint_unlocks":[{"tech":"Seamoth","mode":1}]})];
        for id in ["A", "B", "C", "X", "O1", "O2"] {
            events.push(serde_json::json!({"id":id,"routes":[]}));
        }
        for i in 0..9 {
            events.push(serde_json::json!({"id":format!("Next{i}"),
                "routes":[{"required":["Target"]}]}));
        }
        let data = Knowledge {
            events,
            ..Default::default()
        };
        let (nodes, edges) = progression_graph(&data, "Target");
        assert_eq!(nodes.len(), 16);
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Forbidden && e.from == "X")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.kind == EdgeKind::Ordered(1) && e.from == "O1" && e.to == "O2")
        );
        // Alternative routes stay separate junctions.
        assert!(edges.iter().any(|e| e.route == 0 && e.from == "A"));
        assert!(edges.iter().any(|e| e.route == 1 && e.from == "C"));
        let route = &parse_routes(&data.events[0])[0];
        assert_eq!(route.inputs(), vec!["A", "B", "O1", "O2"]);
        assert_eq!(
            blueprint_unlocks(&data.events[0]),
            vec![("Seamoth".into(), Some(1))]
        );
    }
}
