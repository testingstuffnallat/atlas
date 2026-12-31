//! Terrain visibility and viewport keys.
use super::*;
pub(crate) fn north_mask_point(meta: &Metadata, side: usize, x: usize, z: usize) -> V3 {
    [
        meta.origin[0] + (x as f32 + 0.5) * meta.world_size / side as f32,
        0.0,
        meta.origin[2] + meta.world_size - (z as f32 + 0.5) * meta.world_size / side as f32,
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ViewKey {
    pub(crate) floating_island: bool,
    pub(crate) trim_map_edge: bool,
    /// Depth Colouring needs the trim mask uploaded for its void
    /// mask even with Trim Map Edge off.
    pub(crate) depth_colouring: bool,
    pub(crate) layer: MapLayer,
    pub(crate) cave: usize,
    pub(crate) height: u32,
}
impl ViewKey {
    pub(crate) fn of(a: &Atlas) -> Self {
        Self {
            floating_island: a.floating_island_enabled(),
            trim_map_edge: a.trim_map_edge,
            depth_colouring: crate::maps::depth_params().depth_colouring,
            layer: a.layer,
            cave: a.cave_step,
            height: if a.layer == MapLayer::HeightSlice {
                a.cave_height.to_bits()
            } else {
                0
            },
        }
    }
}
/// Cave views isolate their selected interval. The surface view retains the complete
/// terrain shell, including islands: its opaque roof naturally occludes enclosed caves. A 2D
/// height or coarse biome volume cannot separate overhangs without punching holes.
pub(crate) fn terrain_in_view(a: &Atlas, p: V3) -> bool {
    // Restrict the cut to the isolated landmass and its shallow underside;
    // retain the Grand Reef terrain below it and all other islands.
    if !a.floating_island_enabled()
        && p[1] > -100.0
        && a.floating_island_bounds
            .is_some_and(|b| p[0] >= b[0] && p[2] >= b[1] && p[0] <= b[2] && p[2] <= b[3])
    {
        return false;
    }
    let x = ((p[0] - a.meta.origin[0]) / a.meta.world_size * a.meta.width as f32).floor();
    let z = ((p[2] - a.meta.origin[2]) / a.meta.world_size * a.meta.height as f32).floor();
    if x < 0.0 || z < 0.0 || x >= a.meta.width as f32 || z >= a.meta.height as f32 {
        return false;
    }
    let i = z as usize * a.meta.width + x as usize;
    if a.layer == MapLayer::Surface {
        // The authored crater wall descends into the Void. Biome labels are not
        // geometry clipping planes: rejecting its vertices tears the cliff edge.
        return true;
    }
    let floor = a.maps[a.layer.index()].heights[i];
    if !floor.is_finite() {
        return false;
    }
    match a.layer {
        // Surface returned above: the whole shell stays.
        MapLayer::Surface => true,
        MapLayer::Land => p[1] >= -2.0,
        MapLayer::ShallowCaves
        | MapLayer::MidCaves
        | MapLayer::DeepCaves
        | MapLayer::DeepestCaves => a
            .cave_intervals
            .near_floor_contains(&a.meta, p, floor, 12.0),
        MapLayer::HeightSlice => a
            .cave_intervals
            .slice_contains(&a.meta, p, a.cave_height, 12.0),
        MapLayer::SmallCaves => a
            .cave_intervals
            .small_contains_mesh(&a.meta, p, a.cave_step, 12.0),
    }
}

/// In 2D show the selected floor rather than an opaque cave roof above it.
pub(crate) fn top_down_in_view(a: &Atlas, p: V3) -> bool {
    if a.layer.is_surface_or_land() {
        return true;
    }
    let x = ((p[0] - a.meta.origin[0]) / a.meta.world_size * a.meta.width as f32).floor();
    let z = ((p[2] - a.meta.origin[2]) / a.meta.world_size * a.meta.height as f32).floor();
    if x < 0. || z < 0. || x >= a.meta.width as f32 || z >= a.meta.height as f32 {
        return false;
    }
    let floor = a.maps[a.layer.index()].heights[z as usize * a.meta.width + x as usize];
    floor.is_finite()
        && p[1]
            <= a.cave_intervals
                .floor_cut(z as usize * a.meta.width + x as usize, floor)
                + 8.0
}
