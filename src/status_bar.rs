//! Shared single-line job layout: left-hand progress and right-hand actions.
//! Width allocation shares `ui_polish` bar-row constants so this row
//! and `bar_row` cannot drift apart. The bar height is the pinned
//! import/job height (`BAR_HEIGHT`, 14), not the text-derived
//! standard height other bars use: this row must stay one compact
//! footer line.
use crate::ui_polish::HoverTextOnce as _;
use crate::ui_polish::{
    BAR_HEIGHT, STATUS_BAR_FRACTION, STATUS_BAR_MIN_WIDTH, STATUS_BAR_WIDTH, TEXT_PAD,
};
use eframe::egui;
pub fn row(
    ui: &mut egui::Ui,
    running: bool,
    status: &str,
    progress: f32,
    info: &str,
    remaining: &str,
    actions: impl FnOnce(&mut egui::Ui),
) {
    let height = crate::ui_polish::row_height(ui);
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            // Actions reserve their natural width before the information takes the remainder.
            actions(ui);
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width().max(0.), height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    // Reserved square: the spinner must never paint over text.
                    if running {
                        ui.add_sized([height, height], egui::Spinner::new());
                    } else {
                        // Painted, not an `add_sized` label: sized
                        // labels centre their text in the slot,
                        // which is what drifted group headers.
                        let (rect, _) = ui
                            .allocate_exact_size(egui::vec2(height, height), egui::Sense::hover());
                        ui.painter().text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "•",
                            egui::TextStyle::Body.resolve(ui.style()),
                            ui.visuals().text_color(),
                        );
                    }
                    // Status sized to its text and left-aligned. The
                    // percentage sits inside the bar at the left, so
                    // the floating game switcher over the bar's right
                    // end cannot cover it.
                    let status_width = (crate::ui_polish::text_width(ui, status) + TEXT_PAD)
                        .clamp(48., crate::ui_polish::scaled_height(ui, 150.));
                    ui.allocate_ui_with_layout(
                        egui::vec2(status_width, height),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(status)
                                    .truncate()
                                    .show_tooltip_when_elided(false)
                                    .halign(egui::Align::Min),
                            )
                            .hover_text_once(status);
                        },
                    );
                    let status_text = if progress.is_finite() {
                        format!("{}%", (progress.clamp(0., 1.) * 100.) as usize)
                    } else {
                        // Unknown work is active, not a stalled numeric estimate.
                        "Working…".to_owned()
                    };
                    let pct_width = crate::ui_polish::text_width(ui, &status_text) + TEXT_PAD;
                    let bar_width = STATUS_BAR_WIDTH.min(
                        (ui.available_width() * STATUS_BAR_FRACTION).max(STATUS_BAR_MIN_WIDTH),
                    ) + pct_width;
                    let (bar_rect, _) = ui.allocate_exact_size(
                        egui::vec2(bar_width, BAR_HEIGHT),
                        egui::Sense::hover(),
                    );
                    crate::ui_polish::paint_progress_bar_label(
                        ui,
                        bar_rect,
                        if progress.is_finite() {
                            progress.clamp(0., 1.)
                        } else {
                            0.
                        },
                        crate::ui_polish::ACCENT(),
                        Some(&status_text),
                    );
                    let eta_width = if remaining.is_empty() {
                        0.
                    } else {
                        180f32.min(ui.available_width() * 0.4)
                    };
                    let info_width = (ui.available_width() - eta_width).max(0.);
                    if info_width >= 60. {
                        crate::ui_polish::truncated_label(
                            ui,
                            info_width,
                            egui::RichText::new(info),
                            info,
                        );
                    } else if eta_width > 0. {
                        ui.add_space(info_width);
                    }
                    if !remaining.is_empty() {
                        crate::ui_polish::truncated_label(
                            ui,
                            ui.available_width().max(0.),
                            egui::RichText::new(remaining),
                            remaining,
                        );
                    }
                },
            );
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_status_and_actions_fit_one_line_in_order() {
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280., 120.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    row(
                        ui,
                        true,
                        "Exporting PNG",
                        0.5,
                        "Map detail information",
                        "~10s remaining",
                        |ui| {
                            ui.button("Cancel").clicked();
                            ui.button("View Queue").clicked();
                        },
                    );
                });
            },
        );
        let find = |name: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == name => Some(text.pos),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing status text {name}"))
        };
        let status = find("Exporting PNG");
        let progress = find("50%");
        let info = find("Map detail information");
        let eta = find("~10s remaining");
        let view = find("View Queue");
        let cancel = find("Cancel");
        assert!(
            status.x < progress.x
                && progress.x < info.x
                && info.x < eta.x
                && eta.x < view.x
                && view.x < cancel.x
        );
        assert!(cancel.x > 1150.);
        assert!((status.y - cancel.y).abs() < 5.);
        let track = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == crate::ui_polish::TEXT_EDIT_FILL() => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("status bar track");
        assert!(
            (progress.x - track.left() - TEXT_PAD).abs() < 0.5,
            "percentage must sit inside the bar at the left: text {progress:?}, track {track:?}"
        );
    }
}
