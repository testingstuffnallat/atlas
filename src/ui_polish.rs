//! Shared design tokens and chrome helpers.
//!
//! One palette, one spacing/radius scale and one implementation of each
//! repeated control (search field, badge, card, metric card, progress
//! row, slider, combo box, stat grid, selectable frame, empty/loading/
//! error states). Screens import these instead of redeclaring colours
//! or hand-rolling frames, so the theme in `app::atlas_visuals` and the
//! helpers here cannot drift apart. Map/data categorical colours are
//! the one exemption: they live beside the data they encode, named
//! `MAP_*`/`SITE_*`, muted toward this palette.
use eframe::egui::{self, Color32, RichText};

/// The one tooltip system. egui stacks a tooltip for every
/// `on_hover_text` call on overlapping responses, so a row and the
/// button or label inside it showed two tooltips at once. Every
/// hover text in Atlas goes through this trait instead: the first
/// hovered widget to claim the frame shows its tooltip, and every
/// later claim that frame is dropped. Inner widgets draw before
/// their row's hover is attached, so the most specific tooltip
/// wins.
pub trait HoverTextOnce {
    fn hover_text_once(self, text: impl Into<egui::WidgetText>) -> Self;
    fn disabled_hover_text_once(self, text: impl Into<egui::WidgetText>) -> Self;
}
impl HoverTextOnce for egui::Response {
    fn hover_text_once(self, text: impl Into<egui::WidgetText>) -> Self {
        if claim_tooltip(&self) {
            let text = text.into();
            self.on_hover_ui(|ui| tooltip_label(ui, text))
        } else {
            self
        }
    }
    fn disabled_hover_text_once(self, text: impl Into<egui::WidgetText>) -> Self {
        if claim_tooltip(&self) {
            let text = text.into();
            self.on_disabled_hover_ui(|ui| tooltip_label(ui, text))
        } else {
            self
        }
    }
}

/// Tooltip text wraps inside the tooltip width, letter-breaking a
/// single unbreakable word as a last resort. egui's own hover text
/// only wraps at whitespace, so a long internal name painted past
/// the tooltip (and could paint past a narrow window) instead of
/// wrapping. Tooltips always wrap, whatever the list-entry wrap
/// setting says: they are the recovery path for truncated names.
fn tooltip_label(ui: &mut egui::Ui, text: egui::WidgetText) {
    let width = ui
        .spacing()
        .tooltip_width
        .min((ui.ctx().content_rect().width() - 16.0).max(24.0));
    ui.set_max_width(width);
    let job = wrapped_job(ui, text, width, egui::TextStyle::Body, true);
    ui.label(egui::WidgetText::LayoutJob(std::sync::Arc::new(job)));
}
fn claim_tooltip(response: &egui::Response) -> bool {
    if !response.contains_pointer() {
        return false;
    }
    let frame = response.ctx.cumulative_frame_nr();
    response.ctx.data_mut(|data| {
        let id = egui::Id::new("atlas-tooltip-claimed-frame");
        if data.get_temp::<u64>(id) == Some(frame) {
            false
        } else {
            data.insert_temp(id, frame);
            true
        }
    })
}

/// Transient status text: shown for about five seconds from when
/// it first appears, then hidden. In-progress status (an export
/// still running) is persistent until its completion message
/// replaces it. Re-setting the same text keeps the original
/// deadline, so per-frame validation messages do not linger.
#[derive(Default)]
pub struct TransientStatus {
    text: Option<String>,
    deadline: Option<std::time::Instant>,
    persistent: bool,
}
impl TransientStatus {
    pub const VISIBLE_FOR: std::time::Duration = std::time::Duration::from_secs(5);
    pub fn set(&mut self, text: impl Into<String>) {
        self.set_inner(text.into(), false);
    }
    pub fn set_persistent(&mut self, text: impl Into<String>) {
        self.set_inner(text.into(), true);
    }
    fn set_inner(&mut self, text: String, persistent: bool) {
        if self.text.as_deref() != Some(text.as_str()) || self.persistent != persistent {
            self.deadline = None;
        }
        self.text = Some(text);
        self.persistent = persistent;
    }
    pub fn set_option(&mut self, text: Option<String>) {
        match text {
            Some(text) => self.set(text),
            None => self.clear(),
        }
    }
    pub fn clear(&mut self) {
        self.text = None;
        self.deadline = None;
        self.persistent = false;
    }
    pub fn visible(&mut self, ctx: &egui::Context) -> Option<String> {
        self.visible_at(ctx, std::time::Instant::now())
    }
    fn visible_at(&mut self, ctx: &egui::Context, now: std::time::Instant) -> Option<String> {
        let text = self.text.clone()?;
        if self.persistent {
            return Some(text);
        }
        let deadline = *self.deadline.get_or_insert(now + Self::VISIBLE_FOR);
        if now >= deadline {
            self.clear();
            return None;
        }
        ctx.request_repaint_after(deadline - now);
        Some(text)
    }
}
impl From<Option<String>> for TransientStatus {
    fn from(text: Option<String>) -> Self {
        let mut status = Self::default();
        status.set_option(text);
        status
    }
}

// ---------------------------------------------------------------- palette
/// Selectable themes. Every theme has a dark and a light variant;
/// Atlas dark is the default and matches the original palette exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeName {
    Atlas,
    PastelPink,
    HotPink,
    Graphite,
    Midnight,
    Ice,
}
impl ThemeName {
    pub const ALL: [ThemeName; 6] = [
        ThemeName::Atlas,
        ThemeName::PastelPink,
        ThemeName::HotPink,
        ThemeName::Graphite,
        ThemeName::Midnight,
        ThemeName::Ice,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ThemeName::Atlas => "Atlas",
            ThemeName::PastelPink => "Pastel Pink",
            ThemeName::HotPink => "Hot Pink",
            ThemeName::Graphite => "Graphite",
            ThemeName::Midnight => "Midnight",
            ThemeName::Ice => "Ice",
        }
    }
    pub fn key(self) -> &'static str {
        match self {
            ThemeName::Atlas => "atlas",
            ThemeName::PastelPink => "pastel-pink",
            ThemeName::HotPink => "hot-pink",
            ThemeName::Graphite => "graphite",
            ThemeName::Midnight => "midnight",
            ThemeName::Ice => "ice",
        }
    }
    pub fn from_key(key: &str) -> ThemeName {
        ThemeName::ALL
            .into_iter()
            .find(|t| t.key() == key)
            .unwrap_or(ThemeName::Atlas)
    }
    /// Resolve a saved theme selection. The removed GitHub theme
    /// falls back to Atlas Dark in both its variants; other saved
    /// selections keep their dark/light choice.
    pub fn from_saved(key: &str, dark: bool) -> (ThemeName, bool) {
        if key == "github" {
            (ThemeName::Atlas, true)
        } else {
            (ThemeName::from_key(key), dark)
        }
    }
    /// (panel base, accent) per variant; shades derive by mixing.
    fn seeds(self, dark: bool) -> ([u8; 3], [u8; 3]) {
        match (self, dark) {
            (ThemeName::Atlas, true) => ([9, 28, 43], [65, 211, 223]),
            (ThemeName::Atlas, false) => ([232, 242, 247], [0, 119, 140]),
            (ThemeName::PastelPink, true) => ([43, 26, 38], [244, 170, 200]),
            (ThemeName::PastelPink, false) => ([253, 238, 245], [190, 80, 130]),
            (ThemeName::HotPink, true) => ([38, 8, 26], [255, 45, 150]),
            (ThemeName::HotPink, false) => ([255, 235, 246], [215, 0, 110]),
            (ThemeName::Graphite, true) => ([32, 33, 36], [170, 180, 195]),
            (ThemeName::Graphite, false) => ([240, 241, 243], [70, 80, 95]),
            (ThemeName::Midnight, true) => ([0, 0, 0], [120, 170, 255]),
            (ThemeName::Midnight, false) => ([245, 247, 255], [40, 70, 180]),
            (ThemeName::Ice, true) => ([10, 34, 48], [150, 225, 245]),
            (ThemeName::Ice, false) => ([238, 249, 253], [0, 130, 170]),
        }
    }
}
#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    /// Accent darkened for text on panel/card fills in light
    /// themes (the raw accent fails 4.5:1 there); equals accent
    /// in dark themes.
    pub accent_text: Color32,
    pub green: Color32,
    pub gold: Color32,
    pub red: Color32,
    pub pink: Color32,
    pub panel_fill: Color32,
    pub window_fill: Color32,
    pub card_fill: Color32,
    pub card_stroke: Color32,
    pub row_fill: Color32,
    pub selected_fill: Color32,
    pub widget_fill: Color32,
    pub widget_hover_fill: Color32,
    pub widget_active_fill: Color32,
    pub widget_stroke: Color32,
    pub widget_hover_stroke: Color32,
    pub text_edit_fill: Color32,
    pub faint_fill: Color32,
    pub separator: Color32,
}
fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> Color32 {
    Color32::from_rgb(
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
    )
}
pub fn palette(theme: ThemeName, dark: bool) -> Palette {
    if theme == ThemeName::Atlas && dark {
        // Original palette, unchanged.
        let c = Color32::from_rgb;
        return Palette {
            dark,
            text: c(220, 232, 239),
            muted: c(151, 176, 189),
            accent: c(65, 211, 223),
            accent_text: c(65, 211, 223),
            green: c(91, 220, 155),
            gold: c(248, 197, 95),
            red: c(247, 124, 128),
            pink: c(255, 105, 180),
            panel_fill: c(9, 28, 43),
            window_fill: c(10, 36, 52),
            card_fill: c(6, 35, 48),
            card_stroke: c(30, 64, 77),
            row_fill: c(14, 37, 53),
            selected_fill: c(21, 63, 77),
            widget_fill: c(13, 44, 61),
            widget_hover_fill: c(17, 52, 68),
            widget_active_fill: c(25, 74, 90),
            widget_stroke: c(38, 78, 94),
            widget_hover_stroke: c(70, 120, 140),
            text_edit_fill: c(4, 24, 36),
            faint_fill: c(12, 40, 56),
            separator: c(30, 64, 77),
        };
    }
    let (base, accent) = theme.seeds(dark);
    let toward = if dark { [255, 255, 255] } else { [0, 0, 0] };
    let away = if dark { [0, 0, 0] } else { [255, 255, 255] };
    Palette {
        dark,
        text: mix(base, toward, 0.92),
        muted: mix(base, toward, 0.62),
        accent: Color32::from_rgb(accent[0], accent[1], accent[2]),
        accent_text: if dark {
            Color32::from_rgb(accent[0], accent[1], accent[2])
        } else {
            mix(accent, [0, 0, 0], 0.22)
        },
        green: if dark {
            Color32::from_rgb(91, 220, 155)
        } else {
            Color32::from_rgb(20, 130, 70)
        },
        gold: if dark {
            Color32::from_rgb(248, 197, 95)
        } else {
            Color32::from_rgb(160, 105, 0)
        },
        red: if dark {
            Color32::from_rgb(247, 124, 128)
        } else {
            Color32::from_rgb(190, 35, 45)
        },
        pink: if dark {
            Color32::from_rgb(255, 105, 180)
        } else {
            Color32::from_rgb(199, 21, 133)
        },
        panel_fill: mix(base, base, 0.),
        window_fill: mix(base, toward, 0.06),
        card_fill: mix(base, away, 0.18),
        card_stroke: mix(base, toward, 0.22),
        row_fill: mix(base, toward, 0.04),
        selected_fill: mix(base, accent, 0.32),
        widget_fill: mix(base, toward, 0.09),
        widget_hover_fill: mix(base, toward, 0.15),
        widget_active_fill: mix(base, accent, 0.28),
        widget_stroke: mix(base, toward, 0.26),
        widget_hover_stroke: mix(base, toward, 0.42),
        text_edit_fill: mix(base, away, 0.30),
        faint_fill: mix(base, toward, 0.05),
        separator: mix(base, toward, 0.20),
    }
}
// Process-global, not thread-local: map/import workers build Atlas
// state off the UI thread, and a thread-local palette silently gave
// them the Atlas Dark default after launch/import reloads.
static CURRENT: std::sync::RwLock<Option<(ThemeName, bool, Palette)>> =
    std::sync::RwLock::new(None);
pub(crate) const DEFAULT_LIST_ENTRY_WRAP: bool = true;
static LIST_ENTRY: std::sync::RwLock<(bool, f32)> =
    std::sync::RwLock::new((DEFAULT_LIST_ENTRY_WRAP, 1.0));
// Tests run in parallel in one process, so a test flipping the
// process-global palette/list-entry options races every other test
// reading them (a dark-theme test flipping the palette
// mid-assertion made the light-theme test fail intermittently in
// CI: left: Dark, right: Light). In test builds, setters write a
// thread-local override instead, restoring per-test isolation;
// production keeps the process-global behaviour workers need.
#[cfg(test)]
thread_local! {
    static TEST_CURRENT: std::cell::Cell<Option<(ThemeName, bool, Palette)>> =
        const { std::cell::Cell::new(None) };
    static TEST_LIST_ENTRY: std::cell::Cell<Option<(bool, f32)>> =
        const { std::cell::Cell::new(None) };
}
pub fn set_list_entry_options(wrap: bool, scale: f32) {
    let options = (wrap, scale.clamp(0.75, 1.75));
    #[cfg(test)]
    TEST_LIST_ENTRY.with(|cell| cell.set(Some(options)));
    #[cfg(not(test))]
    {
        *LIST_ENTRY.write().unwrap() = options;
    }
}
fn list_entry_options() -> (bool, f32) {
    #[cfg(test)]
    if let Some(options) = TEST_LIST_ENTRY.with(|cell| cell.get()) {
        return options;
    }
    *LIST_ENTRY.read().unwrap()
}
pub fn list_entry_wrap() -> bool {
    list_entry_options().0
}
pub fn list_entry_scale() -> f32 {
    list_entry_options().1
}
pub fn set_palette(theme: ThemeName, dark: bool) {
    let selected = (theme, dark, palette(theme, dark));
    #[cfg(test)]
    TEST_CURRENT.with(|cell| cell.set(Some(selected)));
    #[cfg(not(test))]
    {
        *CURRENT.write().unwrap() = Some(selected);
    }
}
fn selected_palette() -> Option<(ThemeName, bool, Palette)> {
    #[cfg(test)]
    if let Some(selected) = TEST_CURRENT.with(|cell| cell.get()) {
        return Some(selected);
    }
    *CURRENT.read().unwrap()
}
pub fn current_theme() -> (ThemeName, bool) {
    selected_palette()
        .map(|(t, d, _)| (t, d))
        .unwrap_or((ThemeName::Atlas, true))
}
pub fn current_palette() -> Palette {
    selected_palette()
        .map(|(_, _, p)| p)
        .unwrap_or_else(|| palette(ThemeName::Atlas, true))
}
macro_rules! token {
    ($name:ident, $field:ident) => {
        #[allow(non_snake_case)]
        pub fn $name() -> Color32 {
            current_palette().$field
        }
    };
}
token!(TEXT, text);
token!(MUTED, muted);
token!(ACCENT, accent);
token!(ACCENT_TEXT, accent_text);
token!(GREEN, green);
token!(GOLD, gold);
token!(RED, red);
token!(PINK, pink);
token!(PANEL_FILL, panel_fill);
token!(WINDOW_FILL, window_fill);
token!(CARD_FILL, card_fill);
token!(CARD_STROKE, card_stroke);
token!(ROW_FILL, row_fill);
token!(SELECTED_FILL, selected_fill);
token!(WIDGET_FILL, widget_fill);
token!(WIDGET_HOVER_FILL, widget_hover_fill);
token!(WIDGET_ACTIVE_FILL, widget_active_fill);
token!(WIDGET_STROKE, widget_stroke);
token!(WIDGET_HOVER_STROKE, widget_hover_stroke);
token!(TEXT_EDIT_FILL, text_edit_fill);
token!(FAINT_FILL, faint_fill);
token!(SEPARATOR, separator);

// ------------------------------------------------------- spacing & shape
pub const SPACE_XS: f32 = 4.;
pub const SPACE_SM: f32 = 8.;
pub const SPACE_MD: f32 = 12.;
pub const SPACE_LG: f32 = 16.;
/// Base widget spacing for the whole app, set by the theme (not by
/// whichever screen happens to load first).
pub const ITEM_SPACING: egui::Vec2 = egui::vec2(8., 6.);
/// Gap between the parts of a one-line row (label/bar/status, spinner/text).
pub const ROW_GAP: f32 = SPACE_SM;
/// Extra measured-text padding so a label never touches its neighbour.
pub const TEXT_PAD: f32 = SPACE_XS;
/// Stat-grid column/row spacing.
pub const GRID_SPACING: egui::Vec2 = egui::vec2(24., 8.);

pub const CONTROL_RADIUS: u8 = 4;
pub const CARD_RADIUS: u8 = 6;
pub const ROW_RADIUS: u8 = 6;
pub const BADGE_RADIUS: u8 = 4;
pub const WINDOW_RADIUS: u8 = 8;
pub const MENU_RADIUS: u8 = 6;
pub const CARD_MARGIN: f32 = SPACE_MD;

/// Inventory-icon slots. A slot is always allocated when icons are
/// shown, even if the texture is missing, so row text never shifts.
/// The one list-row icon slot, shared by Crafting, Food/Garden,
/// Completion and the Base Planning catalogue so row text starts at
/// the same x everywhere.
pub const ICON_SLOT: f32 = 36.;

/// Largest rect with `source` aspect ratio centred inside `box_rect`.
/// Icons occupy an equal-size slot in every row, but the texture
/// itself is never stretched to fill it: a wide knife stays wide
/// and thin rather than rendering thicker than its source.
pub fn aspect_fit_rect(source: egui::Vec2, box_rect: egui::Rect) -> egui::Rect {
    if source.x <= 0. || source.y <= 0. || box_rect.width() <= 0. || box_rect.height() <= 0. {
        return box_rect;
    }
    let scale = (box_rect.width() / source.x).min(box_rect.height() / source.y);
    egui::Rect::from_center_size(box_rect.center(), source * scale)
}

/// Paint a texture preserving its source aspect ratio, centred in
/// the equal-size icon slot `rect`.
pub fn paint_icon_aspect(ui: &egui::Ui, texture: &egui::TextureHandle, rect: egui::Rect) {
    let fitted = aspect_fit_rect(texture.size_vec2(), rect);
    egui::Image::new(texture)
        .fit_to_exact_size(fitted.size())
        .paint_at(ui, fitted);
}

/// Progress-bar heights. `BAR_HEIGHT_SM` is the no-text meter
/// (resource monitor, Food coverage): its status sits outside the
/// bar, so it stays a plain 12pt track. `BAR_HEIGHT` and
/// `BAR_HEIGHT_LG` are pinned for import/job bars only (headline
/// 18, per-step/current-operation and the bottom job row 14),
/// where the compact footer layout is deliberate. Every other
/// bar carries its status inside, so it uses
/// `standard_bar_height`, derived from the text it must fit.
pub const BAR_HEIGHT_SM: f32 = 12.;
pub const BAR_HEIGHT: f32 = 14.;
pub const BAR_HEIGHT_LG: f32 = 18.;

/// Standard height for a bar with its status text inside:
/// the Small text size plus 8pt of vertical padding, so the
/// label renders at full Small size (never squeezed by the bar)
/// and follows the user's text-size setting.
pub fn standard_bar_height(ui: &egui::Ui) -> f32 {
    egui::TextStyle::Small.resolve(ui.style()).size + 8.
}
pub const BAR_RADIUS: u8 = 3;
/// Narrowest a flexing bar may shrink before its row truncates text.
pub const BAR_MIN_WIDTH: f32 = 24.;
/// Status-bar bar width: at most this, at most this fraction of the
/// row, at least this much (shared with `status_bar`).
pub const STATUS_BAR_WIDTH: f32 = 140.;
pub const STATUS_BAR_FRACTION: f32 = 0.35;
pub const STATUS_BAR_MIN_WIDTH: f32 = 60.;
/// Reserved square for a spinner so it never paints over text.
pub const SPINNER_SIZE: f32 = 18.;

/// Slider rail limits when the helper flexes it to the available width.
pub const SLIDER_MIN_WIDTH: f32 = 48.;
pub const SLIDER_MAX_WIDTH: f32 = 640.;
/// Default rail width for compact toolbar sliders that do not use
/// the flexing helper, and default combo width outside sidebars.
/// Both are set in the theme spacing.
pub const SLIDER_WIDTH: f32 = 160.;
/// Rail width for compact layer sliders whose current value or
/// layer name sits beside the rail instead of above it.
pub const COMPACT_SLIDER_WIDTH: f32 = 120.;
pub const COMBO_WIDTH: f32 = 180.;

/// Minimum content width of a metric card.
pub const METRIC_MIN_WIDTH: f32 = 135.;

/// A palette colour as an RGB multiplier tint for 3D ghost/preview
/// meshes, so placement previews use the same green/red/accent as
/// the chrome instead of pure saturated primaries.
pub fn color_tint(color: Color32) -> [f32; 3] {
    let [r, g, b, _] = color.to_array();
    [r as f32 / 255., g as f32 / 255., b as f32 / 255.]
}

/// Font for painted diagram labels, derived from the user's text size
/// (`fraction` of the body size: ~0.6 for captions, ~0.9 for titles)
/// instead of an absolute point size that ignores the setting.
pub fn diagram_font(ui: &egui::Ui, fraction: f32) -> egui::FontId {
    let body = egui::TextStyle::Body.resolve(ui.style()).size;
    egui::FontId::proportional((body * fraction).max(8.))
}

// ---- Layout tokens (items 21/33/35) -------------------------------------
/// Fixed inset above every page heading; `page_header` adds the same
/// space below it. Workspace screens (Map/Base canvas) have no heading.
pub const PAGE_TOP_INSET: f32 = 8.0;
/// Reading/form screens cap at this width instead of stretching full
/// window; workspace screens (Map, Base, Crafting plan) stay full width.
pub const READING_MAX_WIDTH: f32 = 1040.0;
/// Width kept clear at the right edge of a scroll viewport. The
/// panel frame already margins content 8px from the panel side, so
/// this only needs to cover the row's own right padding: with the
/// button padding inside a list row, its text then ends exactly
/// where the fully expanded floating scrollbar (10px) begins, and
/// the dormant 2px bar sits in empty margin. Reserving the whole
/// bar width here as well stranded a wide empty strip beside every
/// list, truncating names that had room to show.
pub const SCROLLBAR_INSET: f32 = 6.0;
/// Section auto-fit caps. Sections shrink to content below the cap, so
/// these only bound how much a long section shows before scrolling.
pub const SECTION_HEIGHT_SM: f32 = 180.0;
pub const SECTION_HEIGHT_MD: f32 = 280.0;
pub const SECTION_HEIGHT_LG: f32 = 420.0;
pub const SECTION_HEIGHT_XL: f32 = 560.0;
pub const SECTION_MIN_HEIGHT: f32 = 70.0;
/// Sidebar width system: navigation, list and inspector panels.
#[derive(Clone, Copy)]
pub struct SidebarWidths {
    pub default: f32,
    pub min: f32,
    pub max: f32,
}
impl SidebarWidths {
    /// Width range capped to a share of the window, so a sidebar
    /// shrinks at narrow widths instead of squeezing the centre
    /// panel to nothing. The floor keeps rows usable; content wraps.
    pub fn responsive_range(
        self,
        window_width: f32,
        max_fraction: f32,
    ) -> std::ops::RangeInclusive<f32> {
        let cap = (window_width * max_fraction).clamp(self.min, self.max);
        let min = self.min.min(cap);
        min..=cap.max(min)
    }
    pub fn responsive_default(self, window_width: f32, max_fraction: f32) -> f32 {
        self.default
            .min((window_width * max_fraction).clamp(self.min, self.max))
    }
}

/// Window width for responsive panel decisions.
pub fn window_width(ctx: &egui::Context) -> f32 {
    ctx.content_rect().width()
}
/// Tools navigation sidebar: resizable, auto-fitting to its
/// longest entry until the user drags it. The default is the
/// measured auto-fit width clamped to this range.
pub const NAV_SIDEBAR: SidebarWidths = SidebarWidths {
    default: 192.0,
    // Rows wrap/truncate, so navigation can shrink well below the
    // longest entry instead of snapping back at 160.
    min: 128.0,
    max: 320.0,
};
/// Map toolbar item spacing, one token for the import selector
/// and save controls.
pub const MAP_TOOLBAR_SPACING: egui::Vec2 = egui::vec2(10.0, 7.0);

/// Drag distance past a panel's minimum width that hides it.
pub const PANEL_HIDE_DRAG: f32 = 72.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PanelSide {
    Left,
    Right,
}

/// State for a side panel that hides by dragging its edge fully
/// outward past its minimum width and reopens from an edge arrow
/// tab, instead of a toolbar toggle.
#[derive(Clone, Copy)]
pub struct HideablePanel {
    pub open: bool,
    pub width: f32,
    restore_width: f32,
    drag_raw_width: Option<f32>,
    persisted_loaded: bool,
}

impl HideablePanel {
    /// Adopt a measured/responsive default before persisted state
    /// loads; a persisted width/hidden state still wins.
    pub fn adopt_default_width(&mut self, width: f32) {
        if !self.persisted_loaded {
            self.width = width;
            self.restore_width = width;
        }
    }
    pub fn new(default_width: f32) -> Self {
        Self {
            open: true,
            width: default_width,
            restore_width: default_width,
            drag_raw_width: None,
            persisted_loaded: false,
        }
    }
}

/// One hideable side panel. Dragging its inner edge resizes it
/// within `range`; continuing `PANEL_HIDE_DRAG` past the minimum
/// snaps it fully hidden, releasing before that snaps back to
/// the minimum. Hidden, an arrow tab centred a quarter of the
/// way down the screen edge reopens it at its previous width,
/// clamped to the current range. Contents are clipped to the
/// dragged width.
pub fn hideable_side_panel<R>(
    ctx: &egui::Context,
    id: egui::Id,
    side: PanelSide,
    state: &mut HideablePanel,
    range: std::ops::RangeInclusive<f32>,
    reopen_tooltip: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    hideable_side_panel_drag(
        ctx,
        id,
        side,
        state,
        range,
        PANEL_HIDE_DRAG,
        reopen_tooltip,
        content,
    )
}

/// `hideable_side_panel` with a panel-specific drag distance past
/// the minimum. Panels whose minimum is small use a longer drag
/// (a lower raw-width threshold) so narrowing them to the minimum
/// cannot overshoot into hiding by accident.
#[allow(clippy::too_many_arguments)]
pub fn hideable_side_panel_drag<R>(
    ctx: &egui::Context,
    id: egui::Id,
    side: PanelSide,
    state: &mut HideablePanel,
    range: std::ops::RangeInclusive<f32>,
    hide_drag: f32,
    reopen_tooltip: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    // Dragged width and hidden state persist like every other
    // panel (split panels and resizable sections use egui
    // persisted data keyed by panel id).
    let persist_id = egui::Id::new((id, "hideable-panel-state"));
    if !state.persisted_loaded {
        state.persisted_loaded = true;
        if let Some((open, width, restore_width)) = ctx
            .data_mut(|data| data.get_persisted::<(bool, f32, f32)>(persist_id))
            .filter(|(_, width, restore)| {
                width.is_finite() && *width > 0.0 && restore.is_finite() && *restore > 0.0
            })
        {
            state.open = open;
            state.width = width.clamp(*range.start(), *range.end());
            state.restore_width = restore_width.clamp(*range.start(), *range.end());
        }
    }
    let before = (state.open, state.width, state.restore_width);
    let result = hideable_side_panel_inner(
        ctx,
        id,
        side,
        state,
        range,
        hide_drag,
        reopen_tooltip,
        content,
    );
    let after = (state.open, state.width, state.restore_width);
    if after != before {
        ctx.data_mut(|data| data.insert_persisted(persist_id, after));
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn hideable_side_panel_inner<R>(
    ctx: &egui::Context,
    id: egui::Id,
    side: PanelSide,
    state: &mut HideablePanel,
    range: std::ops::RangeInclusive<f32>,
    hide_drag: f32,
    reopen_tooltip: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    if !state.open {
        edge_arrow_tab(ctx, id, side, state, &range, reopen_tooltip);
        return None;
    }
    let width = state.width.clamp(*range.start(), *range.end());
    let panel = match side {
        PanelSide::Left => egui::SidePanel::left(id),
        PanelSide::Right => egui::SidePanel::right(id),
    };
    let response = panel.exact_width(width).resizable(false).show(ctx, |ui| {
        // Pin the content to the panel's exact inner size.
        // A panel frame paints only around its content's
        // min_rect, so content that lays out narrower than
        // the exact width (stale scroll viewport, wrapped
        // rows) left an unpainted black strip between the
        // sidebar and the central panel, with the rows
        // clipped at the narrower width.
        let inner_width = (width - 16.0).max(0.0);
        let inner_height = ui.available_height().max(0.0);
        ui.set_min_width(inner_width);
        ui.set_width(inner_width);
        ui.set_max_width(inner_width);
        ui.set_min_height(inner_height);
        // Allocate the exact inner rect and clip to it: a row
        // reporting a wider minimum otherwise expands the panel
        // frame (and pushes the central panel) past the exact
        // width, leaving the extra width allocated but unpainted.
        let clip =
            egui::Rect::from_min_size(ui.cursor().min, egui::vec2(inner_width, inner_height));
        ui.allocate_exact_size(egui::vec2(inner_width, inner_height), egui::Sense::hover());
        // Child Ui bounded to the clip rect: its min_rect is not
        // unioned into the panel, so an over-wide row is clipped
        // instead of expanding the frame.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(clip)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(clip);
        child.set_max_width(inner_width);
        content(&mut child)
    });
    let rect = response.response.rect;
    // Drag handle straddling the panel's inner edge.
    let handle_x = match side {
        PanelSide::Left => rect.right() - 4.0,
        PanelSide::Right => rect.left() - 4.0,
    };
    let handle_rect = egui::Rect::from_min_size(
        egui::pos2(handle_x, rect.top()),
        egui::vec2(8.0, rect.height()),
    );
    let handle = egui::Area::new(egui::Id::new((id, "drag-handle")))
        .order(egui::Order::Foreground)
        .fixed_pos(handle_rect.min)
        .fade_in(false)
        .movable(false)
        .interactable(true)
        .show(ctx, |ui| {
            ui.interact(
                handle_rect,
                egui::Id::new((id, "drag-handle-widget")),
                egui::Sense::drag(),
            )
        })
        .inner
        .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
    if handle.hovered() || handle.dragged() {
        let edge_x = match side {
            PanelSide::Left => rect.right(),
            PanelSide::Right => rect.left(),
        };
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new((id, "drag-handle-line")),
        ))
        .line_segment(
            [
                egui::pos2(edge_x, rect.top()),
                egui::pos2(edge_x, rect.bottom()),
            ],
            egui::Stroke::new(2.0_f32, ACCENT()),
        );
    }
    if handle.drag_started() {
        state.restore_width = width;
        state.drag_raw_width = Some(width);
    }
    if handle.dragged() {
        let raw = state.drag_raw_width.get_or_insert(width);
        *raw += match side {
            PanelSide::Left => handle.drag_delta().x,
            PanelSide::Right => -handle.drag_delta().x,
        };
        if *raw < *range.start() - hide_drag {
            state.open = false;
            state.width = state.restore_width;
            state.drag_raw_width = None;
        } else {
            state.width = raw.clamp(*range.start(), *range.end());
        }
    }
    if handle.drag_stopped()
        && let Some(raw) = state.drag_raw_width.take()
    {
        state.width = raw.clamp(*range.start(), *range.end());
        state.restore_width = state.width;
    }
    Some(response.inner)
}

/// Edge arrow tab alone, for a hidden panel whose content is
/// currently laid out elsewhere (Base Planning's narrow-window
/// bottom strip). Returns true while the panel stays hidden.
pub fn hideable_panel_edge_tab(
    ctx: &egui::Context,
    id: egui::Id,
    side: PanelSide,
    state: &mut HideablePanel,
    range: std::ops::RangeInclusive<f32>,
    reopen_tooltip: &str,
) -> bool {
    let persist_id = egui::Id::new((id, "hideable-panel-state"));
    if !state.persisted_loaded {
        state.persisted_loaded = true;
        if let Some((open, width, restore_width)) = ctx
            .data_mut(|data| data.get_persisted::<(bool, f32, f32)>(persist_id))
            .filter(|(_, width, restore)| {
                width.is_finite() && *width > 0.0 && restore.is_finite() && *restore > 0.0
            })
        {
            state.open = open;
            state.width = width.clamp(*range.start(), *range.end());
            state.restore_width = restore_width.clamp(*range.start(), *range.end());
        }
    }
    if state.open {
        return false;
    }
    edge_arrow_tab(ctx, id, side, state, &range, reopen_tooltip);
    if state.open {
        ctx.data_mut(|data| {
            data.insert_persisted(persist_id, (state.open, state.width, state.restore_width))
        });
    }
    !state.open
}

/// Arrow-tab rect: compact fixed height, centred a quarter of
/// the way down, at the screen edge. The quarter is the centre
/// position: centring the tab vertically put it at half height,
/// and a quarter-height tab was far too large.
fn edge_tab_rect(available: egui::Rect, side: PanelSide) -> egui::Rect {
    let size = egui::vec2(24.0, 64.0_f32.min(available.height()));
    let pos = egui::pos2(
        match side {
            PanelSide::Left => available.left(),
            PanelSide::Right => available.right() - size.x,
        },
        available.top() + available.height() * 0.25 - size.y / 2.0,
    );
    egui::Rect::from_min_size(pos, size)
}

