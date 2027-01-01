//! OpenGL resources, shaders and drawing.
use super::*;
pub(crate) struct RenderOptions<'a> {
    pub(crate) eye: V3,
    pub(crate) target: V3,
    pub(crate) opening: f32,
    /// Biome Shading strength 0..=1; 0 is no biome tint.
    pub(crate) biome: f32,
    pub(crate) relief: bool,
    pub(crate) depth_params: crate::maps::DepthParams,
    pub(crate) terrain: bool,
    pub(crate) terrain_colours: bool,
    pub(crate) trim_map_edge: bool,
    pub(crate) range: [f32; 2],
    pub(crate) scene: &'a Scene,
    pub(crate) pick: Option<(Pick, [i32; 2], f32)>,
    pub(crate) cursor: Option<[i32; 2]>,
    pub(crate) clicked: bool,
    pub(crate) focus: bool,
    /// GPU viewport Mesh Depth prototype (desktop 2D Surface
    /// only). When set, pass 1 writes mesh heights, the resolve
    /// is replaced by smoothing plus depth shading, and authored
    /// scene and marker draws are skipped.
    pub(crate) mesh_depth: Option<MeshDepthRender>,
}
/// Tiny shared shader for depth-tested markers and geographic overlay lines.
/// Resolve weighted terrain layers before rendering ordinary objects. Equal-depth
/// duplicate triangles can contribute more than once; normalize their weights in
/// a floating-point target instead of clipping their RGB sum to white.
pub(crate) fn terrain_resolve_program(
    gl: &glow::Context,
    header: &str,
) -> Result<glow::Program, String> {
    // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
    unsafe {
        let program = gl.create_program()?;
        for (kind, body) in [
            (
                glow::VERTEX_SHADER,
                "void main(){vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));gl_Position=vec4(p*2.0-1.0,0.0,1.0);}",
            ),
            (
                glow::FRAGMENT_SHADER,
                "uniform sampler2D u_accum;out vec4 out_color;void main(){vec4 c=texelFetch(u_accum,ivec2(gl_FragCoord.xy),0);out_color=vec4(c.a>0.000001?c.rgb/c.a:vec3(0.68,0.78,0.80),1.0);}",
            ),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{header}{body}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let e = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(e);
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let e = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(e);
        }
        Ok(program)
    }
}

/// Resolve shader names once. Authored facilities contain thousands of batches;
/// querying the GL driver for each uniform on every draw stalls camera frames.
pub(crate) struct AuthoredUniforms {
    pub(crate) biome: Option<glow::UniformLocation>,
    pub(crate) floor_view: Option<glow::UniformLocation>,
    pub(crate) trim_edge: Option<glow::UniformLocation>,
    pub(crate) cut: Option<glow::UniformLocation>,
    pub(crate) opening: Option<glow::UniformLocation>,
    pub(crate) range: Option<glow::UniformLocation>,
    pub(crate) texture: Option<glow::UniformLocation>,
    pub(crate) alpha_mode: Option<glow::UniformLocation>,
    pub(crate) alpha_cutoff: Option<glow::UniformLocation>,
    pub(crate) premultiply: Option<glow::UniformLocation>,
    pub(crate) textured: Option<glow::UniformLocation>,
    pub(crate) tint: Option<glow::UniformLocation>,
    pub(crate) mesh_depth: Option<glow::UniformLocation>,
}
impl AuthoredUniforms {
    pub(crate) fn new(gl: &glow::Context, program: glow::Program) -> Self {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            Self {
                biome: gl.get_uniform_location(program, "u_biome"),
                floor_view: gl.get_uniform_location(program, "u_floor_view"),
                trim_edge: gl.get_uniform_location(program, "u_trim_edge"),
                cut: gl.get_uniform_location(program, "u_cut"),
                opening: gl.get_uniform_location(program, "u_opening"),
                range: gl.get_uniform_location(program, "u_range"),
                texture: gl.get_uniform_location(program, "u_texture"),
                alpha_mode: gl.get_uniform_location(program, "u_alpha_mode"),
                alpha_cutoff: gl.get_uniform_location(program, "u_alpha_cutoff"),
                premultiply: gl.get_uniform_location(program, "u_premultiply"),
                textured: gl.get_uniform_location(program, "u_textured"),
                tint: gl.get_uniform_location(program, "u_tint"),
                mesh_depth: gl.get_uniform_location(program, "u_mesh_depth"),
            }
        }
    }
}

/// Terrain program uniform locations, resolved once at creation.
/// Querying the driver per draw stalled camera frames.
pub(crate) struct ProgramUniforms {
    pub(crate) matrix: Option<glow::UniformLocation>,
    pub(crate) cut: Option<glow::UniformLocation>,
    pub(crate) coverage_bias: Option<glow::UniformLocation>,
    pub(crate) coverage_top: Option<glow::UniformLocation>,
    pub(crate) eye: Option<glow::UniformLocation>,
    pub(crate) target: Option<glow::UniformLocation>,
    pub(crate) opening: Option<glow::UniformLocation>,
    pub(crate) biome: Option<glow::UniformLocation>,
    pub(crate) relief: Option<glow::UniformLocation>,
    pub(crate) depth_a: Option<glow::UniformLocation>,
    pub(crate) depth_light: Option<glow::UniformLocation>,
    pub(crate) depth_b: Option<glow::UniformLocation>,
    pub(crate) depth_c: Option<glow::UniformLocation>,
    pub(crate) depth_colour: Option<glow::UniformLocation>,
    pub(crate) depth_colour_b: Option<glow::UniformLocation>,
    pub(crate) range: Option<glow::UniformLocation>,
    pub(crate) texture: Option<glow::UniformLocation>,
    pub(crate) cap_texture: Option<glow::UniformLocation>,
    pub(crate) floor_clip: Option<glow::UniformLocation>,
    pub(crate) floor_view: Option<glow::UniformLocation>,
    pub(crate) floor_origin: Option<glow::UniformLocation>,
    pub(crate) floor_span: Option<glow::UniformLocation>,
    pub(crate) trim_mask: Option<glow::UniformLocation>,
    pub(crate) trim_edge: Option<glow::UniformLocation>,
    pub(crate) textured: Option<glow::UniformLocation>,
    pub(crate) mesh_depth: Option<glow::UniformLocation>,
    pub(crate) surface_grid: Option<glow::UniformLocation>,
}
impl ProgramUniforms {
    pub(crate) fn new(gl: &glow::Context, program: glow::Program) -> Self {
        // SAFETY: called with a current GL context; locations belong to `program`.
        unsafe {
            Self {
                matrix: gl.get_uniform_location(program, "u_matrix"),
                cut: gl.get_uniform_location(program, "u_cut"),
                coverage_bias: gl.get_uniform_location(program, "u_coverage_bias"),
                coverage_top: gl.get_uniform_location(program, "u_coverage_top"),
                eye: gl.get_uniform_location(program, "u_eye"),
                target: gl.get_uniform_location(program, "u_target"),
                opening: gl.get_uniform_location(program, "u_opening"),
                biome: gl.get_uniform_location(program, "u_biome"),
                relief: gl.get_uniform_location(program, "u_relief"),
                depth_a: gl.get_uniform_location(program, "u_depth_a"),
                depth_light: gl.get_uniform_location(program, "u_depth_light"),
                depth_b: gl.get_uniform_location(program, "u_depth_b"),
                depth_c: gl.get_uniform_location(program, "u_depth_c"),
                depth_colour: gl.get_uniform_location(program, "u_depth_colour"),
                depth_colour_b: gl.get_uniform_location(program, "u_depth_colour_b"),
                range: gl.get_uniform_location(program, "u_range"),
                texture: gl.get_uniform_location(program, "u_texture"),
                cap_texture: gl.get_uniform_location(program, "u_cap_texture"),
                floor_clip: gl.get_uniform_location(program, "u_floor_clip"),
                floor_view: gl.get_uniform_location(program, "u_floor_view"),
                floor_origin: gl.get_uniform_location(program, "u_floor_origin"),
                floor_span: gl.get_uniform_location(program, "u_floor_span"),
                trim_mask: gl.get_uniform_location(program, "u_trim_mask"),
                trim_edge: gl.get_uniform_location(program, "u_trim_edge"),
                textured: gl.get_uniform_location(program, "u_textured"),
                mesh_depth: gl.get_uniform_location(program, "u_mesh_depth"),
                surface_grid: gl.get_uniform_location(program, "u_surface_grid"),
            }
        }
    }
}
pub(crate) struct MarkerUniforms {
    pub(crate) matrix: Option<glow::UniformLocation>,
    pub(crate) pixels: Option<glow::UniformLocation>,
    pub(crate) points: Option<glow::UniformLocation>,
    pub(crate) alpha: Option<glow::UniformLocation>,
}
impl MarkerUniforms {
    pub(crate) fn new(gl: &glow::Context, program: glow::Program) -> Self {
        // SAFETY: called with a current GL context; locations belong to `program`.
        unsafe {
            Self {
                matrix: gl.get_uniform_location(program, "u_matrix"),
                pixels: gl.get_uniform_location(program, "u_pixels"),
                points: gl.get_uniform_location(program, "u_points"),
                alpha: gl.get_uniform_location(program, "u_alpha"),
            }
        }
    }
}
/// Create a 1x1 texture that is sampler-complete on every driver.
///
/// macOS's GL driver reports `GLD_TEXTURE_INDEX_2D is unloadable` and
/// substitutes a zero texture when a float sampler points at a unit with
/// no texture, or at a texture whose minification filter expects mipmaps
/// that were never generated. Every sampler in the terrain program must
/// therefore always have a complete texture bound, even for branches the
/// current draw does not take, so fallbacks are created with an explicit
/// base/max level of 0, non-mipmap filters and clamp wrapping rather than
/// relying on texture defaults.
pub(crate) unsafe fn complete_texture(
    gl: &glow::Context,
    internal_format: u32,
    format: u32,
    data_type: u32,
    data: &[u8],
) -> Result<glow::Texture, String> {
    // SAFETY: called with a current GL context; the texture is owned by
    // the caller and `data` holds exactly one texel.
    unsafe {
        let texture = gl.create_texture()?;
        gl.active_texture(glow::TEXTURE0);
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        // Single-channel rows are not padded to four bytes.
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            internal_format as i32,
            1,
            1,
            0,
            format,
            data_type,
            glow::PixelUnpackData::Slice(Some(data)),
        );
        complete_sampler_parameters(gl);
        Ok(texture)
    }
}

