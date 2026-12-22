//! Planning estimates for import size/time, shown before an import runs.
//!
//! Basis (cold cache, typical desktop; warm reimports are far faster
//! via section/export/terrain caches and are not what these describe):
//!
//! - Measured 2026-12-18 on an M-series MacBook Pro, pre-optimisation:
//!   full-terrain 1 m import 42m 43s total (map stage 42m 22s, terrain
//!   extraction alone 24m 16s, object capabilities 8m 20s, overlay
//!   sites 2m 57s); Mini2 import 20+ minutes, dominated by addon
//!   sections rather than terrain. Addons in the full run aborted on a
//!   bug, so their cold cost is inferred, not measured.
//! - Since then: AssetStudio batching actually engages, event-audio
//!   sourcing narrowed (~40k to ~11k exported assets), SchemaProbe
//!   union pass, parallel addons, terrain pipelining/prefetch/overlap.
//!   Expected cold full-terrain total is roughly 8-14 minutes.
//! - Centres below target that post-optimisation behaviour. The range
//!   is deliberately narrower than the old 0.5x-2x (which produced
//!   "42m-2h 50m"): time 0.65x-1.5x, size 0.75x-1.35x. Slower disks,
//!   fewer cores or a first-time tool download can exceed the top end;
//!   the UI says estimates are rough and live remaining time uses
//!   observed progress instead.
use std::time::Instant;
pub fn size(bytes: f64) -> String {
    crate::format::size_estimate(bytes)
}
pub fn time(seconds: f64) -> String {
    crate::format::duration_short(seconds.max(1.))
}
/// Range factors around an estimate centre: (size low, size high,
/// time low, time high).
pub const RANGE_FACTORS: (f64, f64, f64, f64) = (0.75, 1.35, 0.65, 1.5);
pub fn range(bytes: f64, seconds: f64) -> String {
    let (size_low, size_high, time_low, time_high) = RANGE_FACTORS;
    format!(
        "Estimated size {}–{}, time {}–{}",
        size(bytes * size_low),
        size(bytes * size_high),
        time(seconds * time_low),
        time(seconds * time_high)
    )
}
pub fn remaining(start: Instant, progress: f32) -> String {
    if progress < 0.005 || start.elapsed().as_secs_f64() < 2. {
        return "Estimating time remaining…".into();
    }
    format!(
        "~{} remaining",
        time(
            start.elapsed().as_secs_f64() * (1. - progress.clamp(0., 1.) as f64) / progress as f64
        )
    )
}
/// Map mesh/textures estimate for one map option.
///
/// `cell` is metres per cell (1, 2 or 4). Cost grows sub-quadratically
/// as cells shrink: meshing is driven by tree count (fixed) plus raster
/// volume, so the exponent is 1.2, not the old 1.5. Full terrain at
/// 1 m with textures centres near 7 minutes of map-stage time, inside
/// the 8-14 minute cold-total expectation once overlapped catalog work
/// and parallel addons are added. Textures add ~35% time (terrain
/// colours/material sampling), not the old 2.2x.
pub fn map(cell: f64, full: bool, textures: bool) -> (f64, f64) {
    let complexity = (4. / cell).powf(1.2);
    let bytes = (if full { 150. } else { 60. }) * 1_048_576. * complexity;
    let seconds = (if full { 62. } else { 30. }) * complexity;
    if textures {
        (bytes * 1.4, seconds * 1.35)
    } else {
        (bytes, seconds)
    }
}

/// Mesh Depth sidecar estimate for one map: (bytes, seconds).
/// Raw heights are 4 bytes per pixel before compression; the
/// compressed centre assumes roughly a third of raw, which the
/// range factors widen. Time scales with pixel count from the
/// measured 8192 prototype run (about 80 s including shading on
/// an M-series Mac); generation alone should be faster, and a
/// smaller memory budget can make it slower. These are planning
/// estimates, not measured guarantees.
pub fn mesh_depth(resolution: usize) -> (f64, f64) {
    let pixels = (resolution as f64).powi(2);
    let bytes = pixels * 4.0 / 3.0;
    let seconds = 80.0 * pixels / (8192.0_f64).powi(2);
    (bytes, seconds.max(10.0))
}

/// One addon section's cold-cache estimate: (bytes, seconds).
///
/// Centres are post-batching/parallelism. Encyclopedia and the model
/// sections are the expensive ones (prefab/texture/model exports);
/// audio rendering itself is small (244 events) and its sourcing
/// exports are now name-filtered, hence minutes, not the old 10.
pub fn section(key: &str) -> (f64, f64) {
    let (mb, seconds) = match key {
        "audio" | "event-audio" => (350., 180.),
        "encyclopedia" => (700., 210.),
        "aurora-models" => (90., 90.),
        "base-models" => (900., 300.),
        "object-models" => (1_200., 420.),
        "base-planner" => (300., 180.),
        "crafting" => (40., 60.),
        "event-entries" | "events" => (5., 30.),
        "planning" => (25., 45.),
        "fragment-models" => (120., 180.),
        "field-guide" => (25., 60.),
        "terrain" | "mesh3d" | "map" | "all" => (500., 300.),
        key if key.contains("model") => (600., 300.),
        key if key.contains("texture") => (400., 240.),
        key if key.contains("icon") || key.contains("image") => (100., 90.),
        _ => (25., 45.),
    };
    (mb * 1_048_576., seconds)
}

