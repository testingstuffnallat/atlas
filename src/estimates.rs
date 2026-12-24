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
//! - Later M-series Mac logs (2026-12-19) completed default imports
//!   in 5m 52s, 7m 04s and 8m 06s. Their parallel stage times were
//!   map 2m 40s-4m 28s, base-planner 1m 55s-4m 43s, encyclopedia
//!   58s-3m 50s, planning 12s-3m 48s, field-guide 7s-3m 53s,
//!   events including audio 41s-1m 26s and crafting 8s-24s. Wide
//!   variation mostly reflects shared exports and parallel contention,
//!   so per-option ranges below are deliberately coarse and do not sum.
//! - Centres below target that post-optimisation behaviour. The range
//!   is deliberately narrower than the old 0.5x-2x (which produced
//!   "42m-2h 50m"): time 0.65x-1.5x, size 0.75x-1.35x. Slower disks,
//!   fewer cores or a first-time tool download can exceed the top end;
//!   the UI says estimates are rough and live remaining time uses
//!   observed progress instead.
use std::time::Instant;
pub fn time(seconds: f64) -> String {
    crate::format::duration_short(seconds.max(1.))
}
/// Range factors around an estimate centre: (size low, size high,
/// time low, time high).
pub const RANGE_FACTORS: (f64, f64, f64, f64) = (0.75, 1.35, 0.65, 1.5);
fn coarse_time(seconds: f64) -> String {
    if seconds < 45. {
        return "under 1 min".into();
    }
    if seconds < 60. {
        return "45 sec".into();
    }
    if seconds < 600. {
        let rounded = (seconds / 30.).round() * 30.;
        return if rounded % 60. == 0. {
            format!("{} min", rounded / 60.)
        } else {
            format!("{} min 30 sec", rounded as u64 / 60)
        };
    }
    format!("{} min", (seconds / 60.).round())
}

fn join_time_range(low: &str, high: &str) -> String {
    if low == high {
        low.to_owned()
    } else if low == "under 1 min" {
        format!("under 1 min to {high}")
    } else if let (Some(low), Some(high)) = (low.strip_suffix(" min"), high.strip_suffix(" min")) {
        // Keep the unit once: "1–4 min", not "1 min–4 min".
        if !low.contains(' ') && !high.contains(' ') {
            return format!("{low}–{high} min");
        }
        format!("{low} min–{high} min")
    } else {
        format!("{low} to {high}")
    }
}

/// Coarse cold-cache time range for display beside one checkbox.
/// This is the option's own stage time, not necessarily the amount
/// it adds to the whole import: sections overlap in parallel and
/// share exports, so the dynamic total uses `full_import` instead
/// of summing these labels. Wording is deliberately symbol-free:
/// "under 1 min", "1–4 min", "1 min 30 sec–6 min".
pub fn time_range(seconds: f64) -> String {
    let (_, _, low, high) = RANGE_FACTORS;
    join_time_range(&coarse_time(seconds * low), &coarse_time(seconds * high))
}

fn size_parts(bytes: f64) -> (String, &'static str) {
    if bytes >= 1_073_741_824.0 {
        (format!("{:.1}", bytes / 1_073_741_824.0), "GB")
    } else {
        (format!("{:.0}", (bytes / 1_048_576.0).max(1.0)), "MB")
    }
}

/// Storage range for display beside one checkbox: "112–202 MB"
/// or "831 MB–1.5 GB" when the range crosses a unit.
pub fn size_range(bytes: f64) -> String {
    let (low, high, _, _) = RANGE_FACTORS;
    let (low_value, low_unit) = size_parts(bytes * low);
    let (high_value, high_unit) = size_parts(bytes * high);
    if low_unit == high_unit {
        if low_value == high_value {
            format!("{low_value} {low_unit}")
        } else {
            format!("{low_value}–{high_value} {low_unit}")
        }
    } else {
        format!("{low_value} {low_unit}–{high_value} {high_unit}")
    }
}

/// Time and storage beside one import option, for example
/// "1–4 min, 525–945 MB". The surrounding screen labels these as
/// estimates, so the label itself carries no symbols or prefix.
pub fn option_estimate(bytes: f64, seconds: f64) -> String {
    format!("{}, {}", time_range(seconds), size_range(bytes))
}

/// Time and storage for one Other Data section. The explicit
/// logged stage-time range is paired with the section storage
/// centre from `section`, widened by the same range factors.
pub fn section_estimate(key: &str) -> String {
    format!(
        "{}, {}",
        section_time_range(key),
        size_range(section(key).0)
    )
}