/// Arrow tab centred a quarter of the way down the screen edge
/// reopening a hidden panel: `›` on the left, `‹` on the right.
fn edge_arrow_tab(
    ctx: &egui::Context,
    id: egui::Id,
    side: PanelSide,
    state: &mut HideablePanel,
    range: &std::ops::RangeInclusive<f32>,
    tooltip: &str,
) {
    let rect = edge_tab_rect(ctx.available_rect(), side);
    let pos = rect.min;
    let response = egui::Area::new(egui::Id::new((id, "edge-tab")))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .fade_in(false)
        .movable(false)
        .interactable(true)
        .show(ctx, |ui| {
            ui.allocate_exact_size(rect.size(), egui::Sense::click()).1
        })
        .inner
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip);
    let style = ctx.style();
    let visuals = style.interact(&response);
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new((id, "edge-tab-paint")),
    ));
    painter.rect(
        rect,
        visuals.corner_radius,
        visuals.bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        match side {
            PanelSide::Left => "›",
            PanelSide::Right => "‹",
        },
        egui::TextStyle::Heading.resolve(&style),
        visuals.fg_stroke.color,
    );
    if response.clicked() {
        state.open = true;
        state.width = state.restore_width.clamp(*range.start(), *range.end());
    }
}
pub const LIST_SIDEBAR: SidebarWidths = SidebarWidths {
    default: 320.0,
    // Sensible floor, not a content width: list rows wrap or
    // truncate (Base Planning names cut off), search fields and
    // sliders flex, and button groups stack, so panels shrink to
    // here without clipping or snapping back. The old 240 floor
    // read as the panel refusing to resize.
    min: 176.0,
    max: 520.0,
};
pub const INSPECTOR_SIDEBAR: SidebarWidths = SidebarWidths {
    default: 340.0,
    // Detail rows carry value boxes and Remove buttons beside
    // names, so the inspector floor stays a little wider.
    min: 216.0,
    max: 540.0,
};

/// Height of one interactive text row at the current text size.
/// Fixed pixel row heights clip at the 22–26pt settings, so rows derive
/// from the body line height plus button padding (item 28).
pub fn row_height(ui: &egui::Ui) -> f32 {
    let line = ui
        .painter()
        .layout_no_wrap(
            "Ag".to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .y;
    ((line + ui.spacing().button_padding.y * 2.0 + 2.0).max(ui.spacing().interact_size.y))
        * list_entry_scale()
}

/// One list row of exactly `height`, with every child vertically
/// centred in that height and left-aligned in order. Bounding the
/// height is the point: a plain `ui.horizontal` centres against the
/// section's available height, so a right-aligned button group
/// inside it stretched the marker row to fill the whole section,
/// and an icon beside taller text stayed at the row's top instead
/// of its middle. Callers measure their tallest child (wrapped
/// text, icon slot, buttons) and pass that height.
pub fn centered_row<R>(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.allocate_ui_with_layout(
        egui::vec2(width.max(0.0), height.max(0.0)),
        egui::Layout::left_to_right(egui::Align::Center),
        content,
    )
    .inner
}

/// Checkbox geometry, decoupled from the collapsing triangle.
/// The box is at least 18pt and grows with the text size; the tick
/// rect is 57% of the box (egui's own 8/14 ratio, kept at the new
/// size); 6pt separates box and label. The theme writes these into
/// `spacing.icon_width`/`icon_width_inner`/`icon_spacing`, which
/// only checkboxes and radio buttons read now that collapsing
/// headers paint their own fixed triangle.
pub const CHECKBOX_BOX_MIN: f32 = 18.0;
pub const CHECKBOX_TICK_FRACTION: f32 = 0.57;
pub const CHECKBOX_SPACING: f32 = 6.0;
/// Minimum hit target for a right-hand checkbox (map object rows):
/// the painted box stays `CHECKBOX_BOX_MIN`+, the target does not.
pub const RIGHT_CHECKBOX_TARGET: f32 = 28.0;
pub fn checkbox_box_size(text_size: f32) -> f32 {
    text_size.max(CHECKBOX_BOX_MIN)
}
/// Paint one checkbox box with its tick, centred in `rect`. Shared
/// by right-hand checkboxes so they match egui's own checkbox
/// (same box size, tick fraction, colours and corner radius)
/// without inheriting its label layout.
pub fn paint_checkbox(ui: &egui::Ui, rect: egui::Rect, checked: bool, response: &egui::Response) {
    let text_size = egui::TextStyle::Body.resolve(ui.style()).size;
    let box_size = checkbox_box_size(text_size)
        .min(rect.width())
        .min(rect.height());
    let box_rect = egui::Rect::from_center_size(rect.center(), egui::vec2(box_size, box_size));
    let visuals = ui.style().interact(response);
    ui.painter().rect(
        box_rect,
        visuals.corner_radius,
        visuals.bg_fill,
        visuals.bg_stroke,
        egui::StrokeKind::Inside,
    );
    if checked {
        let tick = egui::Rect::from_center_size(
            box_rect.center(),
            egui::vec2(
                box_size * CHECKBOX_TICK_FRACTION,
                box_size * CHECKBOX_TICK_FRACTION,
            ),
        );
        ui.painter().add(egui::Shape::line(
            vec![
                egui::pos2(tick.left(), tick.center().y),
                egui::pos2(tick.center().x, tick.bottom()),
                egui::pos2(tick.right(), tick.top()),
            ],
            visuals.fg_stroke,
        ));
    }
}
/// Right-hand checkbox with a minimum 28x28 target. `height` lets
/// the target span a taller wrapped row; the box stays centred.
pub fn right_checkbox(ui: &mut egui::Ui, checked: &mut bool, height: f32) -> egui::Response {
    let size = egui::vec2(RIGHT_CHECKBOX_TARGET, height.max(RIGHT_CHECKBOX_TARGET));
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    if ui.is_rect_visible(rect) {
        paint_checkbox(ui, rect, *checked, &response);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, "")
    });
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Checkbox with its label wrapping beside it, checkbox aligned to
/// the label's first line. Plain `ui.checkbox` centres the box
/// against the full wrapped height, so at narrow panel widths it
/// floats mid-label. Clicking the label toggles too.
pub fn checkbox_top(ui: &mut egui::Ui, checked: &mut bool, text: &str) -> egui::Response {
    ui.horizontal_top(|ui| {
        // The empty-label checkbox already carries egui's
        // icon-to-label gap; default item spacing on top left
        // these labels indented beside plain checkboxes.
        ui.spacing_mut().item_spacing.x = 0.0;
        let mut response = ui.checkbox(checked, "");
        let label = ui.add(
            egui::Label::new(text)
                .wrap_mode(egui::TextWrapMode::Wrap)
                .selectable(false)
                .sense(egui::Sense::click()),
        );
        if label.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }
        response
    })
    .inner
}

/// Checklist row: the whole row toggles, not just the checkbox and
/// its label. The click sense sits behind the checkbox, which
/// keeps its own click and hover text.
pub fn checkbox_row(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    checkbox_row_min_height(ui, checked, text, row_height(ui))
}

/// `checkbox_row` with a caller-chosen minimum hit height, for
/// compact rows whose pitch is below the standard row height: the
/// whole-row target must not extend into the next row.
pub fn checkbox_row_compact(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    checkbox_row_min_height(ui, checked, text, 0.0)
}

fn checkbox_row_min_height(
    ui: &mut egui::Ui,
    checked: &mut bool,
    text: impl Into<egui::WidgetText>,
    min_height: f32,
) -> egui::Response {
    let left = ui.cursor().min.x;
    let width = ui.available_width().max(0.0);
    let top = ui.cursor().min.y;
    let mut response = ui.checkbox(checked, text);
    // The whole-row target spans the full width and the checkbox's
    // actual height, so a wrapped label's lower lines toggle too.
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, top),
        egui::vec2(width, response.rect.height().max(min_height)),
    );
    // Register the whole-row sense after the checkbox, like group
    // headers: registering it first left the far-right row area
    // unclickable in egui's hit test. The checkbox itself can span
    // the row in a vertical layout; toggling again for the row
    // sense would cancel its click.
    let row_response = ui
        .interact(rect, ui.next_auto_id(), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if row_response.clicked() && !response.clicked() {
        *checked = !*checked;
        response.mark_changed();
    }
    response
}

/// Text size the `scaled_height` call-site constants were designed at.
/// This is deliberately NOT the app's default text size (18pt, see
/// app.rs): heights therefore scale by 18/14 at the default setting.
/// Changing this divisor would shrink every scaled height in the GUI, so
/// it is named and documented rather than "fixed" to 18.
pub const SCALED_HEIGHT_DESIGN_TEXT_SIZE: f32 = 14.0;
/// Largest text size the settings slider offers; scaled heights stop
/// growing past it so rows cannot balloon at accessibility sizes.
pub const MAX_TEXT_SIZE: f32 = 26.0;

/// Scale a height designed at `SCALED_HEIGHT_DESIGN_TEXT_SIZE` to the
/// current setting, for rows whose content is more than one line
/// (cards, nav).
pub fn scaled_height(ui: &egui::Ui, at_default_text: f32) -> f32 {
    let body = egui::TextStyle::Body.resolve(ui.style()).size;
    at_default_text
        * (body / SCALED_HEIGHT_DESIGN_TEXT_SIZE)
            .clamp(1.0, MAX_TEXT_SIZE / SCALED_HEIGHT_DESIGN_TEXT_SIZE)
}

/// Longest measured text width, for a panel's initial auto-fit.
/// Callers pass the full, unfiltered row set so searching cannot
/// change the seed, and add their own icon/value/padding reserves.
pub fn longest_text_width<'a>(ui: &egui::Ui, texts: impl IntoIterator<Item = &'a str>) -> f32 {
    texts
        .into_iter()
        .map(|text| text_width(ui, text))
        .fold(0.0_f32, f32::max)
}

/// Shared resizable list/detail split for Tools panels.
///
/// The left panel seeds once, in this session, from
/// `auto_fit_width` (the caller measures the longest row), then
/// stays at that width: later searches, selections and content
/// changes never auto-resize it. Dragging the separator itself
/// sets a persisted user width; double-clicking it re-seeds from
/// the current auto-fit. The displayed width is clamped to leave
/// a usable detail pane at narrow windows, but the stored width
/// is preserved, so widening the window restores it instead of
/// snapping the panel to a new size. Content is pinned to the
/// panel width, so rows wrap or truncate inside it and no
/// horizontal scrollbar appears.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SplitSide {
    Left,
    Right,
}

pub fn resizable_split_panel(
    ui: &mut egui::Ui,
    id: &str,
    auto_fit_width: f32,
    mut content: impl FnMut(&mut egui::Ui, SplitSide),
) {
    const SEPARATOR_WIDTH: f32 = 8.0;
    const DETAIL_MIN_WIDTH: f32 = 180.0;
    let total = ui.available_width().max(0.0);
    let height = ui.available_height().max(0.0);
    let seed_id = ui.make_persistent_id(("resizable-split-seed", id));
    let user_id = ui.make_persistent_id(("resizable-split-user-width", id));
    let seed = ui
        .ctx()
        .data_mut(|data| data.get_temp::<f32>(seed_id))
        .filter(|width| width.is_finite() && *width > 0.0)
        .unwrap_or_else(|| {
            let seed = auto_fit_width.max(LIST_SIDEBAR.min);
            ui.ctx().data_mut(|data| data.insert_temp(seed_id, seed));
            seed
        });
    let stored = ui
        .ctx()
        .data_mut(|data| data.get_persisted::<f32>(user_id))
        .filter(|width| width.is_finite() && *width > 0.0)
        .unwrap_or(seed);
    // Leave a usable detail pane where the window allows it; at
    // very narrow widths the list may take most of the space and
    // the detail wraps below its minimum rather than overflowing.
    let max_left = (total - SEPARATOR_WIDTH - DETAIL_MIN_WIDTH)
        .max(LIST_SIDEBAR.min)
        .min(total.max(LIST_SIDEBAR.min));
    let left_width = stored.clamp(LIST_SIDEBAR.min.min(total.max(0.0)), max_left);
    ui.horizontal_top(|ui| {
        // Zero spacing only between the panes themselves; restore the
        // standard spacing inside each pane so toolbar buttons and
        // checkboxes keep their normal gaps.
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            egui::vec2(left_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing = ITEM_SPACING;
                ui.set_width(left_width);
                ui.set_max_width(left_width);
                content(ui, SplitSide::Left);
            },
        );
        let (rect, separator) = ui.allocate_exact_size(
            egui::vec2(SEPARATOR_WIDTH, height),
            egui::Sense::click_and_drag(),
        );
        let hovered = separator.hovered() || separator.dragged();
        let stroke = ui.style().visuals.widgets.noninteractive.bg_stroke;
        ui.painter().line_segment(
            [
                egui::pos2(rect.center().x, rect.top()),
                egui::pos2(rect.center().x, rect.bottom()),
            ],
            if hovered {
                egui::Stroke::new(2.5_f32, ACCENT())
            } else {
                stroke
            },
        );
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if separator.dragged() {
            let width = (left_width + separator.drag_delta().x)
                .clamp(LIST_SIDEBAR.min, max_left.max(LIST_SIDEBAR.min));
            ui.ctx()
                .data_mut(|data| data.insert_persisted(user_id, width));
        }
        if separator.double_clicked() {
            ui.ctx().data_mut(|data| {
                data.remove::<f32>(user_id);
                data.insert_temp(seed_id, auto_fit_width.max(LIST_SIDEBAR.min));
            });
        }
        separator.hover_text_once("Drag to resize panel; double-click to auto-fit");
        let right_width = (total - left_width - SEPARATOR_WIDTH).max(0.0);
        ui.allocate_ui_with_layout(
            egui::vec2(right_width, height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing = ITEM_SPACING;
                ui.set_width(right_width);
                ui.set_max_width(right_width);
                content(ui, SplitSide::Right);
            },
        );
    });
}

/// A heading that wraps to the panel, left-aligned. Long entry
/// and section names wrap by whole words instead of painting
/// past a narrow panel; use this instead of egui's heading.
pub fn heading(ui: &mut egui::Ui, title: impl Into<egui::WidgetText>) -> egui::Response {
    let title = title.into();
    let width = ui.available_width().max(24.0);
    let text = wrapped_list_text(ui, title, width, egui::TextStyle::Heading);
    ui.add(
        egui::Label::new(text)
            .wrap_mode(egui::TextWrapMode::Extend)
            .halign(egui::Align::Min),
    )
}

/// The one page-header pattern: fixed top inset, heading, fixed gap.
pub fn page_header(ui: &mut egui::Ui, title: &str) {
    ui.add_space(PAGE_TOP_INSET);
    heading(ui, title);
    ui.add_space(PAGE_TOP_INSET);
}

/// Settings Theme control: theme name combo plus Dark/Light,
/// shared so the picker cannot drift between screens. Returns
/// true when either changed; the caller applies and saves.
pub fn theme_picker(ui: &mut egui::Ui, name: &mut ThemeName, dark: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        field_label(ui, "Theme");
        egui::ComboBox::from_id_salt("theme-name")
            .selected_text(name.label())
            .show_ui(ui, |ui| {
                for theme in ThemeName::ALL {
                    changed |= ui.selectable_value(name, theme, theme.label()).changed();
                }
            });
        changed |= button_group(ui, |ui| {
            let dark_changed = ui.selectable_value(dark, true, "Dark").changed();
            let light_changed = ui.selectable_value(dark, false, "Light").changed();
            dark_changed || light_changed
        });
    });
    changed
}

/// Cap content at reading width, left-aligned (form/reading screens).
pub fn reading_column<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let width = ui.available_width().min(READING_MAX_WIDTH);
    let height = ui.available_height();
    ui.allocate_ui_with_layout(
        egui::vec2(width, height),
        egui::Layout::top_down(egui::Align::Min),
        content,
    )
    .inner
}

/// Centred empty state for a detail pane (the plain weak-line
/// `empty_state` below is for list/section contexts) with nothing selected, instead
/// of a lone weak label stranded at the top of a tall empty pane.
pub fn empty_detail_state(ui: &mut egui::Ui, message: &str) {
    // Left-aligned and compact: auto-fit sections (Interior, detail
    // panes) must not balloon when nothing is selected.
    ui.add(
        egui::Label::new(RichText::new(message).weak())
            .wrap()
            .halign(egui::Align::Min),
    );
}

/// A truncating label in a fixed-width slot, left-aligned. Plain
/// `add_sized` centres a short label in its slot, which made rows in
/// Completion and Import data look centre-aligned.
pub fn left_label(ui: &mut egui::Ui, width: f32, text: RichText) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width.max(0.0), row_height(ui)),
        egui::Sense::click(),
    );
    paint_truncated(ui, rect, text, false);
    response
}

/// Measured width of a button showing `text` (never wraps).
///
/// Buttons render their label in `TextStyle::Button` – including
/// `.small()` buttons, where egui only drops the vertical padding
/// and minimum height, not the font size. Measuring any other style
/// (Body, or Small for small buttons) under-measures whenever the
/// styles diverge, which is how "Save" wrapped as "Sav / e" and
/// "Remove" as "Remo / ve" at large text sizes. Reserve this beside
/// a truncating label instead of a fixed pixel allowance.
fn measured_button_width(ui: &egui::Ui, text: &str) -> f32 {
    let label = ui
        .painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .x;
    label + ui.spacing().button_padding.x * 2.0 + 2.0
}

/// Measured width of a normal button showing `text` (never wraps).
pub fn button_width(ui: &egui::Ui, text: &str) -> f32 {
    measured_button_width(ui, text)
}

/// Measured width of a small button showing `text` (never wraps).
/// Same label width as a normal button: `.small()` only changes
/// vertical padding, so this intentionally measures identically.
pub fn small_button_width(ui: &egui::Ui, text: &str) -> f32 {
    measured_button_width(ui, text)
}

/// Break opportunities inside one whitespace-delimited word, as byte
/// ranges. CamelCase/PascalCase boundaries come first, acronyms stay
/// together (`PDAData` -> `PDA`, `Data`), digits stay with the word
/// before them (`Island1`), and a parenthesised suffix such as a
/// count `(1/0)` is one segment so it can move whole to the next
/// line instead of orphaning `)` or `0)`.
fn word_segments(text: &str, word: std::ops::Range<usize>) -> Vec<std::ops::Range<usize>> {
    let slice = &text[word.clone()];
    if let Some(open) = slice.find('(') {
        if open > 0 && slice.ends_with(')') {
            let mut segments = word_segments(text, word.start..word.start + open);
            segments.push(word.start + open..word.end);
            return segments;
        }
        if open == 0 {
            return vec![word];
        }
    }
    let chars: Vec<(usize, char)> = slice.char_indices().collect();
    let mut segments = Vec::new();
    let mut start = word.start;
    for i in 1..chars.len() {
        let (offset, current) = chars[i];
        let previous = chars[i - 1].1;
        let next = chars.get(i + 1).map(|(_, c)| *c);
        let boundary = previous == '_'
            || previous == '-'
            || (current.is_uppercase()
                && (previous.is_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_uppercase() && next.is_some_and(|c| c.is_lowercase()))));
        if boundary {
            segments.push(start..word.start + offset);
            start = word.start + offset;
        }
    }
    segments.push(start..word.end);
    segments
}

/// Measured width of `range` in `job`, honouring section fonts.
fn job_range_width(
    ui: &egui::Ui,
    job: &egui::text::LayoutJob,
    range: std::ops::Range<usize>,
    style: &egui::TextStyle,
) -> f32 {
    if range.is_empty() {
        return 0.0;
    }
    let mut width = 0.0;
    let mut cursor = range.start;
    while cursor < range.end {
        let section = job.sections.iter().find(|s| s.byte_range.contains(&cursor));
        let (end, font) = match section {
            Some(section) => (
                section.byte_range.end.min(range.end),
                section.format.font_id.clone(),
            ),
            None => (range.end, style.resolve(ui.style())),
        };
        width += ui
            .painter()
            .layout_no_wrap(job.text[cursor..end].to_owned(), font, Color32::WHITE)
            .size()
            .x;
        cursor = end;
    }
    width
}

#[derive(Clone)]
enum WrapEvent {
    Text(std::ops::Range<usize>),
    Space(std::ops::Range<usize>),
    Newline,
}

/// A trailing number belongs to the word before it (`Contact 2`,
/// `Log 1`, `2/3`): wrapping must move the pair together rather
/// than orphaning the number on its own line.
fn is_trailing_number(word: &str) -> bool {
    let core = word
        .trim_matches(|c| matches!(c, '(' | ')' | '[' | ']' | '.' | ',' | ';' | ':' | '!' | '?'));
    !core.is_empty()
        && core.chars().next().is_some_and(|c| c.is_ascii_digit())
        && core
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | '/' | '-'))
        && core.chars().any(|c| c.is_ascii_digit())
}

/// Lay out list text with explicit line breaks, in preference order:
/// whole words at whitespace, then capital-letter boundaries inside
/// a word too wide for the line, then individual letters only when
/// a segment still cannot fit. No visible spaces or hyphens are
/// inserted into names, the panel width is never grown, and the
/// same job is used for height measurement and rendering so they
/// cannot disagree. Wrapping off returns the job unchanged for
/// egui truncation.
pub(crate) fn wrapped_list_job(
    ui: &egui::Ui,
    text: egui::WidgetText,
    width: f32,
    style: egui::TextStyle,
) -> egui::text::LayoutJob {
    wrapped_job(ui, text, width, style, list_entry_wrap())
}

fn wrapped_job(
    ui: &egui::Ui,
    text: egui::WidgetText,
    width: f32,
    style: egui::TextStyle,
    wrap: bool,
) -> egui::text::LayoutJob {
    let job = text.into_layout_job(
        ui.style(),
        egui::FontSelection::Style(style.clone()),
        egui::Align::Min,
    );
    let mut job = (*job).clone();
    job.wrap.max_width = width.max(1.0);
    if !wrap {
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        return job;
    }
    job.wrap.max_rows = usize::MAX;
    job.wrap.break_anywhere = false;
    let width = width.max(1.0);
    let space_width = ui
        .painter()
        .layout_no_wrap(
            " ".to_owned(),
            job.sections
                .first()
                .map(|s| s.format.font_id.clone())
                .unwrap_or_else(|| style.resolve(ui.style())),
            Color32::WHITE,
        )
        .size()
        .x;

    let mut events: Vec<WrapEvent> = Vec::new();
    let mut line_width = 0.0f32;
    let mut line_has_text = false;
    let eps = 0.5;

    // Paragraphs keep their explicit newlines.
    let mut paragraph_start = 0usize;
    let paragraphs: Vec<std::ops::Range<usize>> = job
        .text
        .split_inclusive('\n')
        .map(|part| {
            let range = paragraph_start..paragraph_start + part.trim_end_matches('\n').len();
            paragraph_start += part.len();
            range
        })
        .collect();
    for (paragraph_index, paragraph) in paragraphs.into_iter().enumerate() {
        if paragraph_index > 0 {
            events.push(WrapEvent::Newline);
            line_width = 0.0;
            line_has_text = false;
        }
        // Words with their preceding separator range.
        let mut words: Vec<(Option<std::ops::Range<usize>>, std::ops::Range<usize>)> = Vec::new();
        let mut cursor = paragraph.start;
        while cursor < paragraph.end {
            let sep_start = cursor;
            while cursor < paragraph.end
                && job.text[cursor..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace())
            {
                cursor += job.text[cursor..].chars().next().unwrap().len_utf8();
            }
            if cursor >= paragraph.end {
                break;
            }
            let word_start = cursor;
            while cursor < paragraph.end
                && !job.text[cursor..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_whitespace())
            {
                cursor += job.text[cursor..].chars().next().unwrap().len_utf8();
            }
            let separator = (sep_start < word_start).then_some(sep_start..word_start);
            words.push((separator, word_start..cursor));
        }

        // Group a trailing number with its preceding word into one
        // wrap unit, unless the pair cannot fit a line at all, in
        // which case the words fall back to wrapping separately.
        let mut units: Vec<(Option<std::ops::Range<usize>>, std::ops::Range<usize>)> = Vec::new();
        for (separator, word) in words {
            if is_trailing_number(&job.text[word.clone()])
                && let Some((_, previous)) = units.last_mut()
            {
                let paired = previous.start..word.end;
                if job_range_width(ui, &job, paired.clone(), &style) <= width + eps {
                    *previous = paired;
                    continue;
                }
            }
            units.push((separator, word));
        }

        for (separator, word) in units {
            let word_width = job_range_width(ui, &job, word.clone(), &style);
            let separator_width = if line_has_text && separator.is_some() {
                space_width
            } else {
                0.0
            };
            if line_width + separator_width + word_width <= width + eps {
                if separator_width > 0.0 {
                    events.push(WrapEvent::Space(separator.clone().unwrap()));
                    line_width += separator_width;
                }
                events.push(WrapEvent::Text(word));
                line_width += word_width;
                line_has_text = true;
                continue;
            }
            if word_width <= width + eps {
                // Whole word moves to the next line, count included.
                if line_has_text {
                    events.push(WrapEvent::Newline);
                }
                events.push(WrapEvent::Text(word));
                line_width = word_width;
                line_has_text = true;
                continue;
            }
            // Word cannot fit a line: capital-letter segments, then
            // letters only for a segment that still cannot fit.
            for (segment_index, segment) in word_segments(&job.text, word).into_iter().enumerate() {
                let segment_width = job_range_width(ui, &job, segment.clone(), &style);
                let segment_separator =
                    if segment_index == 0 && line_has_text && separator.is_some() {
                        space_width
                    } else {
                        0.0
                    };
                if line_width + segment_separator + segment_width <= width + eps {
                    if segment_separator > 0.0 {
                        events.push(WrapEvent::Space(separator.clone().unwrap()));
                        line_width += segment_separator;
                    }
                    events.push(WrapEvent::Text(segment));
                    line_width += segment_width;
                    line_has_text = true;
                    continue;
                }
                if segment_width <= width + eps {
                    if line_has_text {
                        events.push(WrapEvent::Newline);
                    }
                    events.push(WrapEvent::Text(segment));
                    line_width = segment_width;
                    line_has_text = true;
                    continue;
                }
                // Last resort: individual letters.
                for (offset, ch) in job.text[segment.clone()].char_indices() {
                    let range = segment.start + offset..segment.start + offset + ch.len_utf8();
                    let char_width = job_range_width(ui, &job, range.clone(), &style);
                    let char_separator = if segment_index == 0
                        && offset == 0
                        && line_has_text
                        && separator.is_some()
                    {
                        space_width
                    } else {
                        0.0
                    };
                    if line_has_text && line_width + char_separator + char_width > width + eps {
                        events.push(WrapEvent::Newline);
                        line_width = 0.0;
                    } else if char_separator > 0.0 {
                        events.push(WrapEvent::Space(separator.clone().unwrap()));
                        line_width += char_separator;
                    }
                    events.push(WrapEvent::Text(range));
                    line_width += char_width;
                    line_has_text = true;
                }
            }
        }
    }

    // Rebuild text and sections from the events, preserving formats.
    let mut text = String::new();
    let mut sections: Vec<egui::text::LayoutSection> = Vec::new();
    let mut last_section = 0usize;
    let push_piece =
        |text: &mut String,
         sections: &mut Vec<egui::text::LayoutSection>,
         piece: &str,
         section_index: usize,
         job: &egui::text::LayoutJob| {
            if piece.is_empty() {
                return;
            }
            let start = text.len();
            text.push_str(piece);
            if let Some(last) = sections.last_mut() {
                let last: &mut egui::text::LayoutSection = last;
                if last.byte_range.end == start
                    && job.sections.get(section_index).is_some_and(|s| {
                        s.format == last.format && s.leading_space == last.leading_space
                    })
                {
                    last.byte_range.end = text.len();
                    return;
                }
            }
            let mut section = job.sections.get(section_index).cloned().unwrap_or_else(|| {
                egui::text::LayoutSection {
                    leading_space: 0.0,
                    byte_range: 0..0,
                    format: egui::TextFormat::simple(style.resolve(ui.style()), Color32::WHITE),
                }
            });
            if !sections.is_empty() {
                section.leading_space = 0.0;
            }
            section.byte_range = start..text.len();
            sections.push(section);
        };
    for event in events {
        match event {
            WrapEvent::Newline => {
                push_piece(&mut text, &mut sections, "\n", last_section, &job);
            }
            WrapEvent::Space(range) => {
                // One space, however the original separator ran.
                let section_index = job
                    .sections
                    .iter()
                    .position(|s| s.byte_range.contains(&range.start))
                    .unwrap_or(last_section);
                last_section = section_index;
                push_piece(&mut text, &mut sections, " ", section_index, &job);
            }
            WrapEvent::Text(range) => {
                let mut cursor = range.start;
                while cursor < range.end {
                    let section_index = job
                        .sections
                        .iter()
                        .position(|s| s.byte_range.contains(&cursor))
                        .unwrap_or(last_section);
                    let end = job
                        .sections
                        .get(section_index)
                        .map(|s| s.byte_range.end.min(range.end))
                        .unwrap_or(range.end)
                        .max(cursor + 1)
                        .min(range.end);
                    // Keep char boundaries when a section ends mid-char
                    // in malformed input; real jobs never do.
                    let mut end = end;
                    while end < range.end && !job.text.is_char_boundary(end) {
                        end += 1;
                    }
                    last_section = section_index;
                    let piece = job.text[cursor..end].to_owned();
                    push_piece(&mut text, &mut sections, &piece, section_index, &job);
                    cursor = end;
                }
            }
        }
    }
    if sections.is_empty() {
        sections.push(egui::text::LayoutSection {
            leading_space: 0.0,
            byte_range: 0..text.len(),
            format: egui::TextFormat::simple(style.resolve(ui.style()), Color32::WHITE),
        });
    }
    job.text = text;
    job.sections = sections;
    job
}

/// `wrapped_list_job` as widget text for labels and buttons.
pub(crate) fn wrapped_list_text(
    ui: &egui::Ui,
    text: impl Into<egui::WidgetText>,
    width: f32,
    style: egui::TextStyle,
) -> egui::WidgetText {
    egui::WidgetText::LayoutJob(std::sync::Arc::new(wrapped_list_job(
        ui,
        text.into(),
        width,
        style,
    )))
}

pub(crate) fn wrapped_text_height(
    ui: &egui::Ui,
    text: egui::WidgetText,
    width: f32,
    style: egui::TextStyle,
) -> f32 {
    let job = wrapped_list_job(ui, text, width, style);
    ui.painter().layout_job(job).size().y
}

/// Shared layout for a text-only selectable row: the exact galley
/// that will be painted and the height that contains it. Measuring
/// and painting must use this one layout; handing the pre-wrapped
/// job to `egui::Button` let its atom layout re-wrap/truncate at a
/// slightly narrower width (empty right-text atom plus gaps), so
/// rows gained a line the virtualised list had not allocated and
/// painted over the next row, or collapsed to an ellipsis.
fn selectable_text_layout(
    ui: &egui::Ui,
    text: egui::WidgetText,
    width: f32,
    right_text: Option<&str>,
) -> (f32, std::sync::Arc<egui::Galley>, f32) {
    selectable_text_layout_reserved(ui, text, width, right_text, 0.0)
}

fn selectable_text_layout_reserved(
    ui: &egui::Ui,
    text: egui::WidgetText,
    width: f32,
    right_text: Option<&str>,
    extra_reserve: f32,
) -> (f32, std::sync::Arc<egui::Galley>, f32) {
    let padding = ui.spacing().button_padding;
    let right = right_text
        .filter(|text| !text.is_empty())
        .map(|text| text_width(ui, text) + ui.spacing().item_spacing.x + extra_reserve)
        .unwrap_or(0.0);
    let full_inner = (width - padding.x * 2.0).max(1.0);
    let inner = (full_inner - right).max(1.0);
    if !list_entry_wrap() {
        let job = wrapped_list_job(ui, text, inner, egui::TextStyle::Button);
        return (row_height(ui), ui.painter().layout_job(job), right);
    }
    // A trailing status must not turn a name that fits the row on
    // its own into a two-line row: that name shares the one line
    // and truncates beside the status (full text on hover). A name
    // that wraps even without the status wraps in the width left
    // beside it, so measure that narrower width or the extra line
    // the status forces would clip.
    let one_line_height =
        wrapped_text_height(ui, text.clone(), full_inner, egui::TextStyle::Button);
    let one_line = one_line_height <= egui::TextStyle::Button.resolve(ui.style()).size * 1.3 + 1.0;
    let mut job = wrapped_list_job(ui, text, inner, egui::TextStyle::Button);
    if one_line {
        job.wrap.max_width = inner;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        return (row_height(ui), ui.painter().layout_job(job), right);
    }
    let galley = ui.painter().layout_job(job);
    // List Entry Size scales the one-line baseline (row_height);
    // multiplying the whole wrapped text height by it as well made
    // two-line rows three to four lines tall at large settings.
    let height = row_height(ui).max(galley.size().y + padding.y * 2.0 + 2.0);
    (height, galley, right)
}

/// The one height for a text-only list row at `width`: the shared
/// one-line row height, growing only when wrapping is enabled and
/// the text genuinely needs more lines. This is exactly the height
/// `selectable_row_sized` allocates for the same inputs, so
/// virtualised lists can declare it up front.
pub fn text_list_row_height(
    ui: &egui::Ui,
    text: impl Into<egui::WidgetText>,
    width: f32,
    right_text: Option<&str>,
) -> f32 {
    selectable_text_layout(ui, text.into(), width, right_text).0
}

