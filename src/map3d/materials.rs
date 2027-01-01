//! Model surfaces, materials and texture bindings.
use super::*;
pub(crate) fn marker_program(gl: &glow::Context, header: &str) -> Result<glow::Program, String> {
    // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
    unsafe {
        let program = gl.create_program()?;
        for (kind, source) in [
            (
                glow::VERTEX_SHADER,
                "in vec3 a_pos;in vec3 a_color;in float a_size;uniform mat4 u_matrix;uniform float u_pixels;out vec3 v_color;out float v_locator;void main(){v_color=a_color;v_locator=a_size<0.0?1.0:0.0;gl_Position=u_matrix*vec4(a_pos,1.0);gl_PointSize=abs(a_size)*u_pixels;}",
            ),
            (
                glow::FRAGMENT_SHADER,
                "in vec3 v_color;in float v_locator;uniform float u_points;uniform float u_alpha;out vec4 out_color;void main(){if(u_points>0.0){vec2 p=gl_PointCoord*2.0-1.0;if(v_locator>0.5){bool head=length(p-vec2(0.0,-0.3))<0.65;bool tail=p.y>0.0&&p.y<1.0&&abs(p.x)<(1.0-p.y)*0.55;if(!head&&!tail)discard;}else if(length(p)>1.0)discard;}out_color=vec4(v_color,u_alpha);}",
            ),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{header}{source}"));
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
        for (i, name) in ["a_pos", "a_color", "a_size"].iter().enumerate() {
            gl.bind_attrib_location(program, i as u32, name);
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

/// Inline local-model renderer used by the encyclopedia. It shares the terrain renderer,
/// but has independent camera/resources and never reads or changes map selections.
// UVs are stored per index, preserving seams without rewriting imported geometry.
#[derive(serde::Deserialize)]
pub(crate) struct ModelSurface {
    #[serde(default)]
    pub(crate) uv: Vec<[f32; 2]>,
    #[serde(default)]
    pub(crate) uv_file: Option<String>,
    #[serde(skip)]
    pub(crate) uv_bytes: Vec<u8>,
    pub(crate) materials: Vec<SurfaceMaterial>,
    pub(crate) batches: Vec<SurfaceBatch>,
}
#[derive(Clone, Copy, serde::Deserialize)]
#[serde(default)]
pub(crate) struct MaterialPolicy {
    pub(crate) alpha_mode: u8,
    pub(crate) cutoff: f32,
    pub(crate) blend_src: u32,
    pub(crate) blend_dst: u32,
    pub(crate) depth_write: bool,
    /// Unity CullMode: 0 off, 1 front, 2 back. Old imports remain two-sided.
    pub(crate) cull_mode: u8,
    pub(crate) premultiply: bool,
    pub(crate) hidden: bool,
}
impl Default for MaterialPolicy {
    fn default() -> Self {
        Self {
            alpha_mode: 0,
            cutoff: 0.5,
            blend_src: 1,
            blend_dst: 0,
            depth_write: true,
            cull_mode: 0,
            premultiply: false,
            hidden: false,
        }
    }
}
/// Authored HDR tints above 1 blow out to white in the simple
/// lit-albedo shaders; clamp RGB on load. Alpha is opacity and
/// is preserved exactly.
pub(crate) fn clamp_color_rgb(color: &mut [f32; 4]) {
    for value in &mut color[..3] {
        *value = value.clamp(0., 1.);
    }
}
pub(crate) fn blend_factor(value: u32) -> u32 {
    match value {
        0 => glow::ZERO,
        1 => glow::ONE,
        2 => glow::DST_COLOR,
        3 => glow::SRC_COLOR,
        4 => glow::ONE_MINUS_DST_COLOR,
        5 => glow::SRC_ALPHA,
        6 => glow::ONE_MINUS_SRC_COLOR,
        7 => glow::DST_ALPHA,
        8 => glow::ONE_MINUS_DST_ALPHA,
        9 => glow::SRC_ALPHA_SATURATE,
        _ => glow::ONE_MINUS_SRC_ALPHA,
    }
}
/// Authored render state recorded by the importer before any
/// preview approximation. Restored at load so older descriptors
/// that capped glass tint alpha or forced two-sided culling do
/// not override the game's authored values.
#[derive(Clone, Copy, Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SourcePolicy {
    pub(crate) cull_mode: Option<u8>,
    pub(crate) color_alpha: Option<f32>,
}
#[derive(serde::Deserialize)]
pub(crate) struct SurfaceMaterial {
    #[serde(default)]
    pub(crate) texture: Option<String>,
    pub(crate) color: [f32; 4],
    #[serde(default)]
    pub(crate) material_name: String,
    #[serde(default)]
    pub(crate) shader_name: String,
    #[serde(default = "unit_uv")]
    pub(crate) scale: [f32; 2],
    #[serde(default)]
    pub(crate) offset: [f32; 2],
    #[serde(skip)]
    pub(crate) pixels: Option<Arc<image::RgbaImage>>,
    #[serde(default)]
    pub(crate) source_policy: Option<SourcePolicy>,
    #[serde(flatten)]
    pub(crate) policy: MaterialPolicy,
}
pub(crate) fn unit_uv() -> [f32; 2] {
    [1.0, 1.0]
}
#[derive(serde::Deserialize)]
pub(crate) struct SurfaceBatch {
    pub(crate) start: i32,
    pub(crate) count: i32,
    pub(crate) material: usize,
    #[serde(skip)]
    pub(crate) center: V3,
    #[serde(skip)]
    pub(crate) bounds: [f32; 6],
}
pub(crate) struct GpuSurface {
    pub(crate) shared_textures: bool,
    pub(crate) buffer: glow::Buffer,
    pub(crate) materials: Vec<(Option<glow::Texture>, [f32; 4], MaterialPolicy)>,
    pub(crate) batches: Vec<SurfaceBatch>,
}
#[cfg(test)]
pub(crate) fn model_surface(
    path: &Path,
    root: &Path,
    mesh: Mesh,
) -> Result<(Mesh, Option<ModelSurface>), String> {
    model_surface_folder(path, root, &root.join("encyclopedia-textures"), mesh)
}
pub(crate) fn model_surface_folder(
    path: &Path,
    root: &Path,
    folder: &Path,
    mesh: Mesh,
) -> Result<(Mesh, Option<ModelSurface>), String> {
    model_surface_folder_known(path, root, folder, mesh, None)
}
pub(crate) fn model_surface_folder_known(
    path: &Path,
    root: &Path,
    folder: &Path,
    mesh: Mesh,
    known: Option<&std::collections::HashSet<String>>,
) -> Result<(Mesh, Option<ModelSurface>), String> {
    model_surface_folder_inner(path, root, folder, mesh, known, true)
}
/// Export embeds the imported PNG files directly, so decoding every
/// texture into pixels would only waste memory. Paths, UVs, material
/// ranges and render state are validated exactly as for rendering.
pub(crate) fn model_surface_folder_export(
    path: &Path,
    root: &Path,
    folder: &Path,
    mesh: Mesh,
) -> Result<(Mesh, Option<ModelSurface>), String> {
    model_surface_folder_inner(path, root, folder, mesh, None, false)
}
/// Drop opaque triangles that duplicate a glass pane.
///
/// The multipurpose-room window import carries the interior
/// pane twice: once with the authored interior glass material
/// and once, 7.6 mm toward the room, inside the opaque frame
/// batch with identical UVs. The opaque copy samples the frame
/// atlas, so it paints a wall panel across the opening; every
/// other window variant in the same import has no such copy.
/// A triangle is dropped only when it is opaque, non-glass,
/// and each corner matches a glass triangle corner by UV with
/// positions within 2 cm, so frame trim over a pane edge (which
/// shares neither the pane UVs nor its plane) is kept.
fn drop_opaque_glass_duplicates(mesh: &mut Mesh, surface: &mut ModelSurface) -> usize {
    let indices: Vec<u32> = mesh
        .indices
        .as_chunks::<4>()
        .0
        .iter()
        .map(|i| u32::from_le_bytes(*i))
        .collect();
    if indices.len() != surface.uv.len() {
        return 0;
    }
    let position = |index: u32| -> [f32; 3] {
        let base = index as usize * 24;
        std::array::from_fn(|axis| {
            f32::from_le_bytes(
                mesh.vertices[base + axis * 4..base + axis * 4 + 4]
                    .try_into()
                    .unwrap(),
            )
        })
    };
    let uv_key = |uv: [f32; 2]| {
        [
            (uv[0] * 100_000.).round() as i32,
            (uv[1] * 100_000.).round() as i32,
        ]
    };
    type Corner = ([i32; 2], [f32; 3]);
    let triangle = |start: usize| -> [Corner; 3] {
        std::array::from_fn(|corner| {
            (
                uv_key(surface.uv[start + corner]),
                position(indices[start + corner]),
            )
        })
    };
    let is_glass = |material: usize| {
        let m = &surface.materials[material];
        super::planner::preview_glass(&m.material_name, &m.shader_name, m.policy.hidden)
    };
    let mut glass: std::collections::HashMap<[[i32; 2]; 3], Vec<[Corner; 3]>> =
        std::collections::HashMap::new();
    for batch in &surface.batches {
        if !is_glass(batch.material) {
            continue;
        }
        for start in (batch.start as usize..(batch.start + batch.count) as usize).step_by(3) {
            let tri = triangle(start);
            let mut key = tri.map(|(uv, _)| uv);
            key.sort_unstable();
            glass.entry(key).or_default().push(tri);
        }
    }
    if glass.is_empty() {
        return 0;
    }
    let mut kept_indices = Vec::with_capacity(indices.len());
    let mut kept_uv = Vec::with_capacity(surface.uv.len());
    let mut batches: Vec<SurfaceBatch> = Vec::new();
    let mut dropped = 0;
    let original_batches = std::mem::take(&mut surface.batches);
    for batch in &original_batches {
        let material = &surface.materials[batch.material];
        let opaque =
            !is_glass(batch.material) && material.policy.alpha_mode == 0 && !material.policy.hidden;
        let batch_start = kept_indices.len();
        for start in (batch.start as usize..(batch.start + batch.count) as usize).step_by(3) {
            let duplicate = opaque && {
                let tri = triangle(start);
                let mut key = tri.map(|(uv, _)| uv);
                key.sort_unstable();
                glass.get(&key).is_some_and(|candidates| {
                    candidates.iter().any(|glass_tri| {
                        tri.iter().all(|(uv, pos)| {
                            glass_tri.iter().any(|(glass_uv, glass_pos)| {
                                glass_uv == uv
                                    && (0..3).all(|axis| (pos[axis] - glass_pos[axis]).abs() < 0.02)
                            })
                        })
                    })
                })
            };
            if duplicate {
                dropped += 1;
                continue;
            }
            kept_indices.extend_from_slice(&indices[start..start + 3]);
            kept_uv.extend_from_slice(&surface.uv[start..start + 3]);
        }
        let count = kept_indices.len() - batch_start;
        if count > 0 {
            batches.push(SurfaceBatch {
                start: batch_start as i32,
                count: count as i32,
                material: batch.material,
                center: batch.center,
                bounds: batch.bounds,
            });
        }
    }
    if dropped == 0 {
        // Nothing dropped: restore the original batches exactly.
        // Returning with the taken list still empty left every
        // glass-bearing mesh with no material batches at all, so
        // domes, observatories, scanner rooms and aquariums (no
        // opaque duplicate to drop) rendered invisible.
        surface.batches = original_batches;
        return 0;
    }
    mesh.count = kept_indices.len() as i32;
    mesh.indices = kept_indices
        .iter()
        .flat_map(|index| index.to_le_bytes())
        .collect();
    surface.uv = kept_uv;
    surface.batches = batches;
    dropped
}

fn model_surface_folder_inner(
    path: &Path,
    root: &Path,
    folder: &Path,
    mut mesh: Mesh,
    known: Option<&std::collections::HashSet<String>>,
    decode_textures: bool,
) -> Result<(Mesh, Option<ModelSurface>), String> {
    let sidecar = folder
        .join(path.file_stem().ok_or("Invalid model name")?)
        .with_extension("json");
    if !sidecar.exists() {
        return Ok((mesh, None));
    }
    let safe = |p: &Path| -> Result<(), String> {
        if !p
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(root.canonicalize().map_err(|e| e.to_string())?)
        {
            return Err("Texture outside data directory".into());
        }
        Ok(())
    };
    safe(&sidecar)?;
    if std::fs::metadata(&sidecar)
        .map_err(|e| e.to_string())?
        .len()
        > 300_000_000
    {
        return Err("Texture bindings exceed budget".into());
    }
    let mut surface: ModelSurface =
        serde_json::from_slice(&std::fs::read(&sidecar).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if let Some(name) = &surface.uv_file {
        if !crate::common::single_component(Path::new(name)) {
            return Err("Invalid model UV path".into());
        }
        let path = folder.join(name);
        safe(&path)?;
        let expected = (mesh.count as usize)
            .checked_mul(8)
            .ok_or("UV size overflow")?;
        if expected > 288_000_000
            || std::fs::metadata(&path).map_err(|e| e.to_string())?.len() != expected as u64
        {
            return Err("Model UV data does not match geometry".into());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        surface.uv = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|v| {
                [
                    f32::from_le_bytes(v[..4].try_into().unwrap()),
                    f32::from_le_bytes(v[4..].try_into().unwrap()),
                ]
            })
            .collect();
    }
    if surface.uv.len() != mesh.count as usize
        || surface.uv.iter().flatten().any(|v| !v.is_finite())
    {
        return Err("Textures do not match model geometry".into());
    }
    let mut covered = 0;
    for b in &surface.batches {
        if b.start != covered
            || b.count <= 0
            || b.count % 3 != 0
            || b.material >= surface.materials.len()
        {
            return Err("Invalid material range".into());
        }
        covered = covered
            .checked_add(b.count)
            .ok_or("Material range overflow")?;
    }
    if covered != mesh.count {
        return Err("Incomplete material ranges".into());
    }
    // Authored cull/tint recorded before preview approximations
    // wins over the descriptor's approximated values.
    for material in &mut surface.materials {
        if let Some(source) = material.source_policy {
            if let Some(cull) = source.cull_mode.filter(|cull| *cull <= 2) {
                material.policy.cull_mode = cull;
            }
            if let Some(alpha) = source.color_alpha.filter(|alpha| alpha.is_finite()) {
                material.color[3] = alpha;
            }
        }
    }
    drop_opaque_glass_duplicates(&mut mesh, &mut surface);
    let mut decoded = std::collections::HashMap::<String, Arc<image::RgbaImage>>::new();
    for m in &mut surface.materials {
        if m.policy.alpha_mode > 2
            || m.policy.blend_src > 10
            || m.policy.blend_dst > 10
            || !m.policy.cutoff.is_finite()
        {
            return Err("Invalid material render state".into());
        }
        if m.color
            .iter()
            .chain(&m.scale)
            .chain(&m.offset)
            .any(|v| !v.is_finite())
        {
            return Err("Invalid material values".into());
        }
        clamp_color_rgb(&mut m.color);
        if let Some(name) = &m.texture {
            if !crate::common::single_component(Path::new(name)) || !name.ends_with(".png") {
                return Err("Invalid texture path".into());
            }
            let p = folder.join(name);
            safe(&p)?;
            if !decode_textures || known.is_some_and(|names| names.contains(name)) {
                continue;
            }
            if let Some(pixels) = decoded.get(name) {
                m.pixels = Some(pixels.clone());
                continue;
            }
            let pixels =
                Arc::new(crate::common::decode_image_path(&p, 8192, 300_000_000, None)?.to_rgba8());
            decoded.insert(name.clone(), pixels.clone());
            m.pixels = Some(pixels);
        }
    }
    let mut vertices = Vec::with_capacity(mesh.count as usize * 24);
    for i in mesh.indices.as_chunks::<4>().0 {
        let index = u32::from_le_bytes(*i) as usize;
        vertices.extend_from_slice(&mesh.vertices[index * 24..index * 24 + 24]);
    }
    mesh.vertices = vertices;
    mesh.indices = (0..mesh.count as u32).flat_map(u32::to_ne_bytes).collect();
    for batch in &mut surface.batches {
        let material = &surface.materials[batch.material];
        let start = batch.start as usize;
        let end = start + batch.count as usize;
        for uv in &mut surface.uv[start..end] {
            for (value, scale, offset) in uv
                .iter_mut()
                .zip(material.scale)
                .zip(material.offset)
                .map(|((value, scale), offset)| (value, scale, offset))
            {
                *value = *value * scale + offset;
            }
            uv[1] = 1. - uv[1];
        }
        let mut center = [0.; 3];
        let mut bounds = [f32::INFINITY; 6];
        bounds[3..].fill(f32::NEG_INFINITY);
        for vertex in mesh.vertices[start * 24..end * 24].as_chunks::<24>().0 {
            for i in 0..3 {
                let value = f32::from_ne_bytes(vertex[i * 4..i * 4 + 4].try_into().unwrap());
                center[i] += value;
                bounds[i] = bounds[i].min(value);
                bounds[i + 3] = bounds[i + 3].max(value);
            }
        }
        batch.center = mul(center, 1. / batch.count as f32);
        batch.bounds = bounds;
    }
    surface.uv_bytes = surface
        .uv
        .iter()
        .flatten()
        .flat_map(|v| v.to_ne_bytes())
        .collect();
    surface.uv.clear();
    Ok((mesh, Some(surface)))
}

#[cfg(test)]
pub(crate) fn normalize_model(mut mesh: Mesh) -> Result<Mesh, String> {
    let center: V3 = std::array::from_fn(|i| (mesh.bounds[i] + mesh.bounds[i + 3]) * 0.5);
    let span = (0..3)
        .map(|i| mesh.bounds[i + 3] - mesh.bounds[i])
        .fold(0.0f32, f32::max);
    if span < 1e-6 {
        return Err("The imported model has no spatial extent.".into());
    }
    for v in mesh.vertices.as_chunks_mut::<24>().0 {
        for i in 0..3 {
            let p = f32::from_ne_bytes(v[i * 4..i * 4 + 4].try_into().unwrap());
            v[i * 4..i * 4 + 4].copy_from_slice(&((p - center[i]) * 200.0 / span).to_ne_bytes());
        }
    }
    mesh.bounds = std::array::from_fn(|i| (mesh.bounds[i] - center[i % 3]) * 200.0 / span);
    Ok(mesh)
}

#[cfg(test)]
mod glass_duplicate_tests {
    use super::*;

    #[test]
    fn loaded_colour_rgb_is_clamped_alpha_preserved() {
        let mut color = [2., -1., 0.5, 0.4];
        clamp_color_rgb(&mut color);
        assert_eq!(color, [1., 0., 0.5, 0.4]);
    }

    fn material(name: &str, alpha_mode: u8) -> SurfaceMaterial {
        SurfaceMaterial {
            texture: None,
            color: [1.; 4],
            material_name: name.into(),
            shader_name: String::new(),
            scale: [1.; 2],
            offset: [0.; 2],
            pixels: None,
            source_policy: None,
            policy: MaterialPolicy {
                alpha_mode,
                ..Default::default()
            },
        }
    }

    #[test]
    fn opaque_pane_duplicating_glass_is_dropped_frame_trim_kept() {
        // Glass pane, its opaque duplicate 7.6 mm toward the room
        // with identical UVs (the multipurpose-room window import),
        // and a frame triangle sharing neither UVs nor plane.
        let positions: [[f32; 3]; 9] = [
            [0., 0., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [-0.0076, 0., 0.],
            [-0.0076, 1., 0.],
            [-0.0076, 0., 1.],
            [0., 2., 0.],
            [0., 3., 0.],
            [0., 2., 1.],
        ];
        let mut vertices = Vec::new();
        for position in positions {
            for value in position {
                vertices.extend_from_slice(&value.to_le_bytes());
            }
            vertices.extend_from_slice(&[0u8; 12]);
        }
        let indices: Vec<u32> = (0..9).collect();
        let mut mesh = Mesh {
            signature: String::new(),
            original_indices: 9,
            vertices,
            indices: indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
            count: 9,
            bounds: [0.; 6],
        };
        let pane_uv = [[0., 0.], [0., 1.], [1., 0.]];
        let mut surface = ModelSurface {
            uv: [pane_uv, pane_uv, [[0.5, 0.5], [0.6, 0.5], [0.5, 0.6]]].concat(),
            uv_file: None,
            uv_bytes: Vec::new(),
            materials: vec![
                material("Base_interior_window_side_01_glass", 2),
                material("Base_interior_Room_Generic_window_side_01_frame", 0),
            ],
            batches: vec![
                SurfaceBatch {
                    start: 0,
                    count: 3,
                    material: 0,
                    center: [0.; 3],
                    bounds: [0.; 6],
                },
                SurfaceBatch {
                    start: 3,
                    count: 6,
                    material: 1,
                    center: [0.; 3],
                    bounds: [0.; 6],
                },
            ],
        };
        assert_eq!(drop_opaque_glass_duplicates(&mut mesh, &mut surface), 1);
        assert_eq!(mesh.count, 6);
        assert_eq!(surface.uv.len(), 6);
        assert_eq!(surface.batches.len(), 2);
        assert_eq!((surface.batches[1].start, surface.batches[1].count), (3, 3));
    }

    #[test]
    fn glass_without_opaque_duplicate_keeps_every_batch() {
        // Dome/aquarium shape: glass plus opaque frame, no
        // duplicate pane. Batches must survive untouched, or the
        // whole piece renders with no materials.
        let positions: [[f32; 3]; 6] = [
            [0., 0., 0.],
            [0., 1., 0.],
            [0., 0., 1.],
            [5., 0., 0.],
            [5., 1., 0.],
            [5., 0., 1.],
        ];
        let mut vertices = Vec::new();
        for position in positions {
            for value in position {
                vertices.extend_from_slice(&value.to_le_bytes());
            }
            vertices.extend_from_slice(&[0u8; 12]);
        }
        let indices: Vec<u32> = (0..6).collect();
        let mut mesh = Mesh {
            signature: String::new(),
            original_indices: 6,
            vertices,
            indices: indices.iter().flat_map(|i| i.to_le_bytes()).collect(),
            count: 6,
            bounds: [0.; 6],
        };
        let mut surface = ModelSurface {
            uv: vec![[0., 0.]; 6],
            uv_file: None,
            uv_bytes: Vec::new(),
            materials: vec![
                material("Base_glass_dome", 2),
                material("Base_dome_frame", 0),
            ],
            batches: vec![
                SurfaceBatch {
                    start: 0,
                    count: 3,
                    material: 0,
                    center: [1.; 3],
                    bounds: [2.; 6],
                },
                SurfaceBatch {
                    start: 3,
                    count: 3,
                    material: 1,
                    center: [3.; 3],
                    bounds: [4.; 6],
                },
            ],
        };
        assert_eq!(drop_opaque_glass_duplicates(&mut mesh, &mut surface), 0);
        assert_eq!(mesh.count, 6);
        assert_eq!(surface.batches.len(), 2);
        assert_eq!((surface.batches[0].start, surface.batches[0].count), (0, 3));
        assert_eq!((surface.batches[1].start, surface.batches[1].count), (3, 3));
        assert_eq!(surface.batches[0].center, [1.; 3]);
        assert_eq!(surface.batches[1].bounds, [4.; 6]);
    }
}
