//! GPU viewport Mesh Depth prototype: desktop 2D Surface only.
//!
//! Pass 1 renders the terrain mesh top-down into the existing
//! RGBA32F accumulation target with `u_mesh_depth` set, so the
//! terrain fragment shader writes the topmost in-band mesh height
//! (or the -10000 sentinel) instead of colour. This module then
//! replaces the terrain resolve with two fullscreen passes:
//! selected-height smoothing (mesh height, else surface-grid
//! height, edge-aware smoothed like the sidecar) into an
//! intermediate float target, then depth shading into the same
//! resolved target the resolve pass uses, so the existing blit
//! presents it. The sidecar remains the fallback and the
//! export/web height source; nothing here runs for 3D, cave
//! layers, export or the web map.
use super::*;
use glow::HasContext;

/// Per-frame Mesh Depth render request carried in `RenderOptions`.
/// Depth parameters travel in the existing `depth_params` field.
#[derive(Clone, Copy)]
pub(crate) struct MeshDepthRender {
    /// Viewport centre in world x/z metres.
    pub(crate) centre: [f32; 2],
    /// Map scale in egui points per metre; metres per framebuffer
    /// pixel is derived with the callback's pixels-per-point.
    pub(crate) scale: f32,
    /// Neutral rendering, matching the sidecar decision: Biome Map
    /// off, or a neutral preset outside Depth Colouring.
    pub(crate) neutral: bool,
    pub(crate) biome_shading: f32,
    /// Relief range from `maps::terrain_range_with`, cached by the
    /// viewer so tones match the sidecar and grid.
    pub(crate) range: [f32; 2],
    pub(crate) grid_origin: [f32; 2],
    pub(crate) grid_span: f32,
    /// Fill outside the world square, matching the panel behind
    /// the sidecar image.
    pub(crate) outside_background: [f32; 3],
}

/// Identity of the uploaded surface-grid and pigment textures.
/// Keyed on the map data root, grid dimensions and floating-island
/// state, deliberately not on `ViewKey`: layer/cave view changes
/// must not re-upload the surface rasters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MeshDepthUploadKey {
    pub(crate) root: PathBuf,
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) floating_island: bool,
}

/// Every `DepthParams` field packed for the shade shader, plus the
/// constants `ReliefShader::new_with_pixel` prepares on the CPU.
/// Percentiles and void exclusion are consumed by the CPU relief
/// range, and the legend flag by the UI, so they have no slot;
/// every other field does, and the packing test pins each one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShadeUniforms {
    pub(crate) p: [[f32; 4]; 9],
    pub(crate) occlusion_distances: [[f32; 4]; 2],
    pub(crate) flags: [f32; 4],
    pub(crate) flags2: [f32; 4],
    pub(crate) depth_colour: [f32; 4],
    pub(crate) background: [f32; 3],
    pub(crate) smooth_radius_px: f32,
}

pub(crate) fn pack_shade_uniforms(
    params: crate::maps::DepthParams,
    range: [f32; 2],
    metres_per_pixel: f32,
    neutral: bool,
    biome_shading: f32,
) -> ShadeUniforms {
    let params = params.sanitized();
    let pixel = if metres_per_pixel.is_finite() && metres_per_pixel > 0.0 {
        metres_per_pixel
    } else {
        1.0
    };
    // Prepared constants, mirroring ReliefShader::new_with_pixel
    // at the viewport pixel size so preset radii keep their metre
    // meaning at any zoom.
    let azimuth = params.light_azimuth.to_radians();
    let horizontal = (1.0 - params.light_height * params.light_height)
        .max(0.0)
        .sqrt();
    let light_x = horizontal * azimuth.cos();
    let light_z = -horizontal * azimuth.sin();
    let step = |metres: f32| (metres / pixel).round().max(1.0);
    let span = (range[1] - range[0]).max(1.0);
    let depth_denominator = (span / params.depth_curve).ln_1p();
    let brightness_span = (params.max_brightness - params.min_brightness).max(f32::EPSILON);
    let distances = [1.0 / 16.0, 1.0 / 8.0, 1.0 / 4.0, 1.0 / 2.0, 1.0]
        .map(|fraction| (params.occlusion_radius * fraction).max(pixel));
    // Pigment strength exactly as the sidecar applies it:
    // depth_colour floors it only on the Depth Colouring tint
    // path; the plain pigment path uses the saved value.
    let pigment_strength = if params.depth_colouring && !neutral {
        params.pigment_strength.max(1.0)
    } else {
        params.pigment_strength
    };
    let background = if params.depth_colouring {
        crate::maps::DEPTH_COLOUR_VOID.map(|v| v as f32 / 255.0)
    } else {
        [6.0 / 255.0, 21.0 / 255.0, 33.0 / 255.0]
    };
    ShadeUniforms {
        p: [
            [
                params.relief_strength,
                params.ambient_fill,
                params.light_height,
                light_x,
            ],
            [
                light_z,
                step(params.fine_radius),
                step(params.broad_radius),
                params.fine_weight,
            ],
            [
                params.broad_weight,
                params.local_radius / pixel,
                params.local_radius,
                params.local_strength,
            ],
            [
                params.local_min,
                params.local_max,
                (params.local_radius * 4.0).max(24.0),
                params.occlusion_strength,
            ],
            [
                params.occlusion_power,
                params.depth_strength,
                params.depth_curve,
                depth_denominator,
            ],
            [
                params.min_brightness,
                params.max_brightness,
                params.contrast,
                params.gamma,
            ],
            [
                params.highlight_rolloff,
                pigment_strength,
                params.contour_strength,
                params.contour_interval,
            ],
            [
                params.edge_strength,
                params.black_point,
                params.white_point,
                params.depth_exponent,
            ],
            [brightness_span, pixel, range[0], range[1]],
        ],
        occlusion_distances: [
            [distances[0], distances[1], distances[2], distances[3]],
            [distances[4], 0.0, 0.0, 0.0],
        ],
        flags: [
            params.hillshade as u8 as f32,
            params.local_relief as u8 as f32,
            params.depth_tone as u8 as f32,
            params.invert_depth as u8 as f32,
        ],
        flags2: [
            neutral as u8 as f32,
            params.depth_colouring as u8 as f32,
            crate::maps::sanitize_biome_shading(biome_shading),
            0.0,
        ],
        depth_colour: [
            params.depth_colouring as u8 as f32,
            params.depth_colour_min_y,
            params.depth_colour_max_y,
            params.contour_interval,
        ],
        background,
        // Sidecar smoothing radius: about a metre, clamped to
        // 1..=4 raster pixels. At viewport resolution the clamp
        // makes the metre radius zoom-dependent; see
        // docs/MESH_DEPTH.md.
        smooth_radius_px: (1.0 / pixel).round().clamp(1.0, 4.0),
    }
}

