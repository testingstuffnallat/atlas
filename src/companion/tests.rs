use super::*;
fn fixture() -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "atlas-tools-ui-{}-{stamp}-{id}",
        std::process::id()
    ));
    std::fs::create_dir_all(&path).unwrap();
    let write =
        |name: &str, value: Value| std::fs::write(path.join(name), value.to_string()).unwrap();
    write(
        "field-guide.json",
        serde_json::json!({"schema_version":1,"foods":[{"tech":"Food","name":"Test food","food":20,"water":5,"plant_tech":null,"decomposes":true,"decay_rate":0.01},{"tech":"Seed","name":"Test seed","growth_seconds":120,"land":true,"plant_tech":"Plant"}],"resources":[{"tech":"Seed","name":"Test seed","category":"grow","rule":"Can be planted.","statistics":{"growth_seconds":120}}],"survival":{"food_per_second":0.04,"water_per_second":0.06,"decay_floor":-25}}),
    );
    write(
        "planning.json",
        serde_json::json!({"schema_version":1,"tech_ids":{"Part":1},"names":{"Part":"Test part"},"blueprints":{"Part":[{"kind":"scan","tech":"Fragment","count":2,"seconds":4}]}}),
    );
    write(
        "encyclopedia.json",
        serde_json::json!({"entries":[{"id":"one","title":"Recorded entry","category":["Life"]},{"id":"two","title":"Missing entry","category":["Life"]}]}),
    );
    write(
        "encyclopedia-details.json",
        serde_json::json!({"entries":{"one":{"acquisition":[{"method":"Default"}]},"two":{"acquisition":[{"method":"Scanning"}]}}}),
    );
    write(
        "recipes.json",
        serde_json::json!([{"tech_type":"Part","ingredients":[{"item":"raw","quantity":1}]}]),
    );
    write(
        "events.json",
        serde_json::json!({"events":[{"id":"A","title":"Repair pod","category":"Story","conditions":[],"effects":[]},{"id":"B","title":"Rescue call","category":"Radio","conditions":["All prerequisite story goals completed: A. Then schedule after 50 game-time seconds."],"effects":["Radio goal: B. Playback goal: OnPlayB."]}]}),
    );
    write(
        "overlay-sites.json",
        serde_json::json!({"sites":[{"id":"box","kind":"DataBox","name":"Test data box","position_xyz":[0,-50,0]}]}),
    );
    path
}
fn frame(
    d: &mut Dashboard,
    ctx: &egui::Context,
    path: &Path,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, Option<Action>) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        d.cache.get(path, ctx);
        let rules = crate::planning::load_state(path, ctx);
        if d.cache.ready && !d.cache.loading && rules.ready && !rules.loading {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let save = serde_json::json!({"folder":"test slot","encyclopedia":["one"],"completed_goals":["A"],"known_tech":[]});
    let mut action = None;
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(1400., 950.),
            )),
            events,
            time: Some(ctx.input(|i| i.time) + 1.0 / 60.0),
            ..Default::default()
        },
        |ctx| {
            d.sidebar(ctx);
            action = d.ui(
                ctx,
                path,
                Some(&save),
                None,
                Some(ShareInput { base: Value::Null }),
            );
        },
    );
    (out, action)
}
fn position(out: &egui::FullOutput, label: &str) -> Pos2 {
    out.shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == label => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing {label}"))
}
fn click(d: &mut Dashboard, ctx: &egui::Context, path: &Path, pos: Pos2) -> Option<Action> {
    frame(
        d,
        ctx,
        path,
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
        d,
        ctx,
        path,
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    )
    .1
}
#[test]
fn navigation_and_food_views_are_interactive() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    d.farm.packed.insert("Food".into(), 2);
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Garden");
    click(&mut d, &ctx, &root, p);
    assert_eq!(d.food_mode, 1);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    position(&out, "Harvest Plan");
    d.garden_hours = 12.;
    d.farm.hours = 2.;
    let p = position(&out, "Food");
    click(&mut d, &ctx, &root, p);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    assert!(d.view == View::Food);
    assert_eq!(d.food_mode, 0);
    assert_eq!(d.garden_hours, 12.);
    assert_eq!(d.farm.hours, 2.);
    position(&out, "Base Locations");
    position(&out, "Renewables");
    position(&out, "Base sharing");
    let p = position(&out, "Completion");
    click(&mut d, &ctx, &root, p);
    assert!(d.view == View::Completion);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn completion_marks_and_single_file_preview_do_not_apply_the_plan() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    d.view = View::Completion;
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Data Boxes");
    click(&mut d, &ctx, &root, p);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let title = position(&out, "Test data box");
    let title_left = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Test data box" => Some(t.pos.x),
            _ => None,
        })
        .unwrap();
    click(&mut d, &ctx, &root, Pos2::new(title_left - 15., title.y));
    assert!(d.manual.contains("test slot|site:box"));
    assert!(root.join("completion.json").is_file());
    let mut plan = SharedPlan::empty("Shared test".into());
    plan.base = Some(serde_json::json!({"placements":[{"tech":"BaseRoom","position":[0,0,0]}]}));
    let file = root.join("test.atlasplan");
    std::fs::write(&file, plan.encode().unwrap()).unwrap();
    d.view = View::Sharing;
    d.share_path = file.display().to_string();
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Load Plan File");
    assert!(click(&mut d, &ctx, &root, p).is_none());
    assert_eq!(d.shared.as_ref().unwrap().name, "Shared test");
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Add to current base plan");
    assert!(matches!(
        click(&mut d, &ctx, &root, p),
        Some(Action::Base { replace: false, .. })
    ));
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn all_tool_views_render_and_empty_data_has_an_import_action() {
    let root = fixture();
    let ctx = egui::Context::default();
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    for view in [
        View::Food,
        View::Garden,
        View::Completion,
        View::Sites,
        View::Timeline,
        View::Resources,
        View::SaveBases,
        View::Sharing,
    ] {
        d.view = view;
        let _ = frame(&mut d, &ctx, &root, vec![]);
    }
    std::fs::remove_file(root.join("field-guide.json")).unwrap();
    d.cache = Default::default();
    d.view = View::Food;
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Import data…");
    assert!(matches!(
        click(&mut d, &ctx, &root, p),
        Some(Action::Import("field-guide"))
    ));
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn tools_sidebar_is_fixed_width_and_entries_fit() {
    fn draw(d: &mut Dashboard, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1400., 950.),
                )),
                time: Some(ctx.input(|i| i.time) + 1. / 60.),
                events,
                ..Default::default()
            },
            |ctx| {
                d.sidebar(ctx);
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.label("central");
                });
            },
        )
    }
    fn panel_width(ctx: &egui::Context) -> f32 {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new("planning_navigation"))
            .unwrap()
            .rect
            .width()
    }
    fn drag(d: &mut Dashboard, ctx: &egui::Context, from: Pos2, to: Pos2) {
        draw(d, ctx, vec![egui::Event::PointerMoved(from)]);
        draw(
            d,
            ctx,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        draw(d, ctx, vec![egui::Event::PointerMoved(to)]);
        draw(
            d,
            ctx,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        draw(d, ctx, vec![]);
    }
    for size in [18.0_f32, 26.0] {
        let ctx = egui::Context::default();
        ctx.style_mut(|s| s.animation_time = 0.);
        crate::apply_atlas_theme(&ctx, size);
        // A width dragged out under the old resizable panel must be
        // ignored, not restored.
        ctx.data_mut(|data| {
            data.insert_persisted(
                egui::Id::new("planning_navigation"),
                egui::containers::panel::PanelState {
                    rect: egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(280., 950.)),
                },
            );
        });
        let mut d = Dashboard::default();
        draw(&mut d, &ctx, vec![]);
        draw(&mut d, &ctx, vec![]);
        assert_eq!(
            panel_width(&ctx),
            crate::ui_polish::NAV_SIDEBAR_WIDTH,
            "stored width restored at {size}pt"
        );
        // Dragging the right edge either way changes nothing.
        let edge = Pos2::new(crate::ui_polish::NAV_SIDEBAR_WIDTH, 200.);
        drag(&mut d, &ctx, edge, Pos2::new(280., 200.));
        assert_eq!(panel_width(&ctx), crate::ui_polish::NAV_SIDEBAR_WIDTH);
        drag(&mut d, &ctx, edge, Pos2::new(140., 200.));
        assert_eq!(panel_width(&ctx), crate::ui_polish::NAV_SIDEBAR_WIDTH);
        // Every group and entry is present on one line inside the
        // panel. Nothing truncates at the default size (no ellipsis
        // glyph); at the largest size rows truncate to one line
        // instead of wrapping as they used to.
        let out = draw(&mut d, &ctx, vec![]);
        let mut bottom = 0.0_f32;
        for title in [
            "Plan",
            "Discover",
            "Library",
            "Food",
            "Garden",
            "Base Locations",
            "Blueprints",
            "Reactor Fuel",
            "Completion",
            "Progression",
            "Renewables",
            "Saved Bases",
            "Base sharing",
        ] {
            let (pos, galley_size, truncated) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text == title => Some((
                        t.pos,
                        t.galley.size(),
                        t.galley
                            .rows
                            .iter()
                            .flat_map(|row| row.glyphs.iter())
                            .any(|glyph| glyph.chr == '\u{2026}'),
                    )),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {title} at {size}pt"));
            assert!(
                galley_size.y <= size * 1.3,
                "{title} wrapped at {size}pt: {galley_size:?}"
            );
            assert!(
                pos.x + galley_size.x <= crate::ui_polish::NAV_SIDEBAR_WIDTH,
                "{title} escapes the panel at {size}pt"
            );
            assert!(
                size > 18.0 || !truncated,
                "{title} truncated at the default size"
            );
            bottom = bottom.max(pos.y + galley_size.y);
        }
        if size == 18.0 {
            // Slimmer than the old 32pt-scaled rows in resizable
            // sections, which ended near y=572 at this size.
            assert!(bottom < 440., "nav still clunky: ends at {bottom}");
            // The selected entry (Food by default) keeps its fill.
            let food = position(&out, "Food");
            assert!(
                out.shapes.iter().any(|s| match &s.shape {
                    egui::Shape::Rect(r) => {
                        r.fill == crate::ui_polish::SELECTED_FILL && r.rect.contains(food)
                    }
                    _ => false,
                }),
                "selected entry has no selection fill"
            );
        }
    }
}
