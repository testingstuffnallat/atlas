#[test]
fn load_priority_prefers_visible_chunks_then_camera_centre_and_reorders() {
    let mut priority = LoadPriority {
        focus: [0.; 3],
        radius: 100.,
        top_down: true,
        matrix: None,
    };
    let near = [-10., -10., -10., 10., 10., 10.];
    let far = [500., -10., 500., 510., 10., 510.];
    assert!(priority.rank(near) < priority.rank(far));
    priority.focus = [505., 0., 505.];
    assert!(priority.rank(far) < priority.rank(near));
    priority.matrix = Some([
        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
    ]);
    assert!(priority.visible([-0.5, -0.5, -0.5, 0.5, 0.5, 0.5]));
    assert!(!priority.visible([2., 2., 2., 3., 3., 3.]));
    assert!(
        priority.visible([-2., -0.5, -0.5, 2., 0.5, 0.5]),
        "Crossing chunks must not be culled by their centres"
    );
}
#[test]
fn top_view_matches_2d_north_up_and_east_right() {
    let camera = Camera {
        target: [0.; 3],
        yaw: std::f32::consts::PI,
        pitch: 1.5,
        distance: 1000.,
        ..Default::default()
    };
    let matrix = camera.matrix(1.);
    let project = |p: [f32; 3]| {
        let v = [p[0], p[1], p[2], 1.];
        let clip: [f32; 4] =
            std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * v[c]).sum());
        [clip[0] / clip[3], clip[1] / clip[3]]
    };
    let origin = project([0.; 3]);
    assert!(
        project([100., 0., 0.])[0] > origin[0],
        "+X east must be on the right"
    );
    assert!(
        project([0., 0., 100.])[1] > origin[1],
        "+Z north must be above the origin"
    );
    assert!(project([0., 0., -100.])[1] < origin[1]);
}
#[test]
fn authored_binary_uvs_preserve_duplicate_face_batches() {
    let root = std::env::temp_dir().join(format!("atlas-authored-uv-{}", std::process::id()));
    std::fs::create_dir_all(root.join("textures")).unwrap();
    let path = root.join("duplicate.bin");
    let mut bytes = b"ATLAS3D1".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(6u32.to_le_bytes());
    for v in [0f32, 0., 0., 1., 0., 1.] {
        bytes.extend(v.to_le_bytes());
    }
    for p in [[0f32, 0., 0.], [1., 0., 0.], [0., 0., 1.]] {
        for v in p.into_iter().chain([0., 1., 0.]) {
            bytes.extend(v.to_le_bytes());
        }
    }
    for i in [0u32, 1, 2, 0, 1, 2] {
        bytes.extend(i.to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    std::fs::write(root.join("textures/uv.bin"), vec![0u8; 48]).unwrap();
    std::fs::write(root.join("textures/duplicate.json"),serde_json::json!({"uv_file":"uv.bin","materials":[{"color":[1.,1.,1.,1.]}],"batches":[{"start":0,"count":6,"material":0}]}).to_string()).unwrap();
    assert_eq!(read_mesh(&path).unwrap().count, 3);
    let (mesh, surface) = model_surface_folder(
        &path,
        &root,
        &root.join("textures"),
        read_authored_mesh(&path).unwrap(),
    )
    .unwrap();
    assert_eq!(mesh.count, 6);
    let surface = surface.unwrap();
    assert_eq!(surface.uv_bytes.len(), 48);
    assert_eq!(
        f32::from_ne_bytes(surface.uv_bytes[4..8].try_into().unwrap()),
        1.0
    );
    assert_eq!(surface.batches[0].bounds, [0., 0., 0., 1., 0., 1.]);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn legacy_map_index_without_tiles_remains_exportable() {
    let index: super::TileIndex =
        serde_json::from_str(r#"{"version":1,"vertices":123,"indices":456}"#).unwrap();
    assert_eq!(index.version, 1);
    assert!(index.tiles.is_empty());
}
#[test]
fn full_detail_ignores_distance_tile_count_and_lod_budgets() {
    let entries: Vec<_> = (0..40)
        .map(|i| super::TileEntry {
            key: i.to_string(),
            file: format!("{i}.bin.z"),
            bounds: [0.; 6],
            vertices: 1_000_000,
            indices: 3_000_000,
            cell_metres: 0.25,
        })
        .collect();
    assert!(super::wanted_detail_tiles(&entries, false, 2000., |_| 5000.).is_empty());
    assert_eq!(
        super::wanted_detail_tiles(&entries, true, 2000., |_| 5000.).len(),
        40
    );
    assert!(super::wanted_detail_tiles(&entries, false, 100., |_| 0.).len() < 40);
    // No radius cliff: a wide radius still wants the nearest tiles
    // within budget instead of none at all.
    assert!(!super::wanted_detail_tiles(&entries, false, 2000., |_| 100.).is_empty());
    // One oversized tile does not block smaller tiles behind it.
    let mixed = vec![
        super::TileEntry {
            key: "huge".into(),
            file: "huge.bin.z".into(),
            bounds: [0.; 6],
            vertices: 10_000_000,
            indices: 30_000_000,
            cell_metres: 0.25,
        },
        super::TileEntry {
            key: "small".into(),
            file: "small.bin.z".into(),
            bounds: [0.; 6],
            vertices: 1000,
            indices: 3000,
            cell_metres: 1.,
        },
    ];
    let wanted = super::wanted_detail_tiles(&mixed, false, 500., |_| 0.);
    assert_eq!(wanted.len(), 1);
    assert_eq!(wanted[0].key, "small");
}

/// Manual integration check: opt-in local game cache, real driver and renderer.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires local terrain assets and a desktop OpenGL connection"]
fn local_terrain_gpu_renders_full_map() {
    use std::ffi::{CString, c_char, c_void};
    #[link(name = "OpenGL", kind = "framework")]
    // SAFETY: signatures match the linked system/framework functions; callers uphold each function's pointer contract.
    unsafe extern "C" {
        fn CGLChoosePixelFormat(a: *const i32, p: *mut *mut c_void, n: *mut i32) -> i32;
        fn CGLCreateContext(p: *mut c_void, share: *mut c_void, c: *mut *mut c_void) -> i32;
        fn CGLSetCurrentContext(c: *mut c_void) -> i32;
        fn CGLDestroyContext(c: *mut c_void) -> i32;
        fn CGLDestroyPixelFormat(p: *mut c_void) -> i32;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
    let root = PathBuf::from(
        std::env::var("ATLAS_TERRAIN_GPU_DATA")
            .expect("Set ATLAS_TERRAIN_GPU_DATA to the local validation cache"),
    );
    let output = PathBuf::from(
        std::env::var("ATLAS_TERRAIN_GPU_OUTPUT")
            .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into()),
    );
    std::fs::create_dir_all(&output).unwrap();
    let path = root.join("mesh3d/terrain.bin");
    let mesh = read_mesh(&path).unwrap();
    let original_indices =
        (std::fs::metadata(&path).unwrap().len() as usize - 40 - mesh.vertices.len()) / 4;
    let data = terrain_colours::load(&root, mesh.vertices.len() / 24, original_indices).unwrap();
    eprintln!(
        "Full map: {} vertices, {} original indices, {} materials, {} decoded images",
        mesh.vertices.len() / 24,
        original_indices,
        data.materials.len(),
        data.images.len()
    );
    // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
    unsafe {
        let mut pf = std::ptr::null_mut();
        let mut context = std::ptr::null_mut();
        let mut n = 0;
        assert_eq!(
            CGLChoosePixelFormat([99, 0x3200, 73, 0].as_ptr(), &mut pf, &mut n),
            0
        );
        assert_eq!(CGLCreateContext(pf, std::ptr::null_mut(), &mut context), 0);
        assert_eq!(CGLSetCurrentContext(context), 0);
        let gl = glow::Context::from_loader_function(|name| {
            dlsym(-2isize as *mut c_void, CString::new(name).unwrap().as_ptr())
        });
        let mut gpu = Gpu::new(&gl, &mesh, None).unwrap();
        gpu.attach_terrain(&gl, data).unwrap();
        // Full surface shell: same majority-vertex clipping used by the live view.
        let faces: Vec<_> = gpu
            .source_indices
            .as_chunks::<3>()
            .0
            .iter()
            .copied()
            .filter(|f| {
                f.iter()
                    .filter(|i| gpu.source_positions[**i as usize][1] <= 2.)
                    .count()
                    >= 2
            })
            .collect();
        let indices: Vec<u8> = faces
            .iter()
            .flatten()
            .flat_map(|i| i.to_ne_bytes())
            .collect();
        gpu.count = (indices.len() / 4) as i32;
        gl.bind_vertex_array(Some(gpu.vao));
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(gpu.indices));
        gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &indices, glow::STATIC_DRAW);
        gpu.terrain_colours
            .as_mut()
            .unwrap()
            .update(&gl, faces.into_iter());
        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(gpu.indices));
        gl.bind_vertex_array(None);
        let target = gl.create_framebuffer().unwrap();
        let target_texture = gl.create_texture().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
        gl.bind_texture(glow::TEXTURE_2D, Some(target_texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            1024,
            1024,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.framebuffer_texture_2d(
            glow::FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(target_texture),
            0,
        );
        let camera = Camera::default();
        let top = [
            1. / 2200.,
            0.,
            0.,
            0.,
            0.,
            0.,
            -1. / 10000.,
            0.,
            0.,
            1. / 2200.,
            0.,
            0.,
            0.,
            0.,
            0.,
            1.,
        ];
        let mut overview_pixels = Vec::new();
        for (name, matrix) in [
            ("terrain-top-down", top),
            ("terrain-overlap-proof", top),
            ("terrain-angled", camera.matrix(1.)),
            ("terrain-tint-proof", top),
            ("terrain-border-proof", top),
            ("terrain-detail-proof", top),
            ("terrain-buried-detail-proof", top),
            ("terrain-full-detail-proof", top),
            ("terrain-missing-material-proof", top),
            ("aurora-intact-top", top),
            ("aurora-exploded-top", top),
            ("aurora-intact-angled", camera.matrix(1.)),
            ("aurora-exploded-angled", camera.matrix(1.)),
        ] {
            if name == "terrain-overlap-proof" {
                let colours = gpu.terrain_colours.as_mut().unwrap();
                colours.batches.extend(colours.batches.clone());
            }
            if name.starts_with("aurora-") {
                let state = name.contains("exploded");
                let folder = root.join("aurora-models");
                if !folder.join("index.json").is_file() {
                    continue;
                }
                for tile in gpu.tiles.drain(..) {
                    tile.destroy(&gl);
                }
                if gpu.aurora[usize::from(state)].is_none() {
                    let path = folder.join(if state { "exploded.bin" } else { "intact.bin" });
                    let (mesh, surface) = model_surface_folder(
                        &path,
                        &folder,
                        &folder.join("textures"),
                        read_authored_mesh(&path).unwrap(),
                    )
                    .unwrap();
                    let mut model = Gpu::new(&gl, &mesh, None).unwrap();
                    model.attach_surface(&gl, surface.unwrap()).unwrap();
                    gpu.aurora[usize::from(state)] = Some(Box::new(model));
                }
            }
            if name == "terrain-detail-proof"
                || name == "terrain-buried-detail-proof"
                || name == "terrain-missing-material-proof"
            {
                for tile in gpu.tiles.drain(..) {
                    tile.destroy(&gl);
                }
                let tile_y = if name == "terrain-buried-detail-proof" {
                    -3000.
                } else {
                    100.
                };
                let vertices: Vec<u8> = [
                    [-600f32, tile_y, -600.],
                    [600., tile_y, -600.],
                    [0., tile_y, 600.],
                ]
                .into_iter()
                .flat_map(|p| p.into_iter().chain([0., 1., 0.]).flat_map(f32::to_ne_bytes))
                .collect();
                let entry = TileEntry {
                    key: "gpu-proof".into(),
                    file: "unused".into(),
                    bounds: [-600., -2000., -600., 600., 200., 600.],
                    vertices: 3,
                    indices: 3,
                    cell_metres: 0.25,
                };
                let mesh = Mesh {
                    vertices,
                    indices: [0u32, 1, 2]
                        .into_iter()
                        .flat_map(u32::to_ne_bytes)
                        .collect(),
                    count: 3,
                    bounds: entry.bounds,
                    signature: String::new(),
                    original_indices: 3,
                };
                let palette = gpu.terrain_colours.as_ref().unwrap();
                let kind = palette
                    .materials
                    .iter()
                    .find(|m| {
                        m.kind != 0 && (m.main.is_some() || m.side.is_some() || m.cap.is_some())
                    })
                    .unwrap()
                    .kind;
                gpu.tiles.push(
                    DetailGeometry::new(
                        &gl,
                        &entry,
                        mesh,
                        None,
                        false,
                        Some(vec![
                            if name == "terrain-missing-material-proof" {
                                0
                            } else {
                                kind
                            };
                            3
                        ]),
                        Some(palette),
                    )
                    .unwrap(),
                );
            }
            gpu.full_detail =
                name == "terrain-full-detail-proof" || name == "terrain-missing-material-proof";
            gpu.top_down = !name.ends_with("angled");
            let mut proof_scene = Scene::default();
            if name.starts_with("aurora-") {
                proof_scene.aurora = Some(name.contains("exploded"));
            }
            if name == "terrain-border-proof" {
                proof_scene
                    .borders
                    .extend([-1600., 300., 0., 1600., 300., 0.]);
            }
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 1024.));
            gpu.paint(
                &gl,
                Some(target),
                egui::PaintCallbackInfo {
                    viewport: rect,
                    clip_rect: rect,
                    pixels_per_point: 1.,
                    screen_size_px: [1024, 1024],
                },
                matrix,
                10000.,
                RenderOptions {
                    eye: camera.eye(),
                    target: camera.target,
                    opening: 0.,
                    biome: if name == "terrain-tint-proof" {
                        1.0
                    } else {
                        0.0
                    },
                    relief: true,
                    depth_params: crate::maps::DepthParams::default(),
                    terrain: true,
                    terrain_colours: true,
                    trim_map_edge: false,
                    range: [-10000., 10000.],
                    scene: &proof_scene,
                    pick: None,
                    cursor: None,
                    clicked: false,
                    focus: false,
                    mesh_depth: None,
                },
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            let mut bytes = vec![0; 1024 * 1024 * 4];
            gl.read_pixels(
                0,
                0,
                1024,
                1024,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut bytes)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            if name == "terrain-top-down" {
                overview_pixels = bytes.clone();
            }
            if name == "terrain-overlap-proof" {
                let max_error = bytes
                    .iter()
                    .zip(&overview_pixels)
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap();
                let mean_error = bytes
                    .iter()
                    .zip(&overview_pixels)
                    .map(|(a, b)| a.abs_diff(*b) as f64)
                    .sum::<f64>()
                    / bytes.len() as f64;
                assert!(
                    max_error <= 6 && mean_error < 0.02,
                    "Duplicated terrain changed brightness: max={max_error}, mean={mean_error}"
                );
                let colours = gpu.terrain_colours.as_mut().unwrap();
                colours.batches.truncate(colours.batches.len() / 2);
            }
            if name.starts_with("aurora-") && name.ends_with("top") {
                let changed = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(overview_pixels.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(changed > 1000, "Aurora model did not change map pixels");
            }
            if name == "terrain-tint-proof" {
                let changed = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(overview_pixels.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(
                    changed > 1000,
                    "Biome tint did not alter textured terrain pixels"
                );
            }
            if name == "terrain-border-proof" {
                let yellow = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|p| {
                        p[0] > 245 && (205..225).contains(&p[1]) && (40..60).contains(&p[2])
                    })
                    .count();
                assert!(
                    yellow > 1000,
                    "Yellow biome border quad did not render at visible width"
                );
            }
            if name == "terrain-detail-proof" {
                let changed = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(overview_pixels.as_chunks::<4>().0.iter())
                    .filter(|(a, b)| a != b)
                    .count();
                assert!(
                    changed > 1000,
                    "Fine geometry did not change the rendered framebuffer"
                );
                assert!(
                    !gpu.tiles[0].colours.as_ref().unwrap().batches.is_empty(),
                    "Fine shared texture material was not drawn"
                );
                let index = (628 * 1024 + 628) * 4;
                assert_eq!(
                    &bytes[index..index + 4],
                    &overview_pixels[index..index + 4],
                    "Overview must fill uncovered pixels inside the detail bounds"
                );
            }
            if name == "terrain-buried-detail-proof" {
                let index = (512 * 1024 + 512) * 4;
                assert_eq!(
                    &bytes[index..index + 4],
                    &overview_pixels[index..index + 4],
                    "Buried fine geometry must remain occluded by the overview surface"
                );
            }
            if name == "terrain-missing-material-proof" {
                let background = &bytes[..4];
                assert!(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|pixel| pixel == background),
                    "Unavailable terrain must not paint pale triangles"
                );
            }
            if name == "terrain-full-detail-proof" {
                let pixel = |x: usize, y: usize| &bytes[(y * 1024 + x) * 4..(y * 1024 + x + 1) * 4];
                assert_eq!(
                    pixel(300, 300),
                    pixel(0, 0),
                    "Full detail must omit coarse terrain outside the loaded tile"
                );
                assert_ne!(
                    pixel(512, 512),
                    pixel(0, 0),
                    "Full detail must still render its fine tile"
                );
            }
            let image = image::RgbaImage::from_raw(1024, 1024, bytes).unwrap();
            image::imageops::flip_vertical(&image)
                .save(output.join(format!("{name}.png")))
                .unwrap();
        }
        for tile in gpu.tiles.drain(..) {
            tile.destroy(&gl);
        }
        gpu.full_detail = false;
        if root.join("base-models/index.json").is_file() {
            let records = crate::structures::read_indexes(&root).unwrap();
            for (category, facility) in [
                ("alien", "alien-gun"),
                ("alien", "alien-thermal"),
                ("alien", "alien-prison"),
                ("degasi", "degasi-deep-grand-reef"),
                ("wreck", ""),
                ("lifepod", ""),
                ("prop", ""),
            ] {
                if !records.iter().any(|r| r.category == category) {
                    continue;
                }
                let record = records
                    .iter()
                    .filter(|r| {
                        r.category == category && (facility.is_empty() || r.key() == facility)
                    })
                    .max_by_key(|r| {
                        std::fs::metadata(root.join(&r.dataset).join(&r.mesh))
                            .unwrap()
                            .len()
                    })
                    .unwrap();
                let folder = root.join(&record.dataset);
                let path = folder.join(&record.mesh);
                let (mesh, surface) = model_surface_folder(
                    &path,
                    &folder,
                    &folder.join("textures"),
                    read_authored_mesh(&path).unwrap(),
                )
                .unwrap();
                let mut model = Gpu::new(&gl, &mesh, None).unwrap();
                model
                    .attach_surface_cached(&gl, surface.unwrap(), Some(&mut gpu.model_textures))
                    .unwrap();
                let b = mesh.bounds;
                let center = std::array::from_fn(|i| (b[i] + b[i + 3]) * 0.5);
                let diagonal = (0..3)
                    .map(|i| (b[i + 3] - b[i]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                let camera = Camera {
                    target: center,
                    distance: (diagonal * 1.6).max(10.),
                    ..Default::default()
                };
                gpu.structures.insert(record.id.clone(), Box::new(model));
                let scene = Scene {
                    structures: vec![record.id.clone()],
                    ..Default::default()
                };
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 1024.));
                gpu.paint(
                    &gl,
                    Some(target),
                    egui::PaintCallbackInfo {
                        viewport: rect,
                        clip_rect: rect,
                        pixels_per_point: 1.,
                        screen_size_px: [1024, 1024],
                    },
                    camera.matrix(1.),
                    10000.,
                    RenderOptions {
                        eye: camera.eye(),
                        target: center,
                        opening: 0.,
                        biome: 0.0,
                        relief: true,
                        depth_params: crate::maps::DepthParams::default(),
                        terrain: false,
                        terrain_colours: false,
                        trim_map_edge: false,
                        range: [-10000., 10000.],
                        scene: &scene,
                        pick: None,
                        cursor: None,
                        clicked: false,
                        focus: false,
                        mesh_depth: None,
                    },
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                let mut bytes = vec![0; 1024 * 1024 * 4];
                gl.read_pixels(
                    0,
                    0,
                    1024,
                    1024,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut bytes)),
                );
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                let background = &bytes[..4];
                assert!(
                    bytes
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|p| *p != background)
                        .count()
                        > 1000,
                    "Base geometry did not render: {}",
                    record.name
                );
                let image = image::RgbaImage::from_raw(1024, 1024, bytes).unwrap();
                image::imageops::flip_vertical(&image)
                    .save(output.join(format!("base-{category}-{facility}-model.png")))
                    .unwrap();
                gpu.structures.remove(&record.id).unwrap().destroy(&gl);
                assert!(
                    gpu.model_textures
                        .values()
                        .all(|texture| gl.is_texture(*texture)),
                    "Dropping a model must retain shared textures for other chunks"
                );
            }
        }
        if assets::test_ready() {
            let ctx = egui::Context::default();
            let mut atlas = Atlas::from_context(&ctx);
            for (layer, name) in [
                (MapLayer::ShallowCaves, "jellyshroom"),
                (MapLayer::MidCaves, "lost-river"),
                (MapLayer::DeepCaves, "ilz"),
                (MapLayer::DeepestCaves, "lava-lakes"),
                (MapLayer::HeightSlice, "height-slice"),
                (MapLayer::SmallCaves, "small-cave"),
                (MapLayer::SmallCaves, "kelp-cave"),
            ] {
                if let Ok(filter) = std::env::var("ATLAS_CAVE_GPU_FILTER")
                    && !filter.split(',').any(|selected| selected == name)
                {
                    continue;
                }
                atlas.layer = layer;
                if layer == MapLayer::SmallCaves {
                    atlas.cave_step = if name == "kelp-cave" { 3 } else { 0 };
                    let view = atlas.cave_intervals.small_view(
                        &ctx,
                        &atlas.meta,
                        &atlas.batches,
                        atlas.cave_step,
                    );
                    if atlas.maps.len() == 7 {
                        atlas.maps.push(view);
                    } else {
                        atlas.maps[MapLayer::SmallCaves.index()] = view;
                    }
                }
                gpu.top_down = true;
                gpu.view_key = None;
                gpu.set_view(&gl, &atlas);
                let b = gpu
                    .view_bounds
                    .expect("Cave must have drawable floor geometry");
                let center = [(b[0] + b[3]) * 0.5, (b[2] + b[5]) * 0.5];
                let span = (b[3] - b[0]).max(b[5] - b[2]) * 1.1;
                let matrix = [
                    2. / span,
                    0.,
                    0.,
                    0.,
                    0.,
                    0.,
                    -1. / 10000.,
                    0.,
                    0.,
                    2. / span,
                    0.,
                    0.,
                    -center[0] * 2. / span,
                    -center[1] * 2. / span,
                    0.,
                    1.,
                ];
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024., 1024.));
                gpu.paint(
                    &gl,
                    Some(target),
                    egui::PaintCallbackInfo {
                        viewport: rect,
                        clip_rect: rect,
                        pixels_per_point: 1.,
                        screen_size_px: [1024, 1024],
                    },
                    matrix,
                    10000.,
                    RenderOptions {
                        eye: [center[0], 10000., center[1]],
                        target: [center[0], 0., center[1]],
                        opening: 0.,
                        biome: 0.0,
                        relief: true,
                        depth_params: crate::maps::DepthParams::default(),
                        terrain: true,
                        terrain_colours: true,
                        trim_map_edge: false,
                        range: [-10000., 10000.],
                        scene: &Scene::default(),
                        pick: None,
                        cursor: None,
                        clicked: false,
                        focus: false,
                        mesh_depth: None,
                    },
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                let mut bytes = vec![0; 1024 * 1024 * 4];
                gl.read_pixels(
                    0,
                    0,
                    1024,
                    1024,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut bytes)),
                );
                image::imageops::flip_vertical(
                    &image::RgbaImage::from_raw(1024, 1024, bytes).unwrap(),
                )
                .save(output.join(format!("floor-{name}.png")))
                .unwrap();
                // Read actual rendered depth and check every visible fragment against
                // the selected air-space cut, catching roof leaks at triangle edges.
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(gpu.framebuffer));
                let mut depth = vec![0; 1024 * 1024 * 4];
                gl.read_pixels(
                    0,
                    0,
                    1024,
                    1024,
                    glow::DEPTH_COMPONENT,
                    glow::FLOAT,
                    glow::PixelPackData::Slice(Some(&mut depth)),
                );
                let mut visible = 0;
                for (i, word) in depth.as_chunks::<4>().0.iter().enumerate() {
                    let d = f32::from_ne_bytes(*word);
                    if d >= 1. {
                        continue;
                    }
                    let x = center[0] + ((i % 1024) as f32 + 0.5 - 512.) * span / 1024.;
                    let z = center[1] + ((i / 1024) as f32 + 0.5 - 512.) * span / 1024.;
                    if let Some(index) = map_index(&atlas.meta, x, z) {
                        let floor = atlas.maps[layer.index()].heights[index];
                        let mut cut = atlas.cave_intervals.floor_cut(index, floor);
                        // GPU interpolation can choose the neighbouring texel when a
                        // fragment falls within a few millimetres of a grid edge.
                        // Allow only those adjacent cells, not arbitrary height error.
                        let gx = (x - atlas.meta.origin[0]) * atlas.meta.width as f32
                            / atlas.meta.world_size;
                        let gz = (z - atlas.meta.origin[2]) * atlas.meta.height as f32
                            / atlas.meta.world_size;
                        let xs = [
                            0,
                            if gx.fract() < 0.002 {
                                -1
                            } else if gx.fract() > 0.998 {
                                1
                            } else {
                                0
                            },
                        ];
                        let zs = [
                            0,
                            if gz.fract() < 0.002 {
                                -1
                            } else if gz.fract() > 0.998 {
                                1
                            } else {
                                0
                            },
                        ];
                        for dx in xs {
                            for dz in zs {
                                let xx = (index % atlas.meta.width) as isize + dx;
                                let zz = (index / atlas.meta.width) as isize + dz;
                                if xx >= 0
                                    && zz >= 0
                                    && xx < atlas.meta.width as isize
                                    && zz < atlas.meta.height as isize
                                {
                                    let j = zz as usize * atlas.meta.width + xx as usize;
                                    let other = atlas
                                        .cave_intervals
                                        .floor_cut(j, atlas.maps[layer.index()].heights[j]);
                                    if other.is_finite() {
                                        cut = if cut.is_finite() {
                                            cut.max(other)
                                        } else {
                                            other
                                        };
                                    }
                                }
                            }
                        }
                        let actual = (0.5 - d) * 20000.;
                        assert!(
                            cut.is_finite() && actual <= cut + 0.05,
                            "{name}: roof fragment {actual} above floor cut {cut}"
                        );
                        visible += 1;
                    }
                }
                assert!(visible > 1000, "{name}: floor was lost during clipping");
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                eprintln!("{name}: checked {visible} rendered floor pixels");
            }
        }
        // Exercise the real fixed-resolution queue against an explicitly
        // selected local profile, independently of the coarse map renderer.
        if let Some(root) = std::env::var_os("ATLAS_PROFILE_TEST_DATA") {
            let root = PathBuf::from(root);
            let ctx = egui::Context::default();
            let mut atlas = Atlas::from_context(&ctx);
            atlas.terrain_lod = false;
            let mesh = read_mesh(&root.join("mesh3d/terrain.bin")).unwrap();
            let mut viewer = Viewer::new(root);
            viewer.gpu = Some(Arc::new(Mutex::new(
                Gpu::new(&gl, &mesh, Some(&atlas)).unwrap(),
            )));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                viewer.stream_detail(&ctx, &gl, Some(&atlas), [0.; 3], 5000.);
                let loaded = viewer.gpu.as_ref().unwrap().lock().unwrap().tiles.len();
                if loaded == viewer.tile_index.len() && loaded > 0 {
                    break;
                }
                assert!(viewer.tile_failed.is_empty(), "{}", viewer.detail_status);
                assert!(
                    std::time::Instant::now() < deadline,
                    "Fixed resolution decode did not finish: {}",
                    viewer.detail_status
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(viewer.detail_status.contains("Scanner Terrain"));
            assert!(viewer.detail_status.contains("4 m"));
            assert!(!viewer.detail_status.contains("Full detail"));
            viewer.destroy(&gl);
        }
        gpu.destroy(&gl);
        gl.delete_framebuffer(target);
        gl.delete_texture(target_texture);
        CGLSetCurrentContext(std::ptr::null_mut());
        CGLDestroyContext(context);
        CGLDestroyPixelFormat(pf);
    }
}

