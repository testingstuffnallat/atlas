//! Map grid definitions shared by the desktop map and the web map,
//! so both draw the same boundaries at the same phase.
//!
//! Batch and chunk sizes are explicit references, not imported
//! metadata: no imported file records them. They are the strides
//! Atlas already relies on elsewhere (`batch_at` classification and
//! the seam welder's tile coordinates), documented in
//! `docs/TARGETED_RULES.md`. Everything else here is derived from
//! imported data: cave batch cells from `cave-batches.json` and
//! import tile bounds from `mesh3d/index.json`.
//!
//! There is deliberately no LOD grid definition: terrain LOD loads
//! detail tiles by distance and budget around the camera, so it has
//! no fixed lattice to draw. Both maps show that toggle disabled
//! with an explanation instead of faking one.

use atlas_core::{CaveBatch, Metadata, Slot};
use std::collections::BTreeMap;

/// Source batch stride in metres. Batch indices count from the
/// imported world origin, matching `batch_at`.
pub(crate) const BATCH_GRID_SIZE: f32 = 160.0;
/// Mini2 chunk stride in metres, from the `Chunk-x-y-z` tile keys.
/// Chunk indices count from world zero; imported data carries the
/// stride only through those keys, with no recorded phase.
pub(crate) const CHUNK_GRID_SIZE: f32 = 128.0;
/// Fixed coordinate grid spacing in metres, aligned to world zero
/// so labels are round world coordinates at every zoom.
pub(crate) const COORDINATE_GRID_SIZE: f32 = 500.0;
/// Cell size for the derived optional grids. Cells count from the
/// imported world origin, like source batches, so desktop and web
/// aggregate exactly the same samples and slots.
pub(crate) const OPTIONAL_GRID_SIZE: f32 = 128.0;
/// Vertical band size for the Height Slice Grid.
pub(crate) const HEIGHT_SLICE_BAND: f32 = 100.0;

/// Which map grids are shown. All default off, matching the
/// previous single Grid toggle, and none are persisted, also
/// matching previous behaviour.
#[derive(Clone, Copy, Default)]
pub(crate) struct MapGrids {
    pub(crate) grid: bool,
    pub(crate) batch: bool,
    pub(crate) coordinate: bool,
    pub(crate) chunk: bool,
    pub(crate) import_tile: bool,
    pub(crate) cave_batch: bool,
    pub(crate) height_slice: bool,
    pub(crate) scanner_coverage: bool,
    pub(crate) spawn_density: bool,
    pub(crate) world_edge: bool,
}

/// Grid line positions along one axis: every `size` metres starting
/// at `phase`, clipped to `min..=max`.
pub(crate) fn grid_lines(min: f32, max: f32, size: f32, phase: f32) -> Vec<f32> {
    if !min.is_finite() || !max.is_finite() || !size.is_finite() || size <= 0.0 || max < min {
        return Vec::new();
    }
    let first = phase + ((min - phase) / size).ceil() * size;
    let count = ((max - first) / size).floor();
    if !(0.0..=100_000.0).contains(&count) {
        return Vec::new();
    }
    (0..=count as usize)
        .map(|index| first + index as f32 * size)
        .collect()
}

/// Index of the batch or chunk cell containing `value`, counting
/// from `phase`. Labels use this so a line's label names the cell
/// that starts at that line.
pub(crate) fn grid_index(value: f32, size: f32, phase: f32) -> i32 {
    ((value - phase) / size).round() as i32
}

/// One cave-classified batch cell projected to the map plane.
/// Cells sharing an X/Z column at different heights merge into one
/// rectangle; the first authored biome and layer win the label.
#[derive(Clone)]
pub(crate) struct CaveBatchCell {
    pub(crate) batch_x: i32,
    pub(crate) batch_z: i32,
    pub(crate) biome: String,
    pub(crate) layer: Option<String>,
}

