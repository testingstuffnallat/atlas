//! Optional local game terrain albedo data. Original mesh vertices are never expanded.
//! Each material draws touching faces with an interpolated vertex membership weight.
//! Additive depth-equal passes blend at most three materials without expanding vertices.
use eframe::glow::{self, HasContext};
use serde::Deserialize;
use std::{io::Read, path::Path};

fn one2() -> [f32; 2] {
    // Triplanar scales are repeats per metre; a missing scale must not
    // default to one repeat per metre, which mip-averages to flat colour.
    [0.1; 2]
}
fn white() -> [f32; 4] {
    [1.; 4]
}
fn threshold() -> f32 {
    0.5
}
fn border() -> f32 {
    0.1
}
fn blend_sharpness() -> f32 {
    2.0
}
#[derive(Clone, Deserialize)]
pub struct Material {
    #[serde(rename = "type")]
    pub kind: u8,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub main: Option<String>,
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub cap: Option<String>,
    #[serde(default = "one2")]
    pub scale: [f32; 2],
    #[serde(default = "one2")]
    pub side_scale: [f32; 2],
    #[serde(default = "one2")]
    pub cap_scale: [f32; 2],
    #[serde(default)]
    pub offset: [f32; 2],
    #[serde(default)]
    pub side_offset: [f32; 2],
    #[serde(default)]
    pub cap_offset: [f32; 2],
    #[serde(default = "white")]
    pub color: [f32; 4],
    #[serde(default = "white")]
    pub side_color: [f32; 4],
    #[serde(default = "white")]
    pub cap_color: [f32; 4],
    #[serde(default = "threshold")]
    pub cap_threshold: f32,
    #[serde(default = "border")]
    pub cap_border: f32,
    #[serde(default)]
    pub cap_angle: Option<f32>,
    #[serde(default)]
    pub cap_border_offset: f32,
    #[serde(default = "blend_sharpness")]
    pub blend_sharpness: f32,
    /// Shader property names recorded by the importer, for diagnostics.
    /// Older imports may not carry them.
    #[serde(default)]
    pub texture_properties: Vec<String>,
    #[serde(default)]
    pub color_properties: Vec<String>,
}
#[derive(Deserialize)]
struct Index {
    version: u32,
    vertex_count: usize,
    index_count: usize,
    geometry_signature: String,
    materials: Vec<Material>,
}
pub struct Data {
    pub types: Vec<u8>,
    pub materials: Vec<Material>,
    pub images: Vec<(String, image::RgbaImage)>,
    /// Load diagnostics for the opt-in runtime log.
    pub mapped_vertices: usize,
    pub decoded_bytes: usize,
    pub downscaled_images: usize,
    /// Per-material parameters, texture statistics and sanitise repairs,
    /// for the opt-in runtime log. Null for shared tile palettes.
    pub diagnostics: serde_json::Value,
}

/// Effective side (slope) texture/parameters. Fallback is symmetric with
/// the cap: a cap-only material (no side or main texture, as some game
/// shader variants produce) must show its cap texture on slopes instead
/// of an untextured white sample multiplied by an unused, often black,
/// colour property, which rendered as uniform near-black splotches on
/// every slope while flat ground showed the tan cap texture.
fn side_texture_name(m: &Material) -> Option<&String> {
    m.side.as_ref().or(m.main.as_ref()).or(m.cap.as_ref())
}
fn cap_texture_name(m: &Material) -> Option<&String> {
    m.cap.as_ref().or(m.side.as_ref()).or(m.main.as_ref())
}
fn side_params(m: &Material) -> ([f32; 2], [f32; 2], [f32; 4]) {
    if m.side.is_some() {
        (m.side_scale, m.side_offset, m.side_color)
    } else if m.main.is_some() || m.cap.is_none() {
        // No texture at all (the type-zero placeholder) uses its colour.
        (m.scale, m.offset, m.color)
    } else {
        (m.cap_scale, m.cap_offset, m.cap_color)
    }
}
fn cap_params(m: &Material) -> ([f32; 2], [f32; 2], [f32; 4]) {
    if m.cap.is_some() {
        (m.cap_scale, m.cap_offset, m.cap_color)
    } else {
        side_params(m)
    }
}
pub fn signature(data: &[u8]) -> String {
    let mut h = 0xcbf29ce484222325u64;
    for b in data {
        h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}
/// Repair degenerate shader parameters from unused material properties.
/// A zero triplanar scale samples one texel everywhere and a pure-black
/// colour multiplier hides its texture entirely; both render as flat grey
/// terrain under the biome tint. The game never shows terrain that way, so
/// a zero/black value means that property is unused in this material
/// variant and the sibling value (or a neutral default) is the real one.
/// Sanitising on load fixes already-imported datasets without a reimport.
///
/// The same applies to near-degenerate values, not just exact zeroes: a
/// scale below 0.005 repeats its texture over more than 200 m (one texel
/// at any map zoom), a scale above 2 repeats every half metre (mip-averaged
/// to a flat colour at map zoom), and a colour whose brightest channel is
/// under 0.03 crushes any texture to uniform near-black. Extreme cap
/// parameters are likewise clamped or dropped: a border outside
/// [0.005, 1.0] or an angle outside (0, 8] cannot describe the slope
/// transition the shader implements (an angle in degrees, for example,
/// would make the cap vanish on every slope), so the angle falls back to
/// the threshold transition. Returns a note per repair for diagnostics.
fn sanitise_materials(materials: &mut [Material]) -> Vec<String> {
    const MIN_SCALE: f32 = 0.005;
    const MAX_SCALE: f32 = 2.0;
    const NEAR_BLACK: f32 = 0.03;
    fn usable_component(v: f32) -> bool {
        (MIN_SCALE..=MAX_SCALE).contains(&v.abs())
    }
    fn usable(scale: [f32; 2]) -> Option<[f32; 2]> {
        scale.iter().all(|v| usable_component(*v)).then_some(scale)
    }
    let mut repairs = Vec::new();
    for m in materials.iter_mut().filter(|m| m.kind != 0) {
        let kind = m.kind;
        let fallback = usable(m.scale)
            .or_else(|| usable(m.side_scale))
            .or_else(|| usable(m.cap_scale))
            .unwrap_or([0.1, 0.1]);
        for (label, scale) in [
            ("scale", &mut m.scale),
            ("side_scale", &mut m.side_scale),
            ("cap_scale", &mut m.cap_scale),
        ] {
            for (i, component) in scale.iter_mut().enumerate() {
                if !usable_component(*component) {
                    repairs.push(format!(
                        "type {kind}: {label}[{i}] {component} -> {}",
                        fallback[i]
                    ));
                    *component = fallback[i];
                }
            }
        }
        // Any colour may end up used through the side/cap fallback chain
        // (a cap-only material's slopes use cap_color; a side-only
        // material's cap uses side_color), so repair every colour of a
        // textured material, not only colours with a matching texture.
        // The previous texture-matched check missed cap-only materials,
        // whose unused main/side colour stayed black on slopes.
        if m.main.is_some() || m.side.is_some() || m.cap.is_some() {
            for (label, color) in [
                ("color", &mut m.color),
                ("side_color", &mut m.side_color),
                ("cap_color", &mut m.cap_color),
            ] {
                for v in color[..3].iter_mut() {
                    *v = v.clamp(0.0, 4.0);
                }
                if color[..3].iter().all(|v| *v < NEAR_BLACK) {
                    repairs.push(format!("type {kind}: {label} {color:?} -> white"));
                    color[..3].fill(1.0);
                }
            }
        }
        let border = m.cap_border.clamp(0.005, 1.0);
        if border != m.cap_border {
            repairs.push(format!(
                "type {kind}: cap_border {} -> {border}",
                m.cap_border
            ));
            m.cap_border = border;
        }
        // Authored sharpness reaches about 67 in some games; the shader
        // normalises triplanar weights before the power, so high values
        // are safe and must not be flattened to a softer blend.
        let sharpness = m.blend_sharpness.clamp(0.05, 128.0);
        if sharpness != m.blend_sharpness {
            repairs.push(format!(
                "type {kind}: blend_sharpness {} -> {sharpness}",
                m.blend_sharpness
            ));
            m.blend_sharpness = sharpness;
        }
        m.cap_border_offset = m.cap_border_offset.clamp(-2.0, 2.0);
        // The threshold is derived as -offset + 0.5/angle, which
        // legitimately exceeds 1 for large negative offsets.
        if !(-1.0..=2.0).contains(&m.cap_threshold) {
            repairs.push(format!(
                "type {kind}: cap_threshold {} -> 0.5",
                m.cap_threshold
            ));
            m.cap_threshold = 0.5;
        }
        if let Some(angle) = m.cap_angle
            && !(angle > 0.0 && angle <= 8.0)
        {
            repairs.push(format!("type {kind}: cap_angle {angle} -> threshold"));
            m.cap_angle = None;
        }
    }
    repairs
}
/// A composed or legacy profile root proven to be Mini2: its
/// texture mapping is retained on disk but never offered, so
/// Terrain Textures, PNG export and 3D all read unavailable
/// even for a stale view composed before the disable.
fn mini2_root(root: &Path) -> bool {
    let Ok(bytes) = std::fs::read(root.join("profile.json")) else {
        return false;
    };
    if bytes.len() > 1024 * 1024 {
        return false;
    }
    let Ok(profile) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return false;
    };
    if profile["source"].as_str() == Some("mini2") {
        return true;
    }
    ["mesh_id", "id"].into_iter().any(|key| {
        profile[key]
            .as_str()
            .is_some_and(|id| id.starts_with("mini2-"))
    })
}

