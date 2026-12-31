//! Bounded access to imported reference data and authored/probabilistic locations.
use super::*;
use atlas_core::display_name;
use std::collections::{BTreeSet, BinaryHeap};
/// Datasets are exactly the registry sections for the active
/// game. No legacy aliases: a pre-v2 dataset is gated, never
/// read as available data.
fn section(dataset: &str) -> Option<&'static crate::import_registry::Part> {
    crate::import_registry::section(dataset).filter(|part| part.supports(game_profile::active()))
}

fn source_for(dataset: &str) -> Option<String> {
    section(dataset).map(|part| part.files.join(", "))
}

/// One bounded JSON file: absent is `None`, present but
/// oversized or malformed is an error naming the file.
fn read_file(root: &std::path::Path, name: &str) -> Result<Option<Value>, String> {
    let path = root.join(name);
    let meta = match std::fs::metadata(&path) {
        Ok(meta) => meta,
        Err(_) => return Ok(None),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    if meta.len() > 64 * 1024 * 1024 {
        return Err(format!("{name} exceeds 64 MiB"));
    }
    serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
        .map(Some)
        .map_err(|e| format!("{name}: {e}"))
}

pub(super) fn read_dataset(
    root: &std::path::Path,
    game: crate::game_profile::Game,
    dataset: &str,
) -> Result<Value, String> {
    use crate::import_registry::{DatasetGate, SectionStatus};
    let Some(part) = crate::import_registry::section(dataset).filter(|p| p.supports(game)) else {
        return Err("Unknown dataset; call atlas_datasets".into());
    };
    match crate::import_registry::dataset_gate(root, game) {
        DatasetGate::Ready => {}
        DatasetGate::Legacy => {
            return Err("Imported data is from an older format; reimport in Basic Setup".into());
        }
        DatasetGate::Future => {
            return Err("Imported data uses a newer format; update Atlas".into());
        }
        DatasetGate::Missing => return Err(format!("Import {dataset} data first")),
        DatasetGate::Repair => {
            return Err("Imported data is incomplete; reimport in Basic Setup".into());
        }
    }
    let statuses = crate::import_registry::section_statuses(root, game);
    let status = statuses
        .get(dataset)
        .map(|state| state.status)
        .unwrap_or(SectionStatus::NotImported);
    if status != SectionStatus::Imported {
        return Err(format!("Import {dataset} data first ({})", status.label()));
    }
    // Single JSON file reads as itself; several files read as an
    // object keyed by filename, binary/directory outputs as
    // bounded metadata, never raw bytes.
    let mut out = serde_json::Map::new();
    for name in &part.files {
        let path = root.join(name);
        if name.ends_with(".json") {
            if let Some(value) = read_file(root, name)? {
                out.insert(name.clone(), value);
            }
        } else if path.is_dir() {
            let mut entries: Vec<String> = std::fs::read_dir(&path)
                .map(|read| {
                    read.flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default();
            entries.sort();
            let total = entries.len();
            entries.truncate(200);
            out.insert(
                name.clone(),
                json!({"directory": name, "files": total, "entries": entries}),
            );
        } else if let Ok(meta) = std::fs::metadata(&path) {
            out.insert(name.clone(), json!({"file": name, "bytes": meta.len()}));
        }
    }
    if part.files.len() == 1
        && let Some(value) = out.remove(&part.files[0])
    {
        return Ok(value);
    }
    if out.is_empty() {
        return Err(format!("Import {dataset} data first"));
    }
    Ok(Value::Object(out))
}

fn read(dataset: &str) -> Result<Value, String> {
    read_dataset(&storage::data_dir(), game_profile::active(), dataset)
}

pub fn datasets() -> Value {
    let game = game_profile::active();
    let root = storage::data_dir();
    let gate = crate::import_registry::dataset_gate(&root, game);
    let statuses = crate::import_registry::section_statuses(&root, game);
    json!({
        "game": game.id(),
        "gate": format!("{gate:?}").to_lowercase(),
        "datasets": crate::import_registry::sections_for(game)
            .iter()
            .map(|part| {
                let status = statuses
                    .get(&part.key)
                    .map(|state| state.status)
                    .unwrap_or(crate::import_registry::SectionStatus::NotImported);
                json!({
                    "id": part.key,
                    "label": part.label,
                    "group": part.group,
                    "source": part.files.join(", "),
                    "status": status.label(),
                    "available": gate == crate::import_registry::DatasetGate::Ready
                        && status == crate::import_registry::SectionStatus::Imported,
                })
            })
            .collect::<Vec<_>>()
    })
}
fn records(v: &Value) -> Vec<(String, &Value)> {
    match v {
        Value::Array(a) => a
            .iter()
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        Value::Object(o) => {
            let mut rows = vec![];
            for (k, v) in o {
                match v {
                    Value::Array(a) => {
                        rows.extend(a.iter().enumerate().map(|(i, v)| (format!("{k}/{i}"), v)))
                    }
                    Value::Object(m) => {
                        rows.extend(m.iter().map(|(id, v)| (format!("{k}/{id}"), v)))
                    }
                    _ => rows.push((k.clone(), v)),
                }
            }
            rows
        }
        _ => vec![("root".into(), v)],
    }
}
pub fn data(args: &Value) -> Result<Value, String> {
    let key = string(args, "dataset")?;
    let value = read(key)?;
    let query = args["query"].as_str().unwrap_or("").to_lowercase();
    let offset = args["offset"].as_u64().unwrap_or(0).min(100000) as usize;
    let exact = args["record"].as_str();
    let rows = records(&value);
    let matching: Vec<_> = rows
        .into_iter()
        .filter(|(path, v)| {
            exact.is_none_or(|id| path == id)
                && (query.is_empty() || format!("{path} {v}").to_lowercase().contains(&query))
        })
        .collect();
    let total = matching.len();
    let rows: Vec<_> = matching
        .into_iter()
        .skip(offset)
        .take(limit(args))
        .map(|(record, value)| json!({"record":record,"value":value}))
        .collect();
    Ok(
        json!({"game":game_profile::active().id(),"dataset":key,"source":source_for(key).unwrap_or_default(),"total":total,"offset":offset,"next_offset":if offset+rows.len()<total{Some(offset+rows.len())}else{None},"records":rows}),
    )
}
pub fn search(args: &Value) -> Result<Value, String> {
    let query = string(args, "query")?.to_lowercase();
    let scope = args["dataset"].as_str().unwrap_or("all");
    if scope != "all" && source_for(scope).is_none() {
        return Err("Unknown dataset".into());
    }
    let mut out = vec![];
    let mut total = 0;
    let mut unavailable = vec![];
    let scoped: Vec<(String, String)> = if scope == "all" {
        crate::import_registry::sections_for(game_profile::active())
            .iter()
            .map(|part| (part.key.clone(), part.files.join(", ")))
            .collect()
    } else {
        vec![(scope.to_owned(), source_for(scope).unwrap_or_default())]
    };
    for (key, file) in &scoped {
        let (key, file) = (key.as_str(), file.as_str());
        let value = match read(key) {
            Ok(v) => v,
            Err(e) => {
                unavailable.push(json!({"dataset":key,"error":e}));
                continue;
            }
        };
        for (record, value) in records(&value) {
            if format!("{record} {value}").to_lowercase().contains(&query) {
                total += 1;
                if out.len() < limit(args) {
                    out.push(json!({"dataset":key,"source":file,"record":record,"value":value}));
                }
            }
        }
    }
    Ok(
        json!({"game":game_profile::active().id(),"total":total,"results":out,"truncated":total>out.len(),"unavailable":unavailable}),
    )
}
struct Hit {
    distance: f32,
    value: Value,
}
impl PartialEq for Hit {
    fn eq(&self, o: &Self) -> bool {
        self.cmp(o) == std::cmp::Ordering::Equal
    }
}
impl Eq for Hit {}
impl PartialOrd for Hit {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Hit {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.distance.total_cmp(&o.distance).then_with(|| {
            self.value["record_id"]
                .as_str()
                .cmp(&o.value["record_id"].as_str())
        })
    }
}
fn keep(heap: &mut BinaryHeap<Hit>, value: Value, distance: f32, n: usize) {
    heap.push(Hit { distance, value });
    if heap.len() > n {
        heap.pop();
    }
}
pub fn locations(app: &DistributionApp, args: &Value) -> Result<Value, String> {
    if app.map_restart {
        return Err("The map import changed; reload Atlas before querying locations".into());
    }
    let atlas = app
        .atlas
        .as_ref()
        .ok_or("Import and load the 2D map first")?;
    let query = string(args, "query")?.to_lowercase();
    let near = args.get("near").map(point).transpose()?.unwrap_or([0.; 3]);
    let biome = args["biome"].as_str().unwrap_or("");
    let revision = super::reports::revision(atlas);
    let mut signature = args.clone();
    signature.as_object_mut().unwrap().remove("cursor");
    let signature = super::reports::hash(&signature.to_string());
    let cursor = args["cursor"]
        .as_str()
        .map(|s| serde_json::from_str::<Value>(s).map_err(|_| "Invalid location cursor"))
        .transpose()?;
    if cursor
        .as_ref()
        .is_some_and(|c| c["revision"] != revision || c["signature"] != signature)
    {
        return Err("Cursor is for another query/game/dataset revision; restart pagination".into());
    }
    let after = cursor
        .as_ref()
        .map(|c| -> Result<(f32, String), String> {
            let bits = c["distance_bits"]
                .as_u64()
                .filter(|n| *n <= u32::MAX as u64)
                .ok_or("Invalid cursor distance")? as u32;
            let d = f32::from_bits(bits);
            if !d.is_finite() {
                return Err("Invalid cursor distance".into());
            }
            Ok((d, string(c, "record_id")?.into()))
        })
        .transpose()?;
    let ids: BTreeSet<_> = atlas
        .meta
        .types
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            format!("{} {} {}", e.tech, e.id, display_name(e))
                .to_lowercase()
                .contains(&query)
        })
        .map(|(i, _)| i)
        .collect();
    let mut heap = BinaryHeap::new();
    let mut total = 0;
    let mut remaining = 0;
    let n = limit(args);
    let mut expected_total = 0.;
    let mut add = |entity: usize,
                   pos: [f32; 3],
                   fixed: bool,
                   expected: f64,
                   source: usize,
                   spawn: Option<u32>,
                   layer: atlas_core::MapLayer,
                   id: String,
                   probability: Option<f64>,
                   group: Option<u32>,
                   slot: Option<usize>| {
        if !pos.iter().all(|p| p.is_finite()) {
            return;
        }
        let depth = (-pos[1]).max(0.) as f64;
        if args["min_depth"].as_f64().is_some_and(|v| depth < v)
            || args["max_depth"].as_f64().is_some_and(|v| depth > v)
        {
            return;
        }
        let region = super::reports::location_region(atlas, pos, layer, spawn);
        if args["layer"].as_u64().is_some_and(|v| region["layer"] != v) {
            return;
        }
        if !biome.is_empty()
            && region["region_id"] != biome
            && !matches_text(region["biome"].as_str().unwrap_or(""), biome)
            && !matches_text(region["spawn_biome"].as_str().unwrap_or(""), biome)
        {
            return;
        }
        total += 1;
        expected_total += expected;
        let distance = (0..3).map(|i| (pos[i] - near[i]).powi(2)).sum::<f32>();
        if after.as_ref().is_some_and(|(d, k)| {
            distance.total_cmp(d).then(id.cmp(k)) != std::cmp::Ordering::Greater
        }) {
            return;
        }
        remaining += 1;
        let e = &atlas.meta.types[entity];
        let mut row = json!({"record_id":id,"tech":e.tech,"name":display_name(e),"prefab_id":e.id,"position_xyz":pos,"depth_metres":depth,"kind":if fixed{"fixed_placement"}else{"possible_spawn_slot"},"fixed_count":if fixed{1}else{0},"expected_count":expected,"selection_probability":probability,"spawn_group_count":group,"slot_index":slot,"distance_metres":distance.sqrt(),"source":if fixed{"objects.bin"}else{"slots.bin + metadata.json/candidates"},"source_batch":atlas.meta.sources.get(source),"slot_biome":spawn,"distance_bits":distance.to_bits()});
        for (k, v) in region.as_object().unwrap() {
            row[k] = v.clone();
        }
        keep(&mut heap, row, distance, n);
    };
    for (i, o) in atlas.objects.iter().enumerate() {
        if ids.contains(&o.entity) {
            add(
                o.entity,
                o.position,
                true,
                1.,
                o.source,
                None,
                *atlas
                    .object_layers
                    .get(i)
                    .unwrap_or(&atlas_core::MapLayer::Surface),
                atlas_core::assets::object_key(i),
                None,
                None,
                None,
            );
        }
    }
    if args["include_slots"].as_bool().unwrap_or(true) {
        for (i, s) in atlas.slots.iter().enumerate() {
            if let Some(c) = atlas.meta.candidates.get(&s.biome.to_string()) {
                if !c.iter().any(|c| ids.contains(&c.entity)) {
                    continue;
                }
                for (j, (c, p)) in super::reports::probabilities(c, s).into_iter().enumerate() {
                    if ids.contains(&c.entity) {
                        add(
                            c.entity,
                            s.position,
                            false,
                            p * c.count as f64,
                            s.source,
                            Some(s.biome),
                            *atlas
                                .slot_layers
                                .get(i)
                                .unwrap_or(&atlas_core::MapLayer::Surface),
                            format!("{}:{j}", atlas_core::assets::slot_key(i)),
                            Some(p),
                            Some(c.count),
                            Some(i),
                        );
                    }
                }
            }
        }
    }
    let mut hits = heap.into_vec();
    hits.sort();
    let next = if remaining > n {
        hits.last().map(|h|json!({"revision":revision,"signature":signature,"distance_bits":h.distance.to_bits(),"record_id":h.value["record_id"]}).to_string())
    } else {
        None
    };
    let rows: Vec<_> = hits
        .into_iter()
        .map(|mut h| {
            h.value.as_object_mut().unwrap().remove("distance_bits");
            h.value
        })
        .collect();
    Ok(
        json!({"game":game_profile::active().id(),"dataset_revision":revision,"query":query,"near":near,"total":total,"returned":rows.len(),"expected_entity_count_full_query":expected_total,"truncated":remaining>n,"next_cursor":next,"locations":rows,"limitations":"Static installed-game evidence. expected_count is probability times group size, NOT a percentage. Biome attribution prefers authored spawn habitats, with layer-aware raster fallback; it is not an exact 3D biome probe. Keep query arguments identical when passing a cursor."}),
    )
}
pub fn biomes(app: &DistributionApp, args: &Value) -> Result<Value, String> {
    if app.map_restart {
        return Err("The map import changed. Reload Atlas before querying current biomes.".into());
    }
    let atlas = app.atlas.as_ref().ok_or("Load a map first")?;
    let query = args["query"].as_str().unwrap_or("").to_lowercase();
    let mut counts = vec![0usize; atlas.meta.biomes.len()];
    let mut first = vec![None; counts.len()];
    for (i, b) in atlas.map_biomes.iter().enumerate() {
        let b = *b as usize;
        if b < counts.len() {
            counts[b] += 1;
            if first[b].is_none() {
                first[b] = Some(i)
            }
        }
    }
    let step = atlas.meta.world_size / atlas.meta.width as f32;
    let rows: Vec<_> = atlas
        .meta
        .biomes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches_text(n, &query))
        .map(|(i, name)| {
            let point = first[i].map(|p| {
                [
                    atlas.meta.origin[0] + (p % atlas.meta.width) as f32 * step,
                    atlas.meta.origin[2] + atlas.meta.world_size
                        - (p / atlas.meta.width) as f32 * step,
                ]
            });
            json!({"id":i,"name":name,"raster_cells":counts[i],"sample_xz":point})
        })
        .collect();
    Ok(
        json!({"game":game_profile::active().id(),"source":"metadata.json + biomes.bin","biomes":rows,"layers":atlas.maps.iter().enumerate().filter_map(|(i,_)|atlas_core::MapLayer::from_index(i).map(|layer|json!({"id":layer.index(),"name":atlas.meta.layer_name(layer)}))).collect::<Vec<_>>(),"regions":atlas.maps.iter().enumerate().filter_map(|(i,m)|atlas_core::MapLayer::from_index(i).map(|layer|(layer,m))).flat_map(|(layer,m)|m.names.iter().filter(|name|matches_text(name,&query)).map(move|name|json!({"id":format!("layer{}:{}",layer.index(),super::reports::norm(name)),"name":name,"layer":layer.index(),"layer_name":atlas.meta.layer_name(layer),"attribution_method":"layer_region_raster"}))).collect::<Vec<_>>(),"spawn_biomes":atlas.meta.slot_biomes.iter().filter(|(_,name)|matches_text(name,&query)).map(|(id,name)|json!({"id":id,"name":name})).collect::<Vec<_>>(),"limitations":"Raster biome boundaries are horizontal samples. Use location/temperature tools and inspect the chosen site; this does not validate base support or collision."}),
    )
}
pub fn crafting(args: &Value) -> Result<Value, String> {
    use crate::crafting_model::{Catalog, Plan};
    let value = read("recipes")?;
    let catalog = Catalog::parse(&value.to_string())?;
    let selected: std::collections::BTreeMap<String, u64> =
        serde_json::from_value(args["items"].clone())
            .map_err(|_| "items must map recipe IDs to positive quantities".to_string())?;
    if selected.is_empty()
        || selected.len() > 100
        || selected.values().any(|q| *q == 0 || *q > 100000)
    {
        return Err("Provide 1–100 recipes with quantities 1–100000".into());
    }
    let stock: std::collections::BTreeMap<String, u64> =
        serde_json::from_value(args.get("inventory").cloned().unwrap_or(json!({})))
            .map_err(|_| "Invalid inventory".to_string())?;
    let plan = Plan {
        selected,
        gathered: Default::default(),
    };
    let nodes = catalog.with_inventory(&plan, &stock)?;
    fn node(n: &crate::crafting_model::Node, c: &Catalog) -> Value {
        json!({"id":n.id,"name":c.items.get(&n.id).map(|i|i.name.as_str()),"quantity":n.quantity,"batches":n.batches,"children":n.children.iter().map(|n|node(n,c)).collect::<Vec<_>>()})
    }
    Ok(
        json!({"game":game_profile::active().id(),"source":"recipes.json","trees":nodes.iter().map(|n|node(n,&catalog)).collect::<Vec<_>>(),"materials_by_step":catalog.remaining_levels(&nodes),"raw_materials":Catalog::totals(&nodes)}),
    )
}

