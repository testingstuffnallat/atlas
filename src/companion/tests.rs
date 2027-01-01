use super::*;
#[test]
fn saved_bases_view_is_capability_filtered() {
    let sn = crate::game_profile::Game::Subnautica.capabilities();
    let bz = crate::game_profile::Game::BelowZero.capabilities();
    assert!(View::SaveBases.available(sn));
    assert!(!View::SaveBases.available(bz));
    // Sharing works from plan files in both games.
    assert!(View::Sharing.available(bz));
}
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
        "food-rules.json",
        serde_json::json!({"schema_version":1,"foods":[{"tech":"Food","name":"Test food","food":20,"water":5,"plant_tech":null,"decomposes":true,"decay_rate":0.01},{"tech":"Seed","name":"Test seed","growth_seconds":120,"land":true,"plant_tech":"Plant"}],"survival":{"food_per_second":0.04,"water_per_second":0.06,"decay_floor":-25}}),
    );
    write(
        "garden-rules.json",
        serde_json::json!({"schema_version":1,"foods":[{"tech":"Seed","name":"Test seed","growth_seconds":120,"land":true,"plant_tech":"Plant"}],"resources":[{"tech":"Seed","name":"Test seed","category":"grow","rule":"Can be planted.","statistics":{"growth_seconds":120}}]}),
    );
    write(
        "renewable-rules.json",
        serde_json::json!({"schema_version":1,"resources":[{"tech":"Seed","name":"Test seed","category":"grow","rule":"Can be planted.","statistics":{"growth_seconds":120}}]}),
    );
    write(
        "blueprint-rules.json",
        serde_json::json!({"schema_version":1,"tech_ids":{"Part":1},"names":{"Part":"Test part"},"blueprints":{"Part":[{"kind":"scan","tech":"Fragment","count":2,"seconds":4}]}}),
    );
    write(
        "encyclopedia.json",
        serde_json::json!({"entries":[{"id":"one","title":"Recorded entry","category":["Life"]},{"id":"two","title":"Missing entry","category":["Life"]}]}),
    );
    write(
        "encyclopedia-acquisition.json",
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
        serde_json::json!({"sites":[{"id":"box","kind":"DataBox","name":"Test Data Box","position_xyz":[0,-50,0]}]}),
    );
    path
}
fn frame(
    d: &mut Dashboard,
    ctx: &egui::Context,
    path: &Path,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, Option<Action>) {
    frame_sized(d, ctx, path, events, egui::vec2(1400., 950.))
}
fn frame_sized(
    d: &mut Dashboard,
    ctx: &egui::Context,
    path: &Path,
    events: Vec<egui::Event>,
    size: egui::Vec2,
) -> (egui::FullOutput, Option<Action>) {
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_secs(30);
    loop {
        d.cache.get(path, ctx);
        let rules = crate::planning::load_state(path, ctx);
        if d.cache.ready && !d.cache.loading && rules.ready && !rules.loading {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "companion fixture {} did not load after {:?}: cache ready={} loading={}, rules ready={} loading={}",
            path.display(),
            started.elapsed(),
            d.cache.ready,
            d.cache.loading,
            rules.ready,
            rules.loading
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let save = serde_json::json!({"folder":"test slot","encyclopedia":["one"],"completed_goals":["A"],"known_tech":[]});
    let mut action = None;
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, size)),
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
                false,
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
    position(&out, "Base Sharing");
    let p = position(&out, "Completion");
    click(&mut d, &ctx, &root, p);
    assert!(d.view == View::Completion);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn food_groups_collapse_and_reopen_from_their_header() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    d.food_closed.insert("0|Snacks and Rations".into());
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    // Group headers append the count: "Other Food (1)".
    let header = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text.starts_with("Other Food (") => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .expect("Missing Other Food group header");
    assert!(
        !out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "Test food"
        )),
        "closed group still shows its items"
    );
    click(&mut d, &ctx, &root, header);
    assert!(d.food_closed.is_empty());
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    position(&out, "Test food");
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn renewables_items_start_collapsed_and_expand_from_their_header() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    d.view = View::Resources;
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    // Header (icon slot, name, badges, Find on Map) shows;
    // the body rule stays hidden until the item is expanded.
    let header = position(&out, "Test seed");
    position(&out, "Grow");
    position(&out, "Find on Map");
    assert!(
        !out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.text() == "Can be planted."
        )),
        "collapsed renewables item still shows its body"
    );
    assert!(d.resource_open_items.is_empty());
    click(&mut d, &ctx, &root, header);
    assert!(d.resource_open_items.contains("Seed"));
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    position(&out, "Can be planted.");
    // The badge lives in the header only, not repeated in
    // the expanded body.
    assert_eq!(
        out.shapes
            .iter()
            .filter(|s| matches!(
                &s.shape,
                egui::Shape::Text(t) if t.galley.text() == "Grow"
            ))
            .count(),
        1,
        "expanded renewables item repeats its header badge in the body"
    );
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn completion_marks_and_single_file_preview_do_not_apply_the_plan() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        visited_path: root.join("visited.json"),
        ..Default::default()
    };
    d.view = View::Completion;
    frame(&mut d, &ctx, &root, vec![]);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Data Boxes");
    click(&mut d, &ctx, &root, p);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let title = position(&out, "Test Data Box");
    let title_left = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Test Data Box" => Some(t.pos.x),
            _ => None,
        })
        .unwrap();
    click(&mut d, &ctx, &root, Pos2::new(title_left - 15., title.y));
    // Data Box checkmarks live in the shared Map visited store,
    // not the per-save manual set.
    assert!(!d.manual.contains("test slot|site:box"));
    assert!(
        d.visited_fallback
            .as_ref()
            .is_some_and(|visited| visited.contains("site:box"))
    );
    assert!(root.join("visited.json").is_file());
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
    // Two "Add to Plan" labels: the mode selectable, then the
    // button below it. Click the button (lowest).
    let p = out
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text == "Add to Plan" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .expect("Missing Add to Plan button");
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
        progression_enabled: true,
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
    std::fs::remove_file(root.join("food-rules.json")).unwrap();
    d.cache = Default::default();
    d.view = View::Food;
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    let p = position(&out, "Import Data");
    assert!(matches!(
        click(&mut d, &ctx, &root, p),
        Some(Action::Import("food-rules"))
    ));
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn progression_is_hidden_until_enabled() {
    let root = fixture();
    let ctx = egui::Context::default();
    ctx.style_mut(|s| s.animation_time = 0.);
    let mut d = Dashboard {
        manual_path: root.join("completion.json"),
        ..Default::default()
    };
    assert!(!d.progression_enabled);
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    assert!(
        !out.shapes.iter().any(|s| matches!(
            &s.shape,
            egui::Shape::Text(t) if t.galley.job.text == "Progression"
        )),
        "Progression shown while gated off"
    );
    // A cross-link or stale view never renders the hidden tool.
    d.select_event("A".into());
    assert!(d.view == View::Completion);
    d.view = View::Timeline;
    frame(&mut d, &ctx, &root, vec![]);
    assert!(d.view == View::Completion);
    // Enabled, the sidebar entry and cross-link both work.
    d.progression_enabled = true;
    let (out, _) = frame(&mut d, &ctx, &root, vec![]);
    position(&out, "Progression");
    d.select_event("A".into());
    assert!(d.view == View::Timeline);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn tools_sidebar_is_resizable_auto_fit_and_entries_fit() {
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
        // Progression is gated off by default; this layout test
        // enables it so every sidebar entry is measured.
        let mut d = Dashboard {
            progression_enabled: true,
            ..Default::default()
        };
        draw(&mut d, &ctx, vec![]);
        draw(&mut d, &ctx, vec![]);
        let auto_fit = panel_width(&ctx);
        assert!(
            (crate::ui_polish::NAV_SIDEBAR.min..=crate::ui_polish::NAV_SIDEBAR.max)
                .contains(&auto_fit),
            "auto-fit width {auto_fit} outside the sidebar range at {size}pt"
        );
        // The panel is resizable: dragging its right edge wider
        // widens it, and the width then stays where it was left.
        let edge = Pos2::new(auto_fit, 200.);
        drag(&mut d, &ctx, edge, Pos2::new(300., 200.));
        let dragged = panel_width(&ctx);
        assert!(
            dragged > auto_fit + 40.,
            "drag did not widen the sidebar: {auto_fit} -> {dragged} at {size}pt"
        );
        // Every group and entry is present inside the panel. Long
        // entries wrap by default instead of truncating.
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
            "Power Generation",
            "Completion",
            "Progression",
            "Renewables",
            "Saved Bases",
            "Base Sharing",
        ] {
            let (pos, galley_size, truncated) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.job.text.replace('\n', " ") == title => {
                        Some((
                            t.pos,
                            t.galley.size(),
                            t.galley
                                .rows
                                .iter()
                                .flat_map(|row| row.glyphs.iter())
                                .any(|glyph| glyph.chr == '\u{2026}'),
                        ))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {title} at {size}pt"));
            assert!(
                galley_size.y <= size * 2.6,
                "{title} wrapped too far at {size}pt: {galley_size:?}"
            );
            assert!(
                pos.x + galley_size.x <= panel_width(&ctx),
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
            assert!(bottom < 470., "nav still clunky: ends at {bottom}");
            // The selected entry (Food by default) keeps its fill.
            let food = position(&out, "Food");
            assert!(
                out.shapes.iter().any(|s| match &s.shape {
                    egui::Shape::Rect(r) => {
                        r.fill == crate::ui_polish::SELECTED_FILL() && r.rect.contains(food)
                    }
                    _ => false,
                }),
                "selected entry has no selection fill"
            );
        }
    }
}

#[test]
fn food_and_garden_lists_fill_height_and_scroll_to_last_item() {
    let root = fixture();
    // Sixty long-named items in both modes, so the list must scroll
    // and names must wrap instead of widening the pane.
    let foods: Vec<Value> = (0..60)
        .map(|i| {
            serde_json::json!({
                "tech": format!("Food{i}"),
                "name": format!("Very long food item name number {i} that truncates"),
                "food": 20, "water": 5, "growth_seconds": 5400,
                "land": i % 2 == 0, "water_crop": i % 2 == 1,
                "decomposes": true, "decay_rate": 0.01
            })
        })
        .collect();
    std::fs::write(
        root.join("food-rules.json"),
        serde_json::json!({"schema_version":1,"foods":foods.clone(),"resources":[],
            "survival":{"food_per_second":0.04,"water_per_second":0.06,"decay_floor":-25}})
        .to_string(),
    )
    .unwrap();
    // Garden lists the same sixty crops; no fixture extra item.
    std::fs::write(
        root.join("garden-rules.json"),
        serde_json::json!({"schema_version":1,"foods":foods,"resources":[]}).to_string(),
    )
    .unwrap();
    std::fs::write(
        root.join("renewable-rules.json"),
        serde_json::json!({"schema_version":1,"resources":[]}).to_string(),
    )
    .unwrap();
    for (size, text_size) in [
        (egui::vec2(1400., 950.), 18.0_f32),
        (egui::vec2(900., 520.), 26.0),
    ] {
        for view in [View::Food, View::Garden] {
            let ctx = egui::Context::default();
            ctx.style_mut(|s| s.animation_time = 0.);
            crate::apply_atlas_theme(&ctx, text_size);
            let mut d = Dashboard {
                manual_path: root.join("completion.json"),
                ..Default::default()
            };
            d.view = view;
            frame_sized(&mut d, &ctx, &root, vec![], size);
            let (out, _) = frame_sized(&mut d, &ctx, &root, vec![], size);
            // Nothing paints past the window width.
            for shape in &out.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    assert!(
                        t.pos.x + t.galley.size().x <= size.x + 1.0,
                        "{:?} escapes {size:?} at {text_size}pt",
                        t.galley.text()
                    );
                }
            }
            // Cards stride evenly and the visible list reaches the
            // bottom of the window instead of cutting off above it.
            let mut cards: Vec<egui::Rect> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if (r.fill == crate::ui_polish::CARD_FILL()
                            || r.fill == crate::ui_polish::SELECTED_FILL())
                            && r.rect.width() > 300.0
                            && r.rect.width() < size.x * 0.75
                            && r.rect.left() > 200.0
                            && r.rect.left() < 400.0
                            && r.rect.height() < 420.0 =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            cards.sort_by(|a, b| a.top().total_cmp(&b.top()));
            cards.dedup_by(|a, b| (a.top() - b.top()).abs() < 1.0);
            assert!(cards.len() >= 2, "only {} cards at {size:?}", cards.len());
            let stride = cards
                .windows(2)
                .map(|pair| pair[1].top() - pair[0].top())
                .fold(f32::INFINITY, f32::min);
            for pair in cards.windows(2) {
                // Wrapped names make card heights variable. The next
                // card starts after this card plus spacing, with an
                // extra group-header row allowed between groups.
                let gap = pair[1].top() - pair[0].top();
                let direct = pair[0].height() + crate::ui_polish::ITEM_SPACING.y;
                assert!(
                    gap + 1.0 >= direct && gap <= direct + stride + 1.0,
                    "uneven card stride at {size:?} {text_size}pt: {cards:?}"
                );
            }
            let last_bottom = cards.last().unwrap().bottom();
            assert!(
                last_bottom > size.y - stride,
                "list cut off above the bottom at {size:?} {text_size}pt: \
                 last card bottom {last_bottom}, window height {}",
                size.y
            );
            // Clicking a card name still selects it inside the
            // exact-height row.
            let name_pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley.text().replace('\n', " ")
                            == "Very long food item name number 0 that truncates" =>
                    {
                        Some(t.pos + egui::vec2(10., 5.))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    panic!(
                        "second card name; texts: {:?}",
                        out.shapes
                            .iter()
                            .filter_map(|s| match &s.shape {
                                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    )
                });
            for pressed in [true, false] {
                frame_sized(
                    &mut d,
                    &ctx,
                    &root,
                    vec![
                        egui::Event::PointerMoved(name_pos),
                        egui::Event::PointerButton {
                            pos: name_pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    size,
                );
            }
            assert_eq!(d.selected, "Food0", "card click at {size:?} {text_size}pt");
            // Scroll to the end: the final item is reachable and its
            // card sits at the bottom with no blank band below it.
            let hover = Pos2::new(cards[0].center().x, size.y * 0.6);
            let mut out = out;
            // Taller wrapped cards at large text need more wheel
            // travel to reach the end of the virtualised list.
            for _ in 0..16 {
                out = frame_sized(
                    &mut d,
                    &ctx,
                    &root,
                    vec![
                        egui::Event::PointerMoved(hover),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0., -4000.),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    size,
                )
                .0;
            }
            let last_name = "Very long food item name number 9 that truncates";
            let last_pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley
                            .text()
                            .replace('\n', " ")
                            .starts_with("Very long food item name number 9 ") =>
                    {
                        Some(t.pos)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    panic!(
                        "last item {last_name} not reachable at {size:?} {text_size}pt texts: {:?}",
                        out.shapes
                            .iter()
                            .filter_map(|s| match &s.shape {
                                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                    )
                });
            assert!(
                last_pos.y > size.y - stride * 2.0 && last_pos.y < size.y,
                "last item at y={} in window height {} at {size:?} {text_size}pt",
                last_pos.y,
                size.y
            );
        }
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn unreadable_saved_base_shows_unavailable_metrics_not_zeroes() {
    let unreadable = serde_json::json!({
        "name": "Base 1",
        "plan": null,
        "world_origin": null,
        "warnings": ["Atlas could not read this saved base."]
    });
    assert_eq!(
        saved_base_metrics(
            &unreadable,
            &crate::base_planner_rules::PieceCatalog::default()
        ),
        [
            ("Base Pieces", "–".into()),
            ("Interiors", "–".into()),
            ("Free-standing", "–".into()),
            ("Depth", "–".into()),
        ]
    );

    let empty = serde_json::json!({
        "name": "Base 1",
        "plan": {"placements": [], "attachments": [], "depth": 0.0},
        "world_origin": [0.0, 0.0, 0.0],
        "warnings": []
    });
    assert_eq!(
        saved_base_metrics(&empty, &crate::base_planner_rules::PieceCatalog::default()),
        [
            ("Base Pieces", "0".into()),
            ("Interiors", "0".into()),
            ("Free-standing", "0".into()),
            ("Depth", "0 m".into()),
        ]
    );

    // Exterior free-standing pieces and hatches are not interiors;
    // unknown tech is not assumed interior either.
    use crate::base_planner_rules::{Piece, PieceCatalog};
    let catalogue = PieceCatalog::from(vec![
        Piece {
            tech: "Fabricator".into(),
            kind: "module".into(),
            ..Default::default()
        },
        Piece {
            tech: "SolarPanel".into(),
            kind: "exterior".into(),
            ..Default::default()
        },
        Piece {
            tech: "BaseHatch".into(),
            occupancy: "wall".into(),
            ..Default::default()
        },
    ]);
    let mixed = serde_json::json!({
        "name": "Base 2",
        "plan": {
            "placements": [{"tech": "BaseRoom"}],
            "attachments": [{"tech": "Fabricator"}, {"tech": "BaseHatch"}],
            "free_placements": [
                {"tech": "SolarPanel"},
                {"tech": "Fabricator"},
                {"tech": "UnknownModdedPiece"}
            ],
            "depth": 42.0
        },
        "world_origin": [0.0, -42.0, 0.0],
        "warnings": []
    });
    assert_eq!(
        saved_base_metrics(&mixed, &catalogue),
        [
            ("Base Pieces", "1".into()),
            ("Interiors", "2".into()),
            ("Free-standing", "3".into()),
            ("Depth", "42 m".into()),
        ]
    );

    let ctx = egui::Context::default();
    ctx.style_mut(|style| style.animation_time = 0.);
    let mut dashboard = Dashboard::default();
    let save = serde_json::json!({"base_plans": [unreadable]});
    let mut action = None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(900., 700.),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let ctx = ui.ctx().clone();
                dashboard.saved_bases_ui(ui, &ctx, Path::new("."), Some(&save), &mut action);
            });
        },
    );
    let texts = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(texts.iter().filter(|text| text.as_str() == "–").count(), 4);
    assert!(!texts.iter().any(|text| text == "0" || text == "0 m"));
    assert!(texts.iter().any(|text| text == "Warnings (1)"));
    assert!(action.is_none());
}
#[test]
fn renewables_finite_totals_are_visible_by_default() {
    assert!(Dashboard::default().resource_filter.is_empty());
    assert_eq!(
        finite_total_label(false, true, Some(12)),
        "12 in world, does not respawn"
    );
    assert_eq!(
        finite_total_label(true, false, Some(0)),
        "No fixed placements in imported map data, renewable routes listed below"
    );
    assert_eq!(
        finite_total_label(false, false, None),
        "World count unavailable, renewal unknown"
    );
}
