//! Switch only terrain datasets; object catalogues and user selections remain shared.
//!
//! The root is a composed view: Terrain Grids, Terrain Mesh and
//! Terrain Textures are each optional. With no grids, placeholder
//! views keep every layer index valid while grid features stay off.
use crate::{Atlas, MapLayer, Metadata, classify_layer, egui, maps};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

impl Atlas {
    /// Validate and construct a replacement before changing the currently displayed map.
    /// Profile metadata must describe the same world and catalogue as the core import.
    pub fn select_map_profile(&mut self, ctx: &egui::Context, root: &Path) -> Result<(), String> {
        if self.activate_cached_map_profile(ctx, root) {
            return Ok(());
        }
        let prepared = prepare_map_profile(
            root.to_path_buf(),
            self.meta.clone(),
            self.batches.clone(),
            self.objects.clone(),
            self.slots.clone(),
        )?;
        self.install_map_profile(ctx, prepared);
        Ok(())
    }

    pub(crate) fn install_map_profile(
        &mut self,
        ctx: &egui::Context,
        prepared: PreparedMapProfile,
    ) {
        let PreparedMapProfile {
            root,
            source_stamp,
            width,
            height,
            biomes,
            caves,
            views,
            crater,
            object_layers,
            slot_layers,
            grids_available,
            mesh_available,
            terrain_textures_available,
        } = prepared;
        let mut profile_meta = self.meta.clone();
        profile_meta.width = width;
        profile_meta.height = height;
        let views: Vec<_> = views
            .into_iter()
            .map(|view| view.upload(ctx, &profile_meta))
            .collect();
        let incoming = CachedMapProfile {
            root,
            source_stamp,
            width,
            height,
            biomes,
            caves,
            maps: views,
            crater,
            object_layers,
            slot_layers,
            grids_available,
            mesh_available,
            terrain_textures_available,
        };
        let current = self.take_map_profile();
        self.profile_cache = (current.root != incoming.root
            && current.source_stamp.is_some()
            && current.estimated_bytes() <= PROFILE_CACHE_LIMIT)
            .then_some(current);
        self.apply_map_profile(ctx, incoming);
    }

    pub(crate) fn activate_cached_map_profile(&mut self, ctx: &egui::Context, root: &Path) -> bool {
        if self.map_data_root == root {
            return false;
        }
        if !self.profile_cache.as_ref().is_some_and(|profile| {
            profile.root == root
                && profile
                    .source_stamp
                    .as_ref()
                    .is_some_and(|stamp| profile_source_stamp(root).as_ref() == Some(stamp))
        }) {
            if self
                .profile_cache
                .as_ref()
                .is_some_and(|profile| profile.root == root)
            {
                self.profile_cache = None;
            }
            return false;
        }
        let cached = self
            .profile_cache
            .take()
            .expect("Matched map profile cache");
        let current = self.take_map_profile();
        self.profile_cache = (current.root != cached.root
            && current.source_stamp.is_some()
            && current.estimated_bytes() <= PROFILE_CACHE_LIMIT)
            .then_some(current);
        self.apply_map_profile(ctx, cached);
        true
    }

    pub(crate) fn clear_profile_cache(&mut self) {
        self.profile_cache = None;
    }

    fn take_map_profile(&mut self) -> CachedMapProfile {
        let maps = self.maps.drain(..).take(MapLayer::MAJOR.len()).collect();
        CachedMapProfile {
            root: self.map_data_root.clone(),
            source_stamp: profile_source_stamp(&self.map_data_root),
            width: self.meta.width,
            height: self.meta.height,
            biomes: std::mem::take(&mut self.map_biomes),
            caves: std::mem::take(&mut self.cave_intervals),
            maps,
            crater: std::mem::take(&mut self.crater_lines),
            object_layers: std::mem::take(&mut self.object_layers),
            slot_layers: std::mem::take(&mut self.slot_layers),
            grids_available: self.grids_available,
            mesh_available: self.mesh_available,
            terrain_textures_available: self.terrain_textures_available,
        }
    }