pub fn temperature(args: &Value) -> Result<Value, String> {
    let value = read("temperature-rules")?;
    let data: crate::planning::Data = serde_json::from_value(value).map_err(|e| e.to_string())?;
    let biome = string(args, "biome")?;
    let base = data.base_temperature(biome).ok_or(
        "No imported water temperature rule for that biome; use its exact atlas_biomes name",
    )?;
    let depth = args["depth"].as_f64().ok_or("Missing depth")? as f32;
    let time = args["time"].as_f64().ok_or("Missing time")? as f32;
    Ok(
        json!({"game":game_profile::active().id(),"source":"temperature-rules.json/temperature","biome":biome,"depth":depth,"day_cycle_fraction":time,"temperature_celsius":data.adjusted_temperature(base,depth,time),"limitations":"Imported biome, depth and time-of-day water temperature model. Local heat areas and Perlin variation are not modelled, biome matching is by name prefix so a parent biome may be assigned, and this is not a live reading near thermal sources."}),
    )
}

fn matches_text(text: &str, query: &str) -> bool {
    if text.to_lowercase().contains(&query.to_lowercase()) {
        return true;
    }
    let normalize = |s: &str| {
        s.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    };
    normalize(text).contains(&normalize(query))
}

/// Reuse the map/site estimator's recovered yields, and the actual recipe graph.
/// This is not an exhaustive loot simulator: absent extraction stays unknown.
pub fn resource_sources(app: &DistributionApp, args: &Value) -> Result<Value, String> {
    let query = string(args, "query")?;
    let mut names = std::collections::BTreeMap::<String, String>::new();
    if let Ok(value) = read("blueprint-rules")
        && let Some(table) = value["names"].as_object()
    {
        for (k, v) in table {
            if let Some(name) = v.as_str() {
                names.insert(k.clone(), name.into());
            }
        }
    }
    let mut result = vec![];
    let mut total = 0;
    if let Some(atlas) = app.atlas.as_ref().filter(|_| !app.map_restart) {
        for entity in &atlas.meta.types {
            let info = &atlas.tech_info["by_entity"][&entity.id];
            if let Some(yields) = crate::resource_estimates::from_info(info, &names) {
                let outputs: std::collections::BTreeMap<_, _> = yields
                    .outputs
                    .into_iter()
                    .filter(|(tech, _)| {
                        matches_text(tech, query)
                            || names.get(tech).is_some_and(|n| matches_text(n, query))
                    })
                    .collect();
                if !outputs.is_empty() {
                    total += 1;
                    if result.len() < limit(args) {
                        result.push(json!({"kind":"harvest_source","source_tech":entity.tech,"source_name":display_name(entity),"source_prefab_id":entity.id,"expected_outputs":outputs,"provenance":format!("tech-info.json/by_entity/{}",entity.id)}));
                    }
                }
            }
        }
    }
    if let Ok(value) = read("recipes") {
        let catalog = crate::crafting_model::Catalog::parse(&value.to_string())?;
        for item in catalog.items.values().filter(|i| {
            !i.legacy
                && !i.ingredients.is_empty()
                && (matches_text(&i.tech_type, query) || matches_text(&i.name, query))
        }) {
            total += 1;
            if result.len() < limit(args) {
                result.push(json!({"kind":"crafting_source","output_tech":item.tech_type,"output_name":item.name,"output_count":item.output,"recipe_id":item.id,"ingredients":item.ingredients.iter().map(|ingredient|json!({"recipe_id":ingredient.item,"quantity":ingredient.quantity,"tech":catalog.items.get(&ingredient.item).map(|i|i.tech_type.as_str()),"name":catalog.items.get(&ingredient.item).map(|i|i.name.as_str())})).collect::<Vec<_>>(),"provenance":format!("recipes.json/{}",item.id)}));
            }
        }
    }
    Ok(
        json!({"game":game_profile::active().id(),"query":query,"total":total,"sources":result,"truncated":total>result.len(),"map_reload_required":app.map_restart,"limitations":"Only recovered harvest/drop rules and non-legacy crafting recipes are included. Missing loot rules remain unknown. Expected yield is not a guaranteed individual drop. Locate returned source TechTypes or prefab IDs with atlas_find_locations."}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_reference_records_keep_source_paths() {
        let v = json!({"entries":[{"id":"a"}],"names":{"Peeper":"Peeper"}});
        let r = records(&v);
        assert_eq!(r[0].0, "entries/0");
        assert_eq!(r[1].0, "names/Peeper");
    }
    #[test]
    fn registry_datasets_are_v2_gated_without_aliases() {
        let root = std::env::temp_dir().join(format!("atlas-mcp-split-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let game = crate::game_profile::Game::Subnautica;
        // Legacy flat file alone: gated, never read.
        std::fs::write(
            root.join("temperature-rules.json"),
            r#"{"schema_version":1,"temperature":{"biomes":{}}}"#,
        )
        .unwrap();
        assert!(read_dataset(&root, game, "temperature-rules").is_err());
        // Minimal v2 dataset with an imported section.
        std::fs::write(
            root.join("manifest.json"),
            r#"{"format_version":2,"game_id":"subnautica","dataset_id":"test","source_fingerprint":"abc","created_unix":1}"#,
        )
        .unwrap();
        let section_dir = root.join("sections/temperature-rules");
        std::fs::create_dir_all(&section_dir).unwrap();
        let body = r#"{"schema_version":1,"temperature":{"biomes":{"SafeShallows":{}}}}"#;
        std::fs::write(section_dir.join("temperature-rules.json"), body).unwrap();
        std::fs::write(root.join("temperature-rules.json"), body).unwrap();
        std::fs::write(
            section_dir.join("section.json"),
            format!(
                r#"{{"format_version":2,"section":"temperature-rules","game_id":"subnautica","generation":"g","script":"s","fingerprint":"f","code_fingerprint":"{}","source_fingerprint":"abc","files":[{{"path":"temperature-rules.json","bytes":{},"files":1,"sha256":"{}"}}],"bytes":{},"completed_unix":2}}"#,
                crate::import_registry::section_code_fingerprint("temperature-rules")
                    .unwrap(),
                body.len(),
                crate::import_registry::owned_file_sha256(
                    &section_dir.join("temperature-rules.json")
                )
                .unwrap(),
                body.len()
            ),
        )
        .unwrap();
        let temperature = read_dataset(&root, game, "temperature-rules").unwrap();
        assert!(
            temperature["temperature"]["biomes"]
                .get("SafeShallows")
                .is_some()
        );
        // Legacy aliases and unknown datasets error.
        assert!(read_dataset(&root, game, "planning").is_err());
        assert!(read_dataset(&root, game, "food-rules").is_err());
        assert!(read_dataset(&root, game, "nope").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn equidistant_locations_have_stable_record_id_order() {
        let mut h = BinaryHeap::new();
        for id in ["slot:3", "object:2", "object:1"] {
            keep(&mut h, json!({"record_id":id}), 4., 2);
        }
        let mut rows = h.into_vec();
        rows.sort();
        assert_eq!(rows[0].value["record_id"], "object:1");
        assert_eq!(rows[1].value["record_id"], "object:2");
    }
    #[test]
    fn nearest_hits_are_bounded_and_sorted() {
        let mut h = BinaryHeap::new();
        for n in [9, 2, 6, 1] {
            keep(&mut h, json!(n), n as f32, 2)
        }
        let mut values = h.into_vec();
        values.sort();
        assert_eq!(
            values.iter().map(|h| h.value.clone()).collect::<Vec<_>>(),
            vec![json!(1), json!(2)]
        );
    }
}
