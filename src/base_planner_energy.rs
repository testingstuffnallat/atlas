//! Pure, game-data-driven integrity and steady-state power estimates.
//!
//! Imported numeric rules are extracted from the selected game. There are no
//! fallback generation rates or storage capacities: unknown imports are surfaced
//! in the summary. Power values use units per game second, not per rendered frame.
use crate::base_planner_rules::{self, Attachment, FreePlacement, Piece, Placement};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Network {
    pub members: Vec<u64>,
    pub integrity: f32,
}
#[derive(Clone, Debug, Default)]
pub struct Generator {
    pub id: u64,
    pub production: f32,
    pub capacity: Option<f32>,
    /// Generator kind (`solar`, `thermal`, `bioreactor`, `nuclear`)
    /// and, for reactors, the chosen fuel and loaded item count.
    pub kind: String,
    pub fuel: String,
    pub fuel_items: u32,
}
#[derive(Clone, Debug, Default)]
pub struct Summary {
    pub integrity: f32,
    pub integrity_known: bool,
    pub production: f32,
    pub consumption: f32,
    pub capacity: f32,
    pub unknown: Vec<String>,
    pub assumptions: Vec<String>,
    pub generators: Vec<Generator>,
    pub networks: Vec<Network>,
}
fn number(value: &Value, field: &str) -> Option<f32> {
    value
        .get(field)?
        .as_f64()
        .map(|n| n as f32)
        .filter(|n| n.is_finite())
}
fn integrity_value(rules: &Value, piece: &Piece) -> Option<f32> {
    let table = &rules["integrity"];
    if !piece.cell_type.is_empty() {
        let mut value = table["cell"].get(&piece.cell_type)?.as_f64()? as f32;
        // Base.GetHullStrength subtracts the glass cell value's
        // magnitude, doubling a negative cell and cancelling a
        // positive one; fitted faces are counted separately.
        if piece.extra.get("glass").and_then(Value::as_bool) == Some(true) {
            value -= value.abs();
        }
        return Some(value);
    }
    let face = piece
        .extra
        .get("face_type")
        .and_then(Value::as_str)
        .filter(|face| !face.is_empty())
        .or_else(|| match piece.key() {
            "BaseBulkhead" => Some("BulkheadClosed"),
            "BasePartition" => Some("Partition"),
            "BasePartitionDoor" => Some("PartitionDoor"),
            "BaseWaterPark" => Some("WaterPark"),
            _ => None,
        });
    if let Some(face) = face {
        return table["face"].get(face)?.as_f64().map(|n| n as f32);
    }
    // Explicit per-piece values are extracted by the catalog importer. Interior
    // decorations and ordinary generators do not alter hull strength.
    Some(piece.integrity)
}
pub fn piece_integrity(rules: &Value, piece: &Piece) -> f32 {
    integrity_value(rules, piece).unwrap_or(0.0)
}
pub fn is_charger(tech: &str) -> bool {
    matches!(
        tech,
        "BatteryCharger"
            | "PowerCellCharger"
            | "BaseMoonpool"
            | "BaseMoonpoolRotated"
            | "BaseRechargePlatform"
    )
}

