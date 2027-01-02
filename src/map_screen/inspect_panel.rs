//! Inspect panel: the "Inspect" section header, one subheading
//! per entity kind beneath it, storage grids belonging to their
//! host, and browser-style history. Left-aligned, no explainer
//! text. A known-size container keeps its exact-repack icon
//! grid; only items with an unknown size fall back to a list
//! below the grid, never the whole container.

use super::*;
use crate::inspect::{CodeContainer, GridItem, inventory_grid, item_size, resolve_container_size};
use serde_json::Value;

type LayerGroups = Vec<(Option<i32>, Vec<(usize, String)>)>;
/// (deck name, level, Y range, polygons) for deck derivation.
type DeckEntry<'a> = (
    &'a str,
    Option<i32>,
    [f32; 2],
    &'a [crate::save_map::Polygon],
);
type CyclopsPieceGroups = Vec<(Option<String>, Vec<(usize, String)>)>;

/// One storage section: title, salt, items, grid size, host id
/// and TechType, and the container's world position when saved.
struct StorageSection {
    title: String,
    salt: String,
    items: Vec<ItemRef>,
    size: Option<[u32; 2]>,
    host_id: String,
    tech: String,
    position: Option<[f32; 3]>,
    /// Size-unit capacity for alien containment; no grid.
    capacity: Option<u64>,
    /// Plant-placement storage, distinct from creature capacity.
    planter: bool,
}

/// TechTypes the player deploys rather than builds into a base.
const DEPLOYABLE_TECH: &[&str] = &[
    "Beacon",
    "GravSphere",
    "SmallStorage",
    "MapRoomCamera",
    "Constructor",
    "DiveReel",
    "Flare",
];

/// One drawn history arrow button. `forward` points right,
/// otherwise left. Theme text colour when enabled, muted when
/// disabled; tooltip in both states. Returns clicked.
fn arrow_button(ui: &mut egui::Ui, forward: bool, enabled: bool, tooltip: &str) -> bool {
    let size = egui::vec2(
        crate::ui_polish::RIGHT_CHECKBOX_TARGET,
        crate::ui_polish::RIGHT_CHECKBOX_TARGET,
    );
    let response = ui.add_enabled(enabled, egui::Button::new("").min_size(size));
    let response = if enabled {
        response.hover_text_once(tooltip)
    } else {
        response.disabled_hover_text_once(tooltip)
    };
    let rect = response.rect.shrink(7.0);
    let colour = if enabled {
        crate::ui_polish::TEXT()
    } else {
        crate::ui_polish::MUTED()
    };
    let stroke = egui::Stroke::new(1.8_f32, colour);
    let centre_y = rect.center().y;
    let (tip_x, tail_x) = if forward {
        (rect.right(), rect.left())
    } else {
        (rect.left(), rect.right())
    };
    let head = rect.width() * 0.45;
    let head_x = if forward { tip_x - head } else { tip_x + head };
    let painter = ui.painter();
    painter.line_segment(
        [egui::pos2(tail_x, centre_y), egui::pos2(tip_x, centre_y)],
        stroke,
    );
    painter.line_segment(
        [egui::pos2(tip_x, centre_y), egui::pos2(head_x, rect.top())],
        stroke,
    );
    painter.line_segment(
        [
            egui::pos2(tip_x, centre_y),
            egui::pos2(head_x, rect.bottom()),
        ],
        stroke,
    );
    response.clicked()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn position_of(value: &Value) -> Option<[f32; 3]> {
    let items = value.as_array()?;
    if items.len() < 3 {
        return None;
    }
    let point = [
        items[0].as_f64()? as f32,
        items[1].as_f64()? as f32,
        items[2].as_f64()? as f32,
    ];
    point.iter().all(|v| v.is_finite()).then_some(point)
}

fn fmt_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 100_000.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.1}")
    }
}

/// Subheading for a saved structure. Exactly one of the Inspect
/// subheadings; the category is a subheading, never a badge.
fn structure_subheading(kind: &str, tech: &str) -> &'static str {
    match kind {
        "Base" => "Base Data",
        "Seamoth" | "PrawnSuit" | "Cyclops" => "Vehicle Data",
        "Lifepod" => "Lifepod Data",
        "Constructable" if DEPLOYABLE_TECH.contains(&tech) => "Deployable Data",
        _ => "Object Data",
    }
}

/// Subheading for a saved map object.
fn save_object_subheading(kind: &str, category: &str, tech: &str) -> &'static str {
    if category == "Player" || kind == "Player" {
        "Player Data"
    } else if kind == "Vehicle" || matches!(tech, "Seamoth" | "Exosuit" | "Cyclops") {
        "Vehicle Data"
    } else if kind == "Lifepod" || category == "Lifepod" {
        "Lifepod Data"
    } else if DEPLOYABLE_TECH.contains(&tech) {
        "Deployable Data"
    } else {
        "Object Data"
    }
}

/// Deck names arrive joined by commas (the rooms on one deck
/// level); split them back into separate names for display
/// instead of one comma paragraph.
fn split_deck_names(deck: &str) -> Vec<&str> {
    deck.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect()
}

/// Whether a saved object was player-built, from its saved
/// components. Built-in Cyclops lockers are child hosts without
/// a Constructable component; a locker the player built inside
/// the Cyclops carries one.
fn is_constructable(components: &[String]) -> bool {
    components
        .iter()
        .any(|component| component == "Constructable" || component == "ConstructableBase")
}

fn point_in_polygon_xz(point: [f32; 3], polygon: &crate::save_map::Polygon) -> bool {
    let inside = |ring: &[[f32; 3]]| {
        let mut inside = false;
        let mut previous = ring.last();
        for current in ring {
            if let Some(previous) = previous
                && (current[2] > point[2]) != (previous[2] > point[2])
            {
                let x = current[0]
                    + (point[2] - current[2]) * (previous[0] - current[0])
                        / (previous[2] - current[2]);
                if point[0] < x {
                    inside = !inside;
                }
            }
            previous = Some(current);
        }
        inside
    };
    inside(&polygon.exterior) && !polygon.holes.iter().any(|hole| inside(hole))
}