fn compile_program(
    gl: &glow::Context,
    header: &str,
    fragment: &str,
) -> Result<glow::Program, String> {
    // SAFETY: called with a current GL context; handles are owned
    // by MeshDepthGpu and deleted in destroy or on error here.
    unsafe {
        let program = gl.create_program()?;
        let mut shaders = Vec::new();
        for (kind, body) in [
            (
                glow::VERTEX_SHADER,
                "void main(){vec2 p=vec2(float((gl_VertexID<<1)&2),float(gl_VertexID&2));gl_Position=vec4(p*2.0-1.0,0.0,1.0);}",
            ),
            (glow::FRAGMENT_SHADER, fragment),
        ] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{header}{body}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let error = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                for shader in shaders {
                    gl.delete_shader(shader);
                }
                gl.delete_program(program);
                return Err(error);
            }
            gl.attach_shader(program, shader);
            shaders.push(shader);
        }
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
        Ok(program)
    }
}

/// Selected-height smoothing. Selected means the pass-1 mesh
/// height where one survived the surface band, else the surface
/// grid height, else the sentinel; smoothing then matches the
/// sidecar kernel (spatial falloff over the radius, height
/// falloff over 4 m, no-hit neighbours ignored, no-hit centres
/// stay no-hit). Viewport-edge neighbours clamp to the edge
/// pixel where the sidecar reads its relief halo.
const SMOOTH_FRAGMENT: &str = "\
uniform sampler2D u_mesh_heights; uniform sampler2D u_surface_grid; \
uniform vec2 u_centre; uniform float u_mpp; uniform vec2 u_grid_origin; \
uniform float u_grid_span; uniform float u_smooth_radius; out vec4 out_color; \
vec2 world_at(ivec2 p){vec2 size=vec2(textureSize(u_mesh_heights,0));return u_centre+(vec2(p)+0.5-size*0.5)*u_mpp;} \
float grid_height(vec2 world){vec2 uv=(world-u_grid_origin)/u_grid_span;if(any(lessThan(uv,vec2(0.0)))||any(greaterThan(uv,vec2(1.0))))return -10000.0;ivec2 dims=textureSize(u_surface_grid,0);ivec2 cell=clamp(ivec2(floor(uv*vec2(dims))),ivec2(0),dims-ivec2(1));return texelFetch(u_surface_grid,cell,0).r;} \
float selected_at(ivec2 p){ivec2 size=textureSize(u_mesh_heights,0);ivec2 c=clamp(p,ivec2(0),size-ivec2(1));float mesh=texelFetch(u_mesh_heights,c,0).r;if(mesh>-9999.0)return mesh;return grid_height(world_at(c));} \
void main(){ivec2 p=ivec2(gl_FragCoord.xy);float centre=selected_at(p);if(centre<=-9999.0){out_color=vec4(-10000.0,0.0,0.0,1.0);return;}int radius=int(u_smooth_radius+0.5);float sum=0.0;float weight_sum=0.0;for(int dy=-4;dy<=4;dy++){for(int dx=-4;dx<=4;dx++){if(abs(dx)>radius||abs(dy)>radius)continue;float h=selected_at(p+ivec2(dx,dy));if(h<=-9999.0)continue;float spatial=1.0/(1.0+float(dx*dx+dy*dy)/float(radius*radius));float dh=(h-centre)/4.0;float weight=spatial/(1.0+dh*dh);sum+=h*weight;weight_sum+=weight;}}out_color=vec4(weight_sum>0.0?sum/weight_sum:centre,0.0,0.0,1.0);}";

