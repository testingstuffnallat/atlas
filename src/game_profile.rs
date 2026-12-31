//! Active game identity. Screens are replaced in the same viewport on a profile switch.
//!
//! The game type and its capability model live in `atlas_core` so
//! imported-data validation and the GUI read the same definitions;
//! this module only owns which game is active and the switcher UI.
use crate::ui_polish::HoverTextOnce as _;
use std::path::PathBuf;
use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU8, Ordering},
};

pub use atlas_core::{Capabilities, Game};

fn read(home: &std::path::Path) -> Game {
    // Corrupt selection is backed up and reported, not silently
    // reset to Subnautica and overwritten on the next switch.
    crate::persistence::load_state(&home.join("active-game.json"), Game::default())
}
fn selection() -> &'static AtomicU8 {
    static GAME: OnceLock<AtomicU8> = OnceLock::new();
    GAME.get_or_init(|| AtomicU8::new(read(&crate::setup::app_dir()).index() as u8))
}
pub fn active() -> Game {
    Game::ALL
        .into_iter()
        .find(|game| game.index() as u8 == selection().load(Ordering::Acquire))
        .unwrap_or_default()
}
pub fn capabilities() -> Capabilities {
    active().capabilities()
}
pub fn activate(game: Game) {
    selection().store(game.index() as u8, Ordering::Release);
    atlas_core::assets::select_profile(game);
}
pub fn state_dir() -> PathBuf {
    active().state_at(&crate::setup::app_dir())
}
pub fn select(game: Game) -> Result<(), String> {
    crate::persistence::write_json(&crate::setup::app_dir().join("active-game.json"), &game)
}
/// Floating game switcher geometry. The outer pill's corner radius minus
/// the padding equals each button's radius, so the nested corners stay
/// flush/concentric; the gap between buttons equals the padding.
pub(crate) mod switcher_geometry {
    use eframe::egui;
    pub const BUTTON: f32 = 44.0;
    pub const PADDING: f32 = 6.0;
    pub const GAP: f32 = PADDING;
    pub const OUTER_RADIUS: f32 = (BUTTON + PADDING * 2.0) / 2.0;
    pub const INNER_RADIUS: f32 = OUTER_RADIUS - PADDING;
    pub const MARGIN: f32 = 16.0;
    pub fn size() -> eframe::egui::Vec2 {
        eframe::egui::vec2(PADDING * 2.0 + BUTTON * 2.0 + GAP, PADDING * 2.0 + BUTTON)
    }
    /// Button rects inside an outer rect placed at `outer_min`.
    pub fn buttons(outer_min: eframe::egui::Pos2) -> [eframe::egui::Rect; 2] {
        let first = egui::Rect::from_min_size(
            outer_min + egui::vec2(PADDING, PADDING),
            egui::vec2(BUTTON, BUTTON),
        );
        let second = first.translate(egui::vec2(BUTTON + GAP, 0.0));
        [first, second]
    }
    /// Top-left of the pill anchored to the bottom-right of `available`,
    /// clamped so it never leaves the screen on small windows.
    pub fn anchor(available: eframe::egui::Rect) -> eframe::egui::Pos2 {
        let size = size();
        let pos = available.max - egui::vec2(MARGIN, MARGIN) - size;
        pos.max(available.min)
    }
}
static SWITCHER_HIDDEN: AtomicBool = AtomicBool::new(false);
/// Hide/show the floating switcher everywhere (Settings →
/// Appearance). Layout helpers below read the same flag, so hiding
/// it also reclaims every reserved clearance/width immediately.
pub fn set_switcher_hidden(hidden: bool) {
    SWITCHER_HIDDEN.store(hidden, Ordering::Release);
}
pub fn switcher_hidden() -> bool {
    SWITCHER_HIDDEN.load(Ordering::Acquire)
}
fn clearance_for(hidden: bool) -> f32 {
    if hidden {
        0.0
    } else {
        switcher_geometry::size().y + switcher_geometry::MARGIN
    }
}
fn width_for(hidden: bool) -> f32 {
    if hidden {
        0.0
    } else {
        switcher_geometry::size().x + switcher_geometry::MARGIN
    }
}
/// Vertical space the floating switcher occupies at the bottom-right
/// (pill height + margin); sidebars pad their scroll content by this so
/// nothing is permanently hidden underneath it.
pub fn switcher_clearance() -> f32 {
    clearance_for(switcher_hidden())
}