/// Deck label for a world position, derived from the structure's
/// deck entries (name, level, Y range, polygons): the smallest
/// deck polygon containing the point at a matching height, else
/// the one deck whose height range contains it. `None` when the
/// deck cannot be derived, so callers fall back to position.
fn deck_for_position(position: [f32; 3], decks: &[DeckEntry<'_>]) -> Option<String> {
    let label = |deck: &str, level: Option<i32>| match level {
        Some(level) => format!("Level {level}"),
        None if !deck.is_empty() => deck.to_owned(),
        None => String::new(),
    };
    let height_matches =
        |y_range: [f32; 2]| position[1] >= y_range[0] - 1.0 && position[1] <= y_range[1] + 1.0;
    let mut polygon_match: Option<(f32, String)> = None;
    for (deck, level, y_range, polygons) in decks {
        if !height_matches(*y_range) {
            continue;
        }
        for polygon in *polygons {
            if !point_in_polygon_xz(position, polygon) {
                continue;
            }
            let area = polygon.exterior.iter().fold(
                [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ],
                |mut bounds, point| {
                    bounds[0] = bounds[0].min(point[0]);
                    bounds[1] = bounds[1].min(point[2]);
                    bounds[2] = bounds[2].max(point[0]);
                    bounds[3] = bounds[3].max(point[2]);
                    bounds
                },
            );
            let area = (area[2] - area[0]).abs() * (area[3] - area[1]).abs();
            let text = label(deck, *level);
            if !text.is_empty() && polygon_match.as_ref().is_none_or(|(best, _)| area < *best) {
                polygon_match = Some((area, text));
            }
        }
    }
    if let Some((_, text)) = polygon_match {
        return Some(text);
    }
    let mut labels: Vec<String> = Vec::new();
    for (deck, level, y_range, _) in decks {
        if height_matches(*y_range) {
            let text = label(deck, *level);
            if !text.is_empty() && !labels.contains(&text) {
                labels.push(text);
            }
        }
    }
    match labels.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// Title for one of several same-named lockers: deck and world
/// position when known, deck or position alone when only one is
/// known, and the occurrence number only when neither is.
fn disambiguated_title(
    name: &str,
    deck: Option<&str>,
    position: Option<[f32; 3]>,
    occurrence: usize,
) -> String {
    let position = position
        .map(|position| format!("{:.1}, {:.1}, {:.1}", position[0], position[1], position[2]));
    match (deck, position) {
        (Some(deck), Some(position)) => format!("{name} – {deck}, {position}"),
        (Some(deck), None) => format!("{name} – {deck}"),
        (None, Some(position)) => format!("{name} – {position}"),
        (None, None) => format!("{name} {occurrence}"),
    }
}

/// Authored built-in locker positions with no serialized
/// container host covering them (within 3 m, the same match the
/// deck-entry locker check uses). Each covered position covers
/// at most one authored locker.
fn unmatched_authored_lockers(authored: &[[f32; 3]], covered: &[[f32; 3]]) -> Vec<[f32; 3]> {
    let mut remaining: Vec<[f32; 3]> = covered.to_vec();
    authored
        .iter()
        .filter(|position| {
            let matched = remaining.iter().position(|host| {
                ((host[0] - position[0]).powi(2)
                    + (host[1] - position[1]).powi(2)
                    + (host[2] - position[2]).powi(2))
                .sqrt()
                    < 3.0
            });
            match matched {
                Some(index) => {
                    remaining.remove(index);
                    false
                }
                None => true,
            }
        })
        .copied()
        .collect()
}

/// (id, tech, name, order) for one inspect item.
type ItemRef = (String, String, String, usize);

fn item_ref(item: &Value) -> ItemRef {
    (
        text(item, "id"),
        text(item, "tech"),
        text(item, "name"),
        item["order"].as_u64().unwrap_or(0) as usize,
    )
}

/// Ancestor ids of a snapshot record, nearest first. Older
/// snapshots without the field fall back to the raw parent.
fn ancestor_ids(value: &Value) -> Vec<String> {
    let ids: Vec<String> = value["ancestor_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(str::to_owned))
        .collect();
    if !ids.is_empty() {
        return ids;
    }
    let parent = text(value, "parent_id");
    if parent.is_empty() {
        Vec::new()
    } else {
        vec![parent]
    }
}

/// Whether an item is nested inside another inspect item:
/// some ancestor before its container host is itself an item.
/// The container host may be an item (storage module); only an
/// item between this item and that host makes it nested.
fn is_nested_item(item: &Value, item_ids: &BTreeSet<String>) -> bool {
    let container = text(item, "container_id");
    let ancestors = ancestor_ids(item);
    let upto = ancestors
        .iter()
        .position(|id| id == &container)
        .unwrap_or(ancestors.len());
    ancestors[..upto].iter().any(|id| item_ids.contains(id))
}

impl Atlas {
    /// Borrowed snapshot slices: cloning thousands of item
    /// records per frame would stall the panel on a large save.
    fn snapshot_items(&self) -> &[Value] {
        self.save
            .as_ref()
            .and_then(|save| save["inspect_items"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    fn snapshot_host_equipment(&self) -> &[Value] {
        self.save
            .as_ref()
            .and_then(|save| save["host_equipment"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    fn snapshot_containers(&self) -> &[Value] {
        self.save
            .as_ref()
            .and_then(|save| save["containers"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    /// Back/Forward arrow buttons, fully right-aligned at the
    /// far edge of the Inspect card, separate from the
    /// subheading text. Arrows are drawn, not font glyphs: the
    /// arrow symbols are absent from egui's Proportional fonts
    /// and rendered as missing-glyph boxes. Disabled states and
    /// tooltips follow the history.
    fn history_arrows(&mut self, ui: &mut egui::Ui) {
        let can_back = self.inspect_history.can_back();
        let can_forward = self.inspect_history.can_forward();
        let mut go_back = false;
        let mut go_forward = false;
        // Align::Min, never Center: a centred right-to-left row
        // expands to the full available height, which pushed the
        // empty-state arrows to the vertical middle of a huge
        // card and the "Select a marker" text below the fold.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
            // Right-to-left: Forward first, so Back sits left of
            // Forward with the pair pinned to the right edge.
            go_forward = arrow_button(ui, true, can_forward, "Forward");
            go_back = arrow_button(ui, false, can_back, "Back");
        });
        if go_back {
            self.history_back();
        }
        if go_forward {
            self.history_forward();
        }
    }

    /// Subheading row directly beneath the "Inspect" section
    /// header: the subheading as text at the left, a Save Data
    /// badge beside it for save-sourced entities only, and the
    /// history arrows pinned to the far right edge of the card
    /// on the same row. Hand-placed Marker Data and imported
    /// objects carry no badge.
    fn subheading_row(&mut self, ui: &mut egui::Ui, subheading: &str, save_data: bool) {
        ui.horizontal(|ui| {
            ui.strong(subheading);
            if save_data {
                crate::ui_polish::badge(ui, "Save Data", crate::ui_polish::MUTED());
            }
            self.history_arrows(ui);
        });
    }

    fn header(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        subheading: &str,
        position: Option<[f32; 3]>,
        save_data: bool,
    ) {
        self.subheading_row(ui, subheading, save_data);
        crate::ui_polish::heading(ui, title);
        if let Some(position) = position {
            crate::ui_polish::coordinates(ui, position);
            if ui.button("Copy Coordinates").clicked() {
                ui.ctx().copy_text(format!(
                    "{:.1} {:.1} {:.1}",
                    position[0], position[1], position[2]
                ));
            }
        }
    }

    /// One storage section. Known-size items draw in the exact
    /// repack icon grid; unknown-size items list below it. One
    /// unknown item never demotes the whole grid to a list. An
    /// unknown container size still lists every item, since no
    /// grid dimensions are known to repack into. Returns a
    /// clicked item id for the caller to navigate to.
    #[allow(clippy::too_many_arguments)]
    fn container_section(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        items: &[ItemRef],
        size: Option<[u32; 2]>,
        capacity: Option<u64>,
        salt: &str,
        expandable: bool,
        default_open: bool,
    ) -> Option<String> {
        let mut clicked = None;
        // Creature capacity (alien containment) is a list under
        // a collapsible Capacity header, never a grid.
        let title = if let Some(capacity) = capacity {
            let used: u64 = items
                .iter()
                .map(|(_, tech, _, _)| {
                    item_size(&self.tech_info, tech)
                        .map(|size| u64::from(size[0]))
                        .unwrap_or(1)
                })
                .sum();
            format!("Capacity – {used} / {capacity}")
        } else {
            title.to_owned()
        };
        let expandable = expandable || capacity.is_some();
        let mut body = |ui: &mut egui::Ui, this: &mut Self| {
            if items.is_empty() {
                ui.weak("No items.");
                return;
            }
            let planning = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
            let mut grid_items: Vec<GridItem> = Vec::new();
            let mut listed: Vec<&ItemRef> = Vec::new();
            for item in items {
                let (id, tech, name, order) = item;
                match (size, item_size(&this.tech_info, tech)) {
                    (Some(_), Some(item_size)) => grid_items.push(GridItem {
                        id: id.clone(),
                        tech: tech.clone(),
                        name: if name.is_empty() {
                            tech.clone()
                        } else {
                            name.clone()
                        },
                        size: item_size,
                        tech_id: planning.tech_ids.get(tech).copied(),
                        order: *order,
                    }),
                    _ => listed.push(item),
                }
            }
            if let Some(size) = size
                && !grid_items.is_empty()
            {
                let root = crate::storage::data_dir();
                let revision = planning.icons_revision;
                let ctx = ui.ctx().clone();
                let cache = &mut this.inspect_icons;
                if let Some(id) = inventory_grid(ui, salt, size, &grid_items, |item| {
                    let path = planning.item_icon(&item.tech)?;
                    cache.get(&ctx, &root, path, revision)
                }) {
                    clicked = Some(id);
                }
            }
            for (id, tech, name, _) in listed {
                let label = if name.is_empty() { tech } else { name };
                ui.horizontal(|ui| {
                    let root = crate::storage::data_dir();
                    if let Some(path) = planning.item_icon(tech)
                        && let Some(texture) =
                            this.inspect_icons
                                .get(ui.ctx(), &root, path, planning.icons_revision)
                    {
                        let (rect, _) = ui.allocate_exact_size(
                            egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
                            egui::Sense::hover(),
                        );
                        crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
                    }
                    if ui.selectable_label(false, label).clicked() {
                        clicked = Some(id.clone());
                    }
                });
            }
        };
        if expandable {
            crate::ui_polish::collapsing_header(ui, &title)
                .id_salt(("inspect-container", salt))
                .default_open(default_open)
                .show(ui, |ui| body(ui, self));
        } else {
            // An empty title is a grid under a shared heading
            // (merged planter sections); no heading of its own.
            if !title.is_empty() {
                ui.strong(&title);
            }
            body(ui, self);
        }
        clicked
    }

    /// Owned storage section data for containers owned by one
    /// host. `owner_match` also takes containers whose owner is
    /// the host (vehicle/lifepod attached storage); base pieces
    /// use host match only, so a locker grid belongs to the
    /// locker. Rendering is separate because it navigates.
    fn storage_section_data(
        &self,
        host_id: &str,
        owner_match: bool,
        size_override: Option<CodeContainer>,
    ) -> Vec<StorageSection> {
        if host_id.is_empty() {
            return Vec::new();
        }
        let structure_ids: BTreeSet<&str> = self
            .save_map
            .structures
            .iter()
            .map(|structure| structure.id.as_str())
            .collect();
        let containers: Vec<&Value> = self
            .snapshot_containers()
            .iter()
            .filter(|container| {
                container_belongs_to_host(
                    &text(container, "host_id"),
                    &ancestor_ids(container),
                    &text(container, "owner_id"),
                    host_id,
                    owner_match,
                    &structure_ids,
                )
            })
            .collect();
        let all_items = self.snapshot_items();
        if containers.is_empty() {
            // Code-built containers (bioreactor, planter) have
            // no container record; items group by host.
            let item_ids: BTreeSet<String> =
                all_items.iter().map(|item| text(item, "id")).collect();
            let direct: Vec<ItemRef> = all_items
                .iter()
                .filter(|item| text(item, "container_id") == host_id)
                .filter(|item| !is_nested_item(item, &item_ids))
                .map(item_ref)
                .collect();
            if direct.is_empty() {
                return Vec::new();
            }
            let tech = self
                .save_map
                .objects
                .iter()
                .find(|object| object.id == host_id)
                .map(|object| object.tech.clone())
                .unwrap_or_default();
            let code = code_size(&tech, "", size_override);
            let size = resolve_container_size(&self.tech_info, &tech, code);
            return vec![StorageSection {
                title: "Storage".to_owned(),
                salt: host_id.to_owned(),
                items: direct,
                size,
                host_id: host_id.to_owned(),
                tech,
                position: None,
                capacity: None,
                planter: false,
            }];
        }
        let wanted: BTreeSet<&str> = containers
            .iter()
            .flat_map(|container| {
                container["item_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str())
            })
            .collect();
        let by_id: BTreeMap<String, ItemRef> = all_items
            .iter()
            .filter(|item| wanted.contains(text(item, "id").as_str()))
            .map(|item| (text(item, "id"), item_ref(item)))
            .collect();
        containers
            .iter()
            .map(|container| {
                let items: Vec<ItemRef> = container["item_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str())
                    .filter_map(|id| by_id.get(id).cloned())
                    .collect();
                let tech = text(container, "tech");
                let component = text(container, "component");
                let code = code_size(&tech, &component, size_override);
                let capacity = container["capacity"].as_u64();
                let size = if capacity.is_some() {
                    None
                } else {
                    resolve_container_size(&self.tech_info, &tech, code)
                };
                let name = text(container, "name");
                let planter = container["planter"].as_bool() == Some(true);
                StorageSection {
                    title: if planter {
                        "Plants".to_owned()
                    } else if name.is_empty() {
                        "Storage".to_owned()
                    } else {
                        name
                    },
                    salt: text(container, "id"),
                    items,
                    size,
                    host_id: text(container, "host_id"),
                    tech,
                    position: position_of(&container["position"]),
                    capacity,
                    planter,
                }
            })
            .collect()
    }

    fn render_storage_sections(
        &mut self,
        ui: &mut egui::Ui,
        sections: &[StorageSection],
        expandable: bool,
        default_open: bool,
    ) {
        let mut clicked = None;
        // Creature capacity first, then plant placement, then
        // ordinary storage (alien containment shows both). The
        // large-room containment has two planter containers:
        // one Plants heading over both grids, never two headings.
        for group in storage_render_groups(sections) {
            let merged_planter = group.len() > 1 && sections[group[0]].planter;
            if merged_planter {
                let salt = sections[group[0]].salt.clone();
                let mut grids = |ui: &mut egui::Ui, this: &mut Self| {
                    for index in &group {
                        let section = &sections[*index];
                        if let Some(id) = this.container_section(
                            ui,
                            "",
                            &section.items,
                            section.size,
                            section.capacity,
                            &section.salt,
                            false,
                            true,
                        ) {
                            clicked = Some(id);
                        }
                    }
                };
                if expandable {
                    crate::ui_polish::collapsing_header(ui, "Plants")
                        .id_salt(("inspect-planter", salt))
                        .default_open(default_open)
                        .show(ui, |ui| grids(ui, self));
                } else {
                    ui.strong("Plants");
                    grids(ui, self);
                }
                continue;
            }
            for index in group {
                let section = &sections[index];
                if let Some(id) = self.container_section(
                    ui,
                    &section.title,
                    &section.items,
                    section.size,
                    section.capacity,
                    &section.salt,
                    expandable,
                    default_open,
                ) {
                    clicked = Some(id);
                }
            }
        }
        if let Some(id) = clicked {
            self.navigate_item(id);
        }
    }

    fn storage_sections(
        &mut self,
        ui: &mut egui::Ui,
        host_id: &str,
        owner_match: bool,
        size_override: Option<CodeContainer>,
        expandable: bool,
    ) {
        let sections = self.storage_section_data(host_id, owner_match, size_override);
        self.render_storage_sections(ui, &sections, expandable, true);
    }

    /// Installed equipment-slot items for one host (chargers,
    /// nuclear reactor, decoy tube, upgrade consoles, vehicle
    /// slots not already listed as modules), through the same
    /// icon-list component as other inventories. A host claims
    /// equipment on itself or a descendant node; `exclude`
    /// drops components already shown elsewhere for this host.
    fn host_equipment_section(&mut self, ui: &mut egui::Ui, host_id: &str, exclude: &[&str]) {
        if host_id.is_empty() {
            return;
        }
        let items: Vec<ItemRef> = self
            .snapshot_host_equipment()
            .iter()
            .filter(|entry| {
                !exclude.contains(&text(entry, "component").as_str())
                    && (text(entry, "host_id") == host_id
                        || ancestor_ids(entry).iter().any(|id| id == host_id))
            })
            .enumerate()
            .map(|(order, entry)| {
                let name = text(entry, "name");
                let name = if name.is_empty() {
                    text(entry, "tech")
                } else {
                    name
                };
                let slot = text(entry, "slot");
                (
                    text(entry, "id"),
                    text(entry, "tech"),
                    if slot.is_empty() {
                        name
                    } else {
                        format!("{} – {name}", equipment_slot_label(&slot))
                    },
                    order,
                )
            })
            .collect();
        if items.is_empty() {
            return;
        }
        if let Some(id) = self.container_section(
            ui,
            "Equipment",
            &items,
            None,
            None,
            &format!("host-equipment-{host_id}"),
            false,
            true,
        ) {
            self.navigate_item(id);
        }
    }

    /// Items nested inside one host item/object (battery in a
    /// tool, loaded propulsion item, container-in-container),
    /// through the same icon-list component. Direct nested
    /// items only: the nearest inspect-item ancestor is this
    /// host, however many slot/storage nodes sit between.
    /// Items already listed as this host's container contents
    /// are not repeated.
    fn nested_items_section(&mut self, ui: &mut egui::Ui, host_id: &str) {
        let all_items = self.snapshot_items();
        let item_ids: BTreeSet<String> = all_items.iter().map(|item| text(item, "id")).collect();
        let container_contents: BTreeSet<String> = self
            .snapshot_containers()
            .iter()
            .filter(|container| text(container, "host_id") == host_id)
            .flat_map(|container| {
                container["item_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned))
            })
            .collect();
        let nested: Vec<ItemRef> = all_items
            .iter()
            .filter(|item| text(item, "id") != host_id)
            .filter(|item| !container_contents.contains(&text(item, "id")))
            .filter(|item| {
                ancestor_ids(item)
                    .iter()
                    .find(|id| item_ids.contains(*id) || id.as_str() == host_id)
                    .is_some_and(|id| id == host_id)
            })
            .map(item_ref)
            .collect();
        if nested.is_empty() {
            return;
        }
        if let Some(id) = self.container_section(
            ui,
            "Nested Items",
            &nested,
            None,
            None,
            &format!("nested-{host_id}"),
            false,
            true,
        ) {
            self.navigate_item(id);
        }
    }

    fn state_rows(&self, ui: &mut egui::Ui, state: &Value) {
        let rows: Vec<(String, Option<&str>, String)> = item_state_rows(state)
            .into_iter()
            .map(|(label, value)| (label, None, value))
            .collect();
        crate::ui_polish::stat_rows(ui, &rows);
    }

    fn no_selection(&mut self, ui: &mut egui::Ui) {
        self.history_arrows(ui);
        ui.label("Select a marker to inspect it.");
    }

    pub(crate) fn inspect_details(&mut self, ui: &mut egui::Ui) {
        if let Some(item_id) = self.inspect_item.clone() {
            if self.item_data(ui, &item_id) {
                return;
            }
            self.inspect_item = None;
        }
        match self.pick {
            Some(Pick::Pin(index)) => self.pin_data(ui, index),
            Some(Pick::Site(index)) => self.site_data(ui, index),
            Some(Pick::Object(index)) => self.object_data(ui, index),
            Some(Pick::Slot(index)) => self.slot_data(ui, index),
            Some(Pick::SaveSlot(index)) => self.save_slot_data(ui, index),
            Some(Pick::SaveSignal(index)) => self.signal_data(ui, index),
            Some(Pick::SaveStructure(index)) => self.structure_data(ui, index),
            Some(Pick::BasePiece { structure, entry }) => {
                self.base_piece_data(ui, structure, entry)
            }
            Some(Pick::SaveObject(index)) => self.save_object_data(ui, index),
            None => match self.inspect_entity {
                // An entity chosen from a type row, search or a
                // slot's contents is Object Data with its
                // placements; Technical Details below carries
                // its properties.
                Some(entity) if self.meta.types.get(entity).is_some() => {
                    self.entity_object_data(ui, entity)
                }
                _ => self.no_selection(ui),
            },
        }
    }

    fn pin_data(&mut self, ui: &mut egui::Ui, index: usize) {
        if index >= self.pins.len() {
            self.pick = None;
            self.no_selection(ui);
            return;
        }
        self.subheading_row(ui, "Marker Data", false);
        let pin = &mut self.pins[index];
        crate::ui_polish::heading(ui, pin.name.clone());
        ui.text_edit_singleline(&mut pin.name);
        ui.horizontal(|ui| {
            ui.label("Colour");
            ui.color_edit_button_srgb(&mut pin.color);
        });
        ui.horizontal_wrapped(|ui| {
            ui.add(egui::DragValue::new(&mut pin.position[0]).prefix("X "));
            if let Some(y) = pin.height.as_mut() {
                ui.add(egui::DragValue::new(y).prefix("Y "));
            }
            ui.add(egui::DragValue::new(&mut pin.position[1]).prefix("Z "));
        });
        let pos = [pin.position[0], pin.height.unwrap_or(0.0), pin.position[1]];
        let mut remove = false;
        crate::ui_polish::button_group(ui, |ui| {
            if ui
                .button("Copy Coordinates")
                .hover_text_once("Copy these coordinates")
                .clicked()
            {
                ui.ctx()
                    .copy_text(format!("{:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
            }
            if ui
                .add(crate::ui_polish::danger_small_button("Remove"))
                .clicked()
            {
                remove = true;
            }
        });
        if remove {
            self.remove_pin(index);
        }
    }

    fn site_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(site) = self.overlays.sites.get(index) else {
            self.pick = None;
            self.no_selection(ui);
            return;
        };
        let name = self.site_name(site);
        let position = site.position_xyz;
        let key = site.visit_key();
        let source = site.source.clone();
        let prefab = site.prefab.clone();
        self.header(ui, &name, "Object Data", Some(position), false);
        let mut seen = self.visited.contains(&key);
        if ui.checkbox(&mut seen, "Visited and Collected").changed() {
            if seen {
                self.visited.insert(key);
            } else {
                self.visited.remove(&key);
            }
        }
        if self.names.show_paths {
            crate::ui_polish::collapsing_header(ui, "Technical Details")
                .id_salt("inspect-site-technical")
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(&source).small().weak());
                    ui.label(egui::RichText::new(&prefab).small().weak());
                });
        }
    }

    fn object_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(placement) = self.objects.get(index).copied() else {
            self.pick = None;
            return;
        };
        let title = self.names.label(&self.meta.types[placement.entity]);
        self.header(ui, &title, "Object Data", Some(placement.position), false);
        let key = atlas_core::assets::object_key(index);
        let mut seen = self.visited.contains(&key);
        if ui.checkbox(&mut seen, "Visited and Collected").changed() {
            if seen {
                self.visited.insert(key);
            } else {
                self.visited.remove(&key);
            }
        }
    }

    /// Object Data for an entity chosen without a specific
    /// placement (type row, search Inspect, slot candidate):
    /// every placement of its display-name group, matching the
    /// type-row count, each with coordinates, depth/elevation,
    /// Copy Coordinates and Visited and Collected. Clicking a
    /// placement selects it through history navigation, so Back
    /// returns here. The list is virtualised with no cap.
    fn entity_object_data(&mut self, ui: &mut egui::Ui, entity: usize) {
        let title = self.names.label(&self.meta.types[entity]);
        self.header(ui, &title, "Object Data", None, false);
        let group_ids: Vec<usize> = self
            .groups
            .iter()
            .find(|(_, _, ids, _, _)| ids.contains(&entity))
            .map(|(_, _, ids, _, _)| ids.clone())
            .unwrap_or_else(|| vec![entity]);
        let placements: Vec<usize> = self
            .objects
            .iter()
            .enumerate()
            .filter(|(_, placement)| group_ids.contains(&placement.entity))
            .map(|(index, _)| index)
            .collect();
        ui.strong(format!("Placements ({})", placements.len()));
        if placements.is_empty() {
            ui.weak("No placements.");
            return;
        }
        let row_height = crate::ui_polish::row_height(ui);
        let spacing = ui.spacing().item_spacing.y;
        // Coordinates line, depth line, actions line.
        let heights = vec![row_height * 3.0 + spacing * 2.0; placements.len()];
        let objects = &self.objects;
        let visited = &self.visited;
        let (clicked, toggles) = crate::ui_polish::bounded_variable_virtual_list_scroll(
            ui,
            ("inspect-entity-placements", entity),
            &heights,
            |ui, range| {
                let mut clicked = None;
                let mut toggles: Vec<(usize, bool)> = Vec::new();
                for row in range {
                    let index = placements[row];
                    let position = objects[index].position;
                    crate::ui_polish::exact_height_row(
                        ui,
                        ("inspect-placement", index),
                        heights[row],
                        |ui| {
                            let label = format!(
                                "X {:.1}, Y {:.1}, Z {:.1}",
                                position[0], position[1], position[2]
                            );
                            if ui.selectable_label(false, label).clicked() {
                                clicked = Some(index);
                            }
                            crate::ui_polish::stat(
                                ui,
                                if position[1] > 0. {
                                    "Elevation"
                                } else {
                                    "Depth"
                                },
                                format!("{:.1} m", position[1].abs()),
                                crate::ui_polish::ACCENT(),
                            );
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Copy Coordinates").clicked() {
                                    ui.ctx().copy_text(format!(
                                        "{:.1} {:.1} {:.1}",
                                        position[0], position[1], position[2]
                                    ));
                                }
                                let key = atlas_core::assets::object_key(index);
                                let mut seen = visited.contains(&key);
                                if ui.checkbox(&mut seen, "Visited and Collected").changed() {
                                    toggles.push((index, seen));
                                }
                            });
                        },
                    );
                }
                (clicked, toggles)
            },
        );
        for (index, seen) in toggles {
            let key = atlas_core::assets::object_key(index);
            if seen {
                self.visited.insert(key);
            } else {
                self.visited.remove(&key);
            }
        }
        if let Some(index) = clicked {
            self.navigate_pick(Some(Pick::Object(index)));
        }
    }

    fn slot_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(slot) = self.slots.get(index).copied() else {
            self.pick = None;
            return;
        };
        self.header(
            ui,
            "Possible Spawn Slot",
            "Slot Data",
            Some(slot.position),
            false,
        );
        ui.label(match self.meta.slot_biomes.get(&slot.biome.to_string()) {
            Some(name) => identifiers::preferred_label(name, Some(&slot.biome.to_string()), None),
            None if identifiers::prefer_ids() => slot.biome.to_string(),
            None => "Unknown Biome".into(),
        });
        ui.label(format!(
            "Allowed Types: {}, Density {:.3}",
            ["Small", "Medium", "Large", "Tall", "Creature"]
                .iter()
                .enumerate()
                .filter(|(i, _)| slot.mask & (1 << i) != 0)
                .map(|(_, n)| *n)
                .collect::<Vec<_>>()
                .join(", "),
            slot.density
        ));
        ui.separator();
        ui.label(
            RichText::new("Possible Contents")
                .strong()
                .color(crate::ui_polish::GOLD()),
        );
        crate::ui_polish::badge(ui, "Unrestricted, Fresh-World", crate::ui_polish::MUTED());
        let mut clicked_candidate = None;
        if let Some(candidates) = self.meta.candidates.get(&slot.biome.to_string()) {
            let probabilities = atlas_core::spawn_probabilities(candidates, &slot);
            let total: f64 = probabilities.iter().map(|(_, p)| *p).sum();
            for (candidate, probability) in probabilities.into_iter().filter(|(c, _)| c.count > 0) {
                if ui
                    .selectable_label(
                        self.inspect_entity == Some(candidate.entity),
                        format!(
                            "{}, Spawn Chance {:.1}%",
                            crate::format::quantity(
                                &self.names.label(&self.meta.types[candidate.entity]),
                                candidate.count
                            ),
                            probability * 100.
                        ),
                    )
                    .clicked()
                {
                    clicked_candidate = Some(candidate.entity);
                }
            }
            if total < 0.999 {
                ui.weak(format!("Empty, Spawn Chance {:.1}%", (1. - total) * 100.));
            }
        }
        if let Some(entity) = clicked_candidate {
            // Navigate, so Back returns to this slot and the
            // entity's placements show in Inspect.
            self.navigate_to(NavState {
                pick: None,
                inspect_entity: Some(entity),
                inspect_item: None,
            });
        }
    }

    fn save_slot_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(slot) = self.save.as_ref().and_then(|save| {
            save["slots"]
                .as_array()
                .and_then(|slots| slots.get(index))
                .cloned()
        }) else {
            self.pick = None;
            return;
        };
        self.header(
            ui,
            "Loaded Spawn Slot",
            "Slot Data",
            position_of(&slot["position"]),
            true,
        );
        let biome = slot["biome"].as_u64();
        ui.label(
            match biome.and_then(|biome| self.meta.slot_biomes.get(&biome.to_string())) {
                Some(name) => identifiers::preferred_label(
                    name,
                    biome.map(|biome| biome.to_string()).as_deref(),
                    None,
                ),
                None if identifiers::prefer_ids() => {
                    biome.map_or_else(|| "Unknown Biome".into(), |biome| biome.to_string())
                }
                None => "Unknown Biome".into(),
            },
        );
        let allowed: Vec<&str> = slot["allowed_types"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_str())
            .collect();
        ui.label(format!(
            "Allowed Types: {}",
            if allowed.is_empty() {
                "Unknown".to_owned()
            } else {
                allowed.join(", ")
            }
        ));
        if let Some(density) = slot["density"].as_f64() {
            ui.label(format!("Density {density:.3}"));
        }
    }

    fn signal_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(signal) = self.save_map.signals.get(index).cloned() else {
            self.pick = None;
            return;
        };
        self.header(
            ui,
            &signal.label,
            "Signal Data",
            Some(signal.position),
            true,
        );
        if let Some(custom) = &signal.custom_name
            && custom != &signal.label
        {
            ui.label(custom);
        }
        ui.label(&signal.ping_type);
        if !signal.visible {
            crate::ui_polish::badge(ui, "Hidden in PDA", crate::ui_polish::GOLD());
        }
        if !signal.display_in_manager {
            crate::ui_polish::badge(ui, "Not in PDA Manager", crate::ui_polish::MUTED());
        }
        // Owner link for signals that resolved to no structure
        // or object at click time (history, app navigation).
        let owner_target = signal.owner_id.as_ref().and_then(|owner| {
            self.save_map
                .structures
                .iter()
                .position(|structure| &structure.id == owner)
                .map(|index| {
                    (
                        Pick::SaveStructure(index),
                        self.save_map.structures[index].label.clone(),
                    )
                })
                .or_else(|| {
                    self.save_map
                        .objects
                        .iter()
                        .find(|object| &object.id == owner)
                        .map(|object| (Pick::SaveObject(object.index), object.name.clone()))
                })
        });
        if let Some((pick, label)) = owner_target
            && ui.button(label).clicked()
        {
            self.navigate_pick(Some(pick));
        }
    }

    fn structure_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(structure) = self.save_map.structures.get(index) else {
            self.pick = None;
            return;
        };
        // Owned summary; rendering navigates, so no live borrow.
        let id = structure.id.clone();
        let kind = structure.kind.clone();
        let tech = structure.tech.clone();
        let label = structure.label.clone();
        let custom = structure.custom_name.clone();
        let position = structure.position;
        let health = structure.health;
        let energy = structure.energy;
        let piece_count = structure.piece_count;
        let interior_count = structure.interior_count;
        let unsupported = structure.unsupported_count;
        let missing = structure.missing_footprint;
        let warnings = structure.warnings.clone();
        let modules: Vec<(String, String, String, String, Value)> = structure
            .modules
            .iter()
            .map(|module| {
                (
                    module.slot.clone(),
                    module.id.clone(),
                    module.name.clone(),
                    module.tech.clone(),
                    module.state.clone(),
                )
            })
            .collect();
        let parent = structure
            .parent_id
            .clone()
            .or_else(|| structure.owner_id.clone());
        let decks: Vec<(Option<i32>, String)> = {
            let mut decks: Vec<(Option<i32>, String)> = Vec::new();
            for entry in &structure.entries {
                if let Some(deck) = &entry.deck {
                    let item = (entry.level, deck.clone());
                    if !decks.contains(&item) {
                        decks.push(item);
                    }
                }
            }
            decks.sort_by_key(|(level, _)| *level);
            decks
        };
        let subheading = structure_subheading(&kind, &tech);
        self.header(ui, &label, subheading, Some(position), true);
        if let Some(custom) = &custom
            && custom != &label
        {
            ui.label(custom);
        }
        if unsupported > 0 {
            crate::ui_polish::badge(
                ui,
                &format!("Unsupported: {unsupported}"),
                crate::ui_polish::GOLD(),
            );
        }
        if missing {
            crate::ui_polish::badge(
                ui,
                if kind == "Base" || kind == "Constructable" {
                    "Reimport Builder Catalogue"
                } else {
                    "Reimport Map Objects"
                },
                crate::ui_polish::GOLD(),
            );
        }
        if !warnings.is_empty() {
            crate::ui_polish::collapsing_header(ui, &format!("Warnings ({})", warnings.len()))
                .id_salt("inspect-warnings")
                .show(ui, |ui| {
                    for warning in &warnings {
                        ui.colored_label(crate::ui_polish::GOLD(), warning);
                    }
                });
        }
        match kind.as_str() {
            "Base" => self.base_data(ui, index, piece_count, interior_count),
            "Seamoth" | "PrawnSuit" | "Cyclops" => {
                if let Some(health) = health {
                    ui.label(format!("Health: {}", fmt_number(health)));
                }
                if let Some((energy, max)) = energy {
                    ui.label(match max {
                        Some(max) => {
                            format!("Energy: {} / {}", fmt_number(energy), fmt_number(max))
                        }
                        None => format!("Energy: {}", fmt_number(energy)),
                    });
                }
                if !decks.is_empty() {
                    ui.strong("Decks");
                    for (level, deck) in &decks {
                        if let Some(level) = level {
                            ui.label(format!("Level {level}"));
                        }
                        ui.indent(("inspect-deck", level, deck), |ui| {
                            for name in split_deck_names(deck) {
                                ui.label(name);
                            }
                        });
                    }
                }
                self.module_rows(ui, &modules);
                self.host_equipment_section(ui, &id, &["Vehicle", "UpgradeConsole"]);
                self.docked_row(ui, parent.as_deref(), &id);
                let storage_modules = modules
                    .iter()
                    .filter(|(_, _, name, tech, _)| {
                        name.contains("Storage") || tech.contains("Storage")
                    })
                    .count() as u32;
                let code = if kind == "PrawnSuit" {
                    Some(CodeContainer::Prawn { storage_modules })
                } else {
                    None
                };
                if kind == "Cyclops" {
                    self.cyclops_storage(ui, index, &id);
                    self.cyclops_pieces(ui, index);
                } else {
                    self.storage_sections(ui, &id, true, code, true);
                }
            }
            "Lifepod" => {
                if let Some(health) = health {
                    ui.label(format!("Health: {}", fmt_number(health)));
                }
                if let Some((energy, max)) = energy {
                    ui.label(match max {
                        Some(max) => {
                            format!("Energy: {} / {}", fmt_number(energy), fmt_number(max))
                        }
                        None => format!("Energy: {}", fmt_number(energy)),
                    });
                }
                self.storage_sections(ui, &id, true, None, true);
            }
            _ => {
                if let Some(health) = health {
                    ui.label(format!("Health: {}", fmt_number(health)));
                }
                self.storage_sections(ui, &id, true, None, false);
            }
        }
    }

    fn module_rows(
        &mut self,
        ui: &mut egui::Ui,
        modules: &[(String, String, String, String, Value)],
    ) {
        if modules.is_empty() {
            return;
        }
        let items: Vec<ItemRef> = modules
            .iter()
            .enumerate()
            .map(|(order, (slot, id, name, tech, _state))| {
                (
                    id.clone(),
                    tech.clone(),
                    if slot.is_empty() {
                        name.clone()
                    } else {
                        format!("{} – {name}", equipment_slot_label(slot))
                    },
                    order,
                )
            })
            .collect();
        if let Some(id) =
            self.container_section(ui, "Modules", &items, None, None, "modules", false, true)
            && self
                .snapshot_items()
                .iter()
                .any(|item| text(item, "id") == id)
        {
            self.navigate_item(id);
        }
    }

    fn docked_row(&mut self, ui: &mut egui::Ui, parent: Option<&str>, own_id: &str) {
        let Some(parent) = parent.filter(|parent| *parent != own_id && !parent.is_empty()) else {
            return;
        };
        if let Some(index) = self
            .save_map
            .structures
            .iter()
            .position(|structure| structure.id == parent)
        {
            let label = self.save_map.structures[index].label.clone();
            ui.horizontal(|ui| {
                ui.label("Docked In");
                if ui.button(label).clicked() {
                    self.navigate_pick(Some(Pick::SaveStructure(index)));
                }
            });
        }
    }

    /// Deck entries of one structure, for deriving a deck label
    /// from a world position.
    fn deck_entries(structure: &crate::save_map::Structure) -> Vec<DeckEntry<'_>> {
        structure
            .entries
            .iter()
            .filter_map(|entry| {
                entry
                    .deck
                    .as_deref()
                    .map(|deck| (deck, entry.level, entry.y_range, entry.polygons.as_slice()))
            })
            .collect()
    }

    /// Whether one Cyclops interior entry is a built-in locker
    /// rather than a built piece: its source object hosts a
    /// container without a Constructable component, or it is
    /// authored deck geometry matching such a container by
    /// TechType and position.
    fn is_builtin_locker_entry(
        &self,
        entry: &crate::save_map::GeometryEntry,
        sections: &[StorageSection],
    ) -> bool {
        let builtin = |section: &StorageSection| {
            self.save_map
                .objects
                .iter()
                .find(|object| object.id == section.host_id)
                .is_none_or(|object| !is_constructable(&object.components))
        };
        if let Some(source) = &entry.source_object_id
            && sections
                .iter()
                .any(|section| &section.host_id == source && builtin(section))
        {
            return true;
        }
        entry.deck.is_some()
            && sections.iter().any(|section| {
                builtin(section)
                    && !section.tech.is_empty()
                    && section.tech == entry.tech
                    && section.position.is_some_and(|position| {
                        let distance = ((position[0] - entry.position[0]).powi(2)
                            + (position[1] - entry.position[1]).powi(2)
                            + (position[2] - entry.position[2]).powi(2))
                        .sqrt();
                        distance < 3.0
                    })
            })
    }

    /// Built Pieces entries for a Cyclops: interior entries
    /// other than built-in lockers, each with its derived deck
    /// label when position and deck data allow.
    fn cyclops_built_pieces(
        &self,
        structure_index: usize,
        sections: &[StorageSection],
    ) -> Vec<(usize, String, Option<String>)> {
        let Some(structure) = self.save_map.structures.get(structure_index) else {
            return Vec::new();
        };
        let decks = Self::deck_entries(structure);
        structure
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.class == crate::save_map::EntryClass::Interior
                    && !entry.tech.is_empty()
                    && !self.is_builtin_locker_entry(entry, sections)
            })
            .map(|(index, entry)| {
                let deck = entry
                    .deck
                    .as_ref()
                    .map(|deck| match entry.level {
                        Some(level) => format!("Level {level}"),
                        None => deck.clone(),
                    })
                    .or_else(|| deck_for_position(entry.position, &decks));
                (index, entry.name.clone(), deck)
            })
            .collect()
    }

    /// Cyclops storage: built-in lockers in their own collapsed
    /// group, each locker expandable inside it. Storage of a
    /// locker the player built is reached through Built Pieces,
    /// so it is not repeated here; built storage with no piece
    /// entry stays listed below the group rather than hidden.
    fn cyclops_storage(&mut self, ui: &mut egui::Ui, structure_index: usize, id: &str) {
        let mut sections = self.storage_section_data(id, true, None);
        // Empty built-in lockers serialize no container host in
        // the save (slot0003 proof: every Cyclops container host
        // is a player-built Constructable), so authored locker
        // entries from the imported floor plan list them, empty,
        // unless a serialized host already covers that position.
        let authored: Vec<[f32; 3]> = self
            .save_map
            .structures
            .get(structure_index)
            .map(|structure| {
                structure
                    .entries
                    .iter()
                    .filter(|entry| {
                        entry.class == crate::save_map::EntryClass::Interior
                            && entry.tech == "CyclopsLocker"
                    })
                    .map(|entry| entry.position)
                    .collect()
            })
            .unwrap_or_default();
        let covered: Vec<[f32; 3]> = sections
            .iter()
            .filter(|section| {
                section.tech == "CyclopsLocker"
                    || !self
                        .save_map
                        .objects
                        .iter()
                        .find(|object| object.id == section.host_id)
                        .is_some_and(|object| is_constructable(&object.components))
            })
            .filter_map(|section| section.position)
            .collect();
        for (index, position) in unmatched_authored_lockers(&authored, &covered)
            .into_iter()
            .enumerate()
        {
            sections.push(StorageSection {
                title: "Storage".to_owned(),
                salt: format!("{id}:authored-locker:{index}"),
                items: Vec::new(),
                size: resolve_container_size(&self.tech_info, "CyclopsLocker", None),
                host_id: format!("{id}:authored-locker:{index}"),
                tech: "CyclopsLocker".to_owned(),
                position: Some(position),
                capacity: None,
                planter: false,
            });
        }
        if sections.is_empty() {
            return;
        }
        let built_sources: BTreeSet<String> = self
            .save_map
            .structures
            .get(structure_index)
            .map(|structure| {
                let pieces = self.cyclops_built_pieces(structure_index, &sections);
                let piece_indexes: BTreeSet<usize> =
                    pieces.iter().map(|(index, _, _)| *index).collect();
                structure
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| piece_indexes.contains(index))
                    .filter_map(|(_, entry)| entry.source_object_id.clone())
                    .collect()
            })
            .unwrap_or_default();
        // Disambiguate same-named built-in lockers by deck and
        // position before partitioning, while deck entries are
        // still borrowed.
        let deck_labels: Vec<Option<String>> = self
            .save_map
            .structures
            .get(structure_index)
            .map(|structure| {
                let decks = Self::deck_entries(structure);
                sections
                    .iter()
                    .map(|section| {
                        section
                            .position
                            .and_then(|position| deck_for_position(position, &decks))
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![None; sections.len()]);
        let mut title_counts: BTreeMap<String, usize> = BTreeMap::new();
        for section in &sections {
            *title_counts.entry(section.title.clone()).or_default() += 1;
        }
        let mut occurrences: BTreeMap<String, usize> = BTreeMap::new();
        for (section, deck) in sections.iter_mut().zip(&deck_labels) {
            if title_counts.get(&section.title).copied().unwrap_or(0) > 1 {
                let occurrence = occurrences.entry(section.title.clone()).or_default();
                *occurrence += 1;
                section.title = disambiguated_title(
                    &section.title.clone(),
                    deck.as_deref(),
                    section.position,
                    *occurrence,
                );
            }
        }
        let mut built_in: Vec<StorageSection> = Vec::new();
        let mut other: Vec<StorageSection> = Vec::new();
        for section in sections {
            let constructable = self
                .save_map
                .objects
                .iter()
                .find(|object| object.id == section.host_id)
                .is_some_and(|object| is_constructable(&object.components));
            if constructable {
                if !built_sources.contains(&section.host_id) {
                    other.push(section);
                }
            } else {
                built_in.push(section);
            }
        }
        if !built_in.is_empty() {
            crate::ui_polish::collapsing_header(ui, "Built-in Lockers")
                .id_salt(("inspect-cyclops-lockers", id))
                .default_open(false)
                .show(ui, |ui| {
                    self.render_storage_sections(ui, &built_in, true, false);
                });
        }
        self.render_storage_sections(ui, &other, true, false);
    }

    fn cyclops_pieces(&mut self, ui: &mut egui::Ui, structure_index: usize) {
        let Some(id) = self
            .save_map
            .structures
            .get(structure_index)
            .map(|structure| structure.id.clone())
        else {
            return;
        };
        let sections = self.storage_section_data(&id, true, None);
        let pieces = self.cyclops_built_pieces(structure_index, &sections);
        if pieces.is_empty() {
            return;
        }
        // Group by derived deck where known, preserving entry
        // order within each deck; pieces without a deck list
        // after the grouped ones.
        let mut groups: CyclopsPieceGroups = Vec::new();
        for (entry, name, deck) in pieces {
            match groups.iter_mut().find(|(group, _)| *group == deck) {
                Some((_, group)) => group.push((entry, name)),
                None => groups.push((deck, vec![(entry, name)])),
            }
        }
        groups.sort_by(|a, b| match (&a.0, &b.0) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
        let grouped = groups.iter().any(|(deck, _)| deck.is_some());
        let mut clicked = None;
        crate::ui_polish::collapsing_header(ui, "Built Pieces")
            .id_salt(("inspect-cyclops-pieces", &id))
            .default_open(false)
            .show(ui, |ui| {
                for (deck, group) in &groups {
                    if grouped && let Some(deck) = deck {
                        ui.strong(deck);
                    }
                    for (entry, name) in group {
                        if ui.selectable_label(false, name).clicked() {
                            clicked = Some(*entry);
                        }
                    }
                }
            });
        if let Some(entry) = clicked {
            self.navigate_pick(Some(Pick::BasePiece {
                structure: structure_index,
                entry,
            }));
        }
    }

    fn base_data(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        piece_count: usize,
        interior_count: usize,
    ) {
        let groups: LayerGroups = {
            let mut groups: BTreeMap<Option<i32>, Vec<(usize, String)>> = BTreeMap::new();
            if let Some(structure) = self.save_map.structures.get(index) {
                for (entry_index, entry) in structure.entries.iter().enumerate() {
                    if entry.class == crate::save_map::EntryClass::Join {
                        continue;
                    }
                    groups
                        .entry(entry.level)
                        .or_default()
                        .push((entry_index, entry.name.clone()));
                }
            }
            for group in groups.values_mut() {
                group.sort_by(|a, b| a.1.cmp(&b.1));
            }
            groups.into_iter().collect()
        };
        let mut rows: Vec<(String, Option<&str>, String)> = vec![
            ("Pieces".to_owned(), None, piece_count.to_string()),
            ("Interior".to_owned(), None, interior_count.to_string()),
        ];
        for (level, pieces) in &groups {
            rows.push((
                match level {
                    Some(level) => format!("Layer {level}"),
                    None => "Layer –".to_owned(),
                },
                None,
                pieces.len().to_string(),
            ));
        }
        crate::ui_polish::stat_rows(ui, &rows);
        self.base_reconstruction(ui, index);
        if groups.is_empty() {
            return;
        }
        // Clickable list grouped by layer, every piece listed;
        // each layer group collapses, closed by default so a
        // large base does not fill the panel.
        ui.strong("Pieces");
        let mut clicked = None;
        for (level, pieces) in &groups {
            let title = match level {
                Some(level) => format!("Layer {level} ({})", pieces.len()),
                None => format!("Layer – ({})", pieces.len()),
            };
            crate::ui_polish::collapsing_header(ui, &title)
                .id_salt(("inspect-base-layer", index, level))
                .default_open(false)
                .show(ui, |ui| {
                    for (entry, name) in pieces {
                        if ui.selectable_label(false, name).clicked() {
                            clicked = Some(*entry);
                        }
                    }
                });
        }
        if let Some(entry) = clicked {
            self.navigate_pick(Some(Pick::BasePiece {
                structure: index,
                entry,
            }));
        }
    }

    fn base_reconstruction(&mut self, ui: &mut egui::Ui, index: usize) {
        let snapshot_id = self
            .save
            .as_ref()
            .map(|save| std::sync::Arc::as_ptr(save) as usize)
            .unwrap_or(0);
        let cached = matches!(
            &self.inspect_base_summary,
            Some((structure, snapshot, _)) if *structure == index && *snapshot == snapshot_id
        );
        if !cached {
            let planning = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
            let computed = (|| {
                let structure = self.save_map.structures.get(index)?;
                let plan = structure.plan.as_ref()?;
                let pieces = self.save_map.catalogue_pieces()?;
                let depth = (-structure.position[1]).max(0.0);
                let night = crate::base_planner_energy::totals_with_free(
                    &planning.generator_rules,
                    pieces,
                    &plan.placements,
                    &plan.attachments,
                    &plan.free_placements,
                    depth,
                    0.0,
                );
                let daylight = crate::base_planner_energy::totals_with_free(
                    &planning.generator_rules,
                    pieces,
                    &plan.placements,
                    &plan.attachments,
                    &plan.free_placements,
                    depth,
                    1.0,
                );
                Some((night, daylight))
            })();
            self.inspect_base_summary = Some((index, snapshot_id, computed));
        }
        let Some((_, _, Some((night, daylight)))) = &self.inspect_base_summary else {
            return;
        };
        let (integrity, known, production, consumption, capacity, unknown) = (
            night.integrity,
            night.integrity_known,
            (night.production, daylight.production),
            night.consumption,
            night.capacity,
            night.unknown.len(),
        );
        crate::ui_polish::stat_rows(
            ui,
            &[
                (
                    "Integrity".to_owned(),
                    None,
                    if known {
                        fmt_number(f64::from(integrity))
                    } else {
                        format!("{}+", fmt_number(f64::from(integrity)))
                    },
                ),
                (
                    "Power Production".to_owned(),
                    None,
                    if (production.0 - production.1).abs() < 0.001 {
                        fmt_number(f64::from(production.0))
                    } else {
                        format!(
                            "{}–{}",
                            fmt_number(f64::from(production.0)),
                            fmt_number(f64::from(production.1))
                        )
                    },
                ),
                (
                    "Power Consumption".to_owned(),
                    None,
                    fmt_number(f64::from(consumption)),
                ),
                (
                    "Power Capacity".to_owned(),
                    None,
                    fmt_number(f64::from(capacity)),
                ),
            ],
        );
        if unknown > 0 {
            crate::ui_polish::badge(
                ui,
                &format!("Unknown Power Rules: {unknown}"),
                crate::ui_polish::GOLD(),
            );
        }
    }

    fn base_piece_data(&mut self, ui: &mut egui::Ui, structure_index: usize, entry_index: usize) {
        let Some(structure) = self.save_map.structures.get(structure_index) else {
            self.pick = None;
            return;
        };
        let Some(entry) = structure.entries.get(entry_index) else {
            self.navigate_pick(Some(Pick::SaveStructure(structure_index)));
            return;
        };
        let structure_label = structure.label.clone();
        let structure_id = structure.id.clone();
        let name = entry.name.clone();
        let tech = entry.tech.clone();
        let position = entry.position;
        let level = entry.level;
        let deck = entry.deck.clone();
        let category = entry.category.clone();
        let icon = entry.icon.clone();
        let integrity = entry.integrity;
        let power = entry.power.clone();
        let source_id = entry.source_object_id.clone();
        self.header(ui, &name, "Base Piece Data", Some(position), true);
        ui.horizontal(|ui| {
            if !icon.is_empty() {
                let root = crate::storage::data_dir();
                let revision = crate::planning::load(&root, ui.ctx()).icons_revision;
                if let Some(texture) = self.inspect_icons.get(ui.ctx(), &root, &icon, revision) {
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
                        egui::Sense::hover(),
                    );
                    crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
                }
            }
            if ui.button(&structure_label).clicked() {
                self.navigate_pick(Some(Pick::SaveStructure(structure_index)));
            }
        });
        let mut rows: Vec<(String, Option<&str>, String)> = Vec::new();
        if let Some(level) = level {
            rows.push(("Layer".to_owned(), None, level.to_string()));
        }
        if let Some(deck) = &deck {
            rows.push(("Deck".to_owned(), None, deck.clone()));
        }
        if !category.is_empty() {
            rows.push(("Category".to_owned(), None, category.join(", ")));
        }
        if integrity != 0.0 {
            rows.push((
                "Integrity".to_owned(),
                None,
                fmt_number(f64::from(integrity)),
            ));
        }
        for (label, value) in power_rows(&power) {
            rows.push((label, None, value));
        }
        crate::ui_polish::stat_rows(ui, &rows);
        // Saved state from the source object, when linked.
        if let Some(source) = &source_id
            && let Some(object) = self
                .save_map
                .objects
                .iter()
                .find(|object| &object.id == source)
                .map(|object| (object.custom_name.clone(), object.state.clone()))
        {
            if let Some(custom) = object.0 {
                ui.label(custom);
            }
            self.state_rows(ui, &object.1);
        }
        // Storage belongs to this piece's host object. Without a
        // linked source, match the nearest same-TechType
        // container owned by the structure.
        let host = source_id.or_else(|| {
            self.snapshot_containers()
                .iter()
                .filter(|container| {
                    crate::save_map::tech_matches(&tech, &text(container, "tech"))
                        && text(container, "owner_id") == structure_id
                })
                .filter_map(|container| {
                    let at = position_of(&container["position"])?;
                    let distance = ((at[0] - position[0]).powi(2)
                        + (at[1] - position[1]).powi(2)
                        + (at[2] - position[2]).powi(2))
                    .sqrt();
                    (distance < 3.0).then(|| (distance, text(container, "host_id")))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, host)| host)
        });
        if let Some(host) = host {
            self.storage_sections(ui, &host, false, code_container(&tech, ""), false);
            self.host_equipment_section(ui, &host, &[]);
        }
    }

    fn save_object_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(object) = self.save.as_ref().and_then(|save| {
            save["map_objects"]
                .as_array()
                .and_then(|objects| objects.get(index))
                .cloned()
        }) else {
            self.pick = None;
            return;
        };
        let category = text(&object, "category");
        let kind = text(&object, "object_kind");
        let tech = text(&object, "tech");
        if category == "Player" || kind == "Player" {
            self.player_data(ui, &object);
            return;
        }
        let entity = self
            .save_entity_indices
            .get(index)
            .copied()
            .flatten()
            .map(|entity| &self.meta.types[entity]);
        let raw_name = text(&object, "name");
        let title = entity
            .map(|entity| self.names.label(entity))
            .unwrap_or_else(|| {
                if raw_name.is_empty() || raw_name == text(&object, "class_id") {
                    "Unidentified Saved Object".to_owned()
                } else {
                    raw_name.clone()
                }
            });
        let subheading = save_object_subheading(&kind, &category, &tech);
        self.header(
            ui,
            &title,
            subheading,
            position_of(&object["position"]),
            true,
        );
        if object["active"].as_bool() == Some(false) {
            crate::ui_polish::badge(ui, "Inactive", crate::ui_polish::GOLD());
        }
        let custom = text(&object, "custom_name");
        if !custom.is_empty() && custom != title {
            ui.label(custom);
        }
        if !category.is_empty()
            && category != "Loaded Slots"
            && !category.eq_ignore_ascii_case(&title)
        {
            ui.label(&category);
        }
        self.state_rows(ui, &object["state"]);
        let id = text(&object, "id");
        let had_containers = self
            .snapshot_containers()
            .iter()
            .any(|container| text(container, "host_id") == id || text(container, "owner_id") == id);
        self.storage_sections(ui, &id, true, None, subheading != "Object Data");
        self.host_equipment_section(ui, &id, &[]);
        self.nested_items_section(ui, &id);
        if !had_containers {
            let inventory: Vec<String> = object["inventory"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect();
            if !inventory.is_empty() || kind == "Storage" || category == "Storage" {
                ui.strong("Inventory");
                if matches!(
                    object["inventory_status"].as_str(),
                    Some("unknown" | "partial")
                ) {
                    ui.label("Contents not fully available in this save.");
                }
                let mut counts = BTreeMap::<&str, usize>::new();
                for item in &inventory {
                    *counts.entry(item.as_str()).or_default() += 1;
                }
                if counts.is_empty() {
                    ui.weak("No items.");
                }
                for (name, count) in counts {
                    ui.label(crate::format::quantity(name, count));
                }
            }
        }
    }

    fn player_data(&mut self, ui: &mut egui::Ui, object: &Value) {
        let position = self
            .save
            .as_ref()
            .and_then(|save| position_of(&save["player"]["position"]))
            .or_else(|| position_of(&object["position"]));
        self.header(ui, "Player", "Player Data", position, true);
        let condition = self
            .save
            .as_ref()
            .map(|save| {
                if save["player"]["condition"].is_object() {
                    save["player"]["condition"].clone()
                } else {
                    save["condition"].clone()
                }
            })
            .unwrap_or(Value::Null);
        if let Some(fields) = condition.as_object().filter(|fields| !fields.is_empty()) {
            ui.strong("Condition");
            let rows: Vec<(String, Option<&str>, String)> = fields
                .iter()
                .filter_map(|(name, value)| {
                    value
                        .as_f64()
                        .map(|value| (name.clone(), None, fmt_number(value)))
                })
                .collect();
            crate::ui_polish::stat_rows(ui, &rows);
        }
        // Equipment by saved slot name, clickable to Item Data.
        let equipment: Vec<Value> = self
            .save
            .as_ref()
            .and_then(|save| save["equipment"].as_array().cloned())
            .unwrap_or_default();
        if !equipment.is_empty() {
            let items: Vec<ItemRef> = equipment
                .iter()
                .enumerate()
                .map(|(order, item)| {
                    let name = text(item, "name");
                    let name = if name.is_empty() {
                        text(item, "tech")
                    } else {
                        name
                    };
                    (
                        text(item, "id"),
                        text(item, "tech"),
                        format!("{} – {name}", equipment_slot_label(&text(item, "slot"))),
                        order,
                    )
                })
                .collect();
            if let Some(id) = self.container_section(
                ui,
                "Equipment",
                &items,
                None,
                None,
                "player-equipment",
                false,
                true,
            ) && !id.is_empty()
            {
                self.navigate_item(id);
                return;
            }
        }
        let (inventory, pending) = {
            let all_items = self.snapshot_items();
            let item_ids: BTreeSet<String> =
                all_items.iter().map(|item| text(item, "id")).collect();
            let direct = |scope: &str| -> Vec<ItemRef> {
                all_items
                    .iter()
                    .filter(|item| text(item, "scope") == scope)
                    .filter(|item| !is_nested_item(item, &item_ids))
                    .map(item_ref)
                    .collect()
            };
            (direct("player"), direct("pending"))
        };
        if let Some(id) = self.container_section(
            ui,
            "Inventory",
            &inventory,
            Some(CodeContainer::Player.size()),
            None,
            "player-inventory",
            false,
            true,
        ) {
            self.navigate_item(id);
            return;
        }
        if !pending.is_empty()
            && let Some(id) = self.container_section(
                ui,
                "Pending Items",
                &pending,
                None,
                None,
                "player-pending",
                false,
                true,
            )
        {
            self.navigate_item(id);
        }
    }

    fn item_data(&mut self, ui: &mut egui::Ui, item_id: &str) -> bool {
        let (item, parent) = {
            let all_items = self.snapshot_items();
            let Some(item) = all_items
                .iter()
                .find(|item| text(item, "id") == item_id)
                .cloned()
            else {
                return false;
            };
            let item_ids: BTreeSet<String> =
                all_items.iter().map(|other| text(other, "id")).collect();
            // Nearest inspect-item ancestor, through any slot or
            // storage nodes between this item and its host item.
            let parent = ancestor_ids(&item)
                .iter()
                .find(|id| item_ids.contains(*id))
                .and_then(|id| {
                    all_items
                        .iter()
                        .find(|other| &text(other, "id") == id)
                        .map(item_ref)
                });
            (item, parent)
        };
        let tech = text(&item, "tech");
        let name = text(&item, "name");
        let title = if name.is_empty() { tech.clone() } else { name };
        self.header(ui, &title, "Item Data", None, true);
        let planning = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
        if let Some(path) = planning.item_icon(&tech).map(str::to_owned) {
            let root = crate::storage::data_dir();
            let revision = planning.icons_revision;
            if let Some(texture) = self.inspect_icons.get(ui.ctx(), &root, &path, revision) {
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
                    egui::Sense::hover(),
                );
                crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
            }
        }
        let mut rows: Vec<(String, Option<&str>, String)> = Vec::new();
        if let Some(size) = item_size(&self.tech_info, &tech) {
            rows.push((
                "Slot Size".to_owned(),
                None,
                format!("{}x{}", size[0], size[1]),
            ));
        }
        for (label, value) in item_state_rows(&item["state"])
            .into_iter()
            .chain(item_tech_rows(&self.tech_info, &tech))
            .chain(item_nutrition_rows(&self.tech_info, &tech, &item["state"]))
        {
            rows.push((label, None, value));
        }
        if let Some(age) = freshness_age(&item["state"], self.save.as_deref()) {
            rows.push(("Age".to_owned(), None, age));
        }
        crate::ui_polish::stat_rows(ui, &rows);
        // Equipment slot, when worn.
        if let Some(slot) = self
            .save
            .as_ref()
            .and_then(|save| save["equipment"].as_array().cloned())
            .into_iter()
            .flatten()
            .find(|entry| text(entry, "id") == item_id)
            .map(|entry| text(&entry, "slot"))
            .filter(|slot| !slot.is_empty())
        {
            ui.label(format!("Equipment Slot: {}", equipment_slot_label(&slot)));
        }
        // Parent item link (a battery in a tool). No early
        // return: an item inside another item can itself hold
        // nested items or storage.
        if let Some(parent) = &parent {
            ui.horizontal(|ui| {
                ui.label("Inside");
                if ui.button(&parent.2).clicked() {
                    self.navigate_item(parent.0.clone());
                }
            });
        }
        // Nested items (battery, loaded item), clickable, and
        // a container item's own grid.
        self.nested_items_section(ui, item_id);
        self.storage_sections(ui, item_id, false, None, false);
        self.host_equipment_section(ui, item_id, &[]);
        true
    }
}

/// Whether one container record belongs to the inspected host.
/// Host itself or a descendant host node (scanner functionality,
/// containment planter) matches by ancestry. With `owner_match`
/// (structures), a container owned by a different structure is
/// excluded even when this host is in its ancestor chain: a
/// docked vehicle's storage belongs to the vehicle, not the
/// Cyclops. An owner that is not a structure at all (an
/// intermediate Cyclops child node in an older snapshot) does
/// not veto the ancestor match.
fn container_belongs_to_host(
    container_host: &str,
    container_ancestors: &[String],
    container_owner: &str,
    host_id: &str,
    owner_match: bool,
    structure_ids: &BTreeSet<&str>,
) -> bool {
    let host_match =
        container_host == host_id || container_ancestors.iter().any(|id| id == host_id);
    if !owner_match {
        return host_match;
    }
    container_owner == host_id
        || (host_match && (container_owner.is_empty() || !structure_ids.contains(container_owner)))
}

fn code_container(tech: &str, component: &str) -> Option<CodeContainer> {
    // Only containers the game builds in code with no serialized
    // size anywhere. Filtration, lifepod, scanner room,
    // containment planter, Cyclops lockers and vehicle storage
    // modules resolve from imported tech-info sizes.
    let _ = component;
    match tech {
        "BaseBioReactor" => Some(CodeContainer::BioReactor),
        "TimeCapsule" => Some(CodeContainer::TimeCapsule),
        _ => None,
    }
}

/// Code size for one container section. A Prawn size override
/// from the structure applies only to the suit's own storage
/// (tech Exosuit): other containers the suit owns, such as a
/// torpedo arm module, keep their imported serialized size, and
/// the suit's serialized 6x2 is never imported to compete.
fn code_size(
    tech: &str,
    component: &str,
    size_override: Option<CodeContainer>,
) -> Option<CodeContainer> {
    match size_override {
        Some(CodeContainer::Prawn { .. }) if tech != "Exosuit" => code_container(tech, component),
        Some(code) => Some(code),
        None => code_container(tech, component),
    }
}

/// Render groups for storage sections: creature capacity first,
/// then every planter section as one group under a single Plants
/// heading, then ordinary storage one section at a time. Indexes
/// keep their original order inside each class.
fn storage_render_groups(sections: &[StorageSection]) -> Vec<Vec<usize>> {
    let class = |section: &StorageSection| {
        if section.capacity.is_some() {
            0
        } else if section.planter {
            1
        } else {
            2
        }
    };
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for wanted in 0..=2 {
        let indexes: Vec<usize> = sections
            .iter()
            .enumerate()
            .filter(|(_, section)| class(section) == wanted)
            .map(|(index, _)| index)
            .collect();
        if wanted == 1 {
            if !indexes.is_empty() {
                groups.push(indexes);
            }
        } else {
            groups.extend(indexes.into_iter().map(|index| vec![index]));
        }
    }
    groups
}

/// Catalogue power record summary rows.
fn power_rows(power: &Value) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(kind) = power["kind"].as_str().filter(|kind| !kind.is_empty()) {
        rows.push(("Power".to_owned(), kind.to_owned()));
    }
    for (key, label) in [
        ("rate", "Power Rate"),
        ("capacity", "Power Capacity"),
        ("consumption", "Power Consumption"),
        ("max_depth", "Max Depth"),
    ] {
        if let Some(value) = power[key].as_f64().filter(|value| value.is_finite()) {
            rows.push((label.to_owned(), fmt_number(value)));
        }
    }
    rows
}