/// Depth shading: a GLSL port of ReliefShader::value_with_sampler
/// plus maps::depth_colour, sampling the smoothed heights
/// bilinearly at pixel centres. Uniform slots are documented on
/// pack_shade_uniforms. The sampler returns the centre height for
/// no-hit neighbours, as the CPU sampler contract requires.
fn shade_fragment() -> String {
    format!(
        "\
uniform sampler2D u_smoothed; uniform sampler2D u_pigment; \
uniform vec4 u_p0; uniform vec4 u_p1; uniform vec4 u_p2; uniform vec4 u_p3; \
uniform vec4 u_p4; uniform vec4 u_p5; uniform vec4 u_p6; uniform vec4 u_p7; \
uniform vec4 u_p8; uniform vec4 u_occ0; uniform vec4 u_occ1; \
uniform vec4 u_flags; uniform vec4 u_flags2; uniform vec4 u_depth_colour; \
uniform vec2 u_centre; uniform float u_mpp; uniform vec2 u_grid_origin; \
uniform float u_grid_span; uniform vec3 u_background; uniform vec3 u_outside; \
out vec4 out_color; {} \
float g_h=0.0; vec2 g_centre=vec2(0.0); \
float corner_height(ivec2 p){{ivec2 size=textureSize(u_smoothed,0);ivec2 c=clamp(p,ivec2(0),size-ivec2(1));float v=texelFetch(u_smoothed,c,0).r;return v<=-9999.0?g_h:v;}} \
float sample_height(vec2 offset){{vec2 q=g_centre+offset;vec2 base=floor(q);vec2 t=q-base;ivec2 p=ivec2(base);float south=mix(corner_height(p),corner_height(p+ivec2(1,0)),t.x);float north=mix(corner_height(p+ivec2(0,1)),corner_height(p+ivec2(1,1)),t.x);return mix(south,north,t.y);}} \
float axis_slope(float forward_height,float backward_height,float step_px){{float denom=step_px*u_p8.y;float forward=(forward_height-g_h)/denom;float backward=(g_h-backward_height)/denom;float gentle=min(abs(forward),abs(backward));float steep=max(abs(forward),abs(backward));bool sharp=steep>0.5&&forward*backward>=0.0&&steep>4.0*max(gentle,0.05);if(sharp)return abs(forward)<=abs(backward)?forward:backward;return (forward+backward)*0.5;}} \
vec2 gradient_at(float step_px){{vec2 gradient=vec2(axis_slope(sample_height(vec2(step_px,0.0)),sample_height(vec2(-step_px,0.0)),step_px),axis_slope(sample_height(vec2(0.0,step_px)),sample_height(vec2(0.0,-step_px)),step_px));float magnitude=length(gradient);if(magnitude>2.5)gradient*=2.5/magnitude;return gradient;}} \
float light_at(vec2 gradient){{float exaggeration=u_p0.x;return (gradient.x*exaggeration*u_p0.w+u_p0.z+gradient.y*exaggeration*u_p1.x)/sqrt(1.0+exaggeration*exaggeration*dot(gradient,gradient));}} \
float local_relief_value(){{const float d=0.70710678;vec2 dirs[8]=vec2[8](vec2(1.0,0.0),vec2(d,d),vec2(0.0,1.0),vec2(-d,d),vec2(-1.0,0.0),vec2(-d,-d),vec2(0.0,-1.0),vec2(d,-d));float samples[8];int included=0;for(int i=0;i<8;i++){{float s=sample_height(dirs[i]*u_p2.y);if(abs(s-g_h)<=u_p3.z)samples[included++]=s;}}if(included==0)return 0.0;float mean=0.0;for(int i=0;i<included;i++)mean+=samples[i];mean/=float(included);for(int i=0;i<8;i++){{for(int j=0;j<7-i;j++){{if(j+1<included&&samples[j]>samples[j+1]){{float tmp=samples[j];samples[j]=samples[j+1];samples[j+1]=tmp;}}}}}}float median=included%2==1?samples[included/2]:(samples[included/2-1]+samples[included/2])*0.5;float surroundings=min(mean,median+u_p2.z*0.08);return clamp((g_h-surroundings)/240.0*u_p2.w,u_p3.x,u_p3.y);}} \
float horizon_occlusion(){{const float d=0.70710678;vec2 dirs[8]=vec2[8](vec2(1.0,0.0),vec2(d,d),vec2(0.0,1.0),vec2(-d,d),vec2(-1.0,0.0),vec2(-d,-d),vec2(0.0,-1.0),vec2(d,-d));float distances[5]=float[5](u_occ0.x,u_occ0.y,u_occ0.z,u_occ0.w,u_occ1.x);float total=0.0;for(int i=0;i<8;i++){{float tangent=0.0;for(int j=0;j<5;j++){{float sampled=sample_height(dirs[i]*(distances[j]/u_p8.y));tangent=max(tangent,(sampled-g_h)/distances[j]);}}total+=tangent*tangent/(1.0+tangent*tangent);}}return total/8.0;}} \
float relief_value(){{vec2 fine_gradient=vec2(0.0);vec2 broad_gradient=vec2(0.0);if(u_flags.x>0.5||u_p7.x>0.0)fine_gradient=gradient_at(u_p1.y);if(u_flags.x>0.5)broad_gradient=gradient_at(u_p1.z);float hillshade=u_p0.z;if(u_flags.x>0.5){{float total=u_p1.w+u_p2.x;if(total>0.0)hillshade=clamp((u_p1.w*light_at(fine_gradient)+u_p2.x*light_at(broad_gradient))/total,-0.5,1.0);}}float local=u_flags.y>0.5?local_relief_value():0.0;float depth=max(u_p8.w-g_h,0.0);float fraction=clamp(log(1.0+depth/u_p4.z)/u_p4.w,0.0,1.0);if(u_p7.w!=1.0)fraction=pow(fraction,u_p7.w);if(u_flags.w>0.5)fraction=1.0-fraction;float tone=u_flags.z>0.5?0.98-u_p4.y*fraction:0.98;float base=(u_p0.y+(1.0-u_p0.y)*hillshade)*tone;float span=u_p8.x;if(u_p6.x>0.0){{float knee=u_p5.x+span*0.68;if(base>knee){{float above=(base-knee)/(span*0.32);base=knee+span*0.32*above/(1.0+u_p6.x*above);}}}}float occlusion=u_p3.w>0.0?horizon_occlusion():0.0;if(u_p4.x!=1.0)occlusion=pow(occlusion,u_p4.x);float value=clamp(base+local-u_p3.w*occlusion,u_p5.x,u_p5.y);if(u_p7.x>0.0){{float slope=length(fine_gradient);value-=u_p7.x*(slope/(1.0+slope));}}if(u_p6.z>0.0){{float phase=fract(g_h/u_p6.w);float distance=min(phase,1.0-phase)*u_p6.w;float width=max(u_p6.w*0.08,0.25);float ratio=distance/width;value*=1.0-u_p6.z*exp(-ratio*ratio);}}value=clamp(value,u_p5.x,u_p5.y);if(u_p7.y>0.0||u_p7.z<1.0){{float normalized=clamp((value-u_p5.x)/span,0.0,1.0);float remapped=clamp((normalized-u_p7.y)/max(u_p7.z-u_p7.y,0.0000001),0.0,1.0);value=u_p5.x+span*remapped;}}if(u_p5.z!=1.0||u_p5.w!=1.0){{float midpoint=(u_p5.x+u_p5.y)*0.5;value=midpoint+(value-midpoint)*u_p5.z;float normalized=clamp((value-u_p5.x)/span,0.0,1.0);value=u_p5.x+span*pow(normalized,u_p5.w);}}return clamp(value,u_p5.x,u_p5.y);}} \
vec3 pigment_channel(vec3 pigment,float light){{vec3 original=95.0+160.0*pigment/255.0;return (175.0+u_p6.y*(original-175.0))*light;}} \
vec3 depth_colour_value(float light,vec3 pigment){{if(u_flags2.y>0.5){{vec3 ramp=depth_ramp(g_h)*255.0;float blend=u_flags2.x>0.5?0.0:u_flags2.z;vec3 subject=ramp*light;vec3 tint=pigment_channel(pigment,light);return clamp(subject+blend*(tint-subject),0.0,255.0)/255.0;}}if(u_flags2.x>0.5)return vec3(clamp(255.0*light,0.0,255.0)/255.0);vec3 tinted=pigment_channel(pigment,light);vec3 grey=vec3(255.0*light);return clamp(grey+u_flags2.z*(tinted-grey),0.0,255.0)/255.0;}} \
vec2 world_at(ivec2 p){{vec2 size=vec2(textureSize(u_smoothed,0));return u_centre+(vec2(p)+0.5-size*0.5)*u_mpp;}} \
void main(){{ivec2 p=ivec2(gl_FragCoord.xy);vec2 world=world_at(p);vec2 uv=(world-u_grid_origin)/u_grid_span;if(any(lessThan(uv,vec2(0.0)))||any(greaterThanEqual(uv,vec2(1.0)))){{out_color=vec4(u_outside,1.0);return;}}float h=texelFetch(u_smoothed,p,0).r;if(h<=-9999.0){{out_color=vec4(u_background,1.0);return;}}g_h=h;g_centre=vec2(p);float light=relief_value();vec3 pigment=vec3(128.0);if(u_flags2.x<=0.5){{ivec2 dims=textureSize(u_pigment,0);ivec2 cell=clamp(ivec2(floor(uv*vec2(dims))),ivec2(0),dims-ivec2(1));pigment=texelFetch(u_pigment,cell,0).rgb*255.0;}}out_color=vec4(depth_colour_value(light,pigment),1.0);}}",
        depth_ramp_glsl()
    )
}