pub fn is_vehicle_charger(tech: &str) -> bool {
    matches!(
        tech,
        "BaseMoonpool" | "BaseMoonpoolRotated" | "BaseRechargePlatform"
    )
}
pub fn is_thermal(tech: &str) -> bool {
    tech == "ThermalPlant"
}
fn depth_scaled(value: f32, depth: f32, rules: &Value) -> Option<f32> {
    if depth <= 0.0 {
        return Some(0.0);
    }
    if value >= 0.0 {
        return Some(value);
    }
    let start = number(&rules["integrity"], "depth_start_m")?;
    let scale = number(&rules["integrity"], "depth_scale_m")?;
    (scale > 0.0).then_some(value * (1.0 + (depth - start) / scale).max(1.0))
}
pub(crate) fn curve(keys: &Value, t: f32) -> Option<f32> {
    let keys = keys.as_array()?;
    let first = keys.first()?;
    let last = keys.last()?;
    if keys
        .iter()
        .any(|k| number(k, "weightedMode").unwrap_or(0.0) != 0.0)
    {
        return None;
    }
    if t <= number(first, "time")? {
        return number(first, "value");
    }
    if t >= number(last, "time")? {
        return number(last, "value");
    }
    for pair in keys.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        let ta = number(a, "time")?;
        let tb = number(b, "time")?;
        if ta <= t && t <= tb && tb > ta {
            let duration = tb - ta;
            let u = (t - ta) / duration;
            return Some(
                (2.0 * u.powi(3) - 3.0 * u.powi(2) + 1.0) * number(a, "value")?
                    + (u.powi(3) - 2.0 * u.powi(2) + u) * duration * number(a, "outSlope")?
                    + (-2.0 * u.powi(3) + 3.0 * u.powi(2)) * number(b, "value")?
                    + (u.powi(3) - u.powi(2)) * duration * number(b, "inSlope")?,
            );
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeneratorEstimate {
    pub rate_per_second: f32,
    pub factor: f32,
    pub capacity: Option<f32>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolarEstimate {
    pub estimate: GeneratorEstimate,
    pub depth_factor: f32,
    pub daylight_factor: f32,
    pub max_depth: f32,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ThermalEstimate {
    pub estimate: GeneratorEstimate,
    pub min_temperature: f32,
    pub max_temperature: f32,
}
fn solar_rate(
    rate: f32,
    max_depth: f32,
    keys: &Value,
    depth: f32,
    daylight: f32,
) -> Option<(f32, f32, f32)> {
    if !rate.is_finite() || !max_depth.is_finite() || max_depth <= 0.0 || !depth.is_finite() {
        return None;
    }
    let depth_factor = curve(keys, ((max_depth - depth) / max_depth).clamp(0.0, 1.0))?;
    let daylight_factor = daylight.clamp(0.0, 1.0);
    Some((
        rate * depth_factor * daylight_factor,
        depth_factor,
        daylight_factor,
    ))
}
fn thermal_rate(rate: f32, min: f32, max: f32, temperature: f32) -> Option<(f32, f32)> {
    if !rate.is_finite() || !min.is_finite() || !max.is_finite() || max <= min {
        return None;
    }
    let factor = ((temperature - min) / (max - min)).clamp(0.0, 1.0);
    Some((rate * factor, factor))
}
/// Solar estimate from imported Base Planning rules. Depth is metres
/// below sea level, so negative values are above water and clamp to the
/// surface end of the imported depth curve. Daylight is the effective
/// local-light and biome factor, from 0 to 1.
pub fn solar_estimate(rules: &Value, depth: f32, daylight: f32) -> Option<SolarEstimate> {
    let solar = &rules["energy"]["solar"];
    let rate = number(solar, "rate")?;
    let max_depth = number(solar, "max_depth")?;
    let (rate_per_second, depth_factor, daylight_factor) =
        solar_rate(rate, max_depth, &solar["curve"], depth, daylight)?;
    Some(SolarEstimate {
        estimate: GeneratorEstimate {
            rate_per_second,
            factor: depth_factor * daylight_factor,
            capacity: number(solar, "capacity"),
        },
        depth_factor,
        daylight_factor,
        max_depth,
    })
}
/// Thermal estimate from imported Base Planning rules, using the chosen
/// operating temperature at the plant.
pub fn thermal_estimate(rules: &Value, temperature: f32) -> Option<ThermalEstimate> {
    let thermal = &rules["energy"]["thermal"];
    let rate = number(thermal, "rate")?;
    let min_temperature = number(thermal, "min_temperature")?;
    let max_temperature = number(thermal, "max_temperature")?;
    let (rate_per_second, factor) =
        thermal_rate(rate, min_temperature, max_temperature, temperature)?;
    Some(ThermalEstimate {
        estimate: GeneratorEstimate {
            rate_per_second,
            factor,
            capacity: number(thermal, "capacity"),
        },
        min_temperature,
        max_temperature,
    })
}
fn kind(piece: &Piece) -> &str {
    if let Some(kind) = piece.power.get("kind").and_then(Value::as_str) {
        return kind;
    }
    match piece.key() {
        "SolarPanel" => "solar",
        "ThermalPlant" => "thermal",
        "BaseBioReactor" => "bioreactor",
        "BaseNuclearReactor" => "nuclear",
        "BaseFiltrationMachine" | "FiltrationMachine" => "filtration",
        "BatteryCharger" => "battery_charger",
        "PowerCellCharger" => "power_cell_charger",
        "BaseMoonpool" | "BaseMoonpoolRotated" => "moonpool",
        "BaseMapRoom" => "scanner",
        "BaseRechargePlatform" => "recharge_platform",
        "Spotlight" => "spotlight",
        "Techlight" => "floodlight",
        "Fabricator" | "Workbench" => "crafting",
        _ => "",
    }
}
#[allow(clippy::too_many_arguments)] // internal aggregation helper; grouping would obscure call sites
fn power_piece(
    summary: &mut Summary,
    id: u64,
    rules: &Value,
    piece: &Piece,
    depth: f32,
    daylight: f32,
    temperature: f32,
    unpowered: bool,
    charging_capacity: Option<f32>,
    fuel: &str,
    fuel_items: u32,
) {
    if unpowered && piece.power["room_power_controlled"].as_bool() == Some(true) {
        return;
    }
    let kind = kind(piece);
    if kind.is_empty() {
        // Imported power evidence with no recognised kind is an
        // unknown consumer/generator, never a silent zero. Pieces
        // with no power record at all genuinely draw nothing.
        let has_power_evidence = piece
            .power
            .as_object()
            .is_some_and(|power| !power.is_empty())
            || (!piece.power.is_null() && !piece.power.is_object());
        if has_power_evidence {
            summary
                .unknown
                .push(format!("{} power rules are incomplete", piece.name));
        }
        return;
    }
    let global = if matches!(kind, "battery_charger" | "power_cell_charger") {
        &rules["energy"]["chargers"][piece.key()]
    } else {
        &rules["energy"][kind]
    };
    let read = |field: &str| {
        if field == "standard_vehicle_capacity"
            && let Some(capacity) = charging_capacity.filter(|n| n.is_finite() && *n > 0.0)
        {
            return Some(capacity);
        }
        number(&piece.power, field).or_else(|| number(global, field))
    };
    let generator_capacity = if matches!(kind, "solar" | "thermal" | "bioreactor" | "nuclear") {
        if let Some(value) = read("capacity") {
            summary.capacity += value;
            Some(value)
        } else {
            summary
                .unknown
                .push(format!("{} storage capacity was not imported", piece.name));
            None
        }
    } else {
        None
    };
    let amount = match kind {
        "solar" => {
            summary
                .assumptions
                .push("Solar \u{2013} Chosen Depth and Sunlight".into());
            read("rate")
                .zip(read("max_depth"))
                .and_then(|(rate, max_depth)| {
                    let keys = piece.power.get("curve").unwrap_or(&global["curve"]);
                    solar_rate(rate, max_depth, keys, depth, daylight).map(|(amount, _, _)| amount)
                })
        }
        "thermal" => {
            // No canonical default temperature exists: output is
            // linear in placement heat, so the chosen temperature
            // stays in the assumptions shown under Calculation Basis.
            summary.assumptions.push(format!(
                "Thermal \u{2013} {} \u{b0}C",
                temperature.round() as i32
            ));
            read("rate")
                .zip(read("min_temperature"))
                .zip(read("max_temperature"))
                .and_then(|((rate, min), max)| {
                    thermal_rate(rate, min, max, temperature).map(|(amount, _)| amount)
                })
        }
        "bioreactor" | "nuclear" => {
            if fuel.is_empty() || fuel_items == 0 {
                summary.assumptions.push("Reactors \u{2013} Fuelled".into());
            }
            read("rate")
        }
        "filtration" => {
            summary
                .assumptions
                .push("Water Filtration \u{2013} Running".into());
            read("rate")
        }
        "spotlight" | "floodlight" => {
            summary.assumptions.push("Lights \u{2013} On".into());
            read("rate")
        }
        "scanner" => {
            // Active scanning rate, not the idle map drain.
            summary
                .assumptions
                .push("Scanner Room \u{2013} Active Rate".into());
            read("active_rate")
        }
        "crafting" => {
            if let Some(cost) = read("energy_per_action") {
                summary
                    .assumptions
                    .push(format!("{} \u{2013} {cost} Energy per Craft", piece.name));
            } else {
                summary
                    .unknown
                    .push(format!("{} per-craft energy rule is missing", piece.name));
            }
            return;
        }
        "battery_charger" | "power_cell_charger" => {
            summary
                .assumptions
                .push("Chargers \u{2013} Full Standard Set".into());
            read("rate_fraction")
                .zip(read("slots"))
                .zip(read("standard_cell_capacity"))
                .map(|((rate, slots), capacity)| rate * slots * capacity)
        }
        "recharge_platform" => {
            summary
                .assumptions
                .push("Recharge Platform \u{2013} Vehicle Battery Capacity".into());
            read("rate_fraction")
                .zip(read("standard_vehicle_capacity"))
                .map(|(rate, capacity)| rate * capacity)
        }
        "moonpool" => {
            summary.assumptions.push(if charging_capacity.is_some() {
                "Moonpool \u{2013} Chosen Vehicle Battery".into()
            } else {
                "Moonpool \u{2013} Standard Vehicle Battery".into()
            });
            read("rate_fraction")
                .zip(read("standard_vehicle_capacity"))
                .map(|(rate, capacity)| rate * capacity)
        }
        _ => None,
    };
    if let Some(amount) = amount {
        if matches!(kind, "solar" | "thermal" | "bioreactor" | "nuclear") {
            summary.production += amount;
            summary.generators.push(Generator {
                id,
                production: amount,
                capacity: generator_capacity,
                kind: kind.to_owned(),
                fuel: fuel.to_owned(),
                fuel_items,
            });
        } else {
            summary.consumption += amount;
        }
    } else {
        summary
            .unknown
            .push(format!("{} power rules are incomplete", piece.name));
    }
}

/// Disconnected bases have separate initial hull reserves. Their energy totals
/// are still shown as an inventory-wide planning estimate, not a simulated relay
/// network or a prediction of fuel endurance/day-night duty cycles.
#[cfg(test)]
pub fn totals(
    rules: &Value,
    pieces: &(impl base_planner_rules::PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    depth: f32,
    daylight: f32,
) -> Summary {
    totals_with_free(rules, pieces, placed, attachments, &[], depth, daylight)
}

pub fn totals_with_free(
    rules: &Value,
    pieces: &(impl base_planner_rules::PieceLookup + ?Sized),
    placed: &[Placement],
    attachments: &[Attachment],
    free_placements: &[FreePlacement],
    depth: f32,
    daylight: f32,
) -> Summary {
    let mut summary = Summary {
        integrity_known: true,
        ..Default::default()
    };
    let mut parent: BTreeMap<u64, u64> = placed
        .iter()
        .filter(|p| base_planner_rules::find_piece(pieces, &p.tech).is_some_and(Piece::is_cell))
        .map(|p| (p.id, p.id))
        .collect();
    fn root(parent: &BTreeMap<u64, u64>, mut id: u64) -> u64 {
        while let Some(next) = parent.get(&id) {
            if *next == id {
                break;
            }
            id = *next;
        }
        id
    }
    for (a, b) in base_planner_rules::connected_pairs(pieces, placed) {
        if parent.contains_key(&a) && parent.contains_key(&b) {
            let ar = root(&parent, a);
            let br = root(&parent, b);
            parent.insert(br, ar);
        }
    }
    let mut network: BTreeMap<u64, usize> = BTreeMap::new();
    for &id in parent.keys() {
        let root = root(&parent, id);
        let index = *network.entry(root).or_insert_with(|| {
            let initial = number(&rules["integrity"], "initial_strength").unwrap_or_else(|| {
                summary.integrity_known = false;
                0.0
            });
            summary.networks.push(Network {
                integrity: initial,
                ..Default::default()
            });
            summary.networks.len() - 1
        });
        summary.networks[index].members.push(id);
    }
    for placement in placed {
        let Some(piece) = base_planner_rules::find_piece(pieces, &placement.tech) else {
            summary
                .unknown
                .push(format!("Missing catalogue entry {}", placement.tech));
            continue;
        };
        let effective_depth = (depth - placement.position[1]).max(0.0);
        if piece.is_cell() {
            let value =
                integrity_value(rules, piece).and_then(|v| depth_scaled(v, effective_depth, rules));
            if let Some(value) = value {
                if let Some(index) = network.get(&root(&parent, placement.id)) {
                    summary.networks[*index].integrity += value;
                }
            } else {
                summary.integrity_known = false;
                summary
                    .unknown
                    .push(format!("{} hull rule is missing", piece.name));
            }
        }
        power_piece(
            &mut summary,
            placement.id,
            rules,
            piece,
            effective_depth,
            daylight,
            placement.temperature,
            placement.unpowered,
            placement.charging_capacity,
            "",
            0,
        );
    }
    // A linked bulkhead is one constructed face. The opposite connection
    // must not add another allowance just because both parents expose a slot.
    let mut counted_bulkheads = BTreeSet::new();
    let mut counted_partition_faces = BTreeSet::new();
    for attachment in attachments {
        let Some(piece) = base_planner_rules::find_piece(pieces, &attachment.tech) else {
            summary
                .unknown
                .push(format!("Missing catalogue entry {}", attachment.tech));
            continue;
        };
        let Some(placement) = placed.iter().find(|p| p.id == attachment.parent_id) else {
            // Orphan attachment: surface it instead of silently
            // dropping its hull and power contribution.
            summary
                .unknown
                .push(format!("{} has no parent room in this plan", piece.name));
            continue;
        };
        let special_face = matches!(
            piece.key(),
            "BaseBulkhead" | "BasePartition" | "BasePartitionDoor"
        );
        if special_face && attachment.wall_slot.is_none() {
            summary.unknown.push(format!(
                "{} has no chosen placement slot; place it again",
                piece.name
            ));
            continue;
        }
        if (piece.key() == "BaseBulkhead" || piece.occupancy == "bulkhead")
            && let Some((point, _)) = base_planner_rules::attachment_transform(
                pieces,
                placement,
                piece,
                attachment.wall_slot,
            )
        {
            let position = point.map(|v| (v * 100.).round() as i32);
            if !counted_bulkheads.insert((root(&parent, placement.id), position)) {
                continue;
            }
        }
        if matches!(piece.key(), "BasePartition" | "BasePartitionDoor")
            && !counted_partition_faces.insert((placement.id, attachment.wall_slot, piece.key()))
        {
            continue;
        }
        let effective_depth = (depth - placement.position[1]).max(0.0);
        match integrity_value(rules, piece).and_then(|v| depth_scaled(v, effective_depth, rules)) {
            Some(value) => {
                if let Some(index) = network.get(&root(&parent, placement.id)) {
                    summary.networks[*index].integrity += value;
                }
            }
            None => {
                summary.integrity_known = false;
                summary
                    .unknown
                    .push(format!("{} hull rule is missing", piece.name));
            }
        }
        power_piece(
            &mut summary,
            attachment.id,
            rules,
            piece,
            effective_depth,
            daylight,
            attachment.temperature,
            placement.unpowered,
            None,
            &attachment.fuel,
            attachment.fuel_items,
        );
    }
    let mut owner_by_base: BTreeMap<u64, &Placement> = BTreeMap::new();
    for placement in placed {
        owner_by_base.entry(placement.id).or_insert(placement);
        if placement.base_id != 0 {
            owner_by_base.entry(placement.base_id).or_insert(placement);
        }
    }
    for free in free_placements {
        let Some(piece) = base_planner_rules::find_piece(pieces, &free.tech) else {
            summary
                .unknown
                .push(format!("Missing catalogue entry {}", free.tech));
            continue;
        };
        let owner = (free.base_id != 0)
            .then(|| owner_by_base.get(&free.base_id).copied())
            .flatten();
        let effective_depth = (depth - free.position[1]).max(0.0);
        // Only an explicit imported per-piece integrity value proves
        // a free placement changes hull strength. Cell/face table
        // values describe fitted structural faces, not furniture.
        if piece.integrity != 0.0 {
            match owner
                .and_then(|placement| network.get(&root(&parent, placement.id)))
                .copied()
                .zip(depth_scaled(piece.integrity, effective_depth, rules))
            {
                Some((index, value)) => summary.networks[index].integrity += value,
                None => {
                    summary.integrity_known = false;
                    summary
                        .unknown
                        .push(format!("{} has no base network in this plan", piece.name));
                }
            }
        }
        power_piece(
            &mut summary,
            free.id,
            rules,
            piece,
            effective_depth,
            daylight,
            free.temperature,
            owner.is_some_and(|placement| placement.unpowered),
            None,
            "",
            0,
        );
    }
    // Plan IDs increase in placement order. That is the only order
    // Atlas can recover for a planned network, so generator drain
    // follows it rather than the placement/attachment storage split.
    summary.generators.sort_by_key(|generator| generator.id);
    summary.integrity = summary.networks.iter().map(|n| n.integrity).sum();
    let dedup = |values: &mut Vec<String>| {
        let unique: BTreeSet<_> = values.drain(..).collect();
        values.extend(unique);
    };
    dedup(&mut summary.unknown);
    dedup(&mut summary.assumptions);
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base_planner_rules::Connector;
    use serde_json::json;

    // Deliberately synthetic numbers: these exercise arithmetic independently of
    // the user's private game import and are not an embedded game-data fixture.
    fn rules() -> Value {
        json!({
            "integrity":{"initial_strength":6.0,"depth_start_m":10.0,"depth_scale_m":20.0,"cell":{"Room":-2.0},"face":{"Reinforcement":3.0}},
            "energy":{
                "solar":{"rate":2.0,"capacity":4.0,"max_depth":100.0,"curve":[
                    {"time":0.0,"value":0.0,"inSlope":1.0,"outSlope":1.0,"weightedMode":0},
                    {"time":1.0,"value":1.0,"inSlope":1.0,"outSlope":1.0,"weightedMode":0}]},
                "thermal":{"rate":2.0,"capacity":4.0,"min_temperature":0.0,"max_temperature":10.0},
                "chargers":{"BatteryCharger":{"rate_fraction":0.1,"slots":2,"standard_cell_capacity":20.0}},
                "moonpool":{"rate_fraction":0.1,"standard_vehicle_capacity":20.0}
            }
        })
    }
    fn piece(tech: &str) -> Piece {
        Piece {
            id: tech.into(),
            tech: tech.into(),
            name: tech.into(),
            ..Default::default()
        }
    }
    fn room() -> Piece {
        Piece {
            cell_type: "Room".into(),
            kind: "base_cell".into(),
            grid_cells: vec![[0, 0, 0]],
            ..piece("Room")
        }
    }
    fn placed(id: u64, tech: &str) -> Placement {
        Placement {
            id,
            tech: tech.into(),
            ..Default::default()
        }
    }
    fn close(a: f32, b: f32) {
        assert!((a - b).abs() < 0.0001, "{a} != {b}");
    }

    #[test]
    fn below_zero_room_power_gates_only_imported_room_consumers() {
        let mut charger = piece("BatteryCharger");
        charger.power = json!({"kind":"battery_charger", "room_power_controlled":true});
        let mut cell = placed(1, "Room");
        cell.unpowered = true;
        let solar = placed(3, "SolarPanel");
        let fitted = Attachment {
            id: 2,
            parent_id: 1,
            tech: "BatteryCharger".into(),
            ..Default::default()
        };
        let catalog = [room(), charger, piece("SolarPanel")];
        let off = totals(
            &rules(),
            &catalog,
            &[cell.clone(), solar.clone()],
            std::slice::from_ref(&fitted),
            1.0,
            1.0,
        );
        close(off.consumption, 0.0);
        assert!(off.production > 0.0);
        cell.unpowered = false;
        let on = totals(&rules(), &catalog, &[cell, solar], &[fitted], 1.0, 1.0);
        close(on.consumption, 4.0);
        close(on.integrity, off.integrity);
    }
    #[test]
    fn vehicle_charging_uses_chosen_capacity_and_keeps_missing_capacity_unknown() {
        let r = json!({"energy":{"recharge_platform":{"rate_fraction":0.02}}});
        let mut device = placed(1, "BaseRechargePlatform");
        let catalog = [piece("BaseRechargePlatform")];
        let unknown = totals(&r, &catalog, &[device.clone()], &[], 0.0, 1.0);
        assert!(!unknown.unknown.is_empty());
        device.charging_capacity = Some(500.0);
        let known = totals(&r, &catalog, &[device], &[], 0.0, 1.0);
        close(known.consumption, 10.0);
        assert!(known.unknown.is_empty());
    }
    #[test]
    fn depth_only_multiplies_negative_hull_and_glass_only_changes_cell() {
        let r = rules();
        let mut cell = room();
        let reinforcement = Piece {
            extra: BTreeMap::from([("face_type".into(), json!("Reinforcement"))]),
            ..piece("Brace")
        };
        let p = vec![placed(1, "Room")];
        let attachment = Attachment {
            id: 2,
            parent_id: 1,
            tech: "Brace".into(),
            ..Default::default()
        };
        let shallow = totals(
            &r,
            &[cell.clone(), reinforcement.clone()],
            &p,
            std::slice::from_ref(&attachment),
            5.0,
            1.0,
        );
        let deep = totals(
            &r,
            &[cell.clone(), reinforcement.clone()],
            &p,
            std::slice::from_ref(&attachment),
            50.0,
            1.0,
        );
        close(shallow.integrity, 7.0);
        close(deep.integrity, 3.0);
        cell.extra.insert("glass".into(), json!(true));
        let glass = totals(&r, &[cell, reinforcement], &p, &[attachment], 50.0, 1.0);
        close(glass.integrity, -3.0);
    }
    #[test]
    fn above_water_cells_and_fitted_faces_do_not_change_reserve() {
        let p = Placement {
            position: [0.0, 5.0, 0.0],
            ..placed(1, "Room")
        };
        let result = totals(&rules(), &[room()], &[p], &[], 2.0, 1.0);
        close(result.integrity, 6.0);
        assert!(result.integrity_known);
    }
    #[test]
    fn solar_uses_imported_curve_depth_and_effective_daylight() {
        let p = [placed(1, "SolarPanel")];
        let pieces = [piece("SolarPanel")];
        let r = rules();
        let shallow = totals(&r, &pieces, &p, &[], 0.0, 1.0);
        let middle = totals(&r, &pieces, &p, &[], 50.0, 1.0);
        let dark = totals(&r, &pieces, &p, &[], 0.0, 0.0);
        let limit = totals(&r, &pieces, &p, &[], 100.0, 1.0);
        close(shallow.production, 2.0);
        close(middle.production, 1.0);
        close(dark.production, 0.0);
        close(limit.production, 0.0);
        close(shallow.capacity, 4.0);
        assert!(shallow.unknown.is_empty());
        let elevated = Placement {
            position: [0.0, 25.0, 0.0],
            ..placed(1, "SolarPanel")
        };
        close(
            totals(&r, &pieces, &[elevated], &[], 50.0, 1.0).production,
            1.5,
        );
    }
    #[test]
    fn thermal_temperatures_are_per_instance_and_clamped_to_generation_range() {
        let a = Placement {
            temperature: -5.0,
            ..placed(1, "ThermalPlant")
        };
        let b = Placement {
            temperature: 50.0,
            ..placed(2, "ThermalPlant")
        };
        let c = Placement {
            temperature: 5.0,
            ..placed(3, "ThermalPlant")
        };
        let result = totals(
            &rules(),
            &[piece("ThermalPlant")],
            &[a, b, c],
            &[],
            50.0,
            1.0,
        );
        close(result.production, 3.0);
        close(result.capacity, 12.0);
        assert_eq!(
            result.generators.iter().map(|g| g.id).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert!(result.generators.iter().all(|g| g.capacity == Some(4.0)));
        assert!(
            result
                .assumptions
                .iter()
                .any(|a| a.starts_with("Thermal \u{2013}")),
            "{:?}",
            result.assumptions
        );
    }
    #[test]
    fn generator_estimates_clamp_at_imported_boundaries() {
        let r = rules();
        close(
            solar_estimate(&r, -10.0, 1.0)
                .unwrap()
                .estimate
                .rate_per_second,
            2.0,
        );
        close(
            solar_estimate(&r, 0.0, 1.0)
                .unwrap()
                .estimate
                .rate_per_second,
            2.0,
        );
        close(
            solar_estimate(&r, 50.0, 0.5)
                .unwrap()
                .estimate
                .rate_per_second,
            0.5,
        );
        close(
            solar_estimate(&r, 100.0, 1.0)
                .unwrap()
                .estimate
                .rate_per_second,
            0.0,
        );
        close(
            solar_estimate(&r, 150.0, 1.0)
                .unwrap()
                .estimate
                .rate_per_second,
            0.0,
        );
        assert!(solar_estimate(&json!({}), 0.0, 1.0).is_none());
        close(
            thermal_estimate(&r, -5.0).unwrap().estimate.rate_per_second,
            0.0,
        );
        close(thermal_estimate(&r, 0.0).unwrap().estimate.factor, 0.0);
        close(
            thermal_estimate(&r, 5.0).unwrap().estimate.rate_per_second,
            1.0,
        );
        close(thermal_estimate(&r, 10.0).unwrap().estimate.factor, 1.0);
        close(
            thermal_estimate(&r, 50.0).unwrap().estimate.rate_per_second,
            2.0,
        );
        assert!(thermal_estimate(&json!({}), 50.0).is_none());
    }
    #[test]
    fn chargers_always_draw_and_use_slot_capacities() {
        let mut device = placed(1, "BatteryCharger");
        let catalog = [piece("BatteryCharger")];
        close(
            totals(&rules(), &catalog, &[device.clone()], &[], 5.0, 1.0).consumption,
            4.0,
        );
        device.charging = true;
        let active = totals(&rules(), &catalog, &[device], &[], 5.0, 1.0);
        close(active.consumption, 4.0);
        assert!(!active.assumptions.is_empty());
    }
    #[test]
    fn fitted_chargers_always_consume_power_regardless_of_legacy_toggle() {
        let parent = placed(1, "Room");
        let catalog = [room(), piece("BatteryCharger")];
        let mut a = Attachment {
            id: 2,
            parent_id: 1,
            tech: "BatteryCharger".into(),
            ..Default::default()
        };
        close(
            totals(
                &rules(),
                &catalog,
                std::slice::from_ref(&parent),
                &[a.clone()],
                5.0,
                1.0,
            )
            .consumption,
            4.0,
        );
        a.charging = true;
        close(
            totals(&rules(), &catalog, &[parent], &[a], 5.0, 1.0).consumption,
            4.0,
        );
    }
    #[test]
    fn disconnected_bases_have_independent_hull_reserves() {
        let mut cell = room();
        cell.connectors = vec![
            Connector {
                position: [2.5, 0.0, 0.0],
                normal: [1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            },
            Connector {
                position: [-2.5, 0.0, 0.0],
                normal: [-1, 0, 0],
                kind: "connection".into(),
                ..Default::default()
            },
        ];
        let first = placed(1, "Room");
        let mut second = Placement {
            position: [50.0, 0.0, 0.0],
            ..placed(2, "Room")
        };
        let distant = totals(
            &rules(),
            &[cell.clone()],
            &[first.clone(), second.clone()],
            &[],
            5.0,
            1.0,
        );
        assert_eq!(distant.networks.len(), 2);
        close(distant.integrity, 8.0);
        second.position[0] = 5.0;
        let connected = totals(&rules(), &[cell], &[first, second], &[], 5.0, 1.0);
        assert_eq!(connected.networks.len(), 1);
        close(connected.integrity, 2.0);
    }
    #[test]
    fn missing_power_imports_are_reported_instead_of_fabricated() {
        let result = totals(
            &json!({}),
            &[piece("SolarPanel")],
            &[placed(1, "SolarPanel")],
            &[],
            5.0,
            1.0,
        );
        close(result.production, 0.0);
        close(result.capacity, 0.0);
        assert_eq!(result.unknown.len(), 2);
    }
    #[test]
    fn lights_and_scanner_activity_are_continuous_but_crafting_is_per_action() {
        let mut r = rules();
        r["energy"]["spotlight"] = json!({"rate":3.0});
        r["energy"]["floodlight"] = json!({"rate":4.0});
        r["energy"]["scanner"] = json!({"rate":2.0,"active_rate":5.0});
        r["energy"]["crafting"] = json!({"energy_per_action":7.0});
        let pieces = [
            piece("Spotlight"),
            piece("Techlight"),
            piece("BaseMapRoom"),
            piece("Fabricator"),
        ];
        let mut placed = vec![
            super::tests::placed(1, "Spotlight"),
            super::tests::placed(2, "Techlight"),
            super::tests::placed(3, "BaseMapRoom"),
            super::tests::placed(4, "Fabricator"),
        ];
        let idle = totals(&r, &pieces, &placed, &[], 5.0, 1.0);
        close(idle.consumption, 12.0);
        assert!(
            idle.assumptions
                .iter()
                .any(|a| a.contains("7 Energy per Craft"))
        );
        assert!(
            idle.assumptions
                .iter()
                .any(|a| a.starts_with("Scanner Room \u{2013} Active")),
            "{:?}",
            idle.assumptions
        );
        placed[2].charging = true;
        close(
            totals(&r, &pieces, &placed, &[], 5.0, 1.0).consumption,
            12.0,
        );
    }

    #[test]
    fn free_placements_contribute_power_and_explicit_integrity_only() {
        let mut solar = piece("SolarPanel");
        solar.integrity = 2.0;
        let catalog = [room(), solar, piece("BatteryCharger"), piece("Chair")];
        let mut room = placed(1, "Room");
        room.base_id = 10;
        let free = vec![
            FreePlacement {
                id: 2,
                base_id: 10,
                tech: "SolarPanel".into(),
                position: [0.0, 25.0, 0.0],
                ..Default::default()
            },
            FreePlacement {
                id: 3,
                base_id: 10,
                tech: "BatteryCharger".into(),
                charging: true,
                ..Default::default()
            },
            FreePlacement {
                id: 4,
                base_id: 10,
                tech: "Chair".into(),
                ..Default::default()
            },
        ];
        let result = totals_with_free(&rules(), &catalog, &[room], &[], &free, 50.0, 1.0);
        close(result.production, 1.5);
        close(result.consumption, 4.0);
        // Initial 6 + room -6 at depth + explicit free integrity 2.
        close(result.integrity, 2.0);
        assert!(result.unknown.is_empty(), "{:?}", result.unknown);
    }

    #[test]
    fn unknown_power_consumers_and_orphan_attachments_are_surfaced() {
        let mut mystery = piece("MysteryDevice");
        mystery.power = json!({"rate": 3.0});
        let mut unrecognised = piece("FutureDevice");
        unrecognised.power = json!({"kind": "future_kind", "rate": 3.0});
        let plain = piece("Chair");
        let orphan = Attachment {
            id: 9,
            parent_id: 999,
            tech: "Chair".into(),
            ..Default::default()
        };
        let result = totals(
            &rules(),
            &[mystery, unrecognised, plain],
            &[
                placed(1, "MysteryDevice"),
                placed(2, "FutureDevice"),
                placed(3, "Chair"),
            ],
            &[orphan],
            5.0,
            1.0,
        );
        close(result.consumption, 0.0);
        assert!(
            result.unknown.iter().any(|u| u.contains("MysteryDevice")),
            "{:?}",
            result.unknown
        );
        assert!(
            result.unknown.iter().any(|u| u.contains("FutureDevice")),
            "{:?}",
            result.unknown
        );
        assert!(
            result
                .unknown
                .iter()
                .any(|u| u.contains("Chair has no parent")),
            "{:?}",
            result.unknown
        );
        // A piece with no power record draws nothing and stays silent.
        let quiet = totals(
            &rules(),
            &[piece("Chair")],
            &[placed(1, "Chair")],
            &[],
            5.0,
            1.0,
        );
        assert!(quiet.unknown.is_empty(), "{:?}", quiet.unknown);
    }
}
