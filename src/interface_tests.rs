use super::*;
#[test]
fn biome_mesh_controls_are_gated_by_enable_biome_mesh() {
    // Settings carries the Unfinished gate and desktop Map Options
    // shows the Biome Mesh toggle only inside the enabled branch.
    // Biome Mesh is desktop surface only for now, so the web map
    // has no row or payload handling for it.
    let app = include_str!("app.rs");
    assert!(app.contains("\"Enable Biome Mesh\""));
    let interaction = include_str!("map_screen/interaction.rs");
    let gate = interaction.find("if self.biome_mesh_enabled {").unwrap();
    let toggle = interaction[gate..].find("\"Biome Mesh\"").unwrap() + gate;
    assert!(gate < toggle, "Biome Mesh toggle must sit inside the gate");
    let web = include_str!("../web-map/index.html");
    assert!(!web.contains("Biome Mesh"));
    let script = include_str!("../web-map/app.js");
    assert!(!script.contains("biomeMesh"));
    assert!(!script.contains("biome_mesh"));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn authored_sites_follow_objects_selection() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    for (needle, expected) in [
        ("/Environment/Geyser.prefab", Kind::Geyser),
        (
            "/Environment/ThermalVent_Dark_Huge.prefab",
            Kind::ThermalVent,
        ),
    ] {
        let index = atlas
            .meta
            .types
            .iter()
            .position(|entity| entity.prefab.ends_with(needle))
            .unwrap();
        assert_eq!(kind(&atlas.meta.types[index]), expected);
        atlas.selected.insert(index);
    }
    atlas.refresh();
    assert!(!atlas.overlays.none_selected());
    atlas.selected.clear();
    atlas.refresh();
    assert!(atlas.overlays.none_selected());
}
#[test]
fn saved_slot_locations_checkbox_sits_above_loaded_slots_in_save_data() {
    // Placement guard: the checkbox sits in Save Data, immediately
    // above Loaded Slots, and the old Unfilled Possible Slots
    // category is gone. The rendered order is exercised by the
    // game-data interface tests; this keeps the single control in
    // the right section without needing imported data.
    let source = include_str!("map_screen/interaction.rs");
    assert_eq!(source.matches("Show Saved Slot Locations").count(), 1);
    assert!(!source.contains("Unfilled Possible Slots"));
    let matching = source.find("matching object types").unwrap();
    let save_data = source.find("\"Save Data\"").unwrap();
    let checkbox = source.find("Show Saved Slot Locations").unwrap();
    let loaded = source.find("\"Loaded Slots\"").unwrap();
    assert!(matching < save_data, "Save Data follows Objects");
    assert!(save_data < checkbox, "checkbox is inside Save Data");
    assert!(checkbox < loaded, "checkbox is above Loaded Slots");
    // Nothing but the checkbox row sits between it and Loaded Slots.
    let between = &source[checkbox..loaded];
    assert!(
        !between.contains("ui.checkbox"),
        "another checkbox sits between saved slots and Loaded Slots: {between}"
    );
}
#[test]
fn map_toolbar_and_footer_layout_match_on_desktop_and_web() {
    // Display/Information Panel toggles sit at the right of the
    // desktop second toolbar and the web toolbar; Fit Map is in
    // the one-row bottom bar on desktop 2D, desktop 3D and web,
    // with the counter centred. Export stays desktop-only.
    let app = include_str!("app.rs");
    assert!(app.contains("\"Display Panel\""));
    assert!(app.contains("\"Information Panel\""));
    assert!(!app.contains("Explore panel"));
    let toolbar = app.split("pub(crate) fn map_toolbar").nth(1).unwrap();
    let toolbar = toolbar
        .split("pub(crate) fn switching_busy")
        .next()
        .unwrap();
    assert!(
        !toolbar.contains("button(\"Fit Map\")"),
        "Fit Map left the toolbar"
    );
    let footer = include_str!("ui_polish.rs");
    assert!(footer.contains("pub fn map_bottom_bar"));
    assert!(footer.contains("\"Fit Map\""));
    assert!(footer.contains("\"Export Map PNG\""));
    let web = include_str!("../web-map/index.html");
    assert!(web.contains(">Display Panel</button>"));
    assert!(web.contains(">Information Panel</button>"));
    assert!(web.contains("id=\"fit-map\""));
    assert!(web.contains("id=\"counts\""));
    assert!(!web.contains("Export Map PNG"));
    let css = include_str!("../web-map/style.css");
    assert!(css.contains("grid-template-columns: 1fr auto 1fr"));
    assert!(css.contains("#panel-toggles"));
}
#[test]
fn grid_availability_notes_match_on_desktop_and_web() {
    // A grid the import cannot draw is disabled upfront with the
    // same note on both maps, not left tickable on desktop while
    // the web map disables it (or the reverse for empty data).
    let desktop = include_str!("map_screen/interaction.rs");
    let web = include_str!("../web-map/index.html");
    for note in [
        "No imported detail tiles in this import.",
        "No cave-classified batches in this import.",
        "No usable surface heights in this import.",
        "No eligible spawn slots in this import.",
        "No void or world-edge cells in this import.",
    ] {
        assert!(desktop.contains(note), "desktop grid note: {note}");
        assert!(web.contains(note), "web grid note: {note}");
    }
    // There is no LOD Grid option on either map. Terrain LOD is a
    // separate rendering option and is unaffected.
    assert!(!desktop.contains("LOD Grid"));
    assert!(!web.contains("LOD Grid"));
    assert!(!web.contains("opt-grid-lod"));
    let script = include_str!("../web-map/app.js");
    assert!(!script.contains("opt-grid-lod"));
    for id in [
        "cave-batch-unavailable",
        "spawn-density-unavailable",
        "import-tile-unavailable",
        "height-slice-unavailable",
        "world-edge-unavailable",
    ] {
        assert!(script.contains(id), "web grid availability: {id}");
        assert!(web.contains(id), "web grid note element: {id}");
    }
}
#[test]
fn button_only_rows_use_button_group() {
    // Button-only rows stack whole buttons in a narrow panel via
    // button_group; a plain horizontal row squeezes the last
    // button until its label wraps letter by letter.
    for (source, row) in [
        (
            include_str!("encyclopedia.rs"),
            "button_group(ui, |ui| {\n                            if ui.small_button(\"Expand All\")",
        ),
        (
            include_str!("events.rs"),
            "button_group(ui, |ui| {\n                    if ui.small_button(\"Expand All\")",
        ),
        (
            include_str!("map_screen.rs"),
            "button_group(ui, |ui| {\n                if ui.button(\"Copy Coordinates\")",
        ),
        (
            include_str!("data_manager.rs"),
            "button_group(ui, |ui| {\n                        if ui.button(\"Cancel\")",
        ),
    ] {
        assert!(source.contains(row), "button_group row missing: {row}");
    }
}
#[test]
fn settings_appearance_and_theme_come_first() {
    let source = include_str!("app.rs");
    let appearance = source.find("\"settings-appearance\"").unwrap();
    for later in ["\"settings-mcp\"", "\"settings-storage\""] {
        assert!(
            appearance < source.find(later).unwrap(),
            "Appearance precedes {later}"
        );
    }
    // Theme is the first control inside Appearance, before its
    // checkboxes and sliders.
    let theme = source[appearance..].find("theme_picker(").unwrap();
    let checkbox = source[appearance..]
        .find("\"Wrap List Entry Text\"")
        .unwrap();
    assert!(theme < checkbox, "Theme precedes Appearance checkboxes");
}
#[test]
fn goto_second_coordinate_is_z_on_desktop_and_web() {
    // Map centre is X/Z; Y is elevation. Both Goto rows must label
    // the second field Z, matching the values they assign.
    let desktop = include_str!("map_screen/interaction.rs");
    assert!(desktop.contains("[\"X\", \"Z\"]"), "desktop Goto hints");
    assert!(desktop.contains("let [Ok(x), Ok(z)] = parsed"));
    assert!(desktop.contains("self.goto = [x, z];"));
    let web = include_str!("../web-map/index.html");
    assert!(
        web.contains(
            "id=\"goto-z\" inputmode=\"decimal\" placeholder=\"Z\" aria-label=\"Go To Z\""
        ),
        "web Go To Z field"
    );
    assert!(!web.contains("Go To Y"));
    let script = include_str!("../web-map/app.js");
    assert!(script.contains("state.center = [x, z];"));
    assert!(script.contains("state.gotoMarker = [x, z];"));
}
#[test]
fn object_data_sits_above_biome_on_desktop_and_web() {
    let desktop = include_str!("map_screen/interaction.rs");
    let object_data = desktop.find("\"map-object-data\"").unwrap();
    let biome = desktop.find("\"map-biome\"").unwrap();
    assert!(object_data < biome, "desktop Object Data above Biome");

    let web = include_str!("../web-map/index.html");
    let object_data = web.find("<summary>Object Data</summary>").unwrap();
    let biome = web.find("<summary>Biome</summary>").unwrap();
    assert!(object_data < biome, "web Object Data above Biome");
}
#[test]
fn loaded_search_matches_names_categories_and_identifiers() {
    assert!(loaded_matches("peeper", "Fauna", "Peeper:uuid", "Peeper"));
    assert!(loaded_matches("fauna", "Fauna", "Peeper:uuid", "Peeper"));
    assert!(loaded_matches("uuid", "Fauna", "Peeper:uuid", "Peeper"));
    assert!(loaded_matches("", "Fauna", "Peeper:uuid", "Peeper"));
    assert!(!loaded_matches(
        "limestone",
        "Fauna",
        "Peeper:uuid",
        "Peeper"
    ));
}
#[test]
fn settings_debug_shows_depth_map_settings_button() {
    let ctx = egui::Context::default();
    ctx.style_mut(|style| style.animation_time = 0.0);
    apply_atlas_theme(&ctx, 18.0);
    crate::ui_polish::set_list_entry_options(true, 1.0);
    let mut app = DistributionApp {
        ai_control: Default::default(),
        ai_control_status: String::new(),
        atlas: None,
        map3d: map3d::Viewer::new(std::env::temp_dir().join("atlas-no-3d")),
        encyclopedia: encyclopedia::Encyclopedia::new(
            std::env::temp_dir().join("atlas-no-encyclopedia"),
        ),
        planning_tools: Default::default(),
        companion: Default::default(),
        crafting: crafting::Crafting::new(
            std::env::temp_dir().join("atlas-no-crafting"),
            std::env::temp_dir().join("atlas-crafting-test-state"),
        ),
        base_planner: base_planner::Planner::new(
            std::env::temp_dir().join("atlas-no-planner"),
            std::env::temp_dir().join("atlas-planner-test-state"),
        ),
        events: events::Events::new(std::env::temp_dir().join("atlas-no-events")),
        text_size: 18.0,
        theme_name: crate::ui_polish::ThemeName::Atlas,
        theme_dark: true,
        marker_scale: 1.0,
        wrap_list_entries: true,
        list_entry_scale: 1.0,
        show_temperature: false,
        preferences: Default::default(),
        display: Default::default(),
        unfinished: Default::default(),
        debug: Default::default(),
        debug_status: String::new(),
        web_map: None,
        depth_window_open: false,
        depth_pending: None,
        resource_monitor: debug_resources::ResourceMonitor::new(std::env::temp_dir()),
        screen: AppScreen::Settings,
        setup_screen: setup::Setup::first_import(None),
        show_setup_screen: false,
        background_imports: Vec::new(),
        changed_games: Default::default(),
        data_manager: Default::default(),
        map_restart: false,
        selected_map_profile: "legacy".into(),
        map_choices: None,
        map_error: None,
        profile_error: None,
        saves: Default::default(),
        storage: Default::default(),
        game_icons: Default::default(),
        map_load_job: None,
        pending_map_profile: None,
        map_load_generation: 0,
    };
    let mut render = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 1000.0))),
                events,
                ..Default::default()
            },
            |ctx| app.settings(ctx),
        )
    };
    let output = render(vec![]);
    let expand = text_position(&output, "Debug");
    render(vec![
        egui::Event::PointerMoved(expand),
        egui::Event::PointerButton {
            pos: expand,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    render(vec![egui::Event::PointerButton {
        pos: expand,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    let mut output = render(vec![]);
    for _ in 0..3 {
        output = render(vec![]);
    }
    let depth = text_position(&output, "Depth Map Settings");
    let export = text_position(&output, "Export Progress View");
    let copy = text_position(&output, "Copy Debug Summary");
    assert!(
        depth.y < export.y && export.y < copy.y,
        "Depth Map Settings row overlapped its neighbours: depth={depth:?} export={export:?} copy={copy:?}"
    );
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn saved_object_inspector_keeps_inventories_with_their_owner_and_uses_category_colors() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    let prefab = atlas.meta.types[0].id.clone();
    let expected_color = kind_color(kind(&atlas.meta.types[0]));
    atlas.set_save(Some(std::sync::Arc::new(serde_json::json!({
            "map_objects":[
                {"category":"Loaded Slots","class_id":prefab,"name":"Saved fauna","position":[0,0,0],"inventory":[]},
                {"category":"Player","name":"Player","position":[0,0,0],"inventory":[]},
                {"category":"Storage","name":"Locker","position":[0,0,0],"inventory":["Locker quartz","Locker quartz"]}
            ],"inventories":{"Player":["Player titanium"],"Equipment":[]}
        }))));
    assert_eq!(kind_color(atlas.save_marker_kinds[0]), expected_color);
    let mut render = |index| {
        atlas.pick = Some(Pick::SaveObject(index));
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| atlas.details(ui));
        });
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    render(0);
    let fauna = render(0);
    assert!(!fauna.contains("Player inventory"));
    assert!(!fauna.contains("Player titanium"));
    assert!(!fauna.contains("Inventory"));
    let player = render(1);
    assert!(player.contains("Player titanium"));
    let locker = render(2);
    assert!(locker.contains("Locker quartz ×2"));
    assert!(!locker.contains("Player titanium"));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn loaded_category_expansion_preserves_visible_independent_checkboxes() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let peeper = atlas
        .meta
        .types
        .iter()
        .find(|e| e.tech == "Peeper")
        .unwrap();
    let row = format!("{} (2)", atlas.names.label(peeper));
    let object =
        serde_json::json!({"class_id":peeper.id,"category":"Loaded Slots","position":[0,-1,0]});
    atlas.set_save(Some(std::sync::Arc::new(
        serde_json::json!({"map_objects":[object.clone(),object]}),
    )));
    for label in ["Save Data", "Loaded Slots", "Fauna"] {
        let output = frame(&mut atlas, &ctx, vec![]);
        let pos = text_position(&output, label);
        click(&mut atlas, &ctx, pos);
    }
    assert!(atlas.selected_loaded_types.is_empty());
    let output = frame(&mut atlas, &ctx, vec![]);
    let pos = text_position(&output, &row);
    click(&mut atlas, &ctx, pos);
    assert_eq!(atlas.selected_loaded_types.len(), 1);
    let output = frame(&mut atlas, &ctx, vec![]);
    let pos = text_position(&output, "Fauna");
    click(&mut atlas, &ctx, pos);
    assert_eq!(atlas.selected_loaded_types.len(), 1);
    let output = frame(&mut atlas, &ctx, vec![]);
    let pos = text_position(&output, "Fauna");
    click(&mut atlas, &ctx, pos);
    let output = frame(&mut atlas, &ctx, vec![]);
    text_position(&output, &row);
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn saved_markers_follow_depth_controls_and_refresh_names_without_a_new_save() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    atlas.layer = MapLayer::DeepCaves;
    atlas.min_y = -100.0;
    atlas.max_y = 0.0;
    assert!(!atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::Surface, "Loaded Slots"));
    assert!(!atlas.saved_position_visible([0.0, -200.0, 0.0], MapLayer::DeepCaves, "Loaded Slots"));
    assert!(atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::DeepCaves, "Loaded Slots"));
    atlas.locators_across_layers = true;
    assert!(atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::Surface, "Player"));
    atlas.locators_across_layers = false;
    assert!(!atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::Surface, "Player"));
    atlas.save_storage = false;
    assert!(!atlas.saved_kind_enabled("Storage"));
    let entity = &atlas.meta.types[0];
    let snapshot = std::sync::Arc::new(
        serde_json::json!({"map_objects":[{"category":"Loaded Slots","class_id":entity.id,"position":[0,-20,0]}]}),
    );
    atlas.set_save(Some(snapshot.clone()));
    atlas.names.show_techtype = true;
    atlas.set_save(Some(snapshot));
    let label = &atlas
        .loaded_groups
        .values()
        .next()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .0;
    assert_eq!(label, &atlas.names.label(&atlas.meta.types[0]));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn save_overlay_indexes_are_cached_and_default_to_no_loaded_markers() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    let id = atlas.meta.types[0].id.clone();
    let object = serde_json::json!({"class_id":id,"category":"Loaded Slots","name":"Synthetic","position":[0.0,0.0,0.0]});
    let snapshot = std::sync::Arc::new(serde_json::json!({"map_objects":vec![object;20000]}));
    atlas.set_save(Some(snapshot.clone()));
    assert!(atlas.selected_loaded_types.is_empty());
    assert!(atlas.save_regular_indices.is_empty());
    assert_eq!(atlas.loaded_indices.len(), 1);
    assert_eq!(atlas.loaded_indices.values().next().unwrap().len(), 20000);
    let before = atlas.loaded_indices.values().next().unwrap().as_ptr();
    let start = std::time::Instant::now();
    for _ in 0..1000 {
        atlas.set_save(Some(snapshot.clone()));
    }
    eprintln!("1000 unchanged save updates: {:?}", start.elapsed());
    assert_eq!(
        before,
        atlas.loaded_indices.values().next().unwrap().as_ptr()
    );
    let start = std::time::Instant::now();
    for _ in 0..5 {
        frame(&mut atlas, &ctx, vec![]);
    }
    eprintln!(
        "5 map frames with 20000 unchecked saved objects: {:?}",
        start.elapsed()
    );
    atlas.set_save(None);
    assert!(atlas.loaded_indices.is_empty());
}