/// Whether a composed view can offer Terrain Textures: mesh,
/// mapping and palette must all be present. Bounded metadata checks
/// only; `load` still validates geometry, types and images.
/// Stamp-cached: called every Map frame while Terrain Textures is
/// on, it previously re-read and re-parsed two indexes per frame.
pub fn available(root: &Path) -> bool {
    fn stamp(path: &Path) -> (u64, u128) {
        std::fs::metadata(path)
            .map(|meta| {
                (
                    meta.len(),
                    meta.modified()
                        .ok()
                        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|duration| duration.as_nanos())
                        .unwrap_or(0),
                )
            })
            .unwrap_or_default()
    }
    fn palette_stamp(dir: &Path) -> u64 {
        // Palette image presence is part of availability. A directory
        // stamp alone is not enough: adding a file can leave both its
        // size and coarse filesystem timestamp unchanged, which made
        // CI cache the earlier unavailable result. Hash the entry
        // names and stamps instead.
        use std::hash::{Hash, Hasher};
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .map(|read| {
                read.filter_map(Result::ok)
                    .map(|entry| {
                        (
                            entry.file_name(),
                            stamp(&entry.path()),
                            entry
                                .file_type()
                                .map(|kind| kind.is_file())
                                .unwrap_or(false),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        entries.sort();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        entries.hash(&mut hasher);
        hasher.finish()
    }
    let dir = root.join("terrain-colours");
    let key = (
        root.to_path_buf(),
        stamp(&root.join("mesh3d/terrain.bin")),
        stamp(&dir.join("index.json")),
        stamp(&dir.join("vertex-types.bin")),
        stamp(&dir.join("material-sampling-index.json")),
        stamp(&root.join("mesh3d/index.json")),
        palette_stamp(&dir),
        stamp(&root.join("profile.json")),
    );
    type AvailabilityKey = (
        std::path::PathBuf,
        (u64, u128),
        (u64, u128),
        (u64, u128),
        (u64, u128),
        (u64, u128),
        u64,
        (u64, u128),
    );
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Option<(AvailabilityKey, bool)>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(cache) = cache.lock()
        && let Some((cached_key, value)) = &*cache
        && *cached_key == key
    {
        return *value;
    }
    let value = available_uncached(root);
    if let Ok(mut cache) = cache.lock() {
        *cache = Some((key, value));
    }
    value
}

fn available_uncached(root: &Path) -> bool {
    if mini2_root(root) {
        return false;
    }
    if !root.join("mesh3d/terrain.bin").is_file() {
        return false;
    }
    let dir = root.join("terrain-colours");
    let index_path = dir.join("index.json");
    let Ok(index_bytes) = std::fs::read(&index_path) else {
        return false;
    };
    if index_bytes.len() > 4 * 1024 * 1024 {
        return false;
    }
    let Ok(index) = serde_json::from_slice::<Index>(&index_bytes) else {
        return false;
    };
    if index.version != 1
        || index.vertex_count == 0
        || index.index_count == 0
        || index.materials.is_empty()
        || index.materials.len() > 256
    {
        return false;
    }
    let types_len = std::fs::metadata(dir.join("vertex-types.bin"))
        .map(|meta| meta.len())
        .unwrap_or_default();
    if types_len != index.vertex_count as u64 {
        return false;
    }
    // Palette: at least one referenced albedo must exist under a
    // plain relative path.
    let palette_present = index.materials.iter().any(|material| {
        [&material.main, &material.side, &material.cap]
            .into_iter()
            .flatten()
            .any(|name| {
                !Path::new(name).is_absolute()
                    && crate::common::all_components_normal(Path::new(name))
                    && dir.join(name).is_file()
            })
    });
    if !palette_present {
        return false;
    }
    // Detail tiles need their material bindings when a tile index
    // is present.
    if root.join("mesh3d/index.json").is_file() {
        let sampling = dir.join("material-sampling-index.json");
        let Ok(bytes) = std::fs::read(&sampling) else {
            return false;
        };
        if bytes.len() > 16 * 1024 * 1024 {
            return false;
        }
        #[derive(Deserialize)]
        struct SamplingIndex {
            version: u32,
            tiles: Vec<serde_json::Value>,
        }
        match serde_json::from_slice::<SamplingIndex>(&bytes) {
            Ok(sampling) if sampling.version == 1 && !sampling.tiles.is_empty() => {}
            _ => return false,
        }
    }
    true
}

pub fn load(root: &Path, nv: usize, ni: usize) -> Result<Data, String> {
    if mini2_root(root) {
        return Err("Scanner Terrain Texture Mapping Is Not Available".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let dir = root
        .join("terrain-colours")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !dir.starts_with(&root) {
        return Err("Terrain colours outside data directory.".into());
    }
    let safe = |path: &Path| -> Result<(), String> {
        if !path
            .canonicalize()
            .map_err(|e| e.to_string())?
            .starts_with(&dir)
        {
            return Err("Terrain colour file outside data directory.".into());
        }
        Ok(())
    };
    let index_path = dir.join("index.json");
    safe(&index_path)?;
    if std::fs::metadata(&index_path)
        .map_err(|e| e.to_string())?
        .len()
        > 4 * 1024 * 1024
    {
        return Err("Terrain material index exceeds 4 MiB.".into());
    }
    let mut index: Index =
        serde_json::from_slice(&std::fs::read(dir.join("index.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if index.version != 1 || index.vertex_count != nv || index.index_count != ni {
        return Err(
            "Terrain colours belong to a different mesh. Import terrain colours again.".into(),
        );
    }
    let mut file =
        std::fs::File::open(root.join("mesh3d/terrain.bin")).map_err(|e| e.to_string())?;
    let mut hash = 0xcbf29ce484222325u64;
    let mut chunk = [0u8; 65536];
    loop {
        let n = file.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        for b in &chunk[..n] {
            hash = (hash ^ *b as u64).wrapping_mul(0x100000001b3);
        }
    }
    if index.geometry_signature != format!("{hash:016x}") {
        return Err(
            "Terrain colour geometry signature does not match. Import terrain colours again."
                .into(),
        );
    }
    let types_path = dir.join("vertex-types.bin");
    safe(&types_path)?;
    if std::fs::metadata(&types_path)
        .map_err(|e| e.to_string())?
        .len()
        != nv as u64
    {
        return Err("Terrain vertex types do not match original mesh.".into());
    }
    let types = std::fs::read(types_path).map_err(|e| e.to_string())?;
    if types.len() != nv || index.materials.is_empty() || index.materials.len() > 256 {
        return Err("Invalid terrain colour vertex types or materials.".into());
    }
    let mut seen = [false; 256];
    let mut names: Vec<String> = vec![];
    for m in &index.materials {
        if seen[m.kind as usize] {
            return Err("Duplicate terrain material type.".into());
        }
        seen[m.kind as usize] = true;
        if m.scale
            .iter()
            .chain(&m.side_scale)
            .chain(&m.cap_scale)
            .chain(&m.color)
            .chain(&m.side_color)
            .chain(&m.cap_color)
            .chain(&m.offset)
            .chain(&m.side_offset)
            .chain(&m.cap_offset)
            .chain([
                &m.cap_threshold,
                &m.cap_border,
                &m.cap_border_offset,
                &m.blend_sharpness,
            ])
            .chain(m.cap_angle.as_ref())
            .any(|v| !v.is_finite())
        {
            return Err("Nonfinite terrain material properties.".into());
        }
        for name in [&m.main, &m.side, &m.cap].into_iter().flatten() {
            if names.iter().any(|n| n == name) {
                continue;
            }
            if Path::new(name).is_absolute()
                || !crate::common::all_components_normal(Path::new(name))
            {
                return Err("Invalid terrain texture path.".into());
            }
            safe(&dir.join(name))?;
            names.push(name.clone());
        }
    }
    let repairs = sanitise_materials(&mut index.materials);
    // PNG decoding dominated first textured-map load when done serially on one
    // worker. Decode the (few dozen) material textures in parallel. Games ship
    // some terrain albedos at 2048-4096 px; retaining every one at full size
    // blew the total budget below and failed the whole palette load, leaving
    // the map on its untextured fallback with only a status line to say why.
    // Triplanar repeats span metres of ground, so 1024 px per material is
    // already finer than the mesh detail it colours: downscale on load and
    // keep the imported originals untouched on disk.
    const MAX_TEXTURE_SIDE: u32 = 1024;
    let decode = |name: &String| -> Result<(String, image::RgbaImage, bool), String> {
        let img = crate::common::decode_image_path(&dir.join(name), 8192, 256 * 1024 * 1024, None)
            .map_err(|e| format!("Terrain texture {name}: {e}"))?;
        let downscaled = img.width() > MAX_TEXTURE_SIDE || img.height() > MAX_TEXTURE_SIDE;
        let img = if downscaled {
            img.thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE)
        } else {
            img
        }
        .to_rgba8();
        Ok((name.clone(), img, downscaled))
    };
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(1, 8);
    let mut images = Vec::with_capacity(names.len());
    let mut downscaled_images = 0usize;
    for chunk in names.chunks(workers) {
        let decoded: Vec<_> = std::thread::scope(|scope| {
            chunk
                .iter()
                .map(|name| scope.spawn(|| decode(name)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err("Terrain texture decode panicked.".into()))
                })
                .collect()
        });
        for result in decoded {
            let (name, img, downscaled) = result?;
            downscaled_images += usize::from(downscaled);
            images.push((name, img));
        }
    }
    let decoded_bytes: usize = images.iter().map(|(_, img)| img.as_raw().len()).sum();
    if decoded_bytes > 512 * 1024 * 1024 {
        return Err(format!(
            "Terrain textures exceed the 512 MiB decoding budget ({} textures, {} MiB after downscaling).",
            images.len(),
            decoded_bytes / (1024 * 1024)
        ));
    }
    if images.is_empty() {
        return Err("Terrain textures contain no albedo images; reimport terrain textures.".into());
    }
    if types.iter().any(|t| !seen[*t as usize]) {
        return Err("Terrain vertex references a missing material.".into());
    }
    let mapped = types.iter().filter(|t| **t != 0).count();
    if mapped * 20 < types.len() {
        // Type zero means unavailable source terrain and draws nothing;
        // a near-empty sample would blank the map and hide the 2D
        // fallback. Legitimate samples map roughly half their vertices.
        return Err(
            "Terrain textures contain almost no material data; reimport terrain textures.".into(),
        );
    }
    let diagnostics = material_diagnostics(&index.materials, &images, &repairs);
    Ok(Data {
        types,
        materials: index.materials,
        images,
        mapped_vertices: mapped,
        decoded_bytes,
        downscaled_images,
        diagnostics,
    })
}
/// Compact per-material summary for the opt-in runtime log: which texture
/// slots are present, the effective parameters the shader will receive,
/// sampled texture colour/alpha statistics, and any sanitise repairs.
/// This is what distinguishes a cap-only material, a near-black colour, a
/// degenerate scale and a dark/alpha-masked texture from one log line.
fn material_diagnostics(
    materials: &[Material],
    images: &[(String, image::RgbaImage)],
    repairs: &[String],
) -> serde_json::Value {
    let stats = |name: Option<&String>| -> serde_json::Value {
        let Some((_, img)) = name.and_then(|n| images.iter().find(|(s, _)| s == n)) else {
            return serde_json::Value::Null;
        };
        let total = (img.width() as usize) * (img.height() as usize);
        let stride = (total / 65_536).max(1);
        let (mut rgb, mut alpha, mut alpha_min, mut alpha_max, mut count) =
            ([0f64; 3], 0f64, 255u8, 0u8, 0usize);
        // RGB split by alpha band distinguishes premultiplied or
        // black-transparent texels (dark RGB where alpha is low) from
        // alpha used as a height/blend mask over ordinary albedo.
        let (mut low_rgb, mut low_count, mut high_rgb, mut high_count) =
            ([0f64; 3], 0usize, [0f64; 3], 0usize);
        for px in img.pixels().step_by(stride) {
            for i in 0..3 {
                rgb[i] += px[i] as f64;
            }
            alpha += px[3] as f64;
            alpha_min = alpha_min.min(px[3]);
            alpha_max = alpha_max.max(px[3]);
            count += 1;
            let (band, band_count) = if px[3] < 64 {
                (&mut low_rgb, &mut low_count)
            } else if px[3] >= 192 {
                (&mut high_rgb, &mut high_count)
            } else {
                continue;
            };
            for i in 0..3 {
                band[i] += px[i] as f64;
            }
            *band_count += 1;
        }
        let n = count.max(1) as f64;
        let band_mean = |band: [f64; 3], band_count: usize| {
            (band_count > 0)
                .then(|| band.map(|v| (v / band_count as f64 / 255.0 * 1000.0).round() / 1000.0))
        };
        serde_json::json!({
            "size": [img.width(), img.height()],
            "mean_rgb": rgb.map(|v| (v / n / 255.0 * 1000.0).round() / 1000.0),
            "alpha_mean": (alpha / n / 255.0 * 1000.0).round() / 1000.0,
            "alpha_min": alpha_min,
            "alpha_max": alpha_max,
            "low_alpha_fraction": (low_count as f64 / n * 1000.0).round() / 1000.0,
            "mean_rgb_low_alpha": band_mean(low_rgb, low_count),
            "mean_rgb_high_alpha": band_mean(high_rgb, high_count),
        })
    };
    serde_json::json!({
        "repairs": repairs,
        "materials": materials.iter().filter(|m| m.kind != 0).map(|m| {
            let (ss, _, sc) = side_params(m);
            let (cs, _, cc) = cap_params(m);
            serde_json::json!({
                "type": m.kind,
                "name": m.name,
                "main": m.main.is_some(),
                "side": m.side.is_some(),
                "cap": m.cap.is_some(),
                "side_scale": ss,
                "cap_scale": cs,
                "side_color": sc,
                "cap_color": cc,
                "cap_angle": m.cap_angle,
                "cap_border": m.cap_border,
                "cap_threshold": m.cap_threshold,
                "cap_border_offset": m.cap_border_offset,
                "blend_sharpness": m.blend_sharpness,
                "side_image": stats(side_texture_name(m)),
                "cap_image": stats(cap_texture_name(m)),
                "texture_properties": m.texture_properties,
                "color_properties": m.color_properties,
            })
        }).collect::<Vec<_>>(),
    })
}
/// Immutable, per-export manifest. Keep geometry validation per tile while parsing
/// the multi-megabyte catalogue only once. No global cache can outlive an import.
#[derive(Deserialize)]
struct TileReport {
    vertex_count: usize,
    index_count: usize,
    geometry_signature: String,
}
#[derive(Deserialize)]
struct TileBinding {
    key: String,
    file: String,
    report: TileReport,
}
pub struct TileMaterials {
    directory: std::path::PathBuf,
    entries: std::collections::HashMap<String, TileBinding>,
}
impl TileMaterials {
    pub fn open(root: &Path) -> Result<Option<Self>, String> {
        if mini2_root(root) {
            return Ok(None);
        }
        let dir = root.join("terrain-colours");
        let path = dir.join("material-sampling-index.json");
        if !path.is_file() {
            return if dir.join("index.json").is_file() {
                Err("No Texture Mapping".into())
            } else {
                Ok(None)
            };
        }
        if path.metadata().map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024 {
            return Err("Detail material index exceeds its size budget".into());
        }
        #[derive(Deserialize)]
        struct Index {
            version: u32,
            tiles: Vec<TileBinding>,
        }
        let data: Index = serde_json::from_slice(&std::fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        if data.version != 1 {
            return Err("Unsupported detail material index".into());
        }
        let mut entries = std::collections::HashMap::with_capacity(data.tiles.len());
        for tile in data.tiles {
            if entries.insert(tile.key.clone(), tile).is_some() {
                return Err("Duplicate tile material key".into());
            }
        }
        Ok(Some(Self {
            directory: dir.canonicalize().map_err(|e| e.to_string())?,
            entries,
        }))
    }
    pub fn types(
        &self,
        key: &str,
        nv: usize,
        ni: usize,
        signature: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        let entry = self
            .entries
            .get(key)
            .ok_or("Fine terrain texture binding is missing for this tile")?;
        let report = &entry.report;
        if report.vertex_count != nv
            || report.index_count != ni
            || report.geometry_signature != signature
        {
            return Err("Detail material geometry signature or counts do not match".into());
        }
        let name = &entry.file;
        if !crate::common::all_components_normal(Path::new(name)) {
            return Err("Invalid detail material path".into());
        }
        let dir = &self.directory;
        let path = dir.join(name).canonicalize().map_err(|e| e.to_string())?;
        if !path.starts_with(dir)
            || std::fs::metadata(&path).map_err(|e| e.to_string())?.len() != nv as u64
        {
            return Err("Invalid detail material type size or path".into());
        }
        let types = std::fs::read(path).map_err(|e| e.to_string())?;
        if types.iter().all(|t| *t == 0) {
            // A blank tile would stencil-clip the overview in LOD mode
            // and draw nothing in full-detail mode; dropping it keeps
            // the overview visible and records the failure.
            return Err("Detail terrain tile contains no material data".into());
        }
        Ok(Some(types))
    }
}
pub fn load_tile_types(
    root: &Path,
    key: &str,
    nv: usize,
    ni: usize,
    signature: &str,
) -> Result<Option<Vec<u8>>, String> {
    match TileMaterials::open(root)? {
        Some(index) => index.types(key, nv, ni, signature),
        None => Ok(None),
    }
}
#[derive(Clone)]
struct TerrainUniforms {
    material: Option<glow::UniformLocation>,
    texture: Option<glow::UniformLocation>,
    cap_texture: Option<glow::UniformLocation>,
    has_terrain_tex: Option<glow::UniformLocation>,
    side_scale: Option<glow::UniformLocation>,
    cap_scale: Option<glow::UniformLocation>,
    side_offset: Option<glow::UniformLocation>,
    cap_offset: Option<glow::UniformLocation>,
    side_color: Option<glow::UniformLocation>,
    cap_color: Option<glow::UniformLocation>,
    cap_edge: Option<glow::UniformLocation>,
    cap_params: Option<glow::UniformLocation>,
    textured: Option<glow::UniformLocation>,
}
pub struct Gpu {
    shared_textures: bool,
    material_textures: Vec<(Option<glow::Texture>, Option<glow::Texture>)>,
    uniforms: std::cell::RefCell<Option<(glow::Program, TerrainUniforms)>>,
    pub elements: glow::Buffer,
    type_buffer: glow::Buffer,
    white_texture: glow::Texture,
    pub types: Vec<u8>,
    pub materials: Vec<Material>,
    textures: Vec<(String, glow::Texture)>,
    pub batches: Vec<(usize, i32, i32)>,
}
/// Group face indices by material for the additive weighted passes.
/// Type zero means unavailable source terrain: on a mixed face its pale
/// placeholder must not leak in, and the resolve pass renormalizes the
/// remaining valid weights. A face whose vertices are all type zero has
/// no valid weight to renormalize, though; excluding it left the
/// accumulation buffer at zero there, which resolved to black splotches
/// instead of the neutral placeholder. Pure-unknown faces therefore draw
/// once with the type-zero material when the palette provides one.
fn material_groups(
    materials: &[Material],
    types: &[u8],
    faces: &[[u32; 3]],
) -> Vec<(usize, Vec<u32>)> {
    let mut lookup = [usize::MAX; 256];
    for (i, m) in materials.iter().enumerate() {
        lookup[m.kind as usize] = i;
    }
    let included = |kinds: [u8; 3], j: usize| -> bool {
        if kinds[..j].contains(&kinds[j]) || lookup[kinds[j] as usize] == usize::MAX {
            return false;
        }
        kinds[j] != 0 || kinds.iter().all(|k| *k == 0)
    };
    // Count first so each material group is allocated once; growing up to
    // three index copies per face through reallocations was measurable
    // on the UI thread for every full-detail tile.
    let mut counts = vec![0usize; materials.len()];
    for f in faces {
        let kinds = f.map(|v| types[v as usize]);
        for j in 0..3 {
            if included(kinds, j) {
                counts[lookup[kinds[j] as usize]] += 3;
            }
        }
    }
    let mut groups: Vec<(usize, Vec<u32>)> = counts
        .iter()
        .enumerate()
        .map(|(i, &n)| (i, Vec::with_capacity(n)))
        .collect();
    for f in faces {
        let kinds = f.map(|v| types[v as usize]);
        for j in 0..3 {
            if included(kinds, j) {
                groups[lookup[kinds[j] as usize]].1.extend_from_slice(f);
            }
        }
    }
    groups
}

impl Gpu {
    pub fn new(gl: &glow::Context, data: Data) -> Result<Self, String> {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let elements = gl.create_buffer()?;
            let white_texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(white_texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                1,
                1,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&[255; 4])),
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
            let type_buffer = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(type_buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &data.types, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(4);
            gl.vertex_attrib_pointer_f32(4, 1, glow::UNSIGNED_BYTE, false, 1, 0);
            let mut textures = vec![];
            for (name, img) in data.images {
                let t = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(t));
                gl.tex_image_2d(
                    glow::TEXTURE_2D,
                    0,
                    glow::RGBA8 as i32,
                    img.width() as i32,
                    img.height() as i32,
                    0,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelUnpackData::Slice(Some(img.as_raw())),
                );
                gl.generate_mipmap(glow::TEXTURE_2D);
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MIN_FILTER,
                    glow::LINEAR_MIPMAP_LINEAR as i32,
                );
                gl.tex_parameter_i32(
                    glow::TEXTURE_2D,
                    glow::TEXTURE_MAG_FILTER,
                    glow::LINEAR as i32,
                );
                for axis in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, axis, glow::REPEAT as i32);
                }
                textures.push((name, t));
            }
            let material_textures = data
                .materials
                .iter()
                .map(|m| {
                    let side = side_texture_name(m);
                    let cap = cap_texture_name(m);
                    let find = |name: Option<&String>| {
                        name.and_then(|n| textures.iter().find(|(s, _)| s == n).map(|(_, t)| *t))
                    };
                    (find(side), find(cap))
                })
                .collect();
            Ok(Self {
                shared_textures: false,
                material_textures,
                uniforms: std::cell::RefCell::new(None),
                elements,
                type_buffer,
                white_texture,
                types: data.types,
                materials: data.materials,
                textures,
                batches: vec![],
            })
        }
    }
    /// Tile instances own geometry attributes only; all texture handles belong to the overview.
    pub fn shared(gl: &glow::Context, palette: &Self, types: Vec<u8>) -> Result<Self, String> {
        let mut gpu = Self::new(
            gl,
            Data {
                types,
                materials: palette.materials.clone(),
                images: Vec::new(),
                mapped_vertices: 0,
                decoded_bytes: 0,
                downscaled_images: 0,
                diagnostics: serde_json::Value::Null,
            },
        )?;
        gpu.textures = palette.textures.clone();
        gpu.material_textures = palette.material_textures.clone();
        gpu.shared_textures = true;
        Ok(gpu)
    }
    pub fn update(&mut self, gl: &glow::Context, faces: impl Iterator<Item = [u32; 3]>) {
        let faces: Vec<[u32; 3]> = faces.collect();
        let groups = material_groups(&self.materials, &self.types, &faces);
        let mut bytes = Vec::with_capacity(groups.iter().map(|(_, g)| g.len() * 4).sum());
        self.batches.clear();
        for (i, g) in groups {
            if !g.is_empty() {
                self.batches.push((i, bytes.len() as i32, g.len() as i32));
                for v in g {
                    bytes.extend_from_slice(&v.to_ne_bytes());
                }
            }
        }
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.elements));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
        }
    }
    // Keep samplers complete even in the depth prepass, where their branches are unused.
    pub unsafe fn bind_fallback(&self, gl: &glow::Context, program: glow::Program) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            for (unit, uniform) in [(0, "u_texture"), (1, "u_cap_texture")] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.white_texture));
                gl.uniform_1_i32(
                    gl.get_uniform_location(program, uniform).as_ref(),
                    unit as i32,
                );
            }
            gl.active_texture(glow::TEXTURE0);
        }
    }
    pub unsafe fn draw(&self, gl: &glow::Context, program: glow::Program) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            // Resolve uniform locations once per program. Full-detail mode draws
            // every tile x material each frame; querying the driver for ~13
            // locations per batch was a major per-frame stall.
            let uniforms = {
                let mut cache = self.uniforms.borrow_mut();
                if cache.as_ref().is_none_or(|(p, _)| *p != program) {
                    let get = |name: &str| gl.get_uniform_location(program, name);
                    *cache = Some((
                        program,
                        TerrainUniforms {
                            material: get("u_material"),
                            texture: get("u_texture"),
                            cap_texture: get("u_cap_texture"),
                            has_terrain_tex: get("u_has_terrain_tex"),
                            side_scale: get("u_side_scale"),
                            cap_scale: get("u_cap_scale"),
                            side_offset: get("u_side_offset"),
                            cap_offset: get("u_cap_offset"),
                            side_color: get("u_side_color"),
                            cap_color: get("u_cap_color"),
                            cap_edge: get("u_cap_edge"),
                            cap_params: get("u_cap_params"),
                            textured: get("u_textured"),
                        },
                    ));
                }
                cache.as_ref().unwrap().1.clone()
            };
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.elements));
            gl.uniform_1_f32(uniforms.textured.as_ref(), 2.);
            for &(i, start, count) in &self.batches {
                let m = &self.materials[i];
                gl.uniform_1_f32(uniforms.material.as_ref(), m.kind as f32);
                let (side_tex, cap_tex) = self
                    .material_textures
                    .get(i)
                    .copied()
                    .unwrap_or((None, None));
                for (unit, uniform, texture) in [
                    (0, &uniforms.texture, side_tex),
                    (1, &uniforms.cap_texture, cap_tex),
                ] {
                    gl.active_texture(glow::TEXTURE0 + unit);
                    gl.bind_texture(glow::TEXTURE_2D, texture.or(Some(self.white_texture)));
                    gl.uniform_1_i32(uniform.as_ref(), unit as i32);
                }
                gl.uniform_2_f32(
                    uniforms.has_terrain_tex.as_ref(),
                    side_tex.is_some() as u8 as f32,
                    cap_tex.is_some() as u8 as f32,
                );
                let (ss, so, sc) = side_params(m);
                let (cs, co, cc) = cap_params(m);
                for (u, v) in [
                    (&uniforms.side_scale, &ss),
                    (&uniforms.cap_scale, &cs),
                    (&uniforms.side_offset, &so),
                    (&uniforms.cap_offset, &co),
                ] {
                    gl.uniform_2_f32_slice(u.as_ref(), v);
                }
                for (u, v) in [(&uniforms.side_color, &sc), (&uniforms.cap_color, &cc)] {
                    gl.uniform_4_f32_slice(u.as_ref(), v);
                }
                gl.uniform_2_f32(
                    uniforms.cap_edge.as_ref(),
                    m.cap_threshold,
                    m.cap_border.max(0.001),
                );
                gl.uniform_3_f32(
                    uniforms.cap_params.as_ref(),
                    if m.cap.is_some() {
                        m.cap_angle.unwrap_or(-1.)
                    } else {
                        -2.
                    },
                    m.cap_border_offset,
                    m.blend_sharpness.max(0.01),
                );
                gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, start);
            }
            // Restore complete fallbacks instead of unbinding: later
            // draws with this program validate every sampler unit even
            // when their branch does not sample it.
            for unit in [1, 0] {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.white_texture));
            }
        }
    }
    /// (materials, textured materials, uploaded textures) for status lines.
    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.materials.len(),
            self.material_textures
                .iter()
                .filter(|(side, cap)| side.is_some() || cap.is_some())
                .count(),
            self.textures.len(),
        )
    }
    pub fn destroy(self, gl: &glow::Context) {
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.delete_buffer(self.elements);
            gl.delete_buffer(self.type_buffer);
            gl.delete_texture(self.white_texture);
            if !self.shared_textures {
                for (_, t) in self.textures {
                    gl.delete_texture(t);
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tile_manifest_snapshot_keeps_validation_without_reparsing() {
        let root = std::env::temp_dir().join(format!("atlas-tile-manifest-{}", std::process::id()));
        let dir = root.join("terrain-colours");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("types.bin"), [1, 2, 3]).unwrap();
        let entry = serde_json::json!({"key":"a","file":"types.bin","report":{"vertex_count":3,"index_count":3,"geometry_signature":"abc"}});
        let path = dir.join("material-sampling-index.json");
        std::fs::write(
            &path,
            serde_json::json!({"version":1,"tiles":[entry.clone()]}).to_string(),
        )
        .unwrap();
        let index = TileMaterials::open(&root).unwrap().unwrap();
        // The already-loaded snapshot must not touch the multi-MB manifest again.
        std::fs::write(&path, "not JSON").unwrap();
        assert_eq!(index.types("a", 3, 3, "abc").unwrap(), Some(vec![1, 2, 3]));
        assert!(index.types("a", 3, 3, "changed").is_err());
        assert!(index.types("a", 2, 3, "abc").is_err());
        assert!(index.types("missing", 3, 3, "abc").is_err());
        std::fs::write(
            &path,
            serde_json::json!({"version":1,"tiles":[entry.clone(),entry]}).to_string(),
        )
        .unwrap();
        assert!(TileMaterials::open(&root).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn loader_downscales_oversized_textures_instead_of_failing() {
        // A palette of full-size game albedos must not fail the whole load
        // (and silently leave the map untextured) over the decoding budget.
        let root = std::env::temp_dir().join(format!(
            "atlas-terrain-colours-downscale-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("terrain-colours")).unwrap();
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        std::fs::write(root.join("mesh3d/terrain.bin"), b"mesh one").unwrap();
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [1, 1, 1]).unwrap();
        image::RgbaImage::from_pixel(2048, 512, image::Rgba([200, 30, 30, 255]))
            .save(root.join("terrain-colours/albedo.png"))
            .unwrap();
        let index = serde_json::json!({"version":1,"vertex_count":3,"index_count":3,"geometry_signature":signature(b"mesh one"),"materials":[{"type":1,"main":"albedo.png"}]});
        std::fs::write(root.join("terrain-colours/index.json"), index.to_string()).unwrap();
        let data = load(&root, 3, 3).unwrap();
        assert_eq!(data.images.len(), 1);
        assert!(data.images[0].1.width() <= 1024);
        assert!(data.images[0].1.height() <= 1024);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn sanitise_repairs_zero_scales_and_black_texture_colours() {
        let mut materials: Vec<Material> = serde_json::from_value(serde_json::json!([
            {"type": 1, "main": "a.png", "side": "b.png", "cap": "c.png",
             "scale": [0.02, 0.02], "side_scale": [0.0, 0.0], "cap_scale": [0.0, 0.0],
             "color": [0.5, 0.5, 0.5, 1.0], "side_color": [0.0, 0.0, 0.0, 1.0],
             "cap_color": [0.0, 0.0, 0.0, 1.0]},
            {"type": 2, "main": "d.png", "scale": [0.0, 0.0],
             "color": [0.0, 0.0, 0.0, 1.0]},
            {"type": 0, "color": [0.0, 0.0, 0.0, 1.0]}
        ]))
        .unwrap();
        sanitise_materials(&mut materials);
        assert_eq!(materials[0].side_scale, [0.02, 0.02]);
        assert_eq!(materials[0].cap_scale, [0.02, 0.02]);
        assert_eq!(materials[0].side_color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(materials[0].cap_color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(materials[0].color, [0.5, 0.5, 0.5, 1.0]);
        assert_eq!(materials[1].scale, [0.1, 0.1]);
        assert_eq!(materials[1].color, [1.0, 1.0, 1.0, 1.0]);
        // Type zero is the unavailable-terrain placeholder; leave it alone.
        assert_eq!(materials[2].color, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn cap_only_material_uses_cap_texture_and_params_on_slopes() {
        // Regression: BZ-style cap-only materials rendered uniform
        // near-black on slopes because the side sample was untextured
        // white multiplied by the unused (black) main colour.
        let mut materials: Vec<Material> = serde_json::from_value(serde_json::json!([
            {"type": 7, "cap": "cap.png",
             "color": [0.0, 0.0, 0.0, 1.0], "side_color": [0.01, 0.01, 0.01, 1.0],
             "cap_color": [0.9, 0.8, 0.7, 1.0],
             "cap_scale": [0.05, 0.05], "cap_angle": 1.0}
        ]))
        .unwrap();
        let repairs = sanitise_materials(&mut materials);
        let m = &materials[0];
        assert_eq!(side_texture_name(m).map(String::as_str), Some("cap.png"));
        assert_eq!(cap_texture_name(m).map(String::as_str), Some("cap.png"));
        assert_eq!(side_params(m), cap_params(m));
        assert_eq!(side_params(m).2, [0.9, 0.8, 0.7, 1.0]);
        // Unused near-black colours are repaired too, in case another
        // fallback path reaches them.
        assert_eq!(m.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(m.side_color, [1.0, 1.0, 1.0, 1.0]);
        assert!(repairs.iter().any(|r| r.contains("side_color")));
    }
    #[test]
    fn sanitise_repairs_extreme_scales_and_cap_parameters() {
        let mut materials: Vec<Material> = serde_json::from_value(serde_json::json!([
            {"type": 3, "main": "a.png", "side": "b.png", "cap": "c.png",
             "scale": [0.04, 0.04], "side_scale": [0.0001, 50.0],
             "cap_scale": [-0.02, 0.02],
             "color": [-1.0, 0.5, 0.5, 1.0],
             "cap_angle": 45.0, "cap_border": 3.0, "cap_threshold": 5000.0,
             "cap_border_offset": 99.0, "blend_sharpness": -2.0},
            {"type": 4, "main": "d.png", "cap_angle": 0.0},
            {"type": 5, "main": "e.png", "color": [0.2, 0.1, 0.05, 1.0],
             "scale": [0.02, 0.02], "cap_angle": 1.5, "cap_border": 0.1,
             "blend_sharpness": 2.0},
            {"type": 6, "side": "f.png", "cap": "g.png",
             "cap_angle": 5.0, "cap_border": 1.0, "cap_threshold": 1.14,
             "cap_border_offset": -1.0, "blend_sharpness": 67.3}
        ]))
        .unwrap();
        sanitise_materials(&mut materials);
        // Degenerate side scale components fall back to the main scale;
        // a negative-but-plausible cap scale (mirrored tiling) is kept.
        assert_eq!(materials[0].side_scale, [0.04, 0.04]);
        assert_eq!(materials[0].cap_scale, [-0.02, 0.02]);
        assert_eq!(materials[0].color, [0.0, 0.5, 0.5, 1.0]);
        // Angle in degrees / zero angle: threshold transition instead.
        assert_eq!(materials[0].cap_angle, None);
        assert_eq!(materials[1].cap_angle, None);
        assert_eq!(materials[0].cap_border, 1.0);
        assert_eq!(materials[0].cap_threshold, 0.5);
        assert_eq!(materials[0].cap_border_offset, 2.0);
        assert_eq!(materials[0].blend_sharpness, 0.05);
        // Legitimate dark tint and parameters are untouched.
        assert_eq!(materials[2].color, [0.2, 0.1, 0.05, 1.0]);
        assert_eq!(materials[2].cap_angle, Some(1.5));
        // Authored high sharpness, wide cap border and a derived
        // threshold above 1 are legitimate game values, not degenerate
        // unused properties; clamping them softened the triplanar and
        // cap transitions the game authored.
        assert_eq!(materials[3].blend_sharpness, 67.3);
        assert_eq!(materials[3].cap_border, 1.0);
        assert_eq!(materials[3].cap_threshold, 1.14);
    }

    #[test]
    fn pure_unknown_faces_draw_neutral_but_mixed_faces_renormalize() {
        let materials: Vec<Material> = serde_json::from_value(serde_json::json!([
            {"type": 0, "color": [0.68, 0.78, 0.80, 1.0]},
            {"type": 5, "main": "a.png"}
        ]))
        .unwrap();
        // Vertices 0-2 unknown, 3-5 material 5, face 2 mixed.
        let types = [0u8, 0, 0, 5, 5, 0];
        let faces = [[0, 1, 2], [3, 4, 5]];
        let groups = material_groups(&materials, &types, &faces);
        assert_eq!(groups[0].1, vec![0, 1, 2]);
        assert_eq!(side_params(&materials[0]).2, [0.68, 0.78, 0.80, 1.0]);
        assert_eq!(groups[1].1, vec![3, 4, 5]);
        // Without a type-zero record, pure-unknown faces draw nothing
        // and the resolve pass supplies the neutral colour.
        let groups = material_groups(&materials[1..], &types, &faces);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].1, vec![3, 4, 5]);
    }
    #[test]
    fn available_requires_mesh_mapping_and_palette() {
        let root = std::env::temp_dir().join(format!(
            "atlas-terrain-colours-available-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("terrain-colours")).unwrap();
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        let index = serde_json::json!({"version":1,"vertex_count":3,"index_count":3,"geometry_signature":"x","materials":[{"type":1,"main":"albedo.png"}]});
        std::fs::write(root.join("terrain-colours/index.json"), index.to_string()).unwrap();
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [1, 1, 1]).unwrap();
        // No mesh, no palette image yet.
        assert!(!available(&root));
        std::fs::write(root.join("mesh3d/terrain.bin"), b"mesh").unwrap();
        assert!(!available(&root));
        std::fs::write(root.join("terrain-colours/albedo.png"), b"png").unwrap();
        assert!(available(&root));
        std::fs::remove_file(root.join("terrain-colours/albedo.png")).unwrap();
        assert!(!available(&root));
        std::fs::write(root.join("terrain-colours/albedo.png"), b"png").unwrap();
        assert!(available(&root));
        // Detail tiles without bindings are not available.
        std::fs::write(root.join("mesh3d/index.json"), "{}").unwrap();
        assert!(!available(&root));
        std::fs::write(
            root.join("terrain-colours/material-sampling-index.json"),
            serde_json::json!({"version":1,"tiles":[{}]}).to_string(),
        )
        .unwrap();
        assert!(available(&root));
        // A mapping for another mesh size is not available.
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [1, 1]).unwrap();
        assert!(!available(&root));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn fingerprint_is_standard_fnv1a() {
        assert_eq!(signature(b"hello"), "a430d84680aabd0b");
    }
    #[test]
    fn loader_rejects_geometry_from_another_mesh() {
        let root =
            std::env::temp_dir().join(format!("atlas-terrain-colours-{}", std::process::id()));
        std::fs::create_dir_all(root.join("terrain-colours")).unwrap();
        std::fs::create_dir_all(root.join("mesh3d")).unwrap();
        std::fs::write(root.join("mesh3d/terrain.bin"), b"mesh one").unwrap();
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [1, 1, 1]).unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 30, 30, 255]))
            .save(root.join("terrain-colours/albedo.png"))
            .unwrap();
        let index = serde_json::json!({"version":1,"vertex_count":3,"index_count":3,"geometry_signature":signature(b"mesh one"),"materials":[{"type":1,"main":"albedo.png","color":[0.2,0.3,0.4,1.0]}]});
        std::fs::write(root.join("terrain-colours/index.json"), index.to_string()).unwrap();
        assert!(load(&root, 3, 3).is_ok());
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [0, 0, 0]).unwrap();
        let index = serde_json::json!({"version":1,"vertex_count":3,"index_count":3,"geometry_signature":signature(b"mesh one"),"materials":[{"type":0,"main":"albedo.png","color":[0.2,0.3,0.4,1.0]}]});
        std::fs::write(root.join("terrain-colours/index.json"), index.to_string()).unwrap();
        assert!(
            load(&root, 3, 3)
                .err()
                .unwrap()
                .contains("no material data")
        );
        std::fs::write(root.join("terrain-colours/vertex-types.bin"), [1, 1, 1]).unwrap();
        let index = serde_json::json!({"version":1,"vertex_count":3,"index_count":3,"geometry_signature":signature(b"mesh one"),"materials":[{"type":1,"main":"albedo.png","color":[0.2,0.3,0.4,1.0]}]});
        std::fs::write(root.join("terrain-colours/index.json"), index.to_string()).unwrap();
        std::fs::write(root.join("mesh3d/terrain.bin"), b"mesh two").unwrap();
        assert!(load(&root, 3, 3).err().unwrap().contains("signature"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
