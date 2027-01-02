use super::*;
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
fn saved_slot_locations_checkbox_sits_below_separate_layers_in_save_data() {
    // Placement guard: top-level order is Player, Separate Layers,
    // Saved Slots, then the groups, with Loaded Slots unchanged,
    // and the old Unfilled Possible Slots
    // category is gone. The rendered order is exercised by the
    // game-data interface tests; this keeps the single control in
    // the right section without needing imported data.
    let source = include_str!("map_screen/interaction.rs");
    assert_eq!(source.matches("Saved Slots").count(), 1);
    assert!(!source.contains("Unfilled Possible Slots"));
    let matching = source.find("matching object types").unwrap();
    let save_data = source.find("\"Save Data\"").unwrap();
    let checkbox = source.find("Saved Slots").unwrap();
    let loaded = source.find("\"Loaded Slots\"").unwrap();
    assert!(matching < save_data, "Save Data follows Objects");
    assert!(save_data < checkbox, "checkbox is inside Save Data");
    assert!(checkbox < loaded, "checkbox is above Loaded Slots");
    let separate = source.find("Separate Layers").unwrap();
    let overlays = save_data + source[save_data..].find("\"Overlays\"").unwrap();
    assert!(separate < checkbox, "Saved Slots below Separate Layers");
    assert!(checkbox < overlays, "Saved Slots above the groups");
}
#[test]
fn map_toolbar_and_footer_layout_match_on_desktop_and_web() {
    // No Display/Information Panel toolbar toggles on desktop or
    // web: panels hide by dragging their edge outward and reopen
    // from edge arrow tabs. Fit Map is in the one-row bottom bar
    // on desktop 2D, desktop 3D and web, with the counter
    // centred. Export stays desktop-only.
    let app = include_str!("app.rs");
    assert!(!app.contains("toggle_value(&mut atlas.right_open"));
    assert!(!app.contains("toggle_value(&mut atlas.left_open"));
    let polish = include_str!("ui_polish.rs");
    assert!(polish.contains("hideable_side_panel"));
    assert!(polish.contains("Show Display Panel") || polish.contains("edge_arrow_tab"));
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
    assert!(!web.contains(">Display Panel</button>"));
    assert!(!web.contains(">Information Panel</button>"));
    assert!(web.contains("edge-tab-display"));
    assert!(web.contains("edge-tab-info"));
    assert!(web.contains("id=\"fit-map\""));
    assert!(web.contains("id=\"counts\""));
    assert!(!web.contains("Export Map PNG"));
    let css = include_str!("../web-map/style.css");
    assert!(css.contains("grid-template-columns: 1fr auto 1fr"));
    assert!(css.contains(".edge-tab"));
    // Same 72pt hide threshold and compact tab centred
    // a quarter of the way down, not at half height.
    assert!(polish.contains("PANEL_HIDE_DRAG: f32 = 72.0"));
    let js = include_str!("../web-map/app.js");
    assert!(js.contains("raw < minWidth - 72"));
    assert!(css.contains("height: 64px"));
    assert!(css.contains("top: 25%"));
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
        "No Cave Batches in This Import",
        "No usable surface heights in this import.",
        "No Eligible Spawn Slots in This Import",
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
            include_str!("map_screen/inspect_panel.rs"),
            "button_group(ui, |ui| {\n            if ui\n                .button(\"Copy Coordinates\")",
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
fn debug_show_setup_screen_is_a_button_not_a_checkbox() {
    let source = include_str!("app.rs");
    assert!(source.contains("ui.button(\"Show Setup Screen\")"));
    assert!(!source.contains("checkbox(&mut self.debug.show_setup_screen"));
    assert!(!source.contains("debug.show_setup_screen"));
    assert!(source.contains("fn show_setup_from_debug(&mut self)"));
    assert!(source.contains("self.setup_screen.back_requested = false;"));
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
fn trim_map_edge_lives_in_settings_appearance_not_map_options() {
    let app = include_str!("app.rs");
    let appearance = app.find("\"settings-appearance\"").unwrap();
    let storage = app.find("\"settings-storage\"").unwrap();
    let trim = app.find("\"Trim Map Edge\"").unwrap();
    assert!(
        appearance < trim && trim < storage,
        "Trim Map Edge is in Settings Appearance"
    );
    let interaction = include_str!("map_screen/interaction.rs");
    assert!(
        !interaction.contains("\"Trim Map Edge\""),
        "Trim Map Edge is not a Map option"
    );
}
#[test]
fn colour_depth_toggle_sits_under_depth_map_and_debug_controls_stay_in_debug() {
    // Guardrail: Colour Depth is a main Map Options checkbox
    // directly beneath Depth Map, with the same order in the web
    // options, export dialog and global search actions, while the
    // detailed Depth Colouring controls stay in the Debug Depth
    // Map Settings window only.
    let app = include_str!("app.rs");
    let window = app
        .split("fn depth_debug_window")
        .nth(1)
        .unwrap()
        .split("pub(crate) fn tabs")
        .next()
        .unwrap();
    for label in [
        "\"Depth Colouring\"",
        "\"Depth Legend\"",
        "\"Ramp Minimum Coord Y\"",
        "\"Ramp Maximum Coord Y\"",
        "\"Contour Strength\"",
        "\"Contour Interval\"",
    ] {
        assert!(window.contains(label), "{label} in Depth Map Settings");
        assert_eq!(
            app.matches(label).count(),
            1,
            "{label} only in Depth Map Settings"
        );
    }
    let interaction = include_str!("map_screen/interaction.rs");
    for label in ["\"Depth Colouring\"", "\"Depth Legend\""] {
        assert!(!interaction.contains(label), "{label} not a Map option");
    }
    // Biome Map, Depth Map, Colour Depth, in that order, on every
    // surface that offers the toggles.
    for (surface, source, labels) in [
        (
            "Map Options",
            interaction,
            ["\"Biome Map\"", "\"Depth Map\"", "\"Colour Depth\""],
        ),
        (
            "export dialog",
            include_str!("map3d/export.rs"),
            ["\"Biome Map\"", "\"Depth Map\"", "\"Colour Depth\""],
        ),
        (
            "global search",
            include_str!("global_search_actions.rs"),
            ["\"Biome Map\"", "\"Depth Map\"", "\"Colour Depth\""],
        ),
        (
            "web options",
            include_str!("../web-map/index.html"),
            ["Biome Map", "Depth Map", "Colour Depth"],
        ),
    ] {
        let positions: Vec<_> = labels
            .iter()
            .map(|label| {
                source
                    .find(label)
                    .unwrap_or_else(|| panic!("{label} in {surface}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{surface} toggle order: {positions:?}"
        );
    }
    assert!(!include_str!("../web-map/index.html").contains("Depth Colouring"));
}
#[test]
fn settings_menus_group_checkboxes_before_buttons_and_selectors() {
    // Settings ordering rule: Theme first overall (above), and
    // within each menu checkboxes are grouped together before
    // buttons, selectors and sliders. No button may interrupt a
    // checkbox group.
    let source = include_str!("app.rs");
    let settings = source
        .split("pub(crate) fn settings(&mut self")
        .nth(1)
        .unwrap()
        .split("fn go_to_screen")
        .next()
        .unwrap();
    for (section, checkboxes, later) in [
        (
            "\"settings-appearance\"",
            &[
                "\"Wrap List Entry Text\"",
                "\"Hide Game Switcher\"",
                "\"Trim Map Edge\"",
            ][..],
            &[
                "\"Map Marker Size\"",
                "\"List Entry Size\"",
                "\"Text Size\"",
            ][..],
        ),
        (
            "\"settings-debug\"",
            &[
                "\"Resource Monitor\"",
                "\"Smaller Export Sections\"",
                "\"Encyclopedia Curve Previews\"",
                "\"Prefer IDs\"",
                "\"Enable Show Only Unused\"",
                "\"Floor Plan Debug Toggles\"",
                "\"MCP\"",
                "\"Runtime Log\"",
            ][..],
            &[
                "\"Show Setup Screen\"",
                "\"Open Log Folder\"",
                "\"Depth Map Settings\"",
                "\"Export Progress View\"",
                "\"Map Render Debug\"",
                "\"Start Web Map\"",
                "\"Copy Debug Summary\"",
            ][..],
        ),
        (
            "\"settings-mcp\"",
            &["\"Enable Local MCP\"", "\"Allow Changes\""][..],
            &["\"Copy MCP Configuration\""][..],
        ),
    ] {
        let body = settings.split(section).nth(1).unwrap();
        let last_checkbox = checkboxes
            .iter()
            .map(|label| {
                body.find(label)
                    .unwrap_or_else(|| panic!("{label} in {section}"))
            })
            .max()
            .unwrap();
        for label in later {
            let pos = body
                .find(label)
                .unwrap_or_else(|| panic!("{label} in {section}"));
            assert!(
                last_checkbox < pos,
                "{section}: checkboxes grouped before {label}"
            );
        }
    }
    // Test Area framing controls hide while its map button is off.
    let debug = settings.split("\"settings-debug\"").nth(1).unwrap();
    let guard = debug.find("if self.debug.test_area.show_button {").unwrap();
    let centre = debug.find("\"Centre X\"").unwrap();
    assert!(guard < centre, "Test Area controls guarded by show_button");
    // Unfinished and Object Information are checkbox-only menus;
    // no button or selector may appear inside them.
    for section in ["\"settings-unfinished\"", "\"settings-object-info\""] {
        let body = settings
            .split(section)
            .nth(1)
            .unwrap()
            .split("\"settings-")
            .next()
            .unwrap();
        assert!(
            !body.contains("ui.button(") && !body.contains("selectable_value"),
            "{section} stays checkbox-only"
        );
    }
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
fn inspect_sits_above_biome_on_desktop_and_web() {
    // Guardrail: the collapsible section header is "Inspect"
    // on desktop and web, above Biome; the entity kind is a
    // subheading inside it, not the section title.
    let desktop = include_str!("map_screen/interaction.rs");
    let inspect = desktop.find("\"map-object-data\"").unwrap();
    let biome = desktop.find("\"map-biome\"").unwrap();
    assert!(inspect < biome, "desktop Inspect above Biome");
    assert!(
        desktop.contains("\"map-object-data\",\n                        \"Inspect\""),
        "desktop section header is Inspect"
    );

    let web = include_str!("../web-map/index.html");
    let inspect = web.find("<summary>Inspect</summary>").unwrap();
    let biome = web.find("<summary>Biome</summary>").unwrap();
    assert!(inspect < biome, "web Inspect above Biome");
}
#[test]
fn marker_object_data_shows_coordinate_inputs_without_duplicate_labels() {
    // The editable DragValue fields already carry their X/Y/Z
    // prefixes; a read-only coordinate label row underneath only
    // repeats the same values.
    let source = include_str!("map_screen/inspect_panel.rs");
    let marker = source
        .split("fn pin_data")
        .nth(1)
        .unwrap()
        .split("fn site_data")
        .next()
        .unwrap();
    assert!(marker.contains("DragValue::new(&mut pin.position[0]).prefix(\"X \")"));
    assert!(marker.contains("DragValue::new(y).prefix(\"Y \")"));
    assert!(marker.contains("DragValue::new(&mut pin.position[1]).prefix(\"Z \")"));
    assert!(!marker.contains("coordinates_xz"));
    assert!(!include_str!("ui_polish.rs").contains("pub fn coordinates_xz"));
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
        hide_game_switcher: false,
        trim_map_edge: false,
        biome_shading: 1.0,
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
        show_debug_import_menu: false,
        debug_import_menu: Default::default(),
        background_imports: Vec::new(),
        changed_games: Default::default(),
        data_manager: Default::default(),
        map_restart: false,
        selected_terrain_grids: None,
        selected_terrain_mesh: None,
        terrain_selection_explicit: true,
        terrain_selection_failed: false,
        terrain_selection_attempted: (None, None),
        reset_terrain_on_import: false,
        map_choices: None,
        map_choices_job: None,
        map_choices_generation: 0,
        map_error: None,
        profile_error: None,
        saves: Default::default(),
        storage: Default::default(),
        game_icons: Default::default(),
        map_load_job: None,
        pending_terrain_pair: None,
        pending_terrain_explicit: false,
        map_load_generation: 0,
        global_search: Default::default(),
        pending_game_switch: None,
    };
    let mut render = |events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400.0, 1600.0))),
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
    atlas.separate_layers = false;
    assert!(atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::Surface, "Player"));
    atlas.separate_layers = true;
    assert!(!atlas.saved_position_visible([0.0, -20.0, 0.0], MapLayer::Surface, "Player"));
    atlas.save_storage = false;
    assert!(!atlas.saved_object_enabled("Storage", None));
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
            && !flags.brine_pools
            && !flags.blueprint_fragments
            && !flags.progression
            && !flags.mesh_depth
            && !flags.mesh_depth_gpu
            && !flags.mcp
    );
    // Preferences saved before Mesh Depth existed leave it off,
    // and Mesh Depth alone does not enable the GPU prototype.
    let legacy: Unfinished = serde_json::from_str(r#"{"map_3d":true}"#).unwrap();
    assert!(legacy.map_3d && !legacy.mesh_depth && !legacy.mesh_depth_gpu);
    let sidecar_only: Unfinished = serde_json::from_str(r#"{"mesh_depth":true}"#).unwrap();
    assert!(sidecar_only.mesh_depth && !sidecar_only.mesh_depth_gpu);
    let flags = Unfinished {
        map_3d: true,
        object_renders: true,
        alien_arches: true,
        brine_pools: true,
        blueprint_fragments: true,
        progression: true,
        mesh_depth: true,
        mesh_depth_gpu: true,
        show_object_filter_list: false,
        mcp: true,
    };
    let saved = serde_json::to_vec(&flags).unwrap();
    let loaded: Unfinished = serde_json::from_slice(&saved).unwrap();
    assert!(loaded.map_3d);
    assert!(
        loaded.object_renders
            && loaded.alien_arches
            && loaded.brine_pools
            && loaded.blueprint_fragments
            && loaded.progression
            && loaded.mesh_depth
            && loaded.mesh_depth_gpu
            && loaded.mcp
    );
}

#[test]
fn temperature_map_controls_are_gated_by_unfinished_temperature() {
    // The checkbox now lives in Settings → Unfinished, labelled
    // Temperature, after Show Object Filter List, rather
    // than Appearance. Its existing per-game `show_temperature`
    // preference key and false default are unchanged, so an enabled
    // game stays enabled across the move.
    let app = include_str!("app.rs");
    assert_eq!(app.matches("\"Temperature\"").count(), 1);
    let settings = app
        .split("pub(crate) fn settings(&mut self")
        .nth(1)
        .unwrap()
        .split("fn go_to_screen")
        .next()
        .unwrap();
    let appearance = settings
        .split("\"settings-appearance\"")
        .nth(1)
        .unwrap()
        .split("\"settings-storage\"")
        .next()
        .unwrap();
    assert!(!appearance.contains("\"Temperature\""));
    let unfinished = settings
        .split("\"settings-unfinished\"")
        .nth(1)
        .unwrap()
        .split("\"settings-debug\"")
        .next()
        .unwrap();
    let object_filter = unfinished.find("\"Show Object Filter List\"").unwrap();
    let temperature = unfinished.find("\"Temperature\"").unwrap();
    assert!(
        object_filter < temperature,
        "Temperature sits after Show Object Filter List"
    );
    // MCP moved out of Unfinished into Debug, grouped with the
    // Debug checkboxes, with its collapsible list below them.
    assert!(!unfinished.contains("\"MCP\""));
    let debug = settings
        .split("\"settings-debug\"")
        .nth(1)
        .unwrap()
        .split("\"settings-about\"")
        .next()
        .unwrap();
    let mcp_checkbox = debug
        .find("checkbox(&mut self.unfinished.mcp, \"MCP\")")
        .unwrap();
    let mcp_list = debug.find("collapsing_header(ui, \"MCP\")").unwrap();
    assert!(mcp_checkbox < mcp_list, "MCP list below its checkbox");
    assert!(app.contains(
        "show_temperature: preferences[\"show_temperature\"].as_bool().unwrap_or(false)"
    ));
    assert!(app.contains("\"show_temperature\":self.show_temperature"));
    // Turning the gate off still forces the overlay off, both from
    // the checkbox and in the per-frame sync.
    assert!(unfinished.contains("atlas.planning.disable_temperature();"));
    assert!(app.contains("atlas.show_temperature = self.show_temperature;"));
    // The overlay remains a second, separate opt-in inside the
    // gated Temperature section.
    let interaction = include_str!("map_screen/interaction.rs");
    let gate = interaction.find("if self.show_temperature {").unwrap();
    let controls = interaction[gate..]
        .find("temperature_controls(ui,&self.meta)")
        .unwrap()
        + gate;
    assert!(gate < controls, "Temperature controls sit inside the gate");
    let planning = include_str!("planning.rs");
    assert!(planning.contains("ui.checkbox(&mut self.temperature,\"Temperature Overlay\")"));
    assert!(planning.contains("pub fn disable_temperature(&mut self)"));
    // Temperature stays excluded from the web map.
    let web = include_str!("../web-map/index.html");
    assert!(!web.contains("Temperature Overlay"));
    assert!(!web.contains("Show Temperature in Map"));
    let script = include_str!("../web-map/app.js");
    assert!(!script.contains("showTemperature"));
    assert!(!script.contains("show_temperature"));
    // Temperature itself remains an ordinary, default Tools
    // import; only the map section moved behind Unfinished.
    let registry: serde_json::Value =
        serde_json::from_str(include_str!("../importer/registry.json")).unwrap();
    let section = registry["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|section| section["key"] == "temperature-rules")
        .unwrap();
    assert_eq!(section["group"], "Tools");
    assert_eq!(section["unfinished"], false);
    assert_eq!(section["default"], true);
    let tools = registry["checkboxes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|checkbox| checkbox["id"] == "tools")
        .unwrap();
    assert!(
        tools["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|key| key == "temperature-rules")
    );
    let readme = include_str!("../README.md");
    // Heading capitalisation is editorial; match it case-insensitively
    // so a README revision doesn't break this gate check.
    let heading = readme
        .to_lowercase()
        .find("### unfinished features")
        .expect("README lists unfinished features");
    let unfinished_features = &readme[heading..];
    assert!(unfinished_features.contains("**Temperature**"));
}

#[test]
fn mesh_depth_controls_are_gated_by_mesh_depth() {
    // Settings carries the Unfinished gate and desktop Map Options
    // shows the Mesh Depth toggle only inside the enabled branch.
    // Mesh Depth is desktop-only for now, so the web map has no row,
    // payload handling or write route for it.
    let app = include_str!("app.rs");
    assert!(app.contains("\"Mesh Depth\""));
    let interaction = include_str!("map_screen/interaction.rs");
    let gate = interaction.find("if self.mesh_depth_enabled {").unwrap();
    let toggle = interaction.find("\"Mesh Depth\"").unwrap();
    assert!(gate < toggle, "Mesh Depth toggle must sit inside the gate");
    let setup = include_str!("setup.rs");
    assert!(setup.contains("\"Mesh Depth\""));
    assert!(setup.contains("if !self.mesh_depth_feature || !self.mesh_depth_applies()"));
    let web = include_str!("../web-map/index.html");
    assert!(!web.contains("mesh-depth"));
    assert!(!web.contains("Mesh Depth"));
    let script = include_str!("../web-map/app.js");
    assert!(!script.contains("meshDepth"));
    assert!(!script.contains("mesh_depth"));
    // Mesh Depth GPU sits under Mesh Depth in Settings, disabled
    // while Mesh Depth is off, syncs to the map each frame, and
    // disabling it falls back immediately rather than waiting for
    // the sync.
    let mesh_depth = app.find("\"Mesh Depth\"").unwrap();
    let mesh_depth_gpu = app.find("\"Mesh Depth GPU\"").unwrap();
    assert!(
        mesh_depth < mesh_depth_gpu,
        "Mesh Depth GPU under Mesh Depth"
    );
    assert!(app.contains("self.unfinished.mesh_depth,"));
    assert!(app.contains("atlas.mesh_depth_gpu_enabled = self.unfinished.mesh_depth_gpu;"));
    assert!(app.contains("atlas.mesh_depth_gpu_enabled = false;"));
    // Global search exposes the Settings toggle only while Mesh
    // Depth is on, following the checkbox gate.
    let search = include_str!("global_search_actions.rs");
    assert!(search.contains("UnfinishedMeshDepthGpu"));
    assert!(search.contains("if app.unfinished.mesh_depth {"));
    // Desktop 2D precedence: the GPU attempt runs before the
    // sidecar texture, and the sidecar/grid fallback is skipped
    // only when the GPU painted.
    let gpu_attempt = interaction.find("TopDownMode::MeshDepth").unwrap();
    let sidecar = interaction.find("self.mesh_depth_texture(ctx").unwrap();
    assert!(gpu_attempt < sidecar, "GPU attempt before sidecar fallback");
    assert!(interaction.contains("mesh_depth_gpu_effective()"));
    // Export and the 3D map never request the GPU mode.
    let export = include_str!("map3d/export.rs");
    assert!(!export.contains("TopDownMode::MeshDepth"));
    assert!(export.contains("mesh_depth: None"));
}
#[test]
fn progression_is_gated_by_unfinished_and_completion_events_open_events() {
    // Settings → Unfinished carries the Progression checkbox,
    // default off (see the roundtrip test); the Tools sidebar
    // filters the Timeline view on it and the tool itself falls
    // back to Completion if it was open when turned off. Event
    // importing is untouched: only the tool is hidden.
    let app = include_str!("app.rs");
    assert!(app.contains("\"Progression\""));
    assert!(app.contains("self.companion.progression_enabled = self.unfinished.progression;"));
    let companion = include_str!("companion.rs");
    assert!(companion.contains("|| self.progression_enabled"));
    assert!(companion.contains("self.view = View::Completion;"));
    // Completion event rows open Events, not Progression.
    let completion = include_str!("companion/completion.rs");
    assert!(completion.contains("\"Open in Events\""));
    assert!(!completion.contains("Open in Progression"));
    assert!(app.contains("self.events.select_entry(&id);"));
    assert!(app.contains("self.screen = AppScreen::Events;"));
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
        hide_game_switcher: false,
        trim_map_edge: false,
        biome_shading: 1.0,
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
        show_debug_import_menu: false,
        debug_import_menu: Default::default(),
        background_imports: Vec::new(),
        changed_games: Default::default(),
        data_manager: Default::default(),
        map_restart: false,
        selected_terrain_grids: None,
        selected_terrain_mesh: None,
        terrain_selection_explicit: true,
        terrain_selection_failed: false,
        terrain_selection_attempted: (None, None),
        reset_terrain_on_import: false,
        map_choices: None,
        map_choices_job: None,
        map_choices_generation: 0,
        map_error: None,
        profile_error: None,
        saves: Default::default(),
        storage: Default::default(),
        game_icons: Default::default(),
        map_load_job: None,
        pending_terrain_pair: None,
        pending_terrain_explicit: false,
        map_load_generation: 0,
        global_search: Default::default(),
        pending_game_switch: None,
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
    let _output = frame(&mut atlas, &ctx, vec![]);
    atlas.left_panel.open = false;
    let output = frame(&mut atlas, &ctx, vec![]);
    let tab = text_position(&output, "›");
    click(&mut atlas, &ctx, tab);
    assert!(atlas.left_panel.open);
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
#[ignore = "requires an imported Below Zero dataset in ATLAS_TEST_BELOW_ZERO_DATA"]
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

// ---- Strict-requirement guardrails (tests 1-14; no screenshot tests) ----

fn production_sources() -> Vec<(String, String)> {
    fn visit(dir: &std::path::Path, root: &std::path::Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, root, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel == "src/interface_tests.rs" {
                    continue;
                }
                let source = std::fs::read_to_string(&path).unwrap();
                // Benchmark harness in base_planner is not production UI.
                let production = source
                    .split("#[cfg(test)]")
                    .next()
                    .unwrap_or(&source)
                    .split("pub fn benchmark_cpu")
                    .next()
                    .unwrap_or(&source)
                    .to_owned();
                out.push((rel, production));
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    visit(&root.join("src"), root, &mut out);
    out.sort();
    out
}

fn panel_rect(ctx: &egui::Context, id: &str) -> Rect {
    egui::containers::panel::PanelState::load(ctx, egui::Id::new(id))
        .unwrap()
        .rect
}

fn run_panel_frame(
    ctx: &egui::Context,
    id: &'static str,
    widths: crate::ui_polish::SidebarWidths,
    query: &mut String,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut depth = 0f32;
    let mut checked = true;
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 700.))),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::SidePanel::left(id)
                .default_width(widths.default)
                .width_range(widths.responsive_range(1200., 0.42))
                .resizable(true)
                .show(ctx, |ui| {
                    crate::ui_polish::sidebar_scroll_pill(ui, "guardrail-scroll", false, |ui| {
                        // Nav sidebars carry short navigation buttons,
                        // not search/list rows; rich controls belong to
                        // list and inspector panels.
                        let rich = !id.contains("nav");
                        if rich {
                            crate::ui_polish::search_field(ui, query, "Search objects…");
                        }
                        if rich {
                            crate::ui_polish::slider(
                                ui,
                                egui::Slider::new(&mut depth, 0.0..=2000.0)
                                    .text("Base Depth")
                                    .suffix(" m"),
                                "Base Depth",
                                "2000 m",
                            );
                            crate::ui_polish::badge(
                                ui,
                                "A very long badge label that cannot fit",
                                crate::ui_polish::GOLD(),
                            );
                            crate::ui_polish::button_group(ui, |ui| {
                                let _ = ui.button("Expand All");
                                let _ = ui.button("Collapse All");
                            });
                            let _ = crate::ui_polish::selectable_row(
                                ui,
                                true,
                                "AntidisestablishmentarianismSupercalifragilistic",
                                "AntidisestablishmentarianismSupercalifragilistic",
                            );
                            ui.checkbox(&mut checked, "Across Layers");
                        }
                    });
                });
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("Centre");
            });
        },
    )
}

