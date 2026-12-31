//! Recipe graph, quantity expansion, and shared material checklist logic.
//! Keep calculations independent from egui so plans remain testable and reusable.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default, Deserialize)]
pub struct Item {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub tech_type: String,
    pub category: String,
    #[serde(default)]
    pub menu_paths: Vec<Vec<String>>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default = "one")]
    pub output: u64,
    #[serde(default)]
    pub ingredients: Vec<Ingredient>,
    #[serde(default)]
    pub linked_items: Vec<String>,
    #[serde(default)]
    pub linked_item_ids: Vec<String>,
    #[serde(default)]
    pub legacy: bool,
    /// CraftTree menus this recipe is station-craftable in.
    #[serde(default)]
    pub menus: Vec<String>,
    /// Authored CraftData group, when grouped.
    #[serde(default)]
    pub group: Option<String>,
    /// Authored presentation order within CraftData groups.
    #[serde(default)]
    pub authored_index: Option<u64>,
    /// Authored order of first appearance in a CraftTree menu.
    #[serde(default)]
    pub menu_index: Option<u64>,
    /// CraftTree node ids, which can differ from the TechType.
    #[serde(default)]
    pub menu_node_ids: Vec<String>,
    /// Raw TechData craftTime, when authored.
    #[serde(default)]
    pub craft_time: Option<f64>,
    #[serde(default)]
    pub blacklisted: bool,
    #[serde(default)]
    pub grouped: bool,
    #[serde(default)]
    pub station_craftable: bool,
    /// Why this recipe cannot be expanded as authored:
    /// "cyclic", "unknown-ingredient" or "invalid-output".
    /// Flagged recipes stay in the catalogue and plan as raw
    /// demand instead of vanishing or aborting the import.
    #[serde(default)]
    pub recipe_issue: Option<String>,
    /// Menu paths came from the section-scan fallback, not an
    /// instantiated CraftTree scheme.
    #[serde(default)]
    pub menu_paths_approximate: bool,
}
fn one() -> u64 {
    1
}

/// Station display names. Imported menu labels use the game's
/// internal tree names in places (SeamothUpgrades, Workbench,
/// Constructor, MapRoom, Precursor); the category shown is the
/// station's in-game name. Alan Parts is the chosen label for
/// Below Zero's Precursor part fabricators, which have no
/// station name of their own.
pub fn canonical_category(name: &str) -> &str {
    match name {
        "Seamoth Upgrades" | "Seamoth upgrades" | "SeamothUpgrades" => "Vehicle Upgrade Console",
        "Workbench" => "Modification Station",
        "Constructor" | "Mobile vehicle bay" => "Mobile Vehicle Bay",
        "MapRoom" | "Map Room" => "Scanner Room",
        "Builder" => "Builder Tool",
        "Precursor" | "Precursor Body Parts" => "Alan Parts",
        "SeaTruck Fabricator" => "Seatruck Fabricator",
        "Legacy" => "Legacy Recipes",
        other => other,
    }
}

/// Top-level Crafting category order: progression order, not
/// alphabetical. Everyday personal crafting, vehicle crafting,
/// late-game vehicle and endgame stations, base infrastructure,
/// then the non-station buckets with Legacy above Raw Materials.
/// Below Zero's Seatruck Fabricator takes the Cyclops Fabricator
/// slot and Alan Parts the Neptune slot. Unknown categories
/// (including Other) sit after Scanner Room and before Legacy,
/// ordered by their first item's authored/menu order, then name.
pub fn category_rank(name: &str) -> u8 {
    match canonical_category(name) {
        "Fabricator" => 0,
        "Modification Station" => 1,
        "Vehicle Upgrade Console" => 2,
        "Mobile Vehicle Bay" => 3,
        "Cyclops Fabricator" | "Seatruck Fabricator" => 4,
        "Neptune Launch Platform" | "Alan Parts" => 5,
        "Builder Tool" => 6,
        "Scanner Room" => 7,
        "Legacy Recipes" => 9,
        "Raw Materials" => 10,
        _ => 8,
    }
}

/// Fallback Crafting/Blueprints category mapping for imports made
/// before CraftTree menu paths were recorded. New imports prefer
/// the imported menu path; this table only fills missing or
/// single-level evidence. Unmapped categories fall back to Other.
pub fn category_path<'a>(category: &'a str, id: &str, legacy_group: bool) -> Vec<&'a str> {
    if legacy_group {
        return vec!["Legacy Recipes", category];
    }
    match category {
        "Raw materials" => vec!["Raw Materials"],
        "Cooked Food" => vec!["Fabricator", "Food", "Cooked Food"],
        "Cured Food" => vec!["Fabricator", "Food", "Cured Food"],
        "Water" => vec!["Fabricator", "Water"],
        "Basic Materials" | "Advanced Materials" | "Electronics" | "Crafted items" => {
            vec!["Fabricator", "Resources", category]
        }
        "Equipment" | "Tools" => vec!["Fabricator", "Personal", category],
        "Machines" => vec!["Fabricator", "Deployables"],
        "Interior Module" => vec!["Builder Tool", "Interior Modules"],
        "Interior Piece" | "Interior Room" => vec!["Builder Tool", "Interior Pieces"],
        "Exterior Module" | "Exterior Other" | "Exterior Light" => {
            vec!["Builder Tool", "Exterior Modules"]
        }
        "Base Piece" | "Base Room" | "Base Wall" => vec!["Builder Tool", "Base Pieces"],
        "Misc" | "Misc Hullplates" => vec!["Builder Tool", "Miscellaneous"],
        "Food And Drinks" => vec!["Fabricator", "Survival"],
        "Precursor Body Parts" => vec!["Alan Parts"],
        "Workbench" => vec!["Modification Station"],
        "Vehicle Upgrades" => vec!["Vehicle Upgrade Console"],
        "Map Room Upgrades" => vec!["Scanner Room"],
        "Cyclops Upgrades" => vec!["Cyclops Fabricator"],
        // Neptune stages are built on the launch platform; the
        // platform itself (rocket_base) is a Mobile Vehicle Bay craft.
        "Constructor" if id.starts_with("rocket_") && id != "rocket_base" => {
            vec!["Neptune Launch Platform"]
        }
        "Constructor" | "Cyclops" => vec!["Mobile Vehicle Bay"],
        _ => vec!["Other", category],
    }
}