pub(crate) fn cave_batch_cells(batches: &[CaveBatch]) -> Vec<CaveBatchCell> {
    let mut cells: BTreeMap<[i32; 2], CaveBatchCell> = BTreeMap::new();
    for batch in batches {
        // Empty biome is the normal authored state for batches with
        // no cave classification; only classified cells are drawn.
        if batch.biome.is_empty() && batch.layer.is_none() {
            continue;
        }
        cells
            .entry([batch.batch[0], batch.batch[2]])
            .or_insert_with(|| CaveBatchCell {
                batch_x: batch.batch[0],
                batch_z: batch.batch[2],
                biome: batch.biome.clone(),
                layer: batch.layer.clone(),
            });
    }
    cells.into_values().collect()
}

/// World X/Z rectangle of one batch cell.
pub(crate) fn batch_cell_rect(meta: &Metadata, batch_x: i32, batch_z: i32) -> [f32; 4] {
    let min_x = meta.origin[0] + batch_x as f32 * BATCH_GRID_SIZE;
    let min_z = meta.origin[2] + batch_z as f32 * BATCH_GRID_SIZE;
    [
        min_x,
        min_z,
        min_x + BATCH_GRID_SIZE,
        min_z + BATCH_GRID_SIZE,
    ]
}

/// One imported detail tile's footprint from `mesh3d/index.json`.
/// Bounds are the tile geometry bounds the importer recorded, so
/// rectangles can be smaller than a full batch or chunk cell where
/// the terrain in that cell does not reach its edges.
#[derive(Clone)]
pub(crate) struct ImportTile {
    pub(crate) key: String,
    /// [min_x, min_z, max_x, max_z] in world metres.
    pub(crate) bounds: [f32; 4],
}

/// Parse import tile footprints, rejecting anything malformed
/// rather than drawing partial or invented tiles. Returns None
/// when the index is absent or invalid, which both maps surface
/// as the Import Tile Grid being unavailable.
pub(crate) fn parse_import_tiles(bytes: &[u8]) -> Option<Vec<ImportTile>> {
    #[derive(serde::Deserialize)]
    struct Index {
        version: u32,
        #[serde(default)]
        tiles: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        key: String,
        bounds: [f32; 6],
    }
    if bytes.len() > 32 * 1024 * 1024 {
        return None;
    }
    let index: Index = serde_json::from_slice(bytes).ok()?;
    if index.version != 1 || index.tiles.is_empty() || index.tiles.len() > 100_000 {
        return None;
    }
    let mut tiles = Vec::with_capacity(index.tiles.len());
    for entry in index.tiles {
        if entry.key.is_empty()
            || entry.key.len() > 128
            || entry.bounds.iter().any(|value| !value.is_finite())
            || entry.bounds[0] > entry.bounds[3]
            || entry.bounds[2] > entry.bounds[5]
        {
            return None;
        }
        tiles.push(ImportTile {
            key: entry.key,
            bounds: [
                entry.bounds[0],
                entry.bounds[2],
                entry.bounds[3],
                entry.bounds[5],
            ],
        });
    }
    Some(tiles)
}

/// One derived optional-grid cell. `value` is grid-specific: the
/// dominant height-band start, a scanner overlap count, an eligible
/// spawn-slot count, or a void fraction. `share` is the fraction of
/// raster samples in the dominant height band and is zero for the
/// other grids.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DerivedGridCell {
    pub(crate) bounds: [f32; 4],
    pub(crate) value: f32,
    pub(crate) share: f32,
}

fn optional_grid_shape(meta: &Metadata) -> Option<(usize, usize)> {
    if !meta.world_size.is_finite() || meta.world_size <= 0.0 {
        return None;
    }
    let side = (meta.world_size / OPTIONAL_GRID_SIZE).ceil();
    if !(1.0..=1024.0).contains(&side) {
        return None;
    }
    Some((side as usize, side as usize))
}