    fn apply_map_profile(&mut self, ctx: &egui::Context, profile: CachedMapProfile) {
        let CachedMapProfile {
            root,
            source_stamp: _,
            width,
            height,
            biomes,
            caves,
            mut maps,
            crater,
            object_layers,
            slot_layers,
            grids_available,
            mesh_available,
            terrain_textures_available,
        } = profile;
        self.grids_available = grids_available;
        self.mesh_available = mesh_available;
        self.terrain_textures_available = terrain_textures_available;
        if !grids_available {
            self.layer = MapLayer::Surface;
            self.biome_step = MapLayer::Surface;
            self.small_caves = false;
        }
        if !terrain_textures_available {
            self.terrain_colours = false;
        }
        self.meta.width = width;
        self.meta.height = height;
        maps.push(caves.view(ctx, &self.meta, &self.batches, self.cave_height));
        if grids_available && self.layer == MapLayer::SmallCaves {
            maps.push(caves.small_view(ctx, &self.meta, &self.batches, self.cave_step));
        }
        self.import_tiles = None;
        self.height_slice_cells = None;
        self.world_edge_cells = None;
        self.map_biomes = biomes;
        self.trim_texture = None;
        // Island and mesh-depth state belong to the previous
        // profile; the incoming surface view contains the island
        // and its sidecar is rediscovered for the new root.
        self.alternate_surface = None;
        self.surface_has_island = true;
        self.floating_island_bounds = None;
        self.mesh_sidecar = None;
        self.mesh_status = crate::mesh_depth::Status::Missing;
        self.clear_mesh_depth_cache();
        // Biome polygons belong to the previous profile's grid.
        self.clear_biome_mesh_cache();
        self.map_data_root = root;
        self.maps = maps;
        self.cave_intervals = caves;
        self.crater_lines = crater;
        self.object_layers = object_layers;
        self.slot_layers = slot_layers;
        if let Some(save) = &self.save {
            self.save_object_layers = save["map_objects"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| self.saved_layer(crate::saved_position(v), None))
                .collect();
            self.save_slot_layers = save["slots"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| {
                    let tag = v["biome"]
                        .as_u64()
                        .and_then(|b| self.meta.slot_biomes.get(&b.to_string()));
                    self.saved_layer(crate::saved_position(v), tag.map(String::as_str))
                })
                .collect();
        }
        self.reset_map_selection();
    }
}

