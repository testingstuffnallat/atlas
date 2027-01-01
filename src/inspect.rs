//! Inspect inventory packing and grid.
//!
//! The game does not serialise grid coordinates for container
//! items, so Atlas repacks exactly as the game does when it
//! rebuilds a container: group by TechType, sort groups by
//! max(width, height) descending, area descending, height
//! descending, then TechType ascending, and place each item
//! row-major first-fit with no rotation. TechType ordering uses
//! the numeric TechType id when planning data provides one and
//! falls back to the TechType name otherwise.

use crate::ui_polish::HoverTextOnce as _;
use eframe::egui;
use serde_json::Value;
use std::collections::BTreeMap;

/// One item to pack or draw in a container grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GridItem {
    pub(crate) id: String,
    pub(crate) tech: String,
    pub(crate) name: String,
    /// [width, height] in cells, from tech-info `item_size`.
    pub(crate) size: [u32; 2],
    /// Numeric TechType id from planning `tech_ids`, when known.
    pub(crate) tech_id: Option<u64>,
    /// Saved child order; stable within one TechType group.
    pub(crate) order: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    /// Index into the input item slice.
    pub(crate) item: usize,
    pub(crate) x: u32,
    pub(crate) y: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Packed {
    pub(crate) placements: Vec<Placement>,
    /// Input indexes that did not fit; never silently dropped.
    pub(crate) overflow: Vec<usize>,
}

/// Item indexes in exact game repack order.
pub(crate) fn repack_order(items: &[GridItem]) -> Vec<usize> {
    // Group by TechType (name fallback only for a missing tech,
    // so unrelated unknown items do not merge into one group).
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, item) in items.iter().enumerate() {
        let key = if item.tech.is_empty() {
            format!("\0{}", item.name)
        } else {
            item.tech.clone()
        };
        groups.entry(key).or_default().push(index);
    }
    let mut ordered_groups: Vec<Vec<usize>> = groups.into_values().collect();
    for group in &mut ordered_groups {
        group.sort_by_key(|index| (items[*index].order, *index));
    }
    ordered_groups.sort_by(|a, b| {
        let first = &items[a[0]];
        let second = &items[b[0]];
        let key = |item: &GridItem| {
            (
                std::cmp::Reverse(item.size[0].max(item.size[1])),
                std::cmp::Reverse(item.size[0].saturating_mul(item.size[1])),
                std::cmp::Reverse(item.size[1]),
            )
        };
        key(first).cmp(&key(second)).then_with(|| {
            match (first.tech_id, second.tech_id) {
                (Some(a), Some(b)) => a.cmp(&b),
                // A known id sorts before an unknown one only as a
                // deterministic tie-break; the name still decides
                // between two unknown techs.
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => first.tech.cmp(&second.tech),
            }
            .then_with(|| first.tech.cmp(&second.tech))
            .then_with(|| first.name.cmp(&second.name))
        })
    });
    ordered_groups.into_iter().flatten().collect()
}

/// Row-major first-fit packing, no rotation. Exact game repack
/// order first; if that fragments and overflows, saved order is
/// tried and the layout with fewer overflow items wins, so a
/// container the game held never lists items outside its grid
/// when a fitting layout exists.
pub(crate) fn pack(items: &[GridItem], width: u32, height: u32) -> Packed {
    let exact = pack_in_order(items, width, height, repack_order(items));
    if exact.overflow.is_empty() {
        return exact;
    }
    let mut saved: Vec<usize> = (0..items.len()).collect();
    saved.sort_by_key(|index| (items[*index].order, *index));
    let fallback = pack_in_order(items, width, height, saved);
    if fallback.overflow.len() < exact.overflow.len() {
        fallback
    } else {
        exact
    }
}

