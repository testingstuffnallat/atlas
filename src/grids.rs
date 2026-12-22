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
/// Chunk indices count from the imported world origin, matching the
/// seam welder's tile coordinates (`origin + index * stride`).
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

/// Identical scanner discs grouped by exact position/range bits,
/// with the number of scanners sharing each disc.
type ScannerDiscGroups = BTreeMap<(u64, u64, u64), (([f64; 2], f64), usize)>;

/// Which map grids are shown. All default off and none are
/// persisted, so each launch starts with a clean map.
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

impl MapGrids {
    /// Any grid besides the adaptive Grid is on. PNG export only
    /// draws its own fixed gridlines, so it uses this to warn that
    /// the other grids will not be in the exported image.
    pub(crate) fn any_besides_grid(&self) -> bool {
        self.batch
            || self.coordinate
            || self.chunk
            || self.import_tile
            || self.cave_batch
            || self.height_slice
            || self.scanner_coverage
            || self.spawn_density
            || self.world_edge
    }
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
/// dominant height-band start, the number of scanners reaching the
/// cell, an eligible spawn-slot count, or a void fraction. `share`
/// is the fraction of raster samples in the dominant height band,
/// or for Scanner Coverage the fraction of the cell covered by at
/// least one scanner disc. It is zero for the other grids.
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

/// Cheap availability checks for the derived grids, so the Grids
/// section can disable a grid upfront without deriving every cell
/// first. Each mirrors its derivation's emptiness exactly: same
/// shape and length guards, then the first usable sample or slot
/// settles it.
pub(crate) fn height_slice_available(meta: &Metadata, biomes: &[u8], heights: &[f32]) -> bool {
    if optional_grid_shape(meta).is_none() {
        return false;
    }
    let Some(samples) = meta.width.checked_mul(meta.height) else {
        return false;
    };
    if meta.width == 0 || meta.height == 0 || biomes.len() != samples || heights.len() != samples {
        return false;
    }
    biomes.iter().zip(heights).any(|(biome, height)| {
        height.is_finite()
            && !meta
                .biomes
                .get(*biome as usize)
                .is_some_and(|name| crate::maps::void_biome(name))
    })
}

pub(crate) fn world_edge_available(meta: &Metadata, biomes: &[u8]) -> bool {
    if optional_grid_shape(meta).is_none() {
        return false;
    }
    let Some(samples) = meta.width.checked_mul(meta.height) else {
        return false;
    };
    if meta.width == 0
        || meta.height == 0
        || biomes.len() != samples
        || !meta.biomes.iter().any(|name| crate::maps::void_biome(name))
    {
        return false;
    }
    biomes.iter().any(|biome| {
        meta.biomes
            .get(*biome as usize)
            .is_some_and(|name| crate::maps::void_biome(name))
    })
}

pub(crate) fn spawn_density_available(meta: &Metadata, slots: &[Slot]) -> bool {
    let Some((columns, rows)) = optional_grid_shape(meta) else {
        return false;
    };
    slots.iter().any(|slot| {
        if !slot.density.is_finite() || slot.density <= 0.0 {
            return false;
        }
        let column = ((slot.position[0] - meta.origin[0]) / OPTIONAL_GRID_SIZE).floor();
        let row = ((slot.position[2] - meta.origin[2]) / OPTIONAL_GRID_SIZE).floor();
        column >= 0.0 && row >= 0.0 && column < columns as f32 && row < rows as f32
    })
}

/// Height Slice Grid cells: for each Atlas-derived 128 m cell, the
/// 100 m surface height band containing the most non-void raster
/// samples in that cell. This is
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

/// World Edge/Void Grid cells: the fraction of raster samples in
/// each Atlas-derived 128 m cell whose imported biome is a
/// void/world-edge biome. Only cells containing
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
/// Atlas-derived 128 m cell, as a count rather than an area-normalised
/// density. Slots with non-positive density cannot spawn and are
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

/// Scanner Coverage Grid cells: every 128 m cell a placed
/// scanner's horizontal range disc reaches, not only cells whose
/// centre is covered. `value` counts scanners reaching the cell
/// with positive-area overlap. `share` is the fraction of the cell
/// covered by at least one disc, so partial edge cells are not
/// presented as fully covered. This is the map-plane projection
/// of scanner range; actual scanner coverage is a sphere, so a
/// target above or below the scanner can be out of range even
/// inside the shaded disc.
pub(crate) fn scanner_coverage_cells(
    meta: &Metadata,
    circles: &[([f32; 2], f32)],
) -> Vec<DerivedGridCell> {
    let Some((columns, rows)) = optional_grid_shape(meta) else {
        return Vec::new();
    };
    // Dedupe identical discs globally, retaining multiplicity for
    // the reaching-scanner count. A stack of scanners at one base
    // then costs one disc of geometry, not one per scanner.
    let mut unique: ScannerDiscGroups = BTreeMap::new();
    for (position, range) in circles {
        if !position.iter().all(|value| value.is_finite()) || !range.is_finite() || *range <= 0.0 {
            continue;
        }
        let key = (
            position[0].to_bits() as u64,
            position[1].to_bits() as u64,
            range.to_bits() as u64,
        );
        unique
            .entry(key)
            .or_insert((([position[0] as f64, position[1] as f64], *range as f64), 0))
            .1 += 1;
    }
    let valid: Vec<(([f64; 2], f64), usize)> = unique.into_values().collect();
    // Index only cells each disc can reach. The previous centre
    // test scanned every cell for every scanner and then filled
    // whole cells, which both missed slivers at the disc edge and
    // overstated coverage beyond it.
    let mut reaching: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (index, ((position, range), _)) in valid.iter().enumerate() {
        let first_column = ((position[0] - range - meta.origin[0] as f64)
            / OPTIONAL_GRID_SIZE as f64)
            .floor()
            .clamp(0.0, (columns - 1) as f64) as usize;
        let last_column = ((position[0] + range - meta.origin[0] as f64)
            / OPTIONAL_GRID_SIZE as f64)
            .floor()
            .clamp(0.0, (columns - 1) as f64) as usize;
        let first_row = ((position[1] - range - meta.origin[2] as f64) / OPTIONAL_GRID_SIZE as f64)
            .floor()
            .clamp(0.0, (rows - 1) as f64) as usize;
        let last_row = ((position[1] + range - meta.origin[2] as f64) / OPTIONAL_GRID_SIZE as f64)
            .floor()
            .clamp(0.0, (rows - 1) as f64) as usize;
        for row in first_row..=last_row {
            for column in first_column..=last_column {
                let bounds = optional_cell_bounds(meta, column, row);
                if circle_reaches_rect(*position, *range, bounds) {
                    reaching
                        .entry(row * columns + column)
                        .or_default()
                        .push(index);
                }
            }
        }
    }
    reaching
        .into_iter()
        .filter_map(|(cell, indices)| {
            let bounds = optional_cell_bounds(meta, cell % columns, cell / columns);
            let relevant: Vec<_> = indices.iter().map(|index| valid[*index].0).collect();
            let share = scanner_union_share(bounds, &relevant);
            (share > 0.0).then_some(DerivedGridCell {
                bounds,
                value: indices.iter().map(|index| valid[*index].1).sum::<usize>() as f32,
                share,
            })
        })
        .collect()
}

/// Label for a Scanner Coverage cell: scanners reaching the cell,
/// then the percentage of the cell covered by at least one disc.
/// Tiny and near-full partial cells keep their partial nature
/// instead of rounding to a misleading 0% or 100%.
pub(crate) fn scanner_coverage_label(cell: &DerivedGridCell) -> String {
    let percent = if cell.share >= 1.0 {
        "100%".to_owned()
    } else if cell.share >= 0.995 {
        ">99%".to_owned()
    } else if cell.share < 0.005 {
        "<1%".to_owned()
    } else {
        format!("{:.0}%", cell.share * 100.0)
    };
    format!("{:.0}, {percent}", cell.value)
}

fn circle_reaches_rect(position: [f64; 2], range: f64, bounds: [f32; 4]) -> bool {
    let closest_x = position[0].clamp(bounds[0] as f64, bounds[2] as f64);
    let closest_z = position[1].clamp(bounds[1] as f64, bounds[3] as f64);
    let distance_squared = (position[0] - closest_x).powi(2) + (position[1] - closest_z).powi(2);
    // Strict inequality: a tangent touch has zero covered area and
    // should not create a labelled cell.
    distance_squared < range * range
}

/// Fraction of `bounds` covered by the union of `circles`.
/// Overlapping discs are counted once. The covered vertical span
/// is integrated across the cell with adaptive Simpson, split at
/// disc edges and horizontal cell-edge crossings where the span
/// changes shape.
fn scanner_union_share(bounds: [f32; 4], circles: &[([f64; 2], f64)]) -> f32 {
    let bounds = bounds.map(|value| value as f64);
    let width = bounds[2] - bounds[0];
    let height = bounds[3] - bounds[1];
    if width <= 0.0 || height <= 0.0 || circles.is_empty() {
        return 0.0;
    }
    // Identical or contained discs cannot change the union. This
    // keeps a stack of scanners at one base from making the area
    // calculation quadratic in the stack size; their count is
    // still reported separately in the cell value.
    let mut sorted = circles.to_vec();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut union_circles: Vec<([f64; 2], f64)> = Vec::new();
    for circle in sorted {
        let contained = union_circles.iter().any(|(position, range)| {
            // Equal-radius distinct discs cannot contain one
            // another; identical discs were deduped before here.
            if *range <= circle.1 + 1e-9 {
                return false;
            }
            let distance =
                ((circle.0[0] - position[0]).powi(2) + (circle.0[1] - position[1]).powi(2)).sqrt();
            distance + circle.1 <= *range + 1e-9
        });
        if !contained {
            union_circles.push(circle);
        }
    }
    if union_circles.iter().any(|(position, range)| {
        [
            [bounds[0], bounds[1]],
            [bounds[0], bounds[3]],
            [bounds[2], bounds[1]],
            [bounds[2], bounds[3]],
        ]
        .iter()
        .all(|corner| {
            (corner[0] - position[0]).powi(2) + (corner[1] - position[1]).powi(2) <= range * range
        })
    }) {
        return 1.0;
    }

    let covered_span = |x: f64| {
        let mut intervals: Vec<(f64, f64)> = union_circles
            .iter()
            .filter_map(|(position, range)| {
                let dx = x - position[0];
                let remaining = range * range - dx * dx;
                (remaining > 0.0).then(|| {
                    let dz = remaining.sqrt();
                    (
                        (position[1] - dz).max(bounds[1]),
                        (position[1] + dz).min(bounds[3]),
                    )
                })
            })
            .filter(|(start, end)| end > start)
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut total = 0.0;
        let mut current: Option<(f64, f64)> = None;
        for interval in intervals {
            match current {
                Some((start, end)) if interval.0 <= end => {
                    current = Some((start, end.max(interval.1)));
                }
                Some((start, end)) => {
                    total += end - start;
                    current = Some(interval);
                }
                None => current = Some(interval),
            }
        }
        if let Some((start, end)) = current {
            total += end - start;
        }
        total
    };

    let mut breakpoints = vec![bounds[0], bounds[2]];
    // With many large discs, breakpointing every disc edge makes
    // integration quadratic in scanner count for no visible gain:
    // adaptive Simpson over the cell still resolves the covered
    // span to the tolerance below. Small discs keep breakpoints
    // so narrow slivers cannot be missed between sample points.
    let breakpoint_circles: &[([f64; 2], f64)] =
        if union_circles.len() <= 32 || union_circles.iter().all(|(_, range)| *range < width) {
            &union_circles
        } else {
            &[]
        };
    for (position, range) in breakpoint_circles {
        for x in [position[0] - range, position[0] + range] {
            if x > bounds[0] && x < bounds[2] {
                breakpoints.push(x);
            }
        }
        for z in [bounds[1], bounds[3]] {
            let remaining = range * range - (z - position[1]).powi(2);
            if remaining > 0.0 {
                for x in [
                    position[0] - remaining.sqrt(),
                    position[0] + remaining.sqrt(),
                ] {
                    if x > bounds[0] && x < bounds[2] {
                        breakpoints.push(x);
                    }
                }
            }
        }
    }
    breakpoints.sort_by(|a, b| a.total_cmp(b));
    breakpoints.dedup_by(|a, b| (*a - *b).abs() < 1e-9);

    fn adaptive_simpson(
        function: &dyn Fn(f64) -> f64,
        start: f64,
        end: f64,
        tolerance: f64,
        depth: usize,
    ) -> f64 {
        let middle = (start + end) / 2.0;
        let whole =
            (end - start) / 6.0 * (function(start) + 4.0 * function(middle) + function(end));
        let left = (middle - start) / 6.0
            * (function(start) + 4.0 * function((start + middle) / 2.0) + function(middle));
        let right = (end - middle) / 6.0
            * (function(middle) + 4.0 * function((middle + end) / 2.0) + function(end));
        if depth == 0 || (left + right - whole).abs() <= 15.0 * tolerance {
            left + right + (left + right - whole) / 15.0
        } else {
            adaptive_simpson(function, start, middle, tolerance / 2.0, depth - 1)
                + adaptive_simpson(function, middle, end, tolerance / 2.0, depth - 1)
        }
    }

    let area = breakpoints
        .windows(2)
        .map(|pair| {
            adaptive_simpson(
                &covered_span,
                pair[0],
                pair[1],
                (pair[1] - pair[0]) * height * 1e-7,
                14,
            )
        })
        .sum::<f64>();
    (area / (width * height)).clamp(0.0, 1.0) as f32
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
        let chunk = grid_lines(-2048.0, 2048.0, CHUNK_GRID_SIZE, -2048.0);
        assert_eq!(chunk.len(), 33);
        assert!(chunk.contains(&0.0));
        // Chunk labels name tile-key indices from the imported
        // origin, not world-zero indices: at origin -2048 the line
        // through world zero starts chunk 16, not chunk 0.
        assert_eq!(grid_index(0.0, CHUNK_GRID_SIZE, -2048.0), 16);
        assert_eq!(grid_index(-2048.0, CHUNK_GRID_SIZE, -2048.0), 0);
        assert_eq!(grid_index(160.0, BATCH_GRID_SIZE, -2048.0), 14);
        assert!(grid_lines(0.0, 10.0, 0.0, 0.0).is_empty());
    }

