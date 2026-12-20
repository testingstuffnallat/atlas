//! Switch only terrain datasets; object catalogues and user selections remain shared.
use crate::{Atlas, MapLayer, Metadata, classify_layer, egui, maps};
use std::path::Path;

impl Atlas {
    /// Validate and construct a replacement before changing the currently displayed map.
    /// Profile metadata must describe the same world and catalogue as the core import.
    pub fn select_map_profile(&mut self, ctx: &egui::Context, root: &Path) -> Result<(), String> {
        let metadata = std::fs::read(root.join("metadata.json"))
            .map_err(|e| format!("Cannot read map metadata: {e}"))?;
        if metadata.len() > 64 * 1024 * 1024 {
            return Err("Map metadata is too large".into());
        }
        let meta: Metadata =
            serde_json::from_slice(&metadata).map_err(|e| format!("Invalid map metadata: {e}"))?;
        let pixels = meta
            .width
            .checked_mul(meta.height)
            .filter(|n| *n > 0 && *n <= 4096 * 4096)
            .ok_or("Unsupported map dimensions")?;
        if meta.game() != self.meta.game()
            || meta.origin != self.meta.origin
            || meta.world_size != self.meta.world_size
            || meta.biomes != self.meta.biomes
            || meta.types.len() != self.meta.types.len()
            || meta
                .types
                .iter()
                .zip(&self.meta.types)
                .any(|(a, b)| a.id != b.id)
        {
            return Err("This map import belongs to different game data".into());
        }
        let biomes = std::fs::read(root.join("biomes.bin"))
            .map_err(|e| format!("Cannot read biome grid: {e}"))?;
        if biomes.len() != pixels || biomes.iter().any(|b| *b as usize >= meta.biomes.len()) {
            return Err("Invalid biome grid".into());
        }
        let caves = maps::CaveIntervals::load_from(root, &meta)?;
        let mut views = maps::load_profile(ctx, &meta, &self.batches, &caves, &biomes, root)?;
        views.push(caves.view(ctx, &meta, &self.batches, self.cave_height));
        if self.layer == MapLayer::SmallCaves {
            views.push(caves.small_view(ctx, &meta, &self.batches, self.cave_step));
        }
        let crater = maps::crater_outline_from(&meta, &biomes);
        let classify = |position, tag: Option<&str>| {
            let layer = classify_layer(&meta, &self.batches, position, tag);
            if layer == MapLayer::Surface && caves.small_group(&meta, position, tag).is_some() {
                MapLayer::SmallCaves
            } else {
                layer
            }
        };
        let object_layers = self
            .objects
            .iter()
            .map(|p| classify(p.position, None))
            .collect();
        let slot_layers = self
            .slots
            .iter()
            .map(|s| {
                classify(
                    s.position,
                    meta.slot_biomes
                        .get(&s.biome.to_string())
                        .map(String::as_str),
                )
            })
            .collect();
        self.meta.width = meta.width;
        self.meta.height = meta.height;
        self.map_biomes = biomes;
        self.trim_texture = None;
        self.map_data_root = root.to_path_buf();
        self.maps = views;
        self.cave_intervals = caves;
        self.refresh_biome_filter(ctx);
        self.crater_lines_smooth = crate::maps::smooth_segments(&crater);
        self.crater_lines = crater;
        self.object_layers = object_layers;
        self.slot_layers = slot_layers;
        // Reclassify save positions without rebuilding inventories or clearing checked types.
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