/// Saved item state rows: charge, energy, health, oxygen.
fn item_state_rows(state: &Value) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let number = |key: &str| state[key].as_f64().filter(|value| value.is_finite());
    if let Some(charge) = number("charge") {
        rows.push((
            "Battery Charge".to_owned(),
            match number("capacity") {
                Some(capacity) if capacity > 0.0 => format!(
                    "{} / {} ({:.0}%)",
                    fmt_number(charge),
                    fmt_number(capacity),
                    charge / capacity * 100.0
                ),
                _ => fmt_number(charge),
            },
        ));
    }
    if let Some(energy) = number("energy") {
        rows.push((
            "Energy".to_owned(),
            match number("max_energy") {
                Some(max) if max > 0.0 => format!(
                    "{} / {} ({:.0}%)",
                    fmt_number(energy),
                    fmt_number(max),
                    energy / max * 100.0
                ),
                _ => fmt_number(energy),
            },
        ));
    }
    if let Some(health) = number("health") {
        rows.push(("Health".to_owned(), fmt_number(health)));
    }
    if let Some(oxygen) = number("oxygen") {
        rows.push(("Oxygen".to_owned(), fmt_number(oxygen)));
    }
    for key in ["label_text", "sign_text"] {
        if let Some(text) = state[key].as_str().filter(|text| !text.is_empty()) {
            rows.push(("Text".to_owned(), text.to_owned()));
        }
    }
    rows
}

