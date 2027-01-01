//! Base-planner viewport. Reuses the map camera and imported mesh decoder, but
//! owns material resources and a depth buffer independent of terrain.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
/// Viewport water backdrop behind the planner scene. The GL pass varies
/// this horizontal tone toward the up/down tones by each pixel's world
/// view-direction Y; the solid colour remains the no-GL fallback.
/// 3D canvas background (scene colour, not chrome): stays a
/// deep-water blue in every theme, like the map canvas.
const VIEWPORT_FILL: egui::Color32 = egui::Color32::from_rgb(12, 70, 104);
const BACKGROUND_UP: [u8; 3] = [20, 90, 125]; // #145A7D
const BACKGROUND_HORIZONTAL: [u8; 3] = [12, 70, 104]; // #0C4668
const BACKGROUND_DOWN: [u8; 3] = [7, 50, 75]; // #07324B

fn background_rgb(color: [u8; 3]) -> [f32; 3] {
    color.map(|channel| channel as f32 / 255.0)
}

/// CPU mirror of the background fragment shader, kept beside the colours
/// so tests can prove the direction mapping without a GL context.
#[cfg(test)]
fn background_color(direction_y: f32) -> [f32; 3] {
    let y = direction_y.clamp(-1.0, 1.0);
    let amount = y.abs();
    let amount = amount * amount * (3.0 - 2.0 * amount);
    let target = if y >= 0.0 {
        BACKGROUND_UP
    } else {
        BACKGROUND_DOWN
    };
    let horizontal = background_rgb(BACKGROUND_HORIZONTAL);
    let target = background_rgb(target);
    std::array::from_fn(|i| horizontal[i] + (target[i] - horizontal[i]) * amount)
}

#[cfg(test)]
fn background_color_for_ndc(rays: [V3; 3], ndc: [f32; 2]) -> [f32; 3] {
    let direction = add(rays[0], add(mul(rays[1], ndc[0]), mul(rays[2], ndc[1])));
    background_color(unit(direction)[1])
}

/// Cardinal letters on the distant horizon. World axes match the map
/// and camera basis: +X east, +Z north (see `Camera::basis`), so each
/// letter sits in its true compass direction from the camera, at eye
/// level, however the camera moves. Letters are drawn with the
/// background, before the scene and without depth, so the base and
/// any grid always paint over them.
const CARDINALS: [(&str, V3); 4] = [
    ("N", [0.0, 0.0, 1.0]),
    ("E", [1.0, 0.0, 0.0]),
    ("S", [0.0, 0.0, -1.0]),
    ("W", [-1.0, 0.0, 0.0]),
];
/// Cache identity for rasterised cardinal glyphs. The font size
/// comes from `diagram_font(ui, 1.5)`, so the default 18pt body
/// text gives 27pt letters and the user's text-size setting scales
/// them; pixels-per-point is part of the key because egui rasterises
/// a different bitmap at each display scale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CardinalGlyphKey {
    font_size_bits: u32,
    pixels_per_point_bits: u32,
}
impl CardinalGlyphKey {
    fn new(font_size: f32, pixels_per_point: f32) -> Self {
        Self {
            font_size_bits: font_size.to_bits(),
            pixels_per_point_bits: pixels_per_point.to_bits(),
        }
    }
}

/// One cardinal letter cropped from egui's font atlas: its alpha
/// coverage bitmap plus the on-screen size in points egui laid it
/// out at, so the GL quad is exactly the glyph egui would paint.
struct CardinalGlyph {
    size_points: egui::Vec2,
    width_px: usize,
    height_px: usize,
    alpha: Vec<u8>,
}
struct CardinalGlyphSet {
    key: CardinalGlyphKey,
    glyphs: [CardinalGlyph; 4],
}

/// Rasterise N/E/S/W through egui's own text layout and crop each
/// glyph's alpha bitmap out of the font atlas. `diagram_font` is
/// proportional, whose primary face in egui's default definitions
/// (the only definitions Atlas installs) is Ubuntu-Light; anything
/// else fails closed with no letters rather than a substitute face.
fn extract_cardinal_glyphs(ctx: &egui::Context, font: egui::FontId) -> Option<CardinalGlyphSet> {
    let key = CardinalGlyphKey::new(font.size, ctx.pixels_per_point());
    ctx.fonts_mut(|fonts| {
        let primary = fonts
            .definitions()
            .families
            .get(&egui::FontFamily::Proportional)
            .and_then(|names| names.first())?;
        if primary != "Ubuntu-Light" {
            return None;
        }
        // Lay out every letter first so all four glyphs are allocated
        // in the atlas before it is cloned for cropping.
        let mut galleys = Vec::with_capacity(CARDINALS.len());
        for (letter, _) in CARDINALS {
            let chr = letter.chars().next()?;
            if !fonts.has_glyph(&font, chr) {
                return None;
            }
            galleys.push(fonts.layout_no_wrap(
                letter.to_owned(),
                font.clone(),
                egui::Color32::WHITE,
            ));
        }
        let image = fonts.image();
        let mut glyphs = Vec::with_capacity(CARDINALS.len());
        for ((letter, _), galley) in CARDINALS.iter().zip(&galleys) {
            let glyph = galley.rows.first()?.glyphs.first()?;
            if glyph.chr != letter.chars().next()? || glyph.uv_rect.is_nothing() {
                return None;
            }
            let [min_x, min_y] = glyph.uv_rect.min.map(usize::from);
            let [max_x, max_y] = glyph.uv_rect.max.map(usize::from);
            if max_x <= min_x
                || max_y <= min_y
                || max_x > image.size[0]
                || max_y > image.size[1]
                || glyph.uv_rect.size.x <= 0.0
                || glyph.uv_rect.size.y <= 0.0
            {
                return None;
            }
            let mut alpha = Vec::with_capacity((max_x - min_x) * (max_y - min_y));
            for y in min_y..max_y {
                for x in min_x..max_x {
                    alpha.push(image.pixels[y * image.size[0] + x].a());
                }
            }
            if alpha.iter().all(|coverage| *coverage == 0) {
                return None;
            }
            glyphs.push(CardinalGlyph {
                size_points: glyph.uv_rect.size,
                width_px: max_x - min_x,
                height_px: max_y - min_y,
                alpha,
            });
        }
        Some(CardinalGlyphSet {
            key,
            glyphs: glyphs.try_into().ok()?,
        })
    })
}

#[cfg(test)]
fn test_cardinal_glyphs() -> Arc<CardinalGlyphSet> {
    let ctx = egui::Context::default();
    crate::apply_atlas_theme(&ctx, 18.0);
    let mut extracted = None;
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                extracted =
                    extract_cardinal_glyphs(ui.ctx(), crate::ui_polish::diagram_font(ui, 1.5));
            });
        },
    );
    Arc::new(extracted.expect("cardinal glyph extraction"))
}

/// Where a cardinal direction at the horizon lands on screen, with a
/// fade factor. Derived from the same background rays the backdrop
/// shader uses, so letters and horizon cannot drift apart: the
/// centre ray is forward, and the side rays carry the camera basis
/// scaled by aspect and the half-FOV tangent. `None` when the
/// direction is behind the camera or the horizon is out of frame
/// (looking steeply up or down), fading out near the frame edges
/// instead of popping or clamping to a wrong direction.
fn cardinal_ndc(rays: [V3; 3], direction: V3) -> Option<([f32; 2], f32)> {
    let forward = unit(rays[0]);
    let right = unit(rays[1]);
    let up = unit(rays[2]);
    let tangent = dot(rays[2], rays[2]).sqrt();
    let aspect = dot(rays[1], rays[1]).sqrt() / tangent.max(1e-6);
    let ahead = dot(direction, forward);
    if ahead <= 0.02 {
        return None;
    }
    let ndc = [
        dot(direction, right) / (ahead * aspect * tangent),
        dot(direction, up) / (ahead * tangent),
    ];
    let edge = ndc[0].abs().max(ndc[1].abs());
    let fade = ((1.12 - edge) / 0.2).clamp(0.0, 1.0);
    let fade = fade * fade * (3.0 - 2.0 * fade);
    (fade > 0.0).then_some((ndc, fade))
}

/// Faint theme-tinted letter colour over the horizon tone. The
/// backdrop is the same water blue in every theme, so dark themes
/// mix toward their text colour while light themes mix toward a
/// whitened accent (their near-black text would vanish into the
/// blue); both land at a similar low contrast against the horizon.
/// Edge fade is applied as quad alpha over the actual backdrop.
fn cardinal_color(palette: crate::ui_polish::Palette) -> [f32; 3] {
    let horizon = background_rgb(BACKGROUND_HORIZONTAL);
    let rgb = |color: egui::Color32| {
        [
            color.r() as f32 / 255.0,
            color.g() as f32 / 255.0,
            color.b() as f32 / 255.0,
        ]
    };
    let (tint, amount) = if palette.dark {
        (rgb(palette.text), 0.34)
    } else {
        let accent = rgb(palette.accent);
        (
            std::array::from_fn(|i| accent[i] + (1.0 - accent[i]) * 0.72),
            0.40,
        )
    };
    std::array::from_fn(|i| horizon[i] + (tint[i] - horizon[i]) * amount)
}

/// One cardinal glyph ready to draw: which letter's texture, its
/// interleaved NDC position + UV triangles, and the horizon edge
/// fade applied as alpha.
struct CardinalQuad {
    letter: usize,
    vertices: [f32; 24],
    fade: f32,
}

/// Texture quads for every cardinal letter currently in frame. Each
/// quad is the glyph's laid-out point size centred on its horizon
/// point: billboarded upright at a fixed screen size (27pt at the
/// default text size), never stretched by the viewport aspect, so
/// pixels stay square at any window shape.
fn cardinal_quads(
    rays: [V3; 3],
    glyphs: &CardinalGlyphSet,
    viewport_points: egui::Vec2,
) -> Vec<CardinalQuad> {
    if viewport_points.x <= 0.0 || viewport_points.y <= 0.0 {
        return Vec::new();
    }
    let mut quads = Vec::new();
    for (letter, (_, direction)) in CARDINALS.iter().enumerate() {
        let Some((centre, fade)) = cardinal_ndc(rays, *direction) else {
            continue;
        };
        let size = glyphs.glyphs[letter].size_points;
        // Point offsets from the horizon centre to NDC: x right,
        // y up, two NDC units spanning the viewport.
        let half = [size.x / viewport_points.x, size.y / viewport_points.y];
        let corners = [
            ([centre[0] - half[0], centre[1] + half[1]], [0.0, 0.0]),
            ([centre[0] + half[0], centre[1] + half[1]], [1.0, 0.0]),
            ([centre[0] + half[0], centre[1] - half[1]], [1.0, 1.0]),
            ([centre[0] - half[0], centre[1] - half[1]], [0.0, 1.0]),
        ];
        let mut vertices = [0.0; 24];
        for (slot, corner) in [0, 1, 2, 0, 2, 3].into_iter().enumerate() {
            vertices[slot * 4..slot * 4 + 2].copy_from_slice(&corners[corner].0);
            vertices[slot * 4 + 2..slot * 4 + 4].copy_from_slice(&corners[corner].1);
        }
        quads.push(CardinalQuad {
            letter,
            vertices,
            fade,
        });
    }
    quads
}

