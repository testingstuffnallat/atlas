//! Portable, user-authored planning data and calculations. Never store imported
//! descriptions, artwork, models, save bytes or inventory contents in a share file.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_SHARE_BYTES: usize = 16 * 1024 * 1024;
/// Component cap for a shared base, matching the planner's limit:
/// preview floorplan/hash work must never run on an unbounded plan.
pub const MAX_SHARED_COMPONENTS: usize = 50_000;

/// Validate a shared base design's structure and component counts
/// before any preview, floorplan or hashing work touches it. This
/// is the cheap structural gate; full semantic validation (IDs,
/// parents, tech) still runs when the plan is loaded.
pub fn validate_base_value(base: &serde_json::Value) -> Result<(), String> {
    let Some(object) = base.as_object() else {
        return Err("This file contains no readable base design.".into());
    };
    let mut total = 0usize;
    for key in [
        "placements",
        "attachments",
        "free_placements",
        "disabled_partitions",
    ] {
        match object.get(key) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::Array(items)) => {
                if items.iter().any(|item| !item.is_object()) {
                    return Err("This base design contains invalid component records.".into());
                }
                total = total.saturating_add(items.len());
            }
            Some(_) => {
                return Err("This base design contains invalid component records.".into());
            }
        }
    }
    if total > MAX_SHARED_COMPONENTS {
        return Err("This base design contains too many components.".into());
    }
    if let Some(names) = object.get("base_names")
        && !names.is_null()
        && names
            .as_object()
            .is_none_or(|names| names.len() > MAX_SHARED_COMPONENTS)
    {
        return Err("This base design contains invalid base names.".into());
    }
    if let Some(gathered) = object.get("gathered")
        && !gathered.is_null()
        && gathered.as_array().is_none_or(|items| items.len() > 10_000)
    {
        return Err("This base design contains invalid gathered items.".into());
    }
    Ok(())
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Site {
    pub name: String,
    pub position: [f32; 3],
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Marker {
    pub name: String,
    pub position: [f32; 2],
    pub height: Option<f32>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Farm {
    pub crops: BTreeMap<String, u32>,
    pub packed: BTreeMap<String, u32>,
    pub outputs: BTreeMap<String, String>,
    pub harvests: BTreeMap<String, u32>,
    pub people: u32,
    pub hours: f64,
}
fn legacy_game() -> String {
    "subnautica".into()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedPlan {
    pub format: String,
    #[serde(default = "legacy_game")]
    pub game_id: String,
    pub version: u32,
    pub name: String,
    pub base: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub crafting: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<Site>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub farm: Option<Farm>,
}
impl SharedPlan {
    pub fn empty(name: String) -> Self {
        Self {
            format: "atlas-plan".into(),
            game_id: crate::game_profile::active().id().into(),
            version: 1,
            name,
            base: None,
            crafting: BTreeMap::new(),
            markers: vec![],
            sites: vec![],
            farm: None,
        }
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_SHARE_BYTES {
            return Err("Plan exceeds the 16 MB limit.".into());
        }
        let value: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("Cannot read this Atlas plan: {e}"))?;
        value.validate()?;
        Ok(value)
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.format != "atlas-plan" || self.version != 1 {
            return Err("Unsupported Atlas plan version.".into());
        }
        atlas_core::Game::from_id(&self.game_id)
            .map_err(|_| "Unknown game in Atlas plan.".to_string())?;
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err("Give the plan a name of at most 256 characters.".into());
        }
        if self.markers.len() > 5000 || self.sites.len() > 4 || self.crafting.len() > 10000 {
            return Err("Plan contains too many entries.".into());
        }
        for (tech, count) in &self.crafting {
            if tech.is_empty() || tech.len() > 128 || *count > 1_000_000 {
                return Err("Invalid crafting quantity or item.".into());
            }
        }
        for s in &self.sites {
            point(&s.position)?;
            if s.name.len() > 256 {
                return Err("Site name too long.".into());
            }
        }
        for m in &self.markers {
            point(&m.position)?;
            if m.height
                .is_some_and(|v| !v.is_finite() || v.abs() > 100000.)
                || m.name.len() > 256
            {
                return Err("Invalid marker.".into());
            }
        }
        if let Some(base) = &self.base {
            validate_base_value(base)?;
        }
        if let Some(f) = &self.farm
            && (f.crops.len() > 1000
                || f.packed.len() > 1000
                || f.outputs.len() > 1000
                || f.harvests.len() > 1000
                || !f.hours.is_finite()
                || f.hours <= 0.
                || f.hours > 10000.
                || f.people == 0
                || f.people > 1000
                || f.outputs
                    .iter()
                    .any(|(a, b)| a.len() > 128 || b.len() > 128)
                || f.crops
                    .iter()
                    .chain(f.packed.iter())
                    .chain(f.harvests.iter())
                    .any(|(k, v)| k.len() > 128 || *v > 100000))
        {
            return Err("Invalid farming plan.".into());
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let b = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        if b.len() > MAX_SHARE_BYTES {
            Err("Plan exceeds the 16 MB limit.".into())
        } else {
            Ok(b)
        }
    }
}
fn point<const N: usize>(p: &[f32; N]) -> Result<(), String> {
    if p.iter().all(|v| v.is_finite() && v.abs() <= 100000.) {
        Ok(())
    } else {
        Err("Invalid map coordinates.".into())
    }
}
/// Independent food/water decay follows Eatable; missing rates remain unknown.
pub fn nutrition(
    fresh: Option<f64>,
    rate: Option<f64>,
    decomposes: Option<bool>,
    seconds: f64,
    floor: Option<f64>,
) -> Option<f64> {
    let fresh = fresh?;
    // Unknown decomposes (Eatable default is false) shows the
    // fresh value; callers flag spoilage as unknown rather than
    // dropping the axis or assuming decay.
    if decomposes != Some(true) {
        return Some(fresh);
    }
    Some((fresh - rate? * seconds.max(0.)).max(floor?))
}
/// Total nutrition when each packed item is consumed at evenly spaced meal
/// times. The closed-form clipped arithmetic series avoids per-item work even
/// for large shared plans. Food and water are evaluated independently.
pub fn meal_nutrition(
    fresh: Option<f64>,
    rate: Option<f64>,
    decomposes: Option<bool>,
    age: f64,
    duration: f64,
    count: u32,
    floor: Option<f64>,
) -> Option<f64> {
    let fresh = fresh?;
    if count == 0 {
        return Some(0.);
    }
    if decomposes != Some(true) {
        return Some(fresh * count as f64);
    }
    let rate = rate?;
    let floor = floor?;
    if !rate.is_finite() || rate < 0. || !age.is_finite() || !duration.is_finite() {
        return None;
    }
    let count = count as f64;
    let step = duration.max(0.) / count;
    let first = fresh - rate * (age.max(0.) + step * 0.5);
    let decrement = rate * step;
    if decrement == 0. {
        return Some(first.max(floor) * count);
    }
    let above = (((first - floor) / decrement).ceil()).clamp(0., count);
    Some(above * first - decrement * above * (above - 1.) * 0.5 + (count - above) * floor)
}

/// Uses in one packed item from its imported Eatable charges.
/// Only a whole, positive charge count is defensible as a use
/// count; anything else (absent, fractional, zero, negative)
/// stays unknown rather than being rounded into a guess.
pub fn item_uses(charges: Option<f64>) -> Option<u32> {
    let charges = charges.filter(|v| v.is_finite())?;
    if charges >= 1. && charges.fract() == 0. && charges <= 1000. {
        Some(charges as u32)
    } else {
        None
    }
}

pub fn harvests(growth: Option<f64>, interval: Option<f64>, hours: f64) -> Option<u32> {
    let first = growth?;
    if !first.is_finite() || first < 0. || !hours.is_finite() || hours < 0. {
        return None;
    }
    let end = hours * 3600.;
    if end < first {
        return Some(0);
    }
    Some(
        interval
            .filter(|v| v.is_finite() && *v > 0.)
            .map(|v| ((end - first) / v).floor() as u32)
            .unwrap_or(0)
            .saturating_add(1),
    )
}

/// One crop's garden projection, shared by the GUI and MCP so the
/// two cannot drift. The first harvest yields the planned amount;
/// each later regrowth cycle yields one item, matching the
/// imported one-fruit-per-interval rule. One harvested item per
/// plant is reserved for replanting when an imported link proves
/// the harvest can replant the crop.
#[derive(Clone, Copy, Default)]
pub struct GardenProjection {
    pub cycles: Option<u32>,
    pub gross_items: f64,
    pub reserved_items: f64,
    pub net_items: f64,
    pub food: Option<f64>,
    pub water: Option<f64>,
}
#[allow(clippy::too_many_arguments)]
pub fn garden_projection(
    plants: u32,
    first_harvest: u32,
    growth: Option<f64>,
    interval: Option<f64>,
    hours: f64,
    reserve_per_plant: bool,
    food_per_item: Option<f64>,
    water_per_item: Option<f64>,
) -> GardenProjection {
    let cycles = harvests(growth, interval, hours);
    let gross_items = match cycles {
        Some(0) | None => 0.,
        Some(n) => plants as f64 * (first_harvest as f64 + (n - 1) as f64),
    };
    let reserved_items = if reserve_per_plant && cycles.is_some_and(|n| n > 0) {
        gross_items.min(plants as f64)
    } else {
        0.
    };
    let net_items = gross_items - reserved_items;
    GardenProjection {
        cycles,
        gross_items,
        reserved_items,
        net_items,
        food: food_per_item.map(|v| v * net_items),
        water: water_per_item.map(|v| v * net_items),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn share_round_trip_and_limits() {
        let mut p = SharedPlan::empty("Reef base".into());
        p.sites.push(Site {
            name: "Site A".into(),
            position: [1., -2., 3.],
        });
        assert_eq!(
            SharedPlan::decode(&p.encode().unwrap()).unwrap().sites[0].position,
            [1., -2., 3.]
        );
        p.sites[0].position[0] = f32::NAN;
        assert!(p.encode().is_err());
        assert!(SharedPlan::decode(br#"{"format":"other"}"#).is_err());
        assert!(SharedPlan::decode(&vec![0; MAX_SHARE_BYTES + 1]).is_err());
    }
    #[test]
    fn shared_base_counts_and_structure_are_validated() {
        let mut plan = SharedPlan::empty("Big".into());
        plan.base = Some(serde_json::json!({
            "placements": vec![serde_json::json!({"id": 1}); MAX_SHARED_COMPONENTS],
            "attachments": [{"id": 2}],
        }));
        assert!(plan.validate().is_err(), "over-cap base must not validate");
        plan.base = Some(serde_json::json!({"placements": "not-an-array"}));
        assert!(plan.validate().is_err());
        plan.base = Some(serde_json::json!({"placements": [42]}));
        assert!(plan.validate().is_err());
        plan.base = Some(serde_json::json!({
            "placements": [{"id": 1}],
            "disabled_partitions": [{"id": 2}],
        }));
        assert!(plan.validate().is_ok());
    }
    #[test]
    fn food_and_water_decay_independently() {
        assert_eq!(
            nutrition(Some(10.), Some(0.1), Some(true), 200., Some(-25.)),
            Some(-10.)
        );
        assert_eq!(
            nutrition(Some(3.), Some(0.1), Some(true), 200., Some(-25.)),
            Some(-17.)
        );
        assert_eq!(nutrition(Some(3.), None, Some(false), 200., None), Some(3.));
        assert_eq!(
            nutrition(Some(3.), None, Some(true), 200., Some(-25.)),
            None
        );
    }
    #[test]
    fn meals_spoil_during_trip_and_respect_decay_floor() {
        assert_eq!(
            meal_nutrition(Some(40.), Some(0.1), Some(true), 0., 400., 2, Some(-25.)),
            Some(40.)
        ); // 30 + 10
        assert_eq!(
            meal_nutrition(Some(10.), Some(1.), Some(true), 0., 100., 2, Some(-25.)),
            Some(-40.)
        ); // -15 + -25
        assert_eq!(
            meal_nutrition(Some(10.), None, Some(false), 0., 100., 2, None),
            Some(20.)
        );
        assert_eq!(
            meal_nutrition(Some(10.), None, Some(true), 0., 100., 2, Some(-25.)),
            None
        );
    }
    #[test]
    fn multi_charge_items_count_each_use_once() {
        assert_eq!(item_uses(Some(1.)), Some(1));
        assert_eq!(item_uses(Some(3.)), Some(3));
        assert_eq!(item_uses(None), None);
        assert_eq!(item_uses(Some(0.)), None);
        assert_eq!(item_uses(Some(1.5)), None);
        assert_eq!(item_uses(Some(-2.)), None);
    }
    #[test]
    fn garden_projection_reserves_seed_and_keeps_unknown_axes() {
        let p = garden_projection(4, 3, Some(100.), Some(50.), 1., true, None, Some(5.));
        assert_eq!(p.cycles, Some(71));
        assert_eq!(p.gross_items, 4. * (3. + 70.));
        assert_eq!(p.reserved_items, 4.);
        assert_eq!(p.net_items, p.gross_items - 4.);
        assert_eq!(p.food, None);
        assert_eq!(p.water, Some(5. * p.net_items));
        let early = garden_projection(4, 3, Some(10000.), None, 1., true, Some(1.), Some(1.));
        assert_eq!(early.cycles, Some(0));
        assert_eq!(early.net_items, 0.);
        assert_eq!(early.reserved_items, 0.);
    }
    #[test]
    fn crops_do_not_regrow_without_evidence() {
        assert_eq!(harvests(Some(100.), None, 1.), Some(1));
        assert_eq!(harvests(Some(100.), Some(50.), 0.1), Some(6));
        assert_eq!(harvests(None, Some(50.), 1.), None);
    }
}