fn optional_cell_bounds(meta: &Metadata, column: usize, row: usize) -> [f32; 4] {
    let min_x = meta.origin[0] + column as f32 * OPTIONAL_GRID_SIZE;
    let min_z = meta.origin[2] + row as f32 * OPTIONAL_GRID_SIZE;
    [
        min_x,
        min_z,
        (min_x + OPTIONAL_GRID_SIZE).min(meta.origin[0] + meta.world_size),
        (min_z + OPTIONAL_GRID_SIZE).min(meta.origin[2] + meta.world_size),
    ]
}

fn raster_cell(meta: &Metadata, x: usize, y: usize, columns: usize, rows: usize) -> usize {
    let column = ((x as f32 + 0.5) * meta.world_size / meta.width as f32 / OPTIONAL_GRID_SIZE)
        .floor()
        .clamp(0.0, (columns - 1) as f32) as usize;
    let row = ((y as f32 + 0.5) * meta.world_size / meta.height as f32 / OPTIONAL_GRID_SIZE)
        .floor()
        .clamp(0.0, (rows - 1) as f32) as usize;
    row * columns + column
}

/// Height Slice Grid cells: for each 128 m cell, the 100 m surface
/// height band containing the most non-void raster samples. This is
/// a dominant band, not an average, so a cell split between a deep
/// channel and a plateau reports the band most of its surface is in.
/// Returns None when the surface raster does not match metadata or
/// contains no usable non-void heights.
pub(crate) fn height_slice_cells(
    meta: &Metadata,
    biomes: &[u8],
    heights: &[f32],
) -> Option<Vec<DerivedGridCell>> {
    let (columns, rows) = optional_grid_shape(meta)?;
    let samples = meta.width.checked_mul(meta.height)?;
    if meta.width == 0 || meta.height == 0 || biomes.len() != samples || heights.len() != samples {
        return None;
    }
    let mut bands: Vec<Vec<(i32, u32)>> = vec![Vec::new(); columns * rows];
    let mut totals = vec![0u32; columns * rows];
    for y in 0..meta.height {
        for x in 0..meta.width {
            let index = y * meta.width + x;
            let height = heights[index];
            let void = meta
                .biomes
                .get(biomes[index] as usize)
                .is_some_and(|name| crate::maps::void_biome(name));
            if !height.is_finite() || void {
                continue;
            }
            let cell = raster_cell(meta, x, y, columns, rows);
            let band = (height / HEIGHT_SLICE_BAND).floor() as i32;
            totals[cell] += 1;
            if let Some((_, count)) = bands[cell].iter_mut().find(|(value, _)| *value == band) {
                *count += 1;
            } else {
                bands[cell].push((band, 1));
            }
        }
    }
    let cells: Vec<_> = bands
        .into_iter()
        .enumerate()
        .filter_map(|(cell, bands)| {
            let total = totals[cell];
            let (band, count) = bands.into_iter().max_by_key(|(_, count)| *count)?;
            Some(DerivedGridCell {
                bounds: optional_cell_bounds(meta, cell % columns, cell / columns),
                value: band as f32 * HEIGHT_SLICE_BAND,
                share: count as f32 / total as f32,
            })
        })
        .collect();
    (!cells.is_empty()).then_some(cells)
}