const PROFILE_CACHE_LIMIT: usize = 128 * 1024 * 1024;
pub(crate) struct CachedMapProfile {
    root: PathBuf,
    source_stamp: Option<Vec<FileStamp>>,
    width: usize,
    height: usize,
    biomes: Vec<u8>,
    caves: maps::CaveIntervals,
    maps: Vec<maps::MapView>,
    crater: Vec<[[f32; 2]; 2]>,
    object_layers: Vec<MapLayer>,
    slot_layers: Vec<MapLayer>,
    grids_available: bool,
    mesh_available: bool,
    terrain_textures_available: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct FileStamp {
    name: String,
    length: u64,
    modified: SystemTime,
}
impl CachedMapProfile {
    fn estimated_bytes(&self) -> usize {
        self.biomes
            .capacity()
            .saturating_add(self.caves.estimated_bytes())
            .saturating_add(
                self.maps
                    .iter()
                    .map(maps::MapView::estimated_bytes)
                    .fold(0usize, usize::saturating_add),
            )
            .saturating_add(
                self.crater
                    .capacity()
                    .saturating_mul(std::mem::size_of::<[[f32; 2]; 2]>()),
            )
            .saturating_add(
                self.object_layers
                    .capacity()
                    .saturating_add(self.slot_layers.capacity())
                    .saturating_mul(std::mem::size_of::<MapLayer>()),
            )
    }
}

pub(crate) struct PreparedMapProfile {
    root: PathBuf,
    source_stamp: Option<Vec<FileStamp>>,
    width: usize,
    height: usize,
    biomes: Vec<u8>,
    caves: maps::CaveIntervals,
    views: Vec<maps::PreparedView>,
    crater: Vec<[[f32; 2]; 2]>,
    object_layers: Vec<MapLayer>,
    slot_layers: Vec<MapLayer>,
    grids_available: bool,
    mesh_available: bool,
    terrain_textures_available: bool,
}
impl PreparedMapProfile {
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

/// Placeholder grid side. Small enough to build instantly, large
/// enough that every layer view, cave view and raster helper keeps
/// its usual shape with no Terrain Grids selected.
pub(crate) const PLACEHOLDER_SIDE: usize = 64;

/// Synthetic empty grids: NaN heights, void biome, no cave
/// intervals. Built through the normal profile loader so layer
/// views match real grids exactly in shape. `src/maps.rs` has no
/// placeholder constructor, hence the temporary files.
#[allow(clippy::type_complexity)] // placeholder tuple mirrors prepared view parts
pub(crate) fn placeholder_prepared(
    core_meta: &Metadata,
    batches: &BTreeMap<[i32; 3], String>,
) -> Result<
    (
        usize,
        usize,
        Vec<u8>,
        maps::CaveIntervals,
        Vec<maps::PreparedView>,
    ),
    String,
> {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let side = PLACEHOLDER_SIDE;
    let pixels = side * side;
    let mut meta = core_meta.clone();
    meta.width = side;
    meta.height = side;
    let void = meta
        .biomes
        .iter()
        .position(|name| name == meta.capabilities().void_biome)
        .unwrap_or(0) as u8;
    let biomes = vec![void; pixels];
    let root = std::env::temp_dir().join(format!(
        "atlas-placeholder-grids-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let build = || -> Result<_, String> {
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let nan = vec![f32::NAN; pixels]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        for name in [
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            std::fs::write(root.join(name), &nan).map_err(|e| e.to_string())?;
        }
        std::fs::write(root.join("biomes.bin"), &biomes).map_err(|e| e.to_string())?;
        std::fs::write(
            root.join("cave-interval-offsets.bin"),
            vec![0u8; (pixels + 1) * 4],
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(root.join("cave-intervals.bin"), []).map_err(|e| e.to_string())?;
        std::fs::write(root.join("small-cave-groups.bin"), []).map_err(|e| e.to_string())?;
        std::fs::write(
            root.join("small-cave-surface-groups.bin"),
            vec![0u8; pixels],
        )
        .map_err(|e| e.to_string())?;
        let caves = maps::CaveIntervals::load_from(&root, &meta)?;
        let views = maps::prepare_profile(&meta, batches, &caves, &biomes, &root)?;
        Ok((side, side, biomes.clone(), caves, views))
    };
    let result = build();
    let _ = std::fs::remove_dir_all(&root);
    result
}

/// Whether a composed view carries a complete Terrain Grids set.
pub(crate) fn grids_present(root: &Path) -> bool {
    atlas_core::assets::GRID_FILES
        .iter()
        .all(|name| root.join(name).is_file())
}

pub(crate) fn prepare_map_profile(
    root: PathBuf,
    core_meta: Metadata,
    batches: BTreeMap<[i32; 3], String>,
    objects: Vec<atlas_core::Placement>,
    slots: Vec<atlas_core::Slot>,
) -> Result<PreparedMapProfile, String> {
    let before = profile_source_stamp(&root);
    let grid_count = atlas_core::assets::GRID_FILES
        .iter()
        .filter(|name| root.join(name).is_file())
        .count();
    // Mesh-only and empty composed views link core metadata and
    // biomes.bin alone; that is no grids, not a partial grid set.
    let lone_biomes = grid_count == 1 && root.join("biomes.bin").is_file();
    if grid_count != 0 && !lone_biomes && grid_count != atlas_core::assets::GRID_FILES.len() {
        return Err("Incomplete Terrain Grids".into());
    }
    let grids_available = grid_count == atlas_core::assets::GRID_FILES.len();
    let mesh_available = root.join("mesh3d/terrain.bin").is_file();
    let terrain_textures_available = crate::terrain_colours::available(&root);
    // Composed metadata is the grid artifact's when grids are
    // selected; mesh-only and empty views may carry core metadata
    // (zero grid dimensions) or none at all.
    let meta: Metadata = match std::fs::read(root.join("metadata.json")) {
        Ok(metadata) => {
            if metadata.len() > 64 * 1024 * 1024 {
                return Err("Map metadata is too large".into());
            }
            let meta: Metadata = serde_json::from_slice(&metadata)
                .map_err(|e| format!("Invalid map metadata: {e}"))?;
            if grids_available {
                Metadata::merged_grid_metadata(&core_meta, &meta)?
            } else {
                // Mesh-only and empty views carry core metadata,
                // whose grid dimensions may be zero. Validate the
                // same identity/catalogue-prefix rule without
                // treating those dimensions as a grid.
                let mut identity = meta;
                identity.width = identity.width.max(1);
                identity.height = identity.height.max(1);
                Metadata::merged_grid_metadata(&core_meta, &identity)?;
                core_meta.clone()
            }
        }
        Err(_) if !grids_available => core_meta.clone(),
        Err(e) => return Err(format!("Cannot read map metadata: {e}")),
    };
    let (width, height, biomes, caves, views, crater) = if grids_available {
        let pixels = meta
            .width
            .checked_mul(meta.height)
            .filter(|n| *n > 0 && *n <= 4096 * 4096)
            .ok_or("Unsupported map dimensions")?;
        let biomes = std::fs::read(root.join("biomes.bin"))
            .map_err(|e| format!("Cannot read biome grid: {e}"))?;
        if biomes.len() != pixels || biomes.iter().any(|b| *b as usize >= meta.biomes.len()) {
            return Err("Invalid biome grid".into());
        }
        let caves = maps::CaveIntervals::load_from(&root, &meta)?;
        let views = maps::prepare_profile(&meta, &batches, &caves, &biomes, &root)?;
        let crater = maps::crater_outline_from(&meta, &biomes);
        (meta.width, meta.height, biomes, caves, views, crater)
    } else {
        let (width, height, biomes, caves, views) = placeholder_prepared(&core_meta, &batches)?;
        (width, height, biomes, caves, views, Vec::new())
    };
    let mut classify_meta = meta.clone();
    classify_meta.width = width;
    classify_meta.height = height;
    let classify = |position, tag: Option<&str>| {
        let layer = classify_layer(&classify_meta, &batches, position, tag);
        if grids_available
            && layer == MapLayer::Surface
            && caves.small_group(&classify_meta, position, tag).is_some()
        {
            MapLayer::SmallCaves
        } else {
            layer
        }
    };
    let object_layers = objects.iter().map(|p| classify(p.position, None)).collect();
    let slot_layers = slots
        .iter()
        .map(|s| {
            classify(
                s.position,
                classify_meta
                    .slot_biomes
                    .get(&s.biome.to_string())
                    .map(String::as_str),
            )
        })
        .collect();
    let after = profile_source_stamp(&root);
    if before.is_some() && after != before {
        return Err("Map import changed while it was loading".into());
    }
    Ok(PreparedMapProfile {
        root,
        source_stamp: after,
        width,
        height,
        biomes,
        caves,
        views,
        crater,
        object_layers,
        slot_layers,
        grids_available,
        mesh_available,
        terrain_textures_available,
    })
}

fn profile_source_stamp(root: &Path) -> Option<Vec<FileStamp>> {
    // Every file is optional in a composed view. Symlinks are
    // followed: composed views link artifact files, and the stamp
    // must change when a different artifact is linked in.
    let names = [
        "metadata.json",
        "biomes.bin",
        "depth-islands.bin",
        "depth-surface.bin",
        "depth-jellyshroom.bin",
        "depth-lost-river.bin",
        "depth-ilz.bin",
        "depth-lava-lakes.bin",
        "cave-interval-offsets.bin",
        "cave-intervals.bin",
        "small-cave-groups.bin",
        "small-cave-surface-groups.bin",
        "small-cave-surface-ceilings.bin",
        "profile.json",
        "mesh3d/index.json",
        "mesh3d/terrain.bin",
        "terrain-colours/index.json",
        "terrain-colours/material-sampling-index.json",
        "mesh-depth/manifest.json",
    ];
    let mut stamps = Vec::with_capacity(names.len());
    for name in names {
        if let Ok(metadata) = std::fs::metadata(root.join(name)) {
            if !metadata.is_file() {
                return None;
            }
            stamps.push(FileStamp {
                name: name.into(),
                length: metadata.len(),
                modified: metadata.modified().ok()?,
            });
        }
    }
    Some(stamps)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_cache_source_stamp_changes_when_source_data_changes() {
        let root =
            std::env::temp_dir().join(format!("atlas-map-profile-stamp-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        for name in [
            "metadata.json",
            "biomes.bin",
            "depth-islands.bin",
            "depth-surface.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "cave-interval-offsets.bin",
            "cave-intervals.bin",
            "small-cave-groups.bin",
            "small-cave-surface-groups.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            std::fs::write(root.join(name), [0]).unwrap();
        }
        let before = profile_source_stamp(&root).unwrap();
        std::fs::write(root.join("biomes.bin"), [0, 1]).unwrap();
        let after = profile_source_stamp(&root).unwrap();
        assert_ne!(before, after);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn mesh_only_and_empty_views_prepare_with_placeholder_grids() {
        let meta: Metadata = serde_json::from_value(serde_json::json!({
            "width": 0, "height": 0, "world_size": 4096.0,
            "origin": [-2048.0, 0.0, -2048.0],
            "biomes": ["void", "safeShallows"],
            "types": [], "sources": [], "slot_biomes": {}, "candidates": {}
        }))
        .unwrap();
        let root =
            std::env::temp_dir().join(format!("atlas-mesh-only-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        std::fs::write(root.join("mesh3d/terrain.bin"), b"mesh").unwrap();
        let prepared =
            prepare_map_profile(root.clone(), meta.clone(), BTreeMap::new(), vec![], vec![])
                .unwrap();
        assert!(!prepared.grids_available);
        assert!(prepared.mesh_available);
        assert!(!prepared.terrain_textures_available);
        assert_eq!(
            (prepared.width, prepared.height),
            (PLACEHOLDER_SIDE, PLACEHOLDER_SIDE)
        );
        assert_eq!(prepared.views.len(), MapLayer::MAJOR.len());
        assert!(prepared.crater.is_empty());
        // Neither grids nor mesh also prepares.
        std::fs::remove_dir_all(root.join("mesh3d")).unwrap();
        let prepared =
            prepare_map_profile(root.clone(), meta, BTreeMap::new(), vec![], vec![]).unwrap();
        assert!(!prepared.grids_available);
        assert!(!prepared.mesh_available);
        // A partial grid set fails closed.
        std::fs::write(root.join("depth-surface.bin"), [0]).unwrap();
        assert!(
            prepare_map_profile(
                root.clone(),
                serde_json::from_value(serde_json::json!({
                    "width": 0, "height": 0, "world_size": 4096.0,
                    "origin": [-2048.0, 0.0, -2048.0],
                    "biomes": ["void"], "types": [], "sources": [],
                    "slot_biomes": {}, "candidates": {}
                }))
                .unwrap(),
                BTreeMap::new(),
                vec![],
                vec![]
            )
            .is_err()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    #[cfg_attr(
        not(feature = "game-data-tests"),
        ignore = "requires ATLAS_TEST_DATA game data"
    )]
    fn profile_switch_preserves_catalogue_and_checked_selections() {
        if !atlas_core::assets::test_ready() {
            return;
        }
        let ctx = egui::Context::default();
        let mut atlas = Atlas::from_context(&ctx);
        let root =
            std::env::temp_dir().join(format!("atlas-switch-profile-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut metadata: serde_json::Value =
            serde_json::from_str(atlas_core::assets::text("metadata.json")).unwrap();
        metadata["width"] = 4.into();
        metadata["height"] = 4.into();
        std::fs::write(root.join("metadata.json"), metadata.to_string()).unwrap();
        let biome_id = (atlas.meta.biomes.len() - 1) as u8;
        let biomes = vec![biome_id; 16];
        std::fs::write(root.join("biomes.bin"), &biomes).unwrap();
        std::fs::write(root.join("cave-interval-offsets.bin"), vec![0; 17 * 4]).unwrap();
        std::fs::write(root.join("cave-intervals.bin"), []).unwrap();
        std::fs::write(root.join("small-cave-groups.bin"), []).unwrap();
        std::fs::write(root.join("small-cave-surface-groups.bin"), vec![0; 16]).unwrap();
        let empty = vec![f32::NAN; 16]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        let surface = vec![-20f32; 16]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        for name in [
            "depth-islands.bin",
            "depth-jellyshroom.bin",
            "depth-lost-river.bin",
            "depth-ilz.bin",
            "depth-lava-lakes.bin",
            "small-cave-surface-ceilings.bin",
        ] {
            std::fs::write(root.join(name), &empty).unwrap();
        }
        std::fs::write(root.join("depth-surface.bin"), &surface).unwrap();
        let ids: Vec<_> = atlas.meta.types.iter().map(|t| t.id.clone()).collect();
        let objects: Vec<_> = atlas
            .objects
            .iter()
            .map(|o| (o.position, o.entity, o.source))
            .collect();
        let slots: Vec<_> = atlas
            .slots
            .iter()
            .map(|s| (s.position, s.biome, s.mask, s.source))
            .collect();
        atlas.selected.insert(0);
        atlas.selected_loaded_types.insert("retained-type".into());
        atlas.filters.selected.insert("retained-filter".into());
        let selected = atlas.selected.clone();
        let loaded = atlas.selected_loaded_types.clone();
        let filters = atlas.filters.selected.clone();
        let before_dimensions = (atlas.meta.width, atlas.meta.height);
        atlas.select_map_profile(&ctx, &root).unwrap();
        assert_ne!(before_dimensions, (4, 4));
        assert_eq!((atlas.meta.width, atlas.meta.height), (4, 4));
        assert_eq!(atlas.map_biomes, biomes);
        assert_eq!(atlas.map_data_root, root);
        assert_eq!(atlas.maps.len(), 7);
        assert_eq!(atlas.selected, selected);
        assert_eq!(atlas.selected_loaded_types, loaded);
        assert_eq!(atlas.filters.selected, filters);
        assert_eq!(
            atlas
                .meta
                .types
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>(),
            ids
        );
        assert_eq!(
            atlas
                .objects
                .iter()
                .map(|o| (o.position, o.entity, o.source))
                .collect::<Vec<_>>(),
            objects
        );
        assert_eq!(
            atlas
                .slots
                .iter()
                .map(|s| (s.position, s.biome, s.mask, s.source))
                .collect::<Vec<_>>(),
            slots
        );
        // A mismatched catalogue fails before replacing the active terrain.
        metadata["types"][0]["id"] = "different-catalogue".into();
        std::fs::write(root.join("metadata.json"), metadata.to_string()).unwrap();
        assert!(atlas.select_map_profile(&ctx, &root).is_err());
        assert_eq!(atlas.map_data_root, root);
        assert_eq!(atlas.map_biomes, biomes);
        std::fs::remove_dir_all(root).unwrap();
    }
}