#[derive(Clone)]
pub(crate) struct Instance {
    pub id: u64,
    pub name: String,
    pub mesh: String,
    pub position: V3,
    /// Authoritative rotation, quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    pub bounds: [f32; 6],
    pub color: [f32; 3],
}
impl Instance {
    pub fn yaw_rotation(yaw_degrees: f32) -> [f32; 4] {
        crate::base_planner_rules::axis_angle_quaternion([0.0, 1.0, 0.0], yaw_degrees)
    }
    fn rotate(&self, point: V3) -> V3 {
        crate::base_planner_rules::rotate_quaternion(point, self.rotation)
    }
    fn inverse_rotate(&self, point: V3) -> V3 {
        let [x, y, z, w] = self.rotation;
        crate::base_planner_rules::rotate_quaternion(point, [-x, -y, -z, w])
    }
    fn transform(&self) -> [f32; 16] {
        let [x, y, z, w] = crate::base_planner_rules::normalize_quaternion(self.rotation)
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let p = self.position;
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y + w * z),
            2.0 * (x * z - w * y),
            0.0,
            2.0 * (x * y - w * z),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z + w * x),
            0.0,
            2.0 * (x * z + w * y),
            2.0 * (y * z - w * x),
            1.0 - 2.0 * (x * x + y * y),
            0.0,
            p[0],
            p[1],
            p[2],
            1.0,
        ]
    }
}
pub(crate) struct Interaction {
    pub rect: egui::Rect,
    matrix: [f32; 16],
    background_rays: [V3; 3],
    pub cursor: Option<V3>,
    pub hit: Option<u64>,
    pub surface: Option<V3>,
    pub ray: Option<(V3, V3)>,
    pub place: bool,
    pub remove: bool,
    pub inspect: bool,
    pub rotate: bool,
}
struct Geometry {
    bounds: [f32; 6],
    vao: glow::VertexArray,
    vertices: glow::Buffer,
    indices: glow::Buffer,
    count: i32,
    surface: Option<GpuSurface>,
    glass_materials: BTreeSet<usize>,
}
struct Graphics {
    background_program: glow::Program,
    background_vao: glow::VertexArray,
    background_centre: Option<glow::UniformLocation>,
    background_right: Option<glow::UniformLocation>,
    background_up: Option<glow::UniformLocation>,
    background_up_color: Option<glow::UniformLocation>,
    background_horizontal_color: Option<glow::UniformLocation>,
    background_down_color: Option<glow::UniformLocation>,
    cardinal_program: glow::Program,
    cardinal_vao: glow::VertexArray,
    cardinal_buffer: glow::Buffer,
    cardinal_glyph_sampler: Option<glow::UniformLocation>,
    cardinal_color_uniform: Option<glow::UniformLocation>,
    /// Uploaded glyph textures, keyed like the CPU glyph cache so a
    /// text-size or display-scale change re-uploads exactly once.
    cardinal_textures: Option<(CardinalGlyphKey, [glow::Texture; 4])>,
    program: glow::Program,
    matrix: Option<glow::UniformLocation>,
    transform: Option<glow::UniformLocation>,
    tint: Option<glow::UniformLocation>,
    material_color: Option<glow::UniformLocation>,
    textured: Option<glow::UniformLocation>,
    texture: Option<glow::UniformLocation>,
    alpha_mode: Option<glow::UniformLocation>,
    cutoff: Option<glow::UniformLocation>,
    premultiply: Option<glow::UniformLocation>,
    textures: std::collections::HashMap<String, glow::Texture>,
    meshes: BTreeMap<String, Geometry>,
    framebuffer: glow::Framebuffer,
    color: glow::Texture,
    depth: glow::Renderbuffer,
    size: [i32; 2],
}
/// CPU geometry is shared per model and queried only for clicks, not every
/// navigation frame. Bounding boxes alone select a room over its contents.
struct PickGeometry {
    bounds: [f32; 6],
    triangles: Vec<[V3; 3]>,
}
impl PickGeometry {
    fn new(mesh: &Mesh) -> Self {
        let point = |index: u32| {
            let at = index as usize * 24;
            std::array::from_fn(|i| {
                f32::from_ne_bytes(
                    mesh.vertices[at + i * 4..at + i * 4 + 4]
                        .try_into()
                        .unwrap(),
                )
            })
        };
        let triangles = mesh
            .indices
            .as_chunks::<12>()
            .0
            .iter()
            .map(|bytes| {
                std::array::from_fn(|i| {
                    point(u32::from_ne_bytes(
                        bytes[i * 4..i * 4 + 4].try_into().unwrap(),
                    ))
                })
            })
            .collect();
        Self {
            bounds: mesh.bounds,
            triangles,
        }
    }
    fn hit(&self, origin: V3, direction: V3, instance: &Instance) -> Option<f32> {
        let origin = instance.inverse_rotate(sub(origin, instance.position));
        let direction = instance.inverse_rotate(direction);
        self.triangles
            .iter()
            .filter_map(|t| {
                let a = sub(t[1], t[0]);
                let b = sub(t[2], t[0]);
                let p = cross(direction, b);
                let det = dot(a, p);
                if det.abs() < 1e-7 {
                    return None;
                }
                let inv = 1. / det;
                let v = sub(origin, t[0]);
                let u = dot(v, p) * inv;
                if !(0.0..=1.0).contains(&u) {
                    return None;
                }
                let q = cross(v, a);
                let w = dot(direction, q) * inv;
                if w < 0. || u + w > 1. {
                    return None;
                }
                let distance = dot(b, q) * inv;
                (distance > 1e-4).then_some(distance)
            })
            .min_by(f32::total_cmp)
    }
}
pub(crate) struct View {
    camera: Camera,
    speed: f32,
    gpu: Option<Arc<Mutex<Graphics>>>,
    #[allow(clippy::type_complexity)] // channel payload mirrors producer result
    pending: BTreeMap<String, mpsc::Receiver<Result<(Mesh, Option<ModelSurface>), String>>>,
    failed: BTreeMap<String, String>,
    picking: BTreeMap<String, PickGeometry>,
    /// Last extraction attempt, success or failure, so a failed
    /// extraction is not retried (and the font atlas not re-cloned)
    /// every frame at the same key.
    cardinal_glyph_cache: Option<(CardinalGlyphKey, Option<Arc<CardinalGlyphSet>>)>,
    root: PathBuf,
    pub error: Option<String>,
    pub textures: bool,
    pub transparency: bool,
}
impl View {
    pub fn new(root: PathBuf) -> Self {
        Self {
            camera: Camera {
                target: [0., 0., 0.],
                distance: 40.,
                position: [0., 8., 20.],
                first_person: true,
                ..Default::default()
            },
            speed: 10.,
            gpu: None,
            pending: BTreeMap::new(),
            failed: BTreeMap::new(),
            picking: BTreeMap::new(),
            cardinal_glyph_cache: None,
            root,
            error: None,
            textures: true,
            transparency: true,
        }
    }
    pub(crate) fn automation_view(
        &mut self,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if let Some(first) = args["first_person"].as_bool() {
            self.camera.set_first_person(first);
        }
        if let Some(p) = args.get("target") {
            self.camera.target = crate::mcp::point(p)?;
        }
        if let Some(n) = args["distance"].as_f64() {
            self.camera.distance = n as f32;
        }
        if let Some(n) = args["yaw"].as_f64() {
            self.camera.yaw = n as f32;
        }
        if let Some(n) = args["pitch"].as_f64() {
            self.camera.pitch = n as f32;
        }
        if let Some(v) = args["textures"].as_bool() {
            self.textures = v;
        }
        if let Some(v) = args["transparency"].as_bool() {
            self.transparency = v;
        }
        Ok(
            serde_json::json!({"target":self.camera.target,"distance":self.camera.distance,"yaw":self.camera.yaw,"pitch":self.camera.pitch,"first_person":self.camera.first_person,"textures":self.textures,"transparency":self.transparency,"render_error":self.error,"loading_models":self.pending.len(),"failed_models":self.failed,"render_ready":self.gpu.is_some()&&self.pending.is_empty()&&self.failed.is_empty()}),
        )
    }
    pub fn reset(&mut self) {
        self.camera = Camera {
            target: [0.; 3],
            distance: 40.,
            position: [0., 8., 20.],
            first_person: self.camera.first_person,
            ..Default::default()
        };
    }
    /// Frame loaded plans without changing the user's orbit/first-person mode.
    pub fn frame_plan(&mut self, positions: impl Iterator<Item = [f32; 3]>) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        let mut count = 0;
        for position in positions {
            count += 1;
            for axis in 0..3 {
                lo[axis] = lo[axis].min(position[axis] - 15.);
                hi[axis] = hi[axis].max(position[axis] + 30.);
            }
        }
        if count == 0 {
            return;
        }
        self.camera.target = std::array::from_fn(|i| (lo[i] + hi[i]) * 0.5);
        self.camera.distance = (0..3).map(|i| hi[i] - lo[i]).fold(40., f32::max) * 1.5;
        self.camera.position = add(
            self.camera.target,
            mul(self.camera.forward(), -self.camera.distance),
        );
    }
    pub fn invalidate(&mut self, gl: Option<&glow::Context>) {
        if let Some(gl) = gl {
            self.destroy(gl);
        }
        self.pending.clear();
        self.failed.clear();
        self.picking.clear();
        self.error = None;
    }
    pub fn controls(&mut self, ui: &mut egui::Ui) {
        crate::ui_polish::button_group(ui, |ui| {
            if ui.button("Reset View").clicked() {
                self.reset();
            }
            let mut first = self.camera.first_person;
            ui.selectable_value(&mut first, false, "Orbit");
            ui.selectable_value(&mut first, true, "First Person");
            if first != self.camera.first_person {
                self.camera.set_first_person(first);
            }
            if first {
                crate::ui_polish::wrapped_toolbar_slider(
                    ui,
                    egui::Slider::new(&mut self.speed, 1.0..=40.0)
                        .text("Speed")
                        .suffix(" m/s"),
                    "Speed",
                    "40.0 m/s",
                );
            }
            ui.menu_button("Keybinds", |ui| {
                let key = if cfg!(target_os = "macos") {
                    "Cmd"
                } else {
                    "Ctrl"
                };
                let undo = format!("{key} + Z");
                let redo = format!("{key} + Shift + Z");
                let copy = format!("{key} + C");
                let paste = format!("{key} + V");
                let cut = format!("{key} + X");
                crate::ui_polish::stat_grid(ui, "base-planner-keybinds", |ui| {
                    for (key, action) in [
                        (undo.as_str(), "Undo the last plan change"),
                        (redo.as_str(), "Redo the last undone change"),
                        (copy.as_str(), "Copy selected components and their contents"),
                        (
                            paste.as_str(),
                            "Paste components; select a room for interior pieces",
                        ),
                        (cut.as_str(), "Cut selected components and their contents"),
                        ("Left click", "Place a piece; select in Inspect mode"),
                        ("Right click", "Remove the piece under the cursor"),
                        (
                            "Double left click",
                            "Inspect a piece and manage its interior",
                        ),
                        ("R", "Rotate the selected catalogue piece"),
                        ("Up / Down", "Increase / decrease the building layer"),
                        ("Escape", "Cancel placement and clear selection"),
                        ("Shift + click", "Add or remove components from selection"),
                        (
                            "Delete / Backspace",
                            "Remove selected components and their contents",
                        ),
                        ("Left drag: Orbit", "Rotate the camera around the base"),
                        ("Right / middle drag: Orbit", "Pan the camera"),
                        ("Shift + left drag: Orbit", "Pan the camera"),
                        ("Mouse wheel: Orbit", "Zoom in / out"),
                        ("Left drag: First person", "Look Around"),
                        (
                            "W / A / S / D",
                            "Move the camera forward / left / back / right",
                        ),
                        ("Space / C", "Move the camera up / down"),
                        ("Shift", "Move the camera faster"),
                    ] {
                        ui.strong(key);
                        ui.label(action);
                        ui.end_row();
                    }
                });
            });
        });
    }
    pub fn interact_excluding(
        &mut self,
        ui: &mut egui::Ui,
        instances: &[Instance],
        height: f32,
        excluded: &[egui::Rect],
    ) -> Interaction {
        let response = ui.allocate_rect(visible_viewport(ui), egui::Sense::click_and_drag());
        let rect = response.rect;
        // Floating controls over the viewport own their
        // rectangles: dragging a slider or clicking a button
        // there must not orbit, zoom, place or remove.
        let excluded_pointer = ui.input(|i| {
            excluded.iter().any(|excluded| {
                i.pointer
                    .hover_pos()
                    .is_some_and(|pos| excluded.contains(pos))
                    || i.pointer
                        .press_origin()
                        .is_some_and(|pos| excluded.contains(pos))
            })
        });
        if !excluded_pointer && (response.clicked() || response.drag_started()) {
            response.request_focus();
        }
        let delta = ui.input(|i| i.pointer.delta());
        if excluded_pointer {
            // Floating control owns this pointer.
        } else if !self.camera.first_person
            && (response.dragged_by(egui::PointerButton::Secondary)
                || response.dragged_by(egui::PointerButton::Middle)
                || response.dragged() && ui.input(|i| i.modifiers.shift))
        {
            self.camera.pan(delta, rect.height());
        } else if response.dragged_by(egui::PointerButton::Primary) {
            self.camera.orbit(delta);
        }
        if response.hovered() && !excluded_pointer {
            let scroll = ui.input_mut(|i| {
                let y = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta = egui::Vec2::ZERO;
                i.raw_scroll_delta = egui::Vec2::ZERO;
                y
            });
            self.camera.zoom(scroll);
        }
        // Buttons may retain egui focus after a catalog click. Only editing
        // text should suppress the planner's global camera/rotation keys.
        let editing_text = ui
            .ctx()
            .memory(|m| m.focused())
            .and_then(|id| egui::TextEdit::load_state(ui.ctx(), id))
            .is_some();
        if !editing_text {
            let step = ui.input(|i| i.stable_dt.min(0.1) * if i.modifiers.shift { 3. } else { 1. })
                * if self.camera.first_person {
                    self.speed
                } else {
                    self.camera.distance * 0.5
                };
            let movement = super::wasd_movement(ui.ctx(), self.camera.yaw, step);
            if movement != [0.; 3] {
                if self.camera.first_person {
                    self.camera.position = add(self.camera.position, movement);
                } else {
                    self.camera.target = add(self.camera.target, movement);
                }
                ui.ctx().request_repaint();
            }
        }
        let aspect = rect.width().max(1.) / rect.height().max(1.);
        let matrix = self.camera.matrix(aspect);
        let background_rays = self.camera.background_rays(aspect);
        let ray = (!excluded_pointer)
            .then(|| response.hover_pos())
            .flatten()
            .filter(|_| rect.is_positive())
            .and_then(|p| {
                let ndc = [
                    (p.x - rect.left()) / rect.width() * 2. - 1.,
                    1. - (p.y - rect.top()) / rect.height() * 2.,
                ];
                Some((
                    world_from_depth(matrix, [ndc[0], ndc[1], -1.])?,
                    world_from_depth(matrix, [ndc[0], ndc[1], 1.])?,
                ))
            });
        let mut hit = None;
        let mut nearest = f32::INFINITY;
        if let Some((start, end)) = ray {
            let direction = unit(sub(end, start));
            let accurate = response.clicked_by(egui::PointerButton::Primary)
                || response.clicked_by(egui::PointerButton::Secondary)
                || response.double_clicked();
            for instance in instances {
                let distance = if accurate {
                    self.picking.get(&instance.mesh).and_then(|geometry| {
                        let mut bounds = instance.clone();
                        bounds.bounds = geometry.bounds;
                        hit_box(start, direction, &bounds)
                            .filter(|d| *d < nearest)
                            .and_then(|_| geometry.hit(start, direction, instance))
                    })
                } else {
                    let mut bounds = instance.clone();
                    if let Some(geometry) = self.picking.get(&instance.mesh) {
                        bounds.bounds = geometry.bounds;
                    }
                    hit_box(start, direction, &bounds)
                };
                if let Some(t) = distance
                    && t < nearest
                {
                    nearest = t;
                    hit = Some(instance.id);
                }
            }
        }
        let cursor = ray.and_then(|(start, end)| {
            let d = sub(end, start);
            if d[1].abs() < 1e-7 {
                return None;
            }
            let t = (height - start[1]) / d[1];
            (t >= 0.).then(|| add(start, mul(d, t)))
        });
        let surface = ray.and_then(|(start, end)| {
            nearest
                .is_finite()
                .then(|| add(start, mul(unit(sub(end, start)), nearest)))
        });
        Interaction {
            rect,
            matrix,
            background_rays,
            cursor,
            hit,
            surface,
            ray: ray.map(|(start, end)| (start, unit(sub(end, start)))),
            place: !excluded_pointer && response.clicked_by(egui::PointerButton::Primary),
            remove: !excluded_pointer && response.clicked_by(egui::PointerButton::Secondary),
            inspect: !excluded_pointer && response.double_clicked(),
            rotate: !editing_text && ui.input(|i| i.key_pressed(egui::Key::R)),
        }
    }
    fn load(&mut self, ui: &egui::Ui, gl: &glow::Context, instances: &[Instance]) {
        if self.gpu.is_none() {
            match Graphics::new(gl) {
                Ok(g) => self.gpu = Some(Arc::new(Mutex::new(g))),
                Err(e) => {
                    self.error = Some(e);
                    return;
                }
            }
        }
        let gpu = self.gpu.as_ref().unwrap();
        let names = mesh_names(instances);
        for name in &names {
            if gpu.lock().unwrap().meshes.contains_key(name)
                || self.pending.contains_key(name)
                || self.failed.contains_key(name)
            {
                continue;
            }
            // A single bounded worker queue prevents opening dozens of bundles/files
            // when a large saved plan is first displayed.
            if !self.pending.is_empty() {
                break;
            }
            let relative = Path::new(name);
            if !relative.starts_with("base-planner-models")
                || relative.is_absolute()
                || !crate::common::all_components_normal(relative)
            {
                self.failed
                    .insert(name.clone(), "Invalid model path".into());
                continue;
            }
            let (tx, rx) = mpsc::channel();
            self.pending.insert(name.clone(), rx);
            let path = self.root.join(relative);
            let root = self.root.clone();
            let ctx = ui.ctx().clone();
            let known: std::collections::HashSet<_> =
                gpu.lock().unwrap().textures.keys().cloned().collect();
            thread::spawn(move || {
                let result = path
                    .canonicalize()
                    .map_err(|e| e.to_string())
                    .and_then(|p| {
                        if p.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
                            read_authored_mesh(&p).and_then(|mesh| {
                                model_surface_folder_known(
                                    &p,
                                    &root,
                                    &root.join("base-planner-models/textures"),
                                    mesh,
                                    Some(&known),
                                )
                            })
                        } else {
                            Err("Model outside imported data folder".into())
                        }
                    });
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
        let ready: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(name, rx)| rx.try_recv().ok().map(|r| (name.clone(), r)))
            .collect();
        for (name, result) in ready {
            self.pending.remove(&name);
            let mut graphics = gpu.lock().unwrap();
            match result.and_then(|(m, surface)| {
                self.picking.insert(name.clone(), PickGeometry::new(&m));
                let mut geometry = Geometry::new(gl, &m)?;
                if let Some(surface) = surface {
                    geometry.attach_surface(gl, surface, &mut graphics.textures)?;
                }
                Ok(geometry)
            }) {
                Ok(g) => {
                    graphics.meshes.insert(name, g);
                }
                Err(e) => {
                    self.failed.insert(name, e);
                }
            }
            ui.ctx().request_repaint();
        }
        if !self.pending.is_empty() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
    /// Cardinal glyphs at the current text size and display scale,
    /// re-rasterised only when that cache key changes.
    fn cardinal_glyphs(&mut self, ui: &egui::Ui) -> Option<Arc<CardinalGlyphSet>> {
        let font = crate::ui_polish::diagram_font(ui, 1.5);
        let key = CardinalGlyphKey::new(font.size, ui.ctx().pixels_per_point());
        if self
            .cardinal_glyph_cache
            .as_ref()
            .is_none_or(|(cached, _)| *cached != key)
        {
            self.cardinal_glyph_cache =
                Some((key, extract_cardinal_glyphs(ui.ctx(), font).map(Arc::new)));
        }
        self.cardinal_glyph_cache
            .as_ref()
            .and_then(|(_, glyphs)| glyphs.clone())
    }
    pub fn paint(
        &mut self,
        ui: &egui::Ui,
        gl: Option<&Arc<glow::Context>>,
        input: &Interaction,
        instances: Arc<[Instance]>,
        ghost: Vec<Instance>,
    ) {
        if !input.rect.is_positive() {
            return;
        }
        ui.painter().rect_filled(input.rect, 0., VIEWPORT_FILL);
        let Some(gl) = gl else {
            return;
        };
        // Combine the ghost before loading: loading only the placed
        // instances never queued a never-placed piece's model, so its
        // placement preview stayed invisible until after the first
        // piece was placed (which finally triggered the load).
        let instances = with_ghost(instances, ghost);
        self.load(ui, gl, &instances);
        let Some(gpu) = self.gpu.clone() else {
            return;
        };
        let matrix = input.matrix;
        let background_rays = input.background_rays;
        let textures = self.textures;
        let transparency = self.transparency;
        let cardinal_color = cardinal_color(crate::ui_polish::current_palette());
        let cardinal_glyphs = self.cardinal_glyphs(ui);
        ui.painter().add(egui::PaintCallback {
            rect: input.rect,
            callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
                gpu.lock().unwrap().paint(
                    painter.gl(),
                    painter.intermediate_fbo(),
                    info,
                    matrix,
                    background_rays,
                    &instances,
                    textures,
                    transparency,
                    cardinal_color,
                    cardinal_glyphs.as_deref(),
                );
            })),
        });
        if !self.pending.is_empty() {
            crate::ui_polish::painted_label(
                ui.painter(),
                input.rect.left_top() + egui::vec2(12., 12.),
                egui::Align2::LEFT_TOP,
                "Loading models…",
                crate::ui_polish::diagram_font(ui, 0.83),
                crate::ui_polish::MUTED(),
                (input.rect.width() - 24.).max(1.),
            );
        }
        if let Some(error) = self.error.as_ref().or_else(|| self.failed.values().next()) {
            crate::ui_polish::painted_label(
                ui.painter(),
                input.rect.left_bottom() + egui::vec2(12., -12.),
                egui::Align2::LEFT_BOTTOM,
                error,
                crate::ui_polish::diagram_font(ui, 0.78),
                crate::ui_polish::RED(),
                (input.rect.width() - 24.).max(1.),
            );
        }
    }
    pub fn destroy(&mut self, gl: &glow::Context) {
        if let Some(g) = self.gpu.take() {
            g.lock().unwrap().destroy(gl);
        }
    }
}
/// Placed instances plus any placement-preview (ghost) instances.
/// Ghost-only frames paint the shared Arc directly when there is no
/// ghost; otherwise the ghost is appended after the placed pieces.
fn with_ghost(instances: Arc<[Instance]>, ghost: Vec<Instance>) -> Arc<[Instance]> {
    if ghost.is_empty() {
        instances
    } else {
        let mut combined = instances.to_vec();
        combined.extend(ghost);
        combined.into()
    }
}