/// World Edge/Void Grid cells: the fraction of each 128 m cell whose
/// imported biome is a void/world-edge biome. Only cells containing
/// some void are returned. Returns None when the biome raster does
/// not match metadata or names no void biome, so both maps can
/// disable the toggle instead of drawing an invented edge.
pub(crate) fn world_edge_cells(meta: &Metadata, biomes: &[u8]) -> Option<Vec<DerivedGridCell>> {
    let (columns, rows) = optional_grid_shape(meta)?;
    let samples = meta.width.checked_mul(meta.height)?;
    if meta.width == 0
        || meta.height == 0
        || biomes.len() != samples
        || !meta.biomes.iter().any(|name| crate::maps::void_biome(name))
    {
        return None;
    }
    let mut void = vec![0u32; columns * rows];
    let mut totals = vec![0u32; columns * rows];
    for y in 0..meta.height {
        for x in 0..meta.width {
            let index = y * meta.width + x;
            let cell = raster_cell(meta, x, y, columns, rows);
            totals[cell] += 1;
            if meta
                .biomes
                .get(biomes[index] as usize)
                .is_some_and(|name| crate::maps::void_biome(name))
            {
                void[cell] += 1;
            }
        }
    }
    Some(
        void.into_iter()
            .enumerate()
            .filter(|(_, count)| *count > 0)
            .map(|(cell, count)| DerivedGridCell {
                bounds: optional_cell_bounds(meta, cell % columns, cell / columns),
                value: count as f32 / totals[cell] as f32,
                share: 0.0,
            })
            .collect(),
    )
}

/// Spawn Slot Density Grid cells: eligible imported spawn slots per
/// 128 m cell. Slots with non-positive density cannot spawn and are
/// excluded; object filters and layer selection do not change the
/// count, so the grid describes the import rather than the current
/// selection.
pub(crate) fn spawn_density_cells(meta: &Metadata, slots: &[Slot]) -> Vec<DerivedGridCell> {
    let Some((columns, rows)) = optional_grid_shape(meta) else {
        return Vec::new();
    };
    let mut counts = vec![0u32; columns * rows];
    for slot in slots {
        if !slot.density.is_finite() || slot.density <= 0.0 {
            continue;
        }
        let column = ((slot.position[0] - meta.origin[0]) / OPTIONAL_GRID_SIZE).floor();
        let row = ((slot.position[2] - meta.origin[2]) / OPTIONAL_GRID_SIZE).floor();
        if column < 0.0 || row < 0.0 || column >= columns as f32 || row >= rows as f32 {
            continue;
        }
        counts[row as usize * columns + column as usize] += 1;
    }
    counts
        .into_iter()
        .enumerate()
        .filter(|(_, count)| *count > 0)
        .map(|(cell, count)| DerivedGridCell {
            bounds: optional_cell_bounds(meta, cell % columns, cell / columns),
            value: count as f32,
            share: 0.0,
        })
        .collect()
}