pub fn range(bytes: f64, seconds: f64) -> String {
    format!(
        "Estimated size {}, time {}",
        size_range(bytes),
        time_range(seconds)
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
/// 1 m with textures centres near 3m 30s of map-stage time, matching
/// the 2m 40s-4m 28s map stages in the later logs above. Textures
/// add ~35% time (terrain
/// colours/material sampling), not the old 2.2x.
pub fn map(cell: f64, full: bool, textures: bool) -> (f64, f64) {
    let complexity = (4. / cell).powf(1.2);
    let bytes = (if full { 150. } else { 60. }) * 1_048_576. * complexity;
    let seconds = (if full { 30. } else { 15. }) * complexity;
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
        "audio" | "event-audio" => (350., 60.),
        "encyclopedia" => (700., 180.),
        "aurora-models" => (90., 90.),
        "base-models" => (900., 300.),
        "object-models" => (1_200., 420.),
        "base-planner" => (300., 180.),
        "crafting" => (40., 20.),
        "event-entries" | "events" => (5., 20.),
        "planning" => (25., 120.),
        "fragment-models" => (120., 180.),
        "field-guide" => (25., 120.),
        "terrain" | "mesh3d" | "map" | "all" => (500., 210.),
        key if key.contains("model") => (600., 300.),
        key if key.contains("texture") => (400., 240.),
        key if key.contains("icon") || key.contains("image") => (100., 90.),
        _ => (25., 45.),
    };
    (mb * 1_048_576., seconds)
}

/// Explicit cold-cache stage-time range for one Other Data section.
/// Default sections use the logged stage ranges in the module basis.
/// The four default-off model sections were not present in those
/// default-import logs, so their ranges stay broad and inferred from
/// their export volume rather than presented as measured.
pub fn section_time_range(key: &str) -> &'static str {
    match key {
        "encyclopedia" => "1–4 min",
        "crafting" => "under 1 min",
        "base-planner" => "2–5 min",
        "planning" | "field-guide" => "under 1 min to 4 min",
        "event-entries" | "events" => "under 1 min",
        "audio" | "event-audio" => "30 sec–2 min",
        "fragment-models" => "1 min 30 sec–6 min",
        "aurora-models" => "45 sec–3 min",
        "base-models" => "3–10 min",
        "object-models" => "4–15 min",
        _ => "under 1 min to 2 min",
    }
}

/// Aggregate a full setup import: bootstrap/base, selected maps, and
/// addon sections. Sizes add up; times do not, because addons run in
/// parallel dependency groups (encyclopedia/crafting/models/events/
/// planning, then base-planner/field-guide) after the map stage, which
/// itself overlaps catalog work. Summing serially was a large part of
/// the old inflated ranges.
pub fn full_import(maps: &[(f64, f64)], sections: &[&str]) -> (f64, f64) {
    // Tool setup and shared evidence, cold. Download time itself
    // depends on the connection and is labelled separately in the UI.
    let mut bytes = 160. * 1_048_576.;
    let mut seconds = 45.;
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
    // Addon groups overlap the map stage and each other, while
    // still contending for CPU, disk and shared exports. The logged
    // totals sit well below a serial sum of stage times; 0.55 of
    // each group's slowest member is the planning allowance.
    (bytes, seconds + 0.55 * (first_group + second_group))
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
        // default addon sections. Later logged totals were 5m 52s,
        // 7m 04s and 8m 06s, so the centre must land in that span
        // and the range must cover it without returning to the old
        // inflated estimates.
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
            (5.5 * 60. ..=8.5 * 60.).contains(&seconds),
            "centre {seconds}s"
        );
        assert!(
            seconds * RANGE_FACTORS.2 <= 5. * 60. + 52.,
            "range misses fastest log"
        );
        assert!(
            seconds * RANGE_FACTORS.3 >= 8. * 60. + 6.,
            "range misses slowest log"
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
        // single-digit minutes, not tens. No later Mini2 log is
        // available, so this remains an inferred planning centre.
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
            (4. * 60. ..=8. * 60.).contains(&seconds),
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
    fn checkbox_time_ranges_are_coarse_and_labelled() {
        assert_eq!(time_range(20.), "under 1 min");
        assert_eq!(section_time_range("encyclopedia"), "1–4 min");
        assert_eq!(section_time_range("object-models"), "4–15 min");
        assert_eq!(size_range(150. * 1_048_576.), "112–202 MB");
        let option = option_estimate(section("encyclopedia").0, 180.);
        assert_eq!(option, "2 min to 4 min 30 sec, 525–945 MB");
        assert_eq!(section_estimate("encyclopedia"), "1–4 min, 525–945 MB");
        for text in [
            option,
            section_estimate("crafting"),
            range(3. * 1_073_741_824., 720.),
        ] {
            assert!(!text.contains(['~', '<', '+']), "{text}");
        }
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