/// Imported CraftTree path when it carries hierarchy; otherwise the
/// category fallback above. A single-level imported path still wins
/// over Other, so a newly imported station is not hidden there.
pub fn item_category_path(item: &Item, legacy_group: bool) -> Vec<&str> {
    if legacy_group {
        return vec!["Legacy Recipes", &item.category];
    }
    if let Some(path) = item.menu_paths.iter().find(|path| path.len() > 1) {
        return path
            .iter()
            .enumerate()
            .map(|(index, part)| {
                if index == 0 {
                    canonical_category(part)
                } else {
                    part.as_str()
                }
            })
            .collect();
    }
    let fallback = category_path(&item.category, &item.id, false);
    if fallback.first() == Some(&"Other")
        && let Some(path) = item.menu_paths.iter().find(|path| !path.is_empty())
    {
        return path
            .iter()
            .enumerate()
            .map(|(index, part)| {
                if index == 0 {
                    canonical_category(part)
                } else {
                    part.as_str()
                }
            })
            .collect();
    }
    fallback
}

/// Blueprints construction-group label derived from the same
/// mapping: the first two hierarchy levels, or Other for the
/// unmapped fallback.
#[cfg(test)]
pub fn construction_label(category: &str, id: &str, legacy: bool) -> String {
    construction_label_with_paths(category, id, legacy, &[])
}
pub fn construction_label_with_paths(
    category: &str,
    id: &str,
    legacy: bool,
    menu_paths: &[Vec<String>],
) -> String {
    if legacy {
        return "Legacy Recipes".into();
    }
    let item = Item {
        id: id.into(),
        name: String::new(),
        tech_type: String::new(),
        category: category.into(),
        menu_paths: menu_paths.to_vec(),
        icon: None,
        output: 1,
        ingredients: vec![],
        linked_items: vec![],
        linked_item_ids: vec![],
        legacy,
        menus: vec![],
        group: None,
        authored_index: None,
        menu_index: None,
        menu_node_ids: vec![],
        craft_time: None,
        blacklisted: false,
        grouped: false,
        station_craftable: false,
        recipe_issue: None,
        menu_paths_approximate: false,
    };
    let path = item_category_path(&item, false);
    if path.first() == Some(&"Other") {
        return "Other".into();
    }
    path.iter().take(2).copied().collect::<Vec<_>>().join(": ")
}
#[derive(Clone, Deserialize)]
pub struct Ingredient {
    pub item: String,
    pub quantity: u64,
}
#[derive(Clone)]
pub struct Node {
    pub id: String,
    pub quantity: u64,
    pub batches: u64,
    pub children: Vec<Node>,
}
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct PlanTotals {
    pub station_energy: f64,
    pub station_batches: u64,
    pub craft_seconds: f64,
    pub unknown_batches: u64,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Plan {
    pub selected: BTreeMap<String, u64>,
    /// Explicit check-offs, by item ID. This is the persisted form saved by
    /// earlier versions too, so old plans load unchanged: each entry means
    /// "every unit of this item in the plan is gathered or built". It does
    /// not store derived state; remaining counts are recomputed from the
    /// demand tree by [`Checklist::from_demand`].
    pub gathered: BTreeSet<String>,
}
impl Plan {
    /// Record or clear an explicit check-off for one item type.
    ///
    /// This only ever touches that item's own mark. In particular, clearing
    /// an ingredient whose count reached zero because a checked parent
    /// covered it does not uncheck the parent: deduction flows top-down
    /// only, and restoring a covered count means unchecking the item above
    /// it that covered it.
    pub fn set_checked(&mut self, id: &str, checked: bool) {
        if checked {
            self.gathered.insert(id.into());
        } else {
            self.gathered.remove(id);
        }
    }
}
/// Remaining counts for one calculated demand forest, after top-down
/// deduction of explicit check-offs.
///
/// Semantics:
/// - The input nodes are the already-calculated demand (net of inventory
///   and spare batch output allocated by [`Catalog::with_inventory`]), so
///   quantities, recipe multipliers, batch yields and spares are exactly
///   the node quantities; checking never reallocates stock or spares.
/// - An occurrence is covered when it is explicitly checked or any
///   ancestor occurrence is covered. A covered occurrence contributes
///   zero to `remaining`; its whole subtree is deducted, but only within
///   that branch. An ingredient shared with another branch keeps the
///   other branch's quantity: checking a multipurpose room that needs
///   3 titanium leaves a corridor's 2 titanium remaining, not zero.
/// - Checking an item directly covers every occurrence of that item type
///   in the plan (the checklist is per item, matching the persisted
///   `gathered` set), while checking a parent covers only the ingredient
///   quantities in its own subtree.
/// - Deduction is top-down only: checking every ingredient of an item
///   never checks the item itself or reduces its remaining count.
/// - Check-off is all units of an item type; the checkbox UI has no
///   partial-unit state. Partial remaining counts arise from shared
///   ingredients and from quantities greater than one.
/// - An item is shown checked/struck through only when its aggregate
///   remaining count reaches zero (and it was demanded at all).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Checklist {
    pub total: BTreeMap<String, u64>,
    pub remaining: BTreeMap<String, u64>,
}
impl Checklist {
    pub fn from_demand(nodes: &[Node], gathered: &BTreeSet<String>) -> Self {
        fn visit(
            node: &Node,
            ancestor_covered: bool,
            gathered: &BTreeSet<String>,
            checklist: &mut Checklist,
        ) {
            let covered = Checklist::occurrence_covered(&node.id, gathered, ancestor_covered);
            let total = checklist.total.entry(node.id.clone()).or_default();
            *total = total.saturating_add(node.quantity);
            let remaining = checklist.remaining.entry(node.id.clone()).or_default();
            if !covered {
                *remaining = remaining.saturating_add(node.quantity);
            }
            for child in &node.children {
                visit(child, covered, gathered, checklist);
            }
        }
        let mut checklist = Self::default();
        for node in nodes {
            visit(node, false, gathered, &mut checklist);
        }
        checklist
    }
    /// Whether one hierarchy occurrence is deducted: explicitly checked
    /// itself, or covered by a checked ancestor occurrence.
    pub fn occurrence_covered(
        id: &str,
        gathered: &BTreeSet<String>,
        ancestor_covered: bool,
    ) -> bool {
        ancestor_covered || gathered.contains(id)
    }
    pub fn total(&self, id: &str) -> u64 {
        self.total.get(id).copied().unwrap_or(0)
    }
    pub fn remaining(&self, id: &str) -> u64 {
        self.remaining.get(id).copied().unwrap_or(0)
    }
    /// Shown checked/struck through only at exactly zero remaining.
    pub fn is_complete(&self, id: &str) -> bool {
        self.total(id) > 0 && self.remaining(id) == 0
    }
}
pub struct Catalog {
    pub items: BTreeMap<String, Item>,
}
impl Catalog {
    pub fn parse(json: &str) -> Result<Self, String> {
        let list: Vec<Item> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let mut items = BTreeMap::new();
        for mut item in list {
            // An authored craftAmount below 1 is flagged by the
            // importer; plan it as one unit of raw demand rather
            // than rejecting the whole catalogue.
            if item.output == 0 && item.recipe_issue.is_some() {
                item.output = 1;
            }
            if let Some(icon) = &item.icon
                && !valid_icon_path(icon)
            {
                return Err("Invalid crafting icon path".into());
            }
            if item.output == 0 {
                return Err(format!("Zero output: {}", item.id));
            }
            if items.insert(item.id.clone(), item).is_some() {
                return Err("Duplicate item ID".into());
            }
        }
        let catalog = Self { items };
        for id in catalog.items.keys() {
            catalog.expand(id, 1)?;
        }
        Ok(catalog)
    }
    /// Join the icons section's owned index onto recipe items.
    /// Recipes themselves carry no icon links in format v2.
    pub fn apply_icon_index(&mut self, json: &str) {
        let Ok(index) = serde_json::from_str::<BTreeMap<String, String>>(json) else {
            return;
        };
        for item in self.items.values_mut() {
            item.icon = index
                .get(&item.tech_type)
                .or_else(|| index.get(&item.tech_type.to_lowercase()))
                .filter(|path| valid_icon_path(path))
                .cloned();
        }
    }
    pub fn expand(&self, id: &str, quantity: u64) -> Result<Node, String> {
        self.walk(id, quantity, &mut BTreeSet::new())
    }
    // Track only the active recursion path, allowing shared ingredients while rejecting recipe cycles.
    fn walk(&self, id: &str, quantity: u64, path: &mut BTreeSet<String>) -> Result<Node, String> {
        let item = self
            .items
            .get(id)
            .ok_or_else(|| format!("Unknown ingredient: {id}"))?;
        if path.len() >= 128 {
            return Err("Recipe chain is too deep".into());
        }
        if !path.insert(id.into()) {
            return Err(format!("Recipe cycle at {id}"));
        }
        // Recipes produce whole batches, so surplus output still requires a full set of ingredients.
        let batches = quantity.div_ceil(item.output);
        if item.recipe_issue.is_some() {
            path.remove(id);
            return Ok(Node {
                id: id.into(),
                quantity,
                batches,
                children: vec![],
            });
        }
        let mut children = Vec::new();
        for ingredient in &item.ingredients {
            // The game cache drops ingredient rows with amount
            // at or below zero; do the same instead of rejecting
            // the catalogue.
            if ingredient.quantity == 0 {
                continue;
            }
            let count = batches
                .checked_mul(ingredient.quantity)
                .ok_or("Quantity overflow")?;
            children.push(self.walk(&ingredient.item, count, path)?);
        }
        path.remove(id);
        Ok(Node {
            id: id.into(),
            quantity,
            batches,
            children,
        })
    }
    /// Allocate actual owned items once across the complete plan. Finished
    /// intermediates replace their ingredients; spare batch output is reused.
    pub fn with_inventory(
        &self,
        plan: &Plan,
        stock: &BTreeMap<String, u64>,
    ) -> Result<Vec<Node>, String> {
        Ok(self.with_inventory_and_spare_items(plan, stock)?.0)
    }
    /// As [`Catalog::with_inventory`], plus the net number of spare
    /// items left from multi-output recipes after spare output has
    /// been reused elsewhere in the plan. Initial stock and linked
    /// outputs are not counted as spares.
    pub fn with_inventory_and_spare_items(
        &self,
        plan: &Plan,
        stock: &BTreeMap<String, u64>,
    ) -> Result<(Vec<Node>, u64), String> {
        let (nodes, spares) = self.with_inventory_and_spare_breakdown(plan, stock)?;
        let spare_items = spares
            .values()
            .try_fold(0u64, |total, count| total.checked_add(*count))
            .ok_or("Quantity overflow")?;
        Ok((nodes, spare_items))
    }