fn frame(atlas: &mut Atlas, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1450.0, 930.0))),
            events,
            ..Default::default()
        },
        |ctx| atlas.interface(ctx),
    )
}
fn text_position(output: &egui::FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.job.text == label => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing UI label {label}"))
}
fn click(atlas: &mut Atlas, ctx: &egui::Context, pos: Pos2) {
    frame(
        atlas,
        ctx,
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    frame(
        atlas,
        ctx,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
}
#[test]
fn unfinished_features_default_off_and_preferences_roundtrip() {
    let flags: Unfinished = serde_json::from_str("{}").unwrap();
    assert!(!flags.map_3d);
    assert!(
        !flags.object_renders
            && !flags.alien_arches
            && !flags.blueprint_fragments
            && !flags.mesh_depth
            && !flags.biome_mesh
            && !flags.mcp
    );
    // Preferences saved before Enable Mesh Depth existed leave it off.
    let legacy: Unfinished = serde_json::from_str(r#"{"map_3d":true}"#).unwrap();
    assert!(legacy.map_3d && !legacy.mesh_depth && !legacy.biome_mesh);
    let flags = Unfinished {
        map_3d: true,
        object_renders: true,
        alien_arches: true,
        blueprint_fragments: true,
        mesh_depth: true,
        biome_mesh: true,
        mcp: true,
    };
    let saved = serde_json::to_vec(&flags).unwrap();
    let loaded: Unfinished = serde_json::from_slice(&saved).unwrap();
    assert!(loaded.map_3d);
    assert!(
        loaded.object_renders
            && loaded.alien_arches
            && loaded.blueprint_fragments
            && loaded.mesh_depth
            && loaded.biome_mesh
            && loaded.mcp
    );
}

#[test]
fn mesh_depth_controls_are_gated_by_enable_mesh_depth() {
    // Settings carries the Unfinished gate and desktop Map Options
    // shows the Mesh Depth toggle only inside the enabled branch.
    // Mesh Depth is desktop-only for now, so the web map has no row,
    // payload handling or write route for it.
    let app = include_str!("app.rs");
    assert!(app.contains("\"Enable Mesh Depth\""));
    let interaction = include_str!("map_screen/interaction.rs");
    let gate = interaction.find("if self.mesh_depth_enabled {").unwrap();
    let toggle = interaction.find("\"Mesh Depth\"").unwrap();
    assert!(gate < toggle, "Mesh Depth toggle must sit inside the gate");
    let setup = include_str!("setup.rs");
    assert!(setup.contains("\"Mesh Depth Map\""));
    assert!(setup.contains("if !self.mesh_depth_feature || !self.mesh_depth_applies()"));
    let web = include_str!("../web-map/index.html");
    assert!(!web.contains("mesh-depth"));
    assert!(!web.contains("Mesh Depth"));
    let script = include_str!("../web-map/app.js");
    assert!(!script.contains("meshDepth"));
    assert!(!script.contains("mesh_depth"));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn top_tabs_switch_screens_and_preserve_map_state() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    atlas.center = [123.0, -456.0];
    let mut app = DistributionApp {
        ai_control: Default::default(),
        ai_control_status: String::new(),
        atlas: Some(atlas),
        map3d: map3d::Viewer::new(std::env::temp_dir().join("atlas-no-3d")),
        encyclopedia: encyclopedia::Encyclopedia::new(
            std::env::temp_dir().join("atlas-no-encyclopedia"),
        ),
        planning_tools: Default::default(),
        companion: Default::default(),
        crafting: crafting::Crafting::new(
            std::env::temp_dir().join("atlas-no-crafting"),
            std::env::temp_dir().join("atlas-crafting-test-state"),
        ),
        base_planner: base_planner::Planner::new(
            std::env::temp_dir().join("atlas-no-planner"),
            std::env::temp_dir().join("atlas-planner-test-state"),
        ),
        events: events::Events::new(std::env::temp_dir().join("atlas-no-events")),
        text_size: 18.0,
        theme_name: crate::ui_polish::ThemeName::Atlas,
        theme_dark: true,
        marker_scale: 1.0,
        wrap_list_entries: false,
        list_entry_scale: 1.0,
        show_temperature: false,
        preferences: Default::default(),
        display: Default::default(),
        unfinished: Unfinished {
            map_3d: true,
            ..Default::default()
        },
        debug: Default::default(),
        debug_status: String::new(),
        web_map: None,
        depth_window_open: false,
        depth_pending: None,
        resource_monitor: debug_resources::ResourceMonitor::new(std::env::temp_dir()),
        screen: AppScreen::Map,
        setup_screen: setup::Setup::first_import(None),
        show_setup_screen: false,
        background_imports: Vec::new(),
        changed_games: Default::default(),
        data_manager: Default::default(),
        map_restart: false,
        selected_map_profile: "legacy".into(),
        map_choices: None,
        map_error: None,
        profile_error: None,
        saves: Default::default(),
        storage: Default::default(),
        game_icons: Default::default(),
        map_load_job: None,
        pending_map_profile: None,
        map_load_generation: 0,
    };
    apply_atlas_theme(&ctx, 22.0);
    app.show_setup_screen = true;
    let mut render = |events| {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1050.0, 750.0))),
                events,
                ..Default::default()
            },
            |ctx| app.tabs(ctx, None),
        );
        (output, app.screen)
    };
    render(vec![]);
    for (label, expected) in [
        ("3D Map", AppScreen::Map3d),
        ("Encyclopedia", AppScreen::Encyclopedia),
        ("Crafting", AppScreen::Crafting),
        ("Events", AppScreen::Events),
        ("Import Data", AppScreen::ImportData),
        ("Saves", AppScreen::Saves),
        ("Settings", AppScreen::Settings),
        ("Map", AppScreen::Map),
    ] {
        let (output, _) = render(vec![]);
        let position = text_position(&output, label);
        assert!(position.x < 1050.0 && position.y < 100.0);
        if matches!(
            expected,
            AppScreen::ImportData | AppScreen::Saves | AppScreen::Settings
        ) {
            assert!(position.x > 650.0, "management tabs should be on the right");
        } else {
            assert!(position.x < 650.0, "content tabs should stay on the left");
        }
        render(vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        let (_, screen) = render(vec![egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(screen == expected);
    }
    assert!(
        !app.show_setup_screen,
        "Tabs must leave setup even when an import screen was open"
    );
    assert_eq!(app.atlas.as_ref().unwrap().center, [123.0, -456.0]);
    app.show_setup_screen = true;
    app.screen = AppScreen::ImportData;
    app.completed_setup_screen_navigation(true);
    assert!(
        !app.show_setup_screen,
        "Completed setup must reveal the Atlas screens"
    );
    assert!(app.screen == AppScreen::Map);
    app.screen = AppScreen::Encyclopedia;
    app.completed_setup_screen_navigation(true);
    assert!(
        app.screen == AppScreen::Encyclopedia,
        "Background completion must preserve the current tab"
    );
    app.show_setup_screen = true;
    app.screen = AppScreen::ImportData;
    app.completed_setup_screen_navigation(false);
    assert!(!app.show_setup_screen);
    assert!(app.screen == AppScreen::ImportData);
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn object_layer_toggle_is_shared_across_surface_and_cave_modes() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    assert!(!atlas.only_current_layer);
    assert!(!atlas.group_markers);
    atlas.only_current_layer = true;
    atlas.layer = MapLayer::Surface;
    assert!(!atlas.in_layer([0., -900., 0.], MapLayer::MidCaves, None));
    atlas.only_current_layer = false;
    assert!(atlas.in_layer([0., -900., 0.], MapLayer::MidCaves, None));
    atlas.layer = MapLayer::SmallCaves;
    assert!(atlas.in_layer([0., 100., 0.], MapLayer::Land, None));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn real_ui_go_pin_placement_and_clear_selection() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    atlas.pins.clear();
    atlas.goto = [120.0, -350.0];
    let output = frame(&mut atlas, &ctx, vec![]);
    let disclosure = text_position(&output, "Go To");
    click(&mut atlas, &ctx, disclosure);
    let output = frame(&mut atlas, &ctx, vec![]);
    let go = text_position(&output, "Go");
    click(&mut atlas, &ctx, go);
    assert_eq!(atlas.goto_marker, Some([120.0, -350.0]));
    assert_eq!(atlas.center, [120.0, -350.0]);
    let output = frame(&mut atlas, &ctx, vec![]);
    let clear_hitmarker = text_position(&output, "Clear Marker");
    click(&mut atlas, &ctx, clear_hitmarker);
    assert!(atlas.goto_marker.is_none());
    assert_eq!(atlas.center, [120.0, -350.0]);
    let output = frame(&mut atlas, &ctx, vec![]);
    let markers = text_position(&output, "Markers");
    click(&mut atlas, &ctx, markers);
    let output = frame(&mut atlas, &ctx, vec![]);
    let place = text_position(&output, "Place Marker");
    click(&mut atlas, &ctx, place);
    assert!(atlas.placing_pin);
    click(&mut atlas, &ctx, Pos2::new(700.0, 450.0));
    assert_eq!(atlas.pins.len(), 1);
    assert!(!atlas.placing_pin);
    assert!(atlas.pins[0].position.iter().all(|v| v.is_finite()));
    let bytes = serde_json::to_vec(&atlas.pins).unwrap();
    let restored: Vec<CustomPin> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(restored[0].position, atlas.pins[0].position);
    let output = frame(&mut atlas, &ctx, vec![]);
    let markers = text_position(&output, "Markers");
    click(&mut atlas, &ctx, markers);
    atlas.selected.insert(0);
    let output = frame(&mut atlas, &ctx, vec![]);
    let clear = text_position(&output, "Clear Selection");
    click(&mut atlas, &ctx, clear);
    assert!(atlas.selected.is_empty());
    assert_eq!(atlas.pins.len(), 1);
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn searched_category_closes_from_name_and_nearby_area() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    atlas.search = "Peeper".into();
    let output = frame(&mut atlas, &ctx, vec![]);
    let name = text_position(&output, "Fauna");
    click(&mut atlas, &ctx, name);
    let output = frame(&mut atlas, &ctx, vec![]);
    let has_row = |output: &egui::FullOutput| {
        output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text.starts_with("Peeper (")))
    };
    assert!(has_row(&output));
    click(&mut atlas, &ctx, name + Vec2::new(45.0, 0.0));
    let output = frame(&mut atlas, &ctx, vec![]);
    assert!(!has_row(&output));
    let output = frame(&mut atlas, &ctx, vec![]);
    assert!(!has_row(&output));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn side_panels_can_be_hidden_and_reopened() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let output = frame(&mut atlas, &ctx, vec![]);
    let toggle = text_position(&output, "Display Panel");
    click(&mut atlas, &ctx, toggle);
    assert!(!atlas.left_open);
    let output = frame(&mut atlas, &ctx, vec![]);
    let toggle = text_position(&output, "Display Panel");
    click(&mut atlas, &ctx, toggle);
    assert!(atlas.left_open);
    let output = frame(&mut atlas, &ctx, vec![]);
    text_position(&output, "Clear Selection");
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn map_modes_keep_main_biomes_separate_from_small_caves_and_slice() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let output = frame(&mut atlas, &ctx, vec![]);
    let caves = text_position(&output, "Small Caves");
    click(&mut atlas, &ctx, caves);
    assert!(atlas.small_caves);
    assert_eq!(atlas.layer, MapLayer::SmallCaves);
    assert_eq!(
        atlas.maps[MapLayer::SmallCaves.index()].names[0],
        "Grand Reef Deep"
    );
    let orange = atlas
        .meta
        .types
        .iter()
        .position(|e| e.tech == "PrecursorKey_Orange")
        .unwrap();
    atlas.selected.insert(orange);
    atlas.dirty = true;
    frame(&mut atlas, &ctx, vec![]);
    assert!(
        atlas
            .visible_objects
            .iter()
            .any(|i| atlas.objects[*i].entity == orange)
    );
    atlas.cave_step = 1;
    // Drive the same mode transition used by a slider change.
    atlas.small_caves = false;
    let output = frame(&mut atlas, &ctx, vec![]);
    let caves = text_position(&output, "Small Caves");
    click(&mut atlas, &ctx, caves);
    assert_eq!(
        atlas.maps[MapLayer::SmallCaves.index()].names[0],
        "Sparse Reef Deep"
    );
    atlas.cave_step = atlas.meta.small_cave_names().len();
    frame(&mut atlas, &ctx, vec![]);
    assert_eq!(atlas.layer, MapLayer::HeightSlice);
    let output = frame(&mut atlas, &ctx, vec![]);
    let biomes = text_position(&output, "Biomes");
    click(&mut atlas, &ctx, biomes);
    assert!(!atlas.small_caves);
    assert_eq!(atlas.layer, MapLayer::Surface);
    assert!(
        !atlas
            .visible_objects
            .iter()
            .any(|i| atlas.objects[*i].entity == orange)
    );
    assert_eq!(atlas.biome_step, MapLayer::Surface);
    assert_eq!(atlas.min_y, -2200.0);
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn shared_type_filter_controls_allow_multiple_and_clear_to_all() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let output = frame(&mut atlas, &ctx, vec![]);
    let header = text_position(&output, "Object Filters");
    click(&mut atlas, &ctx, header);
    let output = frame(&mut atlas, &ctx, vec![]);
    let scannable = text_position(&output, "Scannable");
    click(&mut atlas, &ctx, scannable);
    let output = frame(&mut atlas, &ctx, vec![]);
    let item = text_position(&output, "Item");
    click(&mut atlas, &ctx, item);
    assert!(
        atlas.filters.selected.contains("Scannable") && atlas.filters.selected.contains("Item")
    );
    for biome in &atlas.biome_inventory {
        for rows in biome.values() {
            for row in rows.values() {
                assert!(
                    row.entities
                        .iter()
                        .all(|i| atlas.filters.matches(&atlas.meta.types[*i]))
                );
            }
        }
    }
    let output = frame(&mut atlas, &ctx, vec![]);
    let clear = text_position(&output, "Clear Filters");
    click(&mut atlas, &ctx, clear);
    assert!(atlas.filters.selected.is_empty());
    assert!(atlas.meta.types.iter().all(|e| atlas.filters.matches(e)));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn small_caves_dropdown_selects_a_named_region() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let output = frame(&mut atlas, &ctx, vec![]);
    let mode = text_position(&output, "Small Caves");
    click(&mut atlas, &ctx, mode);
    let output = frame(&mut atlas, &ctx, vec![]);
    let dropdown = text_position(&output, "Grand Reef Deep");
    click(&mut atlas, &ctx, dropdown);
    let output = frame(&mut atlas, &ctx, vec![]);
    let region = text_position(&output, "Sparse Reef Deep");
    click(&mut atlas, &ctx, region);
    assert_eq!(atlas.cave_step, 1);
    assert_eq!(
        atlas.maps[MapLayer::SmallCaves.index()].names[0],
        "Sparse Reef Deep"
    );
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn starts_without_selected_objects_or_overlays() {
    if !assets::test_ready() {
        return;
    }
    let mut atlas = Atlas::from_context(&egui::Context::default());
    atlas.refresh();
    assert!(atlas.selected.is_empty());
    assert!(atlas.visible_objects.is_empty() && atlas.visible_slots.is_empty());
    assert!(atlas.selected_biome.is_none() && atlas.inspect_entity.is_none());
    assert!(!atlas.start_area && !atlas.show_temperature);
    assert!(atlas.aurora_visible && atlas.biome_map);
    assert!(atlas.biome_highlights);
    assert!(!atlas.biome_borders);
    assert!(atlas.overlays.none_selected());
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn expanded_categories_keep_checkboxes_inside_panel() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    ctx.style_mut(|style| style.animation_time = 0.0);
    let row = ObjectRow {
        name: "Peeper".into(),
        ids: vec![0],
        placed: 0,
        slots: 20,
    };
    for _ in 0..3 {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1450.0, 930.0))),
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("test_controls")
                    .exact_width(310.0)
                    .show(ctx, |ui| {
                        atlas.category_rows(
                            ui,
                            Kind::Fauna,
                            std::slice::from_ref(&row),
                            &BTreeSet::from([0]),
                            "test",
                            true,
                        );
                    });
            },
        );
    }
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn object_rows_do_not_fill_the_panel_height() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut checked = false;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 700.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let before = ui.cursor().min.y;
                right_check(
                    ui,
                    "Peeper (0/20)",
                    &mut checked,
                    Color32::WHITE,
                    false,
                    "Click name to inspect; checkbox shows or hides on the map",
                );
                assert!(ui.cursor().min.y - before < 50.0);
            });
        },
    );
    assert!(!checked);
}