/// Height for a plain text label inside a list row, using the same
/// one-line baseline and wrapping rule as selectable text rows.
pub fn list_label_height(ui: &egui::Ui, text: RichText, width: f32) -> f32 {
    if !list_entry_wrap() {
        return row_height(ui);
    }
    let text_height = wrapped_text_height(ui, text.into(), width, egui::TextStyle::Body);
    row_height(ui).max(text_height + 2.0)
}

/// A selectable text-only list row at an explicit width. Short rows
/// all share `row_height`; long names wrap and grow the row when
/// Wrap List Entry Text is enabled, otherwise they truncate with
/// the full text on hover. Painted from the measured galley (see
/// `selectable_text_layout`) rather than through `egui::Button`, so
/// the painted lines always match the allocated height and a
/// wrapped row never collapses to an ellipsis. Exactly one hover
/// tooltip is attached here; callers must pass the complete tooltip
/// as `full_text` instead of adding a second `on_hover_text`.
pub fn selectable_row_sized(
    ui: &mut egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    full_text: &str,
    width: f32,
    right_text: Option<&str>,
) -> egui::Response {
    selectable_row_sized_inner(ui, selected, text, full_text, width, right_text, None)
}

/// `selectable_row_sized` with a compact classification tag pill
/// (Legacy/Unused) at the right edge instead of plain right text.
pub fn selectable_row_tagged(
    ui: &mut egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    full_text: &str,
    width: f32,
    tag: Option<&str>,
) -> egui::Response {
    selectable_row_sized_inner(ui, selected, text, full_text, width, None, tag)
}

fn selectable_row_sized_inner(
    ui: &mut egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    full_text: &str,
    width: f32,
    right_text: Option<&str>,
    tag: Option<&str>,
) -> egui::Response {
    // Reserve the pill width through the plain right-text slot by
    // measuring a padded label, then paint the pill in that slot.
    let tag_reserve = tag.map(|tag| {
        let pill = value_box_width(ui, tag);
        let plain = text_width(ui, tag);
        (pill - plain).max(0.0)
    });
    let (height, galley, right) = selectable_text_layout_reserved(
        ui,
        text.into(),
        width,
        right_text.or(tag),
        tag_reserve.unwrap_or(0.0),
    );
    let padding = ui.spacing().button_padding;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(0.0), height), egui::Sense::click());
    let visuals = ui.style().interact_selectable(&response, selected);
    let painter = ui.painter_at(rect);
    if selected || response.hovered() || response.has_focus() {
        painter.rect(
            rect,
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    painter.galley(
        egui::pos2(
            rect.left() + padding.x,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        visuals.text_color(),
    );
    if let Some(value) = right_text.filter(|text| !text.is_empty()) {
        let job = egui::WidgetText::from(RichText::new(value).weak()).into_layout_job(
            ui.style(),
            egui::FontSelection::Style(egui::TextStyle::Button),
            egui::Align::Max,
        );
        let mut job = (*job).clone();
        job.wrap.max_width = (right - ui.spacing().item_spacing.x).max(1.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let value_galley = painter.layout_job(job);
        painter.galley(
            egui::pos2(
                rect.right() - padding.x - value_galley.size().x,
                rect.center().y - value_galley.size().y / 2.0,
            ),
            value_galley,
            visuals.text_color(),
        );
    }
    if let Some(tag) = tag.filter(|text| !text.is_empty()) {
        paint_classification_tag(ui, &painter, rect, padding.x, tag);
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), full_text)
    });
    response.hover_text_once(full_text)
}

/// Paint the Legacy/Unused pill at the right edge of `rect`,
/// vertically centred, matching `classification_badge`.
fn paint_classification_tag(
    ui: &egui::Ui,
    painter: &egui::Painter,
    rect: egui::Rect,
    padding_x: f32,
    tag: &str,
) {
    let job = egui::WidgetText::from(RichText::new(tag).small().strong().color(GOLD()))
        .into_layout_job(
            ui.style(),
            egui::FontSelection::Style(egui::TextStyle::Small),
            egui::Align::Center,
        );
    let galley = painter.layout_job((*job).clone());
    let pill = egui::Rect::from_center_size(
        egui::pos2(
            rect.right() - padding_x - (galley.size().x + BADGE_HORIZONTAL_PADDING) / 2.0,
            rect.center().y,
        ),
        egui::vec2(
            galley.size().x + BADGE_HORIZONTAL_PADDING,
            galley.size().y + 6.0,
        ),
    );
    painter.rect(
        pill,
        BADGE_RADIUS,
        GOLD().gamma_multiply(0.12),
        egui::Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    painter.galley(
        egui::pos2(
            pill.center().x - galley.size().x / 2.0,
            pill.center().y - galley.size().y / 2.0,
        ),
        galley,
        GOLD(),
    );
}

/// A selectable list row with its icon slots inside the selection
/// rect, name left and an optional value right-aligned in its own
/// colour. The row grows to fit the icon or wrapped name, whichever
/// is taller. If reserving the value would squeeze a name that fits
/// the row on its own, the value moves to a second right-aligned
/// line instead of letter-wrapping the name.
#[allow(clippy::too_many_arguments)]
pub fn selectable_icon_row(
    ui: &mut egui::Ui,
    selected: bool,
    text: RichText,
    full_text: &str,
    width: f32,
    icons: &[Option<egui::TextureHandle>],
    icon_size: f32,
    right_text: Option<(&str, Color32)>,
) -> egui::Response {
    selectable_icon_row_inner(
        ui, selected, text, full_text, width, icons, icon_size, right_text, None,
    )
}

/// `selectable_icon_row` with a compact classification tag pill
/// (Legacy/Unused) at the right edge instead of plain right text.
#[allow(clippy::too_many_arguments)]
pub fn selectable_icon_row_tagged(
    ui: &mut egui::Ui,
    selected: bool,
    text: RichText,
    full_text: &str,
    width: f32,
    icons: &[Option<egui::TextureHandle>],
    icon_size: f32,
    right_text: Option<(&str, Color32)>,
    tag: Option<&str>,
) -> egui::Response {
    selectable_icon_row_inner(
        ui, selected, text, full_text, width, icons, icon_size, right_text, tag,
    )
}

struct IconRowLayout {
    height: f32,
    name_galley: std::sync::Arc<egui::Galley>,
    text_height: f32,
    value_below: bool,
    right_width: f32,
    value_width: f32,
    inner: f32,
    line_height: f32,
}

/// Exact height `selectable_icon_row` allocates for these inputs,
/// so virtualised lists can declare it up front.
#[allow(clippy::too_many_arguments)]
pub fn selectable_icon_row_height(
    ui: &egui::Ui,
    text: &str,
    width: f32,
    icon_count: usize,
    icon_size: f32,
    right_text: Option<&str>,
    tag: Option<&str>,
) -> f32 {
    selectable_icon_row_layout(
        ui,
        RichText::new(text),
        width,
        icon_count,
        icon_size,
        right_text,
        tag,
    )
    .height
}

#[allow(clippy::too_many_arguments)]
fn selectable_icon_row_layout(
    ui: &egui::Ui,
    text: RichText,
    width: f32,
    icon_count: usize,
    icon_size: f32,
    right_text: Option<&str>,
    tag: Option<&str>,
) -> IconRowLayout {
    let padding = ui.spacing().button_padding;
    let gap = ui.spacing().item_spacing.x;
    let icons_width = if icon_count == 0 {
        0.0
    } else {
        icon_size * icon_count as f32 + gap * icon_count as f32
    };
    let inner = (width - padding.x * 2.0 - icons_width).max(24.0);
    // A long status truncates inside the row instead of painting
    // back over the name and icons: it may take at most the inner
    // width left after a minimum name slot and the gap.
    let value_width = right_text.map(|text| text_width(ui, text)).unwrap_or(0.0);
    let tag_width = tag.map(|tag| value_box_width(ui, tag)).unwrap_or(0.0);
    let right_width = (value_width
        + tag_width
        + if value_width > 0.0 && tag_width > 0.0 {
            gap
        } else {
            0.0
        })
    .min((inner - gap - 24.0).max(0.0));
    let name_width = (inner
        - if right_width > 0.0 {
            right_width + gap
        } else {
            0.0
        })
    .max(24.0);
    let plain = text.text().to_owned();
    let name_measured = text_width(ui, &plain);
    // The value-below layout is for icon rows (fuel values beside a
    // large icon). On a text-only row it turned one-line blueprint
    // names with an "Available" status into two-line rows with the
    // name stranded at the top, so there the status shares the line
    // and the name truncates beside it instead.
    let value_below = right_text.is_some()
        && right_width > 0.0
        && icon_count > 0
        && list_entry_wrap()
        && name_measured > name_width
        && name_measured <= inner;
    let effective_name_width = if value_below { inner } else { name_width };
    let mut name_job = wrapped_list_job(
        ui,
        text.into(),
        effective_name_width,
        egui::TextStyle::Button,
    );
    if icon_count == 0 && right_width > 0.0 && name_measured <= inner {
        // One-line name squeezed only by the status: keep it one
        // line (truncated) rather than wrapping it taller.
        name_job.wrap.max_width = name_width;
        name_job.wrap.max_rows = 1;
        name_job.wrap.break_anywhere = true;
    }
    let name_galley = ui.painter().layout_job(name_job);
    let line_height = egui::TextStyle::Button.resolve(ui.style()).size * 1.3;
    let text_height = name_galley.size().y + if value_below { line_height } else { 0.0 };
    let height = row_height(ui)
        .max(icon_size + padding.y * 2.0)
        .max(text_height + padding.y * 2.0 + 2.0);
    IconRowLayout {
        height,
        name_galley,
        text_height,
        value_below,
        right_width,
        value_width,
        inner,
        line_height,
    }
}
#[allow(clippy::too_many_arguments)]
fn selectable_icon_row_inner(
    ui: &mut egui::Ui,
    selected: bool,
    text: RichText,
    full_text: &str,
    width: f32,
    icons: &[Option<egui::TextureHandle>],
    icon_size: f32,
    right_text: Option<(&str, Color32)>,
    tag: Option<&str>,
) -> egui::Response {
    let padding = ui.spacing().button_padding;
    let gap = ui.spacing().item_spacing.x;
    let IconRowLayout {
        height,
        name_galley,
        text_height,
        value_below,
        right_width,
        value_width,
        inner,
        line_height,
    } = selectable_icon_row_layout(
        ui,
        text,
        width,
        icons.len(),
        icon_size,
        right_text.map(|(text, _)| text),
        tag,
    );
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(0.0), height), egui::Sense::click());
    let visuals = ui.style().interact_selectable(&response, selected);
    let painter = ui.painter_at(rect);
    // Match Food/Garden selectable cards: flat card fill when
    // unselected, selected fill when selected, and no outline.
    let fill = if selected {
        SELECTED_FILL()
    } else if response.hovered() {
        WIDGET_HOVER_FILL()
    } else {
        CARD_FILL()
    };
    painter.rect(
        rect,
        ROW_RADIUS,
        fill,
        if response.has_focus() {
            egui::Stroke::new(1_f32, ACCENT())
        } else {
            egui::Stroke::NONE
        },
        egui::StrokeKind::Inside,
    );
    let mut x = rect.left() + padding.x;
    for icon in icons {
        if let Some(texture) = icon {
            let cell = egui::Rect::from_min_size(
                egui::pos2(x, rect.center().y - icon_size / 2.0),
                egui::vec2(icon_size, icon_size),
            );
            let size = texture.size_vec2();
            let scale = (icon_size - 4.0).max(1.0) / size.x.max(size.y).max(1.0);
            let image_rect = egui::Rect::from_center_size(cell.center(), size * scale);
            painter.image(
                texture.id(),
                image_rect,
                egui::Rect::from_min_max(egui::pos2(0., 0.), egui::pos2(1., 1.)),
                Color32::WHITE,
            );
        }
        x += icon_size + gap;
    }
    let text_y = rect.center().y - text_height / 2.0;
    painter.galley(egui::pos2(x, text_y), name_galley, visuals.text_color());
    if let Some((value, color)) = right_text {
        let value_y = if value_below {
            text_y + text_height - line_height / 2.0
        } else {
            rect.center().y
        };
        // One line, truncated to the width reserved above (the
        // full inner width when the value sits below the name).
        let value_width = if value_below { inner } else { right_width };
        let job = egui::WidgetText::from(RichText::new(value).color(text_accent(color)))
            .into_layout_job(
                ui.style(),
                egui::FontSelection::Style(egui::TextStyle::Button),
                egui::Align::Max,
            );
        let mut job = (*job).clone();
        job.wrap.max_width = value_width.max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = painter.layout_job(job);
        painter.galley(
            egui::pos2(
                rect.right() - padding.x - galley.size().x,
                value_y - galley.size().y / 2.0,
            ),
            galley,
            text_accent(color),
        );
    }
    if let Some(tag) = tag.filter(|text| !text.is_empty()) {
        // Tag sits left of the right value when both are present.
        let offset = if right_text.is_some() {
            value_width + gap
        } else {
            0.0
        };
        let tag_rect =
            egui::Rect::from_min_max(rect.min, egui::pos2(rect.right() - offset, rect.bottom()));
        paint_classification_tag(ui, &painter, tag_rect, padding.x, tag);
    }
    response.hover_text_once(full_text)
}

/// A full-width selectable text-only list row.
pub fn selectable_row(
    ui: &mut egui::Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    full_text: &str,
) -> egui::Response {
    selectable_row_sized(ui, selected, text, full_text, ui.available_width(), None)
}

/// A path text field that flexes with the panel: it takes the width
/// left after `reserved` (measured buttons beside it), bounded so it
/// neither collapses nor stretches across a wide window (item 37).
pub fn path_field(
    ui: &mut egui::Ui,
    path: &mut String,
    reserved: f32,
    hint: Option<&str>,
) -> egui::Response {
    let width = (ui.available_width() - reserved).clamp(80.0, 720.0);
    let mut edit = egui::TextEdit::singleline(path).desired_width(width);
    if let Some(hint) = hint {
        edit = edit.hint_text(RichText::new(hint).color(MUTED()));
    }
    ui.add(edit)
}

/// One labelled path-field row with an explicit measured label column.
/// Deliberately not an `egui::Grid`: a grid bootstraps column widths
/// from the previous frame, so inside the wrap-mode scroll areas a
/// label wraps to the minimum column width on frame one ("Pyth / on")
/// and the column never grows back. Here the label column is sized by
/// the caller from measured text and the field takes the rest.
pub fn labelled_path_field(
    ui: &mut egui::Ui,
    label: &str,
    label_width: f32,
    path: &mut String,
) -> egui::Response {
    ui.horizontal(|ui| {
        left_label(ui, label_width, RichText::new(label));
        path_field(ui, path, 0.0, None)
    })
    .inner
}

/// Interaction rules shared by every screen:
///
/// - Destructive actions use `danger_button` (red) and, when they affect
///   a whole plan/list or cannot be undone, a `confirm_window` first.
///   Single-item removal stays instant.
/// - Dialog buttons: Cancel on the left, the confirming (or destructive)
///   action on the right.
/// - Primary actions are normal buttons; small buttons are for in-row
///   secondary actions only (Expand/Collapse all, row Remove, Find on map).
/// - Icon-only buttons are at least 28x28 and always carry a tooltip
///   (`icon_button`); truncated, symbolic and estimate text gets hover
///   recovery or an inline caveat.
/// - Disabled controls explain why via `on_disabled_hover_text`.
/// - Search fields trim the query, offer a clear button and a match
///   count where the list is countable; Ctrl/Cmd+F focuses the screen's
///   search, Escape clears it while focused.
/// - Checkbox = a boolean setting or a done/manual mark; clicking a
///   row's label selects/inspects, the checkbox toggles. Mode switches
///   are selectable values, not checkboxes.
pub fn danger_button(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).color(RED()))
        .fill(RED().gamma_multiply(0.14))
        .wrap_mode(egui::TextWrapMode::Wrap)
}

/// In-row destructive action (the small-button rule above).
pub fn danger_small_button(text: &str) -> egui::Button<'_> {
    danger_button(text).small()
}

/// Icon-only button: minimum 28x28 click target, tooltip required.
pub fn icon_button(ui: &mut egui::Ui, text: &str, tooltip: &str) -> egui::Response {
    ui.add_sized([28., 28.], egui::Button::new(text))
        .hover_text_once(tooltip)
}

/// Shared dialog window: one place for collapsible/resizable
/// defaults, sizing and open-state handling. Screens supply only
/// title, options that differ, and body content.
#[derive(Clone, Default)]
pub struct DialogOptions {
    pub collapsible: bool,
    pub resizable: bool,
    pub default_size: Option<[f32; 2]>,
    pub min_size: Option<[f32; 2]>,
    pub min_width: Option<f32>,
    pub id: Option<&'static str>,
    pub id_owned: Option<String>,
    pub anchor_center: bool,
    pub hide_title_bar: bool,
    pub fixed_size: Option<[f32; 2]>,
}
impl DialogOptions {
    pub fn resizable(mut self) -> Self {
        self.resizable = true;
        self
    }
    pub fn collapsible(mut self) -> Self {
        self.collapsible = true;
        self
    }
    pub fn default_size(mut self, size: [f32; 2]) -> Self {
        self.default_size = Some(size);
        self
    }
    pub fn min_size(mut self, size: [f32; 2]) -> Self {
        self.min_size = Some(size);
        self
    }
    pub fn min_width(mut self, width: f32) -> Self {
        self.min_width = Some(width);
        self
    }
    pub fn id(mut self, id: &'static str) -> Self {
        self.id = Some(id);
        self
    }
    /// Owned identity, for windows that reset to their default
    /// size on every opening by taking a fresh id each time.
    pub fn id_owned(mut self, id: String) -> Self {
        self.id_owned = Some(id);
        self
    }
    pub fn anchor_center(mut self) -> Self {
        self.anchor_center = true;
        self
    }
    /// No title bar, for overlays that carry their own heading
    /// or search field (global search).
    pub fn hide_title_bar(mut self) -> Self {
        self.hide_title_bar = true;
        self
    }
    pub fn fixed_size(mut self, size: [f32; 2]) -> Self {
        self.fixed_size = Some(size);
        self
    }
}
pub fn dialog_window<R>(
    ctx: &egui::Context,
    title: &str,
    open: Option<&mut bool>,
    options: DialogOptions,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    let mut window = egui::Window::new(title)
        .collapsible(options.collapsible)
        .resizable(options.resizable);
    if let Some(id) = options.id {
        window = window.id(egui::Id::new(id));
    }
    if let Some(id) = &options.id_owned {
        window = window.id(egui::Id::new(id));
    }
    if let Some(size) = options.default_size {
        window = window.default_size(size);
    }
    if let Some(size) = options.min_size {
        window = window.min_size(size);
    }
    if let Some(width) = options.min_width {
        window = window.min_width(width);
    }
    if options.anchor_center {
        window = window.anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO);
    }
    if options.hide_title_bar {
        window = window.title_bar(false);
    }
    if let Some(size) = options.fixed_size {
        window = window.fixed_size(size);
    }
    if let Some(open) = open {
        window = window.open(open);
    }
    window.show(ctx, content).and_then(|response| {
        response.inner.map(|inner| egui::InnerResponse {
            inner,
            response: response.response,
        })
    })
}

/// Labelled metric with optional fraction bar, shared by the
/// resource monitor and any future inspector-style meters.
pub fn resource_metric_row(
    ui: &mut egui::Ui,
    label: &str,
    value: Option<String>,
    fraction: Option<f32>,
    missing_text: &str,
) {
    let status = value.as_deref().unwrap_or(missing_text);
    if fraction.is_some() {
        bar_row(ui, Some(label), fraction, status, BAR_HEIGHT_SM);
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).strong());
            if value.is_some() {
                ui.label(status);
            } else {
                ui.label(RichText::new(status).weak());
            }
        });
    }
    ui.add_space(SPACE_XS);
}

/// Confirmation dialog for whole-plan / irreversible actions.
/// Cancel is always left, the destructive action right (red).
/// Returns `Some(true)` to proceed, `Some(false)` on Cancel, the
/// window close button or Escape, and `None` while undecided.
/// Enter never confirms: the destructive click must be deliberate.
pub fn confirm_window(
    ctx: &egui::Context,
    title: &str,
    body: &str,
    confirm_label: &str,
) -> Option<bool> {
    confirm_window_with_labels(ctx, title, body, "Cancel", confirm_label)
}
/// Confirmation with explicit keep/confirm labels, for cases where a
/// plain "Cancel" button would be ambiguous (cancelling an import).
pub fn confirm_window_with_labels(
    ctx: &egui::Context,
    title: &str,
    body: &str,
    keep_label: &str,
    confirm_label: &str,
) -> Option<bool> {
    let mut open = true;
    let mut decision = None;
    dialog_window(
        ctx,
        title,
        Some(&mut open),
        DialogOptions::default().anchor_center(),
        |ui| {
            ui.label(body);
            button_group(ui, |ui| {
                if ui.button(keep_label).clicked() {
                    decision = Some(false);
                }
                if ui.add(danger_button(confirm_label)).clicked() {
                    decision = Some(true);
                }
            });
        },
    );
    if !open || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        decision = Some(false);
    }
    decision
}

/// The one search-query normalisation: trimmed and lowercased, so a
/// leading space never silently breaks a search.
pub fn normalised_query(search: &str) -> String {
    search.trim().to_lowercase()
}

/// Clear (x) button for a search field; shown only while it has text.
/// Returns true when the search was cleared.
pub fn search_clear_button(ui: &mut egui::Ui, search: &mut String) -> bool {
    if search.is_empty() {
        return false;
    }
    let cleared = icon_button(ui, "\u{00d7}", "Clear Search").clicked();
    if cleared {
        search.clear();
    }
    cleared
}

/// Ctrl/Cmd+F focuses this search field; Escape clears it while focused.
/// Call with the field's response. The first search field on a screen
/// wins Ctrl/Cmd+F (the key is consumed), so register the primary
/// search first.
pub fn search_keyboard(ctx: &egui::Context, search: &mut String, response: &egui::Response) {
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
        response.request_focus();
    }
    // TextEdit surrenders focus on Escape before this runs, so accept
    // lost_focus on the same frame as well as has_focus.
    if (response.has_focus() || response.lost_focus())
        && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    {
        search.clear();
    }
}

/// Normal height for a category/group header at `width`: the shared
/// one-line row height, growing only when the title itself wraps.
/// Category headers must never inherit the taller item-card height
/// of the rows below them. The count is part of the title text
/// (`Contacts (9)`), exactly as other list headers append it, so
/// height and painting measure the same string.
pub fn group_header_height(ui: &egui::Ui, title: &str, count: usize, width: f32) -> f32 {
    collapsing_header_height(ui, &format!("{title} ({count})"), width)
}

/// Clickable group header for virtualised lists, where a real
/// CollapsingHeader cannot own the rows below it. Pixel-identical
/// to `collapsing_header`: same fixed triangle slot, title at
/// x=18, count appended to the title, animated triangle, whole
/// row clickable, no hover background or outline. `id_salt` must
/// be stable per group (not per row index) so the triangle
/// animation survives rows shifting as groups open and close.
/// Returns true when clicked; the caller owns the open state and
/// indents the rows below by `COLLAPSING_INDENT`.
/// Animated openness for a virtualised group, sharing the
/// header triangle's animation identity so triangle rotation
/// and body shrink stay in step.
pub fn group_openness(ui: &egui::Ui, id_salt: impl std::hash::Hash, open: bool) -> f32 {
    ui.ctx()
        .animate_bool_responsive(ui.make_persistent_id(("group-header", id_salt)), open)
}

/// Row height while its group animates: the row and the spacing
/// after it shrink together, so the row's stride
/// (`height + spacing_y`) scales with openness and reaches zero
/// when closed. The result ranges over `[-spacing_y, base]`: a
/// negative value is spacing-only — it cancels some or all of
/// the layout spacing after the previous row and must never be
/// allocated as a rect. `exact_height_row` and the virtual list
/// both handle the negative range; flooring at zero instead
/// would leave one spacing gap per collapsed row.
pub fn animated_group_row_height(base: f32, openness: f32, spacing_y: f32) -> f32 {
    (base.max(0.0) + spacing_y.max(0.0)) * openness.clamp(0.0, 1.0) - spacing_y.max(0.0)
}
pub fn group_header_row(
    ui: &mut egui::Ui,
    id_salt: impl std::hash::Hash,
    title: &str,
    count: usize,
    open: bool,
) -> bool {
    let width = ui.available_width().max(0.0);
    // Virtualised callers reserve the declared row height around
    // this; never claim more than that, and never claim the whole
    // remaining panel height in a plain layout.
    let height = group_header_height(ui, title, count, width).min(ui.available_height().max(0.0));
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let openness = group_openness(ui, id_salt, open);
    if ui.is_rect_visible(rect) {
        let text_color = ui.style().interact(&response).text_color();
        paint_collapsing_triangle(ui, rect, openness, text_color);
        let title = format!("{title} ({count})");
        let job = collapsing_title_job(ui, RichText::new(&title).strong().into(), width);
        let galley = ui.painter().layout_job(job);
        let pos = egui::pos2(
            rect.left() + COLLAPSING_INDENT,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, text_color);
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.clicked() {
        // Match CollapsingHeader: no focus outline after a click.
        response.surrender_focus();
        true
    } else {
        false
    }
}

/// A row of buttons or selectable mode labels that stacks whole
/// buttons onto following rows when the panel narrows, instead of
/// squeezing the last button until its label wraps letter by letter
/// (the Map Biomes / Small Caves / Height Slice bug). Labels keep
/// their intrinsic one-line width (`TextWrapMode::Extend`, which
/// egui buttons and selectable labels take from the style), so the
/// wrapped layout can only move a whole button below its neighbours.
/// Use for button-only and segmented groups; rows mixing labels,
/// fields or sliders keep their own measured layout.
/// Non-interactive field label beside selector option buttons:
/// smaller and muted so it never reads as another option.
pub fn field_label(ui: &mut egui::Ui, text: &str) -> egui::Response {
    ui.label(RichText::new(text).small().color(MUTED()))
}
/// Square icon actions for base rows, one shared size and drawing
/// style. Order in rows: Rename, Save, Share, Export 3D, Remove.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BaseIcon {
    Rename,
    Save,
    Share,
    Export3d,
    Remove,
}
pub fn base_icon_size(ui: &egui::Ui) -> f32 {
    row_height(ui).max(28.)
}
pub fn base_icon_button(ui: &mut egui::Ui, icon: BaseIcon, tooltip: &str) -> egui::Response {
    let size = base_icon_size(ui);
    let response = ui.add_sized([size, size], egui::Button::new(""));
    let color = if icon == BaseIcon::Remove {
        RED()
    } else {
        ui.visuals().text_color()
    };
    paint_base_icon(ui, response.rect, icon, color);
    response.hover_text_once(tooltip)
}
/// Paint one base-row icon centred in `rect`, without the
/// button, so other surfaces (global search destination
/// icons) reuse the same drawing.
pub fn paint_base_icon(ui: &egui::Ui, rect: egui::Rect, icon: BaseIcon, color: Color32) {
    let c = rect.center();
    // Glyphs span roughly 1.5-1.76 units, so half the rect
    // fills the slot like the imported destination icons
    // instead of sitting at half their size.
    let unit = rect.width().min(rect.height()) * 0.5;
    let stroke = egui::Stroke::new(1.4_f32, color);
    let p = |x: f32, y: f32| c + egui::vec2(x * unit, y * unit);
    let line = |a: (f32, f32), b: (f32, f32)| {
        ui.painter()
            .line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    };
    let rect = |a: (f32, f32), b: (f32, f32)| {
        ui.painter().rect_stroke(
            egui::Rect::from_two_pos(p(a.0, a.1), p(b.0, b.1)),
            1.,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    match icon {
        BaseIcon::Rename => {
            // Short text cursor with caps.
            line((0., -0.55), (0., 0.55));
            line((-0.3, -0.55), (0.3, -0.55));
            line((-0.3, 0.55), (0.3, 0.55));
        }
        BaseIcon::Save => {
            // Floppy disk.
            rect((-0.75, -0.8), (0.75, 0.8));
            rect((-0.4, -0.8), (0.35, -0.25));
            rect((-0.45, 0.15), (0.45, 0.8));
        }
        BaseIcon::Share => {
            for (x, y) in [(-0.6, 0.), (0.6, -0.65), (0.6, 0.65)] {
                ui.painter().circle_stroke(p(x, y), unit * 0.28, stroke);
            }
            line((-0.35, -0.15), (0.35, -0.5));
            line((-0.35, 0.15), (0.35, 0.5));
        }
        BaseIcon::Export3d => {
            // Cube.
            let top = (0., -0.85);
            let upper_left = (-0.75, -0.42);
            let upper_right = (0.75, -0.42);
            let lower_left = (-0.75, 0.42);
            let lower_right = (0.75, 0.42);
            let bottom = (0., 0.85);
            for (a, b) in [
                (top, upper_left),
                (top, upper_right),
                (upper_left, lower_left),
                (upper_right, lower_right),
                (lower_left, bottom),
                (lower_right, bottom),
                (upper_left, (0., 0.)),
                (upper_right, (0., 0.)),
                ((0., 0.), bottom),
            ] {
                line(a, b);
            }
        }
        BaseIcon::Remove => {
            line((-0.7, -0.45), (0.7, -0.45));
            line((-0.25, -0.75), (0.25, -0.75));
            line((-0.55, -0.2), (-0.42, 0.75));
            line((-0.42, 0.75), (0.42, 0.75));
            line((0.42, 0.75), (0.55, -0.2));
            line((-0.18, -0.05), (-0.14, 0.5));
            line((0.18, -0.05), (0.14, 0.5));
        }
    }
}
pub fn button_group<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal_wrapped(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
        content(ui)
    })
    .inner
}

/// Height of the shared map bottom bar: one button row, sized by
/// the button line height itself so Export Map PNG is never clipped.
/// One-row map footer shared by desktop 2D and 3D: Fit Map at the
/// left edge, the placed/slot counter centred in the bar, and
/// Export Map PNG at the right edge. The optional debug Test Area
/// button sits beside Fit Map, underneath the map rather than
/// over it. The side columns reserve the same width (the wider
/// side), so the counter stays centred in the whole bar rather
/// than in the leftover space. At narrow widths the counter
/// truncates first; button labels stay whole. The bar is exactly
/// one interactive row high, so the map keeps every point the
/// old multi-line status reserve wasted.
/// Returns `(fit_clicked, test_area_clicked, export_clicked)`.
pub fn map_bottom_bar_height(ui: &egui::Ui) -> f32 {
    let button_line = ui
        .painter()
        .layout_no_wrap(
            "Ag".to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .y;
    row_height(ui)
        .max(ui.spacing().interact_size.y)
        .max(button_line + ui.spacing().button_padding.y * 2.0 + 2.0)
}
pub fn map_bottom_bar(
    ui: &mut egui::Ui,
    counter: &str,
    counter_hover: &str,
    export_enabled: bool,
    show_test_area: bool,
) -> (bool, bool, bool) {
    let height = map_bottom_bar_height(ui);
    let width = ui.available_width().max(0.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let button_width = |label: &str| {
        ui.painter()
            .layout_no_wrap(
                label.to_owned(),
                egui::TextStyle::Button.resolve(ui.style()),
                Color32::WHITE,
            )
            .size()
            .x
            + ui.spacing().button_padding.x * 2.0
            + 2.0
    };
    let fit_width = button_width("Fit Map");
    let test_area_width = if show_test_area {
        button_width("Test Area")
    } else {
        0.0
    };
    let export_width = button_width("Export Map PNG");
    let gap = ui.spacing().item_spacing.x;
    let left_width = fit_width
        + if show_test_area {
            gap + test_area_width
        } else {
            0.0
        };
    let side = left_width.max(export_width).min(rect.width() / 2.0);
    let fit_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fit_width, height));
    let test_area_rect = egui::Rect::from_min_size(
        egui::pos2(rect.left() + fit_width + gap, rect.top()),
        egui::vec2(test_area_width, height),
    );
    let export_rect = egui::Rect::from_min_size(
        egui::pos2(rect.right() - export_width, rect.top()),
        egui::vec2(export_width, height),
    );
    let centre_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + side + gap, rect.top()),
        egui::pos2(
            (rect.right() - side - gap).max(rect.left() + side + gap),
            rect.bottom(),
        ),
    );
    let fit_clicked = ui.put(fit_rect, egui::Button::new("Fit Map")).clicked();
    let test_area_clicked = show_test_area
        && ui
            .put(test_area_rect, egui::Button::new("Test Area"))
            .clicked();
    if centre_rect.width() > 0.0 {
        let label_height = ui.text_style_height(&egui::TextStyle::Small);
        let label_rect = egui::Rect::from_center_size(
            centre_rect.center(),
            egui::vec2(centre_rect.width(), label_height),
        );
        ui.put(
            label_rect,
            egui::Label::new(RichText::new(counter).small().color(MUTED()))
                .truncate()
                .show_tooltip_when_elided(false)
                .halign(egui::Align::Center),
        )
        .hover_text_once(counter_hover);
    }
    let export_clicked = ui
        .scope_builder(egui::UiBuilder::new().max_rect(export_rect), |ui| {
            if !export_enabled {
                ui.disable();
            }
            ui.put(export_rect, egui::Button::new("Export Map PNG"))
                .clicked()
        })
        .inner;
    (fit_clicked, test_area_clicked, export_clicked)
}