    #[test]
    fn any_besides_grid_ignores_the_adaptive_grid() {
        let mut grids = MapGrids {
            grid: true,
            ..Default::default()
        };
        assert!(!grids.any_besides_grid());
        grids.coordinate = true;
        assert!(grids.any_besides_grid());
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
        assert!((scanner[0].share - std::f32::consts::PI * 100.0 / 16_384.0).abs() < 0.0001);
        assert!(world_edge_cells(&meta, &[0; 3]).is_none());
        // Availability checks mirror derivation emptiness.
        assert!(height_slice_available(&meta, &biomes, &heights));
        assert!(world_edge_available(&meta, &biomes));
        assert!(spawn_density_available(&meta, &slots));
        assert!(!height_slice_available(&meta, &[1; 16], &heights));
        assert!(!world_edge_available(&meta, &[0; 16]));
        assert!(!world_edge_available(&meta, &[0; 3]));
        assert!(!spawn_density_available(&meta, &slots[1..2]));
        assert!(!spawn_density_available(&meta, &[]));
    }
    #[test]
    fn scanner_coverage_uses_disc_area_not_cell_centres() {
        let meta = synthetic_meta();
        // Centres of the two lower cells are exactly on this disc,
        // but only a half-disc lies in each cell.
        let split = scanner_coverage_cells(&meta, &[([0.0, -64.0], 64.0)]);
        assert_eq!(split.len(), 2);
        assert!(split.iter().all(|cell| cell.value == 1.0));
        assert!(
            split
                .iter()
                .all(|cell| (cell.share - std::f32::consts::PI / 8.0).abs() < 0.0001)
        );
        assert_eq!(scanner_coverage_label(&split[0]), "1, 39%");

        // A disc can reach a cell without covering its centre, and
        // a tangent touch creates no cell at all.
        let sliver = scanner_coverage_cells(&meta, &[([140.0, -64.0], 20.0)]);
        assert_eq!(sliver.len(), 1);
        assert_eq!(sliver[0].bounds, [0.0, -128.0, 128.0, 0.0]);
        assert!(sliver[0].share > 0.0 && sliver[0].share < 0.02);
        assert!(scanner_coverage_cells(&meta, &[([148.0, -64.0], 20.0)]).is_empty());

        // Identical discs count separately in the label value but
        // their union area is counted once.
        let stacked = scanner_coverage_cells(&meta, &vec![([-64.0, -64.0], 10.0); 512]);
        assert_eq!(stacked.len(), 1);
        assert_eq!(stacked[0].value, 512.0);
        assert!((stacked[0].share - std::f32::consts::PI * 100.0 / 16_384.0).abs() < 0.0001);
        assert_eq!(scanner_coverage_label(&stacked[0]), "512, 2%");

        // Overlapping but distinct discs also contribute union
        // area once, while both are counted as reaching the cell.
        let overlapping =
            scanner_coverage_cells(&meta, &[([-74.0, -64.0], 20.0), ([-54.0, -64.0], 20.0)]);
        assert_eq!(overlapping.len(), 1);
        assert_eq!(overlapping[0].value, 2.0);
        let one_disc = std::f32::consts::PI * 400.0 / 16_384.0;
        assert!(overlapping[0].share > one_disc);
        assert!(overlapping[0].share < one_disc * 2.0);

        // Full and near-full partial labels stay distinct.
        let full = scanner_coverage_cells(&meta, &[([-64.0, -64.0], 200.0)]);
        assert!(full.iter().any(|cell| cell.share == 1.0));
        assert_eq!(
            scanner_coverage_label(&DerivedGridCell {
                bounds: [0.0, 0.0, 128.0, 128.0],
                value: 1.0,
                share: 0.999,
            }),
            "1, >99%"
        );
        assert_eq!(
            scanner_coverage_label(&DerivedGridCell {
                bounds: [0.0, 0.0, 128.0, 128.0],
                value: 1.0,
                share: 0.001,
            }),
            "1, <1%"
        );
        assert!(scanner_coverage_cells(&meta, &[([f32::NAN, 0.0], 10.0)]).is_empty());
    }
}
