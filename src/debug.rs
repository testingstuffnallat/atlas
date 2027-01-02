//! Debug options, persisted globally (not per game) in the Atlas app
//! folder. Everything defaults off: a fresh install, or a preferences
//! file from an older build, gets no debug UI and no runtime log.
//!
//! The runtime log is the one option also reachable from the command
//! line: launching with `--log` turns it on here and persists that, so
//! later launches without the flag keep logging until it is switched
//! off in Settings → Debug.

use std::path::{Path, PathBuf};

/// How much map-rendering state to draw over the map.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MapRenderDebug {
    #[default]
    Off,
    /// Borders only where the map is not showing full detail: overview
    /// (lower LOD), still-loading, queued and failed sections, plus a
    /// counts legend.
    Minimal,
    /// Every section bordered and labelled with its load order, key,
    /// cell size and triangle count, plus the load focus/radius.
    Full,
}
impl MapRenderDebug {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Full => "Full",
        }
    }
}

/// How much export state to draw over the live export preview.
/// Minimal is the original progress view; Full additionally renders
/// the preview composite at higher resolution (decided when the
/// export is queued, since completed sections cannot be re-sampled
/// afterwards) and overlays the section grid and coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportPreviewDebug {
    #[default]
    Off,
    Minimal,
    Full,
}
impl ExportPreviewDebug {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Full => "Full",
        }
    }
}
impl<'de> serde::Deserialize<'de> for ExportPreviewDebug {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Older builds stored this as a plain bool under the same key.
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Bool(bool),
            Name(String),
        }
        match Stored::deserialize(deserializer)? {
            Stored::Bool(true) => Ok(Self::Minimal),
            Stored::Bool(false) => Ok(Self::Off),
            Stored::Name(name) => match name.as_str() {
                "off" => Ok(Self::Off),
                "minimal" => Ok(Self::Minimal),
                "full" => Ok(Self::Full),
                _ => Err(serde::de::Error::custom("unknown export preview mode")),
            },
        }
    }
}

/// Debug screenshot framing for the 2D Map tab. The button is
/// hidden until explicitly enabled; centre and radius are in
/// world metres (X/Z, with Y reserved for elevation).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct TestArea {
    pub(crate) show_button: bool,
    #[serde(default = "default_test_area_centre_x")]
    pub(crate) centre_x: f32,
    #[serde(default = "default_test_area_centre_z")]
    pub(crate) centre_z: f32,
    #[serde(default = "default_test_area_radius")]
    pub(crate) radius: f32,
}

fn default_test_area_centre_x() -> f32 {
    100.0
}
fn default_test_area_centre_z() -> f32 {
    800.0
}
fn default_test_area_radius() -> f32 {
    500.0
}

impl Default for TestArea {
    fn default() -> Self {
        Self {
            show_button: false,
            centre_x: default_test_area_centre_x(),
            centre_z: default_test_area_centre_z(),
            radius: default_test_area_radius(),
        }
    }
}

impl TestArea {
    pub(crate) fn sanitise(&mut self) {
        if !self.centre_x.is_finite() {
            self.centre_x = default_test_area_centre_x();
        }
        if !self.centre_z.is_finite() {
            self.centre_z = default_test_area_centre_z();
        }
        self.centre_x = self.centre_x.clamp(-10_000.0, 10_000.0);
        self.centre_z = self.centre_z.clamp(-10_000.0, 10_000.0);
        if !self.radius.is_finite() || self.radius <= 0.0 {
            self.radius = default_test_area_radius();
        }
        self.radius = self.radius.clamp(15.0, 5_000.0);
    }

    /// Restore centre/radius defaults without hiding the button.
    pub(crate) fn reset_values(&mut self) {
        let show_button = self.show_button;
        *self = Self {
            show_button,
            ..Self::default()
        };
    }

