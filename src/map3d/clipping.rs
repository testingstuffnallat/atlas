//! Clip custom framebuffer presentation to the visible egui viewport.
use super::*;

pub(super) fn visible_viewport(ui: &egui::Ui) -> egui::Rect {
    let clip = ui.clip_rect();
    let available = ui.available_rect_before_wrap();
    let min = available.min.clamp(clip.min, clip.max);
    let max = available.max.clamp(min, clip.max);
    egui::Rect::from_min_max(min, max)
}

/// Offscreen drawing disables scissoring. Restore it BEFORE the final blit:
/// glBlitFramebuffer ignores the viewport but does honor the scissor rectangle.
pub(super) fn presentation_scissor(gl: &glow::Context, info: &egui::PaintCallbackInfo) {
    let clip = info.clip_rect_in_pixels();
    let viewport = info.viewport_in_pixels();
    let left = clip.left_px.max(viewport.left_px);
    let bottom = clip.from_bottom_px.max(viewport.from_bottom_px);
    let right = (clip.left_px + clip.width_px).min(viewport.left_px + viewport.width_px);
    let top =
        (clip.from_bottom_px + clip.height_px).min(viewport.from_bottom_px + viewport.height_px);
    // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
    unsafe {
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(left, bottom, (right - left).max(0), (top - bottom).max(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn planner_canvas_stays_inside_sidebars_after_controls_expand_layout() {
        for (width, text_size) in [(1200., 18.), (900., 26.), (760., 26.)] {
            let ctx = egui::Context::default();
            crate::apply_atlas_theme(&ctx, text_size);
            let mut view = planner::View::new(PathBuf::new());
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 700.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("left")
                        .exact_width(300.)
                        .show(ctx, |ui| {
                            ui.label("Left Sidebar");
                        });
                    egui::SidePanel::right("right")
                        .exact_width(300.)
                        .show(ctx, |ui| {
                            ui.label("Right Sidebar");
                        });
                    egui::CentralPanel::default().show(ctx, |ui| {
                        view.controls(ui);
                        // Reproduce a control whose minimum width exceeds the central panel.
                        ui.set_min_width(ui.available_width() + 150.);
                        let clip = ui.clip_rect();
                        let input = view.interact_excluding(ui, &[], 0., None);
                        assert!(
                            clip.contains_rect(input.rect),
                            "canvas {:?} escaped {:?}",
                            input.rect,
                            clip
                        );
                    });
                },
            );
        }
    }
}