/// Model names a frame needs loaded, ghost included: the preview of a
/// piece that has never been placed must load before it can show.
fn mesh_names(instances: &[Instance]) -> BTreeSet<String> {
    instances
        .iter()
        .map(|i| i.mesh.clone())
        .filter(|s| !s.is_empty())
        .collect()
}
fn hit_box(origin: V3, direction: V3, instance: &Instance) -> Option<f32> {
    let o = instance.inverse_rotate(sub(origin, instance.position));
    let d = instance.inverse_rotate(direction);
    let mut low = 0.0f32;
    let mut high = f32::INFINITY;
    for k in 0..3 {
        if d[k].abs() < 1e-8 {
            if o[k] < instance.bounds[k] || o[k] > instance.bounds[k + 3] {
                return None;
            }
        } else {
            let a = (instance.bounds[k] - o[k]) / d[k];
            let b = (instance.bounds[k + 3] - o[k]) / d[k];
            low = low.max(a.min(b));
            high = high.min(a.max(b));
            if high < low {
                return None;
            }
        }
    }
    Some(low)
}
/// Unity's glass shaders implement reflections and custom alpha math that this
/// compact viewer does not reproduce. Preview the imported tint with ordinary
/// alpha blending, while preserving opaque frames and decals. Authored
/// cull mode and tint alpha are kept exactly as imported (the interior
/// room pane is already two-sided at alpha 0.1; the exterior pane is
/// back-face culled at alpha 0.5). Only the blend equation is
/// approximated: authored ONE/ONE additive in this simple shader would
/// add the full tint, so ordinary alpha compositing stands in for the
/// native reflection shader, which is not executed.
pub(crate) fn planner_material_policy(
    name: &str,
    shader: &str,
    mut policy: MaterialPolicy,
) -> MaterialPolicy {
    let name = name.to_ascii_lowercase();
    let shader = shader.to_ascii_lowercase();
    // Older BZ sidecars can lack shader names. These are animated flood/fog
    // volumes, not opaque building panels or actual aquarium/filter surfaces.
    policy.hidden |= name.contains("waterfix")
        || shader.contains("waterfix")
        || name.starts_with("waterplane")
        || name.starts_with("x_waterplane")
        || name.starts_with("x_basewaterfog")
        || name.starts_with("underflood")
        || shader.contains("fogvolume")
        || shader.contains("waterplane");
    if preview_glass(&name, &shader, policy.hidden) {
        policy.alpha_mode = 2;
        policy.blend_src = 5;
        policy.blend_dst = 10;
        policy.depth_write = false;
        policy.premultiply = false;
    }
    // The same ONE/ONE blow-out applies to every alpha-blended
    // material, not only glass: authored additive in this simple
    // shader adds the full tint, so ordinary alpha compositing
    // stands in. Other blend equations are preserved exactly.
    if policy.alpha_mode == 2 && policy.blend_src == 1 && policy.blend_dst == 1 {
        policy.blend_src = 5;
        policy.blend_dst = 10;
        policy.premultiply = false;
    }
    policy
}

pub(crate) fn preview_glass(name: &str, shader: &str, hidden: bool) -> bool {
    let name = name.to_ascii_lowercase();
    let shader = shader.to_ascii_lowercase();
    (name.contains("glass") || shader.contains("glass") || name.ends_with("hatch_cover_02_alpha"))
        && !name.contains("frame")
        && !name.contains("decal")
        && !name.contains("waterfix")
        && !shader.contains("waterfix")
        && !hidden
}

/// Transparency is a glass-preview option. Alpha-cut decals and other special
/// effects still need their source alpha policy when glass is made opaque.
fn effective_alpha(policy: MaterialPolicy, glass: bool, transparency: bool) -> u8 {
    if glass && !transparency {
        0
    } else {
        policy.alpha_mode
    }
}