    /// As [`Catalog::with_inventory_and_spare_items`], with the
    /// net spare count per item. Duplicates are already combined
    /// by item id; zero entries are omitted.
    pub fn with_inventory_and_spare_breakdown(
        &self,
        plan: &Plan,
        stock: &BTreeMap<String, u64>,
    ) -> Result<(Vec<Node>, BTreeMap<String, u64>), String> {
        fn walk(
            catalog: &Catalog,
            id: &str,
            wanted: u64,
            stock: &mut BTreeMap<String, u64>,
            spare_stock: &mut BTreeMap<String, u64>,
            path: &mut BTreeSet<String>,
        ) -> Result<Option<Node>, String> {
            let have = stock.entry(id.into()).or_default();
            let used = wanted.min(*have);
            *have -= used;
            // Generated spares are allocated before other stock, so
            // what remains in spare_stock is genuinely left over.
            let spare = spare_stock.entry(id.into()).or_default();
            *spare -= used.min(*spare);
            let quantity = wanted - used;
            if quantity == 0 {
                return Ok(None);
            }
            if path.len() >= 128 {
                return Err("Recipe chain is too deep".into());
            }
            if !path.insert(id.into()) {
                return Err(format!("Recipe cycle at {id}"));
            }
            let item = catalog
                .items
                .get(id)
                .ok_or_else(|| format!("Unknown ingredient {id}"))?;
            let batches = quantity.div_ceil(item.output);
            if item.recipe_issue.is_some() {
                path.remove(id);
                return Ok(Some(Node {
                    id: id.into(),
                    quantity,
                    batches,
                    children: vec![],
                }));
            }
            let mut children = vec![];
            for ingredient in &item.ingredients {
                if ingredient.quantity == 0 {
                    continue;
                }
                let count = batches
                    .checked_mul(ingredient.quantity)
                    .ok_or("Quantity overflow")?;
                if let Some(node) =
                    walk(catalog, &ingredient.item, count, stock, spare_stock, path)?
                {
                    children.push(node)
                }
            }
            if !item.ingredients.is_empty() {
                let spare = batches
                    .checked_mul(item.output)
                    .ok_or("Quantity overflow")?
                    - quantity;
                let owned = stock.entry(id.into()).or_default();
                *owned = owned.checked_add(spare).ok_or("Quantity overflow")?;
                if item.output > 1 {
                    let spare_owned = spare_stock.entry(id.into()).or_default();
                    *spare_owned = spare_owned.checked_add(spare).ok_or("Quantity overflow")?;
                }
                let linked_ids = if item.linked_item_ids.is_empty() {
                    item.linked_items
                        .iter()
                        .filter_map(|label| {
                            catalog
                                .items
                                .values()
                                .find(|i| {
                                    i.id == *label || i.name == *label || i.tech_type == *label
                                })
                                .map(|i| i.id.clone())
                        })
                        .collect::<Vec<_>>()
                } else {
                    item.linked_item_ids.clone()
                };
                for linked in linked_ids {
                    let owned = stock.entry(linked).or_default();
                    *owned = owned.checked_add(batches).ok_or("Quantity overflow")?;
                }
            }
            path.remove(id);
            Ok(Some(Node {
                id: id.into(),
                quantity,
                batches,
                children,
            }))
        }
        let mut stock = stock.clone();
        let mut spare_stock = BTreeMap::new();
        let mut result = vec![];
        // Craft in dependency order, not id order: an item whose
        // spare or linked output feeds another selected item is
        // allocated first, so that output can offset the other
        // item's ingredients as it would for a player crafting
        // in that order. Delivery still assumes the output fits
        // in the inventory; the game stops pickup when full.
        let closure = |root: &str| {
            let mut seen = BTreeSet::new();
            let mut stack = vec![root.to_owned()];
            while let Some(current) = stack.pop() {
                if seen.insert(current.clone())
                    && let Some(item) = self.items.get(&current)
                {
                    stack.extend(item.ingredients.iter().map(|i| i.item.clone()));
                }
            }
            seen
        };
        let closures: BTreeMap<&String, BTreeSet<String>> =
            plan.selected.keys().map(|id| (id, closure(id))).collect();
        let mut selected: Vec<(&String, &u64)> = plan.selected.iter().collect();
        selected.sort_by(|(a, _), (b, _)| {
            let feeds = |id: &String| {
                let outputs: Vec<&str> = self
                    .items
                    .get(id)
                    .map(|item| {
                        std::iter::once(id.as_str())
                            .chain(item.linked_item_ids.iter().map(String::as_str))
                            .collect()
                    })
                    .unwrap_or_default();
                closures
                    .iter()
                    .filter(|(other, set)| {
                        other.as_str() != id.as_str()
                            && outputs.iter().any(|output| set.contains(*output))
                    })
                    .count()
            };
            feeds(b).cmp(&feeds(a)).then_with(|| a.cmp(b))
        });
        for (id, count) in selected {
            if let Some(node) = walk(
                self,
                id,
                *count,
                &mut stock,
                &mut spare_stock,
                &mut BTreeSet::new(),
            )? {
                result.push(node)
            }
        }
        spare_stock.retain(|_, count| *count > 0);
        Ok((result, spare_stock))
    }
    /// Station energy and craft time for a calculated plan.
    /// Station crafting charges a flat 5 energy per batch and
    /// takes max(2.7s, craftTime) + 0.1s (GhostCrafter /
    /// CrafterLogic); Builder pieces take 1s per ingredient unit
    /// (0.2s with none); Constructor builds use their hardcoded
    /// durations. Recipes with no station or Builder evidence
    /// count as unknown batches and add neither energy nor time.
    pub fn plan_totals(&self, nodes: &[Node]) -> PlanTotals {
        fn visit(catalog: &Catalog, node: &Node, totals: &mut PlanTotals) {
            if let Some(item) = catalog.items.get(&node.id)
                && !item.ingredients.is_empty()
                && item.recipe_issue.is_none()
            {
                let batches = node.batches as f64;
                let constructor = item.menus.iter().any(|m| m == "Constructor")
                    || item.group.as_deref() == Some("Constructor");
                let builder = matches!(
                    item.group.as_deref(),
                    Some(
                        "Base Pieces"
                            | "Exterior Modules"
                            | "Interior Pieces"
                            | "Interior Modules"
                            | "Miscellaneous"
                    )
                ) || (!item.menus.is_empty()
                    && item.menus.iter().all(|m| m == "Builder"))
                    || (item.group.is_none()
                        && item.menus.is_empty()
                        && category_path(&item.category, &item.id, false).first()
                            == Some(&"Builder Tool"));
                if constructor {
                    totals.craft_seconds += batches
                        * match item.tech_type.as_str() {
                            "RocketBase" => 25.0,
                            "Cyclops" => 20.0,
                            "Seamoth" | "Exosuit" => 10.0,
                            tech if tech.starts_with("RocketStage") => 5.0,
                            _ => 3.0,
                        };
                } else if !item.menus.is_empty()
                    || (item.group.is_none()
                        && matches!(
                            category_path(&item.category, &item.id, false).first(),
                            Some(
                                &"Fabricator"
                                    | &"Modification Station"
                                    | &"Vehicle Upgrade Console"
                                    | &"Scanner Room"
                                    | &"Cyclops Fabricator"
                            )
                        ))
                {
                    totals.station_energy += 5.0 * batches;
                    totals.station_batches += node.batches;
                    totals.craft_seconds +=
                        batches * (item.craft_time.unwrap_or(0.0).max(2.7) + 0.1);
                } else if builder {
                    let units: u64 = item.ingredients.iter().map(|i| i.quantity).sum();
                    totals.craft_seconds += batches * if units == 0 { 0.2 } else { units as f64 };
                } else {
                    totals.unknown_batches += node.batches;
                }
            }
            for child in &node.children {
                visit(catalog, child, totals);
            }
        }
        let mut totals = PlanTotals::default();
        for node in nodes {
            visit(self, node, &mut totals);
        }
        totals
    }
    /// Reference implementation for tests; production uses inventory-aware levels.
    #[cfg(test)]
    pub fn levels(nodes: &[Node]) -> BTreeMap<usize, BTreeMap<String, u64>> {
        fn visit(node: &Node, levels: &mut BTreeMap<usize, BTreeMap<String, u64>>) -> usize {
            let step = node
                .children
                .iter()
                .map(|child| visit(child, levels) + 1)
                .max()
                .unwrap_or(0);
            *levels
                .entry(step)
                .or_default()
                .entry(node.id.clone())
                .or_default() += node.quantity;
            step
        }
        let mut levels = BTreeMap::new();
        for node in nodes {
            visit(node, &mut levels);
        }
        levels
    }
    pub fn remaining_levels(&self, nodes: &[Node]) -> BTreeMap<usize, BTreeMap<String, u64>> {
        self.step_levels(nodes, None)
    }
    /// The same step grouping as [`Catalog::remaining_levels`], with
    /// top-down check-off deduction applied. Every demanded entry is kept,
    /// at zero when fully covered, so the steps view can strike it through
    /// instead of dropping the row. Grouping per step matters when
    /// inventory pruning puts occurrences of one item at different steps:
    /// each row then shows only its own remaining count.
    pub fn deducted_levels(
        &self,
        nodes: &[Node],
        gathered: &BTreeSet<String>,
    ) -> BTreeMap<usize, BTreeMap<String, u64>> {
        self.step_levels(nodes, Some(gathered))
    }
    fn step_levels(
        &self,
        nodes: &[Node],
        gathered: Option<&BTreeSet<String>>,
    ) -> BTreeMap<usize, BTreeMap<String, u64>> {
        fn visit(
            catalog: &Catalog,
            node: &Node,
            ancestor_covered: bool,
            gathered: Option<&BTreeSet<String>>,
            out: &mut BTreeMap<usize, BTreeMap<String, u64>>,
        ) -> usize {
            let covered = gathered.is_some_and(|gathered| {
                Checklist::occurrence_covered(&node.id, gathered, ancestor_covered)
            });
            let step = if catalog.items[&node.id].ingredients.is_empty() {
                0
            } else {
                node.children
                    .iter()
                    .map(|c| visit(catalog, c, covered, gathered, out))
                    .max()
                    .unwrap_or(0)
                    + 1
            };
            let entry = out
                .entry(step)
                .or_default()
                .entry(node.id.clone())
                .or_default();
            if !covered {
                *entry = entry.saturating_add(node.quantity);
            }
            step
        }
        let mut out = BTreeMap::new();
        for node in nodes {
            visit(self, node, false, gathered, &mut out);
        }
        out
    }
    pub fn totals(nodes: &[Node]) -> BTreeMap<String, u64> {
        fn add(node: &Node, totals: &mut BTreeMap<String, u64>) {
            if node.children.is_empty() {
                *totals.entry(node.id.clone()).or_default() += node.quantity;
            } else {
                for child in &node.children {
                    add(child, totals);
                }
            }
        }
        let mut totals = BTreeMap::new();
        for node in nodes {
            add(node, &mut totals);
        }
        totals
    }
}