/// Imported per-TechType rows shown on Item Data. Raw inspect
/// keys (sizes, equipment/slot types) are formatted here, never
/// dumped as property names.
fn item_tech_rows(tech_info: &Value, tech: &str) -> Vec<(String, String)> {
    let entry = &tech_info["by_tech"][tech];
    let mut rows = Vec::new();
    for (key, label) in [
        ("equipment_type", "Equipment Type"),
        ("slot_type", "Slot Type"),
    ] {
        match &entry[key] {
            Value::String(text) if !text.is_empty() => {
                rows.push((label.to_owned(), text.clone()));
            }
            Value::Number(number) => rows.push((label.to_owned(), number.to_string())),
            _ => {}
        }
    }
    rows
}

/// Food, water and power values from imported tech-info, plus
/// health against its imported maximum when both are known.
fn item_nutrition_rows(tech_info: &Value, tech: &str, state: &Value) -> Vec<(String, String)> {
    let entry = &tech_info["by_tech"][tech];
    let mut rows = Vec::new();
    for (key, label) in [
        ("Food value", "Food"),
        ("Water value", "Water"),
        ("Tool energy cost", "Tool Energy Cost"),
        ("Bioreactor energy", "Bioreactor Energy"),
        ("Oxygen capacity", "Oxygen Capacity"),
        ("Maximum charge", "Maximum Charge"),
    ] {
        if let Some(value) = entry[key].as_f64().filter(|value| value.is_finite()) {
            rows.push((label.to_owned(), fmt_number(value)));
        }
    }
    if entry["Food decomposes"].as_bool() == Some(true) {
        rows.push(("Decomposes".to_owned(), "Yes".to_owned()));
    }
    if let (Some(health), Some(max)) = (
        state["health"].as_f64().filter(|value| value.is_finite()),
        entry["Health"].as_f64().filter(|value| value.is_finite()),
    ) && max > 0.0
    {
        // Replace the plain health row's meaning with a
        // fraction; the plain row is still emitted by
        // item_state_rows, so only add the maximum here.
        let _ = health;
        rows.push(("Max Health".to_owned(), fmt_number(max)));
    }
    rows
}