pub fn expand_collapse_all(ui: &mut egui::Ui, open: &mut Option<bool>) {
    expand_collapse_all_enabled(ui, open, true);
}
/// Expand/Collapse All for lists whose groups are forced open
/// while searching: disabled then, because applying it would
/// mutate the saved closed set invisibly and only take effect
/// when the search clears.
pub fn expand_collapse_all_enabled(ui: &mut egui::Ui, open: &mut Option<bool>, enabled: bool) {
    // Reserve at least the full row height explicitly: these
    // buttons sit directly above a bounded scroll list, and a
    // short allocation let the first list row paint up underneath
    // them. The button group may still stack taller in a narrow
    // panel, so top up its natural height rather than fixing it.
    let height = row_height(ui) / list_entry_scale();
    let start_y = ui.cursor().top();
    button_group(ui, |ui| {
        for (label, value) in [("Expand All", true), ("Collapse All", false)] {
            let button = ui.add_enabled(enabled, egui::Button::new(label).small());
            if enabled {
                if button.clicked() {
                    *open = Some(value);
                }
            } else {
                button.disabled_hover_text_once("Clear the search to expand or collapse groups.");
            }
        }
    });
    let used = ui.cursor().top() - start_y;
    if used < height {
        ui.add_space(height - used);
    }
}

// ------------------------------------------------------------------ card
fn card_frame<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    card_frame_with(ui, CARD_MARGIN, egui::vec2(SPACE_SM, SPACE_SM), content)
}

fn card_frame_with<R>(
    ui: &mut egui::Ui,
    margin: f32,
    spacing: egui::Vec2,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .fill(CARD_FILL())
        .stroke(egui::Stroke::new(1_f32, CARD_STROKE()))
        .inner_margin(margin)
        .corner_radius(CARD_RADIUS)
        .show(ui, |ui| {
            // Frame margins sit outside this width; leave room for them.
            ui.set_width((ui.available_width() - 2. * margin).max(0.));
            ui.spacing_mut().item_spacing = spacing;
            // Cards often sit in egui columns, whose justified
            // layout stretches wrapped label text with weird
            // letter spacing. Card content is always left-aligned
            // with normal spacing; rows that need the full width
            // reserve it explicitly.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), content)
                .inner
        })
        .inner
}
/// The one card frame, full width of its column, with trailing space.
pub fn card<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let result = card_frame(ui, content);
    ui.add_space(SPACE_SM);
    result
}

/// Compact card for the one-screen Setup dashboard: 8pt margins
/// and 4pt item spacing instead of the standard 12/8, same frame,
/// fonts and checkbox sizes. Setup only; other screens keep
/// `card`.
pub fn card_compact<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let result = card_frame_with(ui, SPACE_SM, egui::vec2(SPACE_XS, SPACE_XS), content);
    ui.add_space(SPACE_SM);
    result
}
/// A headline metric: weak title over a large coloured value, in the
/// shared card frame. Sizes to its content (at least
/// `METRIC_MIN_WIDTH`) so it works in a wrapped row and in columns;
/// the value size derives from the user's text size.
/// Text-safe form of a palette colour: the raw accent is a fill/
/// stroke colour and fails text contrast on light fills, so text
/// painted in it uses `accent_text` instead. Other palette
/// colours already meet text contrast in every variant.
pub fn text_accent(color: Color32) -> Color32 {
    if color == ACCENT() {
        ACCENT_TEXT()
    } else {
        color
    }
}
pub fn metric_card(ui: &mut egui::Ui, title: &str, value: &str, color: Color32) {
    let body = egui::TextStyle::Body.resolve(ui.style()).size;
    egui::Frame::new()
        .fill(CARD_FILL())
        .stroke(egui::Stroke::new(1_f32, CARD_STROKE()))
        .inner_margin(CARD_MARGIN)
        .corner_radius(CARD_RADIUS)
        .show(ui, |ui| {
            ui.set_min_width(METRIC_MIN_WIDTH.min(ui.available_width().max(0.)));
            ui.set_max_width((ui.available_width() - 2. * CARD_MARGIN).max(0.));
            ui.spacing_mut().item_spacing = egui::vec2(SPACE_SM, SPACE_XS);
            ui.weak(title);
            ui.label(
                RichText::new(value)
                    .size(body + 5.)
                    .color(text_accent(color)),
            );
        });
}
/// A row of accent metric cards, one per column.
pub fn metric_row(ui: &mut egui::Ui, values: &[(&str, String)]) {
    if values.is_empty() {
        return;
    }
    ui.columns(values.len(), |cols| {
        for (col, (name, value)) in cols.iter_mut().zip(values) {
            metric_card(col, name, value, ACCENT());
        }
    });
    ui.add_space(SPACE_SM);
}

// ----------------------------------------------------------------- badge
/// Total horizontal padding a badge adds around its text.
pub const BADGE_HORIZONTAL_PADDING: f32 = 14.0;
/// The one badge visual: a tinted pill. Returns its response and
/// shows the full text on hover, since rows may truncate around it.
/// Badge whose text wraps instead of truncating to an ellipsis:
/// setup estimate/status badges must stay fully readable in their
/// column, wrapping below the label when narrow.
pub fn badge_wrapped(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let response = egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .inner_margin(egui::Margin::symmetric(
            (BADGE_HORIZONTAL_PADDING / 2.0) as i8,
            3,
        ))
        .corner_radius(BADGE_RADIUS)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .small()
                        .strong()
                        .color(text_accent(color)),
                )
                .wrap_mode(egui::TextWrapMode::Wrap)
                .selectable(false),
            );
        })
        .response;
    response.hover_text_once(text)
}

pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let response = egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .inner_margin(egui::Margin::symmetric(
            (BADGE_HORIZONTAL_PADDING / 2.0) as i8,
            3,
        ))
        .corner_radius(BADGE_RADIUS)
        .show(ui, |ui| {
            ui.add(
                // Truncate inside the column instead of forcing
                // the panel wider; full text stays on hover.
                egui::Label::new(
                    RichText::new(text)
                        .small()
                        .strong()
                        .color(text_accent(color)),
                )
                .wrap_mode(egui::TextWrapMode::Truncate)
                .selectable(false),
            );
        })
        .response;
    response.hover_text_once(text)
}

/// Badge whose hover carries the full short assumption/omission
/// text, instead of repeating the badge label.
pub fn badge_hover(ui: &mut egui::Ui, text: &str, color: Color32, hover: &str) -> egui::Response {
    let response = egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .inner_margin(egui::Margin::symmetric(
            (BADGE_HORIZONTAL_PADDING / 2.0) as i8,
            3,
        ))
        .corner_radius(BADGE_RADIUS)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .small()
                        .strong()
                        .color(text_accent(color)),
                )
                .wrap_mode(egui::TextWrapMode::Truncate)
                .selectable(false),
            );
        })
        .response;
    response.hover_text_once(hover.to_owned())
}

/// Compact Legacy/Unused tag: the one classification badge style
/// shared by Crafting, Encyclopedia, Events and Blueprints rows.
pub fn classification_badge(ui: &mut egui::Ui, text: &str) -> egui::Response {
    badge(ui, text, GOLD())
}

/// Reimport notice for screens classifying rows by reachability
/// evidence: one short badge naming the remedy on hover (the
/// import sections to reimport and the file or marker behind
/// each incomplete evidence leg), instead of presenting
/// unclassified rows as current. Nothing when evidence is
/// complete. Shared by Crafting, Encyclopedia and Blueprints so
/// the notice cannot drift between them.
pub fn classification_reimport_badge(ui: &mut egui::Ui, evidence: &crate::reachability::Evidence) {
    if let Some(notice) = evidence.reimport_notice() {
        badge_hover(ui, "Reimport Required", GOLD(), &notice);
    }
}

/// Width a `value_box` showing `text` needs, so callers can reserve
/// it beside a truncating name and right-align the box.
pub fn value_box_width(ui: &egui::Ui, text: &str) -> f32 {
    let label = ui
        .painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::TextStyle::Small.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .x;
    label + BADGE_HORIZONTAL_PADDING + 2.0
}

/// A separate value element beside a name: one line, never wrapping,
/// truncating with an ellipsis only if `max_width` cannot fit it.
/// The integrity box in Base Planning is the model: the name gives
/// up width first, the value keeps its measured slot.
pub fn value_box(
    ui: &mut egui::Ui,
    text: &str,
    color: Color32,
    tooltip: &str,
    max_width: f32,
) -> egui::Response {
    let width = value_box_width(ui, text).min(max_width.max(0.0));
    let height = ui.text_style_height(&egui::TextStyle::Small) + 6.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            CONTROL_RADIUS,
            color.gamma_multiply(0.14),
            egui::Stroke::new(1.0_f32, color.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink2(egui::vec2(BADGE_HORIZONTAL_PADDING / 2.0, 0.0));
        let job = egui::WidgetText::from(
            RichText::new(text)
                .small()
                .strong()
                .color(text_accent(color)),
        )
        .into_layout_job(
            ui.style(),
            egui::FontSelection::Style(egui::TextStyle::Small),
            egui::Align::Center,
        );
        let mut job = (*job).clone();
        job.wrap.max_width = inner.width().max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.painter().layout_job(job);
        let pos = egui::pos2(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(pos, galley, color);
    }
    response.hover_text_once(tooltip)
}

// ------------------------------------------------------------ search field
/// The one search field: full width of its column (less the reserved
/// clear-button slot, so the field never shifts when text appears),
/// hint in `MUTED`. Callers pass the hint text unchanged ("Search X…").
///
/// This is a screen's primary search: it subsumes the interaction
/// rules – a clear (x) button while it has text, Ctrl/Cmd+F to focus
/// and Escape to clear while focused (`search_keyboard`). Match counts
/// stay at the call site, which owns the countable list, and queries
/// are matched through `normalised_query` (trimmed, lowercased).
pub fn search_field(ui: &mut egui::Ui, query: &mut String, hint: &str) -> egui::Response {
    search_field_impl(ui, query, hint, true, true)
}

/// A secondary search on a screen that already has a primary one:
/// clear button and Escape-to-clear, but no Ctrl/Cmd+F, so the
/// shortcut always lands on the primary search.
pub fn search_field_secondary(ui: &mut egui::Ui, query: &mut String, hint: &str) -> egui::Response {
    search_field_impl(ui, query, hint, false, true)
}

/// A search inside a popup, where Escape belongs to the popup itself:
/// clear button only, no keyboard handling.
pub fn search_field_clear_only(
    ui: &mut egui::Ui,
    query: &mut String,
    hint: &str,
) -> egui::Response {
    search_field_impl(ui, query, hint, false, false)
}

fn search_field_impl(
    ui: &mut egui::Ui,
    query: &mut String,
    hint: &str,
    focus_shortcut: bool,
    escape_clears: bool,
) -> egui::Response {
    ui.horizontal(|ui| {
        // Reserve the clear button (28), the item gap and the
        // field's own frame margins (8): TextEdit desired_width is
        // the inner width, so reserving only 40 made the row 4pt
        // wider than the column once a search showed the clear
        // button. In an auto-sized popup that excess was stored
        // and offered back as available width, widening the
        // scanner target search by 4pt every frame.
        let reserve = 28. + ui.spacing().item_spacing.x + 8.;
        let response = ui.add(
            egui::TextEdit::singleline(query)
                .hint_text(RichText::new(hint).color(MUTED()))
                .desired_width((ui.available_width() - reserve).max(48.)),
        );
        if focus_shortcut {
            search_keyboard(ui.ctx(), query, &response);
        } else if escape_clears
            && (response.has_focus() || response.lost_focus())
            && ui
                .ctx()
                .input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            query.clear();
        }
        search_clear_button(ui, query);
        response
    })
    .inner
}

// ------------------------------------------------------- empty/loading/error
/// Empty-state line: weak text, same presentation on every screen.
pub fn empty_state(ui: &mut egui::Ui, text: impl Into<RichText>) -> egui::Response {
    ui.weak(text)
}
/// Loading line: spinner in its reserved square plus the label, so
/// the spinner never paints over the text.
pub fn loading_row(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) {
    ui.horizontal(|ui| {
        let size = row_height(ui).max(SPINNER_SIZE);
        ui.add_sized([size, size], egui::Spinner::new());
        ui.label(text);
    });
}
/// Error line in the palette red.
pub fn error_label(ui: &mut egui::Ui, text: impl Into<RichText>) -> egui::Response {
    ui.colored_label(RED(), text)
}

// ------------------------------------------------------------ selectable row
/// Frame for a selectable list row: `SELECTED_FILL` and the shared
/// row radius when selected, `unselected_fill` otherwise. The box
/// always spans the full available width, never shrinking to its
/// content, so every row in a list has the same width and the
/// selected highlight reaches the panel edge (less the list inset)
/// however short the name or cost line is.
pub fn selectable_frame<R>(
    ui: &mut egui::Ui,
    selected: bool,
    unselected_fill: Color32,
    margin: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    selectable_frame_response(ui, selected, unselected_fill, margin, content).0
}

/// `selectable_frame` plus the frame's own response/rect.
pub fn selectable_frame_response<R>(
    ui: &mut egui::Ui,
    selected: bool,
    unselected_fill: Color32,
    margin: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, egui::Response) {
    let response = egui::Frame::new()
        .fill(if selected {
            SELECTED_FILL()
        } else {
            unselected_fill
        })
        .inner_margin(margin)
        .corner_radius(ROW_RADIUS)
        .show(ui, |ui| {
            // Pin the content to the width the frame was offered:
            // egui frames otherwise shrink to their content, so a
            // short row painted a narrower box than its neighbours
            // and the highlight stopped short of the panel edge.
            ui.set_min_width(ui.available_width().max(0.0));
            content(ui)
        });
    (response.inner, response.response)
}

/// A selectable frame whose whole row is clickable: icon, text,
/// badges and padding, not just a name label. The click sense is
/// registered behind the contents, so buttons, drag values and
/// hover text inside the row keep working. Labels inside are not
/// text-selectable: a selectable cost/name label sits above the
/// row sense and would swallow the click meant to select the row.
/// The frame height is only known after layout, so the click rect
/// uses the height measured last frame (the caller's estimate on
/// the first frame).
pub fn selectable_frame_clickable<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    selected: bool,
    unselected_fill: Color32,
    margin: f32,
    estimated_height: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (R, egui::Response) {
    let id = ui.id().with(id);
    let height_id = id.with("whole-row-height");
    let height = ui
        .ctx()
        .data_mut(|data| data.get_temp::<f32>(height_id))
        .filter(|height| height.is_finite() && *height > 0.0)
        .unwrap_or(estimated_height);
    let rect = egui::Rect::from_min_size(
        ui.cursor().min,
        egui::vec2(ui.available_width().max(0.0), height),
    );
    let response = ui
        .interact(rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let (inner, frame_response) =
        selectable_frame_response(ui, selected, unselected_fill, margin, |ui| {
            ui.style_mut().interaction.selectable_labels = false;
            content(ui)
        });
    ui.ctx()
        .data_mut(|data| data.insert_temp(height_id, frame_response.rect.height()));
    if response.has_focus() {
        ui.painter().rect_stroke(
            frame_response.rect,
            ROW_RADIUS,
            egui::Stroke::new(1_f32, ACCENT()),
            egui::StrokeKind::Inside,
        );
    }
    (inner, response)
}

// ------------------------------------------------------------------- stat
pub fn stat(ui: &mut egui::Ui, label: &str, value: impl Into<String>, color: Color32) {
    let value = value.into();
    let width = ui.available_width();
    let height = row_height(ui);
    let gap = ROW_GAP;
    // Value is measured and shown in full; the label takes whatever is
    // left and only truncates when genuinely out of room. (A fixed 45/55
    // split truncated "Total Integrity" beside a short number.)
    let value_width = (text_width(ui, &value) + 2.).min((width - gap - 40.).max(0.));
    let label_width = (width - value_width - gap).max(0.);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    paint_truncated(
        ui,
        egui::Rect::from_min_size(rect.min, egui::vec2(label_width, height)),
        RichText::new(label).color(MUTED()),
        false,
    );
    paint_truncated(
        ui,
        egui::Rect::from_min_size(
            egui::pos2(rect.right() - value_width, rect.top()),
            egui::vec2(value_width, height),
        ),
        RichText::new(value).strong().color(text_accent(color)),
        true,
    );
}

/// Two-column label/value grid with the shared spacing and striped
/// rows (the stripe colour comes from the theme's faint background).
pub fn stat_grid<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    stat_grid_columns(ui, id, 2, content)
}
/// `stat_grid` with an explicit column count (timelines, keybinds).
/// Cells wrap within the available width: columns are bounded from
/// the panel width up front, so a long value wraps instead of
/// widening the panel or painting past it, and the first frame
/// cannot bootstrap a column at the interact-size minimum and
/// strand labels wrapping per word inside wrap-mode scroll areas.
pub fn stat_grid_columns<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    columns: usize,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let columns = columns.max(1);
    let available = ui.available_width().max(48.0);
    let spacing_total = GRID_SPACING.x * (columns - 1) as f32;
    // A label column needs enough room for its longest word; a
    // value column gets the rest. One shared cap for every column
    // keeps the grid inside the panel at narrow widths.
    let max_col = ((available - spacing_total) / columns as f32).max(48.0);
    let min_col = (max_col * 0.75).clamp(48.0, 180.0).min(max_col);
    egui::Grid::new(id)
        .num_columns(columns)
        .striped(true)
        .spacing(GRID_SPACING)
        .min_col_width(min_col)
        .max_col_width(max_col)
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            content(ui)
        })
        .inner
}

/// `stat_grid` with a per-column width cap, for property lists whose
/// values must wrap instead of widening the panel.
pub fn stat_grid_capped<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    max_col_width: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let available = ui.available_width().max(48.0);
    let max_col_width = max_col_width
        .min((available - GRID_SPACING.x) / 2.0)
        .max(48.0);
    egui::Grid::new(id)
        .num_columns(2)
        .striped(true)
        .spacing(GRID_SPACING)
        // Values wrap within the cap, but the first frame must not
        // bootstrap columns at the interact-size minimum and strand
        // labels wrapping per word (see `stat_grid_columns`).
        .min_col_width((max_col_width * 0.5).clamp(48.0, 160.0))
        .max_col_width(max_col_width)
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            content(ui)
        })
        .inner
}

/// Label/value rows with unequal columns: the label column takes
/// the larger share, sized to its longest label where the panel
/// allows, so a two-word label such as "Power Production" stays
/// on one line at narrow panel widths instead of wrapping per
/// word beside a short numeric value. An optional badge sits
/// beside the label, wrapping below it inside the label column
/// when the panel is too narrow for both. Used by Inspect, whose
/// values are mostly short; `stat_grid` keeps its equal columns
/// for the screens already using it.
pub fn stat_rows(ui: &mut egui::Ui, rows: &[(String, Option<&str>, String)]) {
    if rows.is_empty() {
        return;
    }
    let gap = ROW_GAP;
    let available = ui.available_width().max(64.0);
    let usable = (available - gap - 8.0).max(48.0);
    // Side-by-side columns sized to the longest row that fits
    // that way. A row whose label and value cannot fit side by
    // side stacks instead: label (badge beside it when it fits)
    // on top, value below at full width, wrapping there if it
    // is longer than the panel. Nothing truncates.
    let fitting_value = rows
        .iter()
        .filter(|(label, _, value)| text_width(ui, label) + text_width(ui, value) <= usable)
        .map(|(_, _, value)| text_width(ui, value))
        .fold(0.0_f32, f32::max);
    let column_value_width = fitting_value.max(24.0).min(usable - 24.0);
    let column_label_width = (usable - column_value_width).max(24.0);
    for (index, (label, badge_text, value)) in rows.iter().enumerate() {
        let label_text_width = text_width(ui, label);
        let stacked = label_text_width + text_width(ui, value) > usable;
        let (label_width, value_width) = if stacked {
            (usable, usable)
        } else {
            (column_label_width, column_value_width)
        };
        let badge_width = badge_text.map(|text| text_width(ui, text) + BADGE_HORIZONTAL_PADDING);
        let badge_beside =
            badge_width.is_some_and(|width| label_text_width + SPACE_SM + width <= label_width);
        let label_height = wrapped_text_height(
            ui,
            egui::WidgetText::from(label.as_str()),
            if badge_beside {
                label_text_width
            } else {
                label_width
            },
            egui::TextStyle::Body,
        );
        let badge_height = if badge_text.is_some() {
            wrapped_text_height(
                ui,
                egui::WidgetText::from(RichText::new(badge_text.unwrap()).small().strong()),
                label_width,
                egui::TextStyle::Small,
            ) + 6.0
        } else {
            0.0
        };
        let label_cell_height = if badge_text.is_some() && !badge_beside {
            label_height + SPACE_XS + badge_height
        } else {
            label_height.max(badge_height)
        };
        let value_height = wrapped_text_height(
            ui,
            egui::WidgetText::from(value.as_str()),
            value_width,
            egui::TextStyle::Body,
        );
        let row_height = if stacked {
            label_cell_height + SPACE_XS + value_height + 4.0
        } else {
            label_cell_height.max(value_height) + 4.0
        };
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(available, row_height), egui::Sense::hover());
        if index % 2 == 1 {
            ui.painter()
                .rect_filled(rect, 2.0, ui.visuals().faint_bg_color);
        }
        let inner = rect.shrink2(egui::vec2(4.0, 2.0));
        // Paint the label manually, left-aligned: a sized egui
        // Label centres its text in the slot.
        let mut job = egui::WidgetText::from(label.as_str())
            .into_layout_job(
                ui.style(),
                egui::FontSelection::Style(egui::TextStyle::Body),
                egui::Align::Min,
            )
            .as_ref()
            .clone();
        job.wrap.max_width = if badge_beside {
            label_text_width + 4.0
        } else {
            label_width
        };
        let galley = ui.painter().layout_job(job);
        ui.painter()
            .galley(inner.min, galley, ui.visuals().text_color());
        if let Some(badge_text) = badge_text {
            let badge_rect = if badge_beside {
                egui::Rect::from_min_size(
                    egui::pos2(inner.left() + label_text_width + SPACE_SM, inner.top()),
                    egui::vec2(badge_width.unwrap_or(label_width), badge_height),
                )
            } else {
                egui::Rect::from_min_size(
                    egui::pos2(inner.left(), inner.top() + label_height + SPACE_XS),
                    egui::vec2(
                        badge_width.unwrap_or(label_width).min(label_width),
                        badge_height,
                    ),
                )
            };
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(badge_rect)
                    .layout(egui::Layout::left_to_right(egui::Align::Min)),
            );
            badge(&mut child, badge_text, MUTED());
        }
        // Value wraps in its column, right-aligned, never
        // ellipsis-truncated.
        let mut value_job = egui::WidgetText::from(value.as_str())
            .into_layout_job(
                ui.style(),
                egui::FontSelection::Style(egui::TextStyle::Body),
                egui::Align::Max,
            )
            .as_ref()
            .clone();
        value_job.wrap.max_width = value_width;
        value_job.wrap.break_anywhere = false;
        let value_galley = ui.painter().layout_job(value_job);
        let value_top = if stacked {
            inner.top() + label_cell_height + SPACE_XS
        } else {
            inner.top()
        };
        let value_pos = egui::pos2(inner.right() - value_galley.size().x, value_top);
        ui.painter()
            .galley(value_pos, value_galley, ui.visuals().text_color());
    }
}

/// Measure one line of body text without wrapping.
pub fn text_width(ui: &egui::Ui, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            Color32::WHITE,
        )
        .size()
        .x
}

/// Paint one line of text inside `rect`, truncating with an ellipsis.
/// Manual painting: `allocate_ui_at_rect` with a right-to-left layout
/// does not constrain the child width, so labels escape their rect.
pub fn paint_truncated(ui: &egui::Ui, rect: egui::Rect, text: RichText, right: bool) {
    let color = ui.style().visuals.text_color();
    let job = egui::WidgetText::from(text).into_layout_job(
        ui.style(),
        egui::FontSelection::Style(egui::TextStyle::Body),
        if right {
            egui::Align::Max
        } else {
            egui::Align::Min
        },
    );
    let mut job = (*job).clone();
    job.wrap.max_width = rect.width().max(0.);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let x = if right {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    let pos = egui::pos2(x, rect.center().y - galley.size().y / 2.);
    ui.painter().galley(pos, galley, color);
}

// -------------------------------------------------------------- progress row
/// One-line label in an exact-width slot, left-aligned, truncating
/// with the full text on hover. (A sized egui Label centres its text
/// in the slot, which stranded row titles mid-panel.)
pub fn truncated_label(
    ui: &mut egui::Ui,
    width: f32,
    text: RichText,
    full_text: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width.max(0.0), row_height(ui)),
        egui::Sense::hover(),
    );
    paint_truncated(ui, rect, text, false);
    response.hover_text_once(full_text)
}

/// A filesystem path on one line, truncating to the column with
/// the full path on hover. A plain weak label let a long
/// unbreakable path widen the scroll content, which expanded the
/// panel frame past the width the user dragged it to.
pub fn path_label(ui: &mut egui::Ui, path: &str) -> egui::Response {
    truncated_label(
        ui,
        ui.available_width().max(0.0),
        RichText::new(path).weak(),
        path,
    )
}

/// A left-aligned label inside a list row. Unlike `truncated_label`
/// (status bars and table cells, which must stay one line), this
/// grows to fit wrapped text when wrapping is enabled.
pub fn list_label(
    ui: &mut egui::Ui,
    width: f32,
    text: RichText,
    full_text: &str,
) -> egui::Response {
    let height = list_label_height(ui, text.clone(), width);
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(0.0), height), egui::Sense::click());
    let color = ui.style().visuals.text_color();
    let job = wrapped_list_job(ui, text.into(), rect.width(), egui::TextStyle::Body);
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(rect.left(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
    response.hover_text_once(full_text)
}

/// Paint a progress bar with a visible background track and an
/// optional in-bar label.
///
/// Atlas sets egui's extreme background to the panel fill for
/// scrollbar tracks, which makes `egui::ProgressBar`'s own track
/// invisible and leaves only its minimum-width fill blob at zero.
/// Painting the track and fill directly keeps the full bar readable
/// at every fraction, including 0%.
/// Paint a progress bar with its percentage/status inside the bar,
/// left-aligned with normal text padding. The part of the text over
/// the fill uses black or white, whichever contrasts with that fill;
/// the part over the track uses the theme text colour. Splitting the
/// text at the fill boundary keeps it readable at every fraction and
/// in every theme, including while the fill crosses the text.
pub fn paint_progress_bar_label(
    ui: &egui::Ui,
    rect: egui::Rect,
    fraction: f32,
    fill: Color32,
    label: Option<&str>,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, BAR_RADIUS, TEXT_EDIT_FILL());
    painter.rect_stroke(
        rect,
        BAR_RADIUS,
        egui::Stroke::new(1_f32, CARD_STROKE()),
        egui::StrokeKind::Inside,
    );
    let fraction = if fraction.is_finite() {
        fraction.clamp(0., 1.)
    } else {
        0.
    };
    let fill_width = if fraction > 0. {
        (rect.width() * fraction).max((BAR_RADIUS as f32 * 2.).min(rect.width()))
    } else {
        0.
    };
    if fill_width > 0. {
        let fill_rect = egui::Rect::from_min_size(rect.min, egui::vec2(fill_width, rect.height()));
        painter.rect_filled(fill_rect, BAR_RADIUS, fill);
    }
    let Some(label) = label.filter(|label| !label.is_empty()) else {
        return;
    };
    let small = egui::TextStyle::Small.resolve(ui.style()).size;
    let font = egui::FontId::proportional(small.min((rect.height() - 3.).max(9.)));
    let max_width = (rect.width() - TEXT_PAD * 2.).max(0.);
    let job = egui::WidgetText::from(RichText::new(label).size(font.size)).into_layout_job(
        ui.style(),
        egui::FontSelection::FontId(font),
        egui::Align::Min,
    );
    let mut job = (*job).clone();
    job.wrap.max_width = max_width;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = painter.layout_job(job);
    let pos = egui::pos2(
        rect.left() + TEXT_PAD,
        rect.center().y - galley.size().y / 2.,
    );
    let text_rect = egui::Rect::from_min_size(pos, galley.size());
    let fill_edge = rect.left() + fill_width;
    if fill_edge <= text_rect.left() {
        painter.with_clip_rect(rect).galley(pos, galley, TEXT());
    } else if fill_edge >= text_rect.right() {
        painter
            .with_clip_rect(rect)
            .galley(pos, galley, contrasting_text(fill));
    } else {
        let fill_clip = egui::Rect::from_min_max(rect.min, egui::pos2(fill_edge, rect.bottom()));
        let track_clip = egui::Rect::from_min_max(egui::pos2(fill_edge, rect.top()), rect.max);
        painter
            .with_clip_rect(fill_clip)
            .galley(pos, galley.clone(), contrasting_text(fill));
        painter
            .with_clip_rect(track_clip)
            .galley(pos, galley, TEXT());
    }
}

fn contrasting_text(background: Color32) -> Color32 {
    let luminance = 0.2126 * background.r() as f32
        + 0.7152 * background.g() as f32
        + 0.0722 * background.b() as f32;
    if luminance > 140. {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// Label, progress bar and status text on one row with exact rects.
///
/// On a text bar (`standard_bar_height`, or the pinned import/job
/// heights) the percentage/status sits inside the bar at the left,
/// so a floating control over the bar's right end cannot cover it.
/// The no-text meter (`BAR_HEIGHT_SM`) is too short for in-bar
/// text, so its status stays outside at the right. The label
/// truncates and the bar flexes, so nothing overlaps at any width.
pub fn bar_row(
    ui: &mut egui::Ui,
    label: Option<&str>,
    fraction: Option<f32>,
    status: &str,
    bar_height: f32,
) {
    bar_row_fill(ui, label, fraction, status, bar_height, None)
}
/// `bar_row` with an explicit fill colour (status-coloured meters);
/// `None` uses the theme accent.
pub fn bar_row_fill(
    ui: &mut egui::Ui,
    label: Option<&str>,
    fraction: Option<f32>,
    status: &str,
    bar_height: f32,
    fill: Option<Color32>,
) {
    let width = ui.available_width();
    let height = bar_height.max(row_height(ui));
    let gap = ROW_GAP;
    let status_inside = bar_height >= BAR_HEIGHT;
    let status_width = if status_inside {
        0.
    } else {
        (text_width(ui, status) + 2.).min(width * 0.4)
    };
    let label_width = label.map_or(0., |_| {
        (width * 0.32)
            .clamp(0., 230.)
            .min((width - status_width - gap * 2. - 80.).max(0.))
    });
    let bar_width = (width
        - status_width
        - label_width
        - gap
            * if label.is_some() || !status_inside {
                1.
            } else {
                0.
            }
        - if label.is_some() && !status_inside {
            gap
        } else {
            0.
        })
    .max(BAR_MIN_WIDTH);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let mut x = rect.left();
    if let Some(label) = label {
        let label_rect =
            egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(label_width, height));
        paint_truncated(ui, label_rect, RichText::new(label), false);
        x += label_width + gap;
    }
    let bar_rect = egui::Rect::from_min_size(
        egui::pos2(x, rect.center().y - bar_height / 2.),
        egui::vec2(bar_width, bar_height),
    );
    paint_progress_bar_label(
        ui,
        bar_rect,
        fraction.unwrap_or(0.),
        fill.unwrap_or(ACCENT()),
        status_inside.then_some(status),
    );
    if !status_inside {
        let status_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - status_width, rect.top()),
            egui::vec2(status_width, height),
        );
        paint_truncated(ui, status_rect, RichText::new(status), true);
    }
}

// ------------------------------------------------------------------ slider
/// Slider whose rail flexes so rail + value + text fit the available
/// width. `text` is the slider's label and `value_sample` a widest-
/// case rendering of its value including any suffix (e.g. `"2000 m"`);
/// both are measured in the current font instead of hand-counting
/// characters, so the reserve follows the user's text size. Units
/// belong in the value suffix (`" m"`, `" m/s"`, `"×"`), not in
/// parentheses in the label.
pub fn slider(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    text: &str,
    value_sample: &str,
) -> egui::Response {
    slider_with_max_width(ui, slider, text, value_sample, SLIDER_MAX_WIDTH)
}

/// Like `slider`, but the rail never grows past the compact layer
/// width. The value and label still sit to the right of the rail.
pub fn compact_slider(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    text: &str,
    value_sample: &str,
) -> egui::Response {
    slider_with_max_width(ui, slider, text, value_sample, COMPACT_SLIDER_WIDTH)
}

/// Compact slider with its current label to the right of the rail,
/// on the same row, instead of a label above a full-width rail.
/// `widest_label_width` reserves room for the longest label the
/// caller can show, so the rail does not resize as the label
/// changes; in a narrow panel the rail shrinks first and the
/// label wraps beside it rather than forcing the panel wider.
pub fn compact_slider_with_side_label(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    label: &str,
    widest_label_width: f32,
    salt: &str,
) -> egui::Response {
    let id = ui.make_persistent_id(("atlas-slider", salt));
    ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
        ui.horizontal(|ui| {
            let label_width = widest_label_width;
            let previous = ui.spacing().slider_width;
            ui.spacing_mut().slider_width = compact_side_label_rail_width(
                ui.available_width(),
                label_width,
                ui.spacing().item_spacing.x,
            );
            let response = ui.add(slider);
            ui.spacing_mut().slider_width = previous;
            ui.add(egui::Label::new(RichText::new(label).strong()).wrap());
            response
        })
        .inner
    })
    .inner
}