impl Geometry {
    fn attach_surface(
        &mut self,
        gl: &glow::Context,
        surface: ModelSurface,
        uploaded: &mut std::collections::HashMap<String, glow::Texture>,
    ) -> Result<(), String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &surface.uv_bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 2, glow::FLOAT, false, 8, 0);
            gl.bind_vertex_array(None);
            let mut materials = Vec::with_capacity(surface.materials.len());
            for (index, mut m) in surface.materials.into_iter().enumerate() {
                m.policy = planner_material_policy(&m.material_name, &m.shader_name, m.policy);
                if preview_glass(&m.material_name, &m.shader_name, m.policy.hidden) {
                    self.glass_materials.insert(index);
                }
                let cached = m
                    .texture
                    .as_ref()
                    .and_then(|name| uploaded.get(name))
                    .copied();
                let texture = if cached.is_some() {
                    cached
                } else if let Some(pixels) = m.pixels {
                    let texture = gl.create_texture()?;
                    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA as i32,
                        pixels.width() as i32,
                        pixels.height() as i32,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(pixels.as_raw())),
                    );
                    for parameter in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::LINEAR as i32);
                    }
                    for parameter in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, glow::REPEAT as i32);
                    }
                    Some(texture)
                } else {
                    None
                };
                if let (Some(name), Some(texture)) = (m.texture, texture) {
                    uploaded.insert(name, texture);
                }
                materials.push((texture, m.color, m.policy));
            }
            self.surface = Some(GpuSurface {
                shared_textures: true,
                buffer,
                materials,
                batches: surface.batches,
            });
        }
        Ok(())
    }
    fn new(gl: &glow::Context, mesh: &Mesh) -> Result<Self, String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let vao = gl.create_vertex_array()?;
            let vertices = gl.create_buffer()?;
            let indices = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertices));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &mesh.vertices, glow::STATIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(indices));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &mesh.indices, glow::STATIC_DRAW);
            for (i, offset) in [(0, 0), (1, 12)] {
                gl.enable_vertex_attrib_array(i);
                gl.vertex_attrib_pointer_f32(i, 3, glow::FLOAT, false, 24, offset);
            }
            gl.bind_vertex_array(None);
            Ok(Self {
                vao,
                vertices,
                indices,
                count: mesh.count,
                surface: None,
                glass_materials: BTreeSet::new(),
                bounds: mesh.bounds,
            })
        }
    }
}
impl Graphics {
    /// Compile and link one planner shader program.
    ///
    /// # Safety
    /// `gl` must be the current GL context.
    unsafe fn create_program(
        gl: &glow::Context,
        header: &str,
        vertex: &str,
        fragment: &str,
        attributes: &[(u32, &str)],
    ) -> Result<glow::Program, String> {
        // SAFETY: the caller guarantees a current GL context; every shader
        // handle created here is deleted before returning.
        unsafe {
            let program = gl.create_program()?;
            for (kind, body) in [
                (glow::VERTEX_SHADER, vertex),
                (glow::FRAGMENT_SHADER, fragment),
            ] {
                let shader = match gl.create_shader(kind) {
                    Ok(shader) => shader,
                    Err(error) => {
                        gl.delete_program(program);
                        return Err(error);
                    }
                };
                gl.shader_source(shader, &format!("{header}{body}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    gl.delete_program(program);
                    return Err(error);
                }
                gl.attach_shader(program, shader);
                gl.delete_shader(shader);
            }
            for (index, name) in attributes {
                gl.bind_attrib_location(program, *index, name);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                let error = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(error);
            }
            Ok(program)
        }
    }

    fn new(gl: &glow::Context) -> Result<Self, String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let header = if gl.version().is_embedded {
                "#version 300 es\nprecision highp float;\n"
            } else {
                "#version 330 core\n"
            };
            let background_program = Self::create_program(
                gl,
                header,
                "out vec2 v_ndc;void main(){vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));v_ndc=p*2.0-1.0;gl_Position=vec4(v_ndc,1.0,1.0);}",
                "in vec2 v_ndc;uniform vec3 u_centre;uniform vec3 u_right;uniform vec3 u_up;uniform vec3 u_up_color;uniform vec3 u_horizontal_color;uniform vec3 u_down_color;out vec4 out_color;void main(){vec3 direction=normalize(u_centre+u_right*v_ndc.x+u_up*v_ndc.y);float y=clamp(direction.y,-1.0,1.0);float amount=smoothstep(0.0,1.0,abs(y));vec3 target=y>=0.0?u_up_color:u_down_color;out_color=vec4(mix(u_horizontal_color,target,amount),1.0);}",
                &[],
            )?;
            let cardinal_program = match Self::create_program(
                gl,
                header,
                "in vec2 a_ndc;in vec2 a_uv;out vec2 v_uv;void main(){v_uv=a_uv;gl_Position=vec4(a_ndc,1.0,1.0);}",
                "in vec2 v_uv;uniform sampler2D u_glyph;uniform vec4 u_color;out vec4 out_color;void main(){out_color=vec4(u_color.rgb,u_color.a*texture(u_glyph,v_uv).a);}",
                &[(0, "a_ndc"), (1, "a_uv")],
            ) {
                Ok(program) => program,
                Err(error) => {
                    gl.delete_program(background_program);
                    return Err(error);
                }
            };
            let program = match Self::create_program(
                gl,
                header,
                "in vec3 a_pos;in vec3 a_normal;in vec2 a_uv;uniform mat4 u_matrix;uniform mat4 u_transform;out vec3 normal;out vec2 uv;void main(){normal=mat3(u_transform)*a_normal;uv=a_uv;gl_Position=u_matrix*u_transform*vec4(a_pos,1.0);}",
                "in vec3 normal;in vec2 uv;uniform vec3 u_tint;uniform vec4 u_color;uniform sampler2D u_texture;uniform float u_textured;uniform float u_alpha_mode;uniform float u_cutoff;uniform float u_premultiply;out vec4 out_color;void main(){vec4 c=u_color;if(u_textured>0.5){vec4 tex=texture(u_texture,uv);if(u_textured>1.5)c.a*=tex.a;else c*=tex;}if(u_alpha_mode<0.5)c.a=1.0;else if(u_alpha_mode<1.5){if(c.a<u_cutoff)discard;c.a=1.0;}else{if(c.a<0.001)discard;if(u_premultiply>0.5)c.rgb*=c.a;}float light=0.38+0.62*abs(dot(normalize(normal),normalize(vec3(-0.4,0.8,0.5))));out_color=vec4(c.rgb*u_tint*light,c.a);}",
                &[(0, "a_pos"), (1, "a_normal"), (2, "a_uv")],
            ) {
                Ok(program) => program,
                Err(error) => {
                    gl.delete_program(background_program);
                    gl.delete_program(cardinal_program);
                    return Err(error);
                }
            };
            let background_vao = match gl.create_vertex_array() {
                Ok(vao) => vao,
                Err(error) => {
                    gl.delete_program(background_program);
                    gl.delete_program(cardinal_program);
                    gl.delete_program(program);
                    return Err(error);
                }
            };
            let cardinal_vao = match gl.create_vertex_array() {
                Ok(vao) => vao,
                Err(error) => {
                    gl.delete_program(background_program);
                    gl.delete_program(cardinal_program);
                    gl.delete_program(program);
                    gl.delete_vertex_array(background_vao);
                    return Err(error);
                }
            };
            let cardinal_buffer = match gl.create_buffer() {
                Ok(buffer) => buffer,
                Err(error) => {
                    gl.delete_program(background_program);
                    gl.delete_program(cardinal_program);
                    gl.delete_program(program);
                    gl.delete_vertex_array(background_vao);
                    gl.delete_vertex_array(cardinal_vao);
                    return Err(error);
                }
            };
            gl.bind_vertex_array(Some(cardinal_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(cardinal_buffer));
            for (attribute, offset) in [(0, 0), (1, 8)] {
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_pointer_f32(attribute, 2, glow::FLOAT, false, 16, offset);
            }
            gl.bind_vertex_array(None);
            Ok(Self {
                background_centre: gl.get_uniform_location(background_program, "u_centre"),
                background_right: gl.get_uniform_location(background_program, "u_right"),
                background_up: gl.get_uniform_location(background_program, "u_up"),
                background_up_color: gl.get_uniform_location(background_program, "u_up_color"),
                background_horizontal_color: gl
                    .get_uniform_location(background_program, "u_horizontal_color"),
                background_down_color: gl.get_uniform_location(background_program, "u_down_color"),
                background_program,
                background_vao,
                cardinal_glyph_sampler: gl.get_uniform_location(cardinal_program, "u_glyph"),
                cardinal_color_uniform: gl.get_uniform_location(cardinal_program, "u_color"),
                cardinal_textures: None,
                cardinal_program,
                cardinal_vao,
                cardinal_buffer,
                matrix: gl.get_uniform_location(program, "u_matrix"),
                transform: gl.get_uniform_location(program, "u_transform"),
                tint: gl.get_uniform_location(program, "u_tint"),
                material_color: gl.get_uniform_location(program, "u_color"),
                textured: gl.get_uniform_location(program, "u_textured"),
                texture: gl.get_uniform_location(program, "u_texture"),
                alpha_mode: gl.get_uniform_location(program, "u_alpha_mode"),
                cutoff: gl.get_uniform_location(program, "u_cutoff"),
                premultiply: gl.get_uniform_location(program, "u_premultiply"),
                textures: {
                    // Keep a complete sampler binding even for untextured
                    // draws; some desktop drivers validate inactive branches.
                    let white = gl.create_texture()?;
                    gl.bind_texture(glow::TEXTURE_2D, Some(white));
                    gl.tex_image_2d(
                        glow::TEXTURE_2D,
                        0,
                        glow::RGBA as i32,
                        1,
                        1,
                        0,
                        glow::RGBA,
                        glow::UNSIGNED_BYTE,
                        glow::PixelUnpackData::Slice(Some(&[255, 255, 255, 255])),
                    );
                    for (parameter, value) in [
                        (glow::TEXTURE_MIN_FILTER, glow::NEAREST),
                        (glow::TEXTURE_MAG_FILTER, glow::NEAREST),
                        (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                        (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                        (glow::TEXTURE_BASE_LEVEL, 0),
                        (glow::TEXTURE_MAX_LEVEL, 0),
                    ] {
                        gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
                    }
                    std::collections::HashMap::from([("__white".into(), white)])
                },
                program,
                meshes: BTreeMap::new(),
                framebuffer: gl.create_framebuffer()?,
                color: gl.create_texture()?,
                depth: gl.create_renderbuffer()?,
                size: [0; 2],
            })
        }
    }
    #[allow(clippy::too_many_arguments)] // render entry point mirroring caller state
    fn paint(
        &mut self,
        gl: &glow::Context,
        destination: Option<glow::Framebuffer>,
        info: egui::PaintCallbackInfo,
        matrix: [f32; 16],
        background_rays: [V3; 3],
        instances: &[Instance],
        textures: bool,
        transparency: bool,
        cardinal_color: [f32; 3],
        cardinal_glyphs: Option<&CardinalGlyphSet>,
    ) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let previous_front_face = gl.get_parameter_i32(glow::FRONT_FACE) as u32;
            let previous_depth_test = gl.is_enabled(glow::DEPTH_TEST);
            let previous_depth_mask = gl.get_parameter_bool(glow::DEPTH_WRITEMASK);
            let previous_depth_func = gl.get_parameter_i32(glow::DEPTH_FUNC) as u32;
            let previous_blend = gl.is_enabled(glow::BLEND);
            let previous_blend_src_rgb = gl.get_parameter_i32(glow::BLEND_SRC_RGB) as u32;
            let previous_blend_dst_rgb = gl.get_parameter_i32(glow::BLEND_DST_RGB) as u32;
            let previous_blend_src_alpha = gl.get_parameter_i32(glow::BLEND_SRC_ALPHA) as u32;
            let previous_blend_dst_alpha = gl.get_parameter_i32(glow::BLEND_DST_ALPHA) as u32;
            let previous_cull_face = gl.is_enabled(glow::CULL_FACE);
            let previous_cull_face_mode = gl.get_parameter_i32(glow::CULL_FACE_MODE) as u32;
            #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
            let previous_program =
                std::num::NonZeroU32::new(gl.get_parameter_i32(glow::CURRENT_PROGRAM) as u32)
                    .map(glow::NativeProgram);
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            let previous_program: Option<glow::Program> = None;
            #[cfg(any(not(target_arch = "wasm32"), target_os = "emscripten"))]
            let previous_vertex_array =
                std::num::NonZeroU32::new(gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING) as u32)
                    .map(glow::NativeVertexArray);
            #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
            let previous_vertex_array: Option<glow::VertexArray> = None;
            let vp = info.viewport_in_pixels();
            let w = vp.width_px;
            let h = vp.height_px;
            if w <= 0 || h <= 0 {
                return;
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            if self.size != [w, h] {
                gl.bind_texture(glow::TEXTURE_2D, Some(self.color));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    w,
                    h,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MIN_FILTER,
                    glow::LINEAR as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::LINEAR as i32,
                );
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(self.color),
                    0,
                );
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(self.depth));
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, w, h);
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(self.depth),
                );
                self.size = [w, h];
            }
            gl.viewport(0, 0, w, h);
            let horizontal = background_rgb(BACKGROUND_HORIZONTAL);
            gl.clear_color(horizontal[0], horizontal[1], horizontal[2], 1.);
            gl.clear_depth_f32(1.);
            gl.depth_mask(true);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            // World-direction water backdrop: each pixel's colour follows
            // the Y component of its view direction, so pitching the
            // camera moves the horizon while yaw alone leaves it unchanged.
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.use_program(Some(self.background_program));
            gl.uniform_3_f32_slice(self.background_centre.as_ref(), &background_rays[0]);
            gl.uniform_3_f32_slice(self.background_right.as_ref(), &background_rays[1]);
            gl.uniform_3_f32_slice(self.background_up.as_ref(), &background_rays[2]);
            gl.uniform_3_f32_slice(
                self.background_up_color.as_ref(),
                &background_rgb(BACKGROUND_UP),
            );
            gl.uniform_3_f32_slice(self.background_horizontal_color.as_ref(), &horizontal);
            gl.uniform_3_f32_slice(
                self.background_down_color.as_ref(),
                &background_rgb(BACKGROUND_DOWN),
            );
            gl.bind_vertex_array(Some(self.background_vao));
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            // Cardinal letters on the horizon, still in the background
            // pass (no depth test or write): glyph alpha blends over
            // the backdrop gradient, and the scene drawn afterwards
            // always covers them.
            if let Some(glyphs) = cardinal_glyphs {
                let quads = cardinal_quads(background_rays, glyphs, info.viewport.size());
                if !quads.is_empty() && self.ensure_cardinal_textures(gl, glyphs) {
                    let textures = self.cardinal_textures.as_ref().unwrap().1;
                    gl.use_program(Some(self.cardinal_program));
                    gl.bind_vertex_array(Some(self.cardinal_vao));
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.cardinal_buffer));
                    gl.active_texture(glow::TEXTURE0);
                    gl.uniform_1_i32(self.cardinal_glyph_sampler.as_ref(), 0);
                    gl.enable(glow::BLEND);
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    for quad in &quads {
                        gl.bind_texture(glow::TEXTURE_2D, Some(textures[quad.letter]));
                        gl.uniform_4_f32_slice(
                            self.cardinal_color_uniform.as_ref(),
                            &[
                                cardinal_color[0],
                                cardinal_color[1],
                                cardinal_color[2],
                                quad.fade,
                            ],
                        );
                        let bytes: Vec<u8> = quad
                            .vertices
                            .iter()
                            .flat_map(|value| value.to_ne_bytes())
                            .collect();
                        gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
                        gl.draw_arrays(glow::TRIANGLES, 0, 6);
                    }
                }
            }
            gl.bind_vertex_array(previous_vertex_array);
            // Restore the caller's state, then apply the scene state below.
            if previous_depth_test {
                gl.enable(glow::DEPTH_TEST);
            } else {
                gl.disable(glow::DEPTH_TEST);
            }
            gl.depth_mask(previous_depth_mask);
            gl.depth_func(previous_depth_func);
            if previous_blend {
                gl.enable(glow::BLEND);
            } else {
                gl.disable(glow::BLEND);
            }
            gl.blend_func_separate(
                previous_blend_src_rgb,
                previous_blend_dst_rgb,
                previous_blend_src_alpha,
                previous_blend_dst_alpha,
            );
            if previous_cull_face {
                gl.enable(glow::CULL_FACE);
            } else {
                gl.disable(glow::CULL_FACE);
            }
            gl.cull_face(previous_cull_face_mode);
            gl.front_face(previous_front_face);
            gl.use_program(previous_program);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::CULL_FACE);
            gl.disable(glow::BLEND);
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(self.matrix.as_ref(), false, &matrix);
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(self.texture.as_ref(), 0);
            // Draw all opaque surfaces first. Glass is sorted across the entire
            // plan, not just within one room, so nearby panes do not hide one
            // another by writing an opaque depth rectangle.
            let mut draws = Vec::new();
            for instance in instances {
                let Some(mesh) = self.meshes.get(&instance.mesh) else {
                    continue;
                };
                // Conservative transformed bounds: cull only fully off-screen
                // objects, retaining walls when the camera is inside a room.
                let corners: [[f32; 4]; 8] = std::array::from_fn(|bits| {
                    let local = [
                        mesh.bounds[if bits & 1 == 0 { 0 } else { 3 }],
                        mesh.bounds[if bits & 2 == 0 { 1 } else { 4 }],
                        mesh.bounds[if bits & 4 == 0 { 2 } else { 5 }],
                    ];
                    let world = add(instance.rotate(local), instance.position);
                    std::array::from_fn(|r| {
                        matrix[r] * world[0]
                            + matrix[4 + r] * world[1]
                            + matrix[8 + r] * world[2]
                            + matrix[12 + r]
                    })
                });
                if (0..3).any(|axis| {
                    [-1., 1.]
                        .iter()
                        .any(|sign| corners.iter().all(|p| sign * p[axis] > p[3] * 1.02))
                }) {
                    continue;
                }
                if let Some(surface) = &mesh.surface {
                    for batch in &surface.batches {
                        let (_, _, policy) = surface.materials[batch.material];
                        if policy.hidden {
                            continue;
                        }
                        let center = add(instance.rotate(batch.center), instance.position);
                        let clip = [
                            matrix[2] * center[0]
                                + matrix[6] * center[1]
                                + matrix[10] * center[2]
                                + matrix[14],
                            matrix[3] * center[0]
                                + matrix[7] * center[1]
                                + matrix[11] * center[2]
                                + matrix[15],
                        ];
                        let depth = clip[0] / clip[1].max(1e-6);
                        draws.push((
                            instance,
                            mesh,
                            Some(batch),
                            effective_alpha(
                                policy,
                                mesh.glass_materials.contains(&batch.material),
                                transparency,
                            ) == 2,
                            depth,
                        ));
                    }
                } else {
                    draws.push((instance, mesh, None, false, 0.));
                }
            }
            draws.sort_by(|a, b| {
                a.3.cmp(&b.3).then_with(|| {
                    if a.3 {
                        b.4.total_cmp(&a.4)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
            });
            for (instance, mesh, batch, transparent, _) in draws {
                let transform = instance.transform();
                gl.uniform_matrix_4_f32_slice(self.transform.as_ref(), false, &transform);
                gl.uniform_3_f32_slice(self.tint.as_ref(), &instance.color);
                let (texture, material, policy) = batch
                    .and_then(|b| mesh.surface.as_ref().map(|s| s.materials[b.material]))
                    .unwrap_or((None, [1.; 4], MaterialPolicy::default()));
                let glass = batch.is_some_and(|b| mesh.glass_materials.contains(&b.material));
                let alpha_mode = effective_alpha(policy, glass, transparency);
                // Ghost tint remains readable rather than inheriting a dark
                // albedo. Material opacity still shows genuine glass openings.
                let colored = textures && instance.id != 0;
                gl.uniform_4_f32_slice(
                    self.material_color.as_ref(),
                    &if colored {
                        material
                    } else {
                        [1., 1., 1., material[3]]
                    },
                );
                gl.bind_texture(
                    glow::TEXTURE_2D,
                    texture.or_else(|| self.textures.get("__white").copied()),
                );
                gl.uniform_1_f32(
                    self.textured.as_ref(),
                    // Glass keeps its authored albedo like any
                    // other material; only the blend equation is
                    // approximated. Untextured-colour (ghost) mode
                    // still samples alpha so cutout/blended shapes
                    // keep their silhouette.
                    if texture.is_none() {
                        0.
                    } else if colored {
                        1.
                    } else if alpha_mode != 0 {
                        2.
                    } else {
                        0.
                    },
                );
                gl.uniform_1_f32(self.alpha_mode.as_ref(), alpha_mode as f32);
                gl.uniform_1_f32(self.cutoff.as_ref(), policy.cutoff);
                gl.uniform_1_f32(
                    self.premultiply.as_ref(),
                    if policy.premultiply { 1. } else { 0. },
                );
                if transparent {
                    gl.enable(glow::BLEND);
                    gl.blend_func_separate(
                        blend_factor(policy.blend_src),
                        blend_factor(policy.blend_dst),
                        glow::ONE,
                        glow::ONE_MINUS_SRC_ALPHA,
                    );
                } else {
                    gl.disable(glow::BLEND);
                }
                gl.depth_mask(if transparent {
                    policy.depth_write
                } else {
                    true
                });
                // Frame backfaces are not glass. Respect each source material's
                // sidedness so reverse interior polygons cannot plug a window.
                if policy.cull_mode == 1 || policy.cull_mode == 2 {
                    gl.enable(glow::CULL_FACE);
                    // Camera::matrix reflects the Unity world for OpenGL;
                    // that reflection reverses the screen-space winding.
                    gl.front_face(glow::CW);
                    gl.cull_face(if policy.cull_mode == 1 {
                        glow::FRONT
                    } else {
                        glow::BACK
                    });
                } else {
                    gl.disable(glow::CULL_FACE);
                }
                gl.bind_vertex_array(Some(mesh.vao));
                gl.draw_elements(
                    glow::TRIANGLES,
                    batch.map_or(mesh.count, |b| b.count),
                    glow::UNSIGNED_INT,
                    batch.map_or(0, |b| b.start * 4),
                );
            }
            gl.depth_mask(true);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.bind_vertex_array(None);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.framebuffer));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, destination);
            presentation_scissor(gl, &info);
            gl.blit_framebuffer(
                0,
                0,
                w,
                h,
                vp.left_px,
                vp.from_bottom_px,
                vp.left_px + w,
                vp.from_bottom_px + h,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, destination);
            gl.front_face(previous_front_face);
            if previous_depth_test {
                gl.enable(glow::DEPTH_TEST);
            } else {
                gl.disable(glow::DEPTH_TEST);
            }
            gl.depth_mask(previous_depth_mask);
            gl.depth_func(previous_depth_func);
            if previous_blend {
                gl.enable(glow::BLEND);
            } else {
                gl.disable(glow::BLEND);
            }
            gl.blend_func_separate(
                previous_blend_src_rgb,
                previous_blend_dst_rgb,
                previous_blend_src_alpha,
                previous_blend_dst_alpha,
            );
            if previous_cull_face {
                gl.enable(glow::CULL_FACE);
            } else {
                gl.disable(glow::CULL_FACE);
            }
            gl.cull_face(previous_cull_face_mode);
            gl.bind_vertex_array(previous_vertex_array);
            gl.use_program(previous_program);
        }
    }
    /// Upload the four glyph alpha bitmaps as textures, replacing
    /// the previous set only when the font-size/display-scale key
    /// changed. Failure leaves no partial set behind; the backdrop
    /// and base still draw without letters.
    ///
    /// # Safety
    /// `gl` must be the current GL context.
    unsafe fn ensure_cardinal_textures(
        &mut self,
        gl: &glow::Context,
        glyphs: &CardinalGlyphSet,
    ) -> bool {
        if self
            .cardinal_textures
            .as_ref()
            .is_some_and(|(key, _)| *key == glyphs.key)
        {
            return true;
        }
        // SAFETY: caller guarantees a current GL context; every
        // texture created here is either stored in
        // `cardinal_textures` or deleted before returning.
        unsafe {
            let mut textures = Vec::with_capacity(glyphs.glyphs.len());
            for glyph in &glyphs.glyphs {
                let texture = match gl.create_texture() {
                    Ok(texture) => texture,
                    Err(_) => {
                        for texture in textures {
                            gl.delete_texture(texture);
                        }
                        return false;
                    }
                };
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                // White RGB with the glyph coverage in alpha, the
                // same encoding as egui's font atlas.
                let bytes: Vec<u8> = glyph
                    .alpha
                    .iter()
                    .flat_map(|coverage| [255, 255, 255, *coverage])
                    .collect();
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA as i32,
                    glyph.width_px as i32,
                    glyph.height_px as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&bytes)),
                );
                for (parameter, value) in [
                    (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
                    (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
                    (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
                    (glow::TEXTURE_BASE_LEVEL, 0),
                    (glow::TEXTURE_MAX_LEVEL, 0),
                ] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
                }
                textures.push(texture);
            }
            let textures: [glow::Texture; 4] = match textures.try_into() {
                Ok(textures) => textures,
                Err(textures) => {
                    for texture in textures {
                        gl.delete_texture(texture);
                    }
                    return false;
                }
            };
            if let Some((_, old)) = self.cardinal_textures.replace((glyphs.key, textures)) {
                for texture in old {
                    gl.delete_texture(texture);
                }
            }
            true
        }
    }
    fn destroy(&mut self, gl: &glow::Context) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            for (_, g) in std::mem::take(&mut self.meshes) {
                gl.delete_vertex_array(g.vao);
                gl.delete_buffer(g.vertices);
                gl.delete_buffer(g.indices);
                if let Some(surface) = g.surface {
                    gl.delete_buffer(surface.buffer);
                }
            }
            for (_, texture) in self.textures.drain() {
                gl.delete_texture(texture);
            }
            if let Some((_, textures)) = self.cardinal_textures.take() {
                for texture in textures {
                    gl.delete_texture(texture);
                }
            }
            gl.delete_program(self.program);
            gl.delete_program(self.background_program);
            gl.delete_program(self.cardinal_program);
            gl.delete_vertex_array(self.background_vao);
            gl.delete_vertex_array(self.cardinal_vao);
            gl.delete_buffer(self.cardinal_buffer);
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.color);
            gl.delete_renderbuffer(self.depth);
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod native_tests {
    use super::*;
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

    /// The callback viewport can be larger than its visible central-panel clip.
    /// A framebuffer blit must preserve every sidebar pixel, including on Retina.
    #[test]
    #[ignore = "requires a macOS desktop OpenGL connection"]
    fn planner_blit_preserves_sidebar_pixels_at_multiple_display_scales() {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let mut format = std::ptr::null_mut();
            let mut context = std::ptr::null_mut();
            let mut count = 0;
            assert_eq!(
                CGLChoosePixelFormat([99, 0x3200, 73, 0].as_ptr(), &mut format, &mut count),
                0
            );
            assert_eq!(
                CGLCreateContext(format, std::ptr::null_mut(), &mut context),
                0
            );
            assert_eq!(CGLSetCurrentContext(context), 0);
            let gl = glow::Context::from_loader_function(|name| {
                dlsym(-2isize as *mut c_void, CString::new(name).unwrap().as_ptr())
            });
            let mut graphics = Graphics::new(&gl).unwrap();
            let target = gl.create_framebuffer().unwrap();
            let texture = gl.create_texture().unwrap();
            for scale in [1., 1.5, 2.] {
                let (width, height) = ((128. * scale) as i32, (96. * scale) as i32);
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    width,
                    height,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(None),
                );
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(texture),
                    0,
                );
                assert_eq!(
                    gl.check_framebuffer_status(glow::FRAMEBUFFER),
                    glow::FRAMEBUFFER_COMPLETE
                );
                gl.disable(glow::SCISSOR_TEST);
                gl.color_mask(true, true, true, true);
                gl.clear_color(1., 0., 1., 1.);
                gl.clear(glow::COLOR_BUFFER_BIT);
                let info = egui::PaintCallbackInfo {
                    viewport: egui::Rect::from_min_size(egui::pos2(10., 8.), egui::vec2(80., 64.)),
                    clip_rect: egui::Rect::from_min_size(
                        egui::pos2(24., 20.),
                        egui::vec2(40., 35.),
                    ),
                    pixels_per_point: scale,
                    screen_size_px: [width as u32, height as u32],
                };
                let clip = info.clip_rect_in_pixels();
                let viewport = info.viewport_in_pixels();
                let background_rays = Camera {
                    pitch: 0.,
                    ..Default::default()
                }
                .background_rays(80. / 64.);
                // Deliberately non-scene state: paint must restore it.
                gl.enable(glow::DEPTH_TEST);
                gl.depth_mask(false);
                gl.depth_func(glow::GREATER);
                gl.enable(glow::BLEND);
                gl.blend_func_separate(glow::SRC_ALPHA, glow::ONE, glow::ONE, glow::ZERO);
                gl.enable(glow::CULL_FACE);
                gl.cull_face(glow::FRONT);
                gl.front_face(glow::CCW);
                gl.use_program(Some(graphics.background_program));
                gl.bind_vertex_array(Some(graphics.background_vao));
                graphics.paint(
                    &gl,
                    Some(target),
                    info,
                    [
                        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                    ],
                    background_rays,
                    &[],
                    false,
                    false,
                    cardinal_color(crate::ui_polish::current_palette()),
                    // Exact backdrop-pixel proof: no cardinal letters.
                    None,
                );
                gl.finish();
                assert!(gl.is_enabled(glow::DEPTH_TEST));
                assert!(!gl.get_parameter_bool(glow::DEPTH_WRITEMASK));
                assert_eq!(gl.get_parameter_i32(glow::DEPTH_FUNC) as u32, glow::GREATER);
                assert!(gl.is_enabled(glow::BLEND));
                assert_eq!(
                    gl.get_parameter_i32(glow::BLEND_SRC_RGB) as u32,
                    glow::SRC_ALPHA
                );
                assert_eq!(gl.get_parameter_i32(glow::BLEND_DST_RGB) as u32, glow::ONE);
                assert_eq!(
                    gl.get_parameter_i32(glow::BLEND_SRC_ALPHA) as u32,
                    glow::ONE
                );
                assert_eq!(
                    gl.get_parameter_i32(glow::BLEND_DST_ALPHA) as u32,
                    glow::ZERO
                );
                assert!(gl.is_enabled(glow::CULL_FACE));
                assert_eq!(
                    gl.get_parameter_i32(glow::CULL_FACE_MODE) as u32,
                    glow::FRONT
                );
                assert_eq!(gl.get_parameter_i32(glow::FRONT_FACE) as u32, glow::CCW);
                assert_eq!(
                    gl.get_parameter_i32(glow::CURRENT_PROGRAM) as u32,
                    graphics.background_program.0.get()
                );
                assert_eq!(
                    gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING) as u32,
                    graphics.background_vao.0.get()
                );
                let mut pixels = vec![0u8; (width * height * 4) as usize];
                gl.read_pixels(
                    0,
                    0,
                    width,
                    height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixels)),
                );
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                for y in 0..height {
                    for x in 0..width {
                        let inside = x >= clip.left_px
                            && x < clip.left_px + clip.width_px
                            && y >= clip.from_bottom_px
                            && y < clip.from_bottom_px + clip.height_px;
                        let expected = if inside {
                            let ndc = [
                                ((x - viewport.left_px) as f32 + 0.5) / viewport.width_px as f32
                                    * 2.
                                    - 1.,
                                ((y - viewport.from_bottom_px) as f32 + 0.5)
                                    / viewport.height_px as f32
                                    * 2.
                                    - 1.,
                            ];
                            let color = background_color_for_ndc(background_rays, ndc);
                            [
                                (color[0] * 255.).round() as u8,
                                (color[1] * 255.).round() as u8,
                                (color[2] * 255.).round() as u8,
                                255,
                            ]
                        } else {
                            [255, 0, 255, 255]
                        };
                        let offset = ((y * width + x) * 4) as usize;
                        assert_eq!(
                            &pixels[offset..offset + 4],
                            &expected,
                            "scale {scale}, pixel ({x},{y}), inside={inside}"
                        );
                    }
                }
            }
            graphics.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            CGLSetCurrentContext(std::ptr::null_mut());
            CGLDestroyContext(context);
            CGLDestroyPixelFormat(format);
        }
    }

    /// Exercise the actual shader, depth target and blit across hover changes.
    /// This authored square contains no imported game geometry or media.
    #[test]
    #[ignore = "requires a macOS desktop OpenGL connection"]
    fn planner_white_geometry_survives_red_and_green_ghost_frames() {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let mut format = std::ptr::null_mut();
            let mut context = std::ptr::null_mut();
            let mut count = 0;
            assert_eq!(
                CGLChoosePixelFormat([99, 0x3200, 73, 0].as_ptr(), &mut format, &mut count),
                0
            );
            assert_eq!(
                CGLCreateContext(format, std::ptr::null_mut(), &mut context),
                0
            );
            assert_eq!(CGLSetCurrentContext(context), 0);
            let gl = glow::Context::from_loader_function(|name| {
                dlsym(-2isize as *mut c_void, CString::new(name).unwrap().as_ptr())
            });
            let mut graphics = Graphics::new(&gl).unwrap();
            let vertices: Vec<u8> = [
                [-0.75f32, 0.0, -0.75],
                [0.75, 0.0, -0.75],
                [0.75, 0.0, 0.75],
                [-0.75, 0.0, 0.75],
            ]
            .into_iter()
            .flat_map(|p| p.into_iter().chain([0.0f32, 1.0, 0.0]))
            .flat_map(f32::to_ne_bytes)
            .collect();
            let mesh = Mesh {
                signature: "synthetic-planner-proof".into(),
                original_indices: 6,
                vertices,
                indices: [0u32, 1, 2, 0, 2, 3]
                    .into_iter()
                    .flat_map(u32::to_ne_bytes)
                    .collect(),
                count: 6,
                bounds: [-0.75, 0.0, -0.75, 0.75, 0.0, 0.75],
            };
            graphics
                .meshes
                .insert("square".into(), Geometry::new(&gl, &mesh).unwrap());
            let target = gl.create_framebuffer().unwrap();
            let texture = gl.create_texture().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                128,
                128,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            assert_eq!(
                gl.check_framebuffer_status(glow::FRAMEBUFFER),
                glow::FRAMEBUFFER_COMPLETE
            );
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(128., 128.));
            let matrix = [
                1., 0., 0., 0., 0., 0., -0.1, 0., 0., 1., 0., 0., 0., 0., 0., 1.,
            ];
            let base = Instance {
                id: 1,
                name: "Square".into(),
                mesh: "square".into(),
                position: [0.; 3],
                rotation: Instance::yaw_rotation(0.),
                bounds: mesh.bounds,
                color: [1.; 3],
            };
            let mut colors = Vec::new();
            for tint in [
                None,
                Some(crate::ui_polish::color_tint(crate::ui_polish::RED())),
                None,
                Some(crate::ui_polish::color_tint(crate::ui_polish::GREEN())),
                None,
            ] {
                let mut instances = vec![base.clone()];
                if let Some(color) = tint {
                    instances.push(Instance {
                        id: 0,
                        position: [0., 0.1, 0.],
                        color,
                        ..base.clone()
                    });
                }
                graphics.paint(
                    &gl,
                    Some(target),
                    egui::PaintCallbackInfo {
                        viewport: rect,
                        clip_rect: rect,
                        pixels_per_point: 1.,
                        screen_size_px: [128, 128],
                    },
                    matrix,
                    Camera {
                        pitch: 0.,
                        ..Default::default()
                    }
                    .background_rays(1.),
                    &instances,
                    true,
                    true,
                    cardinal_color(crate::ui_polish::current_palette()),
                    Some(&test_cardinal_glyphs()),
                );
                gl.finish();
                let mut pixel = [0u8; 4];
                gl.read_pixels(
                    64,
                    64,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                colors.push(pixel);
            }
            eprintln!("Planner white/red/white/green/white pixel proof: {colors:?}");
            assert!(
                colors[0][0] > 120 && colors[0][0] == colors[0][1] && colors[0][1] == colors[0][2]
            );
            assert!(u16::from(colors[1][0]) > u16::from(colors[1][1]) * 4);
            assert!(u16::from(colors[3][1]) > u16::from(colors[3][0]) * 4);
            assert_eq!(colors[0], colors[2]);
            assert_eq!(colors[0], colors[4]);
            // The same authored plane now carries a synthetic one-pixel glass
            // texture. Verify the shader samples albedo, blends over water blue,
            // and independently disables transparency and base texture colour.
            let mut geometry = graphics.meshes.remove("square").unwrap();
            geometry
                .attach_surface(
                    &gl,
                    ModelSurface {
                        uv: vec![[0., 0.]; 4],
                        uv_file: None,
                        uv_bytes: [0f32; 8].into_iter().flat_map(f32::to_ne_bytes).collect(),
                        materials: vec![SurfaceMaterial {
                            texture: Some("synthetic-glass.png".into()),
                            color: [1.; 4],
                            material_name: "synthetic glass".into(),
                            shader_name: String::new(),
                            scale: [1.; 2],
                            offset: [0.; 2],
                            pixels: Some(Arc::new(image::RgbaImage::from_pixel(
                                1,
                                1,
                                image::Rgba([64, 192, 128, 128]),
                            ))),
                            source_policy: None,
                            policy: MaterialPolicy {
                                alpha_mode: 2,
                                blend_src: 5,
                                blend_dst: 10,
                                depth_write: false,
                                ..Default::default()
                            },
                        }],
                        batches: vec![SurfaceBatch {
                            start: 0,
                            count: 6,
                            material: 0,
                            center: [0.; 3],
                            bounds: mesh.bounds,
                        }],
                    },
                    &mut graphics.textures,
                )
                .unwrap();
            graphics.meshes.insert("square".into(), geometry);
            let mut material_colors = Vec::new();
            for (textures, transparency) in [(true, true), (true, false), (false, true)] {
                graphics.paint(
                    &gl,
                    Some(target),
                    egui::PaintCallbackInfo {
                        viewport: rect,
                        clip_rect: rect,
                        pixels_per_point: 1.,
                        screen_size_px: [128, 128],
                    },
                    matrix,
                    Camera {
                        pitch: 0.,
                        ..Default::default()
                    }
                    .background_rays(1.),
                    std::slice::from_ref(&base),
                    textures,
                    transparency,
                    cardinal_color(crate::ui_polish::current_palette()),
                    Some(&test_cardinal_glyphs()),
                );
                gl.finish();
                let mut pixel = [0u8; 4];
                gl.read_pixels(
                    64,
                    64,
                    1,
                    1,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(&mut pixel)),
                );
                assert_eq!(gl.get_error(), glow::NO_ERROR);
                material_colors.push(pixel);
            }
            eprintln!("Planner glass/opaque/untextured pixel proof: {material_colors:?}");
            assert!(material_colors[0][1] > material_colors[0][0] * 2);
            assert!(material_colors[1][1] > material_colors[0][1]);
            assert!(material_colors[2][0] > material_colors[0][0] + 50);
            let mut water = [0u8; 4];
            gl.read_pixels(
                0,
                0,
                1,
                1,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut water)),
            );
            let expected_water = background_color_for_ndc(
                Camera {
                    pitch: 0.,
                    ..Default::default()
                }
                .background_rays(1.),
                [-127. / 128., -127. / 128.],
            );
            assert_eq!(
                water,
                [
                    (expected_water[0] * 255.).round() as u8,
                    (expected_water[1] * 255.).round() as u8,
                    (expected_water[2] * 255.).round() as u8,
                    255,
                ]
            );
            graphics.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            CGLSetCurrentContext(std::ptr::null_mut());
            CGLDestroyContext(context);
            CGLDestroyPixelFormat(format);
        }
    }

    /// Optional visual proof of real imported data through the normal planner
    /// instance assembly and material reader. Output remains private to the task.
    #[test]
    #[ignore = "requires imported game fixture and a macOS desktop OpenGL connection"]
    fn planner_imported_scene_visual_proof() {
        let root =
            PathBuf::from(std::env::var("ATLAS_TEST_BASE_PLANNER").expect("fixture data root"));
        let state = PathBuf::from(
            std::env::var("ATLAS_TEST_BASE_PLANNER_STATE").expect("fixture state directory"),
        );
        let output =
            PathBuf::from(std::env::var("ATLAS_PLANNER_RENDER_PATH").expect("private output PNG"));
        let instances = crate::base_planner::preview_scene(root.clone(), state);
        assert!(!instances.is_empty());
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let mut format = std::ptr::null_mut();
            let mut context = std::ptr::null_mut();
            let mut count = 0;
            assert_eq!(
                CGLChoosePixelFormat([99, 0x3200, 73, 0].as_ptr(), &mut format, &mut count),
                0
            );
            assert_eq!(
                CGLCreateContext(format, std::ptr::null_mut(), &mut context),
                0
            );
            assert_eq!(CGLSetCurrentContext(context), 0);
            let gl = glow::Context::from_loader_function(|name| {
                dlsym(-2isize as *mut c_void, CString::new(name).unwrap().as_ptr())
            });
            let mut graphics = Graphics::new(&gl).unwrap();
            let names: BTreeSet<_> = instances.iter().map(|i| i.mesh.as_str()).collect();
            for name in &names {
                let path = root.join(name);
                let mesh =
                    read_authored_mesh(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
                let known = graphics.textures.keys().cloned().collect();
                let (mesh, surface) = model_surface_folder_known(
                    &path,
                    &root,
                    &root.join("base-planner-models/textures"),
                    mesh,
                    Some(&known),
                )
                .unwrap();
                assert!(surface.is_some(), "{name} has no material sidecar");
                let mut geometry = Geometry::new(&gl, &mesh).unwrap();
                if let Some(surface) = surface {
                    geometry
                        .attach_surface(&gl, surface, &mut graphics.textures)
                        .unwrap();
                }
                graphics.meshes.insert(name.to_string(), geometry);
            }
            let (width, height) = (1024, 768);
            let target = gl.create_framebuffer().unwrap();
            let texture = gl.create_texture().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            assert_eq!(
                gl.check_framebuffer_status(glow::FRAMEBUFFER),
                glow::FRAMEBUFFER_COMPLETE
            );
            let camera_target = std::env::var("ATLAS_PLANNER_CAMERA_TARGET")
                .ok()
                .and_then(|v| serde_json::from_str::<[f32; 3]>(&v).ok())
                .unwrap_or([10., -1., 5.]);
            let distance = std::env::var("ATLAS_PLANNER_CAMERA_DISTANCE")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(45.);
            let camera = Camera {
                target: camera_target,
                distance,
                pitch: std::env::var("ATLAS_PLANNER_CAMERA_PITCH")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.85),
                ..Default::default()
            };
            let rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width as f32, height as f32),
            );
            graphics.paint(
                &gl,
                Some(target),
                egui::PaintCallbackInfo {
                    viewport: rect,
                    clip_rect: rect,
                    pixels_per_point: 1.,
                    screen_size_px: [width as u32, height as u32],
                },
                camera.matrix(width as f32 / height as f32),
                camera.background_rays(width as f32 / height as f32),
                &instances,
                true,
                true,
                cardinal_color(crate::ui_polish::current_palette()),
                Some(&test_cardinal_glyphs()),
            );
            gl.finish();
            let mut pixels = vec![0u8; width as usize * height as usize * 4];
            gl.read_pixels(
                0,
                0,
                width,
                height,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            let background_rays = camera.background_rays(width as f32 / height as f32);
            let covered = pixels
                .as_chunks::<4>()
                .0
                .iter()
                .enumerate()
                .filter(|(index, pixel)| {
                    let x = index % width as usize;
                    let y = index / width as usize;
                    let expected = background_color_for_ndc(
                        background_rays,
                        [
                            (x as f32 + 0.5) / width as f32 * 2. - 1.,
                            (y as f32 + 0.5) / height as f32 * 2. - 1.,
                        ],
                    );
                    (0..3).any(|channel| {
                        (pixel[channel] as f32 - expected[channel] * 255.).abs() > 8.
                    })
                })
                .count();
            assert!(
                covered > 5000,
                "Imported scene was not visibly rendered ({covered} pixels)"
            );
            let mut image =
                image::RgbaImage::from_raw(width as u32, height as u32, pixels).unwrap();
            image::imageops::flip_vertical_in_place(&mut image);
            image.save(&output).unwrap();
            eprintln!(
                "Rendered {} instances / {} meshes / {} non-water pixels to {}",
                instances.len(),
                names.len(),
                covered,
                output.display()
            );
            graphics.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(texture);
            CGLSetCurrentContext(std::ptr::null_mut());
            CGLDestroyContext(context);
            CGLDestroyPixelFormat(format);
        }
    }
}