/// Horizontal space the floating switcher occupies at the
/// bottom-right (pill width + margin); sticky footers reserve it
/// so their controls are never covered.
pub fn switcher_width() -> f32 {
    width_for(switcher_hidden())
}

/// Floating bottom-right game switcher: a squircle pill holding two round
/// buttons showing each installed game's own icon (import placeholder when
/// a game has no import, monogram when its icon cannot be read). Returns widget
/// bounds too, so input tests exercise the actual control. Anchored to
/// `available_rect`, which already excludes the import footer panel shown
/// earlier in the frame, so the pill floats above it.
pub fn switch_ui(
    ctx: &eframe::egui::Context,
    current: Game,
    busy: bool,
    icons: &crate::game_icon::Icons,
) -> (Game, [eframe::egui::Rect; 2]) {
    use eframe::egui;
    use switcher_geometry as geo;
    if switcher_hidden() {
        return (current, [egui::Rect::NOTHING; 2]);
    }
    let mut selected_game = current;
    let outer_min = geo::anchor(ctx.available_rect());
    let rects = geo::buttons(outer_min);
    let outer = egui::Rect::from_min_size(outer_min, geo::size());
    egui::Area::new(egui::Id::new("game_switch"))
        .order(egui::Order::Foreground)
        .fixed_pos(outer_min)
        .default_size(geo::size())
        .fade_in(false)
        .interactable(true)
        .show(ctx, |ui| {
            let (allocated, _) = ui.allocate_exact_size(geo::size(), egui::Sense::hover());
            debug_assert_eq!(allocated.min, outer_min);
            let painter = ui.painter();
            // Soft shadow, then the semi-opaque pill.
            painter.rect_filled(
                outer.translate(egui::vec2(0.0, 3.0)),
                geo::OUTER_RADIUS,
                egui::Color32::from_black_alpha(90),
            );
            painter.rect_filled(
                outer,
                geo::OUTER_RADIUS,
                // Chrome follows the theme; the game discs below
                // keep their categorical SN/BZ colours.
                crate::ui_polish::WINDOW_FILL(),
            );
            painter.rect_stroke(
                outer,
                geo::OUTER_RADIUS,
                egui::Stroke::new(1.0_f32, crate::ui_polish::CARD_STROKE()),
                egui::StrokeKind::Inside,
            );
            for (index, game) in [Game::Subnautica, Game::BelowZero].into_iter().enumerate() {
                let rect = rects[index];
                let selected = game == current;
                let response = ui.interact(
                    rect,
                    egui::Id::new(("game_switch", game.id())),
                    egui::Sense::click(),
                );
                if response.clicked() && !busy {
                    selected_game = game;
                }
                let hovered = response.hovered() && !busy;
                if hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let face = icons.face(game);
                let not_imported = matches!(face, crate::game_icon::Face::NotImported);
                // SN in deep-sea teal, BZ in Sector Zero ice; the import
                // placeholder sits on a muted dark disc.
                let base = if not_imported {
                    crate::ui_polish::WIDGET_HOVER_FILL()
                } else {
                    match game {
                        Game::Subnautica => egui::Color32::from_rgb(10, 110, 130),
                        Game::BelowZero => egui::Color32::from_rgb(150, 205, 225),
                    }
                };
                let fill = if busy {
                    base.gamma_multiply(0.35)
                } else if selected || hovered {
                    base
                } else {
                    base.gamma_multiply(0.55)
                };
                painter.rect_filled(rect, geo::INNER_RADIUS, fill);
                match face {
                    crate::game_icon::Face::Imported(Some(texture)) => {
                        let tint = if busy {
                            egui::Color32::from_gray(90)
                        } else if selected || hovered {
                            egui::Color32::WHITE
                        } else {
                            egui::Color32::from_gray(150)
                        };
                        painter.add(
                            egui::epaint::RectShape::filled(rect, geo::INNER_RADIUS, tint)
                                .with_texture(
                                    texture.id(),
                                    egui::Rect::from_min_max(
                                        egui::Pos2::ZERO,
                                        egui::pos2(1.0, 1.0),
                                    ),
                                ),
                        );
                    }
                    crate::game_icon::Face::NotImported => {
                        draw_import_glyph(painter, rect, hovered && !busy);
                    }
                    crate::game_icon::Face::Pending | crate::game_icon::Face::Imported(None) => {
                        let text_color = match game {
                            Game::Subnautica => egui::Color32::WHITE,
                            Game::BelowZero => egui::Color32::from_rgb(6, 42, 58),
                        };
                        let text_color = if selected && !busy {
                            text_color
                        } else {
                            text_color.gamma_multiply(0.75)
                        };
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            game.short_label(),
                            egui::FontId::proportional(15.0),
                            text_color,
                        );
                    }
                }
                if selected {
                    // Thin accent ring just outside the button, inside the
                    // pill padding so it never touches the outer edge.
                    painter.rect_stroke(
                        rect.expand(2.0),
                        geo::INNER_RADIUS + 2.0,
                        egui::Stroke::new(
                            1.5_f32,
                            if busy {
                                crate::ui_polish::ACCENT().gamma_multiply(0.4)
                            } else {
                                crate::ui_polish::ACCENT()
                            },
                        ),
                        egui::StrokeKind::Middle,
                    );
                }
                response.hover_text_once(if busy {
                    "Wait for exports, map loads or data deletions to finish before switching games. Imports keep running in the background.".to_owned()
                } else if not_imported && !selected {
                    format!("{} – not imported, click to import", game.label())
                } else if not_imported {
                    format!("{} – not imported", game.label())
                } else if selected {
                    game.label().to_owned()
                } else {
                    format!("Switch to {}", game.label())
                });
            }
        });
    (selected_game, rects)
}