fn pack_in_order(items: &[GridItem], width: u32, height: u32, order: Vec<usize>) -> Packed {
    let mut occupied = vec![false; (width.saturating_mul(height)) as usize];
    let mut packed = Packed::default();
    for index in order {
        let [w, h] = items[index].size;
        let mut placed = None;
        if w >= 1 && h >= 1 && w <= width && h <= height {
            'scan: for y in 0..=height - h {
                for x in 0..=width - w {
                    let free = (0..h)
                        .all(|dy| (0..w).all(|dx| !occupied[((y + dy) * width + x + dx) as usize]));
                    if free {
                        placed = Some((x, y));
                        break 'scan;
                    }
                }
            }
        }
        match placed {
            Some((x, y)) => {
                for dy in 0..h {
                    for dx in 0..w {
                        occupied[((y + dy) * width + x + dx) as usize] = true;
                    }
                }
                packed.placements.push(Placement { item: index, x, y });
            }
            None => packed.overflow.push(index),
        }
    }
    packed
}

/// tech-info keys Inspect formats itself (slot size, container
/// size, equipment/slot type). They must never appear as raw
/// property names in Technical Details.
pub(crate) const RAW_INSPECT_KEYS: &[&str] = &[
    "item_size",
    "container_size",
    "container_sizes",
    "equipment_type",
    "slot_type",
];

pub(crate) fn is_raw_inspect_key(key: &str) -> bool {
    RAW_INSPECT_KEYS.contains(&key)
}

fn parse_size(value: &Value) -> Option<[u32; 2]> {
    let items = value.as_array()?;
    if items.len() != 2 {
        return None;
    }
    let mut size = [0u32; 2];
    for (slot, item) in size.iter_mut().zip(items) {
        let number = item.as_u64()?;
        if number == 0 || number > 64 {
            return None;
        }
        *slot = number as u32;
    }
    Some(size)
}

/// tech-info `item_size` for one TechType. A tech with no
/// tech-info entry (NutrientBlock, other non-TechData items)
/// takes the game's own 1x1 default, exactly as the extractor
/// normalises TechData entries per axis; only an unknown tech
/// name has no size.
pub(crate) fn item_size(tech_info: &Value, tech: &str) -> Option<[u32; 2]> {
    if tech.is_empty() {
        return None;
    }
    Some(parse_size(&tech_info["by_tech"][tech]["item_size"]).unwrap_or([1, 1]))
}

/// tech-info container size for one TechType. A prefab family
/// with several distinct `container_sizes` is ambiguous for a
/// single saved host, so it resolves to `None` (list fallback)
/// rather than picking one.
pub(crate) fn container_size(tech_info: &Value, tech: &str) -> Option<[u32; 2]> {
    if tech.is_empty() {
        return None;
    }
    let entry = &tech_info["by_tech"][tech];
    if let Some(size) = parse_size(&entry["container_size"]) {
        return Some(size);
    }
    let sizes: Vec<[u32; 2]> = entry["container_sizes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(parse_size)
        .collect();
    match sizes.as_slice() {
        [only] => Some(*only),
        _ => None,
    }
}

/// Code-built containers with no serialized size in tech-info.
/// Sizes are the game's own construction values. Every other
/// host (filtration, lifepod, scanner room, containment planter,
/// Cyclops built-in lockers, vehicle storage modules) carries a
/// serialized size imported into tech-info. The Prawn suit stays
/// code-sized: its prefab serializes 6x2, but the game resizes
/// the container in code, so that size is never imported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CodeContainer {
    Player,
    BioReactor,
    TimeCapsule,
    /// Prawn storage: width 6, height 4 plus one row per
    /// storage module.
    Prawn {
        storage_modules: u32,
    },
}

impl CodeContainer {
    pub(crate) fn size(self) -> [u32; 2] {
        match self {
            Self::Player => [6, 8],
            Self::BioReactor => [4, 4],
            Self::TimeCapsule => [2, 3],
            Self::Prawn { storage_modules } => [6, 4 + storage_modules],
        }
    }
}

/// Resolve one container's grid size: an explicit code-built
/// size wins, then tech-info, then `None` for list fallback.
pub(crate) fn resolve_container_size(
    tech_info: &Value,
    tech: &str,
    code: Option<CodeContainer>,
) -> Option<[u32; 2]> {
    code.map(CodeContainer::size)
        .or_else(|| container_size(tech_info, tech))
}