#[cfg(test)]
mod material_policy_tests {
    #[test]
    fn old_below_zero_flood_materials_are_hidden_without_hiding_real_water_equipment() {
        for name in [
            "WaterPlaneBase",
            "WaterPlaneBaseCorridor",
            "WaterPlaneBaseRoomObs",
            "x_BaseWaterFog_BaseRoom",
        ] {
            assert!(super::planner_material_policy(name, "", Default::default()).hidden);
        }
        for name in [
            "Water_Filtration_Machine",
            "Water_Filtration_Machine_glass",
            "Large_room_exterior_glass",
            "WaterPark_glass",
        ] {
            assert!(!super::planner_material_policy(name, "", Default::default()).hidden);
        }
    }

    use super::*;
    #[test]
    fn glass_uses_tint_opacity_without_additive_white_or_cutout() {
        for source in [
            MaterialPolicy {
                alpha_mode: 2,
                blend_src: 1,
                blend_dst: 1,
                ..Default::default()
            },
            MaterialPolicy {
                alpha_mode: 1,
                blend_src: 5,
                blend_dst: 10,
                ..Default::default()
            },
        ] {
            let preview = planner_material_policy("Base_window_glass", "", source);
            assert_eq!(
                (preview.alpha_mode, preview.blend_src, preview.blend_dst),
                (2, 5, 10)
            );
            assert!(!preview.depth_write);
            // Authored culling is preserved, never forced two-sided.
            assert_eq!(preview.cull_mode, source.cull_mode);
        }
    }
    #[test]
    fn additive_alpha_blend_uses_ordinary_compositing() {
        let hologram = planner_material_policy(
            "hologram",
            "",
            MaterialPolicy {
                alpha_mode: 2,
                blend_src: 1,
                blend_dst: 1,
                ..Default::default()
            },
        );
        assert_eq!((hologram.blend_src, hologram.blend_dst), (5, 10));
        assert!(!hologram.premultiply);
        // Authored depth writing is not the glass approximation.
        assert!(hologram.depth_write);
        // Other equations and non-blended modes are preserved.
        for source in [
            MaterialPolicy {
                alpha_mode: 2,
                blend_src: 1,
                blend_dst: 10,
                premultiply: true,
                ..Default::default()
            },
            MaterialPolicy {
                alpha_mode: 1,
                blend_src: 1,
                blend_dst: 1,
                ..Default::default()
            },
            MaterialPolicy {
                alpha_mode: 0,
                blend_src: 1,
                blend_dst: 1,
                ..Default::default()
            },
        ] {
            let preview = planner_material_policy("panel", "", source);
            assert_eq!(
                (preview.blend_src, preview.blend_dst, preview.premultiply),
                (source.blend_src, source.blend_dst, source.premultiply)
            );
        }
    }
    #[test]
    fn glass_toggle_preserves_frame_decal_and_non_glass_blending() {
        assert!(!preview_glass("Base_window_glass_frame", "", false));
        assert!(!preview_glass("Base_glass_decal", "", false));
        assert!(!preview_glass(
            "x_waterfix_glass",
            "GlassExteriorWaterFix",
            true
        ));
        // Glass identified by shader alone still previews as glass.
        assert!(preview_glass(
            "Base_interior_window_side_01",
            "UWE/Glass",
            false
        ));
        assert_eq!(
            effective_alpha(
                MaterialPolicy {
                    alpha_mode: 1,
                    ..Default::default()
                },
                false,
                false
            ),
            1
        );
        assert_eq!(
            effective_alpha(
                MaterialPolicy {
                    alpha_mode: 2,
                    ..Default::default()
                },
                false,
                false
            ),
            2
        );
        assert_eq!(
            effective_alpha(
                MaterialPolicy {
                    alpha_mode: 2,
                    ..Default::default()
                },
                true,
                false
            ),
            0
        );
    }
}