pub(crate) struct SmoothUniforms {
    mesh_heights: Option<glow::UniformLocation>,
    surface_grid: Option<glow::UniformLocation>,
    centre: Option<glow::UniformLocation>,
    mpp: Option<glow::UniformLocation>,
    grid_origin: Option<glow::UniformLocation>,
    grid_span: Option<glow::UniformLocation>,
    smooth_radius: Option<glow::UniformLocation>,
}

pub(crate) struct ShadeUniformLocations {
    smoothed: Option<glow::UniformLocation>,
    pigment: Option<glow::UniformLocation>,
    p: [Option<glow::UniformLocation>; 9],
    occ0: Option<glow::UniformLocation>,
    occ1: Option<glow::UniformLocation>,
    flags: Option<glow::UniformLocation>,
    flags2: Option<glow::UniformLocation>,
    depth_colour: Option<glow::UniformLocation>,
    centre: Option<glow::UniformLocation>,
    mpp: Option<glow::UniformLocation>,
    grid_origin: Option<glow::UniformLocation>,
    grid_span: Option<glow::UniformLocation>,
    background: Option<glow::UniformLocation>,
    outside: Option<glow::UniformLocation>,
}

/// Lazily created GPU resources for the prototype. Owned by `Gpu`
/// and destroyed with it; created on first use so 3D, export and
/// authored models never compile these programs.
pub(crate) struct MeshDepthGpu {
    smooth_program: glow::Program,
    smooth_uniforms: SmoothUniforms,
    shade_program: glow::Program,
    shade_uniforms: ShadeUniformLocations,
    vao: glow::VertexArray,
    /// Surface heights, R32F NEAREST, NaN stored as -10000.
    pub(crate) surface_grid: glow::Texture,
    /// Averaged biome pigment, RGBA8 at grid resolution.
    pub(crate) pigment: glow::Texture,
    smoothed_framebuffer: glow::Framebuffer,
    smoothed: glow::Texture,
    smoothed_size: [i32; 2],
    upload_key: Option<MeshDepthUploadKey>,
}

