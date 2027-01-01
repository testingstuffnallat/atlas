//! Inventory icons shared by food and renewal cards. Dataset revisions invalidate
//! the bounded texture cache so a replacement import retries missing files.
use super::*;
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
    /// so rows can omit the icon slot entirely and left-align
    /// their name instead.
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
    ) {
        // Always allocate the same equal slot as every other
        // list, so text starts at the same x whether or not a
        // real inventory icon loads. A missing icon leaves the
        // slot empty: no placeholder shape stands in for it.
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(crate::ui_polish::ICON_SLOT, crate::ui_polish::ICON_SLOT),
            egui::Sense::hover(),
        );
        if ui.is_rect_visible(rect)
            && let Some(texture) = path(data, tech)
                .and_then(|name| self.icons.get(ui.ctx(), root, name, data.icons_revision))
        {
            crate::ui_polish::paint_icon_aspect(ui, &texture, rect);
        }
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