#[cfg(test)]
mod ghost_preview_tests {
    use super::*;

    fn instance(id: u64, mesh: &str) -> Instance {
        Instance {
            id,
            name: String::new(),
            mesh: mesh.into(),
            position: [0.; 3],
            rotation: Instance::yaw_rotation(0.),
            bounds: [0.; 6],
            color: [1.; 3],
        }
    }

    #[test]
    fn instance_transform_uses_full_quaternion() {
        let mut item = instance(1, "mesh");
        item.position = [10., 20., 30.];
        item.rotation = crate::base_planner_rules::axis_angle_quaternion([1., 0., 0.], 90.);
        let rotated = item.rotate([0., 1., 0.]);
        assert!(rotated[0].abs() < 0.001);
        assert!(rotated[1].abs() < 0.001);
        assert!((rotated[2] - 1.).abs() < 0.001);
        let inverse = item.inverse_rotate(rotated);
        assert!((inverse[1] - 1.).abs() < 0.001);
        let transform = item.transform();
        assert_eq!(&transform[12..15], &[10., 20., 30.]);
        // Column-major Y basis is the rotated local +Y axis.
        assert!(transform[4].abs() < 0.001);
        assert!(transform[5].abs() < 0.001);
        assert!((transform[6] - 1.).abs() < 0.001);
    }