impl MeshDepthGpu {
    pub(crate) fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = egui_glow::ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return Err("Mesh Depth GPU requires OpenGL 3 or newer.".into());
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
        let smooth_program = compile_program(gl, &header, SMOOTH_FRAGMENT)?;
        let shade_program = match compile_program(gl, &header, &shade_fragment()) {
            Ok(program) => program,
            Err(error) => {
                // SAFETY: current GL context; program owned here.
                unsafe { gl.delete_program(smooth_program) };
                return Err(error);
            }
        };
        // SAFETY: called with a current GL context; every handle
        // created here is owned by the returned struct and deleted
        // in destroy. The caller falls back to the sidecar on
        // error and does not retry for the same upload key.
        let created = unsafe {
            let smooth_uniforms = SmoothUniforms {
                mesh_heights: gl.get_uniform_location(smooth_program, "u_mesh_heights"),
                surface_grid: gl.get_uniform_location(smooth_program, "u_surface_grid"),
                centre: gl.get_uniform_location(smooth_program, "u_centre"),
                mpp: gl.get_uniform_location(smooth_program, "u_mpp"),
                grid_origin: gl.get_uniform_location(smooth_program, "u_grid_origin"),
                grid_span: gl.get_uniform_location(smooth_program, "u_grid_span"),
                smooth_radius: gl.get_uniform_location(smooth_program, "u_smooth_radius"),
            };
            let shade_uniforms = ShadeUniformLocations {
                smoothed: gl.get_uniform_location(shade_program, "u_smoothed"),
                pigment: gl.get_uniform_location(shade_program, "u_pigment"),
                p: std::array::from_fn(|i| {
                    gl.get_uniform_location(shade_program, &format!("u_p{i}"))
                }),
                occ0: gl.get_uniform_location(shade_program, "u_occ0"),
                occ1: gl.get_uniform_location(shade_program, "u_occ1"),
                flags: gl.get_uniform_location(shade_program, "u_flags"),
                flags2: gl.get_uniform_location(shade_program, "u_flags2"),
                depth_colour: gl.get_uniform_location(shade_program, "u_depth_colour"),
                centre: gl.get_uniform_location(shade_program, "u_centre"),
                mpp: gl.get_uniform_location(shade_program, "u_mpp"),
                grid_origin: gl.get_uniform_location(shade_program, "u_grid_origin"),
                grid_span: gl.get_uniform_location(shade_program, "u_grid_span"),
                background: gl.get_uniform_location(shade_program, "u_background"),
                outside: gl.get_uniform_location(shade_program, "u_outside"),
            };
            // Complete 1x1 fallbacks from the start, so units 4
            // and 5 are sampler-complete on macOS before the first
            // real upload and whenever a branch does not sample
            // them. The surface fallback is the no-height
            // sentinel, which keeps every mesh fragment in band.
            let surface_grid = complete_texture(
                gl,
                glow::R32F,
                glow::RED,
                glow::FLOAT,
                &(-10000.0f32).to_ne_bytes(),
            )?;
            let pigment = complete_texture(
                gl,
                glow::RGBA8,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                &[128, 128, 128, 255],
            )?;
            let smoothed = gl.create_texture()?;
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(smoothed));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA32F as i32,
                1,
                1,
                0,
                glow::RGBA,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(None),
            );
            complete_sampler_parameters(gl);
            let smoothed_framebuffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(smoothed_framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(smoothed),
                0,
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            Ok(Self {
                smooth_program,
                smooth_uniforms,
                shade_program,
                shade_uniforms,
                vao: gl.create_vertex_array()?,
                surface_grid,
                pigment,
                smoothed_framebuffer,
                smoothed,
                smoothed_size: [1, 1],
                upload_key: None,
            })
        };
        if created.is_err() {
            // SAFETY: current GL context; programs owned here and
            // not yet handed to the struct.
            unsafe {
                gl.delete_program(smooth_program);
                gl.delete_program(shade_program);
            }
        }
        created
    }

    /// Upload surface heights and pigment when the key changes.
    /// Pigment averaging runs on the UI thread once per key; the
    /// sidecar recomputes it in the background per shade instead.
    pub(crate) fn ensure_upload(
        &mut self,
        gl: &glow::Context,
        key: &MeshDepthUploadKey,
        meta: &Metadata,
        heights: &[f32],
        regions: &[u16],
    ) -> Result<(), String> {
        if self.upload_key.as_ref() == Some(key) {
            return Ok(());
        }
        let pixels = meta
            .width
            .checked_mul(meta.height)
            .filter(|pixels| *pixels > 0)
            .ok_or("Mesh Depth GPU grid dimensions are invalid")?;
        if heights.len() != pixels || regions.len() != pixels {
            return Err("Mesh Depth GPU surface grid does not match map metadata".into());
        }
        let height_bytes: Vec<u8> = heights
            .iter()
            .flat_map(|h| (if h.is_finite() { *h } else { -10000.0 }).to_ne_bytes())
            .collect();
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 8);
        let pigment_bytes: Vec<u8> = crate::mesh_depth::pigment_channels(meta, regions, workers)
            .into_iter()
            .flat_map(|[r, g, b]| [r, g, b, 255])
            .collect();
        // SAFETY: called with a current GL context; byte slices
        // hold exactly width*height texels for each upload.
        unsafe {
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.surface_grid));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::R32F as i32,
                meta.width as i32,
                meta.height as i32,
                0,
                glow::RED,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(Some(&height_bytes)),
            );
            complete_sampler_parameters(gl);
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.pigment));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                meta.width as i32,
                meta.height as i32,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&pigment_bytes)),
            );
            complete_sampler_parameters(gl);
            gl.active_texture(glow::TEXTURE0);
        }
        self.upload_key = Some(key.clone());
        Ok(())
    }

    /// Size the smoothed-height target to the viewport and verify
    /// it is renderable before the caller commits to GPU shading.
    pub(crate) fn ensure_size(&mut self, gl: &glow::Context, size: [i32; 2]) -> Result<(), String> {
        if size[0] <= 0 || size[1] <= 0 {
            return Err("Mesh Depth GPU viewport is empty".into());
        }
        if self.smoothed_size == size {
            return Ok(());
        }
        // SAFETY: called with a current GL context; the texture
        // and framebuffer are owned by this struct.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.smoothed));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA32F as i32,
                size[0],
                size[1],
                0,
                glow::RGBA,
                glow::FLOAT,
                glow::PixelUnpackData::Slice(None),
            );
            complete_sampler_parameters(gl);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.smoothed_framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(self.smoothed),
                0,
            );
            let complete =
                gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            if !complete {
                return Err("Mesh Depth GPU smoothed-height target is not renderable".into());
            }
        }
        self.smoothed_size = size;
        Ok(())
    }

    /// Smoothing then shading, replacing the terrain resolve for
    /// this mode. `accum` holds pass-1 mesh heights, `resolved`
    /// receives the shaded image for the existing blit.
    // GL targets, render request and parameters are all explicit.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shade(
        &mut self,
        gl: &glow::Context,
        accum: glow::Texture,
        resolved: glow::Framebuffer,
        size: [i32; 2],
        render: &MeshDepthRender,
        params: crate::maps::DepthParams,
        pixels_per_point: f32,
    ) {
        let metres_per_pixel = if render.scale > 0.0 && pixels_per_point > 0.0 {
            1.0 / (render.scale * pixels_per_point)
        } else {
            1.0
        };
        let uniforms = pack_shade_uniforms(
            params,
            render.range,
            metres_per_pixel,
            render.neutral,
            render.biome_shading,
        );
        if self.ensure_size(gl, size).is_err() {
            // The caller pre-sized and verified the target; a
            // mismatch here means the callback viewport rounded
            // differently. Clear to background rather than leaving
            // a stale frame.
            // SAFETY: current GL context; resolved is the caller's
            // framebuffer at the callback size.
            unsafe {
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolved));
                gl.viewport(0, 0, size[0], size[1]);
                gl.clear_color(
                    uniforms.background[0],
                    uniforms.background[1],
                    uniforms.background[2],
                    1.0,
                );
                gl.color_mask(true, true, true, true);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            return;
        }
        // SAFETY: called with a current GL context from the paint
        // callback; all textures bound here are complete (real
        // uploads or the 1x1 fallbacks) on units 0, 4 and 5 for
        // both passes, including branches that do not sample them.
        unsafe {
            gl.disable(glow::DEPTH_TEST);
            gl.depth_mask(false);
            gl.disable(glow::BLEND);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::SCISSOR_TEST);
            gl.color_mask(true, true, true, true);
            gl.bind_vertex_array(Some(self.vao));
            // Smoothing pass: accum mesh heights plus surface
            // grid into the smoothed target.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.smoothed_framebuffer));
            gl.viewport(0, 0, size[0], size[1]);
            gl.use_program(Some(self.smooth_program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(accum));
            gl.uniform_1_i32(self.smooth_uniforms.mesh_heights.as_ref(), 0);
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.surface_grid));
            gl.uniform_1_i32(self.smooth_uniforms.surface_grid.as_ref(), 4);
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.pigment));
            gl.uniform_2_f32_slice(self.smooth_uniforms.centre.as_ref(), &render.centre);
            gl.uniform_1_f32(self.smooth_uniforms.mpp.as_ref(), metres_per_pixel);
            gl.uniform_2_f32_slice(
                self.smooth_uniforms.grid_origin.as_ref(),
                &render.grid_origin,
            );
            gl.uniform_1_f32(self.smooth_uniforms.grid_span.as_ref(), render.grid_span);
            gl.uniform_1_f32(
                self.smooth_uniforms.smooth_radius.as_ref(),
                uniforms.smooth_radius_px,
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            // Shade pass: smoothed heights plus pigment into the
            // resolved target.
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(resolved));
            gl.viewport(0, 0, size[0], size[1]);
            gl.use_program(Some(self.shade_program));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.smoothed));
            gl.uniform_1_i32(self.shade_uniforms.smoothed.as_ref(), 0);
            gl.active_texture(glow::TEXTURE4);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.surface_grid));
            gl.active_texture(glow::TEXTURE5);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.pigment));
            gl.uniform_1_i32(self.shade_uniforms.pigment.as_ref(), 5);
            for (location, value) in self.shade_uniforms.p.iter().zip(&uniforms.p) {
                gl.uniform_4_f32_slice(location.as_ref(), value);
            }
            gl.uniform_4_f32_slice(
                self.shade_uniforms.occ0.as_ref(),
                &uniforms.occlusion_distances[0],
            );
            gl.uniform_4_f32_slice(
                self.shade_uniforms.occ1.as_ref(),
                &uniforms.occlusion_distances[1],
            );
            gl.uniform_4_f32_slice(self.shade_uniforms.flags.as_ref(), &uniforms.flags);
            gl.uniform_4_f32_slice(self.shade_uniforms.flags2.as_ref(), &uniforms.flags2);
            gl.uniform_4_f32_slice(
                self.shade_uniforms.depth_colour.as_ref(),
                &uniforms.depth_colour,
            );
            gl.uniform_2_f32_slice(self.shade_uniforms.centre.as_ref(), &render.centre);
            gl.uniform_1_f32(self.shade_uniforms.mpp.as_ref(), metres_per_pixel);
            gl.uniform_2_f32_slice(
                self.shade_uniforms.grid_origin.as_ref(),
                &render.grid_origin,
            );
            gl.uniform_1_f32(self.shade_uniforms.grid_span.as_ref(), render.grid_span);
            gl.uniform_3_f32_slice(
                self.shade_uniforms.background.as_ref(),
                &uniforms.background,
            );
            gl.uniform_3_f32_slice(
                self.shade_uniforms.outside.as_ref(),
                &render.outside_background,
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.active_texture(glow::TEXTURE0);
        }
    }

    pub(crate) fn destroy(&mut self, gl: &glow::Context) {
        // SAFETY: called with a current GL context; handles are
        // owned by this struct and not used afterwards.
        unsafe {
            gl.delete_program(self.smooth_program);
            gl.delete_program(self.shade_program);
            gl.delete_vertex_array(self.vao);
            gl.delete_texture(self.surface_grid);
            gl.delete_texture(self.pigment);
            gl.delete_framebuffer(self.smoothed_framebuffer);
            gl.delete_texture(self.smoothed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shade_uniform_packing_pins_every_depth_param() {
        // Distinct values per field so a dropped or swapped slot
        // fails here instead of silently changing a preset.
        let mut params = crate::maps::DepthParams {
            relief_strength: 1.11,
            ambient_fill: 0.22,
            light_azimuth: -90.0,
            light_height: 0.6,
            fine_radius: 5.0,
            broad_radius: 20.0,
            fine_weight: 0.31,
            broad_weight: 0.42,
            local_radius: 16.0,
            local_strength: 1.23,
            local_min: -0.11,
            local_max: 0.09,
            occlusion_radius: 160.0,
            occlusion_strength: 0.34,
            occlusion_power: 1.4,
            depth_strength: 0.45,
            depth_curve: 80.0,
            min_brightness: 0.15,
            max_brightness: 0.95,
            contrast: 1.1,
            gamma: 0.9,
            highlight_rolloff: 0.7,
            pigment_strength: 0.5,
            contour_strength: 0.25,
            contour_interval: 25.0,
            edge_strength: 0.35,
            black_point: 0.05,
            white_point: 0.9,
            depth_exponent: 1.3,
            hillshade: true,
            local_relief: false,
            depth_tone: true,
            invert_depth: true,
            neutral: false,
            depth_colouring: false,
            depth_colour_min_y: -1200.0,
            depth_colour_max_y: 100.0,
            ..Default::default()
        };
        let packed = pack_shade_uniforms(params, [-800.0, 100.0], 2.0, false, 0.75);
        assert_eq!(packed.p[0][0], 1.11);
        assert_eq!(packed.p[0][1], 0.22);
        assert_eq!(packed.p[0][2], 0.6);
        // Azimuth -90: light_x ~ 0, light_z = horizontal.
        assert!(packed.p[0][3].abs() < 1e-6);
        assert!((packed.p[1][0] - 0.8).abs() < 1e-6);
        // Steps are radii in viewport pixels, rounded, minimum 1.
        assert_eq!(packed.p[1][1], 3.0); // round(5 / 2)
        assert_eq!(packed.p[1][2], 10.0); // round(20 / 2)
        assert_eq!(packed.p[1][3], 0.31);
        assert_eq!(packed.p[2], [0.42, 8.0, 16.0, 1.23]);
        assert_eq!(packed.p[3], [-0.11, 0.09, 64.0, 0.34]);
        assert_eq!(packed.p[4][0], 1.4);
        assert_eq!(packed.p[4][1], 0.45);
        assert_eq!(packed.p[4][2], 80.0);
        assert!((packed.p[4][3] - (900.0f32 / 80.0).ln_1p()).abs() < 1e-6);
        assert_eq!(packed.p[5], [0.15, 0.95, 1.1, 0.9]);
        // Plain pigment path keeps the saved strength.
        assert_eq!(packed.p[6], [0.7, 0.5, 0.25, 25.0]);
        assert_eq!(packed.p[7], [0.35, 0.05, 0.9, 1.3]);
        assert!((packed.p[8][0] - 0.8).abs() < 1e-6);
        assert_eq!(packed.p[8][1..], [2.0, -800.0, 100.0]);
        assert_eq!(
            packed.occlusion_distances,
            [[10.0, 20.0, 40.0, 80.0], [160.0, 0.0, 0.0, 0.0]]
        );
        assert_eq!(packed.flags, [1.0, 0.0, 1.0, 1.0]);
        assert_eq!(packed.flags2, [0.0, 0.0, 0.75, 0.0]);
        assert_eq!(packed.depth_colour, [0.0, -1200.0, 100.0, 25.0]);
        assert_eq!(packed.background, [6.0 / 255.0, 21.0 / 255.0, 33.0 / 255.0]);
        // Smoothing radius clamps to 1..=4 viewport pixels.
        assert_eq!(packed.smooth_radius_px, 1.0);
        assert_eq!(
            pack_shade_uniforms(params, [-800.0, 100.0], 0.1, false, 1.0).smooth_radius_px,
            4.0
        );
        // Depth Colouring tint path floors pigment at 1 and uses
        // the void background, matching depth_colour.
        params.depth_colouring = true;
        let colour = pack_shade_uniforms(params, [-800.0, 100.0], 2.0, false, 1.0);
        assert_eq!(colour.p[6][1], 1.0);
        assert_eq!(colour.flags2[1], 1.0);
        assert_eq!(colour.depth_colour[0], 1.0);
        assert_eq!(
            colour.background,
            crate::maps::DEPTH_COLOUR_VOID.map(|v| v as f32 / 255.0)
        );
        // Neutral Colour Depth keeps the saved pigment strength
        // (blend is zero in the shader) and flags neutral.
        let neutral = pack_shade_uniforms(params, [-800.0, 100.0], 2.0, true, 1.0);
        assert_eq!(neutral.p[6][1], 0.5);
        assert_eq!(neutral.flags2[0], 1.0);
    }

    /// Synthetic GL parity check: an analytic plane mesh over a
    /// matching surface grid, plus an underground sheet the band
    /// must reject where the plane is absent. Centre pixels are
    /// compared with the CPU ReliefShader/depth_colour result for
    /// the same plane, range and preset.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a macOS desktop OpenGL connection"]
    fn mesh_depth_gpu_matches_cpu_shading_on_synthetic_plane() {
        use std::ffi::{CString, c_char, c_void};
        #[link(name = "OpenGL", kind = "framework")]
        // SAFETY: signatures match the linked system/framework
        // functions; callers uphold each pointer contract.
        unsafe extern "C" {
            fn CGLChoosePixelFormat(a: *const i32, p: *mut *mut c_void, n: *mut i32) -> i32;
            fn CGLCreateContext(p: *mut c_void, share: *mut c_void, c: *mut *mut c_void) -> i32;
            fn CGLSetCurrentContext(c: *mut c_void) -> i32;
            fn CGLDestroyContext(c: *mut c_void) -> i32;
            fn CGLDestroyPixelFormat(p: *mut c_void) -> i32;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }
        // World 256 m square, grid 64x64 (4 m cells), viewport
        // 256x256 at 1 m per pixel. Plane h = -100 + 0.1x + 0.05z.
        let plane = |x: f32, z: f32| -100.0 + 0.1 * x + 0.05 * z;
        let meta = Metadata {
            game_id: String::new(),
            layers: Vec::new(),
            layer_names: Vec::new(),
            small_cave_names: Vec::new(),
            width: 64,
            height: 64,
            world_size: 256.0,
            origin: [-128.0, 0.0, -128.0],
            biomes: vec!["safeShallows".into()],
            types: Vec::new(),
            sources: Vec::new(),
            slot_biomes: Default::default(),
            candidates: Default::default(),
        };
        let heights: Vec<f32> = (0..64 * 64)
            .map(|i| {
                let x = -128.0 + (i % 64) as f32 * 4.0 + 2.0;
                let z = -128.0 + (i / 64) as f32 * 4.0 + 2.0;
                plane(x, z)
            })
            .collect();
        let regions = vec![0u16; 64 * 64];
        // Mesh: plane over the western half, underground sheet at
        // plane-100 over the whole world. East of x=0 only the
        // sheet exists and the band must reject it, leaving the
        // grid height to shade.
        let mut vertices: Vec<u8> = Vec::new();
        let mut push = |p: [f32; 3]| {
            for v in p.into_iter().chain([0.0, 1.0, 0.0]) {
                vertices.extend(v.to_ne_bytes());
            }
        };
        for (x, z) in [
            (-128.0, -128.0),
            (0.0, -128.0),
            (0.0, 128.0),
            (-128.0, 128.0),
        ] {
            push([x, plane(x, z), z]);
        }
        for (x, z) in [
            (-128.0, -128.0),
            (128.0, -128.0),
            (128.0, 128.0),
            (-128.0, 128.0),
        ] {
            push([x, plane(x, z) - 100.0, z]);
        }
        let indices: Vec<u8> = [0u32, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]
            .into_iter()
            .flat_map(u32::to_ne_bytes)
            .collect();
        let mesh = Mesh {
            vertices,
            indices,
            count: 12,
            bounds: [-128.0, -300.0, -128.0, 128.0, 0.0, 128.0],
            signature: String::new(),
            original_indices: 12,
        };
        // SAFETY: CGL context created and made current below;
        // every GL handle is owned and destroyed before the
        // context is released.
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
            gpu.top_down = true;
            let key = MeshDepthUploadKey {
                root: PathBuf::from("synthetic"),
                width: 64,
                height: 64,
                floating_island: true,
            };
            gpu.ensure_mesh_depth(&gl, &key, &meta, &heights, &regions, [256, 256])
                .unwrap();
            let target = gl.create_framebuffer().unwrap();
            let target_texture = gl.create_texture().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            gl.bind_texture(glow::TEXTURE_2D, Some(target_texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                256,
                256,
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
            let params = crate::maps::DepthParams::default();
            let range = crate::maps::terrain_range_with(&heights, &regions, &meta.biomes, params);
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(256.0, 256.0));
            let sx = 2.0 / 256.0;
            let matrix = [
                sx,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                -1.0 / 10000.0,
                0.0,
                0.0,
                sx,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
            ];
            gpu.paint(
                &gl,
                Some(target),
                egui::PaintCallbackInfo {
                    viewport: rect,
                    clip_rect: rect,
                    pixels_per_point: 1.0,
                    screen_size_px: [256, 256],
                },
                matrix,
                10000.0,
                RenderOptions {
                    eye: [0.0, 10000.0, 0.0],
                    target: [0.0, 0.0, 0.0],
                    opening: 0.0,
                    biome: 0.0,
                    relief: true,
                    depth_params: params,
                    terrain: true,
                    terrain_colours: false,
                    trim_map_edge: false,
                    range: [-10000.0, 10000.0],
                    scene: &Scene::default(),
                    pick: None,
                    cursor: None,
                    clicked: false,
                    focus: false,
                    mesh_depth: Some(MeshDepthRender {
                        centre: [0.0, 0.0],
                        scale: 1.0,
                        neutral: true,
                        biome_shading: 1.0,
                        range,
                        grid_origin: [-128.0, -128.0],
                        grid_span: 256.0,
                        outside_background: [0.0, 0.0, 0.0],
                    }),
                },
            );
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target));
            let mut bytes = vec![0u8; 256 * 256 * 4];
            gl.read_pixels(
                0,
                0,
                256,
                256,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut bytes)),
            );
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            // CPU expectation for the plane at a world point: the
            // sampler walks the same analytic plane the smoothed
            // heights lie on.
            let expected = |x: f32, z: f32| {
                let h = plane(x, z);
                let shader = crate::maps::ReliefShader::new_with_pixel(1.0, range, params);
                let light = shader.value_with_sampler(h, |dx, dy| plane(x + dx, z + dy));
                crate::maps::depth_colour(h, light, [128.0; 3], params, true, 1.0)
            };
            // Readback row 0 is the southern edge. West pixel
            // centre (-64.5, -0.5) is mesh plane; east pixel
            // centre (63.5, -0.5) is grid fill after band
            // rejection, shaded from the 4 m grid cell height, so
            // allow the cell quantisation difference.
            let pixel = |px: usize, py: usize| &bytes[(py * 256 + px) * 4..(py * 256 + px) * 4 + 3];
            let west = expected(-64.5, -0.5);
            for channel in 0..3 {
                let want = [west.r(), west.g(), west.b()][channel];
                assert!(
                    pixel(63, 127)[channel].abs_diff(want) <= 2,
                    "west channel {channel}: got {} want {want}",
                    pixel(63, 127)[channel]
                );
            }
            let east = expected(63.5, -0.5);
            for channel in 0..3 {
                let want = [east.r(), east.g(), east.b()][channel];
                assert!(
                    pixel(191, 127)[channel].abs_diff(want) <= 6,
                    "east channel {channel}: got {} want {want}",
                    pixel(191, 127)[channel]
                );
            }
            gpu.destroy(&gl);
            gl.delete_framebuffer(target);
            gl.delete_texture(target_texture);
            CGLSetCurrentContext(std::ptr::null_mut());
            CGLDestroyContext(context);
            CGLDestroyPixelFormat(pf);
        }
    }
}