/// Down-arrow into a tray, drawn as strokes so no asset is needed.
fn draw_import_glyph(painter: &eframe::egui::Painter, rect: eframe::egui::Rect, highlighted: bool) {
    use eframe::egui;
    let color = if highlighted {
        crate::ui_polish::ACCENT()
    } else {
        crate::ui_polish::MUTED()
    };
    let stroke = egui::Stroke::new(2.0_f32, color);
    let centre = rect.center();
    // Arrow shaft and head.
    painter.line_segment(
        [
            centre + egui::vec2(0.0, -11.0),
            centre + egui::vec2(0.0, 3.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            centre + egui::vec2(-6.0, -3.0),
            centre + egui::vec2(0.0, 3.0),
        ],
        stroke,
    );
    painter.line_segment(
        [
            centre + egui::vec2(6.0, -3.0),
            centre + egui::vec2(0.0, 3.0),
        ],
        stroke,
    );
    // Tray: open-top box under the arrow.
    let tray = egui::Rect::from_center_size(centre + egui::vec2(0.0, 8.0), egui::vec2(22.0, 9.0));
    painter.line_segment([tray.left_top(), tray.left_bottom()], stroke);
    painter.line_segment([tray.left_bottom(), tray.right_bottom()], stroke);
    painter.line_segment([tray.right_bottom(), tray.right_top()], stroke);
}
/// Only a v2 manifest for this game is ready; legacy or future
/// formats are gated by dataset readiness, never opened.
pub fn validate_manifest(value: &serde_json::Value, game: Game) -> Result<(), String> {
    if value["format_version"].as_u64() != Some(2) {
        return Err("This imported data uses an older format. Reimport in Basic Setup.".into());
    }
    validate_game_id(value, game)
}

/// Saved plans and icons carry a game id without a dataset
/// format version.
pub fn validate_game_id(value: &serde_json::Value, game: Game) -> Result<(), String> {
    let owner = Game::from_legacy_id(value["game_id"].as_str())?;
    if owner == game {
        Ok(())
    } else {
        Err(format!(
            "This data belongs to {}. Choose the matching game with the switcher at the bottom-right of Atlas.",
            owner.label()
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn floating_switch_is_bottom_right_and_accepts_input_only_when_idle() {
        use eframe::egui;
        let ctx = egui::Context::default();
        fn frame(
            ctx: &egui::Context,
            current: Game,
            busy: bool,
            width: f32,
            events: Vec<egui::Event>,
        ) -> (Game, [egui::Rect; 2]) {
            let mut result = (current, [egui::Rect::NOTHING; 2]);
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 900.0),
                    )),
                    events,
                    time: Some(ctx.input(|i| i.time) + 1.0 / 60.0),
                    ..Default::default()
                },
                |ctx| {
                    result = switch_ui(ctx, current, busy, &crate::game_icon::Icons::default());
                },
            );
            result
        }
        for size in [14.0, 18.0, 26.0] {
            crate::app::apply_atlas_theme(&ctx, size);
            for width in [500.0, 1450.0] {
                let (_, rects) = frame(&ctx, Game::Subnautica, false, width, vec![]);
                // Pill hugs the bottom-right corner with the design margin,
                // whatever the reading-text size or window width.
                let outer = rects[0].union(rects[1]).expand(switcher_geometry::PADDING);
                assert!(
                    (outer.max.x - (width - switcher_geometry::MARGIN)).abs() < 0.5,
                    "{outer:?} at {width}"
                );
                assert!(
                    (outer.max.y - (900.0 - switcher_geometry::MARGIN)).abs() < 0.5,
                    "{outer:?} at {width}"
                );
                assert_eq!(outer.size(), switcher_geometry::size());
                for busy in [true, false] {
                    // egui registers interaction rectangles for the next input pass.
                    let (_, rects) = frame(&ctx, Game::Subnautica, busy, width, vec![]);
                    let point = rects[1].center();
                    frame(
                        &ctx,
                        Game::Subnautica,
                        busy,
                        width,
                        vec![
                            egui::Event::PointerMoved(point),
                            egui::Event::PointerButton {
                                pos: point,
                                button: egui::PointerButton::Primary,
                                pressed: true,
                                modifiers: Default::default(),
                            },
                        ],
                    );
                    let (selected, _) = frame(
                        &ctx,
                        Game::Subnautica,
                        busy,
                        width,
                        vec![egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        }],
                    );
                    assert_eq!(
                        selected,
                        if busy {
                            Game::Subnautica
                        } else {
                            Game::BelowZero
                        }
                    );
                }
            }
        }
    }
    #[test]
    fn hidden_switcher_reclaims_reserved_space() {
        assert_eq!(clearance_for(true), 0.0);
        assert_eq!(width_for(true), 0.0);
        assert!(clearance_for(false) > 0.0);
        assert!(width_for(false) > clearance_for(false));
    }
    #[test]
    fn switcher_corners_are_nested_flush() {
        use eframe::egui;
        use switcher_geometry as geo;
        // Inner radius is outer minus padding: concentric corners.
        assert_eq!(geo::INNER_RADIUS, geo::OUTER_RADIUS - geo::PADDING);
        assert_eq!(geo::INNER_RADIUS, geo::BUTTON / 2.0);
        assert_eq!(geo::GAP, geo::PADDING);
        let rects = geo::buttons(egui::pos2(100.0, 200.0));
        // Equal padding on every side, gap equal to padding.
        assert_eq!(
            rects[0].min,
            egui::pos2(100.0 + geo::PADDING, 200.0 + geo::PADDING)
        );
        assert_eq!(rects[1].min.x - rects[0].max.x, geo::GAP);
        assert_eq!(rects[1].max.x, 100.0 + geo::size().x - geo::PADDING);
        assert_eq!(rects[0].max.y, 200.0 + geo::size().y - geo::PADDING);
        // Anchor clamps into tiny windows instead of leaving the screen.
        let tiny = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(80.0, 60.0));
        assert_eq!(geo::anchor(tiny), egui::Pos2::ZERO);
    }
    #[test]
    fn profiles_preserve_legacy_paths_and_isolate_new_state() {
        let home = std::path::Path::new("/example/Atlas");
        assert_eq!(Game::Subnautica.state_at(home), home);
        assert_eq!(
            Game::BelowZero.state_at(home),
            home.join("games/below-zero")
        );
        assert_ne!(
            Game::Subnautica.storage_file(),
            Game::BelowZero.storage_file()
        );
        assert_eq!(read(&home.join("absent")), Game::Subnautica);
    }
    #[test]
    fn cache_identity_rejects_other_game_and_legacy_format() {
        let old = serde_json::json!({});
        assert!(validate_manifest(&old, Game::Subnautica).is_err());
        let bz = serde_json::json!({"format_version":2,"game_id":"below-zero"});
        assert!(validate_manifest(&bz, Game::BelowZero).is_ok());
        assert!(validate_manifest(&bz, Game::Subnautica).is_err());
        let unknown = serde_json::json!({"format_version":2,"game_id":"subnautica-2"});
        assert!(validate_manifest(&unknown, Game::Subnautica).is_err());
        assert!(validate_manifest(&unknown, Game::BelowZero).is_err());
    }
}