/// Age since decay started, from saved decay_start and the
/// snapshot world time. Freshness percentage needs the decay
/// curve, which tech-info does not carry, so age is the honest
/// field.
fn freshness_age(state: &Value, save: Option<&Value>) -> Option<String> {
    let start = state["decay_start"].as_f64().filter(|v| v.is_finite())?;
    let now = save?["world_time"].as_f64().filter(|v| v.is_finite())?;
    let age = now - start;
    if age < 0.0 {
        return None;
    }
    Some(if age < 120.0 {
        format!("{} s", fmt_number(age))
    } else if age < 7200.0 {
        format!("{} min", fmt_number(age / 60.0))
    } else {
        format!("{} h", fmt_number(age / 3600.0))
    })
}

/// Human equipment slot label: game slot names are Chip1/Chip2
/// and Foots; display Chip 1/Chip 2 and Feet.
fn equipment_slot_label(slot: &str) -> String {
    match slot {
        "Foots" => "Feet".to_owned(),
        _ => {
            let split = slot.find(|c: char| c.is_ascii_digit());
            match split {
                Some(index) if index > 0 => {
                    format!("{} {}", &slot[..index], &slot[index..])
                }
                _ => slot.to_owned(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_containers_match_game_construction() {
        // Guardrail: only code-built containers with no serialized
        // size keep a code size. Filtration, lifepod, vehicle
        // storage and ordinary lockers resolve through imported
        // tech-info, never a hardcode here.
        assert_eq!(
            code_container("BaseBioReactor", ""),
            Some(CodeContainer::BioReactor)
        );
        assert_eq!(
            code_container("TimeCapsule", "ItemsContainer"),
            Some(CodeContainer::TimeCapsule)
        );
        for tech in [
            "VehicleStorageModule",
            "SeamothTorpedoModule",
            "BaseFiltrationMachine",
            "EscapePod",
            "BaseMapRoom",
            "BaseWaterPark",
            "CyclopsLocker",
            "Locker",
            "BasePlanter",
        ] {
            assert_eq!(code_container(tech, "StorageContainer"), None, "{tech}");
        }
        // The Prawn override sizes only the suit's own storage;
        // a torpedo arm container keeps its imported size.
        let prawn = Some(CodeContainer::Prawn { storage_modules: 1 });
        assert_eq!(code_size("Exosuit", "StorageContainer", prawn), prawn);
        assert_eq!(
            code_size("ExosuitTorpedoArmModule", "SeamothStorageContainer", prawn),
            None
        );
    }

    #[test]
    fn planter_sections_merge_under_one_heading() {
        // Guardrail: two containment planter grids render as one
        // Plants group after creature capacity, before storage.
        let section = |title: &str, capacity: Option<u64>, planter: bool| StorageSection {
            title: title.to_owned(),
            salt: title.to_owned(),
            items: Vec::new(),
            size: Some([4, 4]),
            host_id: String::new(),
            tech: "BaseWaterPark".to_owned(),
            position: None,
            capacity,
            planter,
        };
        let sections = vec![
            section("Plants", None, true),
            section("Storage", None, false),
            section("Capacity", Some(20), false),
            section("Plants", None, true),
        ];
        assert_eq!(
            storage_render_groups(&sections),
            vec![vec![2], vec![0, 3], vec![1]]
        );
    }

    #[test]
    fn container_owner_guard_keeps_docked_vehicle_storage_out() {
        // Guardrail: a non-structure owner does not veto the
        // ancestor match, but a docked vehicle's storage (owned
        // by that vehicle structure) never shows under the
        // Cyclops it is docked in.
        let structures: BTreeSet<&str> = ["cyclops-1", "moth-1"].into_iter().collect();
        let ancestors = vec!["cyclops-inner".to_owned(), "cyclops-1".to_owned()];
        assert!(container_belongs_to_host(
            "builtin-locker",
            &ancestors,
            "cyclops-inner",
            "cyclops-1",
            true,
            &structures,
        ));
        assert!(container_belongs_to_host(
            "builtin-locker",
            &ancestors,
            "cyclops-1",
            "cyclops-1",
            true,
            &structures,
        ));
        let docked_ancestors = vec!["moth-1".to_owned(), "cyclops-1".to_owned()];
        assert!(!container_belongs_to_host(
            "storage-module",
            &docked_ancestors,
            "moth-1",
            "cyclops-1",
            true,
            &structures,
        ));
        assert!(container_belongs_to_host(
            "storage-module",
            &docked_ancestors,
            "moth-1",
            "moth-1",
            true,
            &structures,
        ));
        // Host-match-only surfaces (base pieces) ignore owner.
        assert!(!container_belongs_to_host(
            "locker",
            &ancestors,
            "cyclops-1",
            "piece-1",
            false,
            &structures,
        ));
    }

    #[test]
    fn item_state_rows_format_charge_and_energy() {
        let rows = item_state_rows(&serde_json::json!({
            "charge": 50.0, "capacity": 100.0,
            "energy": 25.0, "max_energy": 50.0,
            "health": 80.0, "decay_start": 123.0
        }));
        assert_eq!(
            rows,
            [
                ("Battery Charge".into(), "50 / 100 (50%)".into()),
                ("Energy".into(), "25 / 50 (50%)".into()),
                ("Health".into(), "80".into()),
            ]
        );
    }

    #[test]
    fn nutrition_and_freshness_rows_come_from_imported_data() {
        let tech_info = serde_json::json!({"by_tech": {"Peeper": {
            "Food value": 12, "Water value": 5, "Food decomposes": true,
            "Health": 50
        }}});
        let rows = item_nutrition_rows(&tech_info, "Peeper", &serde_json::json!({"health": 40.0}));
        assert_eq!(
            rows,
            [
                ("Food".into(), "12".into()),
                ("Water".into(), "5".into()),
                ("Decomposes".into(), "Yes".into()),
                ("Max Health".into(), "50".into()),
            ]
        );
        let save = serde_json::json!({"world_time": 1000.0});
        assert_eq!(
            freshness_age(&serde_json::json!({"decay_start": 400.0}), Some(&save)),
            Some("10 min".into())
        );
        assert_eq!(
            freshness_age(&serde_json::json!({"decay_start": 2000.0}), Some(&save)),
            None
        );
        assert_eq!(freshness_age(&serde_json::json!({}), Some(&save)), None);
    }

    #[test]
    fn authored_lockers_list_unless_a_host_covers_them() {
        // slot0003 shape: authored lockers, no serialized hosts.
        let authored = [[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]];
        assert_eq!(unmatched_authored_lockers(&authored, &[]), authored);
        assert_eq!(
            unmatched_authored_lockers(&authored, &[[0.5, 0.0, 0.0]]),
            vec![[10.0, 0.0, 0.0]]
        );
        // One host covers at most one authored locker.
        assert_eq!(
            unmatched_authored_lockers(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0]], &[[0.0, 0.0, 0.0]]),
            vec![[1.0, 0.0, 0.0]]
        );
    }

    #[test]
    fn subheadings_are_exactly_the_inspect_set() {
        // Guardrail: every structure/save-object kind maps to
        // one of the approved subheadings, never a bare category.
        assert_eq!(structure_subheading("Base", "Base"), "Base Data");
        assert_eq!(structure_subheading("Cyclops", "Cyclops"), "Vehicle Data");
        assert_eq!(structure_subheading("Lifepod", "Lifepod"), "Lifepod Data");
        assert_eq!(
            structure_subheading("Constructable", "Beacon"),
            "Deployable Data"
        );
        assert_eq!(
            structure_subheading("Constructable", "Chair"),
            "Object Data"
        );
        assert_eq!(save_object_subheading("Player", "", ""), "Player Data");
        assert_eq!(save_object_subheading("", "", "Exosuit"), "Vehicle Data");
        assert_eq!(save_object_subheading("", "Lifepod", ""), "Lifepod Data");
        assert_eq!(save_object_subheading("", "", "Flare"), "Deployable Data");
        assert_eq!(save_object_subheading("", "", "Peeper"), "Object Data");
    }

    #[test]
    fn save_data_badge_only_on_save_sourced_inspect() {
        // Guardrail: loaded slots, signals, structures (base,
        // vehicle, lifepod, deployable), base pieces, save
        // objects (including storage), player and saved items
        // carry the Save Data badge; hand-placed Marker Data
        // and imported site/object/entity/slot data do not.
        let source: String = include_str!("inspect_panel.rs")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(source.contains("badge(ui,\"SaveData\",crate::ui_polish::MUTED())"));
        for save_call in [
            "\"SignalData\",Some(signal.position),true",
            "&label,subheading,Some(position),true",
            "\"BasePieceData\",Some(position),true",
            "&title,subheading,position_of(&object[\"position\"]),true",
            "\"Player\",\"PlayerData\",position,true",
            "&title,\"ItemData\",None,true",
        ] {
            assert!(
                source.contains(save_call),
                "missing save badge: {save_call}"
            );
        }
        // Loaded spawn slot is the remaining save-sourced header.
        assert!(source.contains("\"LoadedSpawnSlot\""));
        for imported_call in [
            "\"MarkerData\",false",
            "&name,\"ObjectData\",Some(position),false",
            "&title,\"ObjectData\",Some(placement.position),false",
            "&title,\"ObjectData\",None,false",
            "\"PossibleSpawnSlot\",\"SlotData\",Some(slot.position),false",
        ] {
            assert!(
                source.contains(imported_call),
                "imported data must not badge: {imported_call}"
            );
        }
    }

    #[test]
    fn duplicate_lockers_disambiguate_by_deck_then_position() {
        // Guardrail: duplicate locker titles carry deck and
        // position, position alone when the deck is unknown, and
        // an occurrence number only when neither is known.
        assert_eq!(
            disambiguated_title("Locker", Some("Level 0"), Some([1.0, -2.0, 3.0]), 1),
            "Locker – Level 0, 1.0, -2.0, 3.0"
        );
        assert_eq!(
            disambiguated_title("Locker", None, Some([1.0, -2.0, 3.0]), 2),
            "Locker – 1.0, -2.0, 3.0"
        );
        assert_eq!(disambiguated_title("Locker", None, None, 2), "Locker 2");
        assert_eq!(split_deck_names("Helm, Build Room"), ["Helm", "Build Room"]);
        assert!(is_constructable(&["Constructable".to_owned()]));
        assert!(!is_constructable(&["StorageContainer".to_owned()]));
    }

    #[test]
    fn deck_derives_from_polygon_and_height() {
        // Guardrail: a locker position inside one deck polygon
        // at that deck's height derives that deck; outside every
        // deck it derives none, so the title uses position alone.
        let square = |min: f32, max: f32| crate::save_map::Polygon {
            exterior: vec![
                [min, 0.0, min],
                [max, 0.0, min],
                [max, 0.0, max],
                [min, 0.0, max],
            ],
            holes: Vec::new(),
        };
        let lower = vec![square(-10.0, 10.0)];
        let upper = vec![square(-10.0, 10.0)];
        let decks: Vec<DeckEntry<'_>> = vec![
            ("Lower Deck", Some(0), [-4.0, -1.0], &lower),
            ("Helm, Build Room", Some(1), [-1.0, 2.0], &upper),
        ];
        assert_eq!(
            deck_for_position([0.0, -2.0, 0.0], &decks),
            Some("Level 0".to_owned())
        );
        assert_eq!(
            deck_for_position([0.0, 0.5, 0.0], &decks),
            Some("Level 1".to_owned())
        );
        assert_eq!(deck_for_position([50.0, 20.0, 50.0], &decks), None);
    }

    #[test]
    fn raw_inspect_keys_are_formatted_not_dumped() {
        let tech_info = serde_json::json!({"by_tech": {"Tank": {
            "item_size": [2, 3], "container_size": [4, 4],
            "equipment_type": "Tank", "slot_type": 7
        }}});
        assert_eq!(
            item_tech_rows(&tech_info, "Tank"),
            [
                ("Equipment Type".into(), "Tank".into()),
                ("Slot Type".into(), "7".into()),
            ]
        );
    }
}