/// Scanner Coverage Grid cells: how many placed scanners' horizontal
/// range discs cover each 128 m cell centre. This is the map-plane
/// projection of scanner range; actual scanner coverage is a sphere,
/// so a target above or below the scanner can be out of range even
/// inside a covered cell.
pub(crate) fn scanner_coverage_cells(
    meta: &Metadata,
    circles: &[([f32; 2], f32)],
) -> Vec<DerivedGridCell> {
    let Some((columns, rows)) = optional_grid_shape(meta) else {
        return Vec::new();
    };
    let mut cells = Vec::new();
    for row in 0..rows {
        for column in 0..columns {
            let bounds = optional_cell_bounds(meta, column, row);
            let centre = [(bounds[0] + bounds[2]) / 2.0, (bounds[1] + bounds[3]) / 2.0];
            let count = circles
                .iter()
                .filter(|(position, range)| {
                    range.is_finite()
                        && *range > 0.0
                        && (centre[0] - position[0]).powi(2) + (centre[1] - position[1]).powi(2)
                            <= range * range
                })
                .count();
            if count > 0 {
                cells.push(DerivedGridCell {
                    bounds,
                    value: count as f32,
                    share: 0.0,
                });
            }
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_lines_respect_phase_and_bounds() {
        assert_eq!(
            grid_lines(-2048.0, 2048.0, BATCH_GRID_SIZE, -2048.0)
                .first()
                .copied(),
            Some(-2048.0)
        );
        let chunk = grid_lines(-2048.0, 2048.0, CHUNK_GRID_SIZE, 0.0);
        assert_eq!(chunk.len(), 33);
        assert!(chunk.contains(&0.0));
        assert_eq!(grid_index(160.0, BATCH_GRID_SIZE, -2048.0), 14);
        assert!(grid_lines(0.0, 10.0, 0.0, 0.0).is_empty());
    }

    #[test]
    fn cave_cells_skip_unclassified_and_merge_columns() {
        let batches = vec![
            CaveBatch {
                batch: [1, 0, 2],
                biome: String::new(),
                layer: None,
            },
            CaveBatch {
                batch: [3, -2, 4],
                biome: "JellyshroomCaves".into(),
                layer: Some("jellyshroom".into()),
            },
            CaveBatch {
                batch: [3, -1, 4],
                biome: "JellyshroomCaves".into(),
                layer: Some("jellyshroom".into()),
            },
        ];
        let cells = cave_batch_cells(&batches);
        assert_eq!(cells.len(), 1);
        assert_eq!((cells[0].batch_x, cells[0].batch_z), (3, 4));
    }

    #[test]
    fn import_tiles_parse_bounds_and_reject_bad_indexes() {
        let good =
            br#"{"version":1,"tiles":[{"key":"batch-1-2-3","bounds":[-100,-50,-200,60,10,40]}]}"#;
        let tiles = parse_import_tiles(good).unwrap();
        assert_eq!(tiles[0].key, "batch-1-2-3");
        assert_eq!(tiles[0].bounds, [-100.0, -200.0, 60.0, 40.0]);
        assert!(parse_import_tiles(br#"{"version":2,"tiles":[]}"#).is_none());
        assert!(parse_import_tiles(b"nope").is_none());
    }
    fn synthetic_meta() -> Metadata {
        Metadata {
            game_id: "subnautica".into(),
            layers: Vec::new(),
            layer_names: Vec::new(),
            small_cave_names: Vec::new(),
            width: 4,
            height: 4,
            world_size: 256.0,
            origin: [-128.0, 0.0, -128.0],
            biomes: vec!["safeShallows".into(), "void".into()],
            types: Vec::new(),
            sources: Vec::new(),
            slot_biomes: BTreeMap::new(),
            candidates: BTreeMap::new(),
        }
    }

    #[test]
    fn derived_grids_use_imported_samples_and_slots() {
        let meta = synthetic_meta();
        let mut biomes = vec![0; 16];
        biomes[0] = 1;
        biomes[1] = 1;
        let mut heights = vec![-250.0; 16];
        heights[2] = -50.0;
        heights[3] = -50.0;
        heights[0] = -900.0;
        let height = height_slice_cells(&meta, &biomes, &heights).unwrap();
        assert_eq!(height.len(), 4);
        assert_eq!(height[0].value, -300.0);
        assert!(height[0].share > 0.5);
        let edge = world_edge_cells(&meta, &biomes).unwrap();
        assert_eq!(edge.len(), 1);
        assert_eq!(edge[0].value, 0.5);
        let slots = vec![
            Slot {
                position: [-100.0, -10.0, -100.0],
                biome: 0,
                mask: 1,
                density: 1.0,
                source: 0,
            },
            Slot {
                position: [-90.0, -10.0, -90.0],
                biome: 0,
                mask: 1,
                density: 0.0,
                source: 0,
            },
            Slot {
                position: [100.0, -10.0, 100.0],
                biome: 0,
                mask: 1,
                density: 1.0,
                source: 0,
            },
        ];
        let density = spawn_density_cells(&meta, &slots);
        assert_eq!(density.len(), 2);
        assert!(density.iter().all(|cell| cell.value == 1.0));
        let scanner = scanner_coverage_cells(&meta, &[([-64.0, -64.0], 10.0)]);
        assert_eq!(scanner.len(), 1);
        assert_eq!(scanner[0].value, 1.0);
        assert!(world_edge_cells(&meta, &[0; 3]).is_none());
    }
}