/// Rail width for `compact_slider_with_side_label`: capped at the
/// compact width, shrunk to leave room for the widest label, and
/// never below the slider minimum unless the row itself is
/// narrower than that.
fn compact_side_label_rail_width(available: f32, label_width: f32, spacing: f32) -> f32 {
    (available - label_width - spacing)
        .clamp(SLIDER_MIN_WIDTH, COMPACT_SLIDER_WIDTH)
        .min((available - spacing).max(24.0))
}

fn slider_with_max_width(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    text: &str,
    value_sample: &str,
    max_width: f32,
) -> egui::Response {
    // A stable id from the label, not the auto-id sequence: a
    // conditional widget appearing or disappearing above the
    // slider (the old Power Generation "Example" label did this
    // mid-drag) must not change the slider's id and drop the
    // drag. Loop callers already push_id per row, so equal
    // labels in different rows stay distinct.
    let salt = if text.is_empty() { value_sample } else { text };
    if salt.is_empty() {
        slider_inner(ui, slider, text, value_sample, max_width)
    } else {
        // push_id alone still mixes the parent auto-id sequence
        // into the child unique id, so use a global scope seeded
        // from the parent's stable id plus the label.
        let id = ui.make_persistent_id(("atlas-slider", salt));
        ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
            slider_inner(ui, slider, text, value_sample, max_width)
        })
        .inner
    }
}

fn slider_inner(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    text: &str,
    value_sample: &str,
    max_width: f32,
) -> egui::Response {
    // Value box: measured text plus DragValue padding; label measured
    // as-is. Two item gaps separate rail, value and label.
    let reserved = if text.is_empty() && value_sample.is_empty() {
        0.
    } else {
        text_width(ui, value_sample) + 24. + text_width(ui, text) + 2. * ui.spacing().item_spacing.x
    };
    let previous = ui.spacing().slider_width;
    if !text.is_empty() && ui.available_width() < reserved + SLIDER_MIN_WIDTH {
        // Narrow panel or large text: label above, rail and value
        // below, instead of the row forcing the panel wider.
        ui.label(text);
        let value_reserved = text_width(ui, value_sample) + 24. + ui.spacing().item_spacing.x;
        ui.spacing_mut().slider_width = (ui.available_width() - value_reserved)
            .clamp(24.0, max_width)
            .min((ui.available_width() - value_reserved).max(24.0));
        let response = ui.add(slider.text(""));
        ui.spacing_mut().slider_width = previous;
        return response;
    }
    ui.spacing_mut().slider_width = (ui.available_width() - reserved)
        .clamp(SLIDER_MIN_WIDTH, max_width)
        .min((ui.available_width() - reserved).max(24.0));
    let response = ui.add(slider);
    ui.spacing_mut().slider_width = previous;
    response
}

/// Compact slider inside a wrapped toolbar row. Unlike `slider`,
/// the rail stays at the toolbar width instead of expanding to fill
/// the panel. If the whole control (rail, value and label) does not
/// fit in the space left on the current row, it moves whole to the
/// next row and then shrinks its rail to that row. This prevents
/// egui placing the rail on one row while clipping the value label
/// beyond the panel edge.
pub fn wrapped_toolbar_slider(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    text: &str,
    value_sample: &str,
) -> egui::Response {
    // Wrap decision in the parent row, before the stable-id
    // scope: inside the scope the cursor/max_rect no longer
    // describe the space left on this row.
    let reserved = text_width(ui, value_sample)
        + 24.
        + text_width(ui, text)
        + 2. * ui.spacing().item_spacing.x;
    let desired = SLIDER_WIDTH + reserved;
    // `available_width` inside a wrapped row is the full row width,
    // not the space left after earlier controls. Measure from the
    // cursor to the row's right edge instead; using available_width
    // was why the rail was placed and its label clipped.
    let remaining = (ui.max_rect().right() - ui.cursor().min.x).max(0.0);
    if remaining < desired {
        ui.end_row();
    }
    let remaining = (ui.max_rect().right() - ui.cursor().min.x).max(0.0);
    let salt = if text.is_empty() { value_sample } else { text };
    if salt.is_empty() {
        wrapped_toolbar_slider_inner(ui, slider, reserved, remaining)
    } else {
        let id = ui.make_persistent_id(("atlas-slider", salt));
        ui.scope_builder(egui::UiBuilder::new().id(id), |ui| {
            wrapped_toolbar_slider_inner(ui, slider, reserved, remaining)
        })
        .inner
    }
}

fn wrapped_toolbar_slider_inner(
    ui: &mut egui::Ui,
    slider: egui::Slider<'_>,
    reserved: f32,
    remaining: f32,
) -> egui::Response {
    let previous = ui.spacing().slider_width;
    ui.spacing_mut().slider_width = (remaining - reserved)
        .clamp(SLIDER_MIN_WIDTH, SLIDER_WIDTH)
        .min((remaining - reserved).max(24.0));
    let response = ui.add(slider);
    ui.spacing_mut().slider_width = previous;
    response
}

// ----------------------------------------------------------------- combo box
/// Full-width combo box for sidebars and forms: the closed control
/// spans its column instead of shrinking to the selected text.
pub fn combo_box<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    selected_text: impl Into<egui::WidgetText>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(selected_text)
        .show_ui(ui, content)
}
/// `combo_box` whose popup holds a search field: clicks inside the
/// popup (selecting the search field, typing, clearing) must not
/// close it, so it only closes on a click outside, Escape, or the
/// caller closing it after a selection.
pub fn combo_box_searchable<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    selected_text: impl Into<egui::WidgetText>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    egui::ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(selected_text)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show_ui(ui, content)
}
/// `combo_box` with the one label pattern: a weak label above it.
/// The id is derived from the label, as `ComboBox::from_label` did.
pub fn labelled_combo_box<R>(
    ui: &mut egui::Ui,
    label: &str,
    selected_text: impl Into<egui::WidgetText>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    ui.weak(label);
    combo_box(ui, label, selected_text, content)
}
pub fn section(ui: &mut egui::Ui, title: &str, body: &str) {
    if body.trim().is_empty() {
        return;
    }
    card(ui, |ui| {
        ui.strong(title);
        ui.add(egui::Label::new(body).wrap().halign(egui::Align::Min));
    });
}
/// Caption background and text from the current palette, so a
/// Light theme gets a pale caption with dark text instead of dark
/// text on the old hardcoded dark background.
fn map_caption_colors() -> (Color32, Color32) {
    let panel = PANEL_FILL();
    (
        Color32::from_rgba_unmultiplied(panel.r(), panel.g(), panel.b(), 205),
        TEXT(),
    )
}
/// Truncate one line to a pixel width with an ellipsis, measuring
/// with the painter so diagram labels never run past their rect.
pub fn truncate_to_width(
    painter: &egui::Painter,
    text: &str,
    font: &egui::FontId,
    max_width: f32,
) -> String {
    let max_width = max_width.max(1.);
    if painter
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
        .size()
        .x
        <= max_width
    {
        return text.to_owned();
    }
    let mut kept: Vec<char> = text.chars().collect();
    while !kept.is_empty() {
        kept.pop();
        let candidate: String = kept.iter().collect::<String>() + "…";
        if painter
            .layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE)
            .size()
            .x
            <= max_width
        {
            return candidate;
        }
    }
    "…".to_owned()
}

/// Shared painted diagram label: truncates each line to
/// `max_width`, then clamps the label rect inside the painter's
/// clip rect so it cannot run off a map or diagram edge.
pub fn painted_label(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_width: f32,
) -> egui::Rect {
    let clipped = text
        .lines()
        .map(|line| truncate_to_width(painter, line, &font, max_width))
        .collect::<Vec<_>>()
        .join("\n");
    let galley = painter.layout_no_wrap(clipped, font, color);
    let mut rect = anchor.anchor_size(pos, galley.size());
    let clip = painter.clip_rect();
    if rect.width() <= clip.width() {
        rect = rect.translate(egui::vec2(
            (clip.left() - rect.left()).max(0.) + (clip.right() - rect.right()).min(0.),
            0.,
        ));
    }
    if rect.height() <= clip.height() {
        rect = rect.translate(egui::vec2(
            0.,
            (clip.top() - rect.top()).max(0.) + (clip.bottom() - rect.bottom()).min(0.),
        ));
    }
    painter.with_clip_rect(clip).galley(rect.min, galley, color);
    rect
}

/// Keep map labels readable against pale sand as well as dark depth shading.
/// The caption truncates to the painter clip width and clamps
/// inside it, so long names cannot run off the map edge.
/// Painted size (including caption padding) for one caption line.
/// Shared map caption font; screens must not declare literal
/// font sizes for map labels.
pub fn map_caption_font() -> egui::FontId {
    egui::FontId::proportional(11.0)
}

pub fn map_caption_size(painter: &egui::Painter, text: &str, font: &egui::FontId) -> egui::Vec2 {
    let max_width = (painter.clip_rect().width() - 10.).max(1.);
    let clipped = truncate_to_width(painter, text, font, max_width);
    painter
        .layout_no_wrap(clipped, font.clone(), Color32::WHITE)
        .size()
        + egui::vec2(10., 6.)
}
/// Draw a caption in exactly this rect (no clamping shift), for
/// collision-placed labels whose rect was already chosen.
pub fn map_caption_at(painter: &egui::Painter, rect: egui::Rect, text: &str, font: egui::FontId) {
    let (background, text_color) = map_caption_colors();
    let max_width = (rect.width() - 10.).max(1.);
    let clipped = truncate_to_width(painter, text, &font, max_width);
    let galley = painter.layout_no_wrap(clipped, font, text_color);
    painter.rect_filled(rect, 3., background);
    painter.galley(rect.min + egui::vec2(5., 3.), galley, text_color);
}
pub fn map_caption(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: &str,
    font: egui::FontId,
) {
    let (background, text_color) = map_caption_colors();
    let max_width = (painter.clip_rect().width() - 10.).max(1.);
    let clipped = truncate_to_width(painter, text, &font, max_width);
    let galley = painter.layout_no_wrap(clipped, font, text_color);
    let mut rect = anchor.anchor_size(pos, galley.size());
    let clip = painter.clip_rect();
    rect = rect.translate(egui::vec2(
        (clip.left() + 5. - rect.left()).max(0.) + (clip.right() - 5. - rect.right()).min(0.),
        (clip.top() + 3. - rect.top()).max(0.) + (clip.bottom() - 3. - rect.bottom()).min(0.),
    ));
    painter.rect_filled(rect.expand2(egui::vec2(5., 3.)), 3., background);
    painter.galley(rect.min, galley, text_color);
}
/// Wrapped variant for conditional map status lines, which overlay
/// the map instead of reserving permanent footer height. Returns
/// the painted background rect so callers can stack lines.
pub fn map_caption_wrapped(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: &str,
    font: egui::FontId,
    max_width: f32,
) -> egui::Rect {
    let (background, text_color) = map_caption_colors();
    let galley = painter.layout(text.into(), font, text_color, max_width.max(40.0));
    let rect = anchor.anchor_size(pos, galley.size());
    let painted = rect.expand2(egui::vec2(5., 3.));
    painter.rect_filled(painted, 3., background);
    painter.galley(rect.min, galley, text_color);
    painted
}
pub fn coordinates(ui: &mut egui::Ui, p: [f32; 3]) {
    ui.horizontal_wrapped(|ui| {
        for (axis, value) in ["X", "Y", "Z"].into_iter().zip(p) {
            ui.label(RichText::new(axis).small().color(MUTED()));
            ui.label(RichText::new(format!("{value:.1}")).monospace());
        }
    });
    if p[1].is_finite() {
        stat(
            ui,
            if p[1] > 0. { "Elevation" } else { "Depth" },
            format!("{:.1} m", p[1].abs()),
            ACCENT(),
        );
    }
}

/// Vertical-only scroll area whose viewport is capped at the
/// available width. A plain vertical area reports content width as
/// its minimum and can widen a resizable panel; a both-axes
/// viewport with horizontal scrolling disabled keeps the cap while
/// never showing a horizontal scrollbar. Content is pinned and
/// wraps, so nothing needs horizontal scrolling.
pub fn vertical_scroll_area() -> egui::ScrollArea {
    egui::ScrollArea::both()
        .hscroll(false)
        .min_scrolled_width(0.)
}

/// Keep a resizable sidebar's outer viewport independent of its content width.
/// Text wraps to the pinned width; scrolling is vertical only.
pub fn sidebar_scroll<R>(
    ui: &mut egui::Ui,
    id: &str,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    sidebar_scroll_pill(ui, id, true, content)
}

/// `sidebar_scroll` where `pill_overlaps` says whether the floating
/// game switcher (bottom-right) can cover this panel's last rows.
/// Left-hand panels pass false: no clearance gap at their bottom.
pub fn sidebar_scroll_pill<R>(
    ui: &mut egui::Ui,
    id: &str,
    pill_overlaps: bool,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let width = ui.available_width();
    vertical_scroll_area()
        .id_salt(id)
        .auto_shrink([false, false])
        .max_width(width)
        .max_height(ui.available_height())
        .show(ui, |ui| {
            // Pin content to the viewport so rows size to the panel
            // instead of widening the scroll content frame by frame.
            // Separators and bars span the column less the small
            // scrollbar inset (see `SCROLLBAR_INSET`).
            let content_width = (width - SCROLLBAR_INSET).max(24.);
            ui.set_width(content_width);
            ui.set_max_width(content_width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            ui.spacing_mut().text_edit_width = (content_width - 8.).max(24.);
            ui.spacing_mut().slider_width =
                (content_width - 150.).clamp(SLIDER_MIN_WIDTH, SLIDER_MAX_WIDTH);
            let result = content(ui);
            if pill_overlaps {
                // The floating game switcher overlays the bottom-right;
                // pad so the last rows can scroll clear of it.
                ui.add_space(crate::game_profile::switcher_clearance());
            }
            result
        })
        .inner
}

/// A list scroll area whose viewport cannot be widened by its contents.
/// The viewport is capped at the available width and the content is
/// pinned narrower than it, so rows wrap instead of widening a
/// resizable panel. Scrolling is vertical only.
pub fn bounded_list_scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    max_height: Option<f32>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let viewport_width = ui.available_width();
    let mut area = vertical_scroll_area()
        .id_salt(id)
        .auto_shrink([false, false])
        .max_width(viewport_width);
    // Always bound the viewport to the height actually remaining
    // below the header controls, so the scroll area can never
    // paint its first row up over them.
    let remaining = ui.available_height();
    if let Some(max_height) = max_height {
        area = area.max_height(max_height.min(remaining.max(0.0)));
    } else if remaining.is_finite() {
        area = area.max_height(remaining.max(0.0));
    }
    area.show(ui, |ui| {
        let width = (viewport_width - SCROLLBAR_INSET).max(24.);
        ui.set_width(width);
        ui.set_max_width(width);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        content(ui)
    })
    .inner
}

fn variable_visible_range(
    row_heights: &[f32],
    spacing_y: f32,
    viewport_top: f32,
    viewport_bottom: f32,
) -> std::ops::Range<usize> {
    let mut y = 0.0;
    let mut start = row_heights.len();
    let mut end = row_heights.len();
    for (index, height) in row_heights.iter().enumerate() {
        let bottom = y + height;
        if start == row_heights.len() && bottom > viewport_top {
            start = index;
        }
        if y >= viewport_bottom {
            end = index;
            break;
        }
        y = bottom + spacing_y;
    }
    if start == row_heights.len() {
        start = end;
    }
    start..end.max(start)
}

/// Virtualised list with a measured height per row, for wrapped
/// names in long card lists. Only visible rows are laid out; the
/// spacers preserve the exact scroll extent from `row_heights`.
/// Measured row heights for a virtualised list, recomputed only
/// when the row identity, width or text metrics change.
#[derive(Default)]
pub struct HeightCache {
    key: Option<u64>,
    heights: Vec<f32>,
}
impl HeightCache {
    pub fn get(
        &mut self,
        ui: &egui::Ui,
        width: f32,
        identity: impl std::hash::Hash,
        compute: impl FnOnce() -> Vec<f32>,
    ) -> Vec<f32> {
        use std::hash::{Hash as _, Hasher as _};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        identity.hash(&mut hasher);
        width.to_bits().hash(&mut hasher);
        row_height(ui).to_bits().hash(&mut hasher);
        egui::TextStyle::Button
            .resolve(ui.style())
            .size
            .to_bits()
            .hash(&mut hasher);
        list_entry_wrap().hash(&mut hasher);
        list_entry_scale().to_bits().hash(&mut hasher);
        let key = hasher.finish();
        if self.key != Some(key) {
            self.heights = compute();
            self.key = Some(key);
        }
        self.heights.clone()
    }
}

pub fn bounded_variable_virtual_list_scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    row_heights: &[f32],
    content: impl FnOnce(&mut egui::Ui, std::ops::Range<usize>) -> R,
) -> R {
    bounded_variable_virtual_list_scroll_offset(ui, id, row_heights, None, content)
}

/// `bounded_variable_virtual_list_scroll` with a one-frame scroll
/// offset override, for keyboard navigation that must bring a
/// row outside the rendered range into view. Pass the offset
/// only on the frame the jump happens; `None` leaves scrolling
/// to the user.
pub fn bounded_variable_virtual_list_scroll_offset<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    row_heights: &[f32],
    scroll_offset: Option<f32>,
    content: impl FnOnce(&mut egui::Ui, std::ops::Range<usize>) -> R,
) -> R {
    let viewport_width = ui.available_width();
    let spacing_y = ui.spacing().item_spacing.y;
    // Closed animated rows are spacing-only negatives down to
    // `-spacing_y` (see `animated_group_row_height`); anything
    // below that, or non-finite, is clamped so the extent math
    // stays sound and collapsed rows add no stride.
    let spacing = if spacing_y.is_finite() {
        spacing_y.max(0.0)
    } else {
        0.0
    };
    let sanitized: Vec<f32> = row_heights
        .iter()
        .map(|h| {
            if h.is_finite() {
                h.clamp(-spacing, f32::INFINITY)
            } else {
                0.0
            }
        })
        .collect();
    let row_heights = &sanitized[..];
    let total_height = if row_heights.is_empty() {
        0.0
    } else {
        (row_heights.iter().sum::<f32>() + spacing_y * (row_heights.len() - 1) as f32).max(0.0)
    };
    let mut area = vertical_scroll_area()
        .id_salt(id)
        .auto_shrink([false, false])
        .max_width(viewport_width);
    if let Some(offset) = scroll_offset {
        area = area.vertical_scroll_offset(offset.max(0.0));
    }
    if ui.available_height().is_finite() {
        area = area.max_height(ui.available_height());
    }
    area.show_viewport(ui, |ui, viewport| {
        let width = (viewport_width - SCROLLBAR_INSET).max(24.);
        ui.set_width(width);
        ui.set_max_width(width);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let range = variable_visible_range(row_heights, spacing_y, viewport.min.y, viewport.max.y);
        let before = if range.start == 0 {
            0.0
        } else {
            row_heights[..range.start].iter().sum::<f32>() + spacing_y * range.start as f32
        };
        if before > 0.0 {
            // The layout adds item spacing before the first shown row.
            ui.add_space((before - spacing_y).max(0.0));
        }
        let result = content(ui, range.clone());
        let shown = if range.is_empty() {
            0.0
        } else {
            row_heights[range.clone()].iter().sum::<f32>() + spacing_y * (range.len() - 1) as f32
        };
        let after = (total_height - before - shown).max(0.0);
        if after > 0.0 {
            ui.add_space((after - spacing_y).max(0.0));
        }
        result
    })
    .inner
}

/// One row allocated at exactly `height`, full available width.
/// `allocate_ui_with_layout` shrinks to its contents, which breaks
/// virtualised lists that position rows from a declared height;
/// this reserves the exact rect first, then lays the contents out
/// inside it. Contents taller than `height` overflow visibly rather
/// than silently shifting every following row.
pub fn exact_height_row<R: Default>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    height: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    if height < 0.0 {
        // Spacing-only closed animated row: paint and allocate
        // nothing, advancing only the un-cancelled remainder of
        // the spacing the layout already added after the
        // previous row, so the row's total stride is
        // `height + spacing`.
        let spacing = ui.spacing().item_spacing.y.max(0.0);
        ui.add_space((height + spacing).clamp(0.0, spacing));
        return R::default();
    }
    if height == 0.0 {
        ui.allocate_space(egui::vec2(ui.available_width(), 0.0));
        return R::default();
    }
    let (_, rect) = ui.allocate_space(egui::vec2(ui.available_width(), height.max(0.0)));
    // Not `scope_builder`: it advances the parent cursor to the
    // child's used rect, undoing the exact reservation above. The
    // stable id keeps widget ids inside the row from shifting as a
    // virtualised list scrolls different rows into view.
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    // A group row mid-shrink must not paint over the rows below.
    child.set_clip_rect(rect.intersect(ui.clip_rect()));
    content(&mut child)
}

/// Bounded scroll for a central (bottom-right) pane: content width is
/// pinned clear of the scrollbar and the last rows can scroll clear of
/// the floating game switcher pill (item 16). Left panels use
/// `sidebar_scroll_pill(.., false, ..)` and get no clearance gap.
pub fn central_scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    central_scroll_clearance(ui, id, true, content)
}

/// `central_scroll` without the switcher clearance gap, for a
/// dashboard bounded by a sticky footer that already reserves the
/// switcher's space: the clearance would force scrolling on a
/// screen that otherwise fits.
pub fn dashboard_scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    central_scroll_clearance(ui, id, false, content)
}

fn central_scroll_clearance<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    switcher_clearance: bool,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let width = ui.available_width();
    let mut area = vertical_scroll_area()
        .id_salt(id)
        .auto_shrink([false, false])
        .max_width(width);
    if ui.available_height().is_finite() {
        area = area.max_height(ui.available_height());
    }
    area.show(ui, |ui| {
        let content_width = (width - SCROLLBAR_INSET).max(24.);
        ui.set_width(content_width);
        ui.set_max_width(content_width);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        let result = content(ui);
        if switcher_clearance {
            ui.add_space(crate::game_profile::switcher_clearance());
        }
        result
    })
    .inner
}

/// Section heading text, untruncated: collapsing headers wrap
/// long titles to the panel (following the list-entry wrapping
/// setting) instead of painting past it or ellipsising.
pub fn section_heading(_ui: &egui::Ui, title: &str) -> String {
    title.to_owned()
}

/// Atlas collapsing header: same state, animation and indented
/// body as egui's, but the header always takes the full row width
/// at the shared normal row height, growing when its title wraps.
/// Egui's own header only allocates icon-plus-title width, so
/// clicking the empty right side of a category row did nothing.
///
/// One collapsing style everywhere: list categories, detail
/// sections, virtualised group headers and custom tree headers
/// all paint this triangle in this fixed slot, with the title at
/// x=`COLLAPSING_INDENT` and the body indented by the same amount.
/// The triangle is decoupled from `spacing.icon_width`: that now
/// sizes checkboxes only, so enlarging the checkbox box cannot
/// enlarge or shift the triangle.
pub const COLLAPSING_TRIANGLE_SIZE: f32 = 10.5;
pub const COLLAPSING_INDENT: f32 = 18.0;

/// Paint the shared collapsing triangle in its fixed slot at the
/// left of `rect`, rotated by `openness` (0 closed, 1 open). No
/// hover background or outline is ever painted around it.
pub fn paint_collapsing_triangle(ui: &egui::Ui, rect: egui::Rect, openness: f32, color: Color32) {
    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + COLLAPSING_INDENT / 2.0, rect.center().y),
        egui::vec2(COLLAPSING_TRIANGLE_SIZE, COLLAPSING_TRIANGLE_SIZE),
    );
    let mut points = vec![
        icon_rect.left_top(),
        icon_rect.right_top(),
        icon_rect.center_bottom(),
    ];
    let rotation = egui::emath::Rot2::from_angle(egui::remap(
        openness,
        0.0..=1.0,
        -std::f32::consts::TAU / 4.0..=0.0,
    ));
    for point in &mut points {
        *point = icon_rect.center() + rotation * (*point - icon_rect.center());
    }
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
}

/// Title layout shared by collapsing and group headers: strong,
/// left-aligned, wrapping by whole words (then capitals, then
/// letters) within the width left of the triangle slot.
fn collapsing_title_job(
    ui: &egui::Ui,
    title: egui::WidgetText,
    width: f32,
) -> egui::text::LayoutJob {
    wrapped_list_job(
        ui,
        title,
        (width - COLLAPSING_INDENT).max(24.0),
        egui::TextStyle::Button,
    )
}

/// Height of a collapsing/group header showing `title` at `width`.
pub fn collapsing_header_height(ui: &egui::Ui, title: &str, width: f32) -> f32 {
    let job = collapsing_title_job(ui, RichText::new(title).strong().into(), width);
    let text_height = ui.painter().layout_job(job).size().y;
    row_height(ui).max(text_height + 2.0)
}

pub struct CollapsingHeader {
    title: egui::WidgetText,
    id_salt: egui::Id,
    id_override: Option<egui::Id>,
    default_open: bool,
    open: Option<bool>,
}

/// Response from [`CollapsingHeader::show`], mirroring egui's.
pub struct CollapsingResponse {
    pub header_response: egui::Response,
    #[cfg(test)]
    pub body_response: Option<egui::Response>,
}

impl CollapsingHeader {
    fn new(title: impl Into<egui::WidgetText>) -> Self {
        let title = title.into();
        let id_salt = egui::Id::new(title.text());
        Self {
            title,
            id_salt,
            id_override: None,
            default_open: false,
            open: None,
        }
    }

    pub fn default_open(mut self, open: bool) -> Self {
        self.default_open = open;
        self
    }

    pub fn open(mut self, open: Option<bool>) -> Self {
        self.open = open;
        self
    }

    pub fn id_salt(mut self, id_salt: impl std::hash::Hash) -> Self {
        self.id_salt = egui::Id::new(id_salt);
        self
    }

    /// Use this exact persistent ID, independent of the surrounding
    /// Ui scope. For headers rendered inside a scroll area whose
    /// openness must also be read outside that scroll area.
    pub fn id_override(mut self, id: egui::Id) -> Self {
        self.id_override = Some(id);
        self
    }

    pub fn show<R>(
        self,
        ui: &mut egui::Ui,
        add_body: impl FnOnce(&mut egui::Ui) -> R,
    ) -> CollapsingResponse {
        ui.scope_builder(
            egui::UiBuilder::new().layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| {
                let id = self
                    .id_override
                    .unwrap_or_else(|| ui.make_persistent_id(self.id_salt));
                let width = ui.available_width().max(0.0);
                let job = collapsing_title_job(ui, self.title.clone(), width);
                let galley = ui.painter().layout_job(job);
                let height = row_height(ui).max(galley.size().y + 2.0);
                let (rect, mut header_response) =
                    ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
                let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    id,
                    self.default_open,
                );
                if let Some(open) = self.open {
                    if open != state.is_open() {
                        state.toggle(ui);
                        header_response.mark_changed();
                    }
                } else if header_response.clicked() {
                    state.toggle(ui);
                    header_response.mark_changed();
                    // Mouse click should not leave a keyboard-focus
                    // outline around the category. Keyboard focus is
                    // untouched and still shows the outline.
                    header_response.surrender_focus();
                }
                let openness = state.openness(ui.ctx());
                if ui.is_rect_visible(rect) {
                    let text_color = ui.style().interact(&header_response).text_color();
                    paint_collapsing_triangle(ui, rect, openness, text_color);
                    // Title at x=18, explicitly left-aligned, never
                    // inherited from a centred parent layout.
                    let text_pos = egui::pos2(
                        rect.left() + COLLAPSING_INDENT,
                        rect.center().y - galley.size().y / 2.0,
                    );
                    ui.painter().galley(text_pos, galley, text_color);
                }
                header_response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::CollapsingHeader,
                        ui.is_enabled(),
                        self.title.text(),
                    )
                });
                let header_response =
                    header_response.on_hover_cursor(egui::CursorIcon::PointingHand);
                // Body indented by the same fixed slot, whatever
                // the surrounding spacing says.
                ui.spacing_mut().indent = COLLAPSING_INDENT;
                match state.show_body_indented(&header_response, ui, add_body) {
                    Some(_body) => CollapsingResponse {
                        header_response,
                        #[cfg(test)]
                        body_response: Some(_body.response),
                    },
                    None => CollapsingResponse {
                        header_response,
                        #[cfg(test)]
                        body_response: None,
                    },
                }
            },
        )
        .inner
    }
}

/// Stored open state for a custom collapsing header, for callers
/// that must remember it before forcing the header open (search).
pub fn collapsing_is_open(
    ui: &egui::Ui,
    id_salt: impl std::hash::Hash,
    default_open: bool,
) -> bool {
    egui::collapsing_header::CollapsingState::load_with_default_open(
        ui.ctx(),
        ui.make_persistent_id(id_salt),
        default_open,
    )
    .is_open()
}

/// Stored open state for a header using [`CollapsingHeader::id_override`].
pub fn collapsing_is_open_id(ctx: &egui::Context, id: egui::Id, default_open: bool) -> bool {
    egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, default_open)
        .is_open()
}

/// Animated openness for a header using [`CollapsingHeader::id_override`].
pub fn collapsing_openness_id(ctx: &egui::Context, id: egui::Id, default_open: bool) -> f32 {
    egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, default_open)
        .openness(ctx)
}

/// Collapsing header for tree rows whose header content is itself
/// interactive (a checklist row, a selectable name with buttons):
/// the shared triangle in its fixed slot toggles, the content
/// starts at x=18 and keeps its own clicks, and the body indents
/// by the same slot. Replaces egui's native `show_header`, whose
/// triangle size followed the checkbox `icon_width`.
///
/// Two steps, like egui's own header/body, so the header and body
/// closures can each borrow the screen mutably in turn:
/// `show_header` (returns true from its closure when the header
/// content itself, for example a category name row, also asks to
/// toggle), then `body`.
pub struct CollapsingCustomHeader {
    state: egui::collapsing_header::CollapsingState,
    toggle_allowed: bool,
    header_response: Option<egui::Response>,
    toggled: bool,
}
impl CollapsingCustomHeader {
    pub fn new(ui: &egui::Ui, id_salt: impl std::hash::Hash, default_open: bool) -> Self {
        Self::with_open(ui, id_salt, default_open, None, true)
    }
    /// With a forced open state (search forcing a category open,
    /// Expand/Collapse All, restoring the pre-search state).
    /// While `toggle_allowed` is false, triangle and header toggle
    /// requests are ignored so they cannot mutate the state that
    /// will be restored.
    pub fn with_open(
        ui: &egui::Ui,
        id_salt: impl std::hash::Hash,
        default_open: bool,
        open: Option<bool>,
        toggle_allowed: bool,
    ) -> Self {
        let id = ui.make_persistent_id(id_salt);
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            default_open,
        );
        if let Some(open) = open
            && open != state.is_open()
        {
            state.set_open(open);
        }
        Self {
            state,
            toggle_allowed,
            header_response: None,
            toggled: false,
        }
    }
    pub fn show_header(&mut self, ui: &mut egui::Ui, header: impl FnOnce(&mut egui::Ui) -> bool) {
        let mut toggle_requested = false;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            let height = row_height(ui);
            // Reserve the triangle slot without interacting yet:
            // the header content decides how tall the slot's
            // click target is, and that is only known once the
            // content has been laid out beside it.
            let (_id, rect) = ui.allocate_space(egui::vec2(COLLAPSING_INDENT, height));
            let content = ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = ITEM_SPACING;
                ui.set_width(ui.available_width().max(0.0));
                if header(ui) && self.toggle_allowed {
                    toggle_requested = true;
                }
            });
            // Centre the triangle on the header content, not on
            // the standard row height: a taller header row (the
            // crafting hierarchy root, whose icon slot makes it
            // taller than a child row) otherwise leaves the
            // triangle sitting above its checkbox and name. The
            // click target is that same full-height slot, so the
            // painted triangle is always inside it: allocating
            // the click rect up front at the standard row height
            // left the triangle's centre unclickable whenever
            // the content was more than twice as tall.
            let triangle_rect = egui::Rect::from_min_size(
                rect.min,
                egui::vec2(
                    COLLAPSING_INDENT,
                    content.response.rect.height().max(height),
                ),
            );
            let response = ui.interact(triangle_rect, self.state.id(), egui::Sense::click());
            if self.toggle_allowed && response.clicked() {
                toggle_requested = true;
                response.surrender_focus();
            }
            let openness = self.state.openness(ui.ctx());
            let color = ui.style().interact(&response).text_color();
            self.header_response = Some(response.on_hover_cursor(egui::CursorIcon::PointingHand));
            if ui.is_rect_visible(triangle_rect) {
                paint_collapsing_triangle(ui, triangle_rect, openness, color);
            }
        });
        if toggle_requested {
            self.toggled = true;
            self.state.toggle(ui);
        }
    }

    /// Whether `show_header` toggled the state this frame, for
    /// callers that mirror openness in their own set (forced
    /// open while searching, Expand/Collapse All).
    pub fn toggled(&self) -> bool {
        self.toggled
    }
    pub fn body<R>(
        mut self,
        ui: &mut egui::Ui,
        body: impl FnOnce(&mut egui::Ui) -> R,
    ) -> Option<R> {
        let header_response = self
            .header_response
            .take()
            .expect("show_header before body");
        ui.spacing_mut().indent = COLLAPSING_INDENT;
        self.state
            .show_body_indented(&header_response, ui, body)
            .map(|body| body.inner)
    }
}