pub fn valid_icon_path(name: &str) -> bool {
    name.strip_prefix("crafting-icons/").is_some_and(|file| {
        file.len() == 68
            && file.ends_with(".png")
            && file[..64].bytes().all(|c| c.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_category_mapping_agrees_for_crafting_and_blueprints() {
        // Neptune stages on the platform, platform itself in the bay.
        assert_eq!(
            category_path("Constructor", "rocket_stage", false),
            ["Neptune Launch Platform"]
        );
        assert_eq!(
            construction_label("Constructor", "rocket_stage", false),
            "Neptune Launch Platform"
        );
        assert_eq!(
            category_path("Constructor", "rocket_base", false),
            ["Mobile Vehicle Bay"]
        );
        assert_eq!(
            construction_label("Constructor", "rocket_base", false),
            "Mobile Vehicle Bay"
        );
        // Crafted items are Fabricator resources on both screens.
        assert_eq!(
            category_path("Crafted items", "part", false),
            ["Fabricator", "Resources", "Crafted items"]
        );
        assert_eq!(
            construction_label("Crafted items", "part", false),
            "Fabricator: Resources"
        );
        assert_eq!(
            construction_label("Misc Hullplates", "plate", false),
            "Builder Tool: Miscellaneous"
        );
        // Unmapped (including not-yet-mapped Below Zero) categories
        // fall back to Other on both screens.
        assert_eq!(
            category_path("Unmapped BZ Category", "x", false),
            ["Other", "Unmapped BZ Category"]
        );
        assert_eq!(
            construction_label("Unmapped BZ Category", "x", false),
            "Other"
        );
        assert_eq!(construction_label("Tools", "x", true), "Legacy Recipes");
        // Imported CraftTree hierarchy wins over the fallback table,
        // including a station/category the table does not know.
        let paths = vec![vec![
            "Fabricator".into(),
            "Food".into(),
            "Cooked Food".into(),
        ]];
        assert_eq!(
            construction_label_with_paths("Cooked Food", "fish", false, &paths),
            "Fabricator: Food"
        );
        let paths = vec![vec!["New Station".into(), "New Group".into()]];
        assert_eq!(
            construction_label_with_paths("New Category", "x", false, &paths),
            "New Station: New Group"
        );
    }
    #[test]
    fn station_names_and_progression_ranks() {
        // Imported internal tree names display as the station's
        // in-game name, on Crafting and Blueprints alike.
        let paths = vec![vec!["Seamoth Upgrades".into(), "Common Modules".into()]];
        assert_eq!(
            construction_label_with_paths("Vehicle Upgrades", "x", false, &paths),
            "Vehicle Upgrade Console: Common Modules"
        );
        let paths = vec![vec!["Constructor".into(), "Rocket".into()]];
        assert_eq!(
            construction_label_with_paths("Constructor", "rocket_base", false, &paths),
            "Mobile Vehicle Bay: Rocket"
        );
        // Neptune platform item in the bay, stages on the platform.
        assert_eq!(
            category_path("Constructor", "rocket_base", false),
            ["Mobile Vehicle Bay"]
        );
        assert_eq!(
            category_path("Constructor", "rocket_stage", false),
            ["Neptune Launch Platform"]
        );
        // Below Zero Alan parts and food/drinks fallback.
        assert_eq!(
            category_path("Precursor Body Parts", "organs", false),
            ["Alan Parts"]
        );
        assert_eq!(
            category_path("Food And Drinks", "water", false),
            ["Fabricator", "Survival"]
        );
        assert_eq!(canonical_category("Precursor"), "Alan Parts");
        // Progression ranks, Legacy above Raw Materials last.
        let order = [
            "Fabricator",
            "Modification Station",
            "Vehicle Upgrade Console",
            "Mobile Vehicle Bay",
            "Cyclops Fabricator",
            "Neptune Launch Platform",
            "Builder Tool",
            "Scanner Room",
            "Other",
            "Legacy Recipes",
            "Raw Materials",
        ];
        let ranks: Vec<u8> = order.iter().map(|name| category_rank(name)).collect();
        assert!(ranks.windows(2).all(|pair| pair[0] < pair[1]), "{ranks:?}");
        assert_eq!(
            category_rank("Seatruck Fabricator"),
            category_rank("Cyclops Fabricator")
        );
        assert_eq!(
            category_rank("Alan Parts"),
            category_rank("Neptune Launch Platform")
        );
    }
    fn catalog() -> Catalog {
        Catalog::parse(r#"[
            {"id":"salvage","name":"Salvage","category":"Raw materials"},
            {"id":"ore","name":"Ore","category":"Raw materials"},
            {"id":"alloy","name":"Alloy","category":"Resources","output":4,"ingredients":[{"item":"salvage","quantity":1}]},
            {"id":"part","name":"Part","category":"Tools","ingredients":[{"item":"alloy","quantity":5},{"item":"ore","quantity":2}]}
        ]"#).unwrap()
    }
    #[test]
    fn roots_batches_leftovers_and_multiple_selections() {
        let c = catalog();
        let alloy = c.expand("alloy", 5).unwrap();
        assert_eq!(alloy.batches, 2);
        assert_eq!(alloy.batches * c.items["alloy"].output - alloy.quantity, 3);
        assert_eq!(alloy.children[0].quantity, 2);
        let nodes = [c.expand("part", 2).unwrap(), c.expand("alloy", 1).unwrap()];
        assert_eq!(nodes[0].id, "part");
        assert_eq!(Catalog::totals(&nodes)["salvage"], 4);
        assert_eq!(Catalog::totals(&nodes)["ore"], 4);
        let levels = Catalog::levels(&nodes);
        assert_eq!(levels[&2]["part"], 2);
        assert_eq!(levels[&1]["alloy"], 11);
        assert_eq!(levels[&0]["salvage"], 4);
    }
    #[test]
    fn owned_intermediates_and_shared_stock_are_allocated_once() {
        let c = catalog();
        let mut p = Plan::default();
        p.selected.insert("part".into(), 2);
        let nodes = c
            .with_inventory(
                &p,
                &BTreeMap::from([("alloy".into(), 6), ("ore".into(), 3)]),
            )
            .unwrap();
        let totals = Catalog::totals(&nodes);
        assert_eq!(nodes[0].children[0].quantity, 4);
        assert_eq!(totals["salvage"], 1);
        assert_eq!(totals["ore"], 1);
        p.selected.insert("alloy".into(), 1);
        let nodes = c
            .with_inventory(&p, &BTreeMap::from([("salvage".into(), 1)]))
            .unwrap();
        // Batch surplus from the first selected output is reused by the next.
        assert_eq!(Catalog::totals(&nodes)["salvage"], 2);
        assert!(
            c.with_inventory(
                &p,
                &BTreeMap::from([("alloy".into(), 1), ("part".into(), 2)])
            )
            .unwrap()
            .is_empty()
        );
    }
    #[test]
    fn shared_batch_surplus_and_linked_outputs_are_reused() {
        let c = catalog();
        let mut p = Plan::default();
        p.selected.insert("alloy".into(), 1);
        p.selected.insert("part".into(), 1);
        let (nodes, spare_items) = c
            .with_inventory_and_spare_items(&p, &BTreeMap::new())
            .unwrap();
        assert_eq!(Catalog::totals(&nodes)["salvage"], 2);
        // Alloy outputs 4 per craft: selecting 1 leaves 3 spare, the
        // part consumes 5 (3 spare plus 2 newly crafted, leaving 2),
        // so 2 spare items remain in total.
        assert_eq!(spare_items, 2);
        let (_, breakdown) = c
            .with_inventory_and_spare_breakdown(&p, &BTreeMap::new())
            .unwrap();
        assert_eq!(breakdown.values().sum::<u64>(), 2);
        assert!(breakdown.values().all(|count| *count > 0));
        for field in [r#""linked_item_ids":["ore"]"#, r#""linked_items":["Ore"]"#] {
            let json = format!(
                r#"[{{"id":"a","name":"A","category":"x","ingredients":[{{"item":"raw","quantity":1}}],{field}}},{{"id":"ore","name":"Ore","category":"x"}},{{"id":"raw","name":"Raw","category":"x"}}]"#
            );
            let c = Catalog::parse(&json).unwrap();
            let mut p = Plan::default();
            p.selected.insert("a".into(), 1);
            p.selected.insert("ore".into(), 1);
            let nodes = c.with_inventory(&p, &BTreeMap::new()).unwrap();
            assert_eq!(nodes.len(), 1);
            assert_eq!(Catalog::totals(&nodes)["raw"], 1);
        }
    }
    #[test]
    fn deducted_levels_keep_zero_rows_and_match_total_levels() {
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 1), ("multipurpose", 1)]);
        let mut plan = Plan::default();
        plan.set_checked("multipurpose", true);
        let totals = c.remaining_levels(&nodes);
        let remaining = c.deducted_levels(&nodes, &plan.gathered);
        // Same steps and rows in both; only the counts are deducted.
        assert_eq!(
            totals.keys().collect::<Vec<_>>(),
            remaining.keys().collect::<Vec<_>>()
        );
        for (step, entries) in &totals {
            assert_eq!(
                entries.keys().collect::<Vec<_>>(),
                remaining[step].keys().collect::<Vec<_>>()
            );
        }
        assert_eq!(remaining[&0]["titanium"], 2);
        assert_eq!(remaining[&0]["glass"], 0);
        assert_eq!(remaining[&1]["multipurpose"], 0);
        assert_eq!(remaining[&1]["corridor"], 1);
    }
    fn base_catalog() -> Catalog {
        Catalog::parse(r#"[
            {"id":"titanium","name":"Titanium","category":"Raw materials"},
            {"id":"glass","name":"Glass","category":"Resources"},
            {"id":"corridor","name":"Corridor","category":"Base Piece","ingredients":[{"item":"titanium","quantity":2}]},
            {"id":"multipurpose","name":"Multipurpose room","category":"Base Room","ingredients":[{"item":"titanium","quantity":3},{"item":"glass","quantity":1}]}
        ]"#).unwrap()
    }
    fn demand(c: &Catalog, selected: &[(&str, u64)]) -> Vec<Node> {
        selected
            .iter()
            .map(|(id, quantity)| c.expand(id, *quantity).unwrap())
            .collect()
    }
    #[test]
    fn checking_a_room_deducts_only_its_own_titanium() {
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 1), ("multipurpose", 1)]);
        let mut plan = Plan::default();
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.total("titanium"), 5);
        assert_eq!(checklist.remaining("titanium"), 5);

        plan.set_checked("multipurpose", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        // The corridor's 2 titanium remain; titanium is not complete.
        assert_eq!(checklist.remaining("titanium"), 2);
        assert!(!checklist.is_complete("titanium"));
        assert_eq!(checklist.remaining("corridor"), 1);
        assert!(checklist.is_complete("multipurpose"));
        // Ingredients used only by the room do reach zero.
        assert_eq!(checklist.remaining("glass"), 0);
        assert!(checklist.is_complete("glass"));

        // Unchecking the room restores the deducted counts.
        plan.set_checked("multipurpose", false);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("titanium"), 5);
        assert_eq!(checklist.remaining("glass"), 1);

        // Checking both rooms finally takes titanium to zero.
        plan.set_checked("multipurpose", true);
        plan.set_checked("corridor", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("titanium"), 0);
        assert!(checklist.is_complete("titanium"));
    }
    #[test]
    fn checking_ingredients_never_checks_the_item_above() {
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 1), ("multipurpose", 1)]);
        let mut plan = Plan::default();
        // Every ingredient of the multipurpose room, checked directly.
        plan.set_checked("titanium", true);
        plan.set_checked("glass", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert!(checklist.is_complete("titanium"));
        assert_eq!(checklist.remaining("multipurpose"), 1);
        assert!(!checklist.is_complete("multipurpose"));
        assert_eq!(checklist.remaining("corridor"), 1);
    }
    #[test]
    fn unchecking_a_covered_ingredient_does_not_uncheck_its_parent() {
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 1), ("multipurpose", 1)]);
        let mut plan = Plan::default();
        plan.set_checked("multipurpose", true);
        // Titanium was never explicitly checked; clearing it is a no-op and
        // must not remove the room's mark (the old cascading behaviour).
        plan.set_checked("titanium", false);
        assert!(plan.gathered.contains("multipurpose"));
        assert_eq!(
            Checklist::from_demand(&nodes, &plan.gathered).remaining("titanium"),
            2
        );
        // An explicit titanium mark on top of the room's deduction, then
        // removed again, returns to exactly the room-deducted count.
        plan.set_checked("titanium", true);
        assert_eq!(
            Checklist::from_demand(&nodes, &plan.gathered).remaining("titanium"),
            0
        );
        plan.set_checked("titanium", false);
        assert_eq!(
            Checklist::from_demand(&nodes, &plan.gathered).remaining("titanium"),
            2
        );
        // And the explicit mark alone survives unchecking the room.
        plan.set_checked("titanium", true);
        plan.set_checked("multipurpose", false);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("titanium"), 0);
        assert_eq!(checklist.remaining("multipurpose"), 1);
        assert_eq!(checklist.remaining("glass"), 1);
    }
    #[test]
    fn nested_shared_grandchildren_deduct_per_branch() {
        let c = Catalog::parse(r#"[
            {"id":"raw","name":"Raw","category":"Raw materials"},
            {"id":"ingot","name":"Ingot","category":"Resources","ingredients":[{"item":"raw","quantity":2}]},
            {"id":"frame","name":"Frame","category":"Resources","ingredients":[{"item":"ingot","quantity":3}]},
            {"id":"hull","name":"Hull","category":"Tools","ingredients":[{"item":"frame","quantity":2},{"item":"ingot","quantity":1}]},
            {"id":"other","name":"Other","category":"Tools","ingredients":[{"item":"frame","quantity":1},{"item":"raw","quantity":5}]}
        ]"#).unwrap();
        let nodes = demand(&c, &[("hull", 1), ("other", 1)]);
        let mut plan = Plan::default();
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.total("frame"), 3);
        assert_eq!(checklist.total("ingot"), 10);
        assert_eq!(checklist.total("raw"), 25);

        // Hull covers its frames, their ingots and raw, plus its direct
        // ingot; the other branch keeps frame 1, ingot 3, raw 6 + 5.
        plan.set_checked("hull", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("frame"), 1);
        assert_eq!(checklist.remaining("ingot"), 3);
        assert_eq!(checklist.remaining("raw"), 11);
        assert_eq!(checklist.remaining("other"), 1);

        // Explicitly checking frame covers frames in both branches and
        // their subtrees, but not hull's direct ingot or other's raw,
        // and does not check "other".
        plan.set_checked("frame", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("frame"), 0);
        assert_eq!(checklist.remaining("ingot"), 0);
        assert_eq!(checklist.remaining("raw"), 5);
        assert_eq!(checklist.remaining("other"), 1);

        // Unchecking hull while frame stays checked restores hull and its
        // direct ingot (raw 2) on top of other's direct raw 5.
        plan.set_checked("hull", false);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("hull"), 1);
        assert_eq!(checklist.remaining("frame"), 0);
        assert_eq!(checklist.remaining("ingot"), 1);
        assert_eq!(checklist.remaining("raw"), 7);
    }
    #[test]
    fn quantities_above_one_multiply_the_deduction() {
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 3), ("multipurpose", 2)]);
        let mut plan = Plan::default();
        assert_eq!(
            Checklist::from_demand(&nodes, &plan.gathered).total("titanium"),
            12
        );
        plan.set_checked("multipurpose", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("titanium"), 6);
        assert_eq!(checklist.remaining("glass"), 0);
        assert_eq!(checklist.remaining("corridor"), 3);
    }
    #[test]
    fn batch_yields_and_spares_deduct_the_calculated_demand() {
        let c = catalog();
        // Part needs 5 alloy: 2 crafts, 8 produced, 3 spare, 2 salvage.
        // A separately selected alloy needs 1 craft and 1 salvage.
        let nodes = demand(&c, &[("part", 1), ("alloy", 1)]);
        let mut plan = Plan::default();
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.total("alloy"), 6);
        assert_eq!(checklist.total("salvage"), 3);
        plan.set_checked("part", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("alloy"), 1);
        assert_eq!(checklist.remaining("salvage"), 1);
        assert_eq!(checklist.remaining("ore"), 0);

        // Checking alloy directly covers every alloy occurrence and its
        // salvage, without checking the part above it.
        plan.set_checked("part", false);
        plan.set_checked("alloy", true);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert_eq!(checklist.remaining("alloy"), 0);
        assert_eq!(checklist.remaining("salvage"), 0);
        assert_eq!(checklist.remaining("part"), 1);
        assert_eq!(checklist.remaining("ore"), 2);

        // With inventory-aware calculation, spare alloy from the selected
        // alloy is already allocated to the part, so the part's alloy node
        // is 2 and checking the part deducts only that net demand.
        let mut selected = Plan::default();
        selected.selected.insert("alloy".into(), 1);
        selected.selected.insert("part".into(), 1);
        let nodes = c.with_inventory(&selected, &BTreeMap::new()).unwrap();
        selected.set_checked("part", true);
        let checklist = Checklist::from_demand(&nodes, &selected.gathered);
        assert_eq!(checklist.total("alloy"), 3);
        assert_eq!(checklist.remaining("alloy"), 1);
        assert_eq!(checklist.remaining("salvage"), 1);
    }
    #[test]
    fn legacy_saved_checked_sets_load_and_deduct() {
        // The pre-existing persisted shape: selected quantities plus a set
        // of explicitly checked item IDs, with no derived state.
        let mut plan: Plan = serde_json::from_str(
            r#"{"selected":{"corridor":1,"multipurpose":1},"gathered":["multipurpose"]}"#,
        )
        .unwrap();
        assert_eq!(plan.selected["corridor"], 1);
        assert!(plan.gathered.contains("multipurpose"));
        let c = base_catalog();
        let nodes = demand(&c, &[("corridor", 1), ("multipurpose", 1)]);
        assert_eq!(
            Checklist::from_demand(&nodes, &plan.gathered).remaining("titanium"),
            2
        );
        // A legacy mark on a raw ingredient still means that item is done,
        // without checking the rooms above it.
        plan.gathered = BTreeSet::from(["titanium".into()]);
        let checklist = Checklist::from_demand(&nodes, &plan.gathered);
        assert!(checklist.is_complete("titanium"));
        assert_eq!(checklist.remaining("multipurpose"), 1);
        // Serialising keeps the same shape for older builds to read.
        let saved = serde_json::to_value(&plan).unwrap();
        assert_eq!(saved["gathered"], serde_json::json!(["titanium"]));
    }
    #[test]
    fn empty_and_unknown_checklists_are_not_complete() {
        let checklist = Checklist::from_demand(&[], &BTreeSet::from(["ghost".into()]));
        assert_eq!(checklist.total("ghost"), 0);
        assert_eq!(checklist.remaining("ghost"), 0);
        assert!(!checklist.is_complete("ghost"));
        assert!(!Checklist::occurrence_covered(
            "titanium",
            &BTreeSet::new(),
            false
        ));
        assert!(Checklist::occurrence_covered(
            "titanium",
            &BTreeSet::new(),
            true
        ));
    }
    #[test]
    fn rejects_invalid_graphs_and_overflow() {
        assert!(Catalog::parse(r#"[{"id":"x","name":"X","category":"x","ingredients":[{"item":"x","quantity":1}]}]"#).is_err());
        assert!(Catalog::parse(r#"[{"id":"x","name":"X","category":"x","ingredients":[{"item":"absent","quantity":1}]}]"#).is_err());
        assert!(Catalog::parse(r#"[{"id":"x","name":"X","category":"x","output":0}]"#).is_err());
        assert!(catalog().expand("part", u64::MAX).is_err());
    }

    #[test]
    fn flagged_recipes_plan_as_raw_demand_and_totals_use_station_rules() {
        let catalog = Catalog::parse(
            r#"[
            {"id":"raw","name":"Raw","category":"Raw materials"},
            {"id":"part","name":"Part","category":"Basic Materials","menus":["Fabricator"],
             "ingredients":[{"item":"raw","quantity":2}]},
            {"id":"room","name":"Room","category":"Base Piece","group":"Base Pieces",
             "ingredients":[{"item":"raw","quantity":3}]},
            {"id":"cyclic","name":"Cyclic","category":"Workbench","output":0,
             "recipe_issue":"cyclic","ingredients":[{"item":"cyclic","quantity":1}]}
            ]"#,
        )
        .unwrap();
        let plan = Plan {
            selected: BTreeMap::from([
                ("part".into(), 2),
                ("room".into(), 1),
                ("cyclic".into(), 1),
            ]),
            gathered: BTreeSet::new(),
        };
        let nodes = catalog.with_inventory(&plan, &BTreeMap::new()).unwrap();
        let totals = catalog.plan_totals(&nodes);
        // Two fabricator batches: flat 5 energy each, animation
        // floor 2.7s + 0.1s each. One Builder piece: 1s per
        // ingredient unit. The flagged recipe adds neither.
        assert_eq!(totals.station_energy, 10.0);
        assert_eq!(totals.station_batches, 2);
        assert!((totals.craft_seconds - (2.0 * 2.8 + 3.0)).abs() < 1e-9);
        assert_eq!(totals.unknown_batches, 0);
    }
    #[test]
    fn linked_output_offsets_later_selected_item_regardless_of_id_order() {
        // "aaa" needs the linked output of "zzz"; id order would
        // allocate aaa first and miss the offset.
        let catalog = Catalog::parse(
            r#"[
            {"id":"raw","name":"Raw","category":"Raw materials"},
            {"id":"byproduct","name":"Byproduct","category":"Raw materials"},
            {"id":"zzz","name":"Zzz","category":"Basic Materials",
             "ingredients":[{"item":"raw","quantity":1}],
             "linked_item_ids":["byproduct"]},
            {"id":"aaa","name":"Aaa","category":"Basic Materials",
             "ingredients":[{"item":"byproduct","quantity":1}]}
            ]"#,
        )
        .unwrap();
        let plan = Plan {
            selected: BTreeMap::from([("aaa".into(), 1), ("zzz".into(), 1)]),
            gathered: BTreeSet::new(),
        };
        let nodes = catalog.with_inventory(&plan, &BTreeMap::new()).unwrap();
        let totals = Catalog::totals(&nodes);
        assert_eq!(totals.get("raw"), Some(&1));
        assert_eq!(totals.get("byproduct"), None);
    }
}
