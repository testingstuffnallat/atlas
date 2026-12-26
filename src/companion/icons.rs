//! Inventory icons shared by food and renewal cards. Dataset revisions invalidate
//! the bounded texture cache so a replacement import retries missing files.
use super::*;
use crate::ui_polish::HoverTextOnce as _;
pub(super) fn path<'a>(data: &'a Knowledge, tech: &str) -> Option<&'a str> {
    let direct = |tech: &str| {
        data.icons
            .get(tech)
            .and_then(Value::as_str)
            .or_else(|| {
                data.icons
                    .get(tech.to_ascii_lowercase())
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                data.icons
                    .as_object()?
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(tech))
                    .and_then(|(_, v)| v.as_str())
            })
    };
    direct(tech).or_else(|| {
        // A world plant may only have an inventory sprite for its seed/cutting.
        // This is an authored relationship recovered from planting/harvest data.
        data.guide
            .foods
            .iter()
            .filter(|f| {
                f.map_tech.as_deref() == Some(tech) || f.plant_tech.as_deref() == Some(tech)
            })
            .find_map(|f| direct(&f.tech))
    })
}
impl Dashboard {
    /// Whether a real inventory icon texture loads for this tech,
    /// so rows can omit the placeholder symbol entirely and
    /// left-align their name instead.
    pub(super) fn has_item_icon(
        &mut self,
        ctx: &egui::Context,
        data: &Knowledge,
        root: &Path,
        tech: &str,
    ) -> bool {
        path(data, tech)
            .and_then(|name| self.icons.get(ctx, root, name, data.icons_revision))
            .is_some()
    }
    pub(super) fn item_icon(
        &mut self,
        ui: &mut egui::Ui,
        data: &Knowledge,
        root: &Path,
        tech: &str,
        category: &str,
    ) {
        let visible = ui.is_rect_visible(egui::Rect::from_min_size(
            ui.cursor().min,
            egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
        ));
        let texture = if visible {
            path(data, tech)
                .and_then(|name| self.icons.get(ui.ctx(), root, name, data.icons_revision))
        } else {
            None
        };
        if let Some(texture) = texture {
            // Same equal slot as every other list, texture fitted
            // inside it without stretching, so text starts at the
            // same x and the icon centres in the slot.
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
                egui::Sense::hover(),
            );
            if ui.is_rect_visible(rect) {
                crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
            }
            return;
        }
        // Many world-only prefabs have no inventory sprite. A static category
        // symbol keeps the list aligned without borrowing an unrelated game icon.
        let (r, response) = ui.allocate_exact_size(
            egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
            egui::Sense::hover(),
        );
        let c = r.center();
        let p = ui.painter();
        if matches!(category, "grow" | "regrow" | "food") {
            let color = GREEN();
            p.line_segment(
                [c + egui::vec2(0., 14.), c - egui::vec2(0., 11.)],
                Stroke::new(2_f32, color),
            );
            for sign in [-1., 1.] {
                p.add(egui::Shape::convex_polygon(
                    vec![
                        c + egui::vec2(0., 3.),
                        c + egui::vec2(sign * 13., -11.),
                        c + egui::vec2(sign * 13., 0.),
                    ],
                    color.gamma_multiply(0.5),
                    Stroke::new(1_f32, color),
                ));
            }
        } else if matches!(category, "breeding" | "creature-produced") {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c + egui::vec2(-14., 0.),
                    c + egui::vec2(-3., -9.),
                    c + egui::vec2(9., 0.),
                    c + egui::vec2(-3., 9.),
                ],
                ACCENT().gamma_multiply(0.4),
                Stroke::new(1_f32, ACCENT()),
            ));
            p.line_segment(
                [c + egui::vec2(9., 0.), c + egui::vec2(15., -8.)],
                Stroke::new(2_f32, ACCENT()),
            );
            p.line_segment(
                [c + egui::vec2(9., 0.), c + egui::vec2(15., 8.)],
                Stroke::new(2_f32, ACCENT()),
            );
        } else {
            p.add(egui::Shape::convex_polygon(
                vec![
                    c - egui::vec2(0., 14.),
                    c + egui::vec2(13., -3.),
                    c + egui::vec2(8., 12.),
                    c + egui::vec2(-9., 12.),
                    c + egui::vec2(-13., -4.),
                ],
                GOLD().gamma_multiply(0.3),
                Stroke::new(1.5_f32, GOLD()),
            ));
        }
        response.hover_text_once("Category symbol – no inventory icon in the imported data");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolves_item_casing_and_verified_plant_links() {
        let mut data = Knowledge {
            icons: serde_json::json!({"HaNgInGfRuIt":"crafting-icons/fruit.png","seed":"crafting-icons/seed.png"}),
            ..Default::default()
        };
        data.guide.foods.push(crate::companion_data::Food {
            tech: "Seed".into(),
            map_tech: Some("Plant".into()),
            ..Default::default()
        });
        assert_eq!(
            path(&data, "HangingFruit"),
            Some("crafting-icons/fruit.png")
        );
        assert_eq!(path(&data, "Plant"), Some("crafting-icons/seed.png"));
        assert_eq!(path(&data, "Unknown"), None);
    }
}