    /// Map zoom that fits this area's diameter inside the smaller
    /// viewport dimension. The 2D map's base scale already uses
    /// that smaller dimension, so viewport size cancels out:
    /// zoom = world_size / diameter. The result stays inside the
    /// map's existing zoom limits.
    pub(crate) fn zoom_for_world(self, world_size: f32) -> f32 {
        let mut area = self;
        area.sanitise();
        if !world_size.is_finite() || world_size <= 0.0 {
            return 1.0;
        }
        (world_size / (area.radius * 2.0)).clamp(0.4, 150.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    /// Floating Resource Monitor window (CPU, memory, GPU, disk).
    pub(crate) resource_monitor: bool,
    pub(crate) map_render: MapRenderDebug,
    /// Section view inside the PNG export queue.
    pub(crate) export_view: ExportPreviewDebug,
    /// Render PNG exports in smaller sections so completed parts appear
    /// in the preview sooner, at the cost of re-rendering overlapping
    /// terrain meshes more often.
    pub(crate) small_export_sections: bool,
    /// Draw Unity AnimationCurve previews beside their serialized fields in
    /// encyclopedia details.
    pub(crate) encyclopedia_curve_previews: bool,
    /// Reveal the per-list "Show Only Unused" filter in Encyclopedia,
    /// Crafting, Blueprints and Power Generation fuel lists, and the
    /// "Show Only Unregistered" filter in Commands. The active filters themselves are
    /// session state and are cleared whenever this is turned off, so a
    /// hidden filter can never keep narrowing a list.
    pub(crate) show_only_unused_enabled: bool,
    /// Reveal Join Bridges, Join Collars and Vertical Diamonds
    /// toggles in the expanded Base Planner floor plan, for testing
    /// which drawn join geometry the piece silhouettes already
    /// cover. Bridges and diamonds default off everywhere and
    /// collars on; the toggles are session state, reset to those
    /// defaults whenever this gate is off.
    pub(crate) floor_plan_debug_toggles: bool,
    /// Prefer TechType/internal names and numeric IDs over display
    /// titles in list items and entries wherever that identity exists.
    pub(crate) prefer_ids: bool,
    /// Map object/slot counts in the footer and Display panel.
    /// Off by default; the counts are diagnostics, not map data.
    pub(crate) show_counts: bool,
    /// Nearest-neighbour sampling for the desktop map viewport
    /// terrain textures instead of linear filtering, for inspecting
    /// exact imported raster cells. Export and web are unaffected.
    pub(crate) nearest_neighbour_map: bool,
    /// Structured runtime log (`atlas-runtime.log`). Also set by
    /// launching with `--log`; persisted either way.
    pub(crate) runtime_log: bool,
    /// Explicit `--log=<path>` location, kept so later launches keep
    /// writing to the same file. `None` is the app-folder default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) runtime_log_path: Option<PathBuf>,
    /// Optional Test Area button and framing for the Map tab.
    pub(crate) test_area: TestArea,
    /// Detailed depth-map shading, shared with the web map.
    pub(crate) depth: crate::maps::DepthParams,
    /// Non-Colour-Depth parameters restored when Colour Depth is
    /// turned off. Desktop Classic until another preset or custom
    /// value is the one Colour Depth replaced.
    pub(crate) depth_previous: crate::maps::DepthParams,
}

pub(crate) fn options_path(app_dir: &Path) -> PathBuf {
    app_dir.join("debug-options.json")
}

impl Options {
    pub(crate) fn load(app_dir: &Path) -> Self {
        let mut options = crate::persistence::load_state(&options_path(app_dir), Self::default());
        options.test_area.sanitise();
        // A persisted empty log path (older broken --log=) is the
        // default location, never a file named "".
        if options
            .runtime_log_path
            .as_ref()
            .is_some_and(|path| path.as_os_str().is_empty())
        {
            options.runtime_log_path = None;
        }
        options
    }
    pub(crate) fn save(&self, app_dir: &Path) {
        crate::persistence::save(&options_path(app_dir), self);
    }
    /// The log file this configuration writes to.
    pub(crate) fn log_path(&self, app_dir: &Path) -> PathBuf {
        self.runtime_log_path
            .clone()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| app_dir.join("atlas-runtime.log"))
    }
}

/// Reveal a folder in the OS file manager; best effort, no error surface.
pub(crate) fn open_folder(folder: &Path) {
    crate::common::open_external(folder);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_options_default_off_and_round_trip() {
        let options = Options::default();
        assert!(!options.resource_monitor);
        assert_eq!(options.map_render, MapRenderDebug::Off);
        assert_eq!(options.export_view, ExportPreviewDebug::Off);
        assert!(!options.small_export_sections);
        assert!(!options.encyclopedia_curve_previews);
        assert!(!options.show_only_unused_enabled);
        assert!(!options.floor_plan_debug_toggles);
        assert!(!options.prefer_ids);
        assert!(!options.show_counts);
        assert!(!options.nearest_neighbour_map);
        assert!(!options.runtime_log);
        assert_eq!(options.test_area, TestArea::default());
        assert!(!options.test_area.show_button);
        assert_eq!(options.depth, crate::maps::DepthParams::default());
        assert_eq!(
            options.depth.preset(),
            crate::maps::DepthPreset::DesktopClassic
        );
        // The parameters Colour Depth restores start at Desktop
        // Classic, and only there.
        assert_eq!(options.depth_previous, crate::maps::DepthParams::default());
        assert_eq!(
            options.log_path(Path::new("/atlas")),
            Path::new("/atlas/atlas-runtime.log")
        );
        // Older/partial files fill in defaults instead of failing.
        let partial: Options = serde_json::from_str(r#"{"runtime_log":true}"#).unwrap();
        assert!(partial.runtime_log);
        assert_eq!(partial.map_render, MapRenderDebug::Off);
        assert!(!partial.encyclopedia_curve_previews);
        assert!(!partial.show_only_unused_enabled);
        assert!(!partial.floor_plan_debug_toggles);
        assert_eq!(partial.test_area, TestArea::default());
        let partial_area: Options =
            serde_json::from_str(r#"{"test_area":{"show_button":true,"radius":250}}"#).unwrap();
        assert!(partial_area.test_area.show_button);
        assert_eq!(partial_area.test_area.centre_x, 100.0);
        assert_eq!(partial_area.test_area.centre_z, 800.0);
        assert_eq!(partial_area.test_area.radius, 250.0);
        // No saved depth settings means the application default.
        assert_eq!(
            partial.depth.preset(),
            crate::maps::DepthPreset::DesktopClassic
        );
        // A complete saved depth object is preserved rather than
        // migrated to the Desktop Classic default.
        let saved_new: Options = serde_json::from_value(serde_json::json!({
            "depth": crate::maps::DepthPreset::DesktopNew.params()
        }))
        .unwrap();
        assert_eq!(
            saved_new.depth,
            crate::maps::DepthPreset::DesktopNew.params()
        );
        let mut custom = crate::maps::DepthPreset::Reference.params();
        custom.ambient_fill += 0.01;
        let saved_custom: Options =
            serde_json::from_value(serde_json::json!({ "depth": custom })).unwrap();
        assert_eq!(saved_custom.depth, custom);
        assert_eq!(
            saved_custom.depth.preset(),
            crate::maps::DepthPreset::Custom
        );
        // A recorded previous preset round-trips, so turning Colour
        // Depth off after a restart restores it, not Desktop Classic.
        let saved_previous: Options = serde_json::from_value(serde_json::json!({
            "depth": crate::maps::DepthPreset::ColourDepth.params(),
            "depth_previous": custom
        }))
        .unwrap();
        assert_eq!(saved_previous.depth_previous, custom);
        assert_eq!(
            serde_json::from_str::<Options>(&serde_json::to_string(&saved_previous).unwrap())
                .unwrap(),
            saved_previous
        );
        assert!(!partial.prefer_ids);
        let full: Options = serde_json::from_str(
            r#"{"resource_monitor":true,"map_render":"full","export_view":"full","small_export_sections":true,"encyclopedia_curve_previews":true,"show_only_unused_enabled":true,"floor_plan_debug_toggles":true,"prefer_ids":true,"show_counts":true,"show_setup_screen":true,"runtime_log":true,"runtime_log_path":"/tmp/a.log"}"#,
        )
        .unwrap();
        assert_eq!(full.map_render, MapRenderDebug::Full);
        assert_eq!(full.export_view, ExportPreviewDebug::Full);
        // The old bool form migrates: true was the progress view.
        let legacy: Options = serde_json::from_str(r#"{"export_view":true}"#).unwrap();
        assert_eq!(legacy.export_view, ExportPreviewDebug::Minimal);
        let legacy_off: Options = serde_json::from_str(r#"{"export_view":false}"#).unwrap();
        assert_eq!(legacy_off.export_view, ExportPreviewDebug::Off);
        assert!(full.small_export_sections);
        assert!(full.encyclopedia_curve_previews);
        assert!(full.show_only_unused_enabled);
        assert!(full.floor_plan_debug_toggles);
        assert!(full.prefer_ids);
        assert!(full.show_counts);
        // A saved show_setup_screen toggle from older builds is ignored.
        assert_eq!(full.log_path(Path::new("/atlas")), Path::new("/tmp/a.log"));
        let saved = serde_json::to_string(&full).unwrap();
        assert!(!saved.contains("show_setup_screen"));
        assert_eq!(serde_json::from_str::<Options>(&saved).unwrap(), full);
    }

    #[test]
    fn test_area_defaults_sanitise_reset_and_zoom() {
        let mut area = TestArea {
            show_button: true,
            centre_x: f32::NAN,
            centre_z: 20_000.0,
            radius: -1.0,
        };
        area.sanitise();
        assert_eq!(area.centre_x, 100.0);
        assert_eq!(area.centre_z, 10_000.0);
        assert_eq!(area.radius, 500.0);
        area.centre_x = -50.0;
        area.radius = 250.0;
        area.reset_values();
        assert!(area.show_button);
        assert_eq!(area.centre_x, 100.0);
        assert_eq!(area.centre_z, 800.0);
        assert_eq!(area.radius, 500.0);
        // 4096 m world, 1000 m diameter: the diameter occupies
        // the full smaller viewport dimension.
        assert!((area.zoom_for_world(4096.0) - 4.096).abs() < 0.0001);
        assert_eq!(area.zoom_for_world(0.0), 1.0);
    }

    #[test]
    fn tile_state_precedence() {
        assert_eq!(tile_state(true, false, false, Some(1)), TileState::Loaded);
        assert_eq!(tile_state(true, false, false, None), TileState::Retained);
        assert_eq!(tile_state(false, true, true, Some(1)), TileState::Failed);
        assert_eq!(tile_state(false, false, true, Some(1)), TileState::Loading);
        assert_eq!(tile_state(false, false, false, Some(2)), TileState::Queued);
        assert_eq!(tile_state(false, false, false, None), TileState::Overview);
    }
}

/// One detail-tile section as the map renderer currently sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileState {
    /// Full detail loaded and wanted.
    Loaded,
    /// Loaded but outside the current wanted set (kept nearby).
    Retained,
    /// Decoding/uploading now (full-detail: among the next worker slots).
    Loading,
    /// Wanted, waiting its turn in load order.
    Queued,
    /// Not wanted at this distance: the overview mesh (lower LOD), or
    /// the 2D raster, fills this section.
    Overview,
    Failed,
}
impl TileState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Loaded => "Full Detail",
            Self::Retained => "Loaded, Not Wanted",
            Self::Loading => "Loading",
            Self::Queued => "Queued",
            Self::Overview => "Overview, Lower Detail",
            Self::Failed => "Failed",
        }
    }
    fn colour(self) -> eframe::egui::Color32 {
        use eframe::egui::Color32;
        match self {
            Self::Loaded => Color32::from_rgb(92, 214, 130),
            Self::Retained => Color32::from_rgb(92, 200, 220),
            Self::Loading => Color32::from_rgb(250, 214, 80),
            Self::Queued => Color32::from_rgb(250, 150, 70),
            Self::Overview => Color32::from_rgb(130, 160, 220),
            Self::Failed => Color32::from_rgb(250, 90, 90),
        }
    }
}

/// State precedence for one section: a loaded tile is never also
/// "queued", and a failure is reported even if it was wanted.
pub(crate) fn tile_state(
    loaded: bool,
    failed: bool,
    loading: bool,
    order: Option<usize>,
) -> TileState {
    if loaded {
        if order.is_some() {
            TileState::Loaded
        } else {
            TileState::Retained
        }
    } else if failed {
        TileState::Failed
    } else if loading {
        TileState::Loading
    } else if order.is_some() {
        TileState::Queued
    } else {
        TileState::Overview
    }
}

#[derive(Clone, Debug)]
pub(crate) struct TileSection {
    pub(crate) key: String,
    pub(crate) bounds: [f32; 6],
    pub(crate) cell_metres: f32,
    pub(crate) triangles: usize,
    pub(crate) state: TileState,
    /// 1-based position in the current load order, when wanted.
    pub(crate) order: Option<usize>,
    pub(crate) textured: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct MapRenderSnapshot {
    pub(crate) sections: Vec<TileSection>,
    pub(crate) full_detail: bool,
    pub(crate) overview_drawn: bool,
    pub(crate) streaming: bool,
    pub(crate) detail_label: String,
    pub(crate) focus: [f32; 3],
    pub(crate) radius: f32,
}

/// Draw section borders (and, in Full, labels) over the map.
/// `project` maps a world point to screen space, or `None` when it is
/// behind the camera (3D view).
pub(crate) fn paint_map_render(
    snapshot: &MapRenderSnapshot,
    painter: &eframe::egui::Painter,
    rect: eframe::egui::Rect,
    mode: MapRenderDebug,
    project: impl Fn([f32; 3]) -> Option<eframe::egui::Pos2>,
) {
    use eframe::egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Vec2};
    if mode == MapRenderDebug::Off {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    for section in &snapshot.sections {
        if mode == MapRenderDebug::Minimal
            && matches!(section.state, TileState::Loaded | TileState::Retained)
        {
            continue;
        }
        let b = section.bounds;
        let corners = [
            [b[0], b[4], b[2]],
            [b[3], b[4], b[2]],
            [b[3], b[4], b[5]],
            [b[0], b[4], b[5]],
        ];
        let Some(points): Option<Vec<Pos2>> = corners.iter().map(|p| project(*p)).collect() else {
            continue;
        };
        let bounds = Rect::from_points(&points);
        if !rect.intersects(bounds) {
            continue;
        }
        let colour = section.state.colour();
        let fill_alpha = match mode {
            MapRenderDebug::Full => 18,
            _ => 34,
        };
        painter.add(eframe::egui::Shape::convex_polygon(
            points.clone(),
            Color32::from_rgba_unmultiplied(colour.r(), colour.g(), colour.b(), fill_alpha),
            Stroke::NONE,
        ));
        let width = if section.state == TileState::Loading {
            2.5
        } else {
            1.25_f32
        };
        for i in 0..4 {
            painter.line_segment([points[i], points[(i + 1) % 4]], Stroke::new(width, colour));
        }
        if section.state == TileState::Failed {
            painter.line_segment([points[0], points[2]], Stroke::new(1.25_f32, colour));
            painter.line_segment([points[1], points[3]], Stroke::new(1.25_f32, colour));
        }
        let order_label = section
            .order
            .filter(|_| {
                matches!(section.state, TileState::Loading | TileState::Queued)
                    || mode == MapRenderDebug::Full
            })
            .map(|order| format!("#{order}"));
        if mode == MapRenderDebug::Full && bounds.width() > 64. && bounds.height() > 34. {
            let mut text = match &order_label {
                Some(order) => format!("{order} {}", section.key),
                None => section.key.clone(),
            };
            text.push_str(&format!(
                "\n{} m, {} tri{}",
                section.cell_metres,
                section.triangles,
                if section.textured { ", textured" } else { "" }
            ));
            painter.text(
                bounds.left_top() + Vec2::new(3., 2.),
                Align2::LEFT_TOP,
                text,
                FontId::proportional(10.),
                colour,
            );
        } else if let Some(order) = order_label
            && bounds.width() > 22.
            && bounds.height() > 14.
        {
            painter.text(
                bounds.center(),
                Align2::CENTER_CENTER,
                order,
                FontId::proportional(11.),
                colour,
            );
        }
    }
    if mode == MapRenderDebug::Full
        && let Some(focus) = project(snapshot.focus)
        && rect.contains(focus)
    {
        let colour = Color32::from_rgb(255, 255, 255);
        for dir in [Vec2::X, Vec2::Y] {
            painter.line_segment(
                [focus - dir * 9., focus + dir * 9.],
                Stroke::new(1.5_f32, colour),
            );
        }
        if let Some(edge) = project([
            snapshot.focus[0] + snapshot.radius,
            snapshot.focus[1],
            snapshot.focus[2],
        ]) {
            let radius = focus.distance(edge);
            if radius > 12. && radius < rect.width().max(rect.height()) * 1.5 {
                painter.circle_stroke(focus, radius, Stroke::new(1_f32, colour));
            }
        }
    }
    // Legend, top-right, clear of the coordinate readout top-left.
    let count = |state: TileState| {
        snapshot
            .sections
            .iter()
            .filter(|s| s.state == state)
            .count()
    };
    let mut lines = vec![format!(
        "Map Render Debug: {}",
        if snapshot.full_detail {
            "full detail"
        } else {
            "distance LOD"
        }
    )];
    if !snapshot.detail_label.is_empty() {
        lines.push(snapshot.detail_label.clone());
    }
    if snapshot.sections.is_empty() {
        lines.push("No detail sections, overview/raster only".into());
    } else {
        for state in [
            TileState::Loaded,
            TileState::Retained,
            TileState::Loading,
            TileState::Queued,
            TileState::Overview,
            TileState::Failed,
        ] {
            let n = count(state);
            if n > 0 {
                lines.push(format!("{}: {n}", state.label()));
            }
        }
        lines.push(format!(
            "Overview drawn: {}",
            if snapshot.overview_drawn { "yes" } else { "no" }
        ));
    }
    if !snapshot.streaming {
        lines.push("Detail tiles not streaming".into());
    }
    let font = FontId::proportional(11.);
    let width = lines
        .iter()
        .map(|line| {
            painter
                .layout_no_wrap(line.clone(), font.clone(), Color32::WHITE)
                .size()
                .x
        })
        .fold(0., f32::max)
        + 16.;
    let height = lines.len() as f32 * 15. + 10.;
    let legend = Rect::from_min_size(
        Pos2::new(rect.right() - width - 10., rect.top() + 10.),
        Vec2::new(width, height),
    );
    painter.rect_filled(legend, 4., Color32::from_rgba_unmultiplied(4, 18, 28, 205));
    painter.rect_stroke(
        legend,
        4.,
        Stroke::new(1_f32, Color32::from_rgb(90, 130, 155)),
        eframe::egui::StrokeKind::Inside,
    );
    for (i, line) in lines.iter().enumerate() {
        painter.text(
            legend.left_top() + Vec2::new(8., 5. + i as f32 * 15.),
            Align2::LEFT_TOP,
            line,
            font.clone(),
            Color32::from_rgb(220, 238, 248),
        );
    }
}
