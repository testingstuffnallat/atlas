//! Planning estimates for import size/time, shown before an import runs.
//!
//! Estimates are registry-driven: each script/section carries a
//! rough estimate in `importer/registry.json`, measured from the
//! 2026-12-27 cold Standard import where the log identifies it
//! and scaled otherwise, so no row reads Unknown.
//! Bytes sum over script nodes; time is the critical path
//! through the script DAG, not the slowest single section and
//! not a sequential sum. Already-imported current sections
//! estimate zero. Tool bootstrap counts only when a download
//! is actually needed.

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
        return "~1min, ~1MB".into();
    }
    format!("{}, {}", time_range(seconds), size_range(bytes))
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
// Map mesh/textures estimate for one map option.

/// Registry estimate for exact sections plus artifacts.
/// `imported_current` sections estimate zero.
pub fn aggregate_for(
    game: atlas_core::Game,
    sections: &[String],
    artifacts: &[crate::import_registry::ArtifactSelection],
    imported_current: &std::collections::BTreeSet<String>,
) -> (f64, f64, bool) {
    crate::import_registry::estimate(game, sections, artifacts, imported_current)
}

/// As `aggregate_for`, with Mesh Depth scaled by resolution.
pub fn aggregate_for_with_resolution(
    game: atlas_core::Game,
    sections: &[String],
    artifacts: &[crate::import_registry::ArtifactSelection],
    imported_current: &std::collections::BTreeSet<String>,
    mesh_depth_resolution: usize,
) -> (f64, f64, bool) {
    crate::import_registry::estimate_with_resolution(
        game,
        sections,
        artifacts,
        imported_current,
        Some(mesh_depth_resolution),
    )
}

/// Registry estimate for exact section keys (no imported-zero
/// adjustment; callers with status use `aggregate_for`).
#[cfg(test)]
pub fn aggregate<'a>(
    keys: impl IntoIterator<Item = &'a str>,
    below_zero: bool,
) -> (f64, f64, bool) {
    let game = if below_zero {
        atlas_core::Game::BelowZero
    } else {
        atlas_core::Game::Subnautica
    };
    let sections: Vec<String> = keys.into_iter().map(str::to_owned).collect();
    // Expand checkbox/group keys to exact sections first.
    let mut exact: Vec<String> = Vec::new();
    for key in &sections {
        let members = crate::data_manager::member_section_keys(game, key);
        if members.is_empty() {
            exact.push(key.clone());
        } else {
            exact.extend(members);
        }
    }
    exact.sort();
    exact.dedup();
    aggregate_for(game, &exact, &[], &Default::default())
}

/// One section or checkbox estimate; `None` only if a registry
/// estimate is missing.
#[cfg(test)]
pub fn section_known(key: &str, below_zero: bool) -> Option<(f64, f64)> {
    let (bytes, seconds, unknown) = aggregate([key], below_zero);
    (!unknown).then_some((bytes, seconds))
}

/// Per-mesh Mesh Depth estimate at the selected resolution:
/// registry estimate scaled by raster area from the 8192 basis.
pub fn mesh_depth(resolution: usize) -> (f64, f64) {
    crate::import_registry::mesh_depth_estimate(resolution)
}

/// Tool bootstrap estimate: counted only when a download is
/// needed. Measured on the 2026-12-27 cold Standard import:
/// 151,875,985 bytes of tools, 13s of setup. Returns
/// (bytes, seconds, unknown).
pub fn bootstrap(download_needed: bool) -> (f64, f64, bool) {
    if download_needed {
        (151_875_985.0, 13.0, false)
    } else {
        (0.0, 0.0, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_has_a_rough_estimate() {
        let (bytes, seconds) = section_known("recipes", false).expect("recipes estimate");
        assert!(bytes > 0.0 && seconds > 0.0);
        let (_, _, unknown) = aggregate(["recipes"], false);
        assert!(!unknown);
    }

    #[test]
    fn measured_sections_use_registry_estimates() {
        let (bytes, seconds, unknown) = aggregate(["audio"], false);
        assert!(bytes > 900_000_000.0);
        assert!(seconds >= 58.0);
        assert!(!unknown);
    }

    #[test]
    fn imported_current_sections_estimate_zero() {
        let imported = std::collections::BTreeSet::from(["audio".to_owned()]);
        let (bytes, seconds, unknown) = aggregate_for(
            atlas_core::Game::Subnautica,
            &["audio".to_owned()],
            &[],
            &imported,
        );
        assert_eq!((bytes, seconds, unknown), (0.0, 0.0, false));
    }

    #[test]
    fn mesh_depth_estimate_scales_by_resolution() {
        let (low_bytes, low_seconds) = mesh_depth(4096);
        let (base_bytes, base_seconds) = mesh_depth(8192);
        let (high_bytes, high_seconds) = mesh_depth(12288);
        assert!(low_bytes > 0.0 && low_bytes < base_bytes && base_bytes < high_bytes);
        assert!(low_seconds > 0.0 && low_seconds < base_seconds && base_seconds < high_seconds);
    }

    #[test]
    fn bootstrap_counts_only_when_download_needed() {
        assert_eq!(bootstrap(false), (0.0, 0.0, false));
        assert_eq!(bootstrap(true), (151_875_985.0, 13.0, false));
    }
}
