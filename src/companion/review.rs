//! Opt-in local visual review harness, excluded from normal/release builds.
//! File-driven navigation permits deterministic screenshots when native input
//! automation is unavailable. Only active with an explicit review file path.
use super::*;
impl Dashboard {
    pub fn review_state(
        &mut self,
        value: &Value,
        ctx: &egui::Context,
        atlas: Option<&crate::Atlas>,
        save: Option<&Value>,
    ) {
        self.view = match value["view"].as_str().unwrap_or("food") {
            "blueprints" => View::Blueprints,
            "fuel" => View::Fuel,
            "completion" => View::Completion,
            "sites" => View::Sites,
            "timeline" => View::Timeline,
            "resources" => View::Resources,
            "bases" => View::SaveBases,
            "share" => View::Sharing,
            "garden" => View::Garden,
            _ => View::Food,
        };
        if let Some(selected) = value["selected"].as_str() {
            self.selected = selected.into()
        }
        if let Some(farm) = value
            .get("farm")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.farm = farm;
        }
        // The review harness asked for Progression explicitly, so
        // it opens past the Unfinished gate for screenshots.
        if self.view == View::Timeline {
            self.progression_enabled = true;
        }
        if value["food_mode"] == 1 {
            self.view = View::Garden;
        }
        if let Some(sites) = value
            .get("sites")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.sites = sites;
        }
        if self.view == View::Sites && self.comparison.is_none() && self.site_receiver.is_none() {
            if let Some(atlas) = atlas {
                let data = self.cache.get(&crate::storage::data_dir(), ctx);
                let rules = crate::planning::load(&crate::storage::data_dir(), ctx);
                self.begin_compare(ctx, atlas, &rules, &data, save);
            }
        }
        if let Some(file) = value["share_file"].as_str() {
            if self.shared.is_none() {
                self.share_path = file.into();
                self.read_shared();
            }
        }
    }
}
