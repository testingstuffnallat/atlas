//! Snapshot-based, bounded asynchronous resource reports. No live save claims.
use super::*;
use atlas_core::{Kind, MapLayer, Metadata, Placement, Slot, expected_candidates};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};

pub(super) fn hash(value: &str) -> String {
    let n = value.bytes().fold(0xcbf29ce484222325u64, |n, b| {
        (n ^ b as u64).wrapping_mul(0x100000001b3)
    });
    format!("{n:016x}")
}
pub(super) fn revision(a: &crate::Atlas) -> String {
    let mut key = format!(
        "{}:{}:{}:{}",
        game_profile::active().id(),
        a.map_data_root.display(),
        a.objects.len(),
        a.slots.len()
    );
    for file in [
        "manifest.json",
        "metadata.json",
        "objects.bin",
        "slots.bin",
        "tech-info.json",
        "blueprint-rules.json",
        "temperature-rules.json",
        "food-rules.json",
        "garden-rules.json",
        "renewable-rules.json",
        "recipes.json",
    ] {
        for root in [storage::data_dir(), a.map_data_root.clone()] {
            if let Ok(m) = std::fs::metadata(root.join(file)) {
                key.push_str(&format!(
                    "{}:{file}:{}:{:?}",
                    root.display(),
                    m.len(),
                    m.modified().ok()
                ));
            }
        }
    }
    hash(&key)
}
pub(super) fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}
fn matches(value: &str, query: &str) -> bool {
    norm(value).contains(&norm(query))
}
use atlas_core::authored_region;
fn category(kind: Kind) -> &'static str {
    match kind {
        Kind::Material | Kind::Outcrop => "mineral",
        Kind::Fauna => "fauna",
        Kind::Flora => "flora",
        Kind::Food => "food",
        Kind::Eggs => "eggs",
        _ => "other",
    }
}
fn atlas(app: &DistributionApp) -> Result<&crate::Atlas, String> {
    if app.map_restart {
        return Err("The map import changed; reload Atlas before querying it".into());
    }
    app.atlas
        .as_ref()
        .ok_or("Import and load a map first".into())
}
#[derive(Clone)]
struct Map {
    names: Vec<String>,
    regions: Vec<u16>,
    heights: Vec<f32>,
}
#[derive(Clone)]
struct Entity {
    tech: String,
    name: String,
    kind: Kind,
    source: Value,
    outputs: BTreeMap<String, f64>,
    unknown: bool,
    /// TechFragment placeholder expansion to rolled entity indices
    /// with sequential probabilities. Empty for ordinary entities.
    random_tech: Vec<(usize, f64)>,
}
#[derive(Clone)]
struct Conversion {
    input: String,
    output: String,
    ratio: f64,
    recipe: String,
}
struct World {
    game: String,
    revision: String,
    meta: Metadata,
    objects: Vec<Placement>,
    slots: Vec<Slot>,
    object_layers: Vec<MapLayer>,
    slot_layers: Vec<MapLayer>,
    maps: Vec<Map>,
    entities: Vec<Entity>,
    areas: BTreeMap<String, f64>,
    planning: Value,
    solar: Value,
    coverage: Value,
    crafting: Vec<Value>,
    conversions: Vec<Conversion>,
    small_caves: BTreeMap<([u32; 3], Option<u32>), String>,
    authored_regions: BTreeMap<(MapLayer, u32), String>,
    batches: BTreeMap<[i32; 3], String>,
}
#[derive(Clone)]
struct Region {
    id: String,
    name: String,
    layer: MapLayer,
    method: &'static str,
    resolved: bool,
}
impl World {
    fn snapshot(a: &crate::Atlas) -> Self {
        let reference_root = storage::data_dir();
        let tech_info = std::fs::read(reference_root.join("tech-info.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_else(|| a.tech_info.clone());
        // Split parts merged directly; a non-v2 dataset yields
        // no planning/guide evidence.
        let read_part = |name: &str| {
            std::fs::read(reference_root.join(name))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        };
        let ready = crate::import_registry::dataset_gate(&reference_root, game_profile::active())
            == crate::import_registry::DatasetGate::Ready;
        let (planning, guide) = if ready {
            (
                crate::split_data::merge_planning(
                    read_part("blueprint-rules.json").as_ref(),
                    read_part("scanner-rules.json").as_ref(),
                    read_part("temperature-rules.json").as_ref(),
                    read_part("fuel-power-rules.json").as_ref(),
                )
                .0,
                crate::split_data::merge_field_guide(
                    read_part("food-rules.json").as_ref(),
                    read_part("garden-rules.json").as_ref(),
                    read_part("renewable-rules.json").as_ref(),
                )
                .0,
            )
        } else {
            (Value::Null, Value::Null)
        };
        let names: BTreeMap<String, String> =
            serde_json::from_value(planning["names"].clone()).unwrap_or_default();
        let entities:Vec<Entity>=a.meta.types.iter().map(|e| {
            let mut fields=tech_info["by_tech"][&e.tech].as_object().cloned().unwrap_or_default();
            if let Some(own)=tech_info["by_entity"][&e.id].as_object(){fields.extend(own.clone());}
            let info=Value::Object(fields);let info=&info;
            let kind=atlas_core::kind(e);
            let deposit=crate::resource_estimates::is_deposit(info,&e.tech);
            let recovered=crate::resource_estimates::from_info(info,&names);
            let direct=kind==Kind::Material && !e.tech.is_empty() && !deposit;
            let outputs=crate::resource_estimates::for_entity(info,&names,&e.tech,kind).map(|y|y.outputs).unwrap_or_default();
            let conditional=recovered.is_some()&&matches!(kind,Kind::Fauna|Kind::Eggs);
            let acquisition=if conditional{"conditional_or_repeatable_drop_event"}else if recovered.is_some(){"recovered_drop_or_deposit"}else if direct{"direct_pickup"}else{"entity_population"};
            let harvest=info["Harvest output"].as_str();
            let attack=info.as_object().map(|m|m.iter().filter(|(k,_)|{let k=k.to_lowercase();k.contains("damage")&&(k.contains("bite")||k.contains("attack")||k.contains("melee"))}).map(|(k,v)|(k.clone(),v.clone())).collect::<serde_json::Map<_,_>>()).unwrap_or_default();
            let random_tech_techs=crate::resource_estimates::random_tech_distribution(info,&names).unwrap_or_default();
            Entity {tech:e.tech.clone(),name:atlas_core::display_name(e).into(),kind,unknown:outputs.is_empty() && (kind==Kind::Outcrop || deposit || harvest.is_some() || conditional),outputs:outputs.clone(),source:json!({"prefab_id":e.id,"tech":e.tech,"name":atlas_core::display_name(e),"record_type":"catalog","category":category(kind),"attack_damage_evidence":attack,"acquisition":acquisition,"expected_outputs_per_entity":outputs,"recovered_outputs_per_event":recovered.as_ref().map(|r|&r.outputs),"event_frequency_known":if conditional{Some(false)}else{None},"harvest_output":info["Harvest output"],"harvest_output_tech":harvest.and_then(|s|crate::resource_estimates::resolve_name(s,&names)),"food_and_growing_evidence":guide["foods"].as_array().and_then(|v|v.iter().find(|r|r["tech"]==e.tech || r["map_tech"]==e.tech)),"harvest_method":info["Harvest method"],"harvest_quantity":"Unknown unless supplied by an explicit recovered yield rule; population is not harvest output","whole_deposit_yield":info["Whole deposit yield"],"deposit_expected_yield":info["Deposit expected yield"],"deposit_chunks":info["Deposit chunks"],"health_per_drillable_piece":info["Health per drillable piece"],"drop_chance_parameters":info["Drop chance parameters"],"drop_rolls":info["Drop rolls"],"deposit_chance_parameters":info["Deposit chance parameters"],"deposit_yield_basis":info["Deposit yield basis"],"equipment_requirement":if deposit{Some("Drilling required")}else{None},"renewable_rules":guide["resources"].as_array().map(|v|v.iter().filter(|r|r["tech"]==e.tech || ["inputs","outputs"].iter().any(|k|r[*k].as_array().is_some_and(|links|links.iter().any(|l|l["tech"]==e.tech)))).collect::<Vec<_>>()),"random_tech_parameters":info["Random tech parameters"],"random_tech_distribution":random_tech_techs.iter().map(|(tech,p)|json!({"tech":tech,"probability":p})).collect::<Vec<_>>(),"provenance":format!("tech-info.json/by_entity/{}",e.id)}),random_tech:vec![]}
        }).collect();
        let mut entities = entities;
        for index in 0..entities.len() {
            let distribution: Vec<(String, f64)> =
                entities[index].source["random_tech_distribution"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        Some((
                            row["tech"].as_str()?.to_owned(),
                            row["probability"].as_f64()?,
                        ))
                    })
                    .collect();
            if distribution.is_empty() {
                continue;
            }
            let mut targets = vec![];
            for (tech, probability) in distribution {
                let target = entities
                    .iter()
                    .position(|t| t.tech == tech && t.kind == Kind::Fragment)
                    .or_else(|| entities.iter().position(|t| t.tech == tech))
                    .unwrap_or_else(|| {
                        entities.push(Entity {
                            tech: tech.clone(),
                            name: names.get(&tech).cloned().unwrap_or_else(|| tech.clone()),
                            kind: Kind::Fragment,
                            source: json!({"record_type":"random_tech_target","tech":tech}),
                            outputs: BTreeMap::new(),
                            unknown: false,
                            random_tech: vec![],
                        });
                        entities.len() - 1
                    });
                targets.push((target, probability));
            }
            entities[index].random_tech = targets;
        }
        let mut areas = BTreeMap::<String, f64>::new();
        let pixel = (a.meta.world_size / a.meta.width as f32) as f64;
        for (layer, m) in a.maps.iter().enumerate() {
            let mut counts = vec![0u64; m.names.len()];
            for r in &m.regions {
                if let Some(n) = counts.get_mut(*r as usize) {
                    *n += 1;
                }
            }
            for (i, name) in m.names.iter().enumerate() {
                *areas
                    .entry(format!("layer{layer}:{}", norm(name)))
                    .or_default() += counts[i] as f64 * pixel * pixel;
            }
        }
        let manifest = std::fs::read(reference_root.join("manifest.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .unwrap_or_default();
        let mut crafting = vec![];
        let mut conversions = vec![];
        if let Ok(bytes) = std::fs::read(reference_root.join("recipes.json"))
            && let Ok(text) = String::from_utf8(bytes)
            && let Ok(catalog) = crate::crafting_model::Catalog::parse(&text)
        {
            for item in catalog
                .items
                .values()
                .filter(|i| !i.legacy && !i.ingredients.is_empty())
            {
                let ingredients=item.ingredients.iter().map(|i|json!({"tech":catalog.items.get(&i.item).map(|i|i.tech_type.as_str()),"quantity":i.quantity,"recipe_id":i.item})).collect::<Vec<_>>();
                crafting.push(json!({"record_type":"catalog","acquisition":"crafting_conversion","tech":item.tech_type,"name":item.name,"recipe_id":item.id,"output_count":item.output,"ingredients":ingredients,"provenance":format!("recipes.json/{}",item.id)}));
                if item.ingredients.len() == 1
                    && a.meta.types.iter().any(|e| {
                        e.tech == item.tech_type
                            && atlas_core::kind(e) == Kind::Material
                            && !e.tech.starts_with("Drillable")
                    })
                {
                    let i = &item.ingredients[0];
                    if i.quantity > 0
                        && let Some(input) = catalog.items.get(&i.item)
                        && input.tech_type != item.tech_type
                    {
                        conversions.push(Conversion {
                            input: input.tech_type.clone(),
                            output: item.tech_type.clone(),
                            ratio: item.output as f64 / i.quantity as f64,
                            recipe: item.id.clone(),
                        });
                    }
                }
            }
        }
        let mut small_caves = BTreeMap::new();
        let cave_names = crate::maps::small_cave_names_for(&a.meta);
        for (i, o) in a.objects.iter().enumerate() {
            if a.object_layers.get(i) == Some(&MapLayer::SmallCaves)
                && let Some(name) = a
                    .cave_intervals
                    .small_group(&a.meta, o.position, None)
                    .and_then(|i| cave_names.get(i))
            {
                small_caves.insert((o.position.map(f32::to_bits), None), (*name).into());
            }
        }
        for (i, o) in a.slots.iter().enumerate() {
            if a.slot_layers.get(i) == Some(&MapLayer::SmallCaves)
                && let Some(name) = a
                    .cave_intervals
                    .small_group(
                        &a.meta,
                        o.position,
                        a.meta
                            .slot_biomes
                            .get(&o.biome.to_string())
                            .map(String::as_str),
                    )
                    .and_then(|i| cave_names.get(i))
            {
                small_caves.insert(
                    (o.position.map(f32::to_bits), Some(o.biome)),
                    (*name).into(),
                );
            }
        }
        let known_yield_source_types = entities.iter().filter(|e| !e.outputs.is_empty()).count();
        Self {
            authored_regions: a
                .maps
                .iter()
                .enumerate()
                .filter_map(|(index, map)| Some((MapLayer::from_index(index)?, map)))
                .flat_map(|(layer, map)| {
                    a.meta.slot_biomes.iter().filter_map(move |(id, raw)| {
                        Some((
                            (layer, id.parse().ok()?),
                            authored_region(raw, &map.names)?.clone(),
                        ))
                    })
                })
                .collect(),
            small_caves,
            batches: a.batches.clone(),
            crafting,
            conversions,
            areas,
            game: game_profile::active().id().into(),
            revision: revision(a),
            meta: a.meta.clone(),
            objects: a.objects.clone(),
            slots: a.slots.clone(),
            object_layers: a.object_layers.clone(),
            slot_layers: a.slot_layers.clone(),
            maps: a
                .maps
                .iter()
                .map(|m| Map {
                    names: m.names.clone(),
                    regions: m.regions.clone(),
                    heights: m.heights.clone(),
                })
                .collect(),
            entities,
            solar: std::fs::read(reference_root.join("placement-rules.json"))
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                .map(|v| v["rules"]["energy"]["solar"].clone())
                .unwrap_or_default(),
            coverage: json!({"reference_directory":reference_root,"map_directory":a.map_data_root,"localization_available":!names.is_empty(),"known_yield_source_types":known_yield_source_types,"yield_rules_available":tech_info["by_entity"].as_object().is_some_and(|v|!v.is_empty()),"source_fingerprint":manifest["source_fingerprint"],"dataset_id":manifest["dataset_id"],"calculation_version":2,"field_guide":guide["coverage"],"placed_objects":a.objects.len(),"spawn_slots":a.slots.len(),"entity_types":a.meta.types.len(),"provenance":"manifest.json, metadata.json, objects.bin, slots.bin, tech-info.json, blueprint-rules.json, temperature-rules.json, food-rules.json, garden-rules.json, renewable-rules.json (split parts only)","scope":"Imported initial-world expectations, unrestricted by spawn-restriction thinning and without complete-fragment filtering; renewable production and remaining live-save resources are not finite population totals"}),
            planning,
        }
    }
    fn region(&self, pos: [f32; 3], layer: MapLayer, spawn: Option<u32>) -> Region {
        let raw = spawn.and_then(|b| self.meta.slot_biomes.get(&b.to_string()));
        let layer = raw.and_then(|s| self.meta.cave_layer(s)).unwrap_or(layer);
        if layer == MapLayer::SmallCaves
            && let Some(name) = self.small_caves.get(&(pos.map(f32::to_bits), spawn))
        {
            return Region {
                id: format!("layer7:{}", norm(name)),
                name: name.clone(),
                layer,
                method: "authored_spawn_biome_or_vertical_cave_interval",
                resolved: true,
            };
        }
        // The game checks the batch override before the 2D biome
        // map. AtmosphereVolumes outrank both and are not modelled.
        if let Some(name) = self.batches.get(&atlas_core::batch_at(&self.meta, pos)) {
            return Region {
                id: format!("layer{}:{}", layer.index(), norm(name)),
                name: name.clone(),
                layer,
                method: "batch_override_biome",
                resolved: true,
            };
        }
        if let Some(name) = spawn.and_then(|id| self.authored_regions.get(&(layer, id))) {
            return Region {
                id: format!("layer{}:{}", layer.index(), norm(name)),
                name: name.clone(),
                layer,
                method: "authored_spawn_biome",
                resolved: true,
            };
        }
        if let Some(m) = self.maps.get(layer.index())
            && let Some(index) = atlas_core::map_index(&self.meta, pos[0], pos[2])
            && let Some(name) = m.regions.get(index).and_then(|r| m.names.get(*r as usize))
        {
            return Region {
                id: format!("layer{}:{}", layer.index(), norm(name)),
                name: name.clone(),
                layer,
                method: "layer_region_raster",
                resolved: true,
            };
        }
        Region {
            id: format!("layer{}:unresolved", layer.index()),
            name: "Unresolved".into(),
            layer,
            method: "unresolved_no_region_evidence",
            resolved: false,
        }
    }
}
#[derive(Default)]
struct Tally {
    attribution_methods: BTreeSet<&'static str>,
    fixed: f64,
    slots: u64,
    expected: f64,
    outputs: BTreeMap<String, f64>,
    unknown: f64,
    raw_biomes: BTreeSet<String>,
    prefabs: BTreeSet<usize>,
    fixed_outputs: BTreeMap<String, f64>,
    slot_outputs: BTreeMap<String, f64>,
}
fn eligible(e: &Entity, args: &Value) -> bool {
    let query = args["query"].as_str().unwrap_or("");
    let cat = args["category"].as_str().unwrap_or("all");
    ((cat == "all"
        && (category(e.kind) != "other"
            || !e.outputs.is_empty()
            || !e.source["harvest_output"].is_null()))
        || category(e.kind) == cat)
        && (matches(&format!("{} {}", e.tech, e.name), query)
            || e.outputs.keys().any(|t| matches(t, query)))
}
fn wanted_region(r: &Region, args: &Value, raw: Option<&str>) -> bool {
    let biome = args["biome"].as_str().unwrap_or("");
    (biome.is_empty()
        || r.id == biome
        || matches(&r.name, biome)
        || raw.is_some_and(|s| matches(s, biome)))
        && args["layer"]
            .as_u64()
            .is_none_or(|l| l as usize == r.layer.index())
}
fn depth_allowed(pos: [f32; 3], args: &Value) -> bool {
    let depth = (-pos[1]).max(0.) as f64;
    args["min_depth"].as_f64().is_none_or(|min| depth >= min)
        && args["max_depth"].as_f64().is_none_or(|max| depth <= max)
}
fn scan(
    world: &World,
    args: &Value,
    site: Option<([f32; 3], f32)>,
    progress: &AtomicUsize,
) -> Value {
    let mut rows = BTreeMap::<(String, usize), Tally>::new();
    let mut regions = BTreeMap::<String, Region>::new();
    // Include regions with zero matching resources, without calling them absent
    // from the installed game merely because a surface raster has no pixels.
    for (index, map) in world.maps.iter().enumerate() {
        let Some(layer) = MapLayer::from_index(index) else {
            continue;
        };
        for name in &map.names {
            let r = Region {
                id: format!("layer{}:{}", layer.index(), norm(name)),
                name: name.clone(),
                layer,
                method: "layer_region_raster",
                resolved: true,
            };
            regions.insert(r.id.clone(), r);
        }
    }
    for name in world.small_caves.values() {
        let id = format!("layer7:{}", norm(name));
        regions.entry(id.clone()).or_insert(Region {
            id,
            name: name.clone(),
            layer: MapLayer::SmallCaves,
            method: "authored_spawn_biome_or_vertical_cave_interval",
            resolved: true,
        });
    }
    let mut fixed_seen = 0;
    let mut slots_seen = 0;
    let mut unresolved = 0f64;
    let mut region_threats = BTreeMap::<String, BTreeMap<String, (f64, Value)>>::new();
    let mut hazards = BTreeMap::<String, (String, f64, f32)>::new();
    let within =
        |p: [f32; 3]| site.is_none_or(|(s, r)| crate::planning::distance_squared(s, p) <= r * r);
    let mut add = |entity: usize,
                   pos: [f32; 3],
                   layer: MapLayer,
                   raw: Option<u32>,
                   fixed: bool,
                   count: f64| {
        let Some(e) = world.entities.get(entity) else {
            return;
        };
        if !within(pos) || !depth_allowed(pos, args) {
            return;
        }
        let region = world.region(pos, layer, raw);
        let raw = raw.and_then(|b| world.meta.slot_biomes.get(&b.to_string()));
        if !wanted_region(&region, args, raw.map(String::as_str)) {
            return;
        }
        if !region.resolved {
            unresolved += count;
        }
        if e.kind == Kind::Fauna
            && let Some((point, _)) = site
        {
            let distance = crate::planning::distance_squared(point, pos).sqrt();
            let h = hazards
                .entry(e.tech.clone())
                .or_insert((e.name.clone(), 0., distance));
            h.1 += count;
            h.2 = h.2.min(distance);
        }
        if e.kind == Kind::Fauna
            && e.source["attack_damage_evidence"]
                .as_object()
                .is_some_and(|v| !v.is_empty())
        {
            let t = region_threats
                .entry(region.id.clone())
                .or_default()
                .entry(e.tech.clone())
                .or_insert((0., e.source["attack_damage_evidence"].clone()));
            t.0 += count;
        }
        let conversion_match = args["include_conversions"].as_bool().unwrap_or(false)
            && matches!(
                args["category"].as_str().unwrap_or("all"),
                "all" | "mineral"
            )
            && world.conversions.iter().any(|c| {
                e.outputs.contains_key(&c.input)
                    && (matches(&c.output, args["query"].as_str().unwrap_or(""))
                        || world.planning["names"][&c.output]
                            .as_str()
                            .is_some_and(|n| matches(n, args["query"].as_str().unwrap_or(""))))
            });
        if !eligible(e, args) && !conversion_match {
            return;
        }

        if fixed {
            fixed_seen += 1
        } else {
            slots_seen += 1
        }
        regions.entry(region.id.clone()).or_insert(region.clone());
        let t = rows.entry((region.id, entity)).or_default();
        t.attribution_methods.insert(region.method);
        if fixed {
            // A TechFragment placeholder contributes fractional
            // expected amounts of its rolled TechTypes.
            t.fixed += count
        } else {
            t.slots += 1;
            t.expected += count;
        }
        t.prefabs.insert(entity);
        if let Some(b) = raw {
            t.raw_biomes.insert(b.clone());
        }
        if e.unknown {
            t.unknown += count;
        }
        for (tech, n) in &e.outputs {
            *t.outputs.entry(tech.clone()).or_default() += count * n;
            *if fixed {
                &mut t.fixed_outputs
            } else {
                &mut t.slot_outputs
            }
            .entry(tech.clone())
            .or_default() += count * n;
        }
    };
    if args["include_fixed"].as_bool().unwrap_or(true) {
        for (i, o) in world.objects.iter().enumerate() {
            if i % 4096 == 0 {
                progress.store(i, Ordering::Relaxed);
            }
            let layer = *world.object_layers.get(i).unwrap_or(&MapLayer::Surface);
            match world.entities.get(o.entity) {
                Some(e) if !e.random_tech.is_empty() => {
                    for (target, probability) in e.random_tech.clone() {
                        add(target, o.position, layer, None, true, probability);
                    }
                }
                _ => add(o.entity, o.position, layer, None, true, 1.),
            }
        }
    }
    if args["include_slots"].as_bool().unwrap_or(true) {
        for (i, s) in world.slots.iter().enumerate() {
            if i % 4096 == 0 {
                progress.store(world.objects.len() + i, Ordering::Relaxed);
            }
            if !within(s.position) || !depth_allowed(s.position, args) {
                continue;
            }
            if let Some(c) = world.meta.candidates.get(&s.biome.to_string()) {
                // Normalize ALL competitors before any category/resource filtering.
                for (c, n) in expected_candidates(c, s) {
                    let layer = *world.slot_layers.get(i).unwrap_or(&MapLayer::Surface);
                    match world.entities.get(c.entity) {
                        Some(e) if !e.random_tech.is_empty() => {
                            for (target, probability) in e.random_tech.clone() {
                                add(
                                    target,
                                    s.position,
                                    layer,
                                    Some(s.biome),
                                    false,
                                    n * probability,
                                );
                            }
                        }
                        _ => add(c.entity, s.position, layer, Some(s.biome), false, n),
                    }
                }
            }
        }
    }
    let mut by_tech = BTreeMap::<(String, String), Tally>::new();
    for ((region, id), t) in rows {
        let e = &world.entities[id];
        let key = if e.tech.is_empty() {
            world.meta.types[id].id.clone()
        } else {
            e.tech.clone()
        };
        let dst = by_tech.entry((region, key)).or_default();
        dst.fixed += t.fixed;
        dst.slots += t.slots;
        dst.expected += t.expected;
        dst.unknown += t.unknown;
        dst.prefabs.extend(t.prefabs);
        dst.raw_biomes.extend(t.raw_biomes);
        dst.attribution_methods.extend(t.attribution_methods);
        for (k, v) in t.outputs {
            *dst.outputs.entry(k).or_default() += v;
        }
        for (k, v) in t.fixed_outputs {
            *dst.fixed_outputs.entry(k).or_default() += v;
        }
        for (k, v) in t.slot_outputs {
            *dst.slot_outputs.entry(k).or_default() += v;
        }
    }
    let mut material = BTreeMap::<(String, String), (f64, f64, Vec<Value>)>::new();
    let mut result = vec![];
    for ((region, tech), t) in by_tech {
        let r = &regions[&region];
        let e = &world.entities[*t.prefabs.first().unwrap()];
        for (output, n) in &t.outputs {
            let m = material
                .entry((region.clone(), output.clone()))
                .or_default();
            m.0 += t.fixed_outputs.get(output).copied().unwrap_or(0.);
            m.1 += t.slot_outputs.get(output).copied().unwrap_or(0.);
            m.2.push(json!({"source_tech":tech,"source_category":category(e.kind),"acquisition":e.source["acquisition"],"expected_units":n}));
            if args["include_conversions"].as_bool().unwrap_or(false) {
                for conversion in world.conversions.iter().filter(|c| c.input == *output) {
                    let converted = material
                        .entry((region.clone(), conversion.output.clone()))
                        .or_default();
                    converted.0 +=
                        t.fixed_outputs.get(output).copied().unwrap_or(0.) * conversion.ratio;
                    converted.1 +=
                        t.slot_outputs.get(output).copied().unwrap_or(0.) * conversion.ratio;
                    converted.2.push(json!({"source_tech":tech,"input_tech":conversion.input,"acquisition":"crafting_conversion","recipe_id":conversion.recipe,"expected_units":n*conversion.ratio,"units_per_input":conversion.ratio}));
                }
            }
        }
        result.push(json!({"record_type":"entity","region_id":region,"biome":r.name,"layer":r.layer.index(),"layer_name":world.meta.layer_name(r.layer),"attribution_method":if t.attribution_methods.len()==1{t.attribution_methods.first().copied().unwrap()}else{"mixed_authored_and_raster"},"attribution_methods":t.attribution_methods,"category":category(e.kind),"tech":tech,"name":e.name,"fixed_entities":t.fixed,"candidate_records":t.slots,"expected_spawned_entities":t.expected,"expected_total_entities":t.fixed+t.expected,"expected_outputs":t.outputs,"unknown_yield_entities":t.unknown,"spawn_biomes":t.raw_biomes,"sources":t.prefabs.iter().map(|id|world.entities[*id].source.clone()).collect::<Vec<_>>()}));
    }
    for ((region, tech), (fixed, spawn, sources)) in material {
        let r = &regions[&region];
        let name = world.planning["names"][&tech].as_str().unwrap_or(&tech);
        result.push(json!({"record_type":"material","region_id":region,"biome":r.name,"layer":r.layer.index(),"layer_name":world.meta.layer_name(r.layer),"attribution_method":r.method,"projected_area_m2":world.areas.get(&region),"attack_capable_fauna":region_threats.get(&region).map(|t|t.iter().map(|(tech,(n,e))|json!({"tech":tech,"expected_entities":n,"attack_damage_evidence":e})).collect::<Vec<_>>()),"attack_capable_expected_entities":region_threats.get(&region).map(|t|t.values().map(|v|v.0).sum::<f64>()).unwrap_or(0.),"tech":tech,"name":name,"expected_fixed_units":fixed,"expected_spawn_units":spawn,"expected_total_units":fixed+spawn,"source_breakdown":sources,"includes_optional_crafting_conversions":args["include_conversions"].as_bool().unwrap_or(false),"completeness":"Known yields only. Consult entity rows and unknown_yield_entities; missing harvest quantities are not zero."}));
    }
    let region_list=regions.values().filter(|r|wanted_region(r,args,None)).map(|r|json!({"id":r.id,"name":r.name,"layer":r.layer.index(),"layer_name":world.meta.layer_name(r.layer),"attribution_method":r.method,"resolved":r.resolved})).collect::<Vec<_>>();
    json!({"rows":result,"regions":region_list,"coverage":{"snapshot":world.coverage,"matched_placed_objects":fixed_seen,"matched_spawn_slots":slots_seen,"unresolved_expected_entities":unresolved,"scope":args,"region_accuracy":"Layer-aware horizontal region approximation; authored spawn biome retained independently. Not an exact volumetric biome probe."},"nearby_fauna":hazards.into_iter().map(|(tech,(name,count,distance))|json!({"tech":tech,"name":name,"expected_entities":count,"nearest_metres":distance,"attack_damage_evidence":world.entities.iter().find(|e|e.tech==tech).map(|e|&e.source["attack_damage_evidence"]),"danger":"Not all fauna are hostile. No unsupported automatic safety score."})).collect::<Vec<_>>()})
}
struct Report {
    id: String,
    game: String,
    revision: String,
    request: Value,
    progress: Arc<AtomicUsize>,
    total: usize,
    receiver: Option<mpsc::Receiver<Result<Value, String>>>,
    value: Option<Result<Value, String>>,
}
#[derive(Default)]
pub struct Reports {
    world: Option<Arc<World>>,
    reports: VecDeque<Report>,
    serial: u64,
}
impl Reports {
    pub fn poll(&mut self, ctx: &egui::Context) {
        for r in &mut self.reports {
            if let Some(rx) = &r.receiver {
                match rx.try_recv() {
                    Ok(v) => {
                        r.value = Some(v);
                        r.receiver = None;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        r.value = Some(Err("Report worker exited".into()));
                        r.receiver = None;
                    }
                    Err(_) => {
                        ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    }
                }
            }
        }
    }
    pub fn start(
        &mut self,
        app: &DistributionApp,
        ctx: &egui::Context,
        kind: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let a = atlas(app)?;
        let rev = revision(a);
        let request = json!({"kind":kind,"arguments":args});
        if let Some(r) = self
            .reports
            .iter()
            .find(|r| r.revision == rev && r.request == request)
        {
            return Ok(
                json!({"report_id":r.id,"game":r.game,"dataset_revision":rev,"status":if r.receiver.is_some(){"running"}else{"ready"},"next":"atlas_report_get"}),
            );
        }
        if self.reports.iter().any(|r| r.receiver.is_some()) {
            return Err(
                "A resource report is running; poll atlas_report_get before starting another"
                    .into(),
            );
        }
        if self.world.as_ref().is_none_or(|w| w.revision != rev) {
            self.world = Some(Arc::new(World::snapshot(a)));
        }
        let world = self.world.as_ref().unwrap().clone();
        let total = world.objects.len() + world.slots.len();
        let progress = Arc::new(AtomicUsize::new(0));
        let p = progress.clone();
        let request_copy = request.clone();
        let ctx = ctx.clone();
        self.serial += 1;
        let id = format!("{}-{}", rev, self.serial);
        let game = world.game.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let result = compute(&world, &request_copy, &p).and_then(|v| {
                if serde_json::to_vec(&v).map_err(|e| e.to_string())?.len() > 32 * 1024 * 1024 {
                    Err("Report exceeds 32 MiB; narrow biome, layer, category or query".into())
                } else {
                    Ok(v)
                }
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        while self.reports.len() >= 4 {
            self.reports.pop_front();
        }
        self.reports.push_back(Report {
            id: id.clone(),
            game: game.clone(),
            revision: rev.clone(),
            request,
            progress,
            total,
            receiver: Some(rx),
            value: None,
        });
        Ok(
            json!({"report_id":id,"game":game,"dataset_revision":rev,"status":"running","next":"atlas_report_get"}),
        )
    }
    pub fn list(&self) -> Value {
        json!({"reports":self.reports.iter().map(|r|json!({"report_id":r.id,"game":r.game,"dataset_revision":r.revision,"status":if r.receiver.is_some(){"running"}else if r.value.as_ref().is_some_and(|v|v.is_err()){"failed"}else{"ready"},"request":r.request})).collect::<Vec<_>>()})
    }
    fn checked(&self, app: &DistributionApp, args: &Value) -> Result<&Report, String> {
        let id = string(args, "report_id")?;
        let r = self
            .reports
            .iter()
            .find(|r| r.id == id)
            .ok_or("Report expired or unknown; only four reports are retained")?;
        if revision(atlas(app)?) != r.revision {
            return Err(
                "Report belongs to a different game/dataset revision; start a new report".into(),
            );
        }
        Ok(r)
    }
    pub fn get(&self, app: &DistributionApp, args: &Value) -> Result<Value, String> {
        let r = self.checked(app, args)?;
        let base = json!({"report_id":r.id,"game":r.game,"dataset_revision":r.revision,"request":r.request,"processed_records":r.progress.load(Ordering::Relaxed),"total_records":r.total});
        let Some(value) = &r.value else {
            let mut v = base;
            v["status"] = json!("running");
            return Ok(v);
        };
        let value = value.as_ref().map_err(Clone::clone)?;
        let mut v = base;
        v["status"] = json!("ready");
        v["resource_uri"] = json!(format!(
            "atlas://reports/{}/{}",
            r.id,
            args["offset"].as_u64().unwrap_or(0)
        ));
        v["processed_records"] = json!(r.total);
        let offset = args["offset"].as_u64().unwrap_or(0) as usize;
        let limit = super::limit(args);
        let rows = value["rows"].as_array().ok_or("Invalid report rows")?;
        let filter = args["record_type"].as_str();
        let rows: Vec<_> = rows
            .iter()
            .filter(|v| filter.is_none_or(|f| v["record_type"] == f))
            .collect();
        v["total_rows"] = json!(rows.len());
        v["offset"] = json!(offset);
        v["rows"] = json!(rows.iter().skip(offset).take(limit).collect::<Vec<_>>());
        v["next_offset"] = if offset.saturating_add(limit) < rows.len() {
            json!(offset + limit)
        } else {
            Value::Null
        };
        for (key, value) in value.as_object().unwrap() {
            if key != "rows" {
                v[key] = value.clone();
            }
        }
        Ok(v)
    }
    pub fn export(&self, app: &DistributionApp, args: &Value) -> Result<Value, String> {
        let r = self.checked(app, args)?;
        let value = r
            .value
            .as_ref()
            .ok_or("Report is still running")?
            .as_ref()
            .map_err(Clone::clone)?;
        let format = args["format"].as_str().unwrap_or("json");
        if !matches!(format, "json" | "csv") {
            return Err("Unsupported export format".into());
        }
        let bytes = if format == "json" {
            serde_json::to_vec_pretty(&json!({"report_id":r.id,"game":r.game,"dataset_revision":r.revision,"request":r.request,"report":value})).map_err(|e|e.to_string())?
        } else {
            fn quote(v: &str) -> String {
                format!("\"{}\"", v.replace('"', "\"\""))
            }
            let rows = value["rows"].as_array().unwrap();
            let keys: BTreeSet<_> = rows
                .iter()
                .filter_map(Value::as_object)
                .flat_map(|r| r.keys())
                .cloned()
                .collect();
            let mut s = format!(
                "report_id,game,dataset_revision,{}\n",
                keys.iter().map(|k| quote(k)).collect::<Vec<_>>().join(",")
            );
            for row in rows {
                let columns = keys
                    .iter()
                    .map(|k| {
                        let v = &row[k];
                        quote(
                            v.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    if v.is_null() {
                                        String::new()
                                    } else {
                                        v.to_string()
                                    }
                                })
                                .as_str(),
                        )
                    })
                    .collect::<Vec<_>>();
                s.push_str(&format!(
                    "{},{},{},{}\n",
                    quote(&r.id),
                    quote(&r.game),
                    quote(&r.revision),
                    columns.join(",")
                ));
            }
            s.into_bytes()
        };
        if bytes.len() > 64 * 1024 * 1024 {
            return Err("Report export exceeds 64 MiB; narrow the scope".into());
        }
        let folder = crate::setup::app_dir().join("mcp-reports");
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let file = folder.join(format!("{}.{format}", r.id));
        std::fs::write(&file, &bytes).map_err(|e| e.to_string())?;
        Ok(json!({"report_id":r.id,"path":file,"bytes":bytes.len(),"format":format}))
    }
}
fn compute(world: &World, request: &Value, progress: &AtomicUsize) -> Result<Value, String> {
    let args = &request["arguments"];
    if args["min_depth"]
        .as_f64()
        .zip(args["max_depth"].as_f64())
        .is_some_and(|(a, b)| a > b)
    {
        return Err("min_depth exceeds max_depth".into());
    }
    match request["kind"].as_str().unwrap_or("") {
        "inventory" => Ok(scan(world, args, None, progress)),
        "catalog" => {
            let mut rows = world
                .entities
                .iter()
                .filter(|e| eligible(e, args))
                .map(|e| e.source.clone())
                .collect::<Vec<_>>();
            let query = args["query"].as_str().unwrap_or("");
            rows.extend(
                world
                    .crafting
                    .iter()
                    .filter(|r| matches(&format!("{} {}", r["tech"], r["name"]), query))
                    .cloned(),
            );
            Ok(json!({"rows":rows,"coverage":world.coverage}))
        }
        "sites" => {
            let sites = args["sites"].as_array().ok_or("sites must be an array")?;
            let radius = args["radius"].as_f64().unwrap_or(300.) as f32;
            let mut rows = vec![];
            for site in sites {
                let position = point(&site["position"])?;
                let mut report = scan(world, args, Some((position, radius)), progress);
                let region = world.region(position, closest_layer(world, position), None);
                let depth = (-position[1]).max(0.);
                let planning: crate::planning::Data =
                    serde_json::from_value(world.planning.clone()).unwrap_or_default();
                let temperature = planning
                    .base_temperature(&region.name)
                    .map(|t| planning.adjusted_temperature(t, depth, 0.5));
                let mut heat = f32::INFINITY;
                let mut wreck = f32::INFINITY;
                for o in &world.objects {
                    if let Some(e) = world.entities.get(o.entity) {
                        let d = crate::planning::distance_squared(position, o.position).sqrt();
                        if matches!(e.kind, Kind::ThermalVent | Kind::Geyser) {
                            heat = heat.min(d)
                        }
                        if matches!(e.kind, Kind::LargeWreck | Kind::Base) {
                            wreck = wreck.min(d)
                        }
                    }
                }
                report["record_type"] = json!("site");
                report["name"] = site["name"].clone();
                report["position"] = json!(position);
                report["radius_metres"] = json!(radius);
                report["biome"] = json!(region.name);
                report["layer"] = json!(region.layer.index());
                report["temperature_at_noon_celsius"] = json!(temperature);
                report["nearest_heat_metres"] = json!(heat.is_finite().then_some(heat));
                report["nearest_wreck_metres"] = json!(wreck.is_finite().then_some(wreck));
                report["nearest_wreck_or_base_metres"] = json!(wreck.is_finite().then_some(wreck));
                let max = world.solar["max_depth"].as_f64();
                report["solar_depth_factor"] =
                    json!(max.and_then(|m| crate::base_planner_energy::curve(
                        &world.solar["curve"],
                        ((m as f32 - depth) / m as f32).clamp(0., 1.)
                    )));
                let detail = report.as_object_mut().unwrap().remove("rows").unwrap();
                for mut row in detail.as_array().unwrap().iter().cloned() {
                    row["site_name"] = site["name"].clone();
                    row["site_position"] = json!(position);
                    rows.push(row);
                }
                report["limitations"] = json!(
                    "3D radius; expected populations/yields use the same spawn normalisation and yield rules as Base locations. Fauna list is evidence, not an automatic danger ranking. Terrain, radiation and live-save obstructions are not certified."
                );
                rows.push(report);
            }
            Ok(json!({"rows":rows,"coverage":world.coverage}))
        }
        "rank" => {
            let report = scan(world, args, None, progress);
            let metric = args["metric"].as_str().unwrap_or("quantity");
            if metric == "diversity" {
                let mut groups = BTreeMap::<String, Value>::new();
                for row in report["rows"].as_array().unwrap().iter().filter(|r| {
                    r["record_type"] == "material"
                        && r["expected_total_units"].as_f64().unwrap_or(0.) > 0.
                }) {
                    let id = row["region_id"].as_str().unwrap().to_string();
                    let group=groups.entry(id).or_insert_with(||json!({"record_type":"rank","region_id":row["region_id"],"biome":row["biome"],"layer":row["layer"],"projected_area_m2":row["projected_area_m2"],"known_expected_units_by_tech":{},"attack_capable_fauna":row["attack_capable_fauna"]}));
                    group["known_expected_units_by_tech"][row["tech"].as_str().unwrap()] =
                        row["expected_total_units"].clone();
                }
                let mut rows: Vec<_> = groups.into_values().collect();
                for row in &mut rows {
                    row["known_material_diversity"] = json!(
                        row["known_expected_units_by_tech"]
                            .as_object()
                            .unwrap()
                            .len()
                    );
                }
                rows.sort_by(|a, b| {
                    b["known_material_diversity"]
                        .as_u64()
                        .cmp(&a["known_material_diversity"].as_u64())
                        .then(a["region_id"].as_str().cmp(&b["region_id"].as_str()))
                });
                for (i, row) in rows.iter_mut().enumerate() {
                    row["rank"] = json!(i + 1);
                }
                return Ok(
                    json!({"rows":rows,"regions":report["regions"],"coverage":report["coverage"],"metric":"diversity","limitations":"Number of distinct materials with positive known expected yield. Unknown yields are not proof of absence; this is not a sum mixing ore units and organism populations."}),
                );
            }
            let mut scores = BTreeMap::<String, Vec<Value>>::new();
            for row in report["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["record_type"] == "material")
            {
                let mut row = row.clone();
                let amount = row["expected_total_units"].as_f64().unwrap_or(0.);
                let area = row["projected_area_m2"].as_f64().filter(|v| *v > 0.);
                let density = area.map(|a| amount / a * 1e6);
                let risk = row["attack_capable_expected_entities"]
                    .as_f64()
                    .unwrap_or(0.);
                row["known_units_per_projected_km2"] = json!(density);
                row["attack_capable_per_projected_km2"] = json!(area.map(|a| risk / a * 1e6));
                row["score"] = if metric == "density" {
                    json!(density)
                } else {
                    json!(amount)
                };
                scores
                    .entry(row["tech"].as_str().unwrap_or("").into())
                    .or_default()
                    .push(row);
            }
            let mut rows = vec![];
            for (_, mut regions) in scores {
                regions.sort_by(|a, b| {
                    b["score"]
                        .as_f64()
                        .unwrap_or(-1.)
                        .total_cmp(&a["score"].as_f64().unwrap_or(-1.))
                        .then(a["region_id"].as_str().cmp(&b["region_id"].as_str()))
                });
                let best_risk = regions
                    .first()
                    .and_then(|r| r["attack_capable_per_projected_km2"].as_f64());
                let alternative=regions.iter().filter(|r|r["expected_total_units"].as_f64().unwrap_or(0.)>0. && r["attack_capable_per_projected_km2"].as_f64().zip(best_risk).is_some_and(|(a,b)|a<b)).min_by(|a,b|a["attack_capable_per_projected_km2"].as_f64().unwrap().total_cmp(&b["attack_capable_per_projected_km2"].as_f64().unwrap())).map(|r|json!({"region_id":r["region_id"],"biome":r["biome"],"layer":r["layer"],"expected_total_units":r["expected_total_units"],"attack_capable_per_projected_km2":r["attack_capable_per_projected_km2"],"basis":"Lower static density of fauna with recovered attack-damage fields; not a guarantee of safety, accessibility or player behaviour."}));
                for (rank, mut row) in regions.into_iter().enumerate() {
                    row["record_type"] = json!("rank");
                    row["rank"] = json!(rank + 1);
                    row["lower_attack_density_alternative_to_top_region"] = json!(alternative);
                    rows.push(row);
                }
            }
            Ok(
                json!({"rows":rows,"regions":report["regions"],"coverage":report["coverage"],"metric":metric,"limitations":"Per-material known expected units or units per projected km². Attack capability is imported evidence, not unconditional hostility. Renewable production, transit danger and unknown yields are not silently estimated."}),
            )
        }
        _ => Err("Unknown report kind".into()),
    }
}
fn closest_layer(world: &World, pos: [f32; 3]) -> MapLayer {
    let Some(i) = atlas_core::map_index(&world.meta, pos[0], pos[2]) else {
        return MapLayer::Surface;
    };
    world
        .maps
        .iter()
        .enumerate()
        .filter_map(|(l, m)| {
            m.names.get(*m.regions.get(i)? as usize)?;
            m.heights
                .get(i)
                .filter(|h| h.is_finite())
                .and_then(|h| Some((MapLayer::from_index(l)?, (h - pos[1]).abs())))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|v| v.0)
        .unwrap_or(MapLayer::Surface)
}

pub(super) fn location_region(
    a: &crate::Atlas,
    pos: [f32; 3],
    layer: MapLayer,
    spawn: Option<u32>,
) -> Value {
    let raw = spawn.and_then(|b| a.meta.slot_biomes.get(&b.to_string()));
    let layer = raw.and_then(|s| a.meta.cave_layer(s)).unwrap_or(layer);
    let small = if layer == MapLayer::Surface || layer == MapLayer::SmallCaves {
        a.cave_intervals
            .small_group(&a.meta, pos, raw.map(String::as_str))
            .and_then(|i| crate::maps::small_cave_names_for(&a.meta).get(i).copied())
    } else {
        None
    };
    let layer = if small.is_some() {
        MapLayer::SmallCaves
    } else {
        layer
    };
    let i = atlas_core::map_index(&a.meta, pos[0], pos[2]);
    let batch_override = a.batches.get(&atlas_core::batch_at(&a.meta, pos));
    let surface = atlas_core::surface_batch_biome(&a.meta, &a.batches, pos)
        .and_then(|i| a.meta.biomes.get(i))
        .or_else(|| {
            atlas_core::biome_at(&a.meta, &a.map_biomes, pos[0], pos[2])
                .and_then(|i| a.meta.biomes.get(i))
        });
    let map = a.maps.get(layer.index());
    let region =
        i.and_then(|i| map.and_then(|m| m.regions.get(i).and_then(|r| m.names.get(*r as usize))));
    let small_owned = small.map(str::to_string);
    let authored = raw.and_then(|raw| map.and_then(|m| authored_region(raw, &m.names)));
    let raster_region = region;
    let region = small_owned
        .as_ref()
        .or(batch_override)
        .or(authored)
        .or(region);
    let height = i
        .and_then(|i| map.and_then(|m| m.heights.get(i)))
        .filter(|v| v.is_finite());
    json!({"region_id":format!("layer{}:{}",layer.index(),region.map(|s|norm(s)).unwrap_or("unresolved".into())),"biome":region.cloned().unwrap_or("Unresolved".into()),"surface_biome":surface,"raster_biome":raster_region,"layer":layer.index(),"layer_name":a.meta.layer_name(layer),"spawn_biome_id":spawn,"spawn_biome":raw,"attribution_method":if small.is_some(){"authored_spawn_biome_or_vertical_cave_interval"}else if batch_override.is_some(){"batch_override_biome"}else if authored.is_some(){"authored_spawn_biome"}else if region.is_some(){"layer_region_raster"}else{"unresolved_no_region_evidence"},"confidence":if authored.is_some(){"Authored spawn habitat matched to this layer's imported region vocabulary"}else{"Horizontal region sampled in independently classified layer, not exact volumetric membership"},"terrain_height_metres":height})
}
pub fn region_at(app: &DistributionApp, args: &Value) -> Result<Value, String> {
    let a = atlas(app)?;
    let pos = point(&args["position"])?;
    // A requested layer must name a loaded map; only an absent one
    // falls back to the closest layer by height.
    let layer = match args.get("layer") {
        Some(value) => value
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .and_then(MapLayer::from_index)
            .filter(|layer| layer.index() < a.maps.len())
            .ok_or("Unknown map layer; use atlas_biomes")?,
        None => {
            let i = atlas_core::map_index(&a.meta, pos[0], pos[2]);
            a.maps
                .iter()
                .enumerate()
                .filter_map(|(l, m)| {
                    i.filter(|i| {
                        m.regions
                            .get(*i)
                            .is_some_and(|r| m.names.get(*r as usize).is_some())
                    })
                    .and_then(|i| m.heights.get(i))
                    .filter(|h| h.is_finite())
                    .and_then(|h| Some((MapLayer::from_index(l)?, (h - pos[1]).abs())))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|v| v.0)
                .unwrap_or(MapLayer::Surface)
        }
    };
    let mut value = location_region(a, pos, layer, args["slot_biome"].as_u64().map(|v| v as u32));
    value["game"] = json!(game_profile::active().id());
    value["position"] = json!(pos);
    value["dataset_revision"] = json!(revision(a));
    Ok(value)
}
pub fn spawn_rules(app: &DistributionApp, args: &Value) -> Result<Value, String> {
    let a = atlas(app)?;
    let index = args["slot_index"].as_u64().ok_or("Missing slot_index")? as usize;
    let s = a.slots.get(index).ok_or("Unknown slot index")?;
    let candidates = a
        .meta
        .candidates
        .get(&s.biome.to_string())
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let probabilities = probabilities(candidates, s);
    // Count-zero candidates consume roll weight and yield an
    // empty slot, so empty probability excludes only real spawns.
    let total_probability: f64 = probabilities
        .iter()
        .filter(|(c, _)| c.count > 0)
        .map(|(_, p)| *p)
        .sum();
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let n = super::limit(args);
    let rows=probabilities.iter().enumerate().skip(offset).take(n).map(|(i,(c,p))|json!({"candidate_index":i,"entity_id":c.entity,"tech":a.meta.types.get(c.entity).map(|e|e.tech.as_str()),"prefab_id":a.meta.types.get(c.entity).map(|e|e.id.as_str()),"weight":c.weight,"slot_type":c.slot,"selection_probability":p,"selection_percent":p*100.,"spawn_group_count":c.count,"expected_entities":p*c.count as f64})).collect::<Vec<_>>();
    Ok(
        json!({"game":game_profile::active().id(),"dataset_revision":revision(a),"slot_index":index,"position":s.position,"density":s.density,"mask":s.mask,"region":location_region(a,s.position,*a.slot_layers.get(index).unwrap_or(&MapLayer::Surface),Some(s.biome)),"source_batch":a.meta.sources.get(s.source),"empty_probability":(1.-total_probability).max(0.),"candidate_count":probabilities.len(),"offset":offset,"next_offset":(offset+n<probabilities.len()).then_some(offset+n),"candidates":rows,"formula":"p=(weight/density)/max(1,sum(all compatible weights/density)); expected_entities=p*group_count. Candidates are mutually exclusive outcomes; group members are not independent rolls.","limitations":"Fresh-world probabilities: complete-fragment filtering/boosting is not applied without a save, and spawn-restriction thinning is not modelled, so amounts are unrestricted maxima. slot_type is the EntitySlot.Type ordinal the slot mask must contain."}),
    )
}
pub(super) fn probabilities<'a>(
    candidates: &'a [atlas_core::Candidate],
    s: &Slot,
) -> Vec<(&'a atlas_core::Candidate, f64)> {
    atlas_core::spawn_probabilities(candidates, s)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> World {
        let meta:Metadata=serde_json::from_value(json!({"game_id":"subnautica","width":2,"height":2,"world_size":10.,"origin":[-5.,0.,-5.],"biomes":["SafeShallows"],"types":[],"sources":["fixture"],"slot_biomes":{"0":"SafeShallows","1":"ILZCorridor"},"candidates":{"0":[{"entity":1,"count":1,"weight":0.5,"slot":0},{"entity":2,"count":7,"weight":0.5,"slot":0}],"1":[{"entity":4,"count":1,"weight":1.,"slot":0}]}})).unwrap();
        let entity = |tech: &str, kind: Kind, outputs: Vec<(&str, f64)>, unknown: bool| Entity {
            tech: tech.into(),
            name: tech.into(),
            kind,
            outputs: outputs.into_iter().map(|(t, n)| (t.into(), n)).collect(),
            unknown,
            source: json!({"acquisition":"fixture","attack_damage_evidence":{}}),
            random_tech: vec![],
        };
        let entities = vec![
            entity("Copper", Kind::Material, vec![("Copper", 1.)], false),
            entity(
                "LimestoneChunk",
                Kind::Outcrop,
                vec![("Copper", 0.5), ("Titanium", 0.5)],
                false,
            ),
            entity("Peeper", Kind::Fauna, vec![], false),
            entity("Creepvine", Kind::Flora, vec![], true),
            entity(
                "DrillableCopper",
                Kind::Outcrop,
                vec![("Copper", 12.)],
                false,
            ),
        ];
        World {
            game: "subnautica".into(),
            revision: "fixture".into(),
            meta,
            objects: vec![
                Placement {
                    position: [0., 0., 0.],
                    entity: 0,
                    source: 0,
                },
                Placement {
                    position: [0., 0., 0.],
                    entity: 3,
                    source: 0,
                },
            ],
            slots: vec![
                Slot {
                    position: [0., 0., 0.],
                    biome: 0,
                    mask: 1,
                    density: 1.,
                    source: 0,
                },
                Slot {
                    position: [0., -900., 0.],
                    biome: 1,
                    mask: 1,
                    density: 1.,
                    source: 0,
                },
            ],
            object_layers: vec![MapLayer::Surface, MapLayer::Surface],
            slot_layers: vec![MapLayer::Surface, MapLayer::DeepCaves],
            maps: (0..6)
                .map(|l| Map {
                    names: vec![if l == 4 {
                        "Inactive Lava Zone".into()
                    } else {
                        "SafeShallows".into()
                    }],
                    regions: vec![0; 4],
                    heights: vec![if l == 4 { -900. } else { 0. }; 4],
                })
                .collect(),
            entities,
            areas: BTreeMap::new(),
            planning: json!({}),
            solar: json!({}),
            coverage: json!({}),
            crafting: vec![],
            conversions: vec![],
            small_caves: BTreeMap::new(),
            authored_regions: BTreeMap::new(),
            batches: BTreeMap::new(),
        }
    }
    #[test]
    fn full_scan_keeps_competitors_groups_deposits_and_unknown_harvests_distinct() {
        let w = fixture();
        let result = scan(&w, &json!({}), None, &AtomicUsize::new(0));
        let rows = result["rows"].as_array().unwrap();
        let surface = rows
            .iter()
            .find(|r| r["record_type"] == "material" && r["tech"] == "Copper" && r["layer"] == 1)
            .unwrap();
        assert_eq!(surface["expected_total_units"], 1.25);
        let deep = rows
            .iter()
            .find(|r| r["record_type"] == "material" && r["tech"] == "Copper" && r["layer"] == 4)
            .unwrap();
        assert_eq!(deep["expected_total_units"], 12.);
        assert_eq!(deep["biome"], "Inactive Lava Zone");
        let fish = rows
            .iter()
            .find(|r| r["record_type"] == "entity" && r["tech"] == "Peeper")
            .unwrap();
        assert_eq!(fish["expected_spawned_entities"], 3.5);
        let plant = rows
            .iter()
            .find(|r| r["record_type"] == "entity" && r["tech"] == "Creepvine")
            .unwrap();
        assert_eq!(plant["unknown_yield_entities"], 1.);
        assert!(plant["expected_outputs"].as_object().unwrap().is_empty());
        let filtered = scan(
            &w,
            &json!({"category":"mineral","layer":1}),
            None,
            &AtomicUsize::new(0),
        );
        let copper = filtered["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["record_type"] == "material" && r["tech"] == "Copper")
            .unwrap();
        assert_eq!(copper["expected_total_units"], 1.25);
    }
    #[test]
    fn site_radius_uses_depth_and_population_does_not_become_harvest_output() {
        let w = fixture();
        let r = scan(
            &w,
            &json!({}),
            Some(([0., 0., 0.], 10.)),
            &AtomicUsize::new(0),
        );
        assert!(
            !r["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["layer"] == 4)
        );
        let r = scan(
            &w,
            &json!({"include_slots":false}),
            None,
            &AtomicUsize::new(0),
        );
        assert_eq!(
            r["rows"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|r| r["record_type"] == "material")
                .count(),
            1
        );
    }
    #[test]
    fn full_inventory_does_not_stop_after_a_hundred_entities() {
        let mut w = fixture();
        w.slots.clear();
        w.objects = vec![
            Placement {
                position: [0., 0., 0.],
                entity: 0,
                source: 0
            };
            235
        ];
        w.object_layers = vec![MapLayer::Surface; 235];
        let r = scan(&w, &json!({}), None, &AtomicUsize::new(0));
        let copper = r["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["record_type"] == "material")
            .unwrap();
        assert_eq!(copper["expected_total_units"], 235.);
    }
    #[test]
    fn probability_is_not_group_count_and_preserves_empty_outcome() {
        let mut w = fixture();
        w.slots[0].density = 2.;
        let p = probabilities(&w.meta.candidates["0"], &w.slots[0]);
        assert_eq!(p[0].1, 0.25);
        assert_eq!(p[1].1, 0.25);
        assert_eq!(p[1].1 * p[1].0.count as f64, 1.75);
        assert_eq!(1. - p.iter().map(|v| v.1).sum::<f64>(), 0.5);
    }
    #[test]
    fn conversion_queries_are_explicit_and_keep_the_crafting_provenance() {
        let mut w = fixture();
        w.slots.clear();
        w.objects.truncate(1);
        w.conversions.push(Conversion {
            input: "Copper".into(),
            output: "TestRefined".into(),
            ratio: 4.,
            recipe: "fixture-recipe".into(),
        });
        let no = scan(
            &w,
            &json!({"query":"TestRefined"}),
            None,
            &AtomicUsize::new(0),
        );
        assert!(no["rows"].as_array().unwrap().is_empty());
        let yes = scan(
            &w,
            &json!({"query":"TestRefined","include_conversions":true}),
            None,
            &AtomicUsize::new(0),
        );
        let refined = yes["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["record_type"] == "material" && r["tech"] == "TestRefined")
            .unwrap();
        assert_eq!(refined["expected_total_units"], 4.);
        assert_eq!(
            refined["source_breakdown"][0]["recipe_id"],
            "fixture-recipe"
        );
    }
    #[test]
    fn diversity_ranks_known_material_types_without_adding_fish_to_ore() {
        let w = fixture();
        let r = compute(
            &w,
            &json!({"kind":"rank","arguments":{"metric":"diversity"}}),
            &AtomicUsize::new(0),
        )
        .unwrap();
        assert_eq!(r["rows"][0]["known_material_diversity"], 2);
        assert_eq!(r["rows"][0]["known_expected_units_by_tech"]["Copper"], 1.25);
        assert!(r["rows"][0]["known_expected_units_by_tech"]["Peeper"].is_null());
    }
    #[test]
    fn small_cave_assignments_do_not_depend_on_opening_the_gui_layer() {
        let mut w = fixture();
        w.small_caves.insert(
            ([0., -25., 0.].map(f32::to_bits), Some(0)),
            "Shallows Caves".into(),
        );
        let r = w.region([0., -25., 0.], MapLayer::SmallCaves, Some(0));
        assert!(r.resolved);
        assert_eq!(r.name, "Shallows Caves");
        assert_eq!(r.method, "authored_spawn_biome_or_vertical_cave_interval");
    }
    #[test]
    fn missing_cave_region_is_unresolved_instead_of_using_surface() {
        let mut w = fixture();
        w.maps[MapLayer::DeepCaves.index()].regions.fill(u16::MAX);
        let region = w.region([0., -900., 0.], MapLayer::Surface, Some(1));
        assert_eq!(region.layer, MapLayer::DeepCaves);
        assert!(!region.resolved);
        assert_eq!(region.name, "Unresolved");
    }
    #[test]
    fn authored_habitat_overrides_boundary_raster_in_reports() {
        let mut w = fixture();
        w.meta
            .slot_biomes
            .insert("0".into(), "MushroomForest_RockWall".into());
        w.authored_regions
            .insert((MapLayer::Surface, 0), "mushroomForest".into());
        let r = w.region([0., -25., 0.], MapLayer::Surface, Some(0));
        assert_eq!(r.id, "layer1:mushroomforest");
        assert_eq!(r.method, "authored_spawn_biome");
        assert!(!wanted_region(
            &r,
            &json!({"biome":"layer1:safeshallows"}),
            None
        ));
        let names = vec!["twistyBridges".into(), "twistyBridges_Shallow".into()];
        assert_eq!(
            authored_region("TwistyBridges_Shallow_Plants", &names),
            Some(&names[1])
        );
        assert_eq!(authored_region("Unassigned", &names), None);
    }
}
