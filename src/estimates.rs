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
//!   "42m-2h 50m"): time 0.65x-1.5x, size 0.85x-1.15x. Slower disks,
//!   fewer cores or a first-time tool download can exceed the top end;
//!   the UI says estimates are rough and live remaining time uses
//!   observed progress instead.
use std::time::Instant;
pub fn time(seconds: f64) -> String {
    crate::format::duration_short(seconds.max(1.))
}
/// Range factors around an estimate centre: (size low, size high,
/// time low, time high).
pub const RANGE_FACTORS: (f64, f64, f64, f64) = (0.85, 1.15, 0.65, 1.5);
fn coarse_minutes(seconds: f64) -> u64 {
    ((seconds / 60.).round() as u64).max(1)
}

/// Coarse cold-cache time range beside one checkbox, rounded to
/// whole minutes with no seconds or spaces: "1min", "1-3min".
pub fn time_range(seconds: f64) -> String {
    let (_, _, low, high) = RANGE_FACTORS;
    let low = coarse_minutes(seconds * low);
    let high = coarse_minutes(seconds * high);
    if low == high {
        format!("{low}min")
    } else {
        format!("{low}-{high}min")
    }
}

fn size_parts(bytes: f64) -> (String, &'static str) {
    if bytes >= 1_073_741_824.0 {
        (format!("{:.1}", bytes / 1_073_741_824.0), "GB")
    } else {
        (format!("{:.0}", (bytes / 1_048_576.0).max(1.0)), "MB")
    }
}

/// Storage range beside one checkbox: "112-202MB" or
/// "831MB-1.5GB" when the range crosses a unit.
pub fn size_range(bytes: f64) -> String {
    let (low, high, _, _) = RANGE_FACTORS;
    let (low_value, low_unit) = size_parts(bytes * low);
    let (high_value, high_unit) = size_parts(bytes * high);
    if low_unit == high_unit {
        if low_value == high_value {
            format!("{low_value}{low_unit}")
        } else {
            format!("{low_value}-{high_value}{low_unit}")
        }
    } else {
        format!("{low_value}{low_unit}-{high_value}{high_unit}")
    }
}

/// Time and storage beside one import option, for example
/// "1-4min, 525-945MB". The surrounding screen labels these as
/// estimates, so the label itself carries no symbols or prefix.
pub fn option_estimate(bytes: f64, seconds: f64) -> String {
    if !bytes.is_finite() || !seconds.is_finite() || bytes < 0. || seconds < 0. {
        return "Unknown".into();
    }
    format!("{}, {}", time_range(seconds), size_range(bytes))
}

/// Time and storage for one Other Data section. The explicit
/// logged stage-time range is paired with the section storage
/// centre from `section`, widened by the same range factors.
pub fn section_estimate(key: &str, below_zero: bool) -> String {
    match section_known(key, below_zero) {
        Some((bytes, _)) => format!(
            "{}, {}",
            section_time_range(key, below_zero),
            size_range(bytes)
        ),
        None => "Unknown".into(),
    }
}

/// Total beside the import button, time then size like every
/// other estimate: "5-10min, 3.5-4.7GB".
pub fn total_estimate(bytes: f64, seconds: f64) -> String {
    format!("{}, {}", time_range(seconds), size_range(bytes))
}