/// Pin sampler state that keeps a single-level texture complete.
pub(crate) unsafe fn complete_sampler_parameters(gl: &glow::Context) {
    // SAFETY: called with a current GL context and a bound 2D texture.
    unsafe {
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
    }
}

/// GLSL Colour Depth ramp generated from the same authored stops
/// as the CPU raster, so 3D and mesh export cannot drift from
/// desktop/web/Mesh Depth colours. `u_depth_colour` is
/// (enabled, ramp min Coord Y, ramp max Coord Y, contour
/// interval); custom endpoints remap stops proportionally, as
/// `maps::depth_colour_ramp` does.
pub(crate) fn depth_ramp_glsl() -> String {
    let colour = |rgb: [u8; 3]| {
        format!(
            "vec3({:.6},{:.6},{:.6})",
            rgb[0] as f32 / 255.0,
            rgb[1] as f32 / 255.0,
            rgb[2] as f32 / 255.0
        )
    };
    let mut body = String::from(
        "vec3 depth_ramp(float y){float f=clamp((u_depth_colour.z-y)/max(u_depth_colour.z-u_depth_colour.y,0.001),0.0,1.0);float yy=150.0-f*1650.0;",
    );
    for pair in crate::maps::DEPTH_COLOUR_STOPS.windows(2) {
        let (y0, c0) = pair[0];
        let (y1, c1) = pair[1];
        if y0 == y1 {
            continue;
        }
        if c0 == c1 {
            body.push_str(&format!("if(yy>={y1:.1})return {};", colour(c0)));
        } else {
            body.push_str(&format!(
                "if(yy>={y1:.1})return mix({},{},({y0:.1}-yy)/{:.1});",
                colour(c0),
                colour(c1),
                y0 - y1
            ));
        }
    }
    let last = crate::maps::DEPTH_COLOUR_STOPS[crate::maps::DEPTH_COLOUR_STOPS.len() - 1].1;
    body.push_str(&format!("return {};}}", colour(last)));
    body
}