/// Aggregate a full setup import: bootstrap/base, selected maps, and
/// addon sections. Sizes add up; times do not, because addons run in
/// parallel dependency groups (encyclopedia/crafting/models/events/
/// planning, then base-planner/field-guide) after the map stage, which
/// itself overlaps catalog work. Summing serially was a large part of
/// the old inflated ranges.
pub fn full_import(maps: &[(f64, f64)], sections: &[&str]) -> (f64, f64) {
    // Tool download/bootstrap and shared evidence, cold.
    let mut bytes = 160. * 1_048_576.;
    let mut seconds = 60.;
    for (map_bytes, map_seconds) in maps {
        bytes += map_bytes;
        seconds += map_seconds;
    }
    let mut first_group = 0.0_f64;
    let mut second_group = 0.0_f64;
    for key in sections {
        let (section_bytes, section_seconds) = section(key);
        bytes += section_bytes;
        if matches!(*key, "base-planner" | "field-guide") {
            second_group = second_group.max(section_seconds);
        } else {
            first_group = first_group.max(section_seconds);
        }
    }
    (bytes, seconds + first_group + second_group)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finer_meshes_and_textures_increase_planning_estimates() {
        let a = map(4., false, false);
        let b = map(1., false, false);
        let c = map(1., true, true);
        assert!(a.0 < b.0 && a.1 < b.1);
        assert!(b.0 < c.0 && b.1 < c.1);
        assert!(remaining(Instant::now(), 0.).contains("Estimating"));
        assert!(
            remaining(Instant::now() - std::time::Duration::from_millis(9500), 0.5).contains("10s")
        );
    }

    #[test]
    fn full_terrain_1m_default_import_estimate_is_realistic() {
        // Default full setup: full 1 m map with textures plus the
        // default addon sections. Measured pre-optimisation total was
        // 42m 43s; post-optimisation expectation is roughly 8-14 min,
        // so the centre must land near that and the whole range must
        // stay well under the old 42m-2h 50m.
        let (bytes, seconds) = full_import(
            &[map(1., true, true)],
            &[
                "encyclopedia",
                "crafting",
                "base-planner",
                "planning",
                "field-guide",
                "event-entries",
                "audio",
            ],
        );
        assert!(
            (8. * 60. ..=16. * 60.).contains(&seconds),
            "centre {seconds}s"
        );
        assert!(seconds * RANGE_FACTORS.2 >= 5. * 60., "range floor too low");
        assert!(
            seconds * RANGE_FACTORS.3 <= 25. * 60.,
            "range ceiling too high"
        );
        assert!(
            (2. ..=5.).contains(&(bytes / 1_073_741_824.)),
            "bytes {bytes}"
        );
    }

    #[test]
    fn mini2_default_import_estimate_is_realistic() {
        // Mini2 2 m with textures was a 20+ minute import pre-
        // optimisation, addon-dominated; centre should now be
        // single-digit minutes, not tens.
        let (_, seconds) = full_import(
            &[map(2., false, true)],
            &[
                "encyclopedia",
                "crafting",
                "base-planner",
                "planning",
                "field-guide",
                "event-entries",
                "audio",
            ],
        );
        assert!(
            (5. * 60. ..=12. * 60.).contains(&seconds),
            "centre {seconds}s"
        );
    }

    #[test]
    fn ranges_are_not_absurdly_wide() {
        // Time range spans at most ~2.3x, size at most 1.8x.
        let (size_low, size_high, time_low, time_high) = RANGE_FACTORS;
        assert!(time_high / time_low < 2.4);
        assert!(size_high / size_low < 1.9);
        let text = range(3. * 1_073_741_824., 12. * 60.);
        assert!(!text.contains("2h"), "{text}");
    }

    #[test]
    fn parallel_addons_do_not_sum_serially() {
        let (_, one) = full_import(&[], &["encyclopedia"]);
        let (_, many) = full_import(
            &[],
            &[
                "encyclopedia",
                "crafting",
                "event-entries",
                "audio",
                "planning",
            ],
        );
        // Same parallel group: total is the slowest member, not the sum.
        assert_eq!(one, many);
        let (_, two_groups) = full_import(&[], &["encyclopedia", "base-planner"]);
        assert!(two_groups > one);
    }
}
