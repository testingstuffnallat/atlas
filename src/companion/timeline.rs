//! Prerequisite groups remain separate: alternative triggers must never be
//! flattened into a fictitious all-required quest chain.
use super::*;
use crate::ui_polish::HoverTextOnce as _;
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

/// Categories counted as recorded events: proven GoalType
/// buckets plus the Telepathy/Calls/World Events fallbacks.
/// Audio records stay uncounted.
fn counted_category(category: &str) -> bool {
    matches!(
        category,
        "PDA" | "Radio" | "Encyclopedia" | "Telepathy" | "Calls" | "Story Goals" | "World Events"
    )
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
    // Self-preconditions in old imports are delayed self-execution
    // (completing the goal schedules its own entry), not a
    // prerequisite connection; never show a self-loop in the tree.
    let own_id = event["id"].as_str().unwrap_or_default();
    if !own_id.is_empty() {
        for route in &mut parsed {
            route.required.retain(|id| id != own_id);
            route.forbidden.retain(|id| id != own_id);
            route.ordered.retain(|id| id != own_id);
        }
    }
    // Old imports can carry many textually identical routes (item
    // routes whose subject was collapsed into one condition string);
    // show each distinct route once.
    let mut seen = BTreeSet::new();
    parsed.retain(|route| {
        seen.insert(format!(
            "{:?}|{:?}|{:?}|{}|{}|{:?}|{}",
            route.required,
            route.forbidden,
            route.ordered,
            route.condition,
            route.guard,
            route.delay,
            route.kind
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
#[cfg(test)]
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
            // Legacy phrases: "Make blueprint available" was the
            // old label for a full unlock (mode 1, Available) and
            // "Add scanner blueprint progress/unlockable" and "Add
            // blueprint to PDA list" for mode 0 (Locked: revealed
            // as locked at zero progress, no fragment progress).
            for (prefix, mode) in [
                ("Unlock blueprint: ", 1),
                ("Reveal locked blueprint in PDA: ", 0),
                ("Add blueprint to PDA list: ", 0),
                ("Make blueprint available: ", 1),
                ("Add scanner blueprint progress/unlockable: ", 0),
            ] {
                if let Some(tech) = effect.strip_prefix(prefix) {
                    // Legacy effect text carries the localized name
                    // and the mode in its prefix; keep both.
                    let item = (tech.trim_end_matches('.').to_owned(), Some(mode));
                    if !out.contains(&item) {
                        out.push(item);
                    }
                }
            }
        }
    }
    out
}
/// Mode 1 (Available) grants the blueprint; mode 0 (Locked) only
/// reveals it as locked in the PDA at zero fragment progress.
/// A locked-reveal entry (mode 0) for a blueprint with no known way
/// to obtain it is dead table data, for example a removed item
/// still named by a log. Flag it from the imported routes rather
/// than naming specific techs: planning routes, defaults, or a
/// mode 1 event grant anywhere count as an unlock route.
fn blueprint_listing_is_dead(
    rules: &crate::planning::Data,
    unlocks: &[Vec<(String, Option<i64>)>],
    tech: &str,
    resolved: Option<&str>,
) -> bool {
    let Some(resolved) = resolved else {
        return false;
    };
    if rules.has_blueprint_unlock_route(resolved) {
        return false;
    }
    !unlocks.iter().flatten().any(|(other, mode)| {
        *mode == Some(1)
            && (other == tech
                || other == resolved
                || rules.resolve_tech(other).as_deref() == Some(resolved))
    })
}
fn blueprint_mode_label(mode: Option<i64>) -> &'static str {
    match mode {
        Some(1) => "Unlocks blueprint:",
        Some(0) => "Reveals locked blueprint:",
        _ => "Blueprint unlock:",
    }
}
/// Playback keys navigate to the radio entry, without changing saved-state checks.
fn display_id_in(by_id: &std::collections::BTreeMap<String, usize>, id: &str) -> String {
    id.strip_prefix("OnPlay")
        .filter(|key| by_id.contains_key(*key))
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
    /// True when this edge feeds the numbered route junction of
    /// `to`. Ordered chain links (predecessor to next predecessor)
    /// are drawn node to node: giving them a junction would collide
    /// with the intermediate node's own route of the same index.
    junction: bool,
}
impl GraphEdge {
    fn kind_key(&self) -> (u8, usize) {
        match self.kind {
            EdgeKind::Required => (0, 0),
            EdgeKind::Forbidden => (1, 0),
            EdgeKind::Ordered(index) => (2, index),
        }
    }
}
fn build_edges(
    data: &Knowledge,
    routes: &[Vec<Route>],
    by_id: &std::collections::BTreeMap<String, usize>,
) -> Vec<GraphEdge> {
    let mut edges: Vec<GraphEdge> = vec![];
    for (event, event_routes) in data.events.iter().zip(routes) {
        let to = label(event, "id");
        if to.starts_with("OnPlay") {
            continue;
        }
        for (route_index, route) in event_routes.iter().enumerate() {
            for id in &route.required {
                edges.push(GraphEdge {
                    from: display_id_in(by_id, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Required,
                    junction: true,
                });
            }
            for id in &route.forbidden {
                edges.push(GraphEdge {
                    from: display_id_in(by_id, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Forbidden,
                    junction: true,
                });
            }
            for (i, id) in route.ordered.iter().enumerate() {
                edges.push(GraphEdge {
                    from: display_id_in(by_id, id),
                    to: to.clone(),
                    route: route_index,
                    kind: EdgeKind::Ordered(i),
                    junction: true,
                });
                if i > 0 {
                    edges.push(GraphEdge {
                        from: display_id_in(by_id, &route.ordered[i - 1]),
                        to: display_id_in(by_id, id),
                        route: route_index,
                        kind: EdgeKind::Ordered(i),
                        junction: false,
                    });
                }
            }
        }
    }
    edges.retain(|e| e.from != e.to);
    // Sort by kind as well as endpoints: `dedup_by` only removes
    // consecutive duplicates, so a required and a forbidden edge
    // between the same nodes must not separate two identical edges.
    edges.sort_by(|a, b| {
        (&a.from, &a.to, a.route, a.kind_key(), a.junction).cmp(&(
            &b.from,
            &b.to,
            b.route,
            b.kind_key(),
            b.junction,
        ))
    });
    edges.dedup_by(|a, b| {
        a.from == b.from
            && a.to == b.to
            && a.route == b.route
            && a.kind == b.kind
            && a.junction == b.junction
    });
    edges
}
fn layer_graph(
    all_edges: &[GraphEdge],
    selected: &str,
    event_count: usize,
) -> (Vec<(String, i32)>, Vec<GraphEdge>) {
    use std::collections::BTreeMap;
    let edges = all_edges;
    // Longest-path distance in each direction, bounded by node count so
    // cyclic imports terminate.
    let bound = event_count + edges.len() + 1;
    let mut ancestors: BTreeMap<String, i32> = BTreeMap::new();
    let mut descendants: BTreeMap<String, i32> = BTreeMap::new();
    for _ in 0..bound {
        let mut changed = false;
        for edge in edges {
            // A forbidden goal is not a prerequisite: it must not
            // pull its own ancestors or descendants into the graph
            // or distort their layers. Its endpoint is placed
            // beside the layered node below instead.
            if edge.kind == EdgeKind::Forbidden {
                continue;
            }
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
    // Forbidden endpoints sit one layer beside the node they gate,
    // without traversing through them: a goal that must not complete
    // is shown, but neither its prerequisites nor the events it
    // would unlock are dragged in with it.
    let layered = layer.clone();
    for edge in edges {
        if edge.kind != EdgeKind::Forbidden {
            continue;
        }
        if !layer.contains_key(&edge.from)
            && let Some(to_layer) = layered.get(&edge.to)
        {
            layer.insert(edge.from.clone(), to_layer - 1);
        }
        if !layer.contains_key(&edge.to)
            && let Some(from_layer) = layered.get(&edge.from)
        {
            layer.insert(edge.to.clone(), from_layer + 1);
        }
    }
    let kept: BTreeSet<&str> = layer.keys().map(String::as_str).collect();
    let edges = edges
        .iter()
        .filter(|e| kept.contains(e.from.as_str()) && kept.contains(e.to.as_str()))
        .cloned()
        .collect();
    (layer.into_iter().collect(), edges)
}
#[cfg(test)]
fn progression_graph(data: &Knowledge, selected: &str) -> (Vec<(String, i32)>, Vec<GraphEdge>) {
    let index = EventIndex::build(data);
    layer_graph(&index.edges, selected, data.events.len())
}

/// Everything derived from the imported events once per revision:
/// id lookup, titles, parsed routes, blueprint unlocks and the full
/// edge list. The diagram, tree and list read this instead of
/// reparsing routes and rescanning events on every frame.
pub(super) struct EventIndex {
    by_id: std::collections::BTreeMap<String, usize>,
    titles: Vec<String>,
    /// Lowercase search haystack per event: title, id, category,
    /// message, trigger, conditions, effects and route text, so
    /// searching a message phrase or condition finds its event.
    search_lower: Vec<String>,
    categories: Vec<String>,
    routes: Vec<Vec<Route>>,
    unlocks: Vec<Vec<(String, Option<i64>)>>,
    edges: Vec<GraphEdge>,
}
impl EventIndex {
    fn build(data: &Knowledge) -> Self {
        let mut by_id = std::collections::BTreeMap::new();
        for (i, event) in data.events.iter().enumerate() {
            by_id.entry(label(event, "id")).or_insert(i);
        }
        let titles: Vec<String> = data.events.iter().map(event_title).collect();
        let search_lower = titles
            .iter()
            .zip(&data.events)
            .map(|(t, event)| {
                let mut parts = vec![
                    t.clone(),
                    label(event, "id"),
                    label(event, "category"),
                    label(event, "message"),
                    label(event, "trigger"),
                ];
                for key in ["conditions", "effects"] {
                    parts.extend(
                        event[key]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(str::to_owned),
                    );
                }
                for route in event["routes"].as_array().into_iter().flatten() {
                    for key in ["condition", "guard", "kind"] {
                        if let Some(text) = route[key].as_str() {
                            parts.push(text.to_owned());
                        }
                    }
                    for key in ["required", "forbidden", "ordered_predecessors"] {
                        parts.extend(
                            route[key]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .map(str::to_owned),
                        );
                    }
                }
                parts.join("\n").to_lowercase()
            })
            .collect();
        let categories = data
            .events
            .iter()
            .map(|event| label(event, "category"))
            .collect();
        let routes: Vec<Vec<Route>> = data.events.iter().map(parse_routes).collect();
        let unlocks = data.events.iter().map(blueprint_unlocks).collect();
        let edges = build_edges(data, &routes, &by_id);
        Self {
            by_id,
            titles,
            search_lower,
            categories,
            routes,
            unlocks,
            edges,
        }
    }
    fn title(&self, id: &str) -> String {
        if let Some(radio) = id.strip_prefix("OnPlay") {
            return format!("Listen to {}", self.title(radio));
        }
        if crate::identifiers::prefer_ids() {
            return id.to_owned();
        }
        self.by_id
            .get(id)
            .map(|i| self.titles[*i].clone())
            .unwrap_or_else(|| pretty(id))
    }
    fn display(&self, id: &str) -> String {
        display_id_in(&self.by_id, id)
    }
    fn done(&self, goals: &SaveGoals, id: &str) -> bool {
        match self.by_id.get(id) {
            Some(i) => goals.event_complete(id, &self.categories[*i]),
            None => goals.complete(id),
        }
    }
}
/// Layered graph for one selected event, rebuilt only when the
/// selection or the imported events change.
pub(super) struct Snapshot {
    index: std::sync::Arc<EventIndex>,
    nodes: Vec<(String, i32)>,
    edges: Vec<GraphEdge>,
    next: Vec<String>,
}
#[derive(Default)]
pub(super) struct Cache {
    revision: u64,
    event_count: usize,
    index: Option<std::sync::Arc<EventIndex>>,
    selected: String,
    snapshot: Option<std::sync::Arc<Snapshot>>,
    rows_key: Option<(String, String)>,
    rows: std::sync::Arc<Vec<usize>>,
}
impl Cache {
    pub(super) fn invalidate(&mut self) {
        *self = Self::default();
    }
    fn index(&mut self, data: &Knowledge) -> std::sync::Arc<EventIndex> {
        if self.index.is_none()
            || self.revision != data.events_revision
            || self.event_count != data.events.len()
        {
            self.revision = data.events_revision;
            self.event_count = data.events.len();
            self.index = Some(std::sync::Arc::new(EventIndex::build(data)));
            self.snapshot = None;
            self.rows_key = None;
            self.rows = Default::default();
        }
        self.index.clone().unwrap()
    }
    fn snapshot(&mut self, data: &Knowledge, selected: &str) -> std::sync::Arc<Snapshot> {
        let index = self.index(data);
        if self.snapshot.is_none() || self.selected != selected {
            self.selected = selected.to_owned();
            let (nodes, edges) = layer_graph(&index.edges, selected, data.events.len());
            let mut next: Vec<String> = index
                .edges
                .iter()
                .filter(|e| e.from == selected && e.junction && e.kind != EdgeKind::Forbidden)
                .map(|e| e.to.clone())
                .collect();
            next.sort_by_key(|id| index.by_id.get(id).copied().unwrap_or(usize::MAX));
            next.dedup();
            self.snapshot = Some(std::sync::Arc::new(Snapshot {
                index,
                nodes,
                edges,
                next,
            }));
        }
        self.snapshot.clone().unwrap()
    }
    fn rows(&mut self, data: &Knowledge, filter: &str, query: &str) -> std::sync::Arc<Vec<usize>> {
        let index = self.index(data);
        let key = (filter.to_owned(), query.to_owned());
        if self.rows_key.as_ref() != Some(&key) {
            self.rows_key = Some(key);
            self.rows = std::sync::Arc::new(
                data.events
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| {
                        counted_category(&index.categories[*i])
                            && (filter.is_empty() || index.categories[*i] == filter)
                            && index.search_lower[*i].contains(query)
                    })
                    .map(|(i, _)| i)
                    .collect(),
            );
        }
        self.rows.clone()
    }
}
/// The event a selection id refers to, if it exists: playback
/// keys resolve to their radio entry.
fn valid_selection(index: &EventIndex, selected: &str) -> Option<String> {
    let id = index.display(selected);
    index.by_id.contains_key(&id).then_some(id)
}
/// Save goal sets, built once per frame so completion checks are
/// set lookups instead of a linear scan of the save arrays per row.
struct SaveGoals {
    completed: std::collections::HashSet<String>,
    pda: std::collections::HashSet<String>,
    scheduled: std::collections::HashSet<String>,
    pending_radio: std::collections::HashSet<String>,
    present: bool,
}
impl SaveGoals {
    fn build(save: Option<&Value>) -> Self {
        let set = |key: &str| {
            save.and_then(|s| s[key].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect()
        };
        Self {
            completed: set("completed_goals"),
            pda: set("pda_log"),
            scheduled: save
                .and_then(|s| s["scheduled"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|goal| goal["goal"].as_str())
                .map(str::to_lowercase)
                .collect(),
            pending_radio: set("pending_radio"),
            present: save.is_some(),
        }
    }
    fn complete(&self, id: &str) -> bool {
        self.present
            && (self.completed.contains(&id.to_lowercase())
                || self
                    .completed
                    .contains(&format!("onplay{}", id.to_lowercase()))
                || self.pda.contains(&id.to_lowercase()))
    }
    fn is_scheduled(&self, id: &str) -> bool {
        self.scheduled.contains(&id.to_lowercase())
    }
    fn is_pending_radio(&self, id: &str) -> bool {
        self.pending_radio.contains(&id.to_lowercase())
    }
    fn event_complete(&self, id: &str, category: &str) -> bool {
        if category == "Radio" {
            self.present
                && (self
                    .completed
                    .contains(&format!("onplay{}", id.to_lowercase()))
                    || self.pda.contains(&id.to_lowercase()))
        } else {
            self.complete(id)
        }
    }
}
#[cfg(test)]
fn prerequisites(event: &Value) -> Vec<String> {
    parse_routes(event)
        .iter()
        .flat_map(Route::inputs)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
#[cfg(test)]
fn complete(save: Option<&Value>, id: &str) -> bool {
    save.is_some_and(|s| {
        crate::saves::contains(s, "completed_goals", id)
            || crate::saves::contains(s, "completed_goals", &format!("OnPlay{id}"))
            || crate::saves::contains(s, "pda_log", id)
    })
}
#[cfg(test)]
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
fn event_title(event: &Value) -> String {
    // Same title as the Events screen. No speaker is parsed out
    // of the message to invent a "Radio call: …" title.
    crate::format::event_display_title(
        &label(event, "id"),
        &label(event, "title"),
        event["message"].as_str().unwrap_or_default(),
    )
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
fn condition_name(index: &EventIndex, condition: &str) -> String {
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
            .map(|id| index.title(id))
            .collect::<Vec<_>>()
            .join(" + ");
    }
    if let Some(rest) = condition.strip_prefix("Add ")
        && let Some((item, _)) = rest.split_once(" to inventory")
    {
        return format!(
            "Acquire {}",
            crate::identifiers::tech_label(&pretty(item), item)
        );
    }
    let condition = condition.split(" Conditions: ").next().unwrap_or(condition);
    if condition.starts_with("Authored interaction: serialized ") {
        // Component/field/path detail is raw serialized data;
        // it stays available under Technical Details.
        return "Authored interaction".into();
    }
    if let Some(rest) = condition.strip_prefix("Enter biome ID ") {
        let (name, tail) = rest.split_once(';').unwrap_or((rest, ""));
        if !name.trim().chars().all(|c| c.is_ascii_digit()) {
            return format!(
                "Enter the {} biome{}",
                pretty(name.trim()),
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(";{}", tail.replace("game-time seconds", "seconds"))
                }
            );
        }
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
            "Adds Encyclopedia Entry: {}",
            data.entries
                .iter()
                .find(|e| e["id"] == id)
                .map(|e| crate::identifiers::id_label(&label(e, "title"), id))
                .unwrap_or_else(|| {
                    if crate::identifiers::prefer_ids() {
                        id.to_owned()
                    } else {
                        pretty(id)
                    }
                })
        );
    }
    for (prefix, label) in [
        ("Add the PDA log entry ", "Adds PDA Log Entry"),
        ("Add PDA log entry ", "Adds PDA Log Entry"),
        ("Trigger contact call ", "Triggers Call"),
        ("Queue radio entry ", "Queues Radio Entry"),
    ] {
        if let Some(id) = text.strip_prefix(prefix).map(|s| s.trim_end_matches('.')) {
            return format!("{label}: {}", pretty(id));
        }
    }
    // Effect text carries the localized label, not the tech id:
    // resolve it before naming, so a label shared with a deprecated
    // tech id ("Bioreactor") does not display as "Deprecated".
    let display = |tech: &str| {
        rules
            .resolve_tech(tech)
            .map(|resolved| rules.display_name(&resolved))
            .unwrap_or_else(|| tech.to_owned())
    };
    for prefix in ["Unlock blueprint: ", "Make blueprint available: "] {
        if let Some(tech) = text.strip_prefix(prefix).map(|s| s.trim_end_matches('.')) {
            return format!("Unlocks blueprint: {}", display(tech));
        }
    }
    for prefix in [
        "Reveal locked blueprint in PDA: ",
        "Add blueprint to PDA list: ",
        "Add scanner blueprint progress/unlockable: ",
    ] {
        if let Some(tech) = text.strip_prefix(prefix).map(|s| s.trim_end_matches('.')) {
            return format!("Reveals locked blueprint: {}", display(tech));
        }
    }
    text.replace("TechType", "item")
}
/// One route judged against a save: which goals are missing,
/// which must-not-complete goals already closed it, and which
/// non-goal conditions goal records cannot verify.
struct RouteAssessment {
    missing: Vec<String>,
    forbidden_done: Vec<String>,
    extra: Vec<String>,
    delay: Option<f64>,
    ready: bool,
}
fn assess_route(index: &EventIndex, goals: &SaveGoals, route: &Route) -> RouteAssessment {
    let mut inputs: Vec<String> = Vec::new();
    for id in route.required.iter().chain(&route.ordered) {
        if !inputs.contains(id) {
            inputs.push(id.clone());
        }
    }
    let missing: Vec<String> = inputs
        .iter()
        .filter(|id| !index.done(goals, id))
        .cloned()
        .collect();
    let forbidden_done: Vec<String> = route
        .forbidden
        .iter()
        .filter(|id| index.done(goals, id))
        .cloned()
        .collect();
    let mut extra: Vec<String> = Vec::new();
    // A condition that only restates the route's goal inputs is
    // already judged by `missing`; anything else (items, places,
    // timers) cannot be verified from goal records.
    let explained = route.condition.is_empty()
        || route
            .condition
            .starts_with("All prerequisite story goals completed: ")
        || route
            .condition
            .starts_with("StoryGoalCustomEventHandler SunbeamGoal trigger: ")
        || route.condition.starts_with("Listen to radio message ");
    if !explained {
        extra.push(condition_name(index, &route.condition));
    }
    if !route.guard.is_empty() {
        // Guard wording is provenance detail for Technical
        // Details; the synthesis only states that one applies.
        extra.push("A further condition applies.".into());
    }
    if inputs.is_empty() && extra.is_empty() {
        extra.push("An in-world trigger, which goal records cannot verify.".into());
    }
    let ready = goals.present
        && !inputs.is_empty()
        && missing.is_empty()
        && forbidden_done.is_empty()
        && extra.is_empty();
    RouteAssessment {
        missing,
        forbidden_done,
        extra,
        delay: route.delay,
        ready,
    }
}
/// Events whose every goal input on some route is recorded and
/// which are not already scheduled or queued: what can happen
/// next, from goal records alone. No spoiler gating: every
/// imported event is judged the same way.
fn available_next(data: &Knowledge, index: &EventIndex, goals: &SaveGoals) -> Vec<String> {
    if !goals.present {
        return Vec::new();
    }
    data.events
        .iter()
        .enumerate()
        .filter(|(i, event)| {
            let id = label(event, "id");
            counted_category(&index.categories[*i])
                && !index.done(goals, &id)
                && !goals.is_scheduled(&id)
                && !goals.is_pending_radio(&id)
                && index.routes[*i]
                    .iter()
                    .any(|route| assess_route(index, goals, route).ready)
        })
        .map(|(_, event)| label(event, "id"))
        .collect()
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
                "Import Events to explore progression routes.",
                "event-entries",
                action,
            );
            return;
        }
        let index = self.progression.index(data);
        crate::ui_polish::button_group(ui, |ui| {
            ui.selectable_value(&mut self.event_filter, String::new(), "All");
            for category in [
                "PDA",
                "Radio",
                "Encyclopedia",
                "Telepathy",
                "Calls",
                "Story Goals",
                "World Events",
            ] {
                if index.categories.iter().any(|c| c == category) {
                    ui.selectable_value(&mut self.event_filter, category.into(), category);
                }
            }
        });
        self.search(ui, "Search events…");
        let query = crate::ui_polish::normalised_query(&self.search);
        // Normalise a cross-link selection: playback keys open the
        // radio entry, and an id with no imported event clears so
        // the first matching event is selected instead of a dead
        // detail pane.
        if !self.selected.is_empty() {
            match valid_selection(&index, &self.selected) {
                Some(id) => self.selected = id,
                None => self.selected.clear(),
            }
        }
        let rows = self
            .progression
            .rows(data, &self.event_filter.clone(), &query);
        let goals = SaveGoals::build(save);
        // The denominator is every imported event in the listed
        // categories, placeholder and unreachable records
        // included, until reachability can prove otherwise.
        let total = index
            .categories
            .iter()
            .filter(|category| counted_category(category))
            .count();
        ui.weak(format!(
            "{} matching events of {} imported",
            rows.len(),
            total
        ));
        if self.selected.is_empty()
            && let Some(i) = rows.first()
        {
            self.selected = label(&data.events[*i], "id");
        }
        if save.is_none() {
            ui.weak("Load a save to see your current progress.");
        }
        let next = available_next(data, &index, &goals);
        let stat = |n: usize| {
            if save.is_some() {
                n.to_string()
            } else {
                "\u{2013}".into()
            }
        };
        let recorded = data
            .events
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                counted_category(&index.categories[*i])
                    && goals.event_complete(&label(e, "id"), &index.categories[*i])
            })
            .count();
        metrics(
            ui,
            &[
                (
                    "Recorded Events",
                    if save.is_some() {
                        format!("{recorded} / {total}")
                    } else {
                        format!("\u{2013} / {total}")
                    },
                ),
                ("Available Next", stat(next.len())),
                (
                    "Scheduled",
                    stat(
                        save.and_then(|s| s["scheduled"].as_array())
                            .map(Vec::len)
                            .unwrap_or(0),
                    ),
                ),
                (
                    "Radio Queue",
                    stat(
                        save.and_then(|s| s["pending_radio"].as_array())
                            .map(Vec::len)
                            .unwrap_or(0),
                    ),
                ),
            ],
        );
        ui.weak("Some imported events may be unreachable.");
        if save.is_some() {
            crate::ui_polish::collapsing_header(ui, &format!("Available Next ({})", next.len()))
                .id_salt("progression-available-next")
                .default_open(true)
                .show(ui, |ui| {
                    if next.is_empty() {
                        ui.weak("No event has every goal on a trigger route recorded yet.");
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            for id in &next {
                                if ui.link(index.title(id)).clicked() {
                                    self.selected = id.clone();
                                }
                            }
                        });
                    }
                });
        }
        let auto_fit =
            crate::ui_polish::longest_text_width(ui, index.titles.iter().map(String::as_str))
                + ui.spacing().button_padding.x * 2.0
                + crate::ui_polish::SPACE_LG
                + crate::ui_polish::SCROLLBAR_INSET;
        crate::ui_polish::resizable_split_panel(ui, "tools-progression", auto_fit, |ui, side| {
            match side {
                crate::ui_polish::SplitSide::Left => {
                    let displays: Vec<String> = rows
                        .iter()
                        .map(|i| index.title(&label(&data.events[*i], "id")))
                        .collect();
                    let content_width =
                        (ui.available_width() - crate::ui_polish::SCROLLBAR_INSET).max(24.0);
                    let heights =
                        self.timeline_heights
                            .get(ui, content_width, displays.clone(), || {
                                displays
                                    .iter()
                                    .map(|display| {
                                        crate::ui_polish::text_list_row_height(
                                            ui,
                                            display.clone(),
                                            content_width,
                                            None,
                                        )
                                    })
                                    .collect()
                            });
                    crate::ui_polish::bounded_variable_virtual_list_scroll(
                        ui,
                        "timeline-list",
                        &heights,
                        |ui, range| {
                            for row_index in range {
                                let i = rows[row_index];
                                let id = label(&data.events[i], "id");
                                let color = if goals.event_complete(&id, &index.categories[i]) {
                                    GREEN()
                                } else {
                                    ui.visuals().text_color()
                                };
                                let display = &displays[row_index];
                                crate::ui_polish::exact_height_row(
                                    ui,
                                    ("timeline-row", row_index),
                                    heights[row_index],
                                    |ui| {
                                        if crate::ui_polish::selectable_row(
                                            ui,
                                            self.selected == id,
                                            RichText::new(display).color(color),
                                            display,
                                        )
                                        .clicked()
                                        {
                                            self.selected = id.clone();
                                        }
                                    },
                                );
                            }
                        },
                    );
                }
                crate::ui_polish::SplitSide::Right => {
                    crate::ui_polish::central_scroll(ui, "timeline-detail", |ui| {
                        let snapshot = self.progression.snapshot(data, &self.selected.clone());
                        let Some(event) = snapshot
                            .index
                            .by_id
                            .get(&self.selected)
                            .map(|i| &data.events[*i])
                        else {
                            crate::ui_polish::empty_detail_state(ui, "Select an event.");
                            return;
                        };
                        let rules = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
                        crate::ui_polish::heading(ui, snapshot.index.title(&self.selected));
                        if let Some(save) = save {
                            badge(
                                ui,
                                crate::saves::event_status(save, &self.selected),
                                if snapshot.index.done(&goals, &self.selected) {
                                    GREEN()
                                } else {
                                    GOLD()
                                },
                            );
                        }
                        self.progression_synthesis(ui, &snapshot, &goals);
                        self.progression_diagram(ui, &snapshot, &goals);
                        if let Some(seconds) =
                            save.and_then(|s| crate::saves::scheduled_remaining(s, &self.selected))
                        {
                            crate::ui_polish::metric_card(
                                ui,
                                "Remaining on the Saved Game Clock",
                                &crate::format::duration_optional(Some(seconds)),
                                ACCENT(),
                            );
                            ui.add_space(crate::ui_polish::SPACE_SM);
                        }
                        card(ui, |ui| {
                            ui.strong("Trigger Routes");
                            self.progression_tree(ui, &snapshot, &goals, &rules, action);
                        });
                        if let Some(effects) = event["effects"].as_array().filter(|v| !v.is_empty())
                        {
                            card(ui, |ui| {
                                ui.strong("Effects");
                                for effect in effects.iter().filter_map(Value::as_str) {
                                    ui.label(effect_name(data, &rules, effect));
                                }
                            });
                        }
                        crate::ui_polish::collapsing_header(ui, "Technical Details")
                            .id_salt("progression-technical-details")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.label(format!("Record ID: {}", self.selected));
                                if let Some(goal_type) = event["goal_type"].as_i64() {
                                    ui.label(format!("Goal Type: {goal_type}"));
                                }
                                for route in event["routes"].as_array().into_iter().flatten() {
                                    for (label, key) in [("Guard", "guard"), ("Route Kind", "kind")]
                                    {
                                        if let Some(text) =
                                            route[key].as_str().filter(|t| !t.trim().is_empty())
                                        {
                                            ui.label(format!("{label}: {text}"));
                                        }
                                    }
                                }
                                for key in ["conditions", "effects"] {
                                    for text in event[key]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(Value::as_str)
                                    {
                                        ui.label(text);
                                    }
                                }
                                if let Some(source) =
                                    event["source"].as_str().filter(|t| !t.trim().is_empty())
                                {
                                    ui.weak(source);
                                }
                            });
                        if !snapshot.next.is_empty() {
                            crate::ui_polish::collapsing_header(ui, "Next Events")
                                .default_open(true)
                                .show(ui, |ui| {
                                    for id in &snapshot.next {
                                        let title = snapshot.index.title(id);
                                        if crate::ui_polish::selectable_row(
                                            ui,
                                            self.selected == *id,
                                            &title,
                                            &title,
                                        )
                                        .clicked()
                                        {
                                            self.selected = id.clone();
                                        }
                                    }
                                });
                        }
                    });
                }
            }
        });
    }
    /// Plain-language synthesis for the selected event: recorded,
    /// queued, available next, or blocked by the closest route's
    /// missing goals and unverifiable conditions. Judged from
    /// goal records only, with no spoiler gating.
    fn progression_synthesis(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot, goals: &SaveGoals) {
        if !goals.present {
            return;
        }
        let index = &snapshot.index;
        let selected = self.selected.clone();
        card(ui, |ui| {
            if index.done(goals, &selected) {
                ui.strong("Recorded");
                ui.label("Recorded in your save.");
                return;
            }
            if goals.is_pending_radio(&selected) {
                ui.strong("Queued");
                ui.label("Queued on the radio \u{2013} play it to record this event.");
                return;
            }
            if goals.is_scheduled(&selected) {
                ui.strong("Scheduled");
                ui.label("Scheduled on the saved game clock.");
                return;
            }
            let Some(event_index) = index.by_id.get(&selected).copied() else {
                return;
            };
            let routes = &index.routes[event_index];
            if routes.is_empty() {
                ui.strong("Blocked By");
                ui.label(
                    "No trigger route was recovered, so what blocks this cannot be told from the imported data.",
                );
                return;
            }
            let assessments: Vec<RouteAssessment> = routes
                .iter()
                .map(|route| assess_route(index, goals, route))
                .collect();
            if let Some(ready) = assessments.iter().find(|assessment| assessment.ready) {
                ui.strong("Available Next");
                ui.label("Every goal on a trigger route is recorded.");
                if let Some(seconds) = ready.delay {
                    ui.weak(format!(
                        "A wait of {} follows the trigger.",
                        crate::format::duration_optional(Some(seconds))
                    ));
                }
                return;
            }
            ui.strong("Blocked By");
            let all_closed = assessments
                .iter()
                .all(|assessment| !assessment.forbidden_done.is_empty());
            if all_closed {
                ui.label(
                    "A goal that must not complete is recorded, closing every recovered route:",
                );
                let mut blockers: Vec<String> = Vec::new();
                for assessment in &assessments {
                    for id in &assessment.forbidden_done {
                        if !blockers.contains(id) {
                            blockers.push(id.clone());
                        }
                    }
                }
                for id in &blockers {
                    if ui.link(index.title(id)).clicked() {
                        self.selected = index.display(id);
                    }
                }
                return;
            }
            // Closest open route: fewest missing goals and
            // unverifiable conditions.
            let best = assessments
                .iter()
                .filter(|assessment| assessment.forbidden_done.is_empty())
                .min_by_key(|assessment| assessment.missing.len() + assessment.extra.len());
            let Some(best) = best else {
                return;
            };
            for id in &best.missing {
                if ui.link(index.title(id)).clicked() {
                    self.selected = index.display(id);
                }
            }
            for extra in &best.extra {
                ui.label(extra);
            }
            if routes.len() > 1 {
                ui.weak(format!(
                    "Closest of {} routes; other routes may need different goals.",
                    routes.len()
                ));
            }
        });
    }
    /// Full selected-centred DAG: all ancestors and descendants, OR
    /// routes converge on numbered junctions, AND inputs share a
    /// junction, forbidden edges are red, ordered edges gold numbered.
    fn progression_diagram(&mut self, ui: &mut egui::Ui, snapshot: &Snapshot, goals: &SaveGoals) {
        let (nodes, edges) = (&snapshot.nodes, &snapshot.edges);
        if nodes.len() <= 1 && edges.is_empty() {
            ui.weak("No progression connections were recovered for this event.");
            return;
        }
        use std::collections::BTreeMap;
        let min_layer = nodes.iter().map(|(_, l)| *l).min().unwrap_or(0);
        let max_layer = nodes.iter().map(|(_, l)| *l).max().unwrap_or(0);
        let mut columns: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        for (id, layer) in nodes {
            columns.entry(*layer).or_default().push(id.clone());
        }
        for ids in columns.values_mut() {
            ids.sort_by_key(|id| snapshot.index.title(id).to_lowercase());
        }
        let rows = columns.values().map(Vec::len).max().unwrap_or(1);
        let columns_wide = (max_layer - min_layer + 1).max(1) as f32;
        // Fit the diagram to the panel: no horizontal scrollbar.
        // Narrow panels get narrower columns and truncated labels.
        let col_w = (ui.available_width() / columns_wide).clamp(72., 196.);
        let row_h = 58.;
        let width = columns_wide * col_w;
        let height = rows as f32 * row_h + 30.;
        ui.weak(format!(
            "{} connected events, {} connections. Routes are alternatives (OR), inputs on one route are all required (AND).",
            nodes.len(), edges.len()
        ));
        crate::ui_polish::vertical_scroll_area()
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
                for edge in edges.iter().filter(|edge| edge.junction) {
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
                for edge in edges {
                    let (Some(from), Some(to)) = (pos.get(&edge.from), pos.get(&edge.to)) else { continue };
                    // Ordered chain links end at the next node
                    // itself, not at a route junction.
                    let junction = if edge.junction {
                        junctions[&(edge.to.clone(), edge.route)]
                    } else {
                        to.left_center()
                    };
                    let done = snapshot.index.done(goals, &edge.from);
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
                for (id, layer) in nodes {
                    let r = pos[id];
                    let done = snapshot.index.done(goals, id);
                    let color = if *layer == 0 { ACCENT() } else if done { GREEN() } else { MUTED() };
                    ui.painter().rect_filled(r, crate::ui_polish::CARD_RADIUS, crate::ui_polish::CARD_FILL());
                    ui.painter().rect_stroke(r, crate::ui_polish::CARD_RADIUS,
                        Stroke::new(if *layer == 0 { 2_f32 } else { 1_f32 }, color),
                        egui::StrokeKind::Inside);
                    let galley = ui.painter().layout(snapshot.index.title(id),
                        crate::ui_polish::diagram_font(ui, 0.72), color, r.width() - 12.);
                    ui.painter().with_clip_rect(r.shrink(4.)).galley(
                        r.min + egui::vec2(6., 5.), galley, color);
                    if ui.interact(r, ui.id().with(("progression-node", id)), egui::Sense::click())
                        .hover_text_once(snapshot.index.title(id)).clicked() {
                        self.selected = snapshot.index.display(id);
                    }
                }
                crate::ui_polish::painted_label(ui.painter(), rect.left_bottom(), egui::Align2::LEFT_BOTTOM,
                    "Earlier / Selected / Next, numbered circles are alternative routes, red dashed must not complete, gold numbered are ordered",
                    crate::ui_polish::diagram_font(ui, 0.61), MUTED(), rect.width());
            });
    }
    /// Recursive OR/AND tree for the selected event. Every connected
    /// event expands once; repeats link back instead of re-expanding,
    /// so shared prerequisites cannot blow up the tree.
    fn progression_tree(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &Snapshot,
        goals: &SaveGoals,
        rules: &crate::planning::Data,
        action: &mut Option<Action>,
    ) {
        let mut expanded = BTreeSet::new();
        let selected = self.selected.clone();
        self.tree_event(
            ui,
            snapshot,
            goals,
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
        snapshot: &Snapshot,
        goals: &SaveGoals,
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
            let done = snapshot.index.done(goals, id);
            badge(
                ui,
                if done {
                    "Recorded"
                } else if goals.present {
                    "Not Recorded"
                } else {
                    ""
                },
                if done { GREEN() } else { MUTED() },
            );
            if ui.link(snapshot.index.title(id)).clicked() {
                self.selected = snapshot.index.display(id);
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
        let Some(event_index) = snapshot.index.by_id.get(id).copied() else {
            return;
        };
        for (tech, mode) in &snapshot.index.unlocks[event_index] {
            // Legacy unlocks name the localized label; resolve it to
            // the canonical tech so Open Blueprint lands on a real
            // entry. An ambiguous label gets no button.
            let resolved = rules.resolve_tech(tech);
            let dead_listing = *mode == Some(0)
                && blueprint_listing_is_dead(
                    rules,
                    &snapshot.index.unlocks,
                    tech,
                    resolved.as_deref(),
                );
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.label(format!(
                    "{} {}{}",
                    blueprint_mode_label(*mode),
                    resolved
                        .as_deref()
                        .map(|t| rules.display_name(t))
                        .unwrap_or_else(|| tech.to_owned()),
                    if dead_listing {
                        " (no known unlock route)"
                    } else {
                        ""
                    }
                ));
                if let Some(resolved) = resolved
                    && ui.small_button("Open Blueprint").clicked()
                {
                    *action = Some(Action::Blueprint(resolved));
                }
            });
        }
        let routes = &snapshot.index.routes[event_index];
        if routes.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(indent + 18.);
                ui.weak("No trigger route recovered.");
            });
            return;
        }
        path.push(id.to_owned());
        for (route_index, route) in routes.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                ui.add_space(indent + 18.);
                badge(ui, &format!("Route {}", route_index + 1), ACCENT());
                if routes.len() > 1 {
                    ui.weak("OR");
                }
                let condition = if route.condition.is_empty() {
                    String::new()
                } else {
                    condition_name(&snapshot.index, &route.condition)
                };
                if !condition.is_empty() {
                    ui.label(condition);
                }
                if let Some(seconds) = route.delay {
                    ui.weak(format!(
                        "Then wait {}",
                        crate::format::duration_optional(Some(seconds))
                    ));
                }
            });
            if !route.required.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    ui.weak("All Required (AND):");
                });
                for required in &route.required {
                    self.tree_event(
                        ui,
                        snapshot,
                        goals,
                        rules,
                        action,
                        &snapshot.index.display(required),
                        depth + 2,
                        expanded,
                        path,
                    );
                }
            }
            if !route.ordered.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    ui.weak("In Order:");
                });
                for (i, ordered) in route.ordered.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.add_space(indent + 54.);
                        badge(ui, &format!("{}", i + 1), GOLD());
                    });
                    self.tree_event(
                        ui,
                        snapshot,
                        goals,
                        rules,
                        action,
                        &snapshot.index.display(ordered),
                        depth + 3,
                        expanded,
                        path,
                    );
                }
            }
            for forbidden in &route.forbidden {
                ui.horizontal(|ui| {
                    ui.add_space(indent + 36.);
                    badge(ui, "Must Not Complete", RED());
                    if ui.link(snapshot.index.title(forbidden)).clicked() {
                        self.selected = snapshot.index.display(forbidden);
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
        // Legacy effect text keeps its mode: the old
        // make-available phrase is a full unlock, and the old
        // scanner-progress phrase is PDA listing only, with no
        // fragment progress.
        let legacy = serde_json::json!({"effects":[
            "Add scanner blueprint progress/unlockable: Mobile vehicle bay.",
            "Make blueprint available: Ion battery."
        ]});
        assert_eq!(
            blueprint_unlocks(&legacy),
            vec![
                ("Mobile vehicle bay".into(), Some(0)),
                ("Ion battery".into(), Some(1))
            ]
        );
        let current = serde_json::json!({"effects":[
            "Reveal locked blueprint in PDA: Mobile vehicle bay.",
            "Add blueprint to PDA list: Seamoth.",
            "Unlock blueprint: Ion battery."
        ]});
        assert_eq!(
            blueprint_unlocks(&current),
            vec![
                ("Mobile vehicle bay".into(), Some(0)),
                ("Seamoth".into(), Some(0)),
                ("Ion battery".into(), Some(1))
            ]
        );
        assert_eq!(blueprint_mode_label(Some(0)), "Reveals locked blueprint:");
        assert_eq!(blueprint_mode_label(Some(1)), "Unlocks blueprint:");
        // A locked reveal for a blueprint with no scan, data box,
        // default or granting event is dead table data; a listing
        // for a scannable blueprint, or one another event grants,
        // is not.
        let rules: crate::planning::Data = serde_json::from_value(serde_json::json!({
            "tech_ids": {"RemovedBlade": 1, "Scannable": 2, "Granted": 3},
            "names": {"RemovedBlade": "Removed blade", "Scannable": "Scannable",
                      "Granted": "Granted"},
            "blueprints": {
                "RemovedBlade": [{"kind": "event", "id": "Log", "mode": 0}],
                "Scannable": [{"kind": "scan", "tech": "ScannableFragment"}]
            }
        }))
        .unwrap();
        let unlocks = vec![vec![("Granted".to_owned(), Some(1))]];
        assert!(blueprint_listing_is_dead(
            &rules,
            &unlocks,
            "Removed blade",
            Some("RemovedBlade")
        ));
        assert!(!blueprint_listing_is_dead(
            &rules,
            &unlocks,
            "Scannable",
            Some("Scannable")
        ));
        assert!(!blueprint_listing_is_dead(
            &rules,
            &unlocks,
            "Granted",
            Some("Granted")
        ));
    }
    #[test]
    fn self_preconditions_are_not_shown_as_connections() {
        let event = serde_json::json!({"id":"Download","routes":[
            {"required":["Download","Other"],"forbidden":["Download"],"ordered_predecessors":["Download","First"]}
        ]});
        let route = &parse_routes(&event)[0];
        assert_eq!(route.required, vec!["Other"]);
        assert!(route.forbidden.is_empty());
        assert_eq!(route.ordered, vec!["First"]);
    }
    #[test]
    fn forbidden_edges_do_not_layer_or_pull_their_own_chain() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"Target","routes":[{"required":["A"],"forbidden":["X"]}]}),
                serde_json::json!({"id":"A","routes":[]}),
                serde_json::json!({"id":"X","routes":[{"required":["Deep"]}]}),
                serde_json::json!({"id":"Deep","routes":[]}),
                serde_json::json!({"id":"Z","routes":[{"forbidden":["Target"]}]}),
                serde_json::json!({"id":"W","routes":[{"required":["Z"]}]}),
            ],
            ..Default::default()
        };
        let (nodes, edges) = progression_graph(&data, "Target");
        let layer = |id: &str| nodes.iter().find(|(n, _)| n == id).map(|(_, l)| *l);
        assert_eq!(layer("A"), Some(-1));
        // Shown beside the event it gates, but neither its own
        // prerequisite nor the event gated by the selected one
        // drags a further chain into the graph.
        assert_eq!(layer("X"), Some(-1));
        assert_eq!(layer("Deep"), None);
        assert_eq!(layer("Z"), Some(1));
        assert_eq!(layer("W"), None);
        assert_eq!(
            edges
                .iter()
                .filter(|e| e.kind == EdgeKind::Forbidden)
                .count(),
            2
        );
    }
    #[test]
    fn ordered_chain_links_do_not_collide_with_route_junctions() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"Target","routes":[{"ordered_predecessors":["O1","O2"]}]}),
                serde_json::json!({"id":"O1","routes":[]}),
                // O2 has its own route 0, the same index as Target's.
                serde_json::json!({"id":"O2","routes":[{"required":["A"]}]}),
                serde_json::json!({"id":"A","routes":[]}),
            ],
            ..Default::default()
        };
        let (_, edges) = progression_graph(&data, "Target");
        let chain = edges
            .iter()
            .find(|e| e.from == "O1" && e.to == "O2")
            .expect("ordered chain link");
        assert!(!chain.junction);
        assert!(
            edges
                .iter()
                .filter(|e| e.to == "O2" && e.junction)
                .all(|e| e.from == "A")
        );
        assert!(
            edges
                .iter()
                .any(|e| e.from == "O2" && e.to == "Target" && e.junction)
        );
    }
    #[test]
    fn route_and_edge_dedup_keep_distinct_kinds() {
        let event = serde_json::json!({"routes":[
            {"required":["A"],"kind":"story"},
            {"required":["A"],"kind":"radio"},
            {"required":["A"],"kind":"story"}
        ]});
        assert_eq!(parse_routes(&event).len(), 2);
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"Target","routes":[
                    {"required":["A","A"],"forbidden":["A","A"],"ordered_predecessors":["A","A"]}
                ]}),
                serde_json::json!({"id":"A","routes":[]}),
            ],
            ..Default::default()
        };
        let (_, edges) = progression_graph(&data, "Target");
        let kinds: Vec<_> = edges
            .iter()
            .filter(|e| e.from == "A" && e.to == "Target")
            .map(|e| e.kind.clone())
            .collect();
        assert_eq!(
            kinds,
            vec![
                EdgeKind::Required,
                EdgeKind::Forbidden,
                EdgeKind::Ordered(0),
                EdgeKind::Ordered(1),
            ]
        );
    }
    #[test]
    fn progression_cache_reuses_index_and_graph_until_inputs_change() {
        let mut data = Knowledge {
            events: vec![
                serde_json::json!({"id":"Target","title":"Target","category":"Story Goals","routes":[{"required":["A"]}]}),
                serde_json::json!({"id":"A","title":"Alpha","category":"Story Goals","routes":[]}),
                serde_json::json!({"id":"Next","title":"Next","category":"Radio","routes":[{"required":["Target"]}]}),
            ],
            events_revision: 7,
            ..Default::default()
        };
        let mut cache = Cache::default();
        // Initial All filter with no search must populate immediately,
        // not serve the empty default rows.
        assert_eq!(cache.rows(&data, "", "").len(), 3);
        let first = cache.snapshot(&data, "Target");
        let again = cache.snapshot(&data, "Target");
        assert!(std::sync::Arc::ptr_eq(&first, &again));
        assert_eq!(first.next, vec!["Next"]);
        let rows = cache.rows(&data, "", "alp");
        assert_eq!(*rows, vec![1]);
        assert!(std::sync::Arc::ptr_eq(&rows, &cache.rows(&data, "", "alp")));
        let other = cache.snapshot(&data, "A");
        assert!(!std::sync::Arc::ptr_eq(&first, &other));
        assert!(std::sync::Arc::ptr_eq(&first.index, &other.index));
        data.events_revision = 8;
        let refreshed = cache.snapshot(&data, "A");
        assert!(!std::sync::Arc::ptr_eq(&other.index, &refreshed.index));
    }
    #[test]
    fn cross_link_selection_resolves_playback_keys_and_rejects_unknown() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"RadioA","category":"Radio","routes":[]}),
                serde_json::json!({"id":"StoryA","category":"Story Goals","routes":[]}),
            ],
            ..Default::default()
        };
        let index = EventIndex::build(&data);
        assert_eq!(
            valid_selection(&index, "OnPlayRadioA").as_deref(),
            Some("RadioA")
        );
        assert_eq!(valid_selection(&index, "StoryA").as_deref(), Some("StoryA"));
        assert_eq!(valid_selection(&index, "OnPlayMissing"), None);
        assert_eq!(valid_selection(&index, "Missing"), None);
    }
    #[test]
    fn available_next_and_blocked_by_follow_goal_records() {
        let data = Knowledge {
            events: vec![
                serde_json::json!({"id":"A","title":"Alpha","category":"Story Goals","routes":[]}),
                serde_json::json!({"id":"B","title":"Beta","category":"Radio","message":"This is Beta calling","routes":[{"required":["A"],"condition":"All prerequisite story goals completed: A."}]}),
                serde_json::json!({"id":"C","title":"Gamma","category":"World Events","routes":[{"required":["A","B"]}]}),
                serde_json::json!({"id":"D","title":"Delta","category":"Story Goals","routes":[{"required":["A"],"condition":"Add Titanium to inventory."}]}),
                serde_json::json!({"id":"E","title":"Epsilon","category":"Story Goals","routes":[{"required":["A"],"forbidden":["A"]}]}),
                serde_json::json!({"id":"F","title":"Zeta","category":"Story Goals","routes":[{"required":["A"]}]}),
            ],
            ..Default::default()
        };
        let index = EventIndex::build(&data);
        let save = serde_json::json!({
            "completed_goals": ["A"],
            "scheduled": [{"goal": "F"}],
        });
        let goals = SaveGoals::build(Some(&save));
        // B is ready; C still needs B, D needs an item goal
        // records cannot verify, E is closed by its forbidden
        // goal, and F is already scheduled.
        assert_eq!(available_next(&data, &index, &goals), vec!["B"]);
        let blocked = assess_route(&index, &goals, &index.routes[2][0]);
        assert_eq!(blocked.missing, vec!["B"]);
        assert!(!blocked.ready);
        let item_route = assess_route(&index, &goals, &index.routes[3][0]);
        assert!(item_route.missing.is_empty());
        assert_eq!(item_route.extra.len(), 1);
        assert!(item_route.extra[0].starts_with("Acquire"));
        let closed = assess_route(&index, &goals, &index.routes[4][0]);
        assert_eq!(closed.forbidden_done, vec!["A"]);
        // Search covers message and condition text, not just titles.
        assert!(index.search_lower[1].contains("beta calling"));
        assert!(index.search_lower[3].contains("add titanium to inventory"));
        // No save: nothing is claimed available.
        assert!(available_next(&data, &index, &SaveGoals::build(None)).is_empty());
    }
}
