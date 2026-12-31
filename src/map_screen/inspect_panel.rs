//! Inspect panel: one subheading per entity kind, storage
//! grids belonging to their host, and browser-style history.
//! Left-aligned, no explainer text; unknown sizes fall back to
//! a list rather than an invented grid.

use super::*;
use crate::inspect::{CodeContainer, GridItem, inventory_grid, item_size, resolve_container_size};
use serde_json::Value;

type LayerGroups = Vec<(Option<i32>, Vec<(usize, String)>)>;
type StorageSections = Vec<(String, String, Vec<ItemRef>, Option<[u32; 2]>)>;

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

impl Atlas {
    /// Borrowed snapshot slices: cloning thousands of item
    /// records per frame would stall the panel on a large save.
    fn snapshot_items(&self) -> &[Value] {
        self.save
            .as_ref()
            .and_then(|save| save["inspect_items"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    fn snapshot_containers(&self) -> &[Value] {
        self.save
            .as_ref()
            .and_then(|save| save["containers"].as_array())
            .map_or(&[], Vec::as_slice)
    }

    fn header(&self, ui: &mut egui::Ui, title: &str, subheading: &str, position: Option<[f32; 3]>) {
        crate::ui_polish::heading(ui, title);
        crate::ui_polish::badge(ui, subheading, crate::ui_polish::MUTED());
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

    fn history_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let back = ui.add_enabled(self.inspect_history.can_back(), egui::Button::new("Back"));
            if back.clicked() {
                self.history_back();
            }
            let forward = ui.add_enabled(
                self.inspect_history.can_forward(),
                egui::Button::new("Forward"),
            );
            if forward.clicked() {
                self.history_forward();
            }
        });
    }

    /// One storage grid or list fallback. Returns a clicked
    /// item id for the caller to navigate to.
    fn container_section(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        items: &[ItemRef],
        size: Option<[u32; 2]>,
        salt: &str,
        expandable: bool,
    ) -> Option<String> {
        let mut clicked = None;
        let mut body = |ui: &mut egui::Ui, this: &mut Self| {
            if items.is_empty() {
                ui.weak("No items.");
                return;
            }
            let planning = crate::planning::load(&crate::storage::data_dir(), ui.ctx());
            let grid_items: Option<Vec<GridItem>> = items
                .iter()
                .map(|(id, tech, name, order)| {
                    Some(GridItem {
                        id: id.clone(),
                        tech: tech.clone(),
                        name: if name.is_empty() {
                            tech.clone()
                        } else {
                            name.clone()
                        },
                        size: item_size(&this.tech_info, tech)?,
                        tech_id: planning.tech_ids.get(tech).copied(),
                        order: *order,
                    })
                })
                .collect();
            match (size, grid_items) {
                (Some(size), Some(grid_items)) => {
                    let root = crate::storage::data_dir();
                    let revision = planning.icons_revision;
                    let ctx = ui.ctx().clone();
                    let cache = &mut this.inspect_icons;
                    clicked = inventory_grid(ui, salt, size, &grid_items, |item| {
                        let path = planning.item_icon(&item.tech)?;
                        cache.get(&ctx, &root, path, revision)
                    });
                }
                _ => {
                    // Unknown container or item size: a list, not
                    // an invented grid.
                    for (id, tech, name, _) in items {
                        let label = if name.is_empty() { tech } else { name };
                        if ui.selectable_label(false, label).clicked() {
                            clicked = Some(id.clone());
                        }
                    }
                }
            }
        };
        if expandable {
            crate::ui_polish::collapsing_header(ui, title)
                .id_salt(("inspect-container", salt))
                .default_open(true)
                .show(ui, |ui| body(ui, self));
        } else {
            ui.strong(title);
            body(ui, self);
        }
        clicked
    }

    /// Storage sections for containers owned by one host.
    /// `owner_match` also takes containers whose owner is the
    /// host (vehicle/lifepod attached storage); base pieces use
    /// host match only, so a locker grid belongs to the locker.
    fn storage_sections(
        &mut self,
        ui: &mut egui::Ui,
        host_id: &str,
        owner_match: bool,
        size_override: Option<CodeContainer>,
        expandable: bool,
    ) {
        if host_id.is_empty() {
            return;
        }
        // Owned section data first; rendering navigates.
        let sections: StorageSections = {
            let containers: Vec<&Value> = self
                .snapshot_containers()
                .iter()
                .filter(|container| {
                    text(container, "host_id") == host_id
                        || (owner_match && text(container, "owner_id") == host_id)
                })
                .collect();
            let all_items = self.snapshot_items();
            if containers.is_empty() {
                // Code-built containers (bioreactor, planter)
                // have no container record; items group by host.
                let item_ids: BTreeSet<String> =
                    all_items.iter().map(|item| text(item, "id")).collect();
                let direct: Vec<ItemRef> = all_items
                    .iter()
                    .filter(|item| text(item, "container_id") == host_id)
                    .filter(|item| !item_ids.contains(&text(item, "parent_id")))
                    .map(item_ref)
                    .collect();
                if direct.is_empty() {
                    Vec::new()
                } else {
                    let tech = self
                        .save_map
                        .objects
                        .iter()
                        .find(|object| object.id == host_id)
                        .map(|object| object.tech.clone())
                        .unwrap_or_default();
                    let code = size_override.or_else(|| code_container(&tech, ""));
                    let size = resolve_container_size(&self.tech_info, &tech, code);
                    vec![("Storage".to_owned(), host_id.to_owned(), direct, size)]
                }
            } else {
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
                        let code = size_override.or_else(|| code_container(&tech, &component));
                        let size = resolve_container_size(&self.tech_info, &tech, code);
                        let name = text(container, "name");
                        let title = if name.is_empty() {
                            "Storage".to_owned()
                        } else {
                            name
                        };
                        (title, text(container, "id"), items, size)
                    })
                    .collect()
            }
        };
        let mut clicked = None;
        for (title, salt, items, size) in &sections {
            if let Some(id) = self.container_section(ui, title, items, *size, salt, expandable) {
                clicked = Some(id);
            }
        }
        if let Some(id) = clicked {
            self.navigate_item(id);
        }
    }

    fn state_rows(&self, ui: &mut egui::Ui, state: &Value) {
        let rows = item_state_rows(state);
        if rows.is_empty() {
            return;
        }
        crate::ui_polish::stat_grid(ui, "inspect-state", |ui| {
            for (label, value) in rows {
                ui.label(label);
                ui.label(value);
                ui.end_row();
            }
        });
    }

    pub(crate) fn inspect_details(&mut self, ui: &mut egui::Ui) {
        self.history_row(ui);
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
            None => {
                ui.label("Select a marker to inspect it.");
            }
        }
    }

    fn pin_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(pin) = self.pins.get_mut(index) else {
            self.pick = None;
            ui.label("Select a marker to inspect it.");
            return;
        };
        crate::ui_polish::heading(ui, pin.name.clone());
        crate::ui_polish::badge(ui, "Site-Pin", crate::ui_polish::MUTED());
        ui.text_edit_singleline(&mut pin.name);
        ui.horizontal(|ui| {
            ui.label("Colour");
            ui.color_edit_button_srgb(&mut pin.color);
        });
        ui.horizontal(|ui| {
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
            ui.label("Select a marker to inspect it.");
            return;
        };
        let name = self.site_name(site);
        let position = site.position_xyz;
        let key = site.visit_key();
        let source = site.source.clone();
        let prefab = site.prefab.clone();
        self.header(ui, &name, "Site-Pin", Some(position));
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
        self.header(ui, &title, "Object", Some(placement.position));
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

    fn slot_data(&mut self, ui: &mut egui::Ui, index: usize) {
        let Some(slot) = self.slots.get(index).copied() else {
            self.pick = None;
            return;
        };
        self.header(ui, "Possible Spawn Slot", "Slot", Some(slot.position));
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
        if let Some(candidates) = self.meta.candidates.get(&slot.biome.to_string()) {
            let probabilities = atlas_core::spawn_probabilities(candidates, &slot);
            let total: f64 = probabilities.iter().map(|(_, p)| *p).sum();
            for (candidate, probability) in probabilities.into_iter().filter(|(c, _)| c.count > 0) {
                if ui
                    .selectable_label(
                        self.inspect_entity == Some(candidate.entity),
                        format!(
                            "{}, Spawn Chance {:.1}%, Expected {:.2}",
                            crate::format::quantity(
                                &self.names.label(&self.meta.types[candidate.entity]),
                                candidate.count
                            ),
                            probability * 100.,
                            probability * candidate.count as f64
                        ),
                    )
                    .clicked()
                {
                    self.inspect_entity = Some(candidate.entity);
                }
            }
            if total < 0.999 {
                ui.weak(format!("Empty, Spawn Chance {:.1}%", (1. - total) * 100.));
            }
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
            "Slot",
            position_of(&slot["position"]),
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
        self.header(ui, &signal.label, "Signal", Some(signal.position));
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
        let decks: Vec<String> = {
            let mut decks = Vec::new();
            for entry in &structure.entries {
                if let Some(deck) = &entry.deck
                    && !decks.contains(deck)
                {
                    decks.push(deck.clone());
                }
            }
            decks
        };
        let subheading = match kind.as_str() {
            "Base" => "Base",
            "Seamoth" | "PrawnSuit" | "Cyclops" => "Vehicle",
            "Lifepod" => "Lifepod",
            "Constructable" if DEPLOYABLE_TECH.contains(&tech.as_str()) => "Deployable",
            _ => "Object",
        };
        self.header(ui, &label, subheading, Some(position));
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
                    for deck in &decks {
                        ui.label(deck);
                    }
                }
                self.module_rows(ui, &modules);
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
                self.storage_sections(ui, &id, true, code, true);
                if kind == "Cyclops" {
                    self.cyclops_pieces(ui, index);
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
        ui.strong("Modules");
        let item_ids: BTreeSet<String> = self
            .snapshot_items()
            .iter()
            .map(|item| text(item, "id"))
            .collect();
        let mut clicked = None;
        for (slot, id, name, _, state) in modules {
            let label = if slot.is_empty() {
                name.clone()
            } else {
                format!("{slot} – {name}")
            };
            if !id.is_empty() && item_ids.contains(id) {
                if ui.selectable_label(false, label).clicked() {
                    clicked = Some(id.clone());
                }
            } else {
                ui.label(label);
            }
            self.state_rows(ui, state);
        }
        if let Some(id) = clicked {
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

    fn cyclops_pieces(&mut self, ui: &mut egui::Ui, structure_index: usize) {
        let pieces: Vec<(usize, String)> = self
            .save_map
            .structures
            .get(structure_index)
            .map(|structure| {
                structure
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| {
                        entry.class == crate::save_map::EntryClass::Interior
                            && !entry.tech.is_empty()
                    })
                    .map(|(index, entry)| (index, entry.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if pieces.is_empty() {
            return;
        }
        ui.strong("Built Pieces");
        let mut clicked = None;
        for (entry, name) in pieces {
            if ui.selectable_label(false, name).clicked() {
                clicked = Some(entry);
            }
        }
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
        let layers: Vec<(Option<i32>, usize)> = {
            let mut counts: BTreeMap<Option<i32>, usize> = BTreeMap::new();
            if let Some(structure) = self.save_map.structures.get(index) {
                for entry in &structure.entries {
                    if entry.class != crate::save_map::EntryClass::Join {
                        *counts.entry(entry.level).or_default() += 1;
                    }
                }
            }
            counts.into_iter().collect()
        };
        crate::ui_polish::stat_grid(ui, "inspect-base-counts", |ui| {
            ui.label("Pieces");
            ui.label(piece_count.to_string());
            ui.end_row();
            ui.label("Interior");
            ui.label(interior_count.to_string());
            ui.end_row();
            for (level, count) in &layers {
                ui.label(match level {
                    Some(level) => format!("Layer {level}"),
                    None => "Layer –".to_owned(),
                });
                ui.label(count.to_string());
                ui.end_row();
            }
        });
        self.base_reconstruction(ui, index);
        // Piece dropdown grouped by layer.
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
        if groups.is_empty() {
            return;
        }
        ui.weak("Piece");
        let mut clicked = None;
        crate::ui_polish::combo_box(ui, "inspect-base-piece", "Select Piece", |ui| {
            for (level, pieces) in &groups {
                ui.strong(match level {
                    Some(level) => format!("Layer {level}"),
                    None => "Layer –".to_owned(),
                });
                for (entry, name) in pieces {
                    if ui.selectable_label(false, name).clicked() {
                        clicked = Some(*entry);
                    }
                }
            }
        });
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
        crate::ui_polish::stat_grid(ui, "inspect-base-power", |ui| {
            ui.label("Integrity (Reconstructed)");
            ui.label(if known {
                fmt_number(f64::from(integrity))
            } else {
                format!("{}+", fmt_number(f64::from(integrity)))
            });
            ui.end_row();
            ui.label("Power Production (Reconstructed)");
            ui.label(if (production.0 - production.1).abs() < 0.001 {
                fmt_number(f64::from(production.0))
            } else {
                format!(
                    "{}–{}",
                    fmt_number(f64::from(production.0)),
                    fmt_number(f64::from(production.1))
                )
            });
            ui.end_row();
            ui.label("Power Consumption (Reconstructed)");
            ui.label(fmt_number(f64::from(consumption)));
            ui.end_row();
            ui.label("Power Capacity (Reconstructed)");
            ui.label(fmt_number(f64::from(capacity)));
            ui.end_row();
        });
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
        self.header(ui, &name, "Base Piece", Some(position));
        ui.horizontal(|ui| {
            if !icon.is_empty() {
                let root = crate::storage::data_dir();
                if let Some(texture) = self.inspect_icons.get(ui.ctx(), &root, &icon, 0) {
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
        crate::ui_polish::stat_grid(ui, "inspect-piece", |ui| {
            if let Some(level) = level {
                ui.label("Layer");
                ui.label(level.to_string());
                ui.end_row();
            }
            if let Some(deck) = &deck {
                ui.label("Deck");
                ui.label(deck);
                ui.end_row();
            }
            if !category.is_empty() {
                ui.label("Category");
                ui.label(category.join(", "));
                ui.end_row();
            }
            if integrity != 0.0 {
                ui.label("Integrity");
                ui.label(fmt_number(f64::from(integrity)));
                ui.end_row();
            }
            for (label, value) in power_rows(&power) {
                ui.label(label);
                ui.label(value);
                ui.end_row();
            }
        });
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
                    text(container, "tech") == tech && text(container, "owner_id") == structure_id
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
        let subheading =
            if kind == "Vehicle" || matches!(tech.as_str(), "Seamoth" | "Exosuit" | "Cyclops") {
                "Vehicle"
            } else if kind == "Lifepod" || category == "Lifepod" {
                "Lifepod"
            } else if DEPLOYABLE_TECH.contains(&tech.as_str()) {
                "Deployable"
            } else {
                "Object"
            };
        self.header(ui, &title, subheading, position_of(&object["position"]));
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
        self.storage_sections(ui, &id, true, None, subheading != "Object");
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
        self.header(ui, "Player", "Player", position);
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
            crate::ui_polish::stat_grid(ui, "inspect-player-condition", |ui| {
                for (name, value) in fields {
                    if let Some(value) = value.as_f64() {
                        ui.label(name);
                        ui.label(fmt_number(value));
                        ui.end_row();
                    }
                }
            });
        }
        // Equipment by saved slot name, clickable to Item Data.
        let equipment: Vec<Value> = self
            .save
            .as_ref()
            .and_then(|save| save["equipment"].as_array().cloned())
            .unwrap_or_default();
        if !equipment.is_empty() {
            ui.strong("Equipment");
            let mut clicked = None;
            for item in &equipment {
                let label = format!("{} – {}", text(item, "slot"), {
                    let name = text(item, "name");
                    if name.is_empty() {
                        text(item, "tech")
                    } else {
                        name
                    }
                });
                if ui.selectable_label(false, label).clicked() {
                    clicked = Some(text(item, "id"));
                }
            }
            if let Some(id) = clicked.filter(|id| !id.is_empty()) {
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
                    .filter(|item| !item_ids.contains(&text(item, "parent_id")))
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
            "player-inventory",
            false,
        ) {
            self.navigate_item(id);
            return;
        }
        if !pending.is_empty()
            && let Some(id) =
                self.container_section(ui, "Pending Items", &pending, None, "player-pending", false)
        {
            self.navigate_item(id);
        }
    }

    fn item_data(&mut self, ui: &mut egui::Ui, item_id: &str) -> bool {
        let (item, parent, nested) = {
            let all_items = self.snapshot_items();
            let Some(item) = all_items
                .iter()
                .find(|item| text(item, "id") == item_id)
                .cloned()
            else {
                return false;
            };
            let parent = all_items
                .iter()
                .find(|other| text(other, "id") == text(&item, "parent_id"))
                .map(item_ref);
            let nested: Vec<ItemRef> = all_items
                .iter()
                .filter(|other| text(other, "parent_id") == item_id)
                .map(item_ref)
                .collect();
            (item, parent, nested)
        };
        let tech = text(&item, "tech");
        let name = text(&item, "name");
        let title = if name.is_empty() { tech.clone() } else { name };
        self.header(ui, &title, "Item", None);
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
        crate::ui_polish::stat_grid(ui, "inspect-item", |ui| {
            if let Some(size) = item_size(&self.tech_info, &tech) {
                ui.label("Slot Size");
                ui.label(format!("{}x{}", size[0], size[1]));
                ui.end_row();
            }
            for (label, value) in item_state_rows(&item["state"]) {
                ui.label(label);
                ui.label(value);
                ui.end_row();
            }
            for (label, value) in item_tech_rows(&self.tech_info, &tech) {
                ui.label(label);
                ui.label(value);
                ui.end_row();
            }
            for (label, value) in item_nutrition_rows(&self.tech_info, &tech, &item["state"]) {
                ui.label(label);
                ui.label(value);
                ui.end_row();
            }
            if let Some(age) = freshness_age(&item["state"], self.save.as_deref()) {
                ui.label("Age");
                ui.label(age);
                ui.end_row();
            }
        });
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
            ui.label(format!("Equipment Slot: {slot}"));
        }
        // Parent item link (a battery in a tool).
        if let Some(parent) = &parent {
            ui.horizontal(|ui| {
                ui.label("Inside");
                if ui.button(&parent.2).clicked() {
                    self.navigate_item(parent.0.clone());
                }
            });
            return true;
        }
        // Nested items, clickable.
        if !nested.is_empty() {
            ui.strong("Nested Items");
            let mut clicked = None;
            for (id, _, name, _) in &nested {
                if ui.selectable_label(false, name).clicked() {
                    clicked = Some(id.clone());
                }
            }
            if let Some(id) = clicked {
                self.navigate_item(id);
            }
        }
        // A container item (storage module, capsule) shows its grid.
        self.storage_sections(ui, item_id, false, None, false);
        true
    }
}

fn code_container(tech: &str, component: &str) -> Option<CodeContainer> {
    match (tech, component) {
        ("BaseBioReactor", _) => Some(CodeContainer::BioReactor),
        ("TimeCapsule", _) => Some(CodeContainer::TimeCapsule),
        (_, "SeamothStorageContainer") => Some(CodeContainer::SeamothStorage),
        _ => None,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_containers_match_game_construction() {
        assert_eq!(
            code_container("BaseBioReactor", ""),
            Some(CodeContainer::BioReactor)
        );
        assert_eq!(
            code_container("TimeCapsule", "ItemsContainer"),
            Some(CodeContainer::TimeCapsule)
        );
        assert_eq!(
            code_container("SeamothStorageModule", "SeamothStorageContainer"),
            Some(CodeContainer::SeamothStorage)
        );
        // Ordinary lockers resolve through tech-info, not a
        // code default.
        assert_eq!(code_container("Locker", "StorageContainer"), None);
        assert_eq!(code_container("BasePlanter", ""), None);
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