#[test]
fn guardrail_01_panel_width_stable_over_many_frames_at_minimum() {
    crate::ui_polish::set_list_entry_options(true, 1.0);
    for (id, widths) in [
        ("guardrail-nav", crate::ui_polish::NAV_SIDEBAR),
        ("guardrail-list", crate::ui_polish::LIST_SIDEBAR),
        ("guardrail-inspector", crate::ui_polish::INSPECTOR_SIDEBAR),
    ] {
        let ctx = egui::Context::default();
        apply_atlas_theme(&ctx, 18.0);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut query = "verylongsearchquery".to_owned();
        // Drag to the floor first, then watch 60 frames at minimum.
        run_panel_frame(&ctx, id, widths, &mut query, vec![]);
        run_panel_frame(&ctx, id, widths, &mut query, vec![]);
        let start = panel_rect(&ctx, id);
        let from = Pos2::new(start.right(), 200.);
        let to = Pos2::new(10., 200.);
        run_panel_frame(
            &ctx,
            id,
            widths,
            &mut query,
            vec![egui::Event::PointerMoved(from)],
        );
        run_panel_frame(
            &ctx,
            id,
            widths,
            &mut query,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        run_panel_frame(
            &ctx,
            id,
            widths,
            &mut query,
            vec![egui::Event::PointerMoved(to)],
        );
        run_panel_frame(&ctx, id, widths, &mut query, vec![]);
        run_panel_frame(
            &ctx,
            id,
            widths,
            &mut query,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            (panel_rect(&ctx, id).width() - widths.min).abs() <= 1.,
            "{id} not at minimum before stability run"
        );
        // Park the pointer over the centre panel: the drag leaves it
        // hovering the selectable row, whose tooltip is an overlay
        // that legitimately paints past the panel edge. This test
        // asserts panel content stays inside the panel; tooltip
        // wrapping has its own test in ui_polish.
        run_panel_frame(
            &ctx,
            id,
            widths,
            &mut query,
            vec![egui::Event::PointerMoved(Pos2::new(600., 200.))],
        );
        let mut seen = Vec::new();
        for frame in 0..60 {
            let output = run_panel_frame(&ctx, id, widths, &mut query, vec![]);
            seen.push(panel_rect(&ctx, id).width());
            if frame == 59 {
                let right = panel_rect(&ctx, id).right();
                for shape in &output.shapes {
                    if let egui::Shape::Text(t) = &shape.shape
                        && t.galley.text() != "Centre"
                    {
                        // Painted (clipped) extent, not galley extent:
                        // a TextEdit clips its long query inside the field.
                        let painted_right =
                            (t.pos.x + t.galley.size().x).min(shape.clip_rect.right());
                        assert!(
                            painted_right <= right + 1.,
                            "{id}: {:?} paints to {painted_right} past panel edge {right}",
                            t.galley.text()
                        );
                    }
                }
            }
        }
        let settled = seen[2];
        assert!(
            seen[2..].iter().all(|w| (*w - settled).abs() <= 1.),
            "{id} width crept over frames: {seen:?}"
        );
    }
}

#[test]
fn guardrail_02_drag_below_minimum_stops_at_floor_for_each_sidebar() {
    for (id, widths) in [
        ("drag-nav", crate::ui_polish::NAV_SIDEBAR),
        ("drag-list", crate::ui_polish::LIST_SIDEBAR),
        ("drag-inspector", crate::ui_polish::INSPECTOR_SIDEBAR),
    ] {
        let ctx = egui::Context::default();
        apply_atlas_theme(&ctx, 18.0);
        ctx.style_mut(|s| s.animation_time = 0.0);
        let mut query = String::new();
        run_panel_frame(&ctx, id, widths, &mut query, vec![]);
        run_panel_frame(&ctx, id, widths, &mut query, vec![]);
        let drag = |ctx: &egui::Context, query: &mut String, from: Pos2, to: Pos2| {
            run_panel_frame(
                ctx,
                id,
                widths,
                query,
                vec![egui::Event::PointerMoved(from)],
            );
            run_panel_frame(
                ctx,
                id,
                widths,
                query,
                vec![egui::Event::PointerButton {
                    pos: from,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            run_panel_frame(ctx, id, widths, query, vec![egui::Event::PointerMoved(to)]);
            run_panel_frame(ctx, id, widths, query, vec![]);
            run_panel_frame(
                ctx,
                id,
                widths,
                query,
                vec![egui::Event::PointerButton {
                    pos: to,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            run_panel_frame(ctx, id, widths, query, vec![]);
            run_panel_frame(ctx, id, widths, query, vec![]);
        };
        let start = panel_rect(&ctx, id);
        drag(
            &ctx,
            &mut query,
            Pos2::new(start.right(), 200.),
            Pos2::new(10., 200.),
        );
        let at_min = panel_rect(&ctx, id);
        assert!(
            (at_min.width() - widths.min).abs() <= 1.,
            "{id} snapped to {} instead of floor {}",
            at_min.width(),
            widths.min
        );
        // Wider, then below minimum again: must return to the floor.
        drag(
            &ctx,
            &mut query,
            Pos2::new(at_min.right(), 200.),
            Pos2::new(420., 200.),
        );
        assert!(
            panel_rect(&ctx, id).width() > widths.min + 20.,
            "{id} did not widen"
        );
        let wide = panel_rect(&ctx, id);
        drag(
            &ctx,
            &mut query,
            Pos2::new(wide.right(), 200.),
            Pos2::new(10., 200.),
        );
        assert!(
            (panel_rect(&ctx, id).width() - widths.min).abs() <= 1.,
            "{id} did not return to floor"
        );
    }
}

#[test]
fn guardrail_03_production_side_panels_use_shared_sidebar_tokens() {
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        // The shared hideable-panel component owns the one raw
        // SidePanel; every tab routes its main panels through it.
        if file == "src/ui_polish.rs" {
            continue;
        }
        for (index, _) in source.match_indices("SidePanel::") {
            let window = &source[index..source.len().min(index + 700)];
            let show = window.find(".show").unwrap_or(window.len());
            let chain = &window[..show];
            if chain.contains(".exact_width(") {
                failures.push(format!(
                    "{file}: SidePanel exact_width bypasses shared resizing"
                ));
            }
            if !chain.contains(".width_range(") || !chain.contains("_SIDEBAR") {
                failures.push(format!(
                    "{file}: SidePanel without shared _SIDEBAR width_range: {}",
                    &chain[..chain.len().min(160)]
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn main_side_panels_are_hideable_in_every_tab() {
    // Every tab's main left/right panels use the shared hideable
    // component; nested Tools splits stay resizable_split_panel.
    for (file, tooltip) in [
        ("src/map_screen/interaction.rs", "Show Display Panel"),
        ("src/crafting.rs", "Show Crafting Panel"),
        ("src/base_planner.rs", "Show Options Panel"),
        ("src/base_planner.rs", "Show Requirements Panel"),
        ("src/companion.rs", "Show Tools Panel"),
        ("src/encyclopedia.rs", "Show Encyclopedia Panel"),
        ("src/events.rs", "Show Events Panel"),
    ] {
        let source =
            std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
                .unwrap();
        assert!(
            source.contains("hideable_side_panel") && source.contains(tooltip),
            "{file} missing hideable main panel {tooltip}"
        );
    }
    // Import Data, Saves and Settings have no main side panels.
    for file in ["src/setup.rs", "src/saves.rs", "src/app.rs"] {
        let source =
            std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
                .unwrap();
        let production = source.split("#[cfg(test)]").next().unwrap();
        assert!(
            !production.contains("SidePanel::"),
            "{file} gained a main side panel; make it hideable"
        );
    }
}

#[test]
fn guardrail_04_search_field_does_not_creep_panel_width() {
    let ctx = egui::Context::default();
    apply_atlas_theme(&ctx, 18.0);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let mut query = "peeper".to_owned();
    let mut widths_seen = Vec::new();
    for _ in 0..60 {
        run_panel_frame(
            &ctx,
            "search-creep",
            crate::ui_polish::LIST_SIDEBAR,
            &mut query,
            vec![],
        );
        widths_seen.push(panel_rect(&ctx, "search-creep").width());
    }
    assert!(
        widths_seen[2..]
            .iter()
            .all(|w| (*w - widths_seen[2]).abs() <= 1.),
        "search panel crept: {widths_seen:?}"
    );
    // Every production search row uses the shared helper.
    for (file, source) in production_sources() {
        if file == "src/ui_polish.rs" {
            continue;
        }
        // Rename/name fields are not searches; a raw field with a
        // Search hint bypasses the shared search helper.
        for (index, _) in source.match_indices("TextEdit::singleline") {
            let window = &source[index..source.len().min(index + 300)];
            assert!(
                !window.contains("hint_text") || !window.contains("Search"),
                "{file}: raw search TextEdit bypasses shared search_field"
            );
        }
    }
}

#[test]
fn guardrail_05_no_horizontal_scroll_anywhere() {
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        for banned in [
            ".hscroll(true)",
            "ScrollArea::horizontal",
            "ScrollArea::both",
        ] {
            let haystack = if file == "src/ui_polish.rs" {
                source.replace(
                    "egui::ScrollArea::both().hscroll(false).min_scrolled_width(0.)",
                    "",
                )
            } else {
                source.clone()
            };
            if haystack.contains(banned) {
                failures.push(format!("{file}: {banned}"));
            }
        }
    }
    let css = include_str!("../web-map/style.css");
    for banned in ["overflow-x: auto", "overflow-x: scroll", "overflow: auto"] {
        // overflow:auto on a canvas container is not horizontal panel scroll;
        // only explicit overflow-x auto/scroll is banned.
        if banned.starts_with("overflow-x") && css.contains(banned) {
            failures.push(format!("web-map/style.css: {banned}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn guardrail_06_no_explainer_text() {
    const BANNED: &[&str] = &[
        "Assumptions:",
        "Example input is prefilled",
        "Example inputs are prefilled",
        // Power Generation prefilled inputs carry no Example label
        // anywhere; the conditional label also shifted slider ids
        // mid-drag.
        "ui.weak(\"Example\")",
        "Available means",
        "Load a save for recorded progress",
        "Counts every imported record",
        "Edit it for your base",
        "Edit them for your base",
    ];
    // Two lines Maddy explicitly chose to keep on 2026-12-26, after
    // this test flagged them alongside three lines she had removed.
    // The exemption is the exact string in the exact file only:
    // rewording either line, or moving it, fails this test again.
    const KEPT: &[(&str, &str)] = &[
        (
            "src/companion/completion.rs",
            "Load a save for recorded progress, or mark items manually.",
        ),
        (
            "src/map3d/export.rs",
            "Estimates vary with terrain detail, PNG compression and hardware.",
        ),
    ];
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        let mut source = source;
        for (kept_file, kept_text) in KEPT {
            if file == *kept_file {
                source = source.replace(kept_text, "");
            }
        }
        for banned in BANNED {
            if source.contains(banned) {
                failures.push(format!("{file}: explainer {banned:?}"));
            }
        }
        // Long weak-text sentences are explainer paragraphs. Short
        // warnings/labels stay legal; tooltips and errors are not weak text.
        for (index, _) in source.match_indices("ui.weak(\"") {
            let rest = &source[index + 9..];
            if let Some(end) = rest.find('"') {
                let text = &rest[..end];
                if text.len() > 60 && text.ends_with('.') {
                    failures.push(format!("{file}: long weak explainer {text:?}"));
                }
            }
        }
    }
    for (name, text) in [
        ("web-map/index.html", include_str!("../web-map/index.html")),
        ("web-map/app.js", include_str!("../web-map/app.js")),
    ] {
        for banned in BANNED {
            if text.contains(banned) {
                failures.push(format!("{name}: explainer {banned:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn guardrail_07_no_middle_dot_or_em_dash_in_display_strings() {
    // Parser/normalisation compatibility may mention the old forms only
    // inside replace/strip/split/match contexts.
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        for (line_no, line) in source.lines().enumerate() {
            for ch in ['·', '—'] {
                if line.contains(ch) {
                    let compat = [
                        "replace(",
                        "strip_prefix",
                        "split_once",
                        "split(",
                        "contains(",
                        "starts_with",
                        "match",
                        "=>",
                    ]
                    .iter()
                    .any(|k| line.contains(k));
                    let comment = line.trim_start().starts_with("//");
                    if !compat && !comment {
                        failures.push(format!(
                            "{file}:{}: display {ch:?}: {}",
                            line_no + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
    }
    for (name, text) in [
        ("web-map/index.html", include_str!("../web-map/index.html")),
        ("web-map/app.js", include_str!("../web-map/app.js")),
    ] {
        for (line_no, line) in text.lines().enumerate() {
            for ch in ['·', '—'] {
                if line.contains(ch) {
                    let compat = ["replace", "split", "includes", "startsWith"]
                        .iter()
                        .any(|k| line.contains(k));
                    if !compat {
                        failures.push(format!(
                            "{name}:{}: display {ch:?}: {}",
                            line_no + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn guardrail_08_no_centre_aligned_text() {
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        for banned in [
            "centered_and_justified",
            "Layout::top_down(egui::Align::Center)",
            "Layout::top_down(Align::Center)",
            ".halign(egui::Align::Center)",
            ".halign(Align::Center)",
        ] {
            if source.contains(banned) {
                // ui_polish value_box centres its own short value inside
                // its box; that is not centre-aligned panel text.
                if file == "src/ui_polish.rs" && banned.contains("halign") {
                    continue;
                }
                failures.push(format!("{file}: centre-aligned text via {banned}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn guardrail_09_no_raw_tooltips_outside_shared_helper() {
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        if file == "src/ui_polish.rs" {
            continue;
        }
        for banned in [".on_hover_text(", ".on_disabled_hover_text("] {
            if source.contains(banned) {
                failures.push(format!("{file}: raw {banned}, use hover_text_once"));
            }
        }
        // egui truncated labels show their own elided tooltip,
        // duplicating hover_text_once; every .truncate() label must
        // disable it (Button::truncate in tests is exempt by file).
        let truncates = source.matches(".truncate()").count();
        let disabled = source.matches("show_tooltip_when_elided(false)").count();
        if truncates > disabled {
            failures.push(format!(
                "{file}: {truncates} truncated labels, {disabled} elided tooltips disabled"
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn guardrail_10_icon_slot_alignment_and_aspect() {
    // Aspect fit: wide/tall/square centred, never stretched.
    let slot = Rect::from_min_size(
        Pos2::new(10., 20.),
        Vec2::splat(crate::ui_polish::ICON_SLOT),
    );
    for source in [
        Vec2::new(100., 25.),
        Vec2::new(25., 100.),
        Vec2::new(50., 50.),
    ] {
        let fitted = crate::ui_polish::aspect_fit_rect(source, slot);
        assert!(
            (fitted.center() - slot.center()).length() <= 0.01,
            "icon not centred: {fitted:?}"
        );
        assert!(slot.contains_rect(fitted), "icon escapes slot: {fitted:?}");
        let ratio = fitted.width() / fitted.height();
        assert!(
            (ratio - source.x / source.y).abs() < 0.01,
            "icon stretched: {fitted:?}"
        );
    }
    // Text starts at same x with wide, tall, square and missing icons.
    let ctx = egui::Context::default();
    apply_atlas_theme(&ctx, 18.0);
    let textures: Vec<Option<egui::TextureHandle>> = [(64usize, 16usize), (16, 64), (32, 32)]
        .iter()
        .enumerate()
        .map(|(i, (w, h))| {
            Some(ctx.load_texture(
                format!("guardrail-icon-{i}"),
                egui::ColorImage::new([*w, *h], vec![Color32::WHITE; w * h]),
                egui::TextureOptions::LINEAR,
            ))
        })
        .chain([None])
        .collect();
    let mut text_xs = Vec::new();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500., 500.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (i, icon) in textures.iter().enumerate() {
                    crate::ui_polish::selectable_icon_row(
                        ui,
                        false,
                        RichText::new(format!("Row{i}")),
                        &format!("Row{i}"),
                        300.,
                        std::slice::from_ref(icon),
                        crate::ui_polish::ICON_SLOT,
                        None,
                    );
                }
            });
        },
    );
    for shape in &output.shapes {
        if let egui::Shape::Text(t) = &shape.shape
            && t.galley.text().starts_with("Row")
        {
            text_xs.push(t.pos.x);
        }
    }
    assert_eq!(text_xs.len(), 4, "row texts: {text_xs:?}");
    assert!(
        text_xs.iter().all(|x| (*x - text_xs[0]).abs() <= 1.),
        "icon row text x shifts: {text_xs:?}"
    );
}

#[test]
fn guardrail_11_crafting_hierarchy_checkbox_name_right_icon_order() {
    let source = include_str!("crafting.rs");
    assert!(
        !source.contains("category_label"),
        "crafting rows must not show craft origin text"
    );
    let check = source
        .split("\n    fn check_item")
        .nth(1)
        .unwrap()
        .split("fn tree")
        .next()
        .unwrap();
    let checkbox = check.find("checkbox(&mut checked").unwrap();
    let name = check.find("Label::new(text)").unwrap();
    let icon = check.find("self.icon(").unwrap();
    assert!(
        checkbox < name && name < icon,
        "hierarchy order must be checkbox, name, right icon"
    );
    assert!(
        check.contains("centered_row"),
        "hierarchy root must centre on one line"
    );
    assert!(
        check.contains("Layout::right_to_left") && check.contains("ICON_SLOT"),
        "hierarchy icon must use the shared slot at the far right"
    );
}

#[test]
fn legacy_unused_rows_carry_classification_tags() {
    // Removing craft origin text must not remove the classification:
    // legacy crafting rows carry a Legacy tag, and unused rows on
    // the other Show Only Unused screens carry an Unused tag.
    let crafting = include_str!("crafting.rs");
    assert!(
        crafting.contains("classification_badge(ui, \"Legacy\")")
            && crafting.contains("is_legacy_group"),
        "crafting legacy rows must carry a Legacy tag"
    );
    assert!(
        !crafting.contains("category_label"),
        "crafting rows must not restore craft origin text"
    );
    let encyclopedia = include_str!("encyclopedia.rs");
    assert!(
        encyclopedia.contains("selectable_row_tagged")
            && encyclopedia.contains("unused.then_some(\"Unused\")")
            && encyclopedia.contains("classification_badge(ui, \"Unused\")"),
        "encyclopedia unused rows and detail must carry an Unused tag"
    );
    let events = include_str!("events.rs");
    assert!(
        !events.contains("\"Unused\"")
            && !events.contains("Show Only Unused")
            && !events.contains("show_only_unused"),
        "events must show every record with no Unused tag or only-unused filter"
    );
    let planning = include_str!("planning.rs");
    assert!(
        planning.contains("selectable_icon_row_tagged")
            && planning.contains("classification_badge(ui, \"Unused\")"),
        "blueprint unused rows and detail must carry an Unused tag"
    );
    let polish = include_str!("ui_polish.rs");
    assert!(
        polish.contains("pub fn classification_badge")
            && polish.contains("paint_classification_tag"),
        "classification tags must use the one shared badge style"
    );
}

#[test]
fn fuel_list_has_search_ranking_toggle_and_show_unused() {
    let planning = include_str!("planning.rs");
    for required in [
        "Search fuel…",
        "\"Per Slot\"",
        "\"Per Item\"",
        "\"Show Unused\"",
        "fuel_entries(",
        "fuel_aliases",
    ] {
        assert!(planning.contains(required), "fuel list missing {required}");
    }
    assert!(
        !planning.contains("power/slot") && !planning.contains("power/item"),
        "fuel badge must show amount only"
    );
    assert!(
        planning.contains("collapsing_header(") && planning.contains("\"Fuel Ranking – Per Slot\""),
        "fuel ranking must be collapsible"
    );
}

#[test]
fn guardrail_12_rotate_and_remaining_label_formats() {
    assert_eq!(crate::format::times(0), "× 0");
    assert_eq!(crate::format::times(2), "× 2");
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        for banned in ["[Rotate]", "remaining of"] {
            if source.contains(banned) {
                failures.push(format!("{file}: banned label {banned:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    let planner = include_str!("base_planner.rs");
    assert!(
        planner.contains("ui.button(\"Rotate\")"),
        "Rotate button text"
    );
    assert!(
        !planner.contains("Deselect Catalogue Piece"),
        "Escape deselects the catalogue piece, no button"
    );
}

#[test]
fn guardrail_13_thermal_plant_temperature_capped_at_100() {
    let mut failures = Vec::new();
    for (file, source) in production_sources() {
        for (line_no, line) in source.lines().enumerate() {
            let lower = line.to_lowercase();
            if (lower.contains("temperature") || lower.contains("thermal"))
                && (line.contains("..=200")
                    || line.contains("..= 200")
                    || line.contains(".clamp(0.0, 200"))
            {
                failures.push(format!(
                    "{file}:{}: thermal above 100: {}",
                    line_no + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Positive evidence the three surfaces use 100.
    assert!(include_str!("planning.rs").matches("0.0..=100.0").count() >= 2);
    assert!(
        include_str!("base_planner.rs")
            .matches("0.0..=100.0")
            .count()
            >= 2
    );
}

#[test]
fn guardrail_14_base_planning_truncation_integrity_and_full_width_row() {
    let ctx = egui::Context::default();
    apply_atlas_theme(&ctx, 26.0);
    let mut row_rect = Rect::NOTHING;
    let mut box_rect = Rect::NOTHING;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320., 300.))),
            ..Default::default()
        },
        |ctx| {
            egui::SidePanel::left("guardrail-base")
                .exact_width(crate::ui_polish::LIST_SIDEBAR.min)
                .show(ctx, |ui| {
                    let (_, response) = crate::ui_polish::selectable_frame_response(
                        ui,
                        true,
                        crate::ui_polish::ROW_FILL(),
                        crate::ui_polish::SPACE_XS,
                        |ui| {
                            ui.horizontal(|ui| {
                                let box_w = crate::ui_polish::value_box_width(ui, "-2.00");
                                let name_w =
                                    (ui.available_width() - box_w - ui.spacing().item_spacing.x)
                                        .max(24.);
                                ui.add_sized(
                                    [name_w, crate::ui_polish::row_height(ui)],
                                    egui::Label::new(
                                        "Multipurpose room glass dome with a very long name",
                                    )
                                    .truncate(),
                                );
                                box_rect = crate::ui_polish::value_box(
                                    ui,
                                    "-2.00",
                                    crate::ui_polish::RED(),
                                    "Integrity",
                                    box_w,
                                )
                                .rect;
                            });
                        },
                    );
                    row_rect = response.rect;
                });
        },
    );
    assert!(
        row_rect.width() >= crate::ui_polish::LIST_SIDEBAR.min - 20.,
        "row does not span panel: {row_rect:?}"
    );
    assert!(
        box_rect.right() <= row_rect.right() + 1.,
        "integrity escapes row: {box_rect:?} vs {row_rect:?}"
    );
    assert!(
        box_rect.height() < 40.,
        "integrity wrapped tall: {box_rect:?}"
    );
    let texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    // egui keeps the full string in the galley; truncation is the
    // painted width staying inside the name slot beside the box.
    let name_shape = output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("Multipurpose") => Some(t),
            _ => None,
        })
        .unwrap();
    assert!(
        name_shape.pos.x + name_shape.galley.size().x <= box_rect.left() + 1.,
        "name paints over integrity box: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "-2.00"),
        "integrity not one line: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "-" || t == "2" || t == ".00"),
        "integrity wrapped vertically: {texts:?}"
    );
}

#[test]
fn tools_split_panels_are_resizable_and_auto_fit_once() {
    // Every Tools list/detail split goes through the shared
    // resizable panel; fixed-fraction widths are banned there.
    let mut panels = 0;
    for file in [
        "src/companion/commands.rs",
        "src/companion/food.rs",
        "src/companion/timeline.rs",
        "src/planning.rs",
    ] {
        let source =
            std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file))
                .unwrap();
        assert!(
            !source.contains("list_split_width") && !source.contains("food_list_width"),
            "{file}: fixed-fraction Tools panel width remains"
        );
        panels += source.matches("resizable_split_panel").count();
    }
    // Food, Garden (one call, two ids), Blueprints, Fuel,
    // Progression and Commands.
    assert!(panels >= 5, "only {panels} Tools split panels wired");

    // Behaviour: seeds from the auto-fit width, ignores later
    // auto-fit changes, drags narrower and stays there.
    let ctx = egui::Context::default();
    apply_atlas_theme(&ctx, 18.0);
    ctx.style_mut(|s| s.animation_time = 0.0);
    let left_width = std::cell::Cell::new(0.0);
    let left_right = std::cell::Cell::new(0.0);
    let left_spacing = std::cell::Cell::new(Vec2::ZERO);
    let run = |ctx: &egui::Context, auto_fit: f32, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 400.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui_polish::resizable_split_panel(
                        ui,
                        "guardrail-tools-split",
                        auto_fit,
                        |ui, side| {
                            if side == crate::ui_polish::SplitSide::Left {
                                left_width.set(ui.available_width());
                                left_right.set(ui.max_rect().right());
                                left_spacing.set(ui.spacing().item_spacing);
                                ui.label("Creepvine seed cluster");
                            } else {
                                ui.label("Detail");
                            }
                        },
                    );
                });
            },
        );
    };
    run(&ctx, 420.0, vec![]);
    assert_eq!(
        left_spacing.get(),
        crate::ui_polish::ITEM_SPACING,
        "split pane content lost standard toolbar spacing"
    );
    assert!(
        (left_width.get() - 420.0).abs() <= 1.0,
        "seed {}",
        left_width.get()
    );
    run(&ctx, 240.0, vec![]);
    assert!(
        (left_width.get() - 420.0).abs() <= 1.0,
        "auto-fit change resized panel: {}",
        left_width.get()
    );
    // Drag the separator (at x = panel margin + 420 + 4) left.
    let start = Pos2::new(left_right.get() + 4.0, 200.0);
    let press = vec![
        egui::Event::PointerMoved(start),
        egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
    ];
    run(&ctx, 420.0, press);
    run(
        &ctx,
        420.0,
        vec![egui::Event::PointerMoved(Pos2::new(start.x - 120.0, 200.0))],
    );
    run(
        &ctx,
        420.0,
        vec![egui::Event::PointerButton {
            pos: Pos2::new(start.x - 120.0, 200.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    run(&ctx, 420.0, vec![]);
    assert!(
        left_width.get() < 380.0 && left_width.get() >= crate::ui_polish::LIST_SIDEBAR.min,
        "drag did not stick: {}",
        left_width.get()
    );
    let dragged = left_width.get();
    run(&ctx, 600.0, vec![]);
    assert!(
        (left_width.get() - dragged).abs() <= 1.0,
        "panel snapped back after drag: {} vs {dragged}",
        left_width.get()
    );
}
#[test]
fn base_model_export_is_available_for_planned_and_saved_bases() {
    let planner = include_str!("base_planner.rs");
    let saves = include_str!("base_planner_saves.rs");
    let companion = include_str!("companion.rs");
    let sharing = include_str!("companion/sharing.rs");
    assert!(planner.contains("BaseIcon::Export3d"));
    assert!(saves.matches("\"Export 3D\"").count() >= 2);
    assert!(companion.contains("\"Export 3D\""));
    assert!(sharing.matches("\"Export 3D\"").count() >= 2);
    assert!(include_str!("dialogs.rs").contains("SaveModel"));
    assert!(include_str!("map3d/base_export.rs").contains("write_glb"));
}

#[test]
fn resizable_dialog_scroll_content_does_not_resize_window() {
    // A scroll area inside a resizable dialog must fill the size
    // the user set (auto_shrink off); reporting full content
    // height grows the window frame by frame to the screen.
    for (source, id) in [
        (include_str!("companion/sites.rs"), "add-materials-list"),
        (include_str!("app.rs"), "depth-map-settings"),
        (include_str!("encyclopedia.rs"), "encyclopedia-image"),
        (include_str!("debug_resources.rs"), "resource-monitor"),
        (include_str!("map3d/export.rs"), "map-png-export"),
        (include_str!("map3d/export.rs"), "png-export-queue-window"),
    ] {
        let needle = format!("id_salt(\"{id}\")");
        let index = source
            .find(&needle)
            .unwrap_or_else(|| panic!("{id} scroll area"));
        let window = &source[index..source.len().min(index + 220)];
        assert!(
            window.contains("auto_shrink([false, false])"),
            "{id}: dialog scroll area without auto_shrink([false, false])"
        );
    }
}