    #[test]
    fn ghost_model_loads_before_any_piece_is_placed() {
        // Regression: paint loaded only placed instances, so the
        // preview of a never-placed piece never queued its model and
        // stayed invisible until after the first placement.
        let frame = with_ghost(
            Arc::from([] as [Instance; 0]),
            vec![instance(0, "base-planner-models/room.atlasmesh")],
        );
        assert_eq!(frame.len(), 1);
        assert_eq!(
            mesh_names(&frame),
            BTreeSet::from(["base-planner-models/room.atlasmesh".to_owned()])
        );
        // Placed pieces keep their order ahead of the ghost, and a
        // ghost-free frame reuses the shared instances unchanged.
        let placed: Arc<[Instance]> = vec![instance(1, "placed.atlasmesh")].into();
        let frame = with_ghost(placed.clone(), vec![instance(0, "ghost.atlasmesh")]);
        assert_eq!(frame.iter().map(|i| i.id).collect::<Vec<_>>(), vec![1, 0]);
        assert!(Arc::ptr_eq(
            &placed,
            &with_ghost(placed.clone(), Vec::new())
        ));
    }
}

#[cfg(test)]
mod background_tests {
    use super::*;

    fn camera(pitch: f32, yaw: f32) -> Camera {
        Camera {
            pitch,
            yaw,
            ..Default::default()
        }
    }