pub(crate) struct Gpu {
    pub(crate) export_pass: bool,
    pub(crate) export_clear: bool,
    pub(crate) full_detail: bool,
    pub(crate) bounds: [f32; 6],
    pub(crate) tiles: Vec<DetailGeometry>,
    pub(crate) export_tiles: std::collections::VecDeque<DetailGeometry>,
    /// Export tiles drawn but not yet destroyed: deleting buffers the GPU
    /// may still be reading can stall the driver, so destruction waits
    /// for the block readback sync point (or a memory cap).
    pub(crate) export_retired: Vec<DetailGeometry>,
    pub(crate) program: glow::Program,
    pub(crate) uniforms: ProgramUniforms,
    pub(crate) marker_uniforms: MarkerUniforms,
    pub(crate) resolve_accum: Option<glow::UniformLocation>,
    pub(crate) authored_uniforms: AuthoredUniforms,
    pub(crate) vao: glow::VertexArray,
    pub(crate) vertices: glow::Buffer,
    pub(crate) indices: glow::Buffer,
    pub(crate) framebuffer: glow::Framebuffer,
    pub(crate) color: glow::Texture,
    pub(crate) resolved: glow::Framebuffer,
    pub(crate) resolved_color: glow::Texture,
    pub(crate) resolve_program: glow::Program,
    pub(crate) resolve_vao: glow::VertexArray,
    pub(crate) depth: glow::Renderbuffer,
    pub(crate) count: i32,
    pub(crate) size: [i32; 2],
    pub(crate) alive: bool,
    pub(crate) colors: glow::Buffer,
    pub(crate) marker_program: glow::Program,
    pub(crate) marker_vao: glow::VertexArray,
    pub(crate) marker_buffer: glow::Buffer,
    pub(crate) hit: Hit,
    pub(crate) source_positions: Vec<V3>,
    pub(crate) source_indices: Vec<u32>,
    pub(crate) view_key: Option<ViewKey>,
    pub(crate) view_bounds: Option<[f32; 6]>,
    pub(crate) surface: Option<GpuSurface>,
    pub(crate) terrain_colours: Option<terrain_colours::Gpu>,
    pub(crate) top_down: bool,
    pub(crate) floor_clip: glow::Texture,
    pub(crate) floor_clip_enabled: bool,
    pub(crate) floor_origin: [f32; 2],
    pub(crate) floor_span: f32,
    pub(crate) trim_mask: glow::Texture,
    pub(crate) trim_enabled: bool,
    /// Complete 1x1 fallback bound to terrain samplers that have no
    /// real texture for the current draw.
    pub(crate) white_texture: glow::Texture,
    /// Lazily created Mesh Depth GPU prototype resources.
    pub(crate) mesh_depth: Option<MeshDepthGpu>,
    pub(crate) aurora: [Option<Box<Gpu>>; 2],
    pub(crate) structures: std::collections::HashMap<String, Box<Gpu>>,
    pub(crate) model_textures: std::collections::HashMap<String, glow::Texture>,
}
impl Gpu {
    pub(crate) fn attach_terrain(
        &mut self,
        gl: &glow::Context,
        data: terrain_colours::Data,
    ) -> Result<(), String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
        }
        self.terrain_colours = Some(terrain_colours::Gpu::new(gl, data)?);
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_vertex_array(None);
        }
        self.view_key = None;
        Ok(())
    }
    /// Create Mesh Depth GPU resources on first use, upload the
    /// surface grid and pigment when their key changes, and size
    /// the smoothed-height target. Called before the paint
    /// callback is committed so any failure falls back to the
    /// sidecar or height grid instead of painting garbage.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ensure_mesh_depth(
        &mut self,
        gl: &glow::Context,
        key: &MeshDepthUploadKey,
        meta: &Metadata,
        heights: &[f32],
        regions: &[u16],
        size: [i32; 2],
    ) -> Result<(), String> {
        if self.mesh_depth.is_none() {
            self.mesh_depth = Some(MeshDepthGpu::new(gl)?);
        }
        let mesh_depth = self.mesh_depth.as_mut().unwrap();
        mesh_depth.ensure_upload(gl, key, meta, heights, regions)?;
        mesh_depth.ensure_size(gl, size)
    }
    pub(crate) fn attach_surface(
        &mut self,
        gl: &glow::Context,
        surface: ModelSurface,
    ) -> Result<(), String> {
        self.attach_surface_cached(gl, surface, None)
    }
    pub(crate) fn attach_surface_cached(
        &mut self,
        gl: &glow::Context,
        surface: ModelSurface,
        shared: Option<&mut std::collections::HashMap<String, glow::Texture>>,
    ) -> Result<(), String> {
        let shared_textures = shared.is_some();
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &surface.uv_bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(3);
            gl.vertex_attrib_pointer_f32(3, 2, glow::FLOAT, false, 8, 0);
            gl.bind_vertex_array(None);
            let mut materials = vec![];
            let mut local = std::collections::HashMap::new();
            let uploaded = shared.unwrap_or(&mut local);
            for mut m in surface.materials {
                // Older imports retained these names but not shader visibility.
                // Hide technical render passes immediately; refreshed imports
                // also remove them from geometry and cached 2D projections.
                let name = m.material_name.to_ascii_lowercase();
                let shader = m.shader_name.to_ascii_lowercase();
                m.policy.hidden |= name == "depthonly"
                    || name.starts_with("x_atmolight_")
                    || name.contains("shadowcaster")
                    || shader.contains("depthonly")
                    || shader.contains("fakevolumetriclight");
                // Glass keeps its authored albedo here too, as in
                // the planner; only its blend equation is
                // approximated by the planner material policy.
                if super::planner::preview_glass(&m.material_name, &m.shader_name, m.policy.hidden)
                {
                    m.policy = super::planner::planner_material_policy(
                        &m.material_name,
                        &m.shader_name,
                        m.policy,
                    );
                }
                if let Some(texture) = m
                    .texture
                    .as_ref()
                    .and_then(|name| uploaded.get(name))
                    .copied()
                {
                    materials.push((Some(texture), m.color, m.policy));
                    continue;
                }
                let texture = if let Some(pixels) = m.pixels {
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
                    gl.tex_parameter_i32(
                        glow::TEXTURE_2D,
                        glow::TEXTURE_WRAP_S,
                        glow::REPEAT as i32,
                    );
                    gl.tex_parameter_i32(
                        glow::TEXTURE_2D,
                        glow::TEXTURE_WRAP_T,
                        glow::REPEAT as i32,
                    );
                    Some(texture)
                } else {
                    None
                };
                if let (Some(name), Some(texture)) = (&m.texture, texture) {
                    uploaded.insert(name.clone(), texture);
                }
                materials.push((texture, m.color, m.policy));
            }
            self.surface = Some(GpuSurface {
                shared_textures,
                buffer,
                materials,
                batches: surface.batches,
            });
        }
        Ok(())
    }
    pub(crate) fn new(
        gl: &glow::Context,
        mesh: &Mesh,
        atlas: Option<&Atlas>,
    ) -> Result<Self, String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let version = egui_glow::ShaderVersion::get(gl);
            if !version.is_new_shader_interface() {
                return Err("The 3D map requires OpenGL 3 or newer.".into());
            }
            let header = format!(
                "{}{}",
                version.version_declaration(),
                if version.is_embedded() {
                    "precision highp float;\n"
                } else {
                    ""
                }
            );
            // Triplanar weights divide by the largest normal component
            // before the sharpness power: authored sharpness reaches ~67,
            // so pow(abs(n), 2*sharpness) on a diagonal normal is ~1e-8
            // or less, and normalising against a 1e-4 floor scaled the
            // side texture toward black on diagonal slopes and cliff
            // edges instead of renormalising it. With the largest
            // component scaled to 1 the weight sum is at least 1 and the
            // normalised weights are mathematically identical.
            // Textured terrain (u_textured == 2) keeps only a light biome
            // tint and relief shading: at full strength both washed the
            // albedo out to biome colours over grey relief, especially for
            // pale snow/ice terrain, so textures looked absent.
            // Mesh Depth GPU pass 1 (u_mesh_depth) runs before
            // every other discard: trim, floor clip, cut/range
            // and opening do not apply, and the fragment writes
            // its world height when it lies inside the surface
            // grid 3x3 band expanded by 6 m, mirroring the
            // sidecar surface selection. A non-finite grid centre
            // (sentinel) keeps the hit, as KeepNoGrid does.
            const FRAGMENT_SOURCE: &str = "uniform float u_mesh_depth; uniform sampler2D u_surface_grid; uniform sampler2D u_trim_mask; uniform float u_trim_edge; uniform sampler2D u_floor_clip; uniform float u_floor_view; uniform vec2 u_floor_origin; uniform float u_floor_span; in float v_material_weight; uniform sampler2D u_cap_texture; uniform vec2 u_has_terrain_tex; uniform vec2 u_side_scale; uniform vec2 u_cap_scale; uniform vec2 u_side_offset; uniform vec2 u_cap_offset; uniform vec4 u_side_color; uniform vec4 u_cap_color; uniform vec2 u_cap_edge; uniform vec3 u_cap_params; in vec2 v_uv; uniform sampler2D u_texture; uniform float u_textured; uniform float u_alpha_mode;uniform float u_alpha_cutoff;uniform float u_premultiply; uniform vec4 u_tint; in vec3 v_pos; in vec3 v_normal; in vec3 v_color; uniform float u_cut; uniform vec3 u_eye; uniform vec3 u_target; uniform float u_opening; uniform float u_biome; uniform float u_relief; uniform vec2 u_range; uniform vec4 u_depth_a; uniform vec3 u_depth_light; uniform vec4 u_depth_b; uniform vec2 u_depth_c; uniform vec4 u_depth_colour; uniform vec2 u_depth_colour_b; out vec4 out_color; vec4 terrain_sample(vec3 n){vec3 an=abs(n);float am=max(max(an.x,an.y),an.z);vec3 w=am>0.0001?pow(an/am,vec3(2.0*u_cap_params.z)):vec3(0.333333);w/=dot(w,vec3(1.0));vec4 sx=u_has_terrain_tex.x>0.5?texture(u_texture,v_pos.yz*u_side_scale+u_side_offset):vec4(1.0);vec4 sz=u_has_terrain_tex.x>0.5?texture(u_texture,v_pos.yx*u_side_scale+u_side_offset):vec4(1.0);vec4 sy=u_has_terrain_tex.x>0.5?texture(u_texture,v_pos.xz*u_side_scale+u_side_offset):vec4(1.0);vec4 side=(sx*w.x+sy*w.y+sz*w.z)*u_side_color;vec4 cap=(u_has_terrain_tex.y>0.5?texture(u_cap_texture,v_pos.xz*u_cap_scale+u_cap_offset):vec4(1.0));float cap_alpha=cap.a;cap*=u_cap_color;float cw=u_cap_params.x< -1.5?0.0:(u_cap_params.x<0.0?smoothstep(u_cap_edge.x-u_cap_edge.y,u_cap_edge.x+u_cap_edge.y,n.y):1.0-clamp((clamp(1.0-(n.y+u_cap_params.y)*u_cap_params.x-cap_alpha,-1.0,1.0)+u_cap_edge.y)/(2.0*u_cap_edge.y),0.0,1.0));side.a=1.0;cap.a=1.0;return mix(side,cap,cw);} void main(){if(u_mesh_depth>0.5){ivec2 dims=textureSize(u_surface_grid,0);vec2 guv=(v_pos.xz-u_floor_origin)/u_floor_span;ivec2 cell=clamp(ivec2(floor(guv*vec2(dims))),ivec2(0),dims-ivec2(1));float centre=texelFetch(u_surface_grid,cell,0).r;if(centre>-9999.0){float lo=centre;float hi=centre;for(int dy=-1;dy<=1;dy++){for(int dx=-1;dx<=1;dx++){ivec2 c=clamp(cell+ivec2(dx,dy),ivec2(0),dims-ivec2(1));float h=texelFetch(u_surface_grid,c,0).r;if(h>-9999.0){lo=min(lo,h);hi=max(hi,h);}}}if(v_pos.y<lo-6.0||v_pos.y>hi+6.0)discard;}out_color=vec4(v_pos.y,0.0,0.0,1.0);return;}if(u_trim_edge>0.5){vec2 tuv=(v_pos.xz-u_floor_origin)/u_floor_span;if(any(lessThan(tuv,vec2(0.0)))||any(greaterThanEqual(tuv,vec2(1.0)))||texture(u_trim_mask,tuv).r<0.5)discard;}if(u_floor_view>0.5){vec2 uv=(v_pos.xz-u_floor_origin)/u_floor_span;if(any(lessThan(uv,vec2(0.0)))||any(greaterThanEqual(uv,vec2(1.0))))discard;float limit=texture(u_floor_clip,uv).r;if(limit< -9999.0||v_pos.y>limit)discard;}if(v_pos.y>u_cut || v_pos.y<u_range.x || v_pos.y>u_range.y)discard; vec3 axis=normalize(u_eye-u_target); vec3 rel=v_pos-u_target; float along=dot(rel,axis); if(u_opening>0.0 && along>8.0 && along<length(u_eye-u_target) && length(rel-axis*along)<u_opening)discard; vec3 n=v_normal/max(length(v_normal),0.0001);if(!gl_FrontFacing)n=-n;float light=u_depth_a.x+(1.0-u_depth_a.x)*max(dot(n,normalize(u_depth_light)),0.0);vec3 base=mix(vec3(0.68,0.78,0.80),v_color,u_biome);if(u_depth_colour.x>0.5&&u_relief>0.5&&abs(u_textured)<0.5){base=mix(depth_ramp(v_pos.y),v_color,u_biome);}vec4 albedo=u_textured>2.5?vec4(0.0,0.0,0.0,1.0):(u_textured>1.5?terrain_sample(v_normal/max(length(v_normal),0.0001)):(u_textured>0.5?texture(u_texture,v_uv)*u_tint:(u_textured> -0.5?vec4(base,1.0):u_tint)));if(u_textured<1.5){if(u_alpha_mode<0.5)albedo.a=1.0;else if(u_alpha_mode<1.5){if(albedo.a<u_alpha_cutoff)discard;albedo.a=1.0;}else{if(albedo.a<0.001)discard;if(u_premultiply>0.5)albedo.rgb*=albedo.a;}}if(u_textured>1.5&&u_textured<2.5){albedo.rgb=mix(albedo.rgb,albedo.rgb*0.55+v_color*0.45,u_biome*0.25);}vec3 shaded=albedo.rgb*mix(1.0,light,u_relief*u_depth_a.y*(u_textured>1.5&&u_textured<2.5?0.55:1.0));if(u_depth_colour.x>0.5&&u_relief>0.5&&abs(u_textured)<0.5&&u_depth_colour_b.x>0.0){float phase=fract(v_pos.y/max(u_depth_colour.w,0.001));float dist=min(phase,1.0-phase)*u_depth_colour.w;float width=max(u_depth_colour.w*0.08,0.25);shaded*=1.0-u_depth_colour_b.x*exp(-(dist/width)*(dist/width));} shaded=mix(shaded,vec3(dot(shaded,vec3(0.333333))),u_depth_a.z); shaded=clamp((shaded-u_depth_b.x)/max(1.0-u_depth_b.x-u_depth_b.y,0.001),0.0,1.0); shaded=clamp(vec3(0.5)+(shaded-vec3(0.5))*u_depth_b.z,0.0,1.0); shaded=pow(shaded,vec3(u_depth_b.w)); shaded=clamp((shaded-vec3(u_depth_c.x))/max(u_depth_c.y-u_depth_c.x,0.001),0.0,1.0); out_color=vec4(shaded*(u_textured>1.5&&u_textured<2.5?v_material_weight:1.0),u_textured>2.5?0.0:(u_textured>1.5?v_material_weight:albedo.a));}";
            let fragment_source = FRAGMENT_SOURCE.replace(
                "out vec4 out_color;",
                &format!("out vec4 out_color; {}", depth_ramp_glsl()),
            );
            let sources = [
                (
                    glow::VERTEX_SHADER,
                    "in float a_type; uniform float u_material; out float v_material_weight; in vec3 a_pos; in vec3 a_normal; in vec3 a_color; in vec2 a_uv; out vec2 v_uv; uniform mat4 u_matrix; uniform vec3 u_eye; uniform float u_coverage_bias; uniform float u_coverage_top; out vec3 v_pos; out vec3 v_normal; out vec3 v_color; void main(){v_material_weight=abs(a_type-u_material)<0.5?1.0:0.0;v_uv=a_uv;v_pos=a_pos;v_normal=a_normal;v_color=a_color;gl_Position=u_matrix*vec4(a_pos,1.0);if(u_coverage_bias>0.0){vec3 direction=u_coverage_top>0.5?vec3(0.0,1.0,0.0):normalize(u_eye-a_pos);vec4 shifted=u_matrix*vec4(a_pos+direction*u_coverage_bias,1.0);gl_Position.z=shifted.w>0.0?shifted.z/shifted.w*gl_Position.w:-gl_Position.w;}}",
                ),
                (glow::FRAGMENT_SHADER, fragment_source.as_str()),
            ];
            let program = gl.create_program()?;
            let mut shaders = vec![];
            for (kind, source) in sources {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{header}{source}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    for s in shaders {
                        gl.delete_shader(s);
                    }
                    gl.delete_program(program);
                    return Err(error);
                }
                gl.attach_shader(program, shader);
                shaders.push(shader);
            }
            gl.bind_attrib_location(program, 0, "a_pos");
            gl.bind_attrib_location(program, 1, "a_normal");
            gl.bind_attrib_location(program, 2, "a_color");
            gl.bind_attrib_location(program, 3, "a_uv");
            gl.bind_attrib_location(program, 4, "a_type");
            gl.link_program(program);
            for shader in shaders {
                gl.detach_shader(program, shader);
                gl.delete_shader(shader);
            }
            if !gl.get_program_link_status(program) {
                let error = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(error);
            }
            let vao = gl.create_vertex_array()?;
            let vertices = gl.create_buffer()?;
            let indices = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertices));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &mesh.vertices, glow::STATIC_DRAW);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(indices));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &mesh.indices, glow::STATIC_DRAW);
            for (attribute, offset) in [(0, 0), (1, 12)] {
                gl.enable_vertex_attrib_array(attribute);
                gl.vertex_attrib_pointer_f32(attribute, 3, glow::FLOAT, false, 24, offset);
            }
            let colors = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(colors));
            let mut bytes = Vec::with_capacity(mesh.vertices.len() / 2);
            for vertex in mesh.vertices.as_chunks::<24>().0 {
                let p = std::array::from_fn(|i| {
                    f32::from_ne_bytes(vertex[i * 4..i * 4 + 4].try_into().unwrap())
                });
                let c = atlas
                    .map(|a| biome_color(a, p))
                    .unwrap_or([0.65, 0.79, 0.82]);
                for v in c {
                    bytes.extend_from_slice(&v.to_ne_bytes());
                }
            }
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 3, glow::FLOAT, false, 12, 0);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let floor_clip = complete_texture(
                gl,
                glow::R32F,
                glow::RED,
                glow::FLOAT,
                &10000.0f32.to_ne_bytes(),
            )?;
            let marker_program = marker_program(gl, &header)?;
            let marker_vao = gl.create_vertex_array()?;
            let marker_buffer = gl.create_buffer()?;
            gl.bind_vertex_array(Some(marker_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(marker_buffer));
            for (a, n, offset) in [(0, 3, 0), (1, 3, 12), (2, 1, 24)] {
                gl.enable_vertex_attrib_array(a);
                gl.vertex_attrib_pointer_f32(a, n, glow::FLOAT, false, 28, offset);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let trim_mask =
                complete_texture(gl, glow::R8, glow::RED, glow::UNSIGNED_BYTE, &[255u8])?;
            let white_texture = complete_texture(
                gl,
                glow::RGBA8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                &[255, 255, 255, 255],
            )?;
            let resolve_program = terrain_resolve_program(gl, &header)?;
            Ok(Self {
                mesh_depth: None,
                aurora: [None, None],
                structures: Default::default(),
                model_textures: Default::default(),
                export_pass: false,
                export_clear: true,
                bounds: mesh.bounds,
                full_detail: false,
                tiles: Vec::new(),
                export_tiles: Default::default(),
                export_retired: Vec::new(),
                program,
                uniforms: ProgramUniforms::new(gl, program),
                marker_uniforms: MarkerUniforms::new(gl, marker_program),
                resolve_accum: gl.get_uniform_location(resolve_program, "u_accum"),
                authored_uniforms: AuthoredUniforms::new(gl, program),
                vao,
                vertices,
                indices,
                framebuffer: gl.create_framebuffer()?,
                color: gl.create_texture()?,
                resolved: gl.create_framebuffer()?,
                resolved_color: gl.create_texture()?,
                resolve_program,
                resolve_vao: gl.create_vertex_array()?,
                depth: gl.create_renderbuffer()?,
                count: mesh.count,
                size: [0, 0],
                alive: true,
                colors,
                marker_program,
                marker_vao,
                marker_buffer,
                hit: Hit::default(),
                source_positions: mesh
                    .vertices
                    .as_chunks::<24>()
                    .0
                    .iter()
                    .map(|v| {
                        std::array::from_fn(|i| {
                            f32::from_ne_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                        })
                    })
                    .collect(),
                source_indices: mesh
                    .indices
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|v| u32::from_ne_bytes(*v))
                    .collect(),
                view_key: None,
                view_bounds: None,
                surface: None,
                terrain_colours: None,
                top_down: false,
                floor_clip,
                trim_mask,
                white_texture,
                trim_enabled: false,
                floor_clip_enabled: false,
                floor_origin: [0.0; 2],
                floor_span: 4096.0,
            })
        }
    }
    /// Rebuild only the element buffer on a mode change. Geometry and colours stay uploaded.
    pub(crate) fn set_view(&mut self, gl: &glow::Context, atlas: &Atlas) {
        let key = ViewKey::of(atlas);
        if self.view_key == Some(key) {
            return;
        }
        // Only Trim Map Edge cuts the edge; Depth Colouring keeps
        // finite void-biome terrain on the ramp.
        self.trim_enabled = atlas.trim_map_edge;
        self.floor_clip_enabled = self.top_down && !atlas.layer.is_surface_or_land();
        self.floor_origin = [atlas.meta.origin[0], atlas.meta.origin[2]];
        self.floor_span = atlas.meta.world_size;
        let grid_texels = atlas.meta.width.checked_mul(atlas.meta.height).unwrap_or(0);
        if self.floor_clip_enabled && atlas.maps[atlas.layer.index()].heights.len() != grid_texels {
            // A mismatched upload would leave the sampler incomplete;
            // keep the complete 1x1 fallback and skip floor clipping.
            self.floor_clip_enabled = false;
        }
        if self.floor_clip_enabled {
            let cuts: Vec<u8> = atlas.maps[atlas.layer.index()]
                .heights
                .iter()
                .enumerate()
                .flat_map(|(i, h)| {
                    let cut = atlas.cave_intervals.floor_cut(i, *h);
                    // Finite sentinel avoids driver-specific NaN texture handling.
                    (if cut.is_finite() { cut } else { -10000.0 }).to_ne_bytes()
                })
                .collect();
            // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
            unsafe {
                gl.active_texture(glow::TEXTURE2);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.floor_clip));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::R32F as i32,
                    atlas.meta.width as i32,
                    atlas.meta.height as i32,
                    0,
                    glow::RED,
                    glow::FLOAT,
                    glow::PixelUnpackData::Slice(Some(&cuts)),
                );
                complete_sampler_parameters(gl);
                gl.active_texture(glow::TEXTURE0);
            }
        }
        let trim_mask = self.trim_enabled.then(|| {
            crate::maps::trim_inside(&atlas.meta, &atlas.map_biomes)
                .iter()
                .map(|inside| if *inside { 255 } else { 0 })
                .collect::<Vec<u8>>()
        });
        if trim_mask
            .as_ref()
            .is_some_and(|mask| mask.len() != grid_texels)
        {
            // Keep the complete 1x1 fallback rather than uploading a
            // mismatched mask that leaves the sampler incomplete.
            self.trim_enabled = false;
        }
        if let Some(mask) = trim_mask.filter(|_| self.trim_enabled) {
            // SAFETY: called with a current GL context; mask is width*height bytes.
            unsafe {
                gl.active_texture(glow::TEXTURE3);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.trim_mask));
                gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::R8 as i32,
                    atlas.meta.width as i32,
                    atlas.meta.height as i32,
                    0,
                    glow::RED,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(&mask)),
                );
                // The trim cut follows exact raster cell edges, so the
                // complete-sampler parameters use NEAREST filtering.
                complete_sampler_parameters(gl);
                gl.active_texture(glow::TEXTURE0);
            }
        }
        let visible: Vec<bool> = self
            .source_positions
            .iter()
            .map(|p| terrain_in_view(atlas, *p) && (!self.top_down || top_down_in_view(atlas, *p)))
            .collect();
        let mut bounds = [f32::INFINITY; 6];
        bounds[3..].fill(f32::NEG_INFINITY);
        let mut any = false;
        for (p, visible) in self.source_positions.iter().zip(&visible) {
            if *visible {
                any = true;
                for i in 0..3 {
                    bounds[i] = bounds[i].min(p[i]);
                    bounds[i + 3] = bounds[i + 3].max(p[i]);
                }
            }
        }
        self.view_bounds = any.then_some(bounds);
        let mut indices = Vec::with_capacity(self.source_indices.len() * 2);
        for face in self.source_indices.as_chunks::<3>().0 {
            // Majority membership retains boundary triangles without unrelated overburden.
            if face.iter().filter(|i| visible[**i as usize]).count() >= 2 {
                for id in face {
                    indices.extend_from_slice(&id.to_ne_bytes());
                }
            }
        }
        self.count = (indices.len() / 4) as i32;
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &indices, glow::STATIC_DRAW);
            if let Some(colours) = &mut self.terrain_colours {
                colours.update(
                    gl,
                    self.source_indices
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .copied()
                        .filter(|f| f.iter().filter(|i| visible[**i as usize]).count() >= 2),
                );
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
            }
            gl.bind_vertex_array(None);
        }
        self.view_key = Some(key);
    }
    pub(crate) fn resolve_terrain(&self, gl: &glow::Context) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.resolved));
            // The hidden worker's egui pass may have changed the viewport since
            // the last source mesh was drawn into this output block.
            gl.viewport(0, 0, self.size[0], self.size[1]);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.disable(glow::BLEND);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.use_program(Some(self.resolve_program));
            gl.bind_vertex_array(Some(self.resolve_vao));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.color));
            gl.uniform_1_i32(self.resolve_accum.as_ref(), 0);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }
    /// Draw an already uploaded static object into the terrain framebuffer/depth.
    pub(crate) fn draw_authored(
        gl: &glow::Context,
        uniforms: &AuthoredUniforms,
        model: &Gpu,
        eye: V3,
        transparent: bool,
        matrix: [f32; 16],
    ) {
        let Some(surface) = &model.surface else {
            return;
        };
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            for (location, value) in [
                (uniforms.biome.as_ref(), 0.),
                (uniforms.floor_view.as_ref(), 0.),
                (uniforms.trim_edge.as_ref(), 0.),
                (uniforms.cut.as_ref(), 10000.),
                (uniforms.opening.as_ref(), 0.),
                // Authored objects never take the Mesh Depth
                // height-writing branch.
                (uniforms.mesh_depth.as_ref(), 0.),
            ] {
                gl.uniform_1_f32(location, value);
            }
            gl.uniform_2_f32_slice(uniforms.range.as_ref(), &[-10000., 10000.]);
            gl.disable(glow::CULL_FACE);
            gl.active_texture(glow::TEXTURE0);
            gl.uniform_1_i32(uniforms.texture.as_ref(), 0);
            gl.bind_vertex_array(Some(model.vao));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(model.indices));
            let visibility = LoadPriority {
                focus: eye,
                radius: f32::INFINITY,
                top_down: false,
                matrix: Some(matrix),
            };
            let mut batches: Vec<_> = surface
                .batches
                .iter()
                .filter(|b| {
                    visibility.visible(b.bounds)
                        && !surface.materials[b.material].2.hidden
                        && (surface.materials[b.material].2.alpha_mode == 2) == transparent
                })
                .collect();
            if transparent {
                batches.sort_by(|a, b| {
                    dot(sub(b.center, eye), sub(b.center, eye))
                        .total_cmp(&dot(sub(a.center, eye), sub(a.center, eye)))
                });
            }
            gl.depth_func(if transparent {
                glow::LEQUAL
            } else {
                glow::LESS
            });
            for batch in batches {
                let (texture, tint, policy) = &surface.materials[batch.material];
                gl.uniform_1_f32(uniforms.alpha_mode.as_ref(), policy.alpha_mode as f32);
                gl.uniform_1_f32(uniforms.alpha_cutoff.as_ref(), policy.cutoff);
                gl.uniform_1_f32(
                    uniforms.premultiply.as_ref(),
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
                gl.depth_mask(policy.depth_write);
                gl.bind_texture(glow::TEXTURE_2D, texture.or(Some(model.white_texture)));
                gl.uniform_1_f32(
                    uniforms.textured.as_ref(),
                    if texture.is_some() { 1. } else { -1. },
                );
                gl.uniform_4_f32_slice(uniforms.tint.as_ref(), tint);
                gl.draw_elements(
                    glow::TRIANGLES,
                    batch.count,
                    glow::UNSIGNED_INT,
                    batch.start * 4,
                );
            }
            gl.depth_mask(true);
            gl.depth_func(glow::LESS);
            gl.disable(glow::BLEND);
            gl.uniform_1_f32(uniforms.alpha_mode.as_ref(), 0.);
            gl.uniform_1_f32(uniforms.premultiply.as_ref(), 0.);
        }
    }
    pub(crate) fn paint(
        &mut self,
        gl: &glow::Context,
        destination: Option<glow::Framebuffer>,
        info: egui::PaintCallbackInfo,
        matrix: [f32; 16],
        cut: f32,
        options: RenderOptions<'_>,
    ) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            if !self.alive {
                return;
            }
            let viewport = info.viewport_in_pixels();
            let w = viewport.width_px;
            let h = viewport.height_px;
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
                    glow::RGBA32F as i32,
                    w,
                    h,
                    0,
                    glow::RGBA,
                    glow::FLOAT,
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
                gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH24_STENCIL8, w, h);
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_STENCIL_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(self.depth),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.resolved));
                gl.bind_texture(glow::TEXTURE_2D, Some(self.resolved_color));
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
                    glow::NEAREST as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::NEAREST as i32,
                );
                gl.framebuffer_texture_2d(
                    glow::FRAMEBUFFER,
                    glow::COLOR_ATTACHMENT0,
                    glow::TEXTURE_2D,
                    Some(self.resolved_color),
                    0,
                );
                gl.framebuffer_renderbuffer(
                    glow::FRAMEBUFFER,
                    glow::DEPTH_STENCIL_ATTACHMENT,
                    glow::RENDERBUFFER,
                    Some(self.depth),
                );
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
                self.size = [w, h];
            }
            gl.viewport(0, 0, w, h);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.front_face(glow::CW);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_mask(true);
            gl.depth_func(glow::LESS);
            if options.mesh_depth.is_some() {
                // No-hit sentinel in R; the shade pass fills it
                // from the surface grid or background.
                gl.clear_color(-10000.0, 0.0, 0.0, 1.0);
            } else {
                gl.clear_color(0.02, 0.07, 0.10, 1.0);
            }
            gl.clear_depth_f32(1.0);
            gl.disable(glow::STENCIL_TEST);
            gl.stencil_mask(0xff);
            gl.clear_stencil(0);
            if !self.export_pass || self.export_clear {
                gl.clear(
                    glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT,
                );
            }
            gl.use_program(Some(self.program));
            gl.uniform_matrix_4_f32_slice(self.uniforms.matrix.as_ref(), false, &matrix);
            gl.uniform_1_f32(self.uniforms.cut.as_ref(), cut);
            gl.uniform_1_f32(self.uniforms.coverage_bias.as_ref(), 0.);
            gl.uniform_1_f32(
                self.uniforms.coverage_top.as_ref(),
                if self.top_down { 1. } else { 0. },
            );
            gl.uniform_3_f32_slice(self.uniforms.eye.as_ref(), &options.eye);
            gl.uniform_3_f32_slice(self.uniforms.target.as_ref(), &options.target);
            gl.uniform_1_f32(self.uniforms.opening.as_ref(), options.opening);
            gl.uniform_1_f32(
                self.uniforms.biome.as_ref(),
                crate::maps::sanitize_biome_shading(options.biome),
            );
            gl.uniform_1_f32(
                self.uniforms.relief.as_ref(),
                if options.relief { 1.0 } else { 0.0 },
            );
            let depth = options.depth_params.sanitized();
            let azimuth = depth.light_azimuth.to_radians();
            let horizontal = (1.0 - depth.light_height * depth.light_height)
                .max(0.0)
                .sqrt();
            gl.uniform_4_f32_slice(
                self.uniforms.depth_a.as_ref(),
                &[
                    (0.48 + depth.ambient_fill - 0.63).clamp(0.0, 1.0),
                    if depth.hillshade {
                        depth.relief_strength / 0.95
                    } else {
                        0.0
                    },
                    // Biome Map wins over a neutral preset in
                    // the 3D and export shader too, matching the
                    // desktop and web rasters; with Biome Map
                    // off the preset's neutral desaturation is
                    // preserved.
                    if depth.neutral && options.biome <= 0.0 && !depth.depth_colouring {
                        1.0
                    } else {
                        0.0
                    },
                    0.0,
                ],
            );
            gl.uniform_3_f32_slice(
                self.uniforms.depth_light.as_ref(),
                &[
                    -0.5 + horizontal * azimuth.cos() + 0.5,
                    1.0 + depth.light_height - 0.707,
                    0.4 - horizontal * azimuth.sin() - 0.5,
                ],
            );
            gl.uniform_4_f32_slice(
                self.uniforms.depth_b.as_ref(),
                &[
                    depth.min_brightness - 0.25,
                    0.98 - depth.max_brightness,
                    depth.contrast,
                    depth.gamma,
                ],
            );
            gl.uniform_2_f32_slice(
                self.uniforms.depth_c.as_ref(),
                &[depth.black_point, depth.white_point],
            );
            // Colour Depth in the shader: ramp subject with biome
            // colour blended over it by u_biome (Biome Map off or
            // Biome Shading 0% is the pure ramp, 100% full tint).
            // Terrain Textures keeps its own albedo, so colouring
            // only applies to untextured terrain relief.
            let colour_depth = depth.depth_colouring && options.relief && !options.terrain_colours;
            gl.uniform_4_f32_slice(
                self.uniforms.depth_colour.as_ref(),
                &[
                    if colour_depth { 1.0 } else { 0.0 },
                    depth.depth_colour_min_y,
                    depth.depth_colour_max_y,
                    depth.contour_interval,
                ],
            );
            gl.uniform_2_f32_slice(
                self.uniforms.depth_colour_b.as_ref(),
                &[depth.contour_strength, 0.0],
            );
            gl.uniform_2_f32_slice(self.uniforms.range.as_ref(), &options.range);
            // Bind a complete texture to every sampler in the program
            // before the first draw, including the depth prepass whose
            // branches do not sample them: macOS validates inactive
            // samplers and substitutes a zero texture for incomplete
            // units. Terrain colour draws replace units 0 and 1 with
            // material textures and restore the fallback afterwards.
            for (unit, uniform) in [(0, &self.uniforms.texture), (1, &self.uniforms.cap_texture)] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.white_texture));
                gl.uniform_1_i32(uniform.as_ref(), unit as i32);
            }
            gl.uniform_1_i32(self.uniforms.floor_clip.as_ref(), 2);
            gl.uniform_1_f32(
                self.uniforms.floor_view.as_ref(),
                // Mesh Depth pass 1 disables floor clipping; the
                // shader early-out also bypasses it.
                if self.floor_clip_enabled && options.mesh_depth.is_none() {
                    1.0
                } else {
                    0.0
                },
            );
            gl.uniform_2_f32_slice(self.uniforms.floor_origin.as_ref(), &self.floor_origin);
            gl.uniform_1_f32(self.uniforms.floor_span.as_ref(), self.floor_span);
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.floor_clip));
            gl.uniform_1_i32(self.uniforms.trim_mask.as_ref(), 3);
            gl.uniform_1_f32(
                self.uniforms.trim_edge.as_ref(),
                // Mesh Depth pass 1 disables the trim discard;
                // the desktop screen-space trim mask still cuts
                // the shaded result, as it does the sidecar.
                if (options.trim_map_edge || colour_depth)
                    && self.trim_enabled
                    && options.mesh_depth.is_none()
                {
                    1.0
                } else {
                    0.0
                },
            );
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.trim_mask));
            // Mesh Depth surface grid on unit 4 and pigment on
            // unit 5, complete-bound before every draw for the
            // same macOS reason as units 0-3. Outside the mode
            // the floor-clip and white fallbacks keep the
            // samplers complete; inside it the caller has already
            // ensured the real uploads.
            gl.uniform_1_f32(
                self.uniforms.mesh_depth.as_ref(),
                if options.mesh_depth.is_some() {
                    1.0
                } else {
                    0.0
                },
            );
            gl.uniform_1_i32(self.uniforms.surface_grid.as_ref(), 4);
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(
                glow::TEXTURE_2D,
                Some(
                    self.mesh_depth
                        .as_ref()
                        .map(|mesh_depth| mesh_depth.surface_grid)
                        .unwrap_or(self.floor_clip),
                ),
            );
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(
                glow::TEXTURE_2D,
                Some(
                    self.mesh_depth
                        .as_ref()
                        .map(|mesh_depth| mesh_depth.pigment)
                        .unwrap_or(self.white_texture),
                ),
            );
            gl.active_texture(glow::TEXTURE0);
            let visibility = LoadPriority {
                focus: options.eye,
                radius: f32::INFINITY,
                top_down: self.top_down,
                matrix: Some(matrix),
            };
            // When textures are requested, a detail tile without material
            // bindings must not draw: it would stencil-clip the textured
            // overview and paint flat biome/grey over it. Skipping it lets
            // the overview fill that area until a textured tile loads.
            let mut visible_tiles: Vec<_> = self
                .tiles
                .iter()
                .filter(|tile| {
                    visibility.visible(tile.bounds)
                        && (!options.terrain_colours || tile.colours.is_some())
                })
                .collect();
            let distance = |tile: &DetailGeometry| {
                (0..3)
                    .map(|i| {
                        (options.eye[i] - options.eye[i].clamp(tile.bounds[i], tile.bounds[i + 3]))
                            .powi(2)
                    })
                    .sum::<f32>()
            };
            if !self.export_pass {
                visible_tiles.sort_by_cached_key(|t| distance(t).to_bits());
            }
            if options.terrain && !self.full_detail && !visible_tiles.is_empty() {
                // First measure the overview depth. A deeply buried fine chunk
                // must not remove a surface that lies in front of it.
                gl.color_mask(false, false, false, false);
                gl.uniform_1_f32(self.uniforms.textured.as_ref(), 0.);
                gl.bind_vertex_array(Some(self.vao));
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
                gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
                // Mark actual fine coverage close to that depth. The 16 m tolerance
                // bridges the 8 m overview's displacement without exposing caves
                // behind opaque ground. Only clip-space depth is biased; XY is exact.
                gl.enable(glow::STENCIL_TEST);
                gl.stencil_func(glow::ALWAYS, 1, 0xff);
                gl.stencil_op(glow::KEEP, glow::KEEP, glow::REPLACE);
                gl.depth_mask(false);
                gl.depth_func(glow::LEQUAL);
                gl.uniform_1_f32(self.uniforms.coverage_bias.as_ref(), 16.);
                for tile in &visible_tiles {
                    gl.bind_vertex_array(Some(tile.vao));
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(tile.buffers[1]));
                    gl.draw_elements(glow::TRIANGLES, tile.count, glow::UNSIGNED_INT, 0);
                }
                gl.uniform_1_f32(self.uniforms.coverage_bias.as_ref(), 0.);
                gl.depth_mask(true);
                gl.depth_func(glow::LESS);
                gl.color_mask(true, true, true, true);
                gl.clear(glow::DEPTH_BUFFER_BIT);
                gl.stencil_mask(0);
                gl.stencil_func(glow::EQUAL, 0, 0xff);
                gl.stencil_op(glow::KEEP, glow::KEEP, glow::KEEP);
            }
            gl.bind_vertex_array(Some(self.vao));
            // Full-detail normally omits the overview, but with no drawable
            // detail tile (none loaded yet, or none textured while textures
            // are requested) the overview is better than a blank map.
            if options.terrain && (!self.full_detail || visible_tiles.is_empty()) {
                if self.surface.is_some() && options.mesh_depth.is_none() {
                    Self::draw_authored(
                        gl,
                        &self.authored_uniforms,
                        self,
                        options.eye,
                        false,
                        matrix,
                    );
                    Self::draw_authored(
                        gl,
                        &self.authored_uniforms,
                        self,
                        options.eye,
                        true,
                        matrix,
                    );
                } else if let Some(colours) = self
                    .terrain_colours
                    .as_ref()
                    .filter(|_| options.terrain_colours)
                {
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
                    colours.bind_fallback(gl, self.program);
                    gl.uniform_1_f32(self.uniforms.textured.as_ref(), 3.0);
                    gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
                    gl.depth_mask(false);
                    gl.depth_func(glow::EQUAL);
                    gl.enable(glow::BLEND);
                    gl.blend_func(glow::ONE, glow::ONE);
                    colours.draw(gl, self.program);
                    gl.disable(glow::BLEND);
                    gl.depth_mask(true);
                    gl.depth_func(glow::LESS);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
                } else {
                    gl.uniform_1_f32(self.uniforms.textured.as_ref(), 0.0);
                    gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
                }
            }
            gl.disable(glow::STENCIL_TEST);
            gl.stencil_mask(0xff);
            if options.terrain {
                gl.uniform_1_f32(self.uniforms.textured.as_ref(), 0.0);
                for tile in &visible_tiles {
                    gl.bind_vertex_array(Some(tile.vao));
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(tile.buffers[1]));
                    if let Some(c) = tile.colours.as_ref().filter(|_| options.terrain_colours) {
                        c.bind_fallback(gl, self.program);
                        gl.uniform_1_f32(self.uniforms.textured.as_ref(), 3.0);
                        gl.draw_elements(glow::TRIANGLES, tile.count, glow::UNSIGNED_INT, 0);
                        gl.depth_mask(false);
                        gl.depth_func(glow::EQUAL);
                        gl.enable(glow::BLEND);
                        gl.blend_func(glow::ONE, glow::ONE);
                        c.draw(gl, self.program);
                        gl.disable(glow::BLEND);
                        gl.depth_mask(true);
                        gl.depth_func(glow::LESS);
                    } else {
                        gl.uniform_1_f32(self.uniforms.textured.as_ref(), 0.0);
                        gl.draw_elements(glow::TRIANGLES, tile.count, glow::UNSIGNED_INT, 0);
                    }
                }
                gl.bind_vertex_array(Some(self.vao));
            }
            if !self.export_pass {
                if let Some(render) = options.mesh_depth {
                    // Smoothing plus depth shading replaces the
                    // resolve. Authored scene, markers and picking
                    // are skipped: the 2D caller draws its own
                    // markers over the shaded base.
                    let accum = self.color;
                    let resolved = self.resolved;
                    let size = self.size;
                    debug_assert!(!self.export_pass);
                    if let Some(mesh_depth) = &mut self.mesh_depth {
                        mesh_depth.shade(
                            gl,
                            accum,
                            resolved,
                            size,
                            &render,
                            options.depth_params,
                            info.pixels_per_point,
                        );
                    } else {
                        // Caller ensures resources before committing
                        // the callback; clear rather than presenting
                        // a stale resolved image if that ever breaks.
                        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolved));
                        gl.viewport(0, 0, size[0], size[1]);
                        gl.clear_color(6.0 / 255.0, 21.0 / 255.0, 33.0 / 255.0, 1.0);
                        gl.color_mask(true, true, true, true);
                        gl.clear(glow::COLOR_BUFFER_BIT);
                    }
                    self.hit = Hit {
                        clicked: options.clicked,
                        focus: options.focus,
                        ..Default::default()
                    };
                    self.present(gl, destination, &info, w, h);
                    return;
                }
                self.resolve_terrain(gl);
                gl.use_program(Some(self.program));
                gl.enable(glow::DEPTH_TEST);
                gl.depth_mask(true);
                gl.depth_func(glow::LESS);
            }
            let mut authored = Vec::new();
            if let Some(state) = options.scene.aurora
                && let Some(model) = &self.aurora[usize::from(state)]
            {
                authored.push(model.as_ref());
            }
            for id in &options.scene.structures {
                if let Some(model) = self
                    .structures
                    .get(id)
                    .filter(|m| visibility.visible(m.bounds))
                {
                    authored.push(model.as_ref());
                }
            }
            for model in &authored {
                Self::draw_authored(
                    gl,
                    &self.authored_uniforms,
                    model,
                    options.eye,
                    false,
                    matrix,
                );
            }
            let distance = |model: &Gpu| {
                let center = std::array::from_fn(|i| (model.bounds[i] + model.bounds[i + 3]) * 0.5);
                dot(sub(center, options.eye), sub(center, options.eye))
            };
            authored.sort_by(|a, b| distance(b).total_cmp(&distance(a)));
            for model in &authored {
                Self::draw_authored(
                    gl,
                    &self.authored_uniforms,
                    model,
                    options.eye,
                    true,
                    matrix,
                );
            }
            self.hit = Hit {
                clicked: options.clicked,
                focus: options.focus,
                ..Default::default()
            };
            if let Some(pixel) = options.cursor {
                let mut bytes = [0u8; 4];
                gl.read_pixels(
                    pixel[0].clamp(0, w - 1),
                    pixel[1].clamp(0, h - 1),
                    1,
                    1,
                    glow::DEPTH_COMPONENT,
                    glow::FLOAT,
                    glow::PixelPackData::Slice(Some(&mut bytes)),
                );
                let depth = f32::from_ne_bytes(bytes);
                self.hit.position = world_from_depth(
                    matrix,
                    [
                        (pixel[0] as f32 + 0.5) / w as f32 * 2.0 - 1.0,
                        (pixel[1] as f32 + 0.5) / h as f32 * 2.0 - 1.0,
                        depth * 2.0 - 1.0,
                    ],
                )
                .filter(|_| depth < 1.0);
            }
            if let Some((pick, pixel, depth)) = options.pick {
                let mut bytes = [0u8; 4];
                gl.read_pixels(
                    pixel[0].clamp(0, w - 1),
                    pixel[1].clamp(0, h - 1),
                    1,
                    1,
                    glow::DEPTH_COMPONENT,
                    glow::FLOAT,
                    glow::PixelPackData::Slice(Some(&mut bytes)),
                );
                if depth <= f32::from_ne_bytes(bytes) + 0.0001 {
                    self.hit.pick = Some(pick);
                }
            }
            gl.use_program(Some(self.marker_program));
            gl.uniform_matrix_4_f32_slice(self.marker_uniforms.matrix.as_ref(), false, &matrix);
            gl.uniform_1_f32(self.marker_uniforms.pixels.as_ref(), info.pixels_per_point);
            gl.bind_vertex_array(Some(self.marker_vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.marker_buffer));
            if !egui_glow::ShaderVersion::get(gl).is_embedded() {
                gl.enable(glow::PROGRAM_POINT_SIZE);
            }
            if !options.scene.fills.is_empty() {
                gl.uniform_1_f32(self.marker_uniforms.points.as_ref(), 0.);
                gl.uniform_1_f32(self.marker_uniforms.alpha.as_ref(), 0.30);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                gl.disable(glow::DEPTH_TEST);
                let bytes: Vec<u8> = options
                    .scene
                    .fills
                    .iter()
                    .flat_map(|v| v.to_ne_bytes())
                    .collect();
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
                gl.draw_arrays(glow::TRIANGLES, 0, (options.scene.fills.len() / 7) as i32);
                gl.disable(glow::BLEND);
                gl.enable(glow::DEPTH_TEST);
            }
            gl.uniform_1_f32(self.marker_uniforms.alpha.as_ref(), 1.);
            // Draw in the same depth buffer as terrain, so objects behind walls stay hidden.
            gl.depth_func(glow::LEQUAL);
            for (primitive, vertices) in [
                (glow::LINES, &options.scene.lines),
                (glow::POINTS, &options.scene.points),
            ] {
                let bytes: Vec<u8> = vertices.iter().flat_map(|v| v.to_ne_bytes()).collect();
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
                gl.uniform_1_f32(
                    self.marker_uniforms.points.as_ref(),
                    if primitive == glow::POINTS { 1.0 } else { 0.0 },
                );
                gl.draw_arrays(primitive, 0, (vertices.len() / 7) as i32);
            }
            // Screen-space quads keep biome borders visibly wider on drivers that
            // restrict native line widths to one pixel (including macOS).
            let mut border_vertices = Vec::new();
            for edge in options.scene.borders.as_chunks::<6>().0 {
                let mut ends = [[0.; 3]; 2];
                let mut valid = true;
                for j in 0..2 {
                    let v = [edge[j * 3], edge[j * 3 + 1], edge[j * 3 + 2], 1.];
                    let clip: [f32; 4] =
                        std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * v[c]).sum());
                    if clip[3] <= 0. {
                        valid = false;
                        break;
                    }
                    ends[j] = [
                        clip[0] / clip[3],
                        clip[1] / clip[3],
                        clip[2] / clip[3] - 0.00001,
                    ];
                }
                if !valid {
                    continue;
                }
                let dx = (ends[1][0] - ends[0][0]) * w as f32;
                let dy = (ends[1][1] - ends[0][1]) * h as f32;
                let length = (dx * dx + dy * dy).sqrt().max(0.001);
                let offset = [
                    -dy / length * crate::maps::BIOME_BORDER_WIDTH_3D * info.pixels_per_point
                        / w as f32,
                    dx / length * crate::maps::BIOME_BORDER_WIDTH_3D * info.pixels_per_point
                        / h as f32,
                ];
                let corners = [
                    [ends[0][0] + offset[0], ends[0][1] + offset[1], ends[0][2]],
                    [ends[0][0] - offset[0], ends[0][1] - offset[1], ends[0][2]],
                    [ends[1][0] + offset[0], ends[1][1] + offset[1], ends[1][2]],
                    [ends[1][0] - offset[0], ends[1][1] - offset[1], ends[1][2]],
                ];
                for i in [0, 1, 2, 2, 1, 3] {
                    border_vertices.extend(corners[i]);
                    border_vertices.extend([
                        248. / 255.,
                        197. / 255.,
                        95. / 255.,
                        crate::maps::BIOME_BORDER_ALPHA as f32 / 255.,
                    ]);
                }
            }
            if !border_vertices.is_empty() {
                gl.uniform_matrix_4_f32_slice(
                    self.marker_uniforms.matrix.as_ref(),
                    false,
                    &[
                        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
                    ],
                );
                gl.uniform_1_f32(self.marker_uniforms.points.as_ref(), 0.);
                let bytes: Vec<u8> = border_vertices
                    .iter()
                    .flat_map(|v| v.to_ne_bytes())
                    .collect();
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &bytes, glow::STREAM_DRAW);
                gl.draw_arrays(glow::TRIANGLES, 0, (border_vertices.len() / 7) as i32);
            }
            if !egui_glow::ShaderVersion::get(gl).is_embedded() {
                gl.disable(glow::PROGRAM_POINT_SIZE);
            }
            if self.export_pass {
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
                gl.use_program(None);
                gl.disable(glow::DEPTH_TEST);
                gl.depth_mask(false);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                gl.front_face(glow::CCW);
                gl.enable(glow::SCISSOR_TEST);
                return;
            }
            self.present(gl, destination, &info, w, h);
        }
    }
    /// Blit the resolved target into the egui destination and
    /// restore the state egui expects. Shared by the ordinary
    /// resolve path and Mesh Depth shading.
    fn present(
        &self,
        gl: &glow::Context,
        destination: Option<glow::Framebuffer>,
        info: &egui::PaintCallbackInfo,
        w: i32,
        h: i32,
    ) {
        let viewport = info.viewport_in_pixels();
        // SAFETY: called with a current GL context from paint;
        // resolved holds the finished image at w x h.
        unsafe {
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.resolved));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, destination);
            presentation_scissor(gl, info);
            gl.blit_framebuffer(
                0,
                0,
                w,
                h,
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.left_px + w,
                viewport.from_bottom_px + h,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, destination);
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.front_face(glow::CCW);
        }
    }
    pub(crate) fn destroy(&mut self, gl: &glow::Context) {
        if self.alive {
            for (_, mut model) in self.structures.drain() {
                model.destroy(gl);
            }
            for model in &mut self.aurora {
                if let Some(mut model) = model.take() {
                    model.destroy(gl);
                }
            }
            // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
            unsafe {
                gl.delete_program(self.program);
                gl.delete_vertex_array(self.vao);
                gl.delete_buffer(self.vertices);
                gl.delete_buffer(self.indices);
                gl.delete_buffer(self.colors);
                gl.delete_program(self.marker_program);
                gl.delete_vertex_array(self.marker_vao);
                gl.delete_buffer(self.marker_buffer);
                gl.delete_framebuffer(self.framebuffer);
                gl.delete_texture(self.color);
                gl.delete_framebuffer(self.resolved);
                gl.delete_texture(self.resolved_color);
                gl.delete_program(self.resolve_program);
                gl.delete_vertex_array(self.resolve_vao);
                gl.delete_texture(self.floor_clip);
                gl.delete_texture(self.trim_mask);
                gl.delete_texture(self.white_texture);
                gl.delete_renderbuffer(self.depth);
            }
            for tile in self.export_tiles.drain(..) {
                tile.destroy(gl);
            }
            for tile in self.export_retired.drain(..) {
                tile.destroy(gl);
            }
            for tile in self.tiles.drain(..) {
                tile.destroy(gl);
            }
            if let Some(surface) = self.surface.take() {
                // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
                unsafe {
                    gl.delete_buffer(surface.buffer);
                    let mut deleted = std::collections::HashSet::new();
                    for (texture, _, _) in surface.materials {
                        if let Some(texture) = texture
                            .filter(|texture| !surface.shared_textures && deleted.insert(*texture))
                        {
                            gl.delete_texture(texture);
                        }
                    }
                }
            }
            if let Some(colours) = self.terrain_colours.take() {
                colours.destroy(gl);
            }
            if let Some(mut mesh_depth) = self.mesh_depth.take() {
                mesh_depth.destroy(gl);
            }
            for (_, texture) in self.model_textures.drain() {
                // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
                unsafe {
                    gl.delete_texture(texture);
                }
            }
            self.alive = false;
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn triplanar_weights_normalise_before_sharpness_power() {
        // Regression: pow(abs(n), 2*sharpness) normalised against a
        // 1e-4 floor scaled diagonal-slope side textures toward black
        // for authored sharpness above ~8 (most Below Zero materials).
        let source = include_str!("gpu.rs");
        assert!(source.contains("pow(an/am,vec3(2.0*u_cap_params.z))"));
        assert!(!source.contains(concat!("pow(abs(n),", "vec3(2.0*u_cap_params.z))")));
    }
}