/// Collapsing header for tree/category headers that are not full
/// sections. The title wraps to the panel.
pub fn collapsing_header(ui: &egui::Ui, title: &str) -> CollapsingHeader {
    CollapsingHeader::new(RichText::new(section_heading(ui, title)).strong())
}

/// `collapsing_header` with a coloured title.
pub fn collapsing_header_rich(ui: &egui::Ui, title: &str, color: Color32) -> CollapsingHeader {
    CollapsingHeader::new(
        RichText::new(section_heading(ui, title))
            .strong()
            .color(color),
    )
}

/// `collapsing_header_rich` without strong weight, for plain
/// grey headings such as Crafting spare items.
pub fn collapsing_header_plain_rich(
    ui: &egui::Ui,
    title: &str,
    color: Color32,
) -> CollapsingHeader {
    let _ = ui;
    CollapsingHeader::new(RichText::new(title).color(color))
}

/// Plain collapsing section for navigation groups and settings
/// categories whose contents do not need a drag-resizable height.
/// Same header, open-state handling and separator as
/// `resizable_section_state`, without the divider drag or nested
/// scroll area: the surrounding panel scrolls vertically.
pub fn collapsing_section_state<R>(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    default_open: bool,
    open: Option<bool>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (Option<R>, bool) {
    let mut result = None;
    let heading = section_heading(ui, title);
    let response = CollapsingHeader::new(RichText::new(heading).strong())
        .id_salt(("resizable-section", id))
        .default_open(default_open)
        .open(open)
        .show(ui, |ui| {
            let width = ui.available_width().max(24.);
            ui.set_width(width);
            ui.set_max_width(width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            result = Some(content(ui));
        });
    ui.separator();
    let header = response.header_response.hover_text_once(title);
    (result, header.clicked())
}

/// Content with a user-dragged height: divider below, persisted in
/// egui memory, double-click resets to the default height.
pub fn resizable_height<R>(
    ui: &mut egui::Ui,
    id: &str,
    default_height: f32,
    min_height: f32,
    content: impl FnOnce(&mut egui::Ui, f32) -> R,
) -> R {
    const MAX_HEIGHT: f32 = 100_000.;
    let height_id = ui.make_persistent_id(("resizable-height-user-height", id));
    let height = ui
        .ctx()
        .data_mut(|data| data.get_persisted::<f32>(height_id))
        .filter(|height| height.is_finite())
        .unwrap_or(default_height)
        .clamp(min_height, MAX_HEIGHT);
    let result = content(ui, height);
    let (rect, divider) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 8.),
        egui::Sense::click_and_drag(),
    );
    let hovered = divider.hovered() || divider.dragged();
    let separator = ui.style().visuals.widgets.noninteractive.bg_stroke;
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.center().y),
            egui::pos2(rect.right(), rect.center().y),
        ],
        if hovered {
            egui::Stroke::new(2.5_f32, ACCENT())
        } else {
            separator
        },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if divider.dragged() {
        let height = (height + divider.drag_delta().y).clamp(min_height, MAX_HEIGHT);
        ui.ctx()
            .data_mut(|data| data.insert_persisted(height_id, height));
    }
    if divider.double_clicked() {
        ui.ctx().data_mut(|data| data.remove::<f32>(height_id));
    }
    divider.hover_text_once("Drag to resize; double-click to reset");
    result
}

/// A collapsible section whose body height the user can drag-resize.
/// Until the user drags the divider, the body auto-fits its *full*
/// content height however long the content is: there is no internal
/// vertical scrollbar or cutoff, following sections are pushed down,
/// and the surrounding panel (sidebar/central scroll area, which
/// every caller must provide) scrolls instead. Content rows were
/// already all laid out inside the old capped scroll area, so
/// auto-fitting does not render any more rows than before.
/// A dragged height persists in egui memory and is respected
/// thereafter, scrolling internally (vertical only, content pinned
/// so it can never widen or black out the panel); double-click the divider
/// to return to auto-fit. `default_height` no longer caps auto-fit;
/// it only seeds the height if the divider is dragged while the
/// section is closed, and is kept so existing call sites (including
/// ones being edited in parallel) do not all have to change at once.
/// The divider under the section is the separator between stacked
/// sections: callers must not add `ui.separator()` between
/// resizable sections.
pub fn resizable_section<R>(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    default_height: f32,
    min_height: f32,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    resizable_section_state(
        ui,
        id,
        title,
        default_height,
        min_height,
        true,
        None,
        content,
    )
    .0
}

/// `resizable_section` with explicit default/override open state (for
/// Expand/Collapse-all controls). Returns the body result and whether
/// the header was clicked this frame.
#[allow(clippy::too_many_arguments)]
pub fn resizable_section_state<R>(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    default_height: f32,
    min_height: f32,
    default_open: bool,
    open: Option<bool>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (Option<R>, bool) {
    resizable_section_enabled(
        ui,
        id,
        title,
        default_height,
        min_height,
        default_open,
        open,
        true,
        None,
        content,
    )
}

/// Like `resizable_section_state`, but a disabled section cannot be
/// expanded: greyed header, forced closed, optional hint beside the title.
#[allow(clippy::too_many_arguments)]
pub fn resizable_section_enabled<R>(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    default_height: f32,
    min_height: f32,
    default_open: bool,
    open: Option<bool>,
    enabled: bool,
    hint: Option<&str>,
    content: impl FnOnce(&mut egui::Ui) -> R,
) -> (Option<R>, bool) {
    // Only a height the user actually dragged to is persisted, under a
    // versioned id: heights stored by older builds were defaults the
    // user never chose, so they must not pin sections open at e.g.
    // 320px around three rows.
    // Sanity bound only, far above any real list: a user may drag a
    // section taller than the window and the outer panel scrolls.
    const MAX_SECTION_HEIGHT: f32 = 100_000.;
    let height_id = ui.make_persistent_id(("resizable-section-user-height-v2", id));
    // Auto-fit floor: a short section (content no taller than its
    // default height, e.g. Base Planning Options ending in Manage
    // Data) never clips its last row or lets the next section
    // overlap it, even at a dragged/persisted smaller height or
    // after its content grows. Long sections keep internal
    // scrolling at the dragged height.
    let content_height_id = ui.make_persistent_id(("resizable-section-content-height", id));
    let measured_content = ui
        .ctx()
        .data_mut(|data| data.get_temp::<f32>(content_height_id))
        .filter(|height| height.is_finite() && *height > 0.0);
    let auto_fit_floor = measured_content.map_or(min_height, |content| {
        if content <= default_height.max(min_height) {
            content.max(min_height)
        } else {
            min_height
        }
    });
    let user_height = ui
        .ctx()
        .data_mut(|data| data.get_persisted::<f32>(height_id))
        .filter(|height| height.is_finite())
        .map(|height| height.clamp(auto_fit_floor, MAX_SECTION_HEIGHT));
    let mut result = None;
    // Seed for a divider drag while closed (body not measured);
    // overwritten with the measured height whenever the body shows.
    let mut body_height =
        user_height.unwrap_or_else(|| default_height.clamp(min_height, MAX_SECTION_HEIGHT));
    let full_heading = match hint {
        Some(hint) if !enabled => format!("{title} – {hint}"),
        _ => title.to_owned(),
    };
    let heading = section_heading(ui, &full_heading);
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            CollapsingHeader::new(RichText::new(heading).strong())
                .id_salt(("resizable-section", id))
                .default_open(default_open && enabled)
                .open(if enabled { open } else { Some(false) })
                .show(ui, |ui| {
                    // No second scrollbar inset here: every caller
                    // already sits inside a sidebar, central or
                    // bounded list scroll that reserved it.
                    // Subtracting it again stranded another empty
                    // strip beside list rows, truncating names with
                    // room to spare.
                    let width = ui.available_width().max(24.);
                    if let Some(height) = user_height {
                        // User-dragged height: scroll internally,
                        // vertical only, viewport exactly that tall
                        // even around shorter content.
                        let output = vertical_scroll_area()
                            .id_salt(("resizable-section-scroll", id))
                            .auto_shrink([false, false])
                            .max_width(width)
                            .max_height(height)
                            .show(ui, |ui| {
                                ui.set_width(width);
                                ui.set_max_width(width);
                                content(ui)
                            });
                        body_height = output.inner_rect.height();
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(content_height_id, output.content_size.y)
                        });
                        result = Some(output.inner);
                    } else {
                        // Auto-fit: no scroll area at all, so the
                        // body takes its full content height and
                        // the outer panel scrolls.
                        let top = ui.cursor().top();
                        ui.set_width(width);
                        ui.set_max_width(width);
                        result = Some(content(ui));
                        body_height = ui.cursor().top() - top;
                        ui.ctx()
                            .data_mut(|data| data.insert_temp(content_height_id, body_height));
                    }
                })
        })
        .inner;
    response
        .header_response
        .clone()
        .hover_text_once(&full_heading);
    // Drag divider under the section, rendered whether open or closed so
    // it can serve as the one separator line between stacked sections.
    let (rect, divider) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 8.),
        // click_and_drag, not drag: double-click reset needs
        // click detection on the divider.
        egui::Sense::click_and_drag(),
    );
    let hovered = divider.hovered() || divider.dragged();
    let separator = ui.style().visuals.widgets.noninteractive.bg_stroke;
    ui.painter().line_segment(
        [
            egui::pos2(rect.left(), rect.center().y),
            egui::pos2(rect.right(), rect.center().y),
        ],
        if hovered {
            egui::Stroke::new(2.5_f32, ACCENT())
        } else {
            separator
        },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if divider.dragged() {
        // Start from the height actually shown (the full auto-fitted
        // content height, or the current user height), so the first
        // drag does not jump.
        let height = (body_height + divider.drag_delta().y).clamp(min_height, MAX_SECTION_HEIGHT);
        ui.ctx()
            .data_mut(|data| data.insert_persisted(height_id, height));
    }
    if divider.double_clicked() {
        ui.ctx().data_mut(|data| data.remove::<f32>(height_id));
    }
    divider.hover_text_once("Drag to resize section; double-click to auto-fit");
    (result, response.header_response.clicked())
}

#[cfg(test)]
mod tests {
    #[test]
    fn animated_group_row_height_stride_scales_to_zero() {
        // Events/Commands/Food/Garden/Blueprints closed rows are
        // spacing-only negatives: height + spacing (the stride)
        // is zero when closed, never one gap per collapsed row.
        let height = super::animated_group_row_height;
        assert_eq!(height(40.0, 0.0, 4.0), -4.0);
        assert_eq!(height(40.0, 0.0, 4.0) + 4.0, 0.0);
        assert_eq!(height(40.0, 1.0, 4.0), 40.0);
        assert_eq!(height(40.0, 0.5, 4.0) + 4.0, 22.0);
        assert_eq!(height(20.0, 0.0, 6.0), -6.0);
        // Openness clamps; degenerate base/spacing stay at zero.
        assert_eq!(height(40.0, 2.0, 4.0), 40.0);
        assert_eq!(height(40.0, -1.0, 4.0), -4.0);
        assert_eq!(height(-1.0, 0.0, -2.0), 0.0);
        assert_eq!(height(-1.0, 1.0, -2.0), 0.0);
    }