    fn assert_color(actual: [f32; 3], expected: [u8; 3]) {
        for (actual, expected) in actual.into_iter().zip(background_rgb(expected)) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn background_endpoints_and_horizon_use_approved_colours() {
        assert_color(background_color(1.0), BACKGROUND_UP);
        assert_color(background_color(0.0), BACKGROUND_HORIZONTAL);
        assert_color(background_color(-1.0), BACKGROUND_DOWN);

        let rays = camera(0.0, 0.4).background_rays(1.6);
        assert_color(
            background_color_for_ndc(rays, [0.0, 0.0]),
            BACKGROUND_HORIZONTAL,
        );
        let top = background_color_for_ndc(rays, [0.0, 1.0]);
        let bottom = background_color_for_ndc(rays, [0.0, -1.0]);
        let horizontal = background_rgb(BACKGROUND_HORIZONTAL);
        for channel in 0..3 {
            assert!(top[channel] > horizontal[channel]);
            assert!(bottom[channel] < horizontal[channel]);
        }
    }

    #[test]
    fn looking_down_darkens_and_looking_up_lightens_whole_background() {
        let horizontal = background_rgb(BACKGROUND_HORIZONTAL);
        for (pitch, lighter) in [(1.52, false), (-1.52, true)] {
            let rays = camera(pitch, 0.7).background_rays(1.6);
            for ndc in [
                [-1.0, -1.0],
                [1.0, -1.0],
                [0.0, 0.0],
                [-1.0, 1.0],
                [1.0, 1.0],
            ] {
                let color = background_color_for_ndc(rays, ndc);
                for channel in 0..3 {
                    if lighter {
                        assert!(color[channel] > horizontal[channel], "{pitch} {ndc:?}");
                    } else {
                        assert!(color[channel] < horizontal[channel], "{pitch} {ndc:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn yaw_alone_does_not_change_background_colour() {
        for ndc in [[-1.0, -1.0], [0.25, -0.5], [0.0, 0.0], [1.0, 1.0]] {
            let expected = background_color_for_ndc(camera(0.7, 0.0).background_rays(1.6), ndc);
            for yaw in [0.8, 2.4, -1.7] {
                let actual = background_color_for_ndc(camera(0.7, yaw).background_rays(1.6), ndc);
                for channel in 0..3 {
                    assert!(
                        (actual[channel] - expected[channel]).abs() < 1e-6,
                        "yaw {yaw}, ndc {ndc:?}, channel {channel}"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod cardinal_tests {
    use super::*;

    fn camera(pitch: f32, yaw: f32) -> Camera {
        Camera {
            pitch,
            yaw,
            ..Default::default()
        }
    }

    fn placement(pitch: f32, yaw: f32, letter: &str) -> Option<([f32; 2], f32)> {
        let direction = CARDINALS
            .iter()
            .find(|(name, _)| *name == letter)
            .unwrap()
            .1;
        cardinal_ndc(camera(pitch, yaw).background_rays(1.6), direction)
    }

    #[test]
    fn cardinal_directions_match_map_axes() {
        // +X east, +Z north, matching the 2D map compass and
        // Camera::basis. Forward is [-cos(pitch)sin(yaw), -sin(pitch),
        // -cos(pitch)cos(yaw)], so level views face north at yaw PI,
        // east at -PI/2, south at 0 and west at PI/2.
        assert_eq!(
            CARDINALS,
            [
                ("N", [0.0, 0.0, 1.0]),
                ("E", [1.0, 0.0, 0.0]),
                ("S", [0.0, 0.0, -1.0]),
                ("W", [-1.0, 0.0, 0.0]),
            ]
        );
        for (letter, yaw) in [
            ("N", std::f32::consts::PI),
            ("E", -std::f32::consts::FRAC_PI_2),
            ("S", 0.0),
            ("W", std::f32::consts::FRAC_PI_2),
        ] {
            let (ndc, fade) = placement(0.0, yaw, letter).unwrap();
            assert!(
                ndc[0].abs() < 1e-5 && ndc[1].abs() < 1e-5,
                "{letter} facing it must centre on the horizon, got {ndc:?}"
            );
            assert_eq!(fade, 1.0);
            // The opposite cardinal is behind the camera.
            let opposite = match letter {
                "N" => "S",
                "S" => "N",
                "E" => "W",
                _ => "E",
            };
            assert!(placement(0.0, yaw, opposite).is_none(), "{opposite}");
        }
    }

    #[test]
    fn cardinal_placement_matches_projection_matrix() {
        // A point far away at eye level in the cardinal direction
        // must project where the letter is centred, for orbit and
        // first-person cameras alike: signs cannot be mirrored.
        for (pitch, yaw) in [(0.0, 2.6), (0.25, -1.1), (-0.2, 0.4), (0.15, 1.9)] {
            let cam = camera(pitch, yaw);
            let matrix = cam.matrix(1.6);
            let eye = cam.eye();
            for (letter, direction) in CARDINALS {
                let Some((ndc, _)) = cardinal_ndc(cam.background_rays(1.6), direction) else {
                    continue;
                };
                let point = add(eye, mul(direction, 5000.0));
                let v = [point[0], point[1], point[2], 1.0];
                let clip: [f32; 4] =
                    std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * v[c]).sum());
                assert!(clip[3] > 0.0, "{letter} pitch {pitch} yaw {yaw}");
                let projected = [clip[0] / clip[3], clip[1] / clip[3]];
                assert!(
                    (projected[0] - ndc[0]).abs() < 0.01 && (projected[1] - ndc[1]).abs() < 0.01,
                    "{letter} pitch {pitch} yaw {yaw}: letter {ndc:?}, projected {projected:?}"
                );
            }
        }
    }

    #[test]
    fn horizon_letters_follow_pitch_and_yaw() {
        // Facing north and pitching down raises the horizon in
        // frame; pitching up lowers it. Yawing toward north-west
        // moves N right of centre and W in from the left.
        let level = placement(0.0, std::f32::consts::PI, "N").unwrap().0;
        let down = placement(0.25, std::f32::consts::PI, "N").unwrap().0;
        let up = placement(-0.25, std::f32::consts::PI, "N").unwrap().0;
        assert!(
            down[1] > level[1] && level[1] > up[1],
            "{down:?} {level:?} {up:?}"
        );
        assert!(down[0].abs() < 1e-5 && up[0].abs() < 1e-5);
        // Steep views have no horizon in frame: no letters at all,
        // rather than letters clamped to a wrong direction.
        for pitch in [1.52, -1.52] {
            for (letter, _) in CARDINALS {
                assert!(
                    placement(pitch, std::f32::consts::PI, letter).is_none(),
                    "{letter} pitch {pitch}"
                );
            }
        }
        let rays = camera(0.0, std::f32::consts::PI - 0.7).background_rays(4.0);
        let north = cardinal_ndc(rays, CARDINALS[0].1).unwrap().0;
        let west = cardinal_ndc(rays, CARDINALS[3].1).unwrap().0;
        assert!(north[0] > 0.0 && west[0] < north[0], "{north:?} {west:?}");
        // Edge fade is partial, never a hard pop at full strength.
        let (_, fade) = placement(0.0, std::f32::consts::PI - 0.62, "N").unwrap();
        assert!(fade > 0.0 && fade < 1.0, "{fade}");
    }

    fn extracted(text_size: f32, pixels_per_point: f32) -> (f32, CardinalGlyphSet) {
        let ctx = egui::Context::default();
        crate::apply_atlas_theme(&ctx, text_size);
        let mut result = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                viewports: [(
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo {
                        native_pixels_per_point: Some(pixels_per_point),
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let font = crate::ui_polish::diagram_font(ui, 1.5);
                    result = Some((
                        font.size,
                        extract_cardinal_glyphs(ui.ctx(), font)
                            .expect("Ubuntu-Light cardinal glyphs"),
                    ));
                });
            },
        );
        result.expect("extraction ran")
    }

    #[test]
    fn cardinal_glyphs_extract_from_egui_ubuntu_light() {
        // Default 18pt body text: diagram_font(ui, 1.5) is 27pt.
        let (font_size, glyphs) = extracted(18.0, 1.0);
        assert_eq!(font_size, 27.0);
        assert_eq!(glyphs.key, CardinalGlyphKey::new(27.0, 1.0));
        let mut bitmaps = Vec::new();
        for glyph in &glyphs.glyphs {
            assert_eq!(glyph.alpha.len(), glyph.width_px * glyph.height_px);
            assert!(glyph.width_px > 4 && glyph.height_px > 8, "glyph bitmap");
            assert!(
                glyph.alpha.iter().copied().max().unwrap() > 200,
                "glyph coverage reaches near-opaque"
            );
            // Cap height is a good fraction of the 27pt em, and the
            // laid-out point size matches the bitmap at 1x.
            assert!(glyph.size_points.y > 10.0 && glyph.size_points.y < 27.0);
            assert!((glyph.size_points.x - glyph.width_px as f32).abs() < 1.5);
            assert!((glyph.size_points.y - glyph.height_px as f32).abs() < 1.5);
            bitmaps.push(&glyph.alpha);
        }
        // Every letter is its own glyph, none a placeholder copy.
        for (index, bitmap) in bitmaps.iter().enumerate() {
            assert!(
                bitmaps[..index].iter().all(|earlier| earlier != bitmap),
                "letter {index} duplicates an earlier glyph"
            );
        }
        // The cache key follows text size and display scale, and the
        // bitmaps follow with it: larger text lays out larger, while
        // 2x rasterises about twice the pixels at the same points.
        let (larger_font, larger) = extracted(26.0, 1.0);
        assert_eq!(larger_font, 39.0);
        assert_ne!(larger.key, glyphs.key);
        assert!(larger.glyphs[0].size_points.y > glyphs.glyphs[0].size_points.y + 4.0);
        let (_, retina) = extracted(18.0, 2.0);
        assert_eq!(retina.key, CardinalGlyphKey::new(27.0, 2.0));
        assert_ne!(retina.key, glyphs.key);
        assert!(
            (retina.glyphs[0].width_px as i32 - 2 * glyphs.glyphs[0].width_px as i32).abs() <= 2,
            "2x width {} vs 1x {}",
            retina.glyphs[0].width_px,
            glyphs.glyphs[0].width_px
        );
        assert!(
            (retina.glyphs[0].size_points.y - glyphs.glyphs[0].size_points.y).abs() < 1.5,
            "point size is display-scale independent"
        );
    }

    #[test]
    fn letters_are_upright_billboard_texture_quads() {
        // Facing each cardinal in turn, its glyph quad is upright,
        // centred on the horizon point, and exactly the glyph's
        // laid-out point size: the same points at any viewport size,
        // so pixels stay square and the letter never stretches.
        let glyphs = test_cardinal_glyphs();
        for (index, (letter, yaw)) in [
            ("N", std::f32::consts::PI),
            ("E", -std::f32::consts::FRAC_PI_2),
            ("S", 0.0),
            ("W", std::f32::consts::FRAC_PI_2),
        ]
        .into_iter()
        .enumerate()
        {
            for viewport in [egui::vec2(1600.0, 1000.0), egui::vec2(800.0, 500.0)] {
                let quads =
                    cardinal_quads(camera(0.0, yaw).background_rays(1.6), &glyphs, viewport);
                let quad = quads
                    .iter()
                    .find(|quad| quad.letter == index)
                    .unwrap_or_else(|| panic!("{letter} quad facing it"));
                assert_eq!(quad.fade, 1.0);
                let xs: Vec<f32> = quad.vertices.iter().step_by(4).copied().collect();
                let ys: Vec<f32> = quad.vertices.iter().skip(1).step_by(4).copied().collect();
                let (left, right) = (
                    xs.iter().copied().fold(f32::MAX, f32::min),
                    xs.iter().copied().fold(f32::MIN, f32::max),
                );
                let (bottom, top) = (
                    ys.iter().copied().fold(f32::MAX, f32::min),
                    ys.iter().copied().fold(f32::MIN, f32::max),
                );
                // Centred on the horizon point (screen centre here),
                // upright: top edge above bottom edge in NDC.
                assert!((left + right).abs() < 1e-6, "{letter} centre x");
                assert!((top + bottom).abs() < 1e-6, "{letter} centre y");
                assert!(top > bottom && right > left, "{letter} upright");
                // NDC extent back-converts to the glyph's point size.
                let size = glyphs.glyphs[index].size_points;
                assert!(
                    ((right - left) * viewport.x / 2.0 - size.x).abs() < 1e-4,
                    "{letter} width points"
                );
                assert!(
                    ((top - bottom) * viewport.y / 2.0 - size.y).abs() < 1e-4,
                    "{letter} height points"
                );
                // UVs cover the whole glyph texture, top row first.
                let uvs: Vec<[f32; 2]> = quad
                    .vertices
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|vertex| [vertex[2], vertex[3]])
                    .collect();
                assert_eq!(
                    uvs,
                    [
                        [0.0, 0.0],
                        [1.0, 0.0],
                        [1.0, 1.0],
                        [0.0, 0.0],
                        [1.0, 1.0],
                        [0.0, 1.0]
                    ]
                );
            }
        }
        // Steep views draw no quads at all.
        assert!(
            cardinal_quads(
                camera(1.52, std::f32::consts::PI).background_rays(1.6),
                &glyphs,
                egui::vec2(1600.0, 1000.0),
            )
            .is_empty()
        );
    }

    #[test]
    fn cardinal_colour_is_faint_but_readable_in_every_theme() {
        fn luminance(color: [f32; 3]) -> f32 {
            let linear = |channel: f32| {
                if channel <= 0.04045 {
                    channel / 12.92
                } else {
                    ((channel + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
        }
        let horizon = background_rgb(BACKGROUND_HORIZONTAL);
        for theme in crate::ui_polish::ThemeName::ALL {
            for dark in [true, false] {
                let color = cardinal_color(crate::ui_polish::palette(theme, dark));
                let (lighter, darker) = if luminance(color) > luminance(horizon) {
                    (luminance(color), luminance(horizon))
                } else {
                    (luminance(horizon), luminance(color))
                };
                let contrast = (lighter + 0.05) / (darker + 0.05);
                assert!(
                    (1.9..3.0).contains(&contrast),
                    "{theme:?} dark {dark}: contrast {contrast} colour {color:?}"
                );
            }
        }
        // Edge fade reaches the quad as partial alpha, so a fully
        // faded letter blends to the backdrop exactly instead of
        // popping or painting a horizon-coloured glyph over it.
        let glyphs = test_cardinal_glyphs();
        let quads = cardinal_quads(
            camera(0.0, std::f32::consts::PI - 0.62).background_rays(1.6),
            &glyphs,
            egui::vec2(1600.0, 1000.0),
        );
        let north = quads.iter().find(|quad| quad.letter == 0).unwrap();
        assert!(north.fade > 0.0 && north.fade < 1.0, "{}", north.fade);
    }
}