/// Draw one packed container grid. Icons only in cells,
/// spanning the item's whole footprint; the tooltip is the item
/// name. Returns the clicked item id, including overflow rows
/// listed below the grid.
pub(crate) fn inventory_grid(
    ui: &mut egui::Ui,
    id_salt: &str,
    size: [u32; 2],
    items: &[GridItem],
    mut icon: impl FnMut(&GridItem) -> Option<egui::TextureHandle>,
) -> Option<String> {
    let [width, height] = size;
    if width == 0 || height == 0 {
        return None;
    }
    let packed = pack(items, width, height);
    let available = ui.available_width().max(1.0);
    let cell = (available / width as f32).clamp(1.0, 56.0);
    let grid_size = egui::vec2(cell * width as f32, cell * height as f32);
    let (rect, _) = ui.allocate_exact_size(grid_size, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    let cell_fill = crate::ui_polish::PANEL_FILL().gamma_multiply(0.55);
    let cell_stroke = egui::Stroke::new(1.0_f32, crate::ui_polish::MUTED().gamma_multiply(0.45));
    for y in 0..height {
        for x in 0..width {
            let cell_rect = egui::Rect::from_min_size(
                rect.min + egui::vec2(x as f32 * cell, y as f32 * cell),
                egui::vec2(cell, cell),
            );
            painter.rect_filled(cell_rect, 2.0, cell_fill);
            painter.rect_stroke(cell_rect, 2.0, cell_stroke, egui::StrokeKind::Inside);
        }
    }
    let mut clicked = None;
    for placement in &packed.placements {
        let item = &items[placement.item];
        let item_rect = egui::Rect::from_min_size(
            rect.min + egui::vec2(placement.x as f32 * cell, placement.y as f32 * cell),
            egui::vec2(item.size[0] as f32 * cell, item.size[1] as f32 * cell),
        );
        let response = ui.interact(
            item_rect,
            ui.id().with((id_salt, &item.id)),
            egui::Sense::click(),
        );
        let inset = item_rect.shrink(2.0);
        painter.rect_filled(
            inset,
            3.0,
            crate::ui_polish::ACCENT().gamma_multiply(if response.hovered() { 0.32 } else { 0.16 }),
        );
        if let Some(texture) = icon(item) {
            crate::ui_polish::paint_icon_aspect(ui, &texture, inset.shrink(2.0));
        }
        painter.rect_stroke(
            inset,
            3.0,
            egui::Stroke::new(1.0_f32, crate::ui_polish::ACCENT().gamma_multiply(0.65)),
            egui::StrokeKind::Inside,
        );
        if response.hover_text_once(item.name.clone()).clicked() {
            clicked = Some(item.id.clone());
        }
    }
    for index in &packed.overflow {
        let item = &items[*index];
        if ui.selectable_label(false, &item.name).clicked() {
            clicked = Some(item.id.clone());
        }
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, tech: &str, size: [u32; 2], tech_id: Option<u64>, order: usize) -> GridItem {
        GridItem {
            id: id.into(),
            tech: tech.into(),
            name: tech.into(),
            size,
            tech_id,
            order,
        }
    }

    #[test]
    fn repack_groups_by_tech_and_sorts_exactly() {
        // max(w,h) desc, then area desc, then height desc, then
        // TechType id asc. The two 2x1/1x2 items separate on
        // height; the 1x1 pair separates on tech id, not name.
        let items = vec![
            item("a", "Zulu", [1, 1], Some(3), 0),
            item("b", "Alpha", [1, 1], Some(9), 1),
            item("c", "Wide", [2, 1], Some(1), 2),
            item("d", "Tall", [1, 2], Some(2), 3),
            item("e", "Big", [2, 2], Some(4), 4),
            item("f", "Zulu", [1, 1], Some(3), 5),
        ];
        let order: Vec<&str> = repack_order(&items)
            .iter()
            .map(|index| items[*index].id.as_str())
            .collect();
        assert_eq!(order, ["e", "d", "c", "a", "f", "b"]);
    }

    #[test]
    fn repack_falls_back_to_tech_name_without_ids() {
        let items = vec![
            item("a", "Zulu", [1, 1], None, 0),
            item("b", "Alpha", [1, 1], None, 1),
        ];
        assert_eq!(repack_order(&items), [1, 0]);
    }

    #[test]
    fn pack_is_row_major_first_fit_without_rotation() {
        // A 2x1 placed after a 1x2 and a 1x1 must scan row-major:
        // it cannot rotate into the 1-wide column left in row 0.
        let items = vec![
            item("tall", "Tall", [1, 2], Some(1), 0),
            item("wide", "Wide", [2, 1], Some(2), 1),
            item("dot", "Dot", [1, 1], Some(3), 2),
        ];
        let packed = pack(&items, 3, 2);
        let at = |id: &str| {
            packed
                .placements
                .iter()
                .find(|placement| items[placement.item].id == id)
                .map(|placement| (placement.x, placement.y))
        };
        assert_eq!(at("tall"), Some((0, 0)));
        assert_eq!(at("wide"), Some((1, 0)));
        assert_eq!(at("dot"), Some((1, 1)));
        assert!(packed.overflow.is_empty());
    }

    #[test]
    fn pack_reports_overflow_instead_of_dropping() {
        let items = vec![
            item("a", "A", [2, 2], Some(1), 0),
            item("b", "B", [1, 1], Some(2), 1),
            item("c", "C", [3, 1], Some(3), 2),
        ];
        let packed = pack(&items, 2, 2);
        assert_eq!(packed.placements.len(), 1);
        assert_eq!(packed.overflow.len(), 2);
    }

    #[test]
    fn container_sizes_resolve_code_then_tech_info_then_none() {
        let tech_info = serde_json::json!({"by_tech": {
            "Locker": {"container_size": [6, 8], "item_size": [2, 2]},
            "WallLocker": {"container_sizes": [[5, 6], [6, 8]]},
            "Single": {"container_sizes": [[4, 4]]},
        }});
        assert_eq!(item_size(&tech_info, "Locker"), Some([2, 2]));
        assert_eq!(item_size(&tech_info, "Missing"), Some([1, 1]));
        assert_eq!(item_size(&tech_info, ""), None);
        assert_eq!(container_size(&tech_info, "Locker"), Some([6, 8]));
        assert_eq!(container_size(&tech_info, "Single"), Some([4, 4]));
        // Several distinct sizes for one tech is ambiguous.
        assert_eq!(container_size(&tech_info, "WallLocker"), None);
        assert_eq!(
            resolve_container_size(&tech_info, "Locker", Some(CodeContainer::BioReactor)),
            Some([4, 4])
        );
        assert_eq!(CodeContainer::Player.size(), [6, 8]);
        assert_eq!(CodeContainer::TimeCapsule.size(), [2, 3]);
        assert_eq!(CodeContainer::Prawn { storage_modules: 2 }.size(), [6, 6]);
        // Imported serialized sizes grid the retired hardcodes.
        let imported = serde_json::json!({"by_tech": {
            "BaseFiltrationMachine": {"container_size": [2, 2]},
            "EscapePod": {"container_size": [4, 8]},
            "BaseMapRoom": {"container_size": [2, 2]},
            "BaseWaterPark": {"container_size": [4, 4]},
            "CyclopsLocker": {"container_size": [3, 6]},
            "VehicleStorageModule": {"container_size": [4, 4]},
        }});
        for (tech, size) in [
            ("BaseFiltrationMachine", [2, 2]),
            ("EscapePod", [4, 8]),
            ("BaseMapRoom", [2, 2]),
            ("BaseWaterPark", [4, 4]),
            ("CyclopsLocker", [3, 6]),
            ("VehicleStorageModule", [4, 4]),
        ] {
            assert_eq!(resolve_container_size(&imported, tech, None), Some(size));
        }
    }
}