    #[test]
    fn collapsed_group_rows_add_no_gap_between_headers() {
        // 46 collapsed rows between two headers: the headers sit
        // exactly one header-plus-spacing stride apart, with no
        // per-row spacing left behind. Mid-animation rows stride
        // by their scaled height plus spacing.
        for (openness, rows, expected) in [(0.0, 46, 26.0), (0.5, 1, 39.0), (0.1, 1, 28.6)] {
            let ctx = egui::Context::default();
            let mut heights = vec![20.0];
            heights.extend(std::iter::repeat_n(
                animated_group_row_height(20.0, openness, 6.0),
                rows,
            ));
            heights.push(20.0);
            let mut tops: Vec<f32> = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        bounded_variable_virtual_list_scroll(
                            ui,
                            "test-collapsed-group",
                            &heights,
                            |ui, range| {
                                for i in range {
                                    exact_height_row(ui, i, heights[i], |ui| {
                                        tops.push(ui.max_rect().top());
                                    });
                                }
                            },
                        );
                    });
                },
            );
            assert!(tops.len() >= 2, "openness {openness}: tops {tops:?}");
            let distance = tops[tops.len() - 1] - tops[0];
            assert!(
                (distance - expected).abs() < 0.5,
                "openness {openness}: header distance {distance}, expected {expected}"
            );
        }
    }
    use super::*;
    #[test]
    fn checkbox_top_label_aligns_with_plain_checkbox() {
        let ctx = egui::Context::default();
        let mut plain = false;
        let mut topped = false;
        let mut widths = (0.0, 0.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400.0, 200.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    widths.0 = ui.checkbox(&mut plain, "Aurora Shape").rect.width();
                    widths.1 = checkbox_top(ui, &mut topped, "Aurora Shape").rect.width()
                        + ui.painter()
                            .layout_no_wrap(
                                "Aurora Shape".to_owned(),
                                egui::TextStyle::Body.resolve(ui.style()),
                                egui::Color32::WHITE,
                            )
                            .size()
                            .x;
                });
            },
        );
        assert!((widths.0 - widths.1).abs() < 1.0, "{widths:?}");
    }
    #[test]
    fn hideable_panel_hides_past_minimum_and_reopens_from_edge_tab() {
        let ctx = egui::Context::default();
        let mut state = HideablePanel::new(360.0);
        let frame = |state: &mut HideablePanel, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    hideable_side_panel(
                        ctx,
                        egui::Id::new("controls"),
                        PanelSide::Left,
                        state,
                        176.0..=520.0,
                        "Show Display Panel",
                        |ui| {
                            ui.label("Display");
                        },
                    );
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("Map");
                    });
                },
            )
        };
        let press = |pos: egui::Pos2| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ]
        };
        frame(&mut state, vec![]);
        // Drag the edge inward: still open, resized.
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(362.0, 450.0))],
        );
        frame(&mut state, press(egui::pos2(362.0, 450.0)));
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(196.0, 450.0))],
        );
        assert!(state.open);
        assert!((state.width - 194.0).abs() < 2.0, "{}", state.width);
        // 71pt past the 176 minimum (raw width 105) still stays
        // open at the minimum; only beyond the 72pt threshold
        // does it snap fully hidden.
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(107.0, 450.0))],
        );
        assert!(state.open, "71pt past minimum hid the panel");
        assert!((state.width - 176.0).abs() < 2.0, "{}", state.width);
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(101.0, 450.0))],
        );
        assert!(!state.open);
        frame(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: egui::pos2(101.0, 450.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        // The arrow tab is compact and centred a quarter of
        // the way down, not at half height.
        let tab = edge_tab_rect(
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1450.0, 900.0)),
            PanelSide::Left,
        );
        assert!((tab.height() - 64.0).abs() < 0.01, "{tab:?}");
        assert!((tab.center().y - 225.0).abs() < 0.01, "{tab:?}");
        assert_eq!(PANEL_HIDE_DRAG, 72.0);
        // The edge arrow tab reopens at the pre-drag width.
        frame(&mut state, vec![]);
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(egui::pos2(12.0, 225.0))],
        );
        frame(&mut state, press(egui::pos2(12.0, 225.0)));
        frame(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: egui::pos2(12.0, 225.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        assert!(state.open);
        assert!((state.width - 360.0).abs() < 2.0, "{}", state.width);
        // A rebuilt screen (relaunch, game switch) restores the
        // dragged/hidden state from persisted data, clamped.
        let mut rebuilt = HideablePanel::new(300.0);
        frame(&mut rebuilt, vec![]);
        assert!(rebuilt.open);
        assert!((rebuilt.width - 360.0).abs() < 2.0, "{}", rebuilt.width);
    }
    #[test]
    fn hideable_panel_content_fills_exact_width() {
        // Regression: narrow/wrapped sidebar content left an
        // unpainted black strip between the panel and the map.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 16.0);
        let mut state = HideablePanel::new(405.0);
        let mut content_width = 0.0;
        let mut central_left = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1450.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    hideable_side_panel(
                        ctx,
                        egui::Id::new("controls-fill"),
                        PanelSide::Left,
                        &mut state,
                        176.0..=520.0,
                        "Show Display Panel",
                        |ui| {
                            content_width = ui.available_width();
                            ui.label("Display");
                            // An over-wide row must not expand the
                            // panel frame past its exact width.
                            ui.allocate_exact_size(egui::vec2(800.0, 20.0), egui::Sense::hover());
                        },
                    );
                    egui::CentralPanel::default().show(ctx, |ui| {
                        central_left = ui.max_rect().left();
                    });
                },
            );
        }
        assert!((content_width - 389.0).abs() < 1.0, "{content_width}");
        // Central max_rect sits inside its own 8pt frame margin.
        assert!((central_left - 413.0).abs() < 1.0, "{central_left}");
    }
    #[test]
    fn every_theme_has_dark_and_light_variants() {
        for theme in ThemeName::ALL {
            assert_eq!(ThemeName::from_key(theme.key()), theme);
            let dark = palette(theme, true);
            let light = palette(theme, false);
            assert!(dark.dark && !light.dark);
            assert_ne!(dark.panel_fill, light.panel_fill);
            assert_ne!(dark.text, light.text);
        }
        // Atlas dark is the original palette; Midnight dark is pure black.
        assert_eq!(
            palette(ThemeName::Atlas, true).panel_fill,
            Color32::from_rgb(9, 28, 43)
        );
        assert_eq!(
            palette(ThemeName::Midnight, true).panel_fill,
            Color32::BLACK
        );
        assert_eq!(ThemeName::from_key("unknown"), ThemeName::Atlas);
        assert_eq!(ThemeName::ALL.len(), 6);
        assert!(ThemeName::ALL.iter().all(|theme| theme.key() != "github"));
        assert_eq!(
            ThemeName::from_saved("github", true),
            (ThemeName::Atlas, true)
        );
        assert_eq!(
            ThemeName::from_saved("github", false),
            (ThemeName::Atlas, true)
        );
        assert_eq!(ThemeName::from_saved("ice", false), (ThemeName::Ice, false));
        // Accent text meets WCAG 4.5:1 on panel and row fills in
        // every variant.
        fn luminance(c: Color32) -> f64 {
            let f = |v: u8| {
                let v = v as f64 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        }
        for theme in ThemeName::ALL {
            for dark in [true, false] {
                let p = palette(theme, dark);
                for fill in [p.panel_fill, p.row_fill, p.card_fill] {
                    let (a, b) = (luminance(p.accent_text), luminance(fill));
                    let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                    assert!(ratio >= 4.5, "{theme:?} dark={dark} ratio {ratio:.2}");
                }
            }
        }
    }
    #[test]
    fn map_caption_colors_follow_the_palette() {
        let luminance = |c: Color32| c.r() as u32 + c.g() as u32 + c.b() as u32;
        set_palette(ThemeName::Atlas, false);
        let (background, text) = map_caption_colors();
        assert!(
            luminance(background) > luminance(text),
            "light caption: pale background, dark text"
        );
        set_palette(ThemeName::Atlas, true);
        let (background, text) = map_caption_colors();
        assert!(
            luminance(background) < luminance(text),
            "dark caption: dark background, pale text"
        );
    }
    #[test]
    fn palette_tokens_are_distinct_and_tints_match() {
        let palette = [TEXT(), MUTED(), ACCENT(), GREEN(), GOLD(), RED()];
        for (i, a) in palette.iter().enumerate() {
            for b in &palette[i + 1..] {
                assert_ne!(a, b);
            }
        }
        // Ghost tints are the palette colours as multipliers, never
        // pure primaries.
        assert_eq!(color_tint(GREEN()), [91. / 255., 220. / 255., 155. / 255.]);
        assert!(color_tint(RED()).iter().all(|v| *v < 1.));
        assert!(color_tint(ACCENT()).iter().all(|v| *v > 0.));
    }

    #[test]
    fn left_label_text_starts_at_slot_left_edge() {
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800., 200.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    left_label(ui, 600., RichText::new("Alien Eggs"));
                });
            },
        );
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Alien Eggs" => Some(text.pos),
                _ => None,
            })
            .unwrap();
        assert!(pos.x < 40., "label centred in its slot at x={}", pos.x);
    }

    #[test]
    fn category_headers_are_normal_height_and_click_at_far_right() {
        // Garden/Food category rows once reused the tall item-card
        // height and only the title text was clickable.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut group_clicked = false;
        let mut collapsing_open = false;
        let mut checked = false;
        let mut heights = (0.0, 0.0, 0.0);
        let mut widths = (0.0, 0.0);
        let mut spacing = 0.0;
        let frame = |ctx: &egui::Context,
                     events: Vec<egui::Event>,
                     group_clicked: &mut bool,
                     collapsing_open: &mut bool,
                     checked: &mut bool,
                     heights: &mut (f32, f32, f32),
                     widths: &mut (f32, f32),
                     spacing: &mut f32| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.set_width(400.0);
                            heights.0 = group_header_height(ui, "Resource", 12, 400.0);
                            heights.1 = row_height(ui);
                            *spacing = ui.spacing().item_spacing.y;
                            let before = ui.cursor().top();
                            if group_header_row(ui, "test-resource", "Resource", 12, true) {
                                *group_clicked = true;
                            }
                            heights.2 = ui.cursor().top() - before - ui.spacing().item_spacing.y;
                            widths.0 = ui.available_width();
                            let header = collapsing_header(ui, "Edible").default_open(false).show(
                                ui,
                                |ui| {
                                    ui.label("body");
                                },
                            );
                            *collapsing_open = header.body_response.is_some();
                            widths.1 = header.header_response.rect.width();
                            checkbox_row(ui, checked, "Decorative");
                        });
                },
            );
        };
        frame(
            &ctx,
            Vec::new(),
            &mut group_clicked,
            &mut collapsing_open,
            &mut checked,
            &mut heights,
            &mut widths,
            &mut spacing,
        );
        assert!(
            (heights.0 - heights.1).abs() < 0.5,
            "group header height {} != normal row {}",
            heights.0,
            heights.1
        );
        assert!(
            (heights.2 - heights.1).abs() < 0.5,
            "group header row height {} != normal row {}",
            heights.2,
            heights.1
        );
        assert!(
            (widths.1 - 400.0).abs() < 0.5,
            "collapsing header width {} != panel 400",
            widths.1
        );
        assert!(!collapsing_open);
        // Click the far right of each row, past title and count.
        // Checkbox before the collapsing header: opening it inserts
        // the body and shifts the checkbox row down.
        for y in [
            heights.1 / 2.0,
            (heights.1 + spacing) * 2.0 + heights.1 / 2.0,
            heights.1 + spacing + heights.1 / 2.0,
        ] {
            let pos = egui::pos2(392.0, y);
            for pressed in [true, false] {
                frame(
                    &ctx,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::default(),
                        },
                    ],
                    &mut group_clicked,
                    &mut collapsing_open,
                    &mut checked,
                    &mut heights,
                    &mut widths,
                    &mut spacing,
                );
            }
        }
        assert!(group_clicked, "group header far-right click missed");
        assert!(collapsing_open, "collapsing header far-right click missed");
        assert!(checked, "checkbox row far-right click missed");
    }

    #[test]
    fn collapsing_triangle_and_checkbox_geometry_are_decoupled() {
        // Fixed triangle slot and title x, whatever the checkbox
        // box does; box max(18, text), tick 57%, spacing 6.
        assert_eq!(COLLAPSING_TRIANGLE_SIZE, 10.5);
        assert_eq!(COLLAPSING_INDENT, 18.0);
        assert_eq!(checkbox_box_size(14.0), 18.0);
        assert_eq!(checkbox_box_size(18.0), 18.0);
        assert_eq!(checkbox_box_size(26.0), 26.0);
        assert_eq!(CHECKBOX_TICK_FRACTION, 0.57);
        assert_eq!(CHECKBOX_SPACING, 6.0);
        assert_eq!(RIGHT_CHECKBOX_TARGET, 28.0);
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        assert_eq!(ctx.style().spacing.icon_width, 18.0);
        assert!((ctx.style().spacing.icon_width_inner - 18.0 * 0.57).abs() < 0.01);
        assert_eq!(ctx.style().spacing.icon_spacing, 6.0);
        assert_eq!(ctx.style().spacing.indent, COLLAPSING_INDENT);
        // Group header title carries its count and starts at x=18;
        // a long collapsing title wraps taller instead of truncating.
        set_list_entry_options(true, 1.0);
        let mut right_rect = egui::Rect::NOTHING;
        let mut checked = true;
        let mut long_height = 0.0;
        let mut normal_height = 0.0;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.set_width(300.0);
                        group_header_row(ui, "test-contacts", "Contacts", 9, false);
                        normal_height = row_height(ui);
                        long_height = collapsing_header_height(
                            ui,
                            "A very long section heading that wraps",
                            180.0,
                        );
                        right_rect = right_checkbox(ui, &mut checked, normal_height).rect;
                    });
            },
        );
        let title = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Contacts (9)" => Some(text.pos),
                _ => None,
            })
            .expect("count appended to group title");
        assert!(
            (title.x - COLLAPSING_INDENT).abs() < 0.5,
            "title x {}",
            title.x
        );
        assert!(long_height > normal_height, "long heading did not wrap");
        assert!(right_rect.width() >= 28.0 && right_rect.height() >= 28.0);
    }

    #[test]
    fn custom_header_triangle_centres_on_tall_header_content() {
        // Crafting hierarchy roots are taller than child rows
        // (icon slot at the right); their triangle must centre
        // on that taller row, not on the standard row height.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut content_rect = egui::Rect::NOTHING;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(300.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show(ctx, |ui| {
                        ui.set_width(300.0);
                        let mut header = CollapsingCustomHeader::new(ui, "tall-root", true);
                        header.show_header(ui, |ui| {
                            content_rect = ui
                                .allocate_exact_size(
                                    egui::vec2(200.0, ICON_SLOT),
                                    egui::Sense::hover(),
                                )
                                .0;
                            false
                        });
                    });
            },
        );
        let triangle_centre_y = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() == 3 => {
                    let top = path
                        .points
                        .iter()
                        .map(|point| point.y)
                        .fold(f32::INFINITY, f32::min);
                    let bottom = path
                        .points
                        .iter()
                        .map(|point| point.y)
                        .fold(f32::NEG_INFINITY, f32::max);
                    Some((top + bottom) / 2.0)
                }
                _ => None,
            })
            .expect("collapsing triangle painted");
        assert!(
            (triangle_centre_y - content_rect.center().y).abs() < 1.0,
            "triangle centre {triangle_centre_y}, content centre {}",
            content_rect.center().y
        );
    }

    #[test]
    fn custom_header_triangle_centre_click_toggles_tall_header() {
        // The painted triangle centres on the whole header
        // content; its click target must cover that centre even
        // when the content is far taller than a standard row
        // (the Renewables card, whose badge row once sat inside
        // the header, painted its triangle below the old
        // row-height click rect and clicking it did nothing).
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut content_rect = egui::Rect::NOTHING;
        let mut standard_row = 0.0;
        let mut toggled = false;
        let mut body_shown = false;
        let frame = |events: Vec<egui::Event>,
                     content_rect: &mut egui::Rect,
                     standard_row: &mut f32,
                     toggled: &mut bool,
                     body_shown: &mut bool| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            ui.set_width(300.0);
                            *standard_row = row_height(ui);
                            let mut header = CollapsingCustomHeader::new(ui, "tall-click", false);
                            header.show_header(ui, |ui| {
                                *content_rect = ui
                                    .allocate_exact_size(
                                        egui::vec2(200.0, 72.0),
                                        egui::Sense::hover(),
                                    )
                                    .0;
                                false
                            });
                            *toggled = header.toggled();
                            *body_shown = header
                                .body(ui, |ui| {
                                    ui.label("body");
                                })
                                .is_some();
                        });
                },
            )
        };
        let output = frame(
            Vec::new(),
            &mut content_rect,
            &mut standard_row,
            &mut toggled,
            &mut body_shown,
        );
        assert!(!body_shown);
        let triangle_centre = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Path(path) if path.points.len() == 3 => {
                    let bounds = path.points.iter().fold(egui::Rect::NOTHING, |rect, point| {
                        rect.union(egui::Rect::from_min_max(*point, *point))
                    });
                    Some(bounds.center())
                }
                _ => None,
            })
            .expect("collapsing triangle painted");
        // The centre sits below a standard row, where the old
        // click rect ended, and level with the content centre.
        assert!(
            triangle_centre.y > standard_row,
            "triangle centre {} within standard row {standard_row}",
            triangle_centre.y
        );
        assert!((triangle_centre.y - content_rect.center().y).abs() < 1.0);
        for pressed in [true, false] {
            frame(
                vec![
                    egui::Event::PointerMoved(triangle_centre),
                    egui::Event::PointerButton {
                        pos: triangle_centre,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    },
                ],
                &mut content_rect,
                &mut standard_row,
                &mut toggled,
                &mut body_shown,
            );
        }
        assert!(toggled, "triangle-centre click did not toggle");
        // The body appears as the opening animation starts, on
        // the frame after the click toggles the state.
        frame(
            Vec::new(),
            &mut content_rect,
            &mut standard_row,
            &mut toggled,
            &mut body_shown,
        );
        assert!(body_shown, "triangle-centre click did not open the body");
    }

    #[test]
    fn map_bottom_bar_is_one_row_with_centred_counter() {
        for (width, show_test_area) in [(900.0, false), (900.0, true), (460.0, true)] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, 18.0);
            let mut bar_height = 0.0;
            let mut row = 0.0;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 200.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            row = map_bottom_bar_height(ui);
                            let before = ui.cursor().top();
                            map_bottom_bar(
                                ui,
                                "1,234 Placed – 5,678 Slots – 90 Drawn",
                                "1,234 Placed – 5,678 Slots – 90 Drawn",
                                true,
                                show_test_area,
                            );
                            bar_height = ui.cursor().top() - before - ui.spacing().item_spacing.y;
                        });
                },
            );
            assert!(
                (bar_height - row).abs() < 0.5,
                "width {width}: bar {bar_height} vs one row {row}"
            );
            let centre = |label: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => Some(
                            text.pos
                                + egui::vec2(
                                    text.galley.rows[0].pos.x + text.galley.size().x * 0.5,
                                    text.galley.size().y * 0.5,
                                ),
                        ),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {label} at width {width}"))
            };
            let fit = centre("Fit Map");
            let counter = centre("1,234 Placed – 5,678 Slots – 90 Drawn");
            let export = centre("Export Map PNG");
            assert!(fit.x < width * 0.25, "Fit Map not left at {width}: {fit:?}");
            if show_test_area {
                let test_area = centre("Test Area");
                assert!(
                    test_area.x > fit.x && test_area.x < width / 2.0,
                    "Test Area not beside Fit Map at {width}: {test_area:?}"
                );
                assert!(
                    (test_area.y - fit.y).abs() < 3.0,
                    "Test Area not in footer row at {width}: {test_area:?}"
                );
            }
            assert!(
                (counter.x - width / 2.0).abs() < 2.0,
                "counter not centred at {width}: {counter:?}"
            );
            assert!(
                export.x > width * 0.75,
                "Export not right at {width}: {export:?}"
            );
            assert!(
                (fit.y - counter.y).abs() < 3.0 && (export.y - counter.y).abs() < 3.0,
                "footer not one row at {width}: {fit:?} {counter:?} {export:?}"
            );
        }
    }

    #[test]
    fn stat_rows_keep_two_word_labels_on_one_line_at_narrow_width() {
        // Guardrail: Inspect's unequal label/value columns must
        // keep "Power Production" on one line in a narrow panel,
        // with the Estimated badge and the value still inside
        // the panel. Shapes are checked, not a screenshot.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(232., 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        stat_rows(
                            ui,
                            &[
                                (
                                    "Power Production".to_owned(),
                                    Some("Estimated"),
                                    "-126.2".to_owned(),
                                ),
                                (
                                    "Power Consumption".to_owned(),
                                    Some("Estimated"),
                                    "10000".to_owned(),
                                ),
                            ],
                        );
                    });
                },
            ));
        }
        let output = output.unwrap();
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.pos, text.galley.size()))
                }
                _ => None,
            })
            .collect();
        for label in ["Power Production", "Power Consumption"] {
            let (_, pos, size) = texts
                .iter()
                .find(|(text, _, _)| text == label)
                .unwrap_or_else(|| panic!("{label} shape in {texts:?}"));
            assert!(size.y < 30., "{label} wrapped per word: {size:?}");
            assert!(
                pos.x + size.x <= 232.,
                "{label} past panel: {pos:?} {size:?}"
            );
        }
        assert_eq!(
            texts
                .iter()
                .filter(|(text, _, _)| text == "Estimated")
                .count(),
            2,
            "badge beside each label: {texts:?}"
        );
        for (text, pos, size) in &texts {
            assert!(
                pos.x + size.x <= 233.,
                "{text:?} past panel edge: {pos:?} {size:?}"
            );
        }
        // Labels left-aligned, values whole on one line, badges
        // never overlapping the next row's label.
        let label_pos = texts
            .iter()
            .find(|(text, _, _)| text == "Power Production")
            .unwrap()
            .1;
        assert!(label_pos.x < 24., "label not left: {label_pos:?}");
        for value in ["-126.2", "10000"] {
            let (_, _, size) = texts
                .iter()
                .find(|(text, _, _)| text == value)
                .unwrap_or_else(|| panic!("{value} split or missing: {texts:?}"));
            assert!(size.y < 30., "{value} wrapped: {size:?}");
        }
        let badge_bottoms: Vec<f32> = texts
            .iter()
            .filter(|(text, _, _)| text == "Estimated")
            .map(|(_, pos, size)| pos.y + size.y)
            .collect();
        let second_label_y = texts
            .iter()
            .find(|(text, _, _)| text == "Power Consumption")
            .unwrap()
            .1
            .y;
        assert!(
            badge_bottoms
                .first()
                .is_some_and(|bottom| *bottom <= second_label_y + 2.),
            "badge overlaps next row: {badge_bottoms:?} vs {second_label_y}"
        );
    }

    #[test]
    fn stat_row_long_value_wraps_instead_of_truncating() {
        // Guardrail: a long Category value must show in full,
        // wrapping in its column, with no ellipsis, inside the
        // panel even though space remains beside the label.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let value = "Interior, Constructable, Base Piece, Storage";
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        stat_rows(ui, &[("Category".to_owned(), None, value.to_owned())]);
                    });
                },
            ));
        }
        let output = output.unwrap();
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    Some((text.galley.text().to_owned(), text.pos, text.galley.size()))
                }
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|(text, _, _)| text == value),
            "full value present, no truncation: {texts:?}"
        );
        assert!(
            texts.iter().all(|(text, _, _)| !text.contains('…')),
            "no ellipsis: {texts:?}"
        );
        for (text, pos, size) in &texts {
            assert!(
                pos.x + size.x <= 361.,
                "{text:?} past panel edge: {pos:?} {size:?}"
            );
        }
    }

    #[test]
    fn labelled_path_fields_and_stat_grid_do_not_collapse_in_wrap_scroll() {
        // Regression: Tool locations labels wrapped per character
        // ("Pyth / on") because grid columns bootstrap from the
        // previous frame inside the wrap-mode scroll areas.
        let ctx = egui::Context::default();
        let mut python = "python3".to_owned();
        let mut assetstudio = String::new();
        let mut field_widths = Vec::new();
        let mut output = None;
        for _ in 0..3 {
            field_widths.clear();
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 700.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        central_scroll(ui, "test-tool-locations", |ui| {
                            let label_width = ["Python", "AssetStudio CLI DLL"]
                                .iter()
                                .map(|label| text_width(ui, label))
                                .fold(0.0_f32, f32::max)
                                + SPACE_MD;
                            assert!(label_width > 110., "label column {label_width}");
                            field_widths.push(
                                labelled_path_field(ui, "Python", label_width, &mut python)
                                    .rect
                                    .width(),
                            );
                            field_widths.push(
                                labelled_path_field(
                                    ui,
                                    "AssetStudio CLI DLL",
                                    label_width,
                                    &mut assetstudio,
                                )
                                .rect
                                .width(),
                            );
                            stat_grid(ui, "test-wrap-stats", |ui| {
                                ui.weak("AssetStudio CLI DLL");
                                ui.label("Loaded");
                                ui.end_row();
                            });
                        });
                    });
                },
            ));
        }
        assert!(
            field_widths.iter().all(|width| *width > 300.),
            "fields collapsed: {field_widths:?}"
        );
        let output = output.unwrap();
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "AssetStudio CLI DLL" => {
                    Some(text.galley.size())
                }
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 2, "label shapes: {labels:?}");
        for size in labels {
            assert!(size.x > 110. && size.y < 30., "label wrapped: {size:?}");
        }
    }

    #[test]
    fn aspect_fit_preserves_source_ratio_inside_equal_slot() {
        let slot = egui::Rect::from_min_size(egui::pos2(10., 20.), egui::vec2(36., 36.));
        // Wide, thin source (knife-like): full slot width, thin height, centred.
        let wide = aspect_fit_rect(egui::vec2(128., 32.), slot);
        assert_eq!(wide.size(), egui::vec2(36., 9.));
        assert_eq!(wide.center(), slot.center());
        // Tall source: full slot height, narrow width.
        let tall = aspect_fit_rect(egui::vec2(32., 128.), slot);
        assert_eq!(tall.size(), egui::vec2(9., 36.));
        assert_eq!(tall.center(), slot.center());
        // Square source fills the slot exactly.
        assert_eq!(aspect_fit_rect(egui::vec2(64., 64.), slot), slot);
    }

    #[test]
    fn bar_heights_pin_import_and_meter_and_derive_standard_from_text() {
        // Import/job bars stay pinned; the no-text meter is 12.
        assert_eq!(BAR_HEIGHT_LG, 18.);
        assert_eq!(BAR_HEIGHT, 14.);
        assert_eq!(BAR_HEIGHT_SM, 12.);
        let ctx = egui::Context::default();
        let mut standard = 0.;
        let mut small = 0.;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                standard = standard_bar_height(ui);
                small = egui::TextStyle::Small.resolve(ui.style()).size;
            });
        });
        assert_eq!(standard, small + 8.);
    }

    #[test]
    fn progress_bar_paints_track_without_zero_fill_blob() {
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320., 120.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    bar_row(ui, None, Some(0.), "0 of 3 scans", standard_bar_height(ui));
                    bar_row(
                        ui,
                        None,
                        Some(1. / 3.),
                        "1 of 3 scans",
                        standard_bar_height(ui),
                    );
                });
            },
        );
        let rects: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => Some(rect),
                _ => None,
            })
            .collect();
        assert_eq!(
            rects
                .iter()
                .filter(|rect| rect.fill == TEXT_EDIT_FILL())
                .count(),
            2,
            "both bars need a visible background track"
        );
        let fills: Vec<_> = rects.iter().filter(|rect| rect.fill == ACCENT()).collect();
        assert_eq!(fills.len(), 1, "0% must not paint a fill blob");
        assert!(fills[0].rect.width() > BAR_MIN_WIDTH);
        let tracks: Vec<_> = rects
            .iter()
            .filter(|rect| rect.fill == TEXT_EDIT_FILL())
            .collect();
        for (label, track) in ["0 of 3 scans", "1 of 3 scans"].iter().zip(&tracks) {
            let text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == *label => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing in-bar status {label}"));
            assert!(
                (text.pos.x - track.rect.left() - TEXT_PAD).abs() < 0.5,
                "{label} must sit inside the bar at the left: text {:?}, track {:?}",
                text.pos,
                track.rect
            );
            assert!(text.pos.x + text.galley.size().x <= track.rect.right());
        }
    }

    #[test]
    fn helpers_render_headless_at_narrow_width() {
        let ctx = egui::Context::default();
        let mut query = String::new();
        let mut choice = 0;
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300., 700.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        search_field(ui, &mut query, "Search items…");
                        let badge_response = badge(ui, "Raw material", GOLD());
                        assert!(badge_response.rect.width() > 40.);
                        metric_card(ui, "Blueprints", "242", ACCENT());
                        metric_row(ui, &[("Recorded", "12".into()), ("Remaining", "3".into())]);
                        bar_row(ui, Some("Export"), Some(0.5), "50%", BAR_HEIGHT);
                        bar_row_fill(ui, None, Some(1.2), "Done", BAR_HEIGHT_LG, Some(GREEN()));
                        empty_state(ui, "No matching items.");
                        loading_row(ui, "Loading tools data…");
                        error_label(ui, "Something failed");
                        stat_grid(ui, "test-stats", |ui| {
                            ui.weak("Energy per Item");
                            ui.label("500 power");
                            ui.end_row();
                        });
                        selectable_frame(ui, true, ROW_FILL(), 5., |ui| {
                            ui.label("Selected row");
                        });
                        combo_box(ui, "test-combo", "Whole Plan", |ui| {
                            ui.selectable_value(&mut choice, 1, "Base 1");
                        });
                        labelled_combo_box(ui, "Terrain source", "Scanner Mesh (Mini2)", |ui| {
                            ui.selectable_value(&mut choice, 2, "Full-Resolution Terrain");
                        });
                    });
                },
            ));
        }
        let output = output.unwrap();
        let texts: Vec<&str> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        for expected in [
            "Raw material",
            "Blueprints",
            "242",
            "50%",
            "No matching items.",
            "Loading tools data…",
            "Something failed",
            "Whole Plan",
            "Terrain source",
        ] {
            assert!(texts.contains(&expected), "missing {expected}: {texts:?}");
        }
        // Nothing paints past the narrow panel.
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                assert!(
                    text.pos.x + text.galley.size().x <= 301.,
                    "{:?} overflows",
                    text.galley.text()
                );
            }
        }
    }

    #[test]
    fn combo_box_width_follows_column_not_window() {
        let ctx = egui::Context::default();
        let mut widths = Vec::new();
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 800.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::Window::new("Load Base Plan")
                        .collapsible(false)
                        .resizable(false)
                        .show(ctx, |ui| {
                            let response = combo_box(ui, "dialog-combo", "Whole Plan", |ui| {
                                ui.label("Base 1");
                            });
                            widths.push(response.response.rect.width());
                            ui.weak("Beside Current Plan");
                        });
                },
            );
        }
        let width = *widths.last().unwrap();
        assert!(width < 520., "dialog combo width {width}");
    }

    #[test]
    fn searchable_combo_search_width_is_stable_across_frames() {
        // Regression: the scanner target popup widened a few points
        // every frame once the query showed the clear button. The
        // search row must fit the popup width it is offered, or the
        // auto-sized popup stores the excess and offers it back as
        // more available width next frame.
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = ITEM_SPACING;
            style.animation_time = 0.0;
        });
        let mut query = "peeper".to_owned();
        let mut choice = String::new();
        let mut combo_centre = None;
        let mut search_widths = Vec::new();
        for frame in 0..40 {
            let events = match (frame, combo_centre) {
                (1, Some(pos)) => vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                (2, Some(pos)) => vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                _ => vec![],
            };
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 800.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("scanner-search-creep")
                        .exact_width(320.)
                        .show(ctx, |ui| {
                            let response = combo_box_searchable(
                                ui,
                                "scanner-target-test",
                                "Select resource / object",
                                |ui| {
                                    let search = search_field_clear_only(
                                        ui,
                                        &mut query,
                                        "Search scanner targets…",
                                    );
                                    search_widths.push(search.rect.width());
                                    ui.weak("3 targets");
                                    vertical_scroll_area()
                                        .auto_shrink([false, false])
                                        .max_height(scaled_height(ui, 320.))
                                        .show(ui, |ui| {
                                            for name in ["Peeper", "Reginald", "Boomerang"] {
                                                ui.selectable_value(
                                                    &mut choice,
                                                    name.to_owned(),
                                                    name,
                                                );
                                            }
                                        });
                                },
                            );
                            combo_centre = Some(response.response.rect.center());
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("Centre");
                    });
                },
            );
        }
        assert!(
            search_widths.len() > 30,
            "popup never opened: {search_widths:?}"
        );
        let settled = search_widths[2];
        assert!(
            search_widths[2..]
                .iter()
                .all(|width| (*width - settled).abs() <= 1.),
            "search width crept across frames: {search_widths:?}"
        );
    }

    #[test]
    fn diagram_font_scales_with_text_size() {
        let ctx = egui::Context::default();
        let mut sizes = Vec::new();
        for body in [14., 26.] {
            ctx.all_styles_mut(|style| {
                style
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(body));
            });
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300., 200.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        sizes.push(diagram_font(ui, 0.61).size);
                    });
                },
            );
        }
        assert!(sizes[1] > sizes[0] + 5., "sizes {sizes:?}");
    }

    #[test]
    fn compact_layer_slider_puts_name_right_of_shrunk_rail() {
        // Guardrail: the Map layer name sits beside a compact rail,
        // never above a full-width rail, and the row fits the
        // narrowest list panel by shrinking the rail and wrapping
        // the name beside it.
        assert_eq!(
            compact_side_label_rail_width(320., 150., 8.),
            COMPACT_SLIDER_WIDTH
        );
        assert_eq!(
            compact_side_label_rail_width(176., 150., 8.),
            SLIDER_MIN_WIDTH
        );
        for width in [320., LIST_SIDEBAR.min] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, 18.0);
            let mut step = 1usize;
            let mut slider_rect = egui::Rect::NOTHING;
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 200.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let widest = text_width(ui, "Inactive Lava Zone");
                            slider_rect = compact_slider_with_side_label(
                                ui,
                                egui::Slider::new(&mut step, 1..=5)
                                    .integer()
                                    .step_by(1.0)
                                    .show_value(false),
                                "Surface",
                                widest,
                                "Map Layer",
                            )
                            .rect;
                        });
                    },
                ));
            }
            assert!(
                slider_rect.width() <= COMPACT_SLIDER_WIDTH + 1.,
                "rail {} wider than compact cap at panel {width}",
                slider_rect.width()
            );
            let output = output.unwrap();
            let label = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Surface" => Some(text),
                    _ => None,
                })
                .expect("layer name painted");
            assert!(
                label.pos.x >= slider_rect.right(),
                "layer name at {} not right of rail ending {}",
                label.pos.x,
                slider_rect.right()
            );
            assert!(
                (label.pos.y - slider_rect.top()).abs() < slider_rect.height(),
                "layer name not on the slider row"
            );
            assert!(
                label.pos.x + label.galley.size().x <= width + 1.,
                "layer name overflows panel {width}"
            );
        }
        // Web map mirrors the desktop row: slider first, name right.
        let html = include_str!("../web-map/index.html");
        let css = include_str!("../web-map/style.css");
        assert!(html.find("layer-slider").unwrap() < html.find("layer-name").unwrap());
        assert!(css.contains("#layer-slider { width: 120px;"));
    }

    #[test]
    fn slider_reserve_measures_text_and_fits() {
        let ctx = egui::Context::default();
        let mut depth = 0f32;
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(280., 200.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        slider(
                            ui,
                            egui::Slider::new(&mut depth, 0.0..=2000.0)
                                .text("Thermal plant temperature")
                                .suffix(" °C"),
                            "Thermal plant temperature",
                            "200 °C",
                        );
                    });
                },
            ));
        }
        let output = output.unwrap();
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                assert!(
                    text.pos.x + text.galley.size().x <= 281.,
                    "{:?} overflows",
                    text.galley.text()
                );
            }
        }
    }
    #[test]
    fn text_width_measures() {
        let ctx = egui::Context::default();
        let mut width = 0.;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400., 200.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        width = text_width(ui, "Preparing…");
                    });
                },
            );
        }
        assert!(width > 40., "width {width}");
    }

    #[test]
    fn stat_and_slider_fit_narrow_sidebar() {
        let ctx = egui::Context::default();
        let mut depth = 0f32;
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(280., 300.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        sidebar_scroll(ui, "test-sidebar", |ui| {
                            slider(
                                ui,
                                egui::Slider::new(&mut depth, 0.0..=2000.0)
                                    .text("Base Depth")
                                    .suffix(" m"),
                                "Base Depth",
                                "2000 m",
                            );
                            card(ui, |ui| {
                                stat(ui, "Total Integrity", "12.34", GREEN());
                                stat(ui, "Production", "1234.56 /s", GREEN());
                                stat(ui, "Consumption", "9876.54 /s", GOLD());
                                stat(ui, "Capacity", "100000 power", ACCENT());
                            });
                        });
                    });
                },
            ));
        }
        let output = output.unwrap();
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                let right = text.pos.x + text.galley.size().x;
                assert!(right <= 281., "{:?} extends to {right}", text.galley.text());
            }
        }
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "100000 power"
        )));
        // Label takes the space the measured value leaves: no truncation
        // beside a short value even in a narrow sidebar.
        assert!(
            output.shapes.iter().any(|shape| matches!(
                &shape.shape,
                egui::Shape::Text(text) if text.galley.text() == "Total Integrity"
            )),
            "label truncated despite room"
        );
    }

    #[test]
    fn sidebar_minimums_shrink_and_content_fits_them() {
        // Panels used to stop at 240/270 and snap back when dragged
        // narrower. The floors are now sensible minimums, and the
        // shared controls wrap, stack or truncate inside them
        // instead of painting past the panel edge.
        const _: () = assert!(NAV_SIDEBAR.min <= 128.0);
        const _: () = assert!(LIST_SIDEBAR.min <= 176.0);
        const _: () = assert!(INSPECTOR_SIDEBAR.min <= 216.0);
        for widths in [NAV_SIDEBAR, LIST_SIDEBAR, INSPECTOR_SIDEBAR] {
            let range = widths.responsive_range(1400., 0.42);
            assert_eq!(*range.start(), widths.min);
        }
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut query = String::new();
        let mut depth = 0f32;
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 500.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test-min-panel")
                        .exact_width(LIST_SIDEBAR.min)
                        .show(ctx, |ui| {
                            sidebar_scroll_pill(ui, "test-min-scroll", false, |ui| {
                                search_field(ui, &mut query, "Search objects…");
                                slider(
                                    ui,
                                    egui::Slider::new(&mut depth, 0.0..=2000.0)
                                        .text("Base Depth")
                                        .suffix(" m"),
                                    "Base Depth",
                                    "2000 m",
                                );
                                badge(ui, "A very long badge label that cannot fit", GOLD());
                                button_group(ui, |ui| {
                                    let _ = ui.button("Expand All");
                                    let _ = ui.button("Collapse All");
                                });
                                let _ = selectable_row(
                                    ui,
                                    true,
                                    "A long list entry name",
                                    "A long list entry name",
                                );
                                ui.checkbox(&mut true, "Across Layers");
                            });
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.label("Centre");
                    });
                },
            ));
        }
        let output = output.unwrap();
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape
                && text.galley.text() != "Centre"
            {
                let right = text.pos.x + text.galley.size().x;
                assert!(
                    right <= LIST_SIDEBAR.min + 1.,
                    "{:?} extends to {right} past panel {}",
                    text.galley.text(),
                    LIST_SIDEBAR.min
                );
            }
        }
    }

    #[test]
    fn divider_spans_column_and_left_sidebar_has_no_pill_gap() {
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320., 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test-left")
                        .exact_width(300.)
                        .show(ctx, |ui| {
                            sidebar_scroll_pill(ui, "test-left-scroll", false, |ui| {
                                resizable_section(ui, "test-span", "Section", 60., 40., |ui| {
                                    ui.label("body");
                                });
                                ui.label("last row");
                            });
                        });
                },
            ));
        }
        let output = output.unwrap();
        // Divider line spans (nearly) the whole 300px column.
        let widest = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, .. } => Some((points[1].x - points[0].x).abs()),
                _ => None,
            })
            .fold(0f32, f32::max);
        assert!(widest > 255., "widest line {widest}");
        // Last row sits near the top: no switcher-clearance gap below it
        // is not directly observable, but content must not be pushed
        // down by clearance padding.
        let last_y = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "last row" => Some(text.pos.y),
                _ => None,
            })
            .unwrap();
        assert!(last_y < 200., "last row at {last_y}");
    }

    #[test]
    fn list_rows_reach_near_panel_side_without_double_inset() {
        // Regression: Encyclopedia rows sat inside a sidebar scroll
        // (14px inset) and a resizable section (another 14px), plus
        // the 8px panel margin, so names truncated beside a wide
        // empty strip at the panel side. Events' bounded list had
        // the single 14px inset. Rows must now end one small inset
        // from the panel margin, with no second subtraction.
        let ctx = egui::Context::default();
        let mut section_row_right = 0.0f32;
        let mut list_row_right = 0.0f32;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640., 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test-inset-left")
                        .exact_width(320.)
                        .show(ctx, |ui| {
                            sidebar_scroll_pill(ui, "test-inset-scroll", false, |ui| {
                                resizable_section(
                                    ui,
                                    "test-inset-section",
                                    "PDA Entries",
                                    60.,
                                    40.,
                                    |ui| {
                                        section_row_right = selectable_row(
                                            ui,
                                            false,
                                            "A long encyclopedia entry name",
                                            "A long encyclopedia entry name",
                                        )
                                        .rect
                                        .right();
                                    },
                                );
                            });
                        });
                    egui::SidePanel::right("test-inset-right")
                        .exact_width(320.)
                        .show(ctx, |ui| {
                            bounded_list_scroll(ui, "test-inset-list", None, |ui| {
                                list_row_right = selectable_row(
                                    ui,
                                    false,
                                    "A long event name",
                                    "A long event name",
                                )
                                .rect
                                .right();
                            });
                        });
                },
            );
        }
        // 320px panel: 8px frame margin + SCROLLBAR_INSET from each
        // panel side (left panel's right edge at 320, right panel
        // spanning 320..640).
        let expected_gap = 8.0 + SCROLLBAR_INSET;
        assert!(
            (320.0 - section_row_right - expected_gap).abs() < 1.0,
            "section row ends at {section_row_right}, gap {}",
            320.0 - section_row_right
        );
        assert!(
            (640.0 - list_row_right - expected_gap).abs() < 1.0,
            "list row ends at {list_row_right}, gap {}",
            640.0 - list_row_right
        );
    }

    #[test]
    fn virtual_list_rows_stride_exactly_and_width_stays_pinned() {
        // Rows render at exactly the declared height; the only gap is
        // item_spacing.y, which egui adds itself. A taller declared
        // height would inflate the scroll extent and strand a blank
        // band below the last row.
        let ctx = egui::Context::default();
        let mut tops: Vec<f32> = Vec::new();
        let mut rights: Vec<f32> = Vec::new();
        let mut spacing_y = 0.0_f32;
        for width in [640.0_f32, 640.0, 320.0, 320.0] {
            tops.clear();
            rights.clear();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        bounded_variable_virtual_list_scroll(
                            ui,
                            "test-virtual-list",
                            &[40.0; 100],
                            |ui, range| {
                                spacing_y = ui.spacing().item_spacing.y;
                                for i in range {
                                    exact_height_row(ui, i, 40.0, |ui| {
                                        tops.push(ui.max_rect().top());
                                        rights.push(ui.max_rect().right());
                                        ui.label(format!(
                                            "Row {i} with a long name that truncates"
                                        ));
                                    });
                                }
                            },
                        );
                    });
                },
            );
        }
        // After shrinking, rows fit the narrow pane instead of keeping
        // the width they had at 640px.
        assert!(
            rights.iter().all(|right| *right <= 320.0),
            "rows escaped the shrunken pane: {rights:?}"
        );
        assert!(tops.len() > 5, "only {} rows laid out", tops.len());
        for pair in tops.windows(2) {
            let stride = pair[1] - pair[0];
            assert!(
                (stride - (40.0 + spacing_y)).abs() < 0.5,
                "row stride {stride}, tops {tops:?}"
            );
        }
        // The list fills the pane height: the last visible row starts
        // within one stride of the bottom, not cut off above it.
        let last_top = *tops.last().unwrap();
        assert!(
            last_top + 40.0 > 400.0 - (40.0 + spacing_y),
            "list cut off above the bottom: last row top {last_top}"
        );
    }

    #[test]
    fn disabled_section_cannot_expand() {
        let ctx = egui::Context::default();
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 400.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        resizable_section_enabled(
                            ui,
                            "test-disabled",
                            "Save Data",
                            120.,
                            60.,
                            true,
                            None,
                            false,
                            Some("load a save first"),
                            |ui| {
                                ui.label("secret body");
                            },
                        );
                    });
                },
            )
        };
        let has_body = |output: &egui::FullOutput| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "secret body")
            })
        };
        assert!(!has_body(&render(vec![])));
        // Clicking the header must not expand it.
        let pos = egui::pos2(60., 20.);
        render(vec![egui::Event::PointerMoved(pos)]);
        render(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        let output = render(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!has_body(&output));
        assert!(output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains("load a save first"))
        }));
    }

    #[test]
    fn resizable_height_divider_drag_persists_height() {
        let ctx = egui::Context::default();
        let marker_pos = std::cell::Cell::new(0f32);
        let seen_height = std::cell::Cell::new(0f32);
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        resizable_height(ui, "test-floorplan", 220., 120., |ui, height| {
                            seen_height.set(height);
                            ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), height),
                                egui::Sense::hover(),
                            );
                        });
                        marker_pos.set(ui.label("below").rect.top());
                    });
                },
            )
        };
        render(vec![]);
        assert_eq!(seen_height.get(), 220.);
        let before = marker_pos.get();
        let start = egui::pos2(180., before - 6.);
        let end = start + egui::vec2(0., 100.);
        render(vec![egui::Event::PointerMoved(start)]);
        render(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![egui::Event::PointerMoved(end)]);
        render(vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![]);
        assert!(seen_height.get() > 280., "height {}", seen_height.get());
        assert!(marker_pos.get() > before + 60.);
    }

    #[test]
    fn resizable_section_divider_drag_changes_height() {
        let ctx = egui::Context::default();
        let marker_pos = std::cell::Cell::new(0f32);
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 1000.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        resizable_section(ui, "test-a", "Section A", 120., 60., |ui| {
                            for i in 0..40 {
                                ui.label(format!("row {i}"));
                            }
                        });
                        marker_pos.set(ui.label("Section B marker").rect.top());
                    });
                },
            )
        };
        render(vec![]);
        render(vec![]);
        let before = marker_pos.get();
        // Auto-fit: all 40 rows show, far past the 120px default.
        assert!(before > 600., "40-row section marker at {before}");
        // Divider sits just under the full-height body.
        let start = egui::pos2(180., before - 6.);
        let end = start + egui::vec2(0., 80.);
        render(vec![egui::Event::PointerMoved(start)]);
        render(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![egui::Event::PointerMoved(end)]);
        render(vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![]);
        let after = marker_pos.get();
        assert!(after > before + 40., "marker {before} -> {after}");
    }

    fn section_text_y(output: &egui::FullOutput, text: &str) -> f32 {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(shape) if shape.galley.text() == text => Some(shape.pos.y),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing text {text:?}"))
    }

    fn section_text_visible(output: &egui::FullOutput, text: &str) -> bool {
        output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(shape) if shape.galley.text() == text => {
                shape.pos.y >= clipped.clip_rect.top() && shape.pos.y < clipped.clip_rect.bottom()
            }
            _ => false,
        })
    }

    fn wheel_down() -> Vec<egui::Event> {
        vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0., -240.),
            modifiers: egui::Modifiers::NONE,
        }]
    }

    #[test]
    fn long_section_auto_fits_full_height_and_outer_panel_scrolls() {
        let ctx = egui::Context::default();
        let rows = std::cell::Cell::new(3usize);
        // Layout positions, captured directly: painted text below
        // the outer fold is culled from the output shapes.
        let marker_pos = std::cell::Cell::new(0f32);
        let last_row_pos = std::cell::Cell::new(0f32);
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 700.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        sidebar_scroll(ui, "test-autofit-outer", |ui| {
                            // 320px was the old auto-fit cap.
                            resizable_section(ui, "test-fit", "Crafting", 320., 80., |ui| {
                                for i in 0..rows.get() {
                                    let row = ui.label(format!("row {i}"));
                                    if i + 1 == rows.get() {
                                        last_row_pos.set(row.rect.top());
                                    }
                                }
                            });
                            marker_pos.set(ui.label("next section marker").rect.top());
                        });
                    });
                },
            )
        };
        // Three rows: body shrinks to content, nowhere near 320px.
        render(vec![]);
        render(vec![]);
        let small = marker_pos.get();
        assert!(small < 170., "3-row section marker at {small}");
        // Content grows: auto-fit follows without any drag.
        rows.set(10);
        render(vec![]);
        render(vec![]);
        let grown = marker_pos.get();
        assert!(grown > small + 80., "grown {small} -> {grown}");
        // Very long content auto-fits its full height instead of
        // capping at the default and scrolling internally: the last
        // row and the following section sit far below the fold.
        rows.set(100);
        render(vec![]);
        render(vec![]);
        let full = marker_pos.get();
        assert!(full > 1500., "100-row section marker at {full}");
        assert!(
            last_row_pos.get() > 1400.,
            "last row at {}",
            last_row_pos.get()
        );
        // The wheel over the section body scrolls the outer panel
        // (no internal vertical scrollbar to swallow it), bringing
        // the pushed-down content towards the fold.
        render(vec![egui::Event::PointerMoved(egui::pos2(180., 300.))]);
        render(wheel_down());
        for _ in 0..10 {
            render(vec![]);
        }
        let scrolled = marker_pos.get();
        assert!(
            scrolled < full - 50.,
            "outer panel did not scroll: {full} -> {scrolled}"
        );
    }

    #[test]
    fn short_section_never_clips_last_row_at_dragged_height() {
        // Base Planning Options shape: a short fixed control list
        // ending in Manage Data. Dragging its divider up (or a
        // persisted smaller height) must not clip that last row or
        // let the following section overlap it.
        let ctx = egui::Context::default();
        let last_bottom = std::cell::Cell::new(0f32);
        let marker_top = std::cell::Cell::new(0f32);
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        resizable_section(ui, "test-short", "Options", 420., 70., |ui| {
                            for i in 0..6 {
                                ui.label(format!("option {i}"));
                            }
                            last_bottom.set(ui.button("Manage Data").rect.bottom());
                        });
                        marker_top.set(ui.label("next section marker").rect.top());
                    });
                },
            )
        };
        render(vec![]);
        render(vec![]);
        let fitted_marker = marker_top.get();
        assert!(last_bottom.get() < fitted_marker);
        // Drag the divider well up into the section body.
        let start = egui::pos2(180., fitted_marker - 10.);
        let end = start - egui::vec2(0., 200.);
        render(vec![egui::Event::PointerMoved(start)]);
        render(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![egui::Event::PointerMoved(end)]);
        render(vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![]);
        render(vec![]);
        assert!(
            last_bottom.get() < marker_top.get(),
            "last row {} overlaps next section {}",
            last_bottom.get(),
            marker_top.get()
        );
        assert!(
            (marker_top.get() - fitted_marker).abs() < 30.,
            "short section clipped instead of auto-fitting: {fitted_marker} -> {}",
            marker_top.get()
        );
    }

    #[test]
    fn dragged_section_height_sticks_scrolls_internally_and_double_click_resets() {
        let ctx = egui::Context::default();
        let rows = std::cell::Cell::new(40usize);
        // Layout position of the first row, captured directly: once
        // scrolled above the body clip its text shape is culled.
        let first_row_pos = std::cell::Cell::new(0f32);
        let render = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 900.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        resizable_section(ui, "test-dragged", "Crafting", 320., 80., |ui| {
                            for i in 0..rows.get() {
                                let row = ui.label(format!("row {i}"));
                                if i == 0 {
                                    first_row_pos.set(row.rect.top());
                                }
                            }
                        });
                        ui.label("next section marker");
                    });
                },
            )
        };
        let click = |pos| {
            render(vec![egui::Event::PointerMoved(pos)]);
            render(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }]);
            render(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }])
        };
        render(vec![]);
        let full = section_text_y(&render(vec![]), "next section marker");
        assert!(full > 600., "40-row section marker at {full}");
        // Drag the divider up: the chosen height then sticks even
        // when the content shrinks and grows back.
        let start = egui::pos2(180., full - 6.);
        let end = start - egui::vec2(0., 420.);
        render(vec![egui::Event::PointerMoved(start)]);
        render(vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]);
        render(vec![egui::Event::PointerMoved(end)]);
        render(vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        let dragged = section_text_y(&render(vec![]), "next section marker");
        assert!(dragged < full - 300., "dragged {full} -> {dragged}");
        rows.set(3);
        render(vec![]);
        let stuck_small = section_text_y(&render(vec![]), "next section marker");
        assert!(
            (stuck_small - dragged).abs() < 30.,
            "user height not kept for small content: {dragged} -> {stuck_small}"
        );
        rows.set(40);
        render(vec![]);
        let output = render(vec![]);
        let stuck = section_text_y(&output, "next section marker");
        assert!(
            (stuck - dragged).abs() < 30.,
            "user height not kept for long content: {dragged} -> {stuck}"
        );
        // At the dragged height the body scrolls internally: the
        // last row is clipped until the wheel scrolls the body,
        // while the following section stays put.
        assert!(section_text_visible(&output, "row 0"));
        assert!(!section_text_visible(&output, "row 39"));
        let row0_before = first_row_pos.get();
        render(vec![egui::Event::PointerMoved(egui::pos2(180., 200.))]);
        render(wheel_down());
        let mut output = render(vec![]);
        for _ in 0..10 {
            output = render(vec![]);
        }
        let after_wheel = section_text_y(&output, "next section marker");
        assert!(
            (after_wheel - stuck).abs() < 30.,
            "internal scroll moved following section: {stuck} -> {after_wheel}"
        );
        assert!(
            first_row_pos.get() < row0_before - 50.,
            "body did not scroll internally"
        );
        // Double-clicking the divider returns to full auto-fit.
        let divider = egui::pos2(180., after_wheel - 6.);
        click(divider);
        click(divider);
        render(vec![]);
        let reset = section_text_y(&render(vec![]), "next section marker");
        assert!(
            reset > full - 60.,
            "double-click did not reset to auto-fit: {after_wheel} -> {reset} (full {full})"
        );
    }

    #[test]
    fn stored_default_height_from_older_build_is_ignored() {
        let ctx = egui::Context::default();
        let mut marker = 0.;
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(360., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        // Older builds persisted the default height
                        // under this id as if the user had chosen it.
                        let old_id =
                            ui.make_persistent_id(("resizable-section-height", "test-old"));
                        ui.ctx()
                            .data_mut(|data| data.insert_persisted(old_id, 500f32));
                        resizable_section(ui, "test-old", "Crafting", 320., 80., |ui| {
                            ui.label("Entire Section");
                            ui.label("Recipes");
                            ui.label("Item Icons");
                        });
                        ui.label("next section marker");
                    });
                },
            );
            marker = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "next section marker" => {
                        Some(text.pos.y)
                    }
                    _ => None,
                })
                .unwrap();
        }
        assert!(marker < 170., "old stored height pinned section: {marker}");
    }

    #[test]
    fn list_entry_options_clamp_and_scale() {
        set_list_entry_options(true, 9.0);
        assert!(list_entry_wrap());
        assert_eq!(list_entry_scale(), 1.75);
        set_list_entry_options(false, 1.0);
        assert!(!list_entry_wrap());
        assert_eq!(list_entry_scale(), 1.0);
    }

    #[test]
    fn list_wrapping_prefers_words_then_capitals_then_letters() {
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let mut results: Vec<(String, String)> = Vec::new();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640., 500.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for (text, width) in [
                        ("AbandonedBaseFloatingIsland1 (1/0)", 290.0),
                        ("DeepGrandReefAbandonedBase (1/0)", 290.0),
                        ("PDADataTerminal", 120.0),
                        ("Precursor Prison Aquarium", 180.0),
                        ("Precursor Prison Aquarium Emperor Log 1", 260.0),
                        ("Emperor Telepathic Contact 2", 240.0),
                        ("Emperor Telepathic Contact 3", 200.0),
                        ("abcdefghijklmnopqrstuvwxyz", 90.0),
                    ] {
                        let job = wrapped_list_job(ui, text.into(), width, egui::TextStyle::Body);
                        results.push((text.to_owned(), job.text.clone()));
                    }
                });
            },
        );
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        for (original, wrapped) in &results {
            // No visible spaces or hyphens inserted into names, and
            // no orphaned count fragments.
            assert_eq!(
                wrapped
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>(),
                original
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>(),
                "{original:?} -> {wrapped:?}"
            );
            for line in wrapped.lines() {
                assert!(
                    !matches!(line.trim(), ")" | "0)" | "(1/0" | "(1/"),
                    "orphaned count in {wrapped:?}"
                );
            }
        }
        // CamelCase breaks only before capitals, count stays whole.
        let first = &results[0].1;
        assert!(first.contains('\n'), "{first:?}");
        assert!(
            first.lines().any(|line| line.contains("(1/0)")),
            "{first:?}"
        );
        // Acronym stays together.
        assert!(
            results[2]
                .1
                .lines()
                .next()
                .is_some_and(|line| line.starts_with("PDA")),
            "{:?}",
            results[2].1
        );
        // Normal words wrap whole.
        for line in results[3].1.lines() {
            for word in line.split_whitespace() {
                assert!(
                    ["Precursor", "Prison", "Aquarium"].contains(&word),
                    "{:?}",
                    results[3].1
                );
            }
        }
        // A trailing number stays with the word before it instead
        // of wrapping alone onto the next line.
        for wrapped in [&results[4].1, &results[5].1, &results[6].1] {
            for line in wrapped.lines() {
                assert!(
                    !matches!(line.trim(), "1" | "2" | "3"),
                    "orphaned trailing number in {wrapped:?}"
                );
            }
        }
        assert!(
            results[4].1.lines().any(|line| line.contains("Log 1")),
            "{:?}",
            results[4].1
        );
        assert!(
            results[5].1.lines().any(|line| line.contains("Contact 2")),
            "{:?}",
            results[5].1
        );
        assert!(
            results[6].1.lines().any(|line| line.contains("Contact 3")),
            "{:?}",
            results[6].1
        );
        // Long lowercase token falls back to letters.
        assert!(results[7].1.contains('\n'), "{:?}", results[7].1);
        assert_eq!(results[7].1.replace('\n', ""), results[7].0);
    }

    #[test]
    fn button_group_stacks_whole_buttons_in_a_narrow_panel() {
        // The Map layer buttons at the width in Maddy's screenshot:
        // Biomes and Small Caves fit, Height Slice must move whole
        // onto the next row instead of wrapping letter by letter.
        for (panel_width, stacked) in [(420.0, false), (220.0, true), (150.0, true)] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, 18.0);
            let mut rects = Vec::new();
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(panel_width + 200.0, 500.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::SidePanel::left("test-button-group")
                            .exact_width(panel_width)
                            .show(ctx, |ui| {
                                // Same wrap-mode scroll column the
                                // real Map panel uses.
                                sidebar_scroll(ui, "test-button-group-scroll", |ui| {
                                    rects = button_group(ui, |ui| {
                                        ["Biomes", "Small Caves", "Height Slice"]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(index, label)| {
                                                ui.selectable_label(index == 0, label).rect
                                            })
                                            .collect::<Vec<_>>()
                                    });
                                });
                            });
                    },
                ));
            }
            let output = output.unwrap();
            for label in ["Biomes", "Small Caves", "Height Slice"] {
                let text = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => Some(text),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{label} not rendered whole at {panel_width}pt"));
                assert_eq!(
                    text.galley.rows.len(),
                    1,
                    "{label} wrapped inside its button at {panel_width}pt"
                );
            }
            assert_eq!(rects.len(), 3);
            for rect in &rects {
                assert!(
                    rect.right() <= panel_width + 1.0,
                    "button {rect:?} escapes the {panel_width}pt panel"
                );
                assert!(
                    rect.height() < 40.0,
                    "button {rect:?} grew tall at {panel_width}pt"
                );
            }
            if stacked {
                assert!(
                    rects[2].top() > rects[0].top(),
                    "Height Slice did not stack at {panel_width}pt: {rects:?}"
                );
            } else {
                assert!(
                    (rects[2].top() - rects[0].top()).abs() < 1.0,
                    "buttons stacked unnecessarily at {panel_width}pt: {rects:?}"
                );
            }
        }
    }

    #[test]
    fn wrapped_toolbar_slider_keeps_speed_label_inside_panel() {
        for panel_width in [320.0, 420.0, 640.0] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, 18.0);
            let mut speed = 1.0;
            let mut slider_rect = egui::Rect::NOTHING;
            let mut output = None;
            for _ in 0..3 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(panel_width + 200.0, 500.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::SidePanel::left("test-toolbar-slider")
                            .exact_width(panel_width)
                            .show(ctx, |ui| {
                                button_group(ui, |ui| {
                                    let _ = ui.button("Reset View");
                                    let _ = ui.selectable_label(false, "Orbit");
                                    let _ = ui.selectable_label(true, "First Person");
                                    slider_rect = wrapped_toolbar_slider(
                                        ui,
                                        egui::Slider::new(&mut speed, 1.0..=40.0)
                                            .text("Speed")
                                            .suffix(" m/s"),
                                        "Speed",
                                        "40.0 m/s",
                                    )
                                    .rect;
                                    let _ = ui.button("Keybinds");
                                });
                            });
                    },
                ));
            }
            assert!(
                slider_rect.right() <= panel_width + 1.0,
                "slider {slider_rect:?} escapes {panel_width}pt panel"
            );
            let output = output.unwrap();
            let speed_text = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Speed" => Some(text),
                    _ => None,
                })
                .expect("Speed label rendered");
            assert!(
                speed_text.pos.x + speed_text.galley.size().x <= panel_width + 1.0,
                "Speed label escapes {panel_width}pt panel"
            );
        }
    }

    #[test]
    fn slider_id_survives_conditional_widget_above_it() {
        // Regression: the Power Generation "Example" label
        // appeared/disappeared above the Thermal Plant sliders as
        // values crossed the example values, shifting auto ids
        // and dropping the drag mid-slide.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut plants = 1usize;
        let mut ids = Vec::new();
        for show_label in [true, false, true] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 500.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if show_label {
                            ui.weak("Conditional");
                        }
                        ids.push(
                            slider(
                                ui,
                                egui::Slider::new(&mut plants, 1..=100).text("Plants"),
                                "Plants",
                                "100",
                            )
                            .id,
                        );
                    });
                },
            );
        }
        assert_eq!(ids.len(), 3);
        assert!(
            ids.iter().all(|id| *id == ids[0]),
            "slider id changed when a conditional widget toggled: {ids:?}"
        );
    }

    #[test]
    fn text_list_rows_share_height_and_wrap_taller() {
        const { assert!(DEFAULT_LIST_ENTRY_WRAP) }
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut heights = Vec::new();
        for wrap in [true, false] {
            set_list_entry_options(wrap, 1.0);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320., 500.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let baseline = row_height(ui);
                        let short =
                            selectable_row_sized(ui, false, "Cyclops", "Cyclops", 180.0, None)
                                .rect
                                .height();
                        let long = selectable_row_sized(
                            ui,
                            false,
                            "Precursor Prison Aquarium Telepathic Contact",
                            "Precursor Prison Aquarium Telepathic Contact",
                            180.0,
                            None,
                        )
                        .rect
                        .height();
                        let label = list_label(
                            ui,
                            180.0,
                            RichText::new("Precursor Prison Aquarium Telepathic Contact"),
                            "Precursor Prison Aquarium Telepathic Contact",
                        )
                        .rect
                        .height();
                        heights.push((baseline, short, long, label));
                    });
                },
            );
        }
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        assert_eq!(heights[0].0, heights[0].1);
        assert!(heights[0].2 > heights[0].0, "{heights:?}");
        assert!(heights[0].3 > heights[0].0, "{heights:?}");
        assert_eq!(heights[1].0, heights[1].2);
        assert_eq!(heights[1].0, heights[1].3);
        assert_eq!(
            variable_visible_range(&[10.0, 30.0, 10.0], 5.0, 12.0, 52.0),
            1..3
        );
    }

    #[test]
    fn wrapped_selectable_rows_paint_inside_their_declared_height() {
        // Regression: long Events titles wrapped to a line the
        // virtualised list had not allocated (painting over the
        // next row) or collapsed to an ellipsis, because the
        // pre-wrapped job was re-laid-out by egui::Button at a
        // narrower width than it was measured at. The painted
        // galley must be the measured one, inside the declared
        // height, with no ellipsis while wrapping is on.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let title = "Precursor Prison Aquarium Emperor Log 1";
        let mut declared = 0.0;
        let mut rects = Vec::new();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 500.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    declared = text_list_row_height(ui, title, 280.0, None);
                    for _ in 0..2 {
                        rects.push(selectable_row_sized(ui, false, title, title, 280.0, None).rect);
                    }
                });
            },
        );
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        assert_eq!(rects[0].height(), declared, "{rects:?} vs {declared}");
        assert!(
            rects[1].top() >= rects[0].bottom(),
            "rows overlap: {rects:?}"
        );
        let painted: Vec<&egui::epaint::TextShape> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains("Precursor") => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(painted.len(), 2, "one galley per row");
        for (text, rect) in painted.iter().zip(&rects) {
            assert!(
                !text.galley.text().contains('\u{2026}'),
                "wrapped row ellipsised: {:?}",
                text.galley.text()
            );
            assert!(
                text.galley
                    .text()
                    .lines()
                    .any(|line| line.contains("Log 1")),
                "trailing number orphaned: {:?}",
                text.galley.text()
            );
            assert!(
                text.pos.y >= rect.top() - 1.0
                    && text.pos.y + text.galley.size().y <= rect.bottom() + 1.0,
                "painted text escapes its row: {:?} in {rect:?}",
                text.galley.text()
            );
        }
    }

    #[test]
    fn only_one_tooltip_claims_a_frame() {
        // Overlapping row and inner widget both hovered: the first
        // claim wins, the second is dropped, so two tooltips can
        // never stack.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut claims = (false, false);
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420., 600.),
                    )),
                    events: vec![egui::Event::PointerMoved(egui::pos2(60., 28.))],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect =
                            egui::Rect::from_min_size(egui::pos2(8., 8.), egui::vec2(200., 40.));
                        let inner = ui.interact(
                            rect,
                            egui::Id::new("tooltip-test-inner"),
                            egui::Sense::click(),
                        );
                        claims.0 = claim_tooltip(&inner);
                        let outer = ui.interact(
                            rect,
                            egui::Id::new("tooltip-test-outer"),
                            egui::Sense::click(),
                        );
                        claims.1 = claim_tooltip(&outer);
                    });
                },
            );
        }
        assert!(claims.0, "first hovered widget claims the tooltip");
        assert!(!claims.1, "second claim in the same frame is dropped");
    }

    #[test]
    fn tooltip_letter_breaks_unbreakable_text_inside_tooltip_width() {
        // A single unbreakable name wider than the tooltip must
        // wrap inside it, not paint past it. List-entry wrapping
        // off must not disable tooltip wrapping.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(false, 1.0);
        let long = "Antidisestablishmentarianism".repeat(6);
        let mut output = None;
        // Enough frames to pass egui's tooltip delay.
        for frame in 0..90 {
            output = Some(ctx.run(
                egui::RawInput {
                    time: Some(frame as f64),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 600.),
                    )),
                    events: if frame == 0 {
                        vec![egui::Event::PointerMoved(egui::pos2(60., 28.))]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let rect =
                            egui::Rect::from_min_size(egui::pos2(8., 8.), egui::vec2(200., 40.));
                        ui.interact(rect, egui::Id::new("tooltip-wrap"), egui::Sense::click())
                            .hover_text_once(long.clone());
                    });
                },
            ));
        }
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        let output = output.unwrap();
        let tooltip = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text().contains("Antidis") => Some(text),
                _ => None,
            })
            .next()
            .expect("tooltip painted");
        assert!(
            tooltip.galley.text().contains('\n'),
            "tooltip did not wrap: {:?}",
            tooltip.galley.text()
        );
        assert!(
            tooltip.galley.size().x <= 501.0,
            "tooltip paints {} wide, past the 500pt tooltip width",
            tooltip.galley.size().x
        );
    }
    #[test]
    fn centered_row_bounds_height_and_centres_children() {
        // Marker-row regression: a right-aligned button group in an
        // unbounded horizontal layout stretched the row to the
        // section height, stranding the buttons at the bottom.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING, 0.0);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 600.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let top = ui.cursor().min.y;
                    centered_row(ui, 320., 36., |ui| {
                        rects.0 = ui.label("Marker 1").rect;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            rects.1 = ui.add_sized([28., 28.], egui::Button::new("")).rect;
                        });
                    });
                    rects.2 = ui.cursor().min.y - top;
                });
            },
        );
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        // The row advances by its declared height plus item spacing,
        // not by the panel height.
        assert!(rects.2 < 60., "row advance {}", rects.2);
        // Label and button share the row's vertical centre.
        assert!(
            (rects.0.center().y - rects.1.center().y).abs() < 1.0,
            "label {:?} button {:?}",
            rects.0,
            rects.1
        );
        assert!(rects.1.right() <= 320. + 20., "button {:?}", rects.1);
    }

    #[test]
    fn value_box_never_wraps_and_caps_at_max_width() {
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut rect = egui::Rect::NOTHING;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 300.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    rect = value_box(
                        ui,
                        "Placing: Very Long Catalogue Piece Name",
                        ACCENT(),
                        "Placing: Very Long Catalogue Piece Name",
                        120.,
                    )
                    .rect;
                });
            },
        );
        assert!((rect.width() - 120.).abs() < 1., "{rect:?}");
        assert!(rect.height() < 40., "{rect:?}");
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                assert_eq!(text.galley.rows.len(), 1, "{:?}", text.galley.text());
            }
        }
    }

    #[test]
    fn transient_status_hides_after_five_seconds_unless_persistent() {
        let ctx = egui::Context::default();
        let start = std::time::Instant::now();
        let mut status = TransientStatus::default();
        status.set("Exported Base One.");
        assert_eq!(
            status.visible_at(&ctx, start).as_deref(),
            Some("Exported Base One.")
        );
        // Re-setting the same text does not restart the clock.
        status.set("Exported Base One.");
        assert!(
            status
                .visible_at(&ctx, start + std::time::Duration::from_secs(5))
                .is_none()
        );
        status.set_persistent("Exporting 3D model…");
        assert!(
            status
                .visible_at(&ctx, start + std::time::Duration::from_secs(60))
                .is_some()
        );
        status.set("Exported Base Two.");
        assert!(
            status
                .visible_at(&ctx, start + std::time::Duration::from_secs(60))
                .is_some()
        );
        assert!(
            status
                .visible_at(&ctx, start + std::time::Duration::from_secs(65))
                .is_none()
        );
    }

    #[test]
    fn selectable_frame_rows_span_full_width_and_click_anywhere() {
        // Base Planning catalogue regression: a short piece name
        // painted a narrower selected box than its neighbours, and
        // only the content area felt clickable. Every row box must
        // span the full available width, and a click on the empty
        // right side of a short row must still select it. A click
        // directly on the resource-cost text must select too: a
        // text-selectable label there swallowed the row click.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        let mut widths = (0.0, 0.0, 0.0);
        let mut clicked = false;
        let mut cost_clicked = false;
        let mut click_pos = egui::Pos2::ZERO;
        let mut cost_pos = egui::Pos2::ZERO;
        for frame in 0..8 {
            let press = |pos| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let release = |pos| {
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }]
            };
            let events = match frame {
                2 => press(click_pos),
                3 => release(click_pos),
                5 => press(cost_pos),
                6 => release(cost_pos),
                _ => Vec::new(),
            };
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(420., 300.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        widths.2 = ui.available_width();
                        let (_, short) = selectable_frame_response(
                            ui,
                            true,
                            Color32::TRANSPARENT,
                            SPACE_XS,
                            |ui| {
                                ui.label("Wall");
                            },
                        );
                        widths.0 = short.rect.width();
                        let (_, long) = selectable_frame_response(
                            ui,
                            false,
                            Color32::TRANSPARENT,
                            SPACE_XS,
                            |ui| {
                                ui.label("A very long catalogue piece name here");
                            },
                        );
                        widths.1 = long.rect.width();
                        let (_, row) = selectable_frame_clickable(
                            ui,
                            "test-full-width-row",
                            true,
                            Color32::TRANSPARENT,
                            SPACE_XS,
                            36.,
                            |ui| {
                                ui.label("Door");
                            },
                        );
                        click_pos = egui::pos2(row.rect.right() - 6., row.rect.center().y);
                        if row.clicked() {
                            clicked = true;
                        }
                        let (_, cost_row) = selectable_frame_clickable(
                            ui,
                            "test-cost-text-row",
                            false,
                            Color32::TRANSPARENT,
                            SPACE_XS,
                            52.,
                            |ui| {
                                ui.vertical(|ui| {
                                    ui.label("I compartment");
                                    cost_pos = ui
                                        .add(
                                            egui::Label::new(RichText::new("2x Titanium").small())
                                                .wrap_mode(egui::TextWrapMode::Extend)
                                                .halign(egui::Align::Min),
                                        )
                                        .rect
                                        .center();
                                });
                            },
                        );
                        if cost_row.clicked() {
                            cost_clicked = true;
                        }
                    });
                },
            );
        }
        assert!(
            (widths.0 - widths.2).abs() < 1.0,
            "short row {} vs available {}",
            widths.0,
            widths.2
        );
        assert!(
            (widths.1 - widths.2).abs() < 1.0,
            "long row {} vs available {}",
            widths.1,
            widths.2
        );
        assert!(clicked, "click on empty right side did not select");
        assert!(cost_clicked, "click on resource-cost text did not select");
    }

    #[test]
    fn icon_rows_match_card_fill_and_size_to_icon() {
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let mut heights = (0.0, 0.0, 0.0);
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 300.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    heights.0 = row_height(ui);
                    heights.1 = selectable_icon_row(
                        ui,
                        false,
                        RichText::new("Alien containment"),
                        "Alien containment",
                        360.,
                        &[],
                        0.,
                        None,
                    )
                    .rect
                    .height();
                    heights.2 = selectable_icon_row(
                        ui,
                        false,
                        RichText::new("Reefback"),
                        "Reefback",
                        360.,
                        &[None],
                        48.,
                        Some(("840 power", GOLD())),
                    )
                    .rect
                    .height();
                });
            },
        );
        assert_eq!(heights.0, heights.1, "{heights:?}");
        assert!(heights.2 >= 48., "{heights:?}");
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Rect(rect)
                if rect.fill == CARD_FILL() && rect.stroke == egui::Stroke::NONE
        )));
    }

    #[test]
    fn status_text_does_not_make_one_line_rows_tall() {
        // Regression: a one-line blueprint name with an "Available"
        // status became a two-line row (name at the top, status
        // below) in a narrow list, and wrapped rows multiplied
        // their whole text height by List Entry Size on top of the
        // text size, reaching three to four lines tall.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let mut heights = (0.0, 0.0, 0.0);
        let mut expand_bottom = 0.0;
        let mut first_row_top = 0.0;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 500.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    heights.0 = row_height(ui);
                    heights.1 = selectable_icon_row(
                        ui,
                        false,
                        RichText::new("Cyclops Hull Blueprint"),
                        "Cyclops Hull Blueprint",
                        263.,
                        &[],
                        0.,
                        Some(("Available", ACCENT())),
                    )
                    .rect
                    .height();
                    let mut open = None;
                    expand_collapse_all(ui, &mut open);
                    bounded_list_scroll(ui, "test-status-rows", None, |ui| {
                        let row = selectable_icon_row(
                            ui,
                            false,
                            RichText::new("Cyclops Hull Blueprint"),
                            "Cyclops Hull Blueprint",
                            ui.available_width(),
                            &[],
                            0.,
                            Some(("Available", ACCENT())),
                        );
                        first_row_top = row.rect.top();
                    });
                });
            },
        );
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape
                && text.galley.text() == "Expand All"
            {
                expand_bottom = text.pos.y + text.galley.size().y;
            }
        }
        assert_eq!(heights.0, heights.1, "status row heights {heights:?}");
        assert!(
            expand_bottom <= first_row_top,
            "Expand All bottom {expand_bottom} overlaps first row top {first_row_top}"
        );
        // Wrapped two-line row at the largest entry scale stays
        // about two lines, not three or four.
        set_list_entry_options(true, 1.75);
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 500.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    heights.0 = row_height(ui);
                    heights.2 = selectable_row_sized(
                        ui,
                        false,
                        "Precursor Prison Aquarium Telepathic Contact",
                        "Precursor Prison Aquarium Telepathic Contact",
                        263.,
                        None,
                    )
                    .rect
                    .height();
                });
            },
        );
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        assert!(
            heights.2 < heights.0 * 2.2,
            "wrapped row ballooned: baseline {} wrapped {}",
            heights.0,
            heights.2
        );
    }

    #[test]
    fn wrapping_name_beside_status_gets_its_extra_line() {
        // A name that already wraps must be measured in the width
        // left beside its status, not the full row: measuring the
        // full width under-counted lines and clipped the last one.
        // A long status on an icon row truncates inside the row
        // instead of painting back over the name.
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 18.0);
        set_list_entry_options(true, 1.0);
        let mut heights = (0.0, 0.0);
        let mut icon_rect = egui::Rect::NOTHING;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 500.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    heights.0 = selectable_row_sized(
                        ui,
                        false,
                        "Precursor Prison Aquarium Telepathic Contact",
                        "Precursor Prison Aquarium Telepathic Contact",
                        263.,
                        None,
                    )
                    .rect
                    .height();
                    heights.1 = selectable_row_sized(
                        ui,
                        false,
                        "Precursor Prison Aquarium Telepathic Contact",
                        "Precursor Prison Aquarium Telepathic Contact",
                        263.,
                        Some("Available"),
                    )
                    .rect
                    .height();
                    icon_rect = selectable_icon_row(
                        ui,
                        false,
                        RichText::new("Reefback"),
                        "Reefback",
                        160.,
                        &[None],
                        48.,
                        Some(("123456789 power per second", GOLD())),
                    )
                    .rect;
                });
            },
        );
        set_list_entry_options(DEFAULT_LIST_ENTRY_WRAP, 1.0);
        assert!(
            heights.1 > heights.0,
            "status beside a wrapping name adds height: {heights:?}"
        );
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape
                && text.galley.text().contains("power")
            {
                assert!(
                    text.pos.x >= icon_rect.left() - 1.0
                        && text.pos.x + text.galley.size().x <= icon_rect.right() + 1.0,
                    "status {:?} escapes its row {icon_rect:?}",
                    text.galley.text()
                );
            }
        }
    }

    #[test]
    fn rows_and_slider_fit_at_large_text() {
        // 26pt is the largest user text setting; fixed-height rows and
        // fixed-height rows and an unmeasured slider reserve clipped there (item 28).
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, 26.0);
        let mut depth = 0f32;
        let mut heights = (0f32, 0f32);
        // (measured, intrinsic) widths for the Save/Remove buttons.
        let mut button_widths = Vec::new();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320., 500.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::right("test-inspector")
                        .exact_width(300.)
                        .show(ctx, |ui| {
                            sidebar_scroll(ui, "test-large", |ui| {
                                // Measured widths must cover the real
                                // buttons' intrinsic widths, or the
                                // sized buttons below wrap their labels.
                                button_widths = vec![
                                    (
                                        small_button_width(ui, "Save"),
                                        ui.add(egui::Button::new("Save").small()).rect.width(),
                                    ),
                                    (
                                        small_button_width(ui, "Remove"),
                                        ui.add(danger_small_button("Remove")).rect.width(),
                                    ),
                                    (
                                        button_width(ui, "Replace…"),
                                        ui.add(egui::Button::new("Replace…")).rect.width(),
                                    ),
                                ];
                                heights.0 = row_height(ui);
                                heights.1 = scaled_height(ui, 34.);
                                slider(
                                    ui,
                                    egui::Slider::new(&mut depth, 0.0..=2000.0)
                                        .text("Base Depth")
                                        .suffix(" m"),
                                    "Base Depth",
                                    "2000 m",
                                );
                                // The Base Planning header-row shape:
                                // truncating name + measured Save and
                                // Remove, using the real buttons (a
                                // `.small()` button still renders its
                                // label at Button size; measuring the
                                // Small style wrapped "Sav / e").
                                ui.horizontal(|ui| {
                                    let save = small_button_width(ui, "Save");
                                    let remove = small_button_width(ui, "Remove");
                                    let name_width = (ui.available_width()
                                        - save
                                        - remove
                                        - ui.spacing().item_spacing.x * 2.0)
                                        .max(40.);
                                    ui.add_sized(
                                        [name_width, row_height(ui)],
                                        egui::Button::selectable(
                                            false,
                                            "Multipurpose room compartment",
                                        )
                                        .right_text("")
                                        .truncate(),
                                    );
                                    ui.add_sized(
                                        [save, row_height(ui)],
                                        egui::Button::new("Save")
                                            .small()
                                            .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                    ui.add_sized(
                                        [remove, row_height(ui)],
                                        danger_small_button("Remove")
                                            .wrap_mode(egui::TextWrapMode::Extend),
                                    );
                                });
                                selectable_row(
                                    ui,
                                    false,
                                    "A very long encyclopedia entry name that must not wrap",
                                    "A very long encyclopedia entry name that must not wrap",
                                );
                                stat(ui, "Total Integrity", "12.34", GREEN());
                            });
                        });
                },
            ));
        }
        for (measured, intrinsic) in &button_widths {
            assert!(
                measured >= intrinsic,
                "measured button width {measured} < intrinsic {intrinsic} at 26pt"
            );
        }
        assert!(heights.0 > 30., "row height at 26pt: {}", heights.0);
        assert!(heights.1 > 60., "scaled height at 26pt: {}", heights.1);
        let output = output.unwrap();
        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                let right = text.pos.x + text.galley.size().x;
                assert!(right <= 321., "{:?} extends to {right}", text.galley.text());
                // No wrapped fragments of the Save/Remove buttons,
                // and each label is a single line.
                assert_ne!(text.galley.text(), "Sav");
                assert_ne!(text.galley.text(), "Remo");
                assert_ne!(text.galley.text(), "ve");
                if matches!(text.galley.text(), "Save" | "Remove") {
                    assert_eq!(
                        text.galley.rows.len(),
                        1,
                        "{:?} wrapped onto {} rows",
                        text.galley.text(),
                        text.galley.rows.len()
                    );
                }
            }
        }
        for label in ["Save", "Remove"] {
            assert!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Text(text) if text.galley.text() == label
                )),
                "{label} not rendered on one line"
            );
        }
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.text().contains("Base Depth")
        )));
    }

    #[test]
    fn page_header_reading_column_and_empty_state_layout() {
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600., 800.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        reading_column(ui, |ui| {
                            page_header(ui, "Settings");
                            ui.label("form row");
                        });
                    });
                },
            ));
        }
        let output = output.unwrap();
        let heading = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Settings" => Some(text.pos),
                _ => None,
            })
            .unwrap();
        // Fixed top inset (panel margin + PAGE_TOP_INSET), not flush.
        assert!(heading.y >= PAGE_TOP_INSET, "heading at {}", heading.y);
        let row = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "form row" => Some(text.pos),
                _ => None,
            })
            .unwrap();
        assert!(row.x < READING_MAX_WIDTH, "row escaped reading cap");
    }

    #[test]
    fn confirm_window_cancel_left_destructive_right() {
        let ctx = egui::Context::default();
        let mut output = None;
        for _ in 0..3 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(600., 400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(
                        confirm_window(ctx, "Remove all?", "Body", "Remove All"),
                        None
                    );
                },
            ));
        }
        let output = output.unwrap();
        let x_of = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos.x),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{label} not rendered"))
        };
        assert!(x_of("Cancel") < x_of("Remove All"));
    }

    #[test]
    fn search_helpers_trim_clear_and_expand() {
        assert_eq!(normalised_query("  Titanium "), "titanium");
        let ctx = egui::Context::default();
        let mut search = "titanium".to_owned();
        let mut open = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(400., 200.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    // Not clicked: text stays.
                    assert!(!search_clear_button(ui, &mut search));
                    expand_collapse_all(ui, &mut open);
                });
            },
        );
        assert_eq!(search, "titanium");
        assert_eq!(open, None);
    }

    #[test]
    fn search_keyboard_focuses_on_command_f_and_escape_clears() {
        let ctx = egui::Context::default();
        let mut search = "titanium".to_owned();
        let key = |key, modifiers| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        let render = |events, search: &mut String| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400., 200.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response = ui.add(egui::TextEdit::singleline(search));
                        search_keyboard(ctx, search, &response);
                    });
                },
            )
        };
        render(vec![], &mut search);
        render(key(egui::Key::F, egui::Modifiers::COMMAND), &mut search);
        assert!(
            ctx.memory(|m| m.focused()).is_some(),
            "Ctrl/Cmd+F did not focus search"
        );
        render(key(egui::Key::Escape, egui::Modifiers::NONE), &mut search);
        assert_eq!(search, "");
    }

    #[test]
    fn targeted_text_size_narrow_panel_matrix() {
        // Highest-risk shared surfaces (map/base sidebars, crafting,
        // events, settings, first import) are built from these
        // components. At each text size and panel width, no painted
        // text may extend past the panel edge: rows wrap, buttons
        // stack whole, and scrolling is vertical only.
        for text_size in [14.0_f32, 18.0, 26.0] {
            for width in [240.0_f32, 320.0, 520.0] {
                let ctx = egui::Context::default();
                ctx.style_mut(|style| {
                    for (text_style, font) in style.text_styles.iter_mut() {
                        let size = if *text_style == egui::TextStyle::Heading {
                            text_size + 6.
                        } else if *text_style == egui::TextStyle::Small {
                            (text_size - 2.).max(10.)
                        } else {
                            text_size
                        };
                        *font = egui::FontId::proportional(size);
                    }
                });
                let mut search = "alien containment facility".to_owned();
                let mut checked = true;
                let mut output = None;
                for _ in 0..2 {
                    output = Some(ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 900.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::SidePanel::left("matrix-sidebar")
                                .exact_width(width)
                                .resizable(false)
                                .show(ctx, |ui| {
                                    sidebar_scroll_pill(ui, "matrix-scroll", false, |ui| {
                                        page_header(ui, "Base Planning");
                                        search_field(ui, &mut search, "Search base pieces…");
                                        ui.horizontal_wrapped(|ui| {
                                            for tab in [
                                                "Map",
                                                "Encyclopedia",
                                                "Base Planning",
                                                "Import Data",
                                                "Settings",
                                            ] {
                                                let _ = ui.selectable_label(tab == "Map", tab);
                                            }
                                        });
                                        collapsing_section_state(
                                            ui,
                                            "matrix-settings",
                                            "Appearance and Accessibility",
                                            true,
                                            None,
                                            |ui| {
                                                ui.checkbox(&mut checked, "Wrap List Entry Text");
                                                button_group(ui, |ui| {
                                                    let _ = ui.button("Expand All");
                                                    let _ = ui.button("Collapse All");
                                                });
                                            },
                                        );
                                        resizable_section(
                                            ui,
                                            "matrix-list",
                                            "Available Supplies and Storage Locations",
                                            SECTION_HEIGHT_MD,
                                            SECTION_MIN_HEIGHT,
                                            |ui| {
                                                selectable_row(
                                                    ui,
                                                    true,
                                                    "Alien Containment Facility",
                                                    "Alien Containment Facility",
                                                );
                                                metric_row(
                                                    ui,
                                                    &[
                                                        ("Placed", "128".into()),
                                                        ("Remaining", "4".into()),
                                                    ],
                                                );
                                                bar_row(
                                                    ui,
                                                    Some("Importing Encyclopedia Details"),
                                                    Some(0.5),
                                                    "50%",
                                                    BAR_HEIGHT,
                                                );
                                                resource_metric_row(
                                                    ui,
                                                    "Memory",
                                                    Some("1.5 GiB".into()),
                                                    Some(0.25),
                                                    "Unknown",
                                                );
                                            },
                                        );
                                    });
                                });
                        },
                    ));
                }
                let output = output.unwrap();
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        // Visible span: text inside a field or row
                        // may be laid out wider and clipped to it.
                        let left = text.pos.x.max(shape.clip_rect.left());
                        let right =
                            (text.pos.x + text.galley.size().x).min(shape.clip_rect.right());
                        assert!(
                            right <= width + 1. && left >= -1.,
                            "text {:?} visible {}..{} at {text_size}pt in {width}px panel",
                            text.galley.text(),
                            left,
                            right
                        );
                    }
                }
            }
        }
    }
}