use super::*;
#[test]
#[ignore = "requires an explicitly imported local detail profile"]
fn local_detail_index_load() {
    let root = PathBuf::from(
        std::env::var_os("ATLAS_PROFILE_TEST_DATA").expect("Set ATLAS_PROFILE_TEST_DATA"),
    );
    let index: TileIndex =
        serde_json::from_slice(&std::fs::read(root.join("mesh3d/index.json")).unwrap()).unwrap();
    assert_eq!(index.version, 1);
    assert!(!index.tiles.is_empty());
    for entry in index.tiles.iter().take(2) {
        let mesh = read_mesh(&root.join("mesh3d").join(&entry.file)).unwrap();
        assert_eq!(mesh.vertices.len() / 24, entry.vertices);
        assert_eq!(mesh.original_indices, entry.indices);
        assert!(
            mesh.bounds
                .iter()
                .zip(entry.bounds)
                .all(|(a, b)| (*a - b).abs() < 0.1)
        );
        let _types = terrain_colours::load_tile_types(
            &root,
            &entry.key,
            entry.vertices,
            entry.indices,
            &mesh.signature,
        )
        .unwrap();
        eprintln!(
            "Detail {}: {} vertices, {} original triangles, cell {}m",
            entry.key,
            entry.vertices,
            entry.indices / 3,
            entry.cell_metres
        );
    }
}
#[test]
fn compressed_detail_preserves_canonical_binding_and_rejects_wrong_types() {
    use std::io::Write;
    let root = std::env::temp_dir().join(format!("atlas-detail-test-{}", std::process::id()));
    std::fs::create_dir_all(root.join("mesh3d/tiles")).unwrap();
    std::fs::create_dir_all(root.join("terrain-colours/tiles")).unwrap();
    let mut canonical = b"ATLAS3D1".to_vec();
    canonical.extend(3u32.to_le_bytes());
    canonical.extend(3u32.to_le_bytes());
    for x in [0f32, 0., 0., 1., 0., 1.] {
        canonical.extend(x.to_le_bytes());
    }
    for p in [[0f32, 0., 0.], [1., 0., 0.], [0., 0., 1.]] {
        for f in p.into_iter().chain([0., 1., 0.]) {
            canonical.extend(f.to_le_bytes());
        }
    }
    for id in [0u32, 1, 2] {
        canonical.extend(id.to_le_bytes());
    }
    let signature = terrain_colours::signature(&canonical);
    let path = root.join("mesh3d/tiles/test.bin.z");
    let mut encoder = flate2::write::ZlibEncoder::new(
        std::fs::File::create(&path).unwrap(),
        flate2::Compression::default(),
    );
    encoder.write_all(&canonical).unwrap();
    encoder.finish().unwrap();
    let mesh = read_mesh(&path).unwrap();
    assert_eq!(mesh.signature, signature);
    assert_eq!(mesh.count, 3);
    std::fs::write(root.join("terrain-colours/tiles/types.bin"), [1u8, 1, 1]).unwrap();
    let index = serde_json::json!({"version":1,"tiles":[{"key":"test","file":"tiles/types.bin","report":{"vertex_count":3,"index_count":3,"geometry_signature":signature}}]});
    std::fs::write(
        root.join("terrain-colours/material-sampling-index.json"),
        index.to_string(),
    )
    .unwrap();
    assert_eq!(
        terrain_colours::load_tile_types(&root, "test", 3, 3, &mesh.signature).unwrap(),
        Some(vec![1; 3])
    );
    assert!(terrain_colours::load_tile_types(&root, "test", 3, 3, "bad").is_err());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn texture_uv_seams_expand_only_the_preview_copy() {
    let root = std::env::temp_dir().join(format!("atlas-texture-seams-{}", std::process::id()));
    std::fs::create_dir_all(root.join("encyclopedia-textures")).unwrap();
    std::fs::write(root.join("encyclopedia-textures/model.json"),r#"{"uv":[[0,0],[1,0],[0,1]],"materials":[{"color":[1,1,1,1]}],"batches":[{"start":0,"count":3,"material":0}]}"#).unwrap();
    let mesh = Mesh {
        signature: String::new(),
        original_indices: 0,
        vertices: vec![0; 48],
        indices: [0u32, 1, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect(),
        count: 3,
        bounds: [0.; 6],
    };
    let (mesh, surface) = model_surface(Path::new("model.bin"), &root, mesh).unwrap();
    assert_eq!(mesh.vertices.len(), 72);
    assert!(surface.is_some());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn start_area_uses_its_own_resolution_and_north_first_rows() {
    if !assets::test_ready() {
        return;
    }
    let mut meta: Metadata = serde_json::from_str(assets::text("metadata.json")).unwrap();
    let p = north_mask_point(&meta, 512, 0, 0);
    assert_eq!(p[0], meta.origin[0] + 4.0);
    assert_eq!(p[2], meta.origin[2] + meta.world_size - 4.0);
    meta.width = 4096;
    meta.height = 4096;
    assert_eq!(north_mask_point(&meta, 512, 0, 0), p);
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn surface_mesh_keeps_cliffs_and_roofs_in_cave_tagged_batches() {
    if !assets::test_ready() {
        return;
    }
    let mut atlas = Atlas::from_context(&egui::Context::default());
    atlas.layer = MapLayer::Surface;
    // A synthetic cliff crosses the viewer's clustering cells. Its low side must
    // survive even when a vertex shifts onto the upper raster cell.
    atlas.maps[MapLayer::Surface.index()].heights.fill(-20.0);
    let x = atlas.meta.width / 2;
    let z = atlas.meta.height / 2;
    atlas.maps[MapLayer::Surface.index()].heights[z * atlas.meta.width + x + 1] = -100.0;
    let p = [
        atlas.meta.origin[0] + (x as f32 + 0.5) * atlas.meta.world_size / atlas.meta.width as f32,
        -95.0,
        atlas.meta.origin[2] + (z as f32 + 0.5) * atlas.meta.world_size / atlas.meta.height as f32,
    ];
    atlas
        .batches
        .insert(batch_at(&atlas.meta, p), "JellyshroomCaves".into());
    assert!(terrain_in_view(&atlas, p));
    assert!(terrain_in_view(&atlas, [p[0], -400.0, p[2]]));
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn selected_layer_removes_overburden_and_unrelated_cave_geometry() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    atlas.layer = MapLayer::ShallowCaves;
    let mut cave = None;
    for (i, h) in atlas.maps[MapLayer::ShallowCaves.index()]
        .heights
        .iter()
        .enumerate()
        .step_by(3)
    {
        if !h.is_finite() {
            continue;
        }
        let p = [
            atlas.meta.origin[0]
                + (i % atlas.meta.width) as f32 * atlas.meta.world_size / atlas.meta.width as f32,
            *h,
            atlas.meta.origin[2]
                + (i / atlas.meta.width) as f32 * atlas.meta.world_size / atlas.meta.height as f32,
        ];
        if terrain_in_view(&atlas, p) {
            cave = Some(p);
            break;
        }
    }
    let p = cave.expect("Imported Jellyshroom floor must remain visible");
    assert!(!terrain_in_view(&atlas, [p[0], 200.0, p[2]]));
    assert!(!terrain_in_view(&atlas, [p[0], -1500.0, p[2]]));
    atlas.layer = MapLayer::Land;
    assert!(!terrain_in_view(&atlas, p));
    atlas.layer = MapLayer::Surface;
    // Cave geometry is occluded by the complete surface shell rather than deleted.
    assert!(terrain_in_view(&atlas, p));
    let first = ViewKey::of(&atlas);
    atlas.layer = MapLayer::HeightSlice;
    atlas.cave_height = -200.0;
    let second = ViewKey::of(&atlas);
    atlas.cave_height = -500.0;
    assert!(first != second && second != ViewKey::of(&atlas));
}
#[test]
fn tiny_and_huge_models_normalize_to_the_same_preview_extent() {
    for span in [0.001f32, 5000.0] {
        let mut vertices = Vec::new();
        for p in [[0.0; 3], [span, span, span]] {
            for f in p.into_iter().chain([0.0, 1.0, 0.0]) {
                vertices.extend(f.to_ne_bytes());
            }
        }
        let mesh = normalize_model(Mesh {
            signature: String::new(),
            original_indices: 0,
            vertices,
            indices: vec![],
            count: 0,
            bounds: [0.0, 0.0, 0.0, span, span, span],
        })
        .unwrap();
        assert_eq!(mesh.bounds, [-100.0, -100.0, -100.0, 100.0, 100.0, 100.0]);
    }
}
#[test]
fn first_person_look_keeps_position_and_scroll_does_not_zoom() {
    let mut camera = Camera::default();
    let eye = camera.eye();
    camera.set_first_person(true);
    camera.orbit(egui::vec2(70.0, -40.0));
    camera.zoom(900.0);
    assert_eq!(camera.eye(), eye);
    assert_eq!(camera.distance, 6000.0);
    let direction = camera.forward();
    camera.set_first_person(false);
    for (a, b) in camera.eye().into_iter().zip(eye) {
        assert!((a - b).abs() < 0.002);
    }
    assert!(dot(direction, camera.forward()) > 0.999);
}
#[test]
fn depth_unprojection_matches_camera_target() {
    let camera = Camera::default();
    let matrix = camera.matrix(1.3);
    let p = [camera.target[0], camera.target[1], camera.target[2], 1.0];
    let clip: [f32; 4] = std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * p[c]).sum());
    let recovered = world_from_depth(
        matrix,
        [clip[0] / clip[3], clip[1] / clip[3], clip[2] / clip[3]],
    )
    .unwrap();
    // 24-bit depth and a distant whole-world camera have metre-scale precision.
    assert!(dot(sub(recovered, camera.target), sub(recovered, camera.target)).sqrt() < 5.0);
    assert!(world_from_depth([0.0; 16], [0.0; 3]).is_none());
}
#[test]
fn old_cache_duplicate_faces_are_removed_without_touching_the_file() {
    let root = std::env::temp_dir().join(format!("atlas-3d-dedup-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("mesh.bin");
    let mut bytes = b"ATLAS3D1".to_vec();
    bytes.extend(3u32.to_le_bytes());
    bytes.extend(6u32.to_le_bytes());
    for v in [0f32, 0., 0., 10., 0., 10.] {
        bytes.extend(v.to_le_bytes());
    }
    for v in [
        [0f32, 0., 0., 0., 1., 0.],
        [10., 0., 0., 0., 1., 0.],
        [0., 0., 10., 0., 1., 0.],
    ] {
        for f in v {
            bytes.extend(f.to_le_bytes());
        }
    }
    for i in [0u32, 1, 2, 2, 1, 0] {
        bytes.extend(i.to_le_bytes());
    }
    std::fs::write(&path, &bytes).unwrap();
    let mesh = read_mesh(&path).unwrap();
    assert_eq!(mesh.count, 3);
    assert_eq!(
        mesh.indices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|v| u32::from_ne_bytes(*v))
            .collect::<Vec<_>>(),
        vec![0, 2, 1]
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
#[cfg_attr(
    not(feature = "game-data-tests"),
    ignore = "requires ATLAS_TEST_DATA game data"
)]
fn scene_uses_shared_selection_and_cave_occupancy() {
    if !assets::test_ready() {
        return;
    }
    let ctx = egui::Context::default();
    let mut atlas = Atlas::from_context(&ctx);
    atlas.selected.insert(0);
    atlas.dirty = true;
    atlas.refresh();
    let scene = Scene::from_atlas(&mut atlas, 1000.0);
    assert_eq!(scene.points.len() / 7, scene.picks.len());
    for (p, pick) in scene.picks {
        if let Pick::Object(i) = pick {
            assert_eq!(p, atlas.objects[i].position);
            assert!(atlas.visible_objects.contains(&i));
        }
    }
    atlas.layer = MapLayer::ShallowCaves;
    let mut viewer = Viewer::new(PathBuf::new());
    viewer.focus_cave(&atlas);
    assert!(
        atlas
            .cave_intervals
            .encloses(&atlas.meta, viewer.camera.target)
    );
    assert!(!atlas.cave_intervals.encloses(&atlas.meta, [0., 1000., 0.]));
}
#[test]
#[ignore = "requires an extracted terrain mesh in ATLAS_TEST_MESH3D"]
fn extracted_game_mesh_loads_without_height_map_reconstruction() {
    let Some(path) = std::env::var_os("ATLAS_TEST_MESH3D") else {
        return;
    };
    let mesh = read_mesh(Path::new(&path)).expect("Valid extracted 3D terrain");
    assert!(mesh.count > 0 && mesh.bounds[1] < mesh.bounds[4]);
}
#[test]
fn reset_fits_all_bounds_inside_the_view() {
    let mut viewer = Viewer::new(PathBuf::new());
    viewer.bounds = [-2048.0, -3040.0, -2048.0, 2048.0, 160.0, 2048.0];
    viewer.reset();
    let matrix = viewer.camera.matrix(1.4);
    for corner in 0..8 {
        let p = [
            viewer.bounds[if corner & 1 == 0 { 0 } else { 3 }],
            viewer.bounds[if corner & 2 == 0 { 1 } else { 4 }],
            viewer.bounds[if corner & 4 == 0 { 2 } else { 5 }],
            1.0,
        ];
        let clip: Vec<f32> = (0..4)
            .map(|r| (0..4).map(|c| matrix[c * 4 + r] * p[c]).sum())
            .collect();
        assert!(clip[3] > 0.0 && clip[0].abs() < clip[3] && clip[1].abs() < clip[3]);
    }
}
#[test]
fn fresh_3d_views_start_in_first_person_and_reset_keeps_explicit_mode() {
    // 3D map: fresh viewer is first person at the old orbit eye, so
    // the opening framing is unchanged.
    let mut viewer = Viewer::new(PathBuf::new());
    assert!(viewer.camera.first_person);
    let orbit_eye = Camera::default().eye();
    for (a, b) in viewer.camera.eye().into_iter().zip(orbit_eye) {
        assert!(
            (a - b).abs() < 0.01,
            "{:?} vs {orbit_eye:?}",
            viewer.camera.eye()
        );
    }
    // Reset (also Fit Map and first mesh load) keeps first person
    // and stands at the fitted orbit eye.
    viewer.reset();
    assert!(viewer.camera.first_person);
    assert_eq!(viewer.camera.eye(), viewer.camera.position);
    // An explicit Orbit choice survives reset too.
    viewer.camera.set_first_person(false);
    viewer.reset();
    assert!(!viewer.camera.first_person);
    // Base Planning already defaults to first person; guard it, and
    // its reset preserving an explicit Orbit choice.
    let mut planner = planner::View::new(PathBuf::new());
    let view = planner.automation_view(&serde_json::json!({})).unwrap();
    assert_eq!(view["first_person"], true);
    planner
        .automation_view(&serde_json::json!({"first_person": false}))
        .unwrap();
    planner.reset();
    let view = planner.automation_view(&serde_json::json!({})).unwrap();
    assert_eq!(view["first_person"], false);
}
#[test]
fn camera_stays_finite_at_zoom_and_orbit_limits() {
    let mut camera = Camera::default();
    camera.orbit(egui::vec2(10000.0, 10000.0));
    camera.zoom(100000.0);
    camera.pan(egui::vec2(50.0, -20.0), 600.0);
    assert!(camera.matrix(1.5).iter().all(|v| v.is_finite()));
    assert_eq!(camera.distance, 5.0);
    camera.zoom(-100000.0);
    assert_eq!(camera.distance, 16000.0);
}
#[test]
fn orbit_does_not_move_focus_and_pan_does() {
    let mut camera = Camera::default();
    let target = camera.target;
    camera.orbit(egui::vec2(30.0, 15.0));
    assert_eq!(camera.target, target);
    camera.pan(egui::vec2(20.0, 0.0), 600.0);
    assert_ne!(camera.target, target);
}
#[test]
fn target_projects_to_the_center_of_the_view() {
    let camera = Camera::default();
    let matrix = camera.matrix(1.0);
    let p = [camera.target[0], camera.target[1], camera.target[2], 1.0];
    let clip: Vec<f32> = (0..4)
        .map(|r| (0..4).map(|c| matrix[c * 4 + r] * p[c]).sum())
        .collect();
    assert!(clip[0].abs() < 0.01 && clip[1].abs() < 0.01 && clip[3] > 0.0);
}
#[test]
fn mesh_rejects_truncation_and_invalid_indices() {
    let root = std::env::temp_dir().join(format!("atlas-3d-reader-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("mesh.bin");
    std::fs::write(&path, b"ATLAS3D1").unwrap();
    assert!(read_mesh(&path).is_err());
    let mut bytes = b"ATLAS3D1".to_vec();
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(3u32.to_le_bytes());
    for _ in 0..12 {
        bytes.extend(0f32.to_le_bytes());
    }
    for i in [0u32, 0, 1] {
        bytes.extend(i.to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    assert!(read_mesh(&path).is_err());
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn successful_map_counts_are_diagnostic_but_failures_are_actionable() {
    assert!(detail_status_is_diagnostic(
        "33 / 2325 detail tiles loaded, 2941040 triangles, distance-based LOD"
    ));
    assert!(detail_status_is_diagnostic(
        "Full Terrain – 1 m, fixed resolution, 33 / 2325 sections, 2941040 triangles"
    ));
    assert!(!detail_status_is_diagnostic(
        "Map tiles do not match the selected import. Reimport this map."
    ));
    assert!(!detail_status_is_diagnostic(
        "Unsupported detail tile index"
    ));
}