/// Compact estimate, same form beside every import option:
/// "1-3min, 546-982MB". No verbose "Estimated size …, time …"
/// variant in Map Imports or Mesh Depth.
pub fn range(bytes: f64, seconds: f64) -> String {
    option_estimate(bytes, seconds)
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
/// Subnautica centres are measured published profile sizes from
/// 2026-12-25: the full import supplied Full Terrain 1 m, then the
/// all-resolutions profile import supplied every other Mini2 and
/// Full Terrain profile. Profile mesh bytes include the duplicated
/// raster/depth/cave entries stored in each profile folder, and
/// texture bytes are the profile terrain-colours tree. Times are
/// the sequential profile durations from that run, split using the
/// logged material-sampling and texture-deduplication stages; the
/// first Mini2 profile included an export-cache miss and later
/// profiles reused it, so the coarse range factors still apply.
/// Full Terrain 1 m time is the 282.1s map stage from the preceding
/// full import, where parallel sections contended with it.
///
/// Below Zero has only a measured Full Terrain 1 m centre. Its other
/// Full Terrain profiles scale that centre by the measured Subnautica
/// profile ratios and remain inferred until a Below Zero
/// all-resolutions import is measured. Mini2 is not offered there.
pub fn map(cell: f64, full: bool, textures: bool, below_zero: bool) -> (f64, f64) {
    // A non-positive/non-finite cell is not a profile; fall back to
    // the 1 m centre instead of producing infinite/NaN estimates.
    let cell = if cell.is_finite() && cell > 0. {
        cell
    } else {
        1.
    };
    // (full, cell metres, mesh bytes, texture bytes, mesh seconds,
    // texture seconds), measured Subnautica profiles.
    const SUBNAUTICA: &[(bool, f64, f64, f64, f64, f64)] = &[
        (false, 4.0, 295_924_121., 233_344_164., 37., 20.),
        (false, 2.0, 534_239_277., 238_193_695., 32., 20.),
        (false, 1.0, 1_015_063_505., 239_099_864., 40., 21.),
        (true, 4.0, 243_367_733., 224_530_540., 121., 13.),
        (true, 2.0, 736_166_119., 240_884_639., 119., 12.),
        (true, 1.0, 2_552_956_396., 302_601_482., 257., 25.),
        (true, 0.5, 7_440_102_181., 534_154_841., 182., 36.),
        (true, 1.0 / 3.0, 8_201_202_300., 564_172_352., 187., 39.),
        (true, 0.25, 8_621_746_756., 580_253_049., 196., 37.),
    ];
    let measured = SUBNAUTICA
        .iter()
        .find(|(source_full, measured_cell, ..)| {
            *source_full == full && (measured_cell - cell).abs() < 0.001
        })
        .copied();
    let (mut mesh_bytes, mut texture_bytes, mut mesh_seconds, mut texture_seconds) = match measured
    {
        Some((_, _, mesh_bytes, texture_bytes, mesh_seconds, texture_seconds)) => {
            (mesh_bytes, texture_bytes, mesh_seconds, texture_seconds)
        }
        None => {
            // No authored profile matches this cell. Keep a
            // bounded fallback for legacy/custom callers rather
            // than returning zero.
            let source_factor = if full { 1. } else { 0.4 };
            (
                2_552_956_396. * cell.powf(-1.1) * source_factor,
                302_601_482. * cell.powf(-1.0) * source_factor,
                257. * cell.powf(-1.2) * source_factor,
                25. * cell.powf(-1.0) * source_factor,
            )
        }
    };
    if below_zero {
        // Measured Below Zero Full Terrain 1 m centre, 2026-12-24:
        // mesh 1.71GiB plus 557MiB textures. Other profiles retain
        // the measured Subnautica ratios above.
        let sn_full_1m = SUBNAUTICA[5];
        mesh_bytes = 1751. * 1_048_576. * mesh_bytes / sn_full_1m.2;
        texture_bytes = 557. * 1_048_576. * texture_bytes / sn_full_1m.3;
        mesh_seconds = 210. * mesh_seconds / sn_full_1m.4;
        texture_seconds = 82. * texture_seconds / sn_full_1m.5;
    }
    if textures {
        (mesh_bytes + texture_bytes, mesh_seconds + texture_seconds)
    } else {
        (mesh_bytes, mesh_seconds)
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

/// One modular map artifact's estimate. `None` is unknown: no
/// measured or defensibly inferred centre exists, and the UI must
/// say so instead of inventing a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArtifactEstimate {
    pub bytes: Option<f64>,
    pub seconds: Option<f64>,
    /// Derived from a measured combined centre or a formula, not
    /// measured for this artifact alone.
    pub inferred: bool,
}

/// Exact raster bytes for one terrain grid: six f32 height planes,
/// biomes, small-cave surface groups and ceilings, and the cave
/// interval offsets. Metadata and cave intervals themselves are
/// small and unmeasured, so the total stays inferred.
pub fn grid_raster_bytes(raster_resolution: u32) -> f64 {
    let pixels = (raster_resolution as f64).powi(2);
    pixels * (6.0 * 4.0 + 1.0 + 1.0 + 4.0) + (pixels + 1.0) * 4.0
}

/// Separated grid/mesh/palette/mapping estimates.
///
/// The measured profile centres combine grid rasters with mesh
/// geometry, and palette PNGs with per-mesh bindings. Grid bytes
/// come from the raster formula; mesh bytes are the measured
/// combined centre minus that formula, an inferred remainder, and
/// mesh time keeps the combined centre because the raster/mesh
/// time split was never measured. Palette and mapping alone are
/// unknown: only their combined centre (`combined_textures`) was
/// measured, so estimating one without the other would invent a
/// split.
pub fn artifact(
    kind: &str,
    cell: f64,
    full: bool,
    raster_resolution: u32,
    below_zero: bool,
) -> ArtifactEstimate {
    match kind {
        "grid" => ArtifactEstimate {
            bytes: Some(grid_raster_bytes(raster_resolution)),
            seconds: None,
            inferred: true,
        },
        "mesh" => {
            let (combined_bytes, combined_seconds) = map(cell, full, false, below_zero);
            ArtifactEstimate {
                bytes: Some((combined_bytes - grid_raster_bytes(raster_resolution)).max(0.0)),
                seconds: Some(combined_seconds),
                inferred: true,
            }
        }
        "palette" | "mapping" => ArtifactEstimate {
            bytes: None,
            seconds: None,
            inferred: true,
        },
        _ => ArtifactEstimate {
            bytes: None,
            seconds: None,
            inferred: false,
        },
    }
}

/// Measured palette-plus-mapping centre for one mesh, for when
/// both are missing or requested together.
pub fn combined_textures(cell: f64, full: bool, below_zero: bool) -> (f64, f64) {
    let with = map(cell, full, true, below_zero);
    let without = map(cell, full, false, below_zero);
    (with.0 - without.0, with.1 - without.1)
}

/// Compact estimate label beside one Map Data row: time and size
/// when both are known, size only for grids, empty for the
/// palette/mapping split, with inferred centres marked `~`.
pub fn artifact_label(estimate: ArtifactEstimate) -> String {
    let label = match (estimate.bytes, estimate.seconds) {
        (Some(bytes), Some(seconds)) => option_estimate(bytes, seconds),
        (Some(bytes), None) => size_range(bytes),
        _ => return String::new(),
    };
    if estimate.inferred {
        format!("~{label}")
    } else {
        label
    }
}

/// Total for a set of artifact estimates plus an optional combined
/// palette/mapping centre. Returns (bytes, seconds, any_unknown):
/// unknown parts contribute nothing and are flagged, never
/// silently treated as free.
pub fn artifacts_total(
    estimates: &[ArtifactEstimate],
    combined_textures: Option<(f64, f64)>,
) -> (f64, f64, bool) {
    let mut bytes = 0.0;
    let mut seconds = 0.0;
    let mut unknown = false;
    for estimate in estimates {
        match estimate.bytes {
            Some(value) => bytes += value,
            None => unknown = true,
        }
        match estimate.seconds {
            Some(value) => seconds += value,
            None => unknown = true,
        }
    }
    if let Some((texture_bytes, texture_seconds)) = combined_textures {
        bytes += texture_bytes;
        seconds += texture_seconds;
    }
    (bytes, seconds, unknown)
}

/// One addon section's cold-cache estimate: (bytes, seconds).
///
/// Centres are post-batching/parallelism. Encyclopedia and the model
/// sections are the expensive ones (prefab/texture/model exports);
/// audio rendering itself is small (244 events) and its sourcing
/// exports are now name-filtered, hence minutes, not the old 10.
pub fn section(key: &str, below_zero: bool) -> (f64, f64) {
    section_known(key, below_zero).unwrap_or((0., 0.))
}

/// One addon section's cold-cache estimate, or `None` when no
/// measured or defensibly inferred centre exists. Unknown sections
/// must read as unknown, not as an invented centre: the previous
/// name-based guesses (any key containing "model"/"texture"/"icon",
/// else 25 MB) presented fabricated numbers as estimates.
///
/// Composite keys derive from their parts where that is honest:
/// recipes/icons are bounded by the measured crafting total, the
/// encyclopedia subparts by the measured encyclopedia total, and
/// group keys sum/max their members. Below Zero fragment/Aurora/
/// base/object model sizes were not measured, so those retain
/// Subnautica centres as inferred (see `section_inferred`).
pub fn section_known(key: &str, below_zero: bool) -> Option<(f64, f64)> {
    // Storage centres are measured 2026-12-24 section sizes in MiB.
    let (mb, seconds) = match (key, below_zero) {
        ("audio" | "event-audio", false) => (905.2, 60.),
        ("audio" | "event-audio", true) => (2723.8, 120.),
        ("encyclopedia", false) => (85.9, 180.),
        ("encyclopedia", true) => (130.5, 240.),
        ("aurora-models", _) => (64.8, 90.),
        ("base-models", _) => (2037.8, 300.),
        ("object-models", _) => (807., 420.),
        ("base-planner", false) => (364.9, 180.),
        ("base-planner", true) => (513.3, 300.),
        ("crafting", false) => (5.6, 20.),
        ("crafting", true) => (7.7, 20.),
        ("event-entries", false) => (0.57, 20.),
        ("event-entries", true) => (1.46, 20.),
        // Events total includes audio: entries plus the audio stage.
        ("events", _) => {
            let entries = section_known("event-entries", below_zero)?;
            let audio = section_known("audio", below_zero)?;
            return Some((entries.0 + audio.0, entries.1 + audio.1));
        }
        ("planning", false) => (0.13, 120.),
        ("planning", true) => (0.17, 120.),
        ("fragment-models", _) => (96.4, 180.),
        ("field-guide", false) => (0.33, 120.),
        ("field-guide", true) => (0.43, 120.),
        // Subpart splits of measured composite totals. The split
        // itself was not measured, so shares are inferred (see
        // section_inferred); shares sum to the composite so exact
        // selections do not double-count. Time stays at the
        // composite centre because subparts share generation.
        ("recipes", _) => {
            let (bytes, seconds) = section_known("crafting", below_zero)?;
            return Some((bytes * 0.2, seconds));
        }
        ("icons", _) => {
            let (bytes, seconds) = section_known("crafting", below_zero)?;
            return Some((bytes * 0.8, seconds));
        }
        ("encyclopedia-entries", _) => {
            let (bytes, seconds) = section_known("encyclopedia", below_zero)?;
            return Some((bytes * 0.1, seconds));
        }
        ("encyclopedia-images", _) => {
            let (bytes, seconds) = section_known("encyclopedia", below_zero)?;
            return Some((bytes * 0.7, seconds));
        }
        ("encyclopedia-details", _) => {
            let (bytes, seconds) = section_known("encyclopedia", below_zero)?;
            return Some((bytes * 0.2, seconds));
        }
        // Objects/Biomes shared core: measured shared-core bytes
        // from the 2026-12-25 full import, catalog-stage time
        // inferred.
        ("world", _) => (44_453_742. / 1_048_576., 120.),
        // Small Map extras: published sizes measured in Import
        // Data on 2026-12-27 (Subnautica). They generate inside
        // the shared world/map stages, so time is an inferred
        // coarse centre and Below Zero reuses the sizes inferred.
        // Alien Arch Links has no measured size and stays unknown,
        // flagged once in the group total.
        ("item-data", _) => (791.4 / 1024., 60.),
        ("sites", _) => (129.9 / 1024., 60.),
        ("lifepod", _) => (256.0 / 1024., 60.),
        ("aurora", _) => (87.6 / 1024., 60.),
        ("sea-treader", _) => (10.3 / 1024., 60.),
        ("vehicle-bay", _) => (259.1 / 1024., 60.),
        // Group keys from the data catalog: size sums, time is the
        // slowest member because group members import in parallel
        // dependency groups, not serially.
        ("base planning", _) => return section_known("base-planner", below_zero),
        // Entire Tools section: ordinary planning + field guide.
        // Fragment Models are Unfinished, estimated separately.
        ("tools", _) => {
            let planning = section_known("planning", below_zero)?;
            let field_guide = section_known("field-guide", below_zero)?;
            return Some((planning.0 + field_guide.0, planning.1.max(field_guide.1)));
        }
        ("unfinished", _) => {
            let mut bytes = 0.0;
            let mut seconds = 0.0_f64;
            for key in [
                "aurora-models",
                "base-models",
                "object-models",
                "fragment-models",
            ] {
                let (part_bytes, part_seconds) = section_known(key, below_zero)?;
                bytes += part_bytes;
                seconds = seconds.max(part_seconds);
            }
            return Some((bytes, seconds));
        }
        _ => return None,
    };
    Some((mb * 1_048_576., seconds))
}

/// Whether a section estimate is inferred rather than measured for
/// this game, so the UI can label it instead of presenting it with
/// the same confidence as a measured centre.
pub fn section_inferred(key: &str, below_zero: bool) -> bool {
    match key {
        // Below Zero model sections retain Subnautica centres.
        "fragment-models" | "aurora-models" | "base-models" | "object-models" => below_zero,
        // Subpart splits bounded by composite totals.
        "recipes"
        | "icons"
        | "encyclopedia-entries"
        | "encyclopedia-images"
        | "encyclopedia-details"
        | "world"
        | "item-data"
        | "sites"
        | "lifepod"
        | "aurora"
        | "sea-treader"
        | "vehicle-bay" => true,
        _ => false,
    }
}

/// Explicit cold-cache stage-time range for one Other Data section.
/// Default sections use the logged stage ranges in the module basis.
/// The four default-off model sections were not present in those
/// default-import logs, so their ranges stay broad and inferred from
/// their export volume rather than presented as measured.
pub fn section_time_range(key: &str, below_zero: bool) -> &'static str {
    // Game-aware: Below Zero encyclopedia/base-planner/audio centres
    // are larger, so their ranges widen instead of reusing the
    // Subnautica logged ranges.
    match (key, below_zero) {
        ("encyclopedia", false) => "1-4min",
        ("encyclopedia", true) => "2-6min",
        ("crafting", _) => "1min",
        ("base-planner", false) => "2-5min",
        ("base-planner", true) => "3-8min",
        ("planning" | "field-guide", _) => "1-4min",
        ("event-entries", _) => "1min",
        ("events", false) => "1-2min",
        ("events", true) => "2-4min",
        ("audio" | "event-audio", false) => "1-2min",
        ("audio" | "event-audio", true) => "2-4min",
        ("recipes" | "icons", _) => "1min",
        ("encyclopedia-entries" | "encyclopedia-images" | "encyclopedia-details", false) => {
            "1-4min"
        }
        ("encyclopedia-entries" | "encyclopedia-images" | "encyclopedia-details", true) => "2-6min",
        ("world", _) => "1-3min",
        ("item-data" | "sites" | "lifepod" | "aurora" | "sea-treader" | "vehicle-bay", _) => "1min",
        ("fragment-models", _) => "2-6min",
        ("aurora-models", _) => "1-3min",
        ("base-models", _) => "3-10min",
        ("object-models", _) => "4-15min",
        _ => "Unknown",
    }
}

/// Aggregate a full setup import: bootstrap/base, selected maps, and
/// addon sections. Sizes add up; times do not, because addons run in
/// parallel dependency groups (encyclopedia/crafting/models/events/
/// planning, then base-planner/field-guide) after the map stage, which
/// itself overlaps catalog work. Summing serially was a large part of
/// the old inflated ranges.
pub fn full_import(maps: &[(f64, f64)], sections: &[&str], below_zero: bool) -> (f64, f64) {
    // Tool setup and shared evidence, cold. Download time itself
    // depends on the connection and is labelled separately in the UI.
    let mut bytes = 145. * 1_048_576.;
    let mut map_seconds = 0.;
    for (map_bytes, seconds) in maps {
        bytes += map_bytes;
        map_seconds += seconds;
    }
    if !maps.is_empty() && !sections.contains(&"world") {
        // Modular artifacts are stored once: the selected grid,
        // mesh, palette and mapping are the map data, with no
        // duplicated core profile. The measured 2026-12-25
        // Subnautica full import leaves 44,453,742 shared-core
        // bytes after selected maps and sections are accounted
        // for. Below Zero shared core is inferred from Subnautica
        // until its full import is measured the same way.
        bytes += 44_453_742.;
    }
    let mut first_group = 0.0_f64;
    let mut second_group = 0.0_f64;
    for key in sections {
        let (section_bytes, section_seconds) = section(key, below_zero);
        bytes += section_bytes;
        if matches!(*key, "base-planner" | "field-guide") {
            second_group = second_group.max(section_seconds);
        } else {
            first_group = first_group.max(section_seconds);
        }
    }
    // Addon groups overlap the map stage and each other, while
    // still contending for CPU, disk and shared exports. The
    // measured 2026-12-25 full import took 344s with a 282.1s map
    // stage, so neither a serial sum nor the map stage alone is
    // the centre. Take the longer of map work and the discounted
    // addon groups, plus a quarter of the shorter as contention
    // and non-overlapped tail, on top of bootstrap.
    let addon_seconds = 0.55 * (first_group + second_group);
    let seconds = 45. + map_seconds.max(addon_seconds) + 0.25 * map_seconds.min(addon_seconds);
    (bytes, seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn finer_meshes_and_textures_increase_planning_estimates() {
        let a = map(4., false, false, false);
        let b = map(1., false, false, false);
        let c = map(1., true, true, false);
        assert!(a.0 < b.0 && a.1 < b.1);
        assert!(b.0 < c.0 && b.1 < c.1);
        assert!(remaining(Instant::now(), 0.).contains("Estimating"));
        assert!(
            remaining(Instant::now() - std::time::Duration::from_millis(9500), 0.5).contains("10s")
        );
    }

    #[test]
    fn subnautica_map_profiles_use_measured_sizes_and_times() {
        // Published profile folders measured 2026-12-25. Texture
        // values are the increment over mesh-only.
        let cases = [
            (4., false, 295_924_121., 233_344_164., 57.),
            (2., false, 534_239_277., 238_193_695., 52.),
            (1., false, 1_015_063_505., 239_099_864., 61.),
            (4., true, 243_367_733., 224_530_540., 134.),
            (2., true, 736_166_119., 240_884_639., 131.),
            (1., true, 2_552_956_396., 302_601_482., 282.),
            (0.5, true, 7_440_102_181., 534_154_841., 218.),
            (1. / 3., true, 8_201_202_300., 564_172_352., 226.),
            (0.25, true, 8_621_746_756., 580_253_049., 233.),
        ];
        for (cell, full, mesh_bytes, texture_bytes, seconds) in cases {
            assert_eq!(map(cell, full, false, false).0, mesh_bytes);
            let with_textures = map(cell, full, true, false);
            assert_eq!(with_textures.0, mesh_bytes + texture_bytes);
            assert_eq!(with_textures.1, seconds);
        }
        // Sub-metre mesh size plateaus in the measured profiles; it
        // must not return to the old power-law extrapolation.
        assert!(map(0.25, true, false, false).0 < map(1., true, false, false).0 * 3.5);
    }

    #[test]
    fn below_zero_map_profiles_scale_measured_ratios() {
        let full_1m = map(1., true, true, true);
        assert_eq!(full_1m.0, (1751. + 557.) * 1_048_576.);
        assert_eq!(full_1m.1, 292.);
        // Full Terrain 4 m keeps the measured Subnautica mesh ratio
        // rather than the old cell power law.
        let full_4m_mesh = map(4., true, false, true).0;
        let expected = 1751. * 1_048_576. * 243_367_733. / 2_552_956_396.;
        assert!((full_4m_mesh - expected).abs() < 1.);
    }

    #[test]
    fn full_terrain_1m_default_import_estimate_is_realistic() {
        // Default full setup: full 1 m map with textures plus the
        // default addon sections. Later logged totals were 5m 52s,
        // 7m 04s and 8m 06s, so the centre must land in that span
        // and the range must cover it without returning to the old
        // inflated estimates.
        let (bytes, seconds) = full_import(
            &[map(1., true, true, false)],
            &[
                "encyclopedia",
                "crafting",
                "base-planner",
                "planning",
                "field-guide",
                "event-entries",
                "audio",
            ],
            false,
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
        // Measured 2026-12-25: dataset 7,184,040,908 bytes plus
        // tools 151,875,986 bytes is about 6.83GiB, including the
        // duplicated core Full Terrain 1 m profile. Modular
        // storage keeps one copy, so the centre drops by that
        // profile (about 2.66GiB) to roughly 4.2GiB.
        assert!(
            (3.9..=4.5).contains(&(bytes / 1_073_741_824.)),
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
            &[map(2., false, true, false)],
            &[
                "encyclopedia",
                "crafting",
                "base-planner",
                "planning",
                "field-guide",
                "event-entries",
                "audio",
            ],
            false,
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
        assert_eq!(time_range(20.), "1min");
        assert_eq!(section_time_range("encyclopedia", false), "1-4min");
        assert_eq!(section_time_range("encyclopedia", true), "2-6min");
        assert_eq!(section_time_range("audio", true), "2-4min");
        assert_eq!(section_time_range("object-models", false), "4-15min");
        assert_eq!(size_range(150. * 1_048_576.), "128-172MB");
        let option = option_estimate(section("encyclopedia", false).0, 180.);
        assert_eq!(option, "2-5min, 73-99MB");
        assert_eq!(section_estimate("encyclopedia", false), "1-4min, 73-99MB");
        for text in [
            option,
            section_estimate("crafting", false),
            range(3. * 1_073_741_824., 720.),
        ] {
            assert!(!text.contains(['~', '<', '+']), "{text}");
        }
    }

    #[test]
    fn unknown_sections_are_unknown_not_invented() {
        // Small Map extras now have measured 2026-12-27 sizes;
        // Alien Arch Links remains unmeasured and unknown.
        for key in [
            "item-data",
            "sites",
            "lifepod",
            "aurora",
            "sea-treader",
            "vehicle-bay",
        ] {
            assert!(section_known(key, false).is_some(), "{key}");
            assert!(section_inferred(key, false), "{key}");
        }
        for key in [
            "terrain",
            "mesh3d",
            "world_features",
            "some-model-thing",
            "all",
            "map",
        ] {
            assert_eq!(section_known(key, false), None, "{key}");
            assert_eq!(section_estimate(key, false), "Unknown", "{key}");
        }
        assert_eq!(option_estimate(f64::NAN, 60.), "Unknown");
        assert_eq!(option_estimate(1024., f64::INFINITY), "Unknown");
        assert!(map(0., true, true, false).0.is_finite());
        assert!(map(f64::NAN, true, true, false).1.is_finite());
        assert!(section_inferred("world", false));
        assert!(section_inferred("recipes", false));
        assert!(section_inferred("base-models", true));
        assert!(!section_inferred("base-models", false));
        assert!(!section_inferred("encyclopedia", true));
    }

    #[test]
    fn artifact_estimates_are_separated_and_honest() {
        // Grid bytes are the raster formula; grid time is unknown.
        let grid = artifact("grid", 1., true, 4096, false);
        assert_eq!(grid.bytes, Some(grid_raster_bytes(4096)));
        assert_eq!(grid.seconds, None);
        assert!(grid.inferred);
        assert!(artifact_label(grid).starts_with('~'));
        // Mesh is the inferred remainder of the measured combined
        // centre, so grid + mesh reconstructs it.
        let mesh = artifact("mesh", 1., true, 4096, false);
        let combined = map(1., true, false, false);
        assert!((grid.bytes.unwrap() + mesh.bytes.unwrap() - combined.0).abs() < 1.);
        assert_eq!(mesh.seconds, Some(combined.1));
        assert!(mesh.inferred);
        // Palette and mapping alone are unknown, never invented;
        // only their combined centre was measured.
        for kind in ["palette", "mapping"] {
            let estimate = artifact(kind, 1., true, 4096, false);
            assert_eq!(estimate.bytes, None, "{kind}");
            assert_eq!(artifact_label(estimate), "", "{kind}");
        }
        let textures = combined_textures(1., true, false);
        assert_eq!(textures.0, 302_601_482.);
        let (bytes, _, unknown) = artifacts_total(&[grid, mesh], Some(textures));
        assert!((bytes - map(1., true, true, false).0).abs() < 1.);
        assert!(unknown, "grid time remains unknown in the total");
    }

    #[test]
    fn events_total_includes_audio() {
        for below_zero in [false, true] {
            let events = section_known("events", below_zero).unwrap();
            let entries = section_known("event-entries", below_zero).unwrap();
            let audio = section_known("audio", below_zero).unwrap();
            assert_eq!(events.0, entries.0 + audio.0);
            assert_eq!(events.1, entries.1 + audio.1);
            assert!(events.0 > audio.0 && events.1 > audio.1);
        }
    }

    #[test]
    fn parallel_addons_do_not_sum_serially() {
        let (_, one) = full_import(&[], &["encyclopedia"], false);
        let (_, many) = full_import(
            &[],
            &[
                "encyclopedia",
                "crafting",
                "event-entries",
                "audio",
                "planning",
            ],
            false,
        );
        // Same parallel group: total is the slowest member, not the sum.
        assert_eq!(one, many);
        let (_, two_groups) = full_import(&[], &["encyclopedia", "base-planner"], false);
        assert!(two_groups > one);
    }
}