/// Opt-in real Below Zero cache coverage; game content is never compiled in.
#[test]
fn below_zero_import_renders_each_major_2d_layer() {
    let Some(root) = std::env::var_os("ATLAS_TEST_BELOW_ZERO_DATA") else {
        return;
    };
    assets::load_directory(std::path::Path::new(&root)).unwrap();
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    assert_eq!(atlas.meta.game(), Ok(crate::game_profile::Game::BelowZero));
    assert!(!atlas.aurora_visible);
    assert_eq!(atlas.meta.layer_name(MapLayer::Land), "Land and ice");
    assert_eq!(atlas.meta.layer_name(MapLayer::DeepCaves), "Crystal Caves");
    assert!(!atlas.objects.is_empty() && !atlas.slots.is_empty());
    for layer in MapLayer::MAJOR {
        atlas.layer = layer;
        atlas.dirty = true;
        atlas.refresh();
        let output = frame(&mut atlas, &ctx, vec![]);
        assert!(
            !output.shapes.is_empty(),
            "empty Below Zero layer {layer:?}"
        );
    }
}

#[test]
fn ui_token_guardrail_and_no_horizontal_scrollbars() {
    // Design tokens live in ui_polish. Map/data/debug palettes are
    // named exemptions beside the data they encode; every other
    // screen uses palette accessors, diagram_font and SPACE_*
    // tokens. Horizontal scrollbars are banned everywhere: content
    // wraps or scales to the panel instead.
    const EXEMPT: &[&str] = &[
        "src/ui_polish.rs",
        "src/map_screen.rs",
        "src/map_screen/interaction.rs",
        "src/map3d/scene.rs",
        "src/map3d/export.rs",
        "src/map3d/planner.rs",
        "src/overlays.rs",
        "src/debug.rs",
        "src/maps.rs",
        "src/mesh_depth.rs",
        "src/planning.rs",
        "src/companion/sharing.rs",
        "src/game_profile.rs",
        "src/structures.rs",
        "src/terrain_colours.rs",
    ];
    fn visit(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, root, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    visit(&root.join("src"), root, &mut files);
    let mut failures = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(root.join(&file)).unwrap();
        // Test modules may set explicit sizes to exercise layouts.
        let production = source.split("#[cfg(test)]").next().unwrap_or(&source);
        for banned in [
            "ScrollArea::both",
            "ScrollArea::horizontal",
            "ScrollArea::vertical",
        ] {
            // The one both-axes viewport lives in vertical_scroll_area,
            // with horizontal scrolling disabled.
            let haystack = if file == "src/ui_polish.rs" {
                production.replace(
                    "egui::ScrollArea::both().hscroll(false).min_scrolled_width(0.)",
                    "",
                )
            } else {
                production.to_owned()
            };
            if haystack.contains(banned) {
                failures.push(format!("{file}: {banned}, use vertical_scroll_area"));
            }
        }
        if file != "src/ui_polish.rs" && production.contains("CollapsingHeader::new") {
            failures.push(format!(
                "{file}: raw CollapsingHeader::new, use collapsing_header"
            ));
        }
        if file != "src/ui_polish.rs" && production.contains(".collapsing(") {
            failures.push(format!(
                "{file}: raw ui.collapsing, use collapsing_header for a whole-row header"
            ));
        }
        if file != "src/ui_polish.rs" && production.contains("Window::new") {
            failures.push(format!("{file}: raw Window::new, use dialog_window"));
        }
        if file != "src/ui_polish.rs" && production.contains("CollapsingState") {
            failures.push(format!(
                "{file}: raw CollapsingState, use CollapsingCustomHeader"
            ));
        }
        for banned in ["LIGHT_YELLOW", "LIGHT_RED"] {
            if production.contains(banned) {
                failures.push(format!(
                    "{file}: hard {banned}, use GOLD()/RED() theme colours"
                ));
            }
        }
        // `add_sized` centres a label in its slot, which drifted
        // group-header titles off the shared x=18; labels are
        // painted or allocated instead. Buttons, fields and
        // spinners keep `add_sized`.
        for (index, _) in production.match_indices("add_sized(") {
            let window = &production[index..production.len().min(index + 160)];
            if window.contains("Label::new") {
                failures.push(format!("{file}: add_sized label, paint or allocate it"));
            }
        }
        if production.contains("ui.heading(") {
            failures.push(format!(
                "{file}: raw ui.heading, use ui_polish::heading so long titles wrap"
            ));
        }
        if EXEMPT.contains(&file.as_str()) {
            continue;
        }
        for (label, needle) in [
            ("literal colour", "Color32::from_rgb("),
            ("literal colour", "Color32::from_rgba"),
            ("literal font", "FontId::proportional("),
        ] {
            // Dynamic colours/fonts from data or tokens are fine;
            // only a numeric literal as first argument is chrome drift.
            for (index, _) in production.match_indices(needle) {
                let rest = production[index + needle.len()..].trim_start();
                if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    failures.push(format!("{file}: {label} {needle}"));
                }
            }
        }
        for (index, _) in production.match_indices("add_space(") {
            let rest = production[index + "add_space(".len()..].trim_start();
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                failures.push(format!("{file}: literal add_space"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
