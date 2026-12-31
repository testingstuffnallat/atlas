//! Mesh decoding, terrain tiles and loading priorities.
use super::*;
pub(crate) struct Mesh {
    pub(crate) signature: String,
    pub(crate) original_indices: usize,
    pub(crate) vertices: Vec<u8>,
    pub(crate) indices: Vec<u8>,
    pub(crate) count: i32,
    pub(crate) bounds: [f32; 6],
}
pub(crate) fn read_mesh(path: &Path) -> Result<Mesh, String> {
    read_mesh_data(path, true)
}
// Authored material batches index the original face order, including two-sided faces.
pub(crate) fn read_authored_mesh(path: &Path) -> Result<Mesh, String> {
    read_mesh_data(path, false)
}
pub(crate) fn read_mesh_data(path: &Path, clean_terrain: bool) -> Result<Mesh, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > 400_000_040 {
        return Err("The 3D mesh exceeds the supported viewing budget.".into());
    }
    let data = if path.extension().is_some_and(|e| e == "z") {
        use std::io::Read;
        let decoder =
            flate2::read::ZlibDecoder::new(std::fs::File::open(path).map_err(|e| e.to_string())?);
        let mut bytes = Vec::new();
        decoder
            .take(128 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() > 128 * 1024 * 1024 {
            return Err("Detail tile exceeds its decode budget".into());
        }
        bytes
    } else {
        std::fs::read(path).map_err(|e| e.to_string())?
    };
    if data.len() < 40 || &data[..8] != b"ATLAS3D1" {
        return Err("Invalid 3D mesh. Import the 3D terrain again.".into());
    }
    let nv = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let ni = u32::from_le_bytes(data[12..16].try_into().unwrap()) as usize;
    if nv == 0
        || nv > 10_000_000
        || ni == 0
        || ni > 36_000_000
        || !ni.is_multiple_of(3)
        || data.len() != 40 + nv * 24 + ni * 4
    {
        return Err("Truncated or unsupported 3D terrain mesh.".into());
    }
    let mut bounds = [0.0; 6];
    for (i, v) in bounds.iter_mut().enumerate() {
        *v = f32::from_le_bytes(data[16 + 4 * i..20 + 4 * i].try_into().unwrap());
    }
    if bounds.iter().any(|v| !v.is_finite()) || (0..3).any(|i| bounds[i] > bounds[i + 3]) {
        return Err("Invalid 3D terrain bounds.".into());
    }
    let split = 40 + nv * 24;
    for v in data[40..split].as_chunks::<4>().0 {
        let f = f32::from_le_bytes(*v);
        if !f.is_finite() || f.abs() > 10000.0 {
            return Err("Invalid 3D terrain vertex.".into());
        }
    }
    for i in data[split..].as_chunks::<4>().0 {
        if u32::from_le_bytes(*i) as usize >= nv {
            return Err("Invalid 3D terrain face reference.".into());
        }
    }
    // OpenGL buffers use native-endian floats/indices; source files are always little-endian.
    let mut vertices = data[40..split].to_vec();
    let mut indices = Vec::with_capacity(data.len() - split);
    // Face dedupe runs over millions of faces per tile; SipHash dominated it.
    #[derive(Default)]
    struct FaceHasher(u64);
    impl std::hash::Hasher for FaceHasher {
        fn finish(&self) -> u64 {
            self.0
        }
        fn write(&mut self, bytes: &[u8]) {
            for chunk in bytes.as_chunks::<8>().0 {
                self.0 = (self.0 ^ u64::from_ne_bytes(*chunk)).wrapping_mul(0x9e3779b97f4a7c15);
                self.0 ^= self.0 >> 29;
            }
        }
        fn write_u32(&mut self, n: u32) {
            self.0 = (self.0 ^ n as u64).wrapping_mul(0x9e3779b97f4a7c15);
            self.0 ^= self.0 >> 29;
        }
    }
    let mut seen: std::collections::HashSet<[u32; 3], std::hash::BuildHasherDefault<FaceHasher>> =
        std::collections::HashSet::with_capacity_and_hasher(
            ni / 3,
            std::hash::BuildHasherDefault::default(),
        );
    for face in data[split..].as_chunks::<12>().0 {
        let mut ids = std::array::from_fn::<_, 3, _>(|i| {
            u32::from_le_bytes(face[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let mut key = ids;
        key.sort_unstable();
        if !clean_terrain || key[0] != key[1] && key[1] != key[2] && seen.insert(key) {
            let vertex = |id: u32, offset: usize| {
                std::array::from_fn(|j| {
                    f32::from_le_bytes(
                        data[40 + id as usize * 24 + offset + j * 4
                            ..44 + id as usize * 24 + offset + j * 4]
                            .try_into()
                            .unwrap(),
                    )
                })
            };
            let [a, b, c] = ids.map(|id| vertex(id, 0));
            let normal = ids.iter().fold([0.0; 3], |n, id| add(n, vertex(*id, 12)));
            // Clustering can fold a tiny face and reverse its winding. Orient the final face
            // against its smooth normal so back-face lighting cannot create dark slivers.
            if clean_terrain && dot(cross(sub(b, a), sub(c, a)), normal) < 0.0 {
                ids.swap(1, 2);
            }
            for id in ids {
                indices.extend_from_slice(&id.to_le_bytes());
            }
        }
    }
    let count = (indices.len() / 4) as i32;
    if cfg!(target_endian = "big") {
        for word in vertices
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .chain(indices.as_chunks_mut::<4>().0.iter_mut())
        {
            word.reverse();
        }
    }
    Ok(Mesh {
        signature: terrain_colours::signature(&data),
        original_indices: ni,
        vertices,
        indices,
        count,
        bounds,
    })
}

// Count of live tile decoder threads. Full-detail mode runs several in
// parallel; distance LOD runs one and must not compete with them.
pub(crate) static TILE_DECODING: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
pub(crate) struct TileDecodeGuard;
impl TileDecodeGuard {
    pub(crate) fn acquire() -> Self {
        TILE_DECODING.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }
}
impl Drop for TileDecodeGuard {
    fn drop(&mut self) {
        TILE_DECODING.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    }
}
/// Decoder threads for full-detail loading: enough to saturate storage and
/// zlib without starving the UI/render thread.
pub(crate) fn tile_decode_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .saturating_sub(2)
        .clamp(1, 6)
}
#[derive(Clone, serde::Deserialize)]
pub(crate) struct TileEntry {
    pub(crate) key: String,
    pub(crate) file: String,
    pub(crate) bounds: [f32; 6],
    pub(crate) vertices: usize,
    pub(crate) indices: usize,
    pub(crate) cell_metres: f32,
}
#[derive(serde::Deserialize)]
pub(crate) struct TileIndex {
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) tiles: Vec<TileEntry>,
}
impl TileEntry {
    /// Estimated GPU bytes: vertices 24 B + biome colours 12 B +
    /// material type 1 B, indices 4 B plus the material element
    /// buffer's 4 B. Untextured tiles retain less; the estimate is
    /// the textured upper bound budgets are planned against.
    pub(crate) fn estimated_bytes(&self) -> usize {
        self.vertices * 37 + self.indices * 8
    }
}
/// LOD budgets apply only to distance-based mode. Full detail must never silently
/// substitute the overview because a tile is distant or a world exceeds that budget.
pub(crate) fn wanted_detail_tiles(
    index: &[TileEntry],
    full_detail: bool,
    radius: f32,
    distance: impl Fn([f32; 6]) -> f32,
) -> Vec<&TileEntry> {
    // No radius cliff: zooming out past an arbitrary radius used to
    // drop every detail tile at once. The tile-count and byte
    // budgets taper the set instead, nearest first.
    let mut candidates: Vec<_> = index
        .iter()
        .filter(|t| full_detail || distance(t.bounds) < radius.max(80.))
        .collect();
    candidates.sort_by(|a, b| distance(a.bounds).total_cmp(&distance(b.bounds)));
    if full_detail {
        return candidates;
    }
    // Accumulate-if-fits: one oversized tile must not block every
    // smaller tile behind it.
    let mut budget = 0usize;
    let mut memory = 0usize;
    let mut wanted = Vec::new();
    for tile in candidates {
        if wanted.len() >= 24 {
            break;
        }
        if budget + tile.indices <= 9_000_000
            && memory + tile.estimated_bytes() <= 192 * 1024 * 1024
        {
            budget += tile.indices;
            memory += tile.estimated_bytes();
            wanted.push(tile);
        }
    }
    wanted
}
pub(crate) struct DetailGeometry {
    pub(crate) colours: Option<terrain_colours::Gpu>,
    pub(crate) key: String,
    pub(crate) bounds: [f32; 6],
    pub(crate) vao: glow::VertexArray,
    pub(crate) buffers: [glow::Buffer; 3],
    pub(crate) count: i32,
    pub(crate) bytes: usize,
}
impl DetailGeometry {
    pub(crate) fn new(
        gl: &glow::Context,
        entry: &TileEntry,
        mut mesh: Mesh,
        atlas: Option<&Atlas>,
        top_down: bool,
        types: Option<Vec<u8>>,
        palette: Option<&terrain_colours::Gpu>,
    ) -> Result<Self, String> {
        if let Some(a) = atlas {
            let visible: Vec<bool> = mesh
                .vertices
                .as_chunks::<24>()
                .0
                .iter()
                .map(|v| {
                    let p = std::array::from_fn(|i| {
                        f32::from_ne_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                    });
                    terrain_in_view(a, p) && (!top_down || top_down_in_view(a, p))
                })
                .collect();
            mesh.indices = mesh
                .indices
                .as_chunks::<12>()
                .0
                .iter()
                .filter(|f| {
                    f.as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|id| visible[u32::from_ne_bytes(**id) as usize])
                        .count()
                        >= 2
                })
                .flat_map(|f| f.iter().copied())
                .collect();
            mesh.count = (mesh.indices.len() / 4) as i32;
        }
        // Validate material bindings before creating GL objects, so
        // a missing material cannot leak a VAO and buffers.
        let types_len = types.as_ref().map_or(0, Vec::len);
        if let (Some(types), Some(palette)) = (&types, palette)
            && types
                .iter()
                .any(|t| !palette.materials.iter().any(|m| m.kind == *t))
        {
            return Err("Tile references missing material".into());
        }
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            let vao = gl.create_vertex_array()?;
            let buffers = [
                gl.create_buffer()?,
                gl.create_buffer()?,
                gl.create_buffer()?,
            ];
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[0]));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &mesh.vertices, glow::STATIC_DRAW);
            for (a, o) in [(0, 0), (1, 12)] {
                gl.enable_vertex_attrib_array(a);
                gl.vertex_attrib_pointer_f32(a, 3, glow::FLOAT, false, 24, o);
            }
            let mut colors = Vec::with_capacity(mesh.vertices.len() / 2);
            for v in mesh.vertices.as_chunks::<24>().0 {
                let p = std::array::from_fn(|i| {
                    f32::from_ne_bytes(v[i * 4..i * 4 + 4].try_into().unwrap())
                });
                for c in atlas
                    .filter(|a| a.grids_available)
                    .map(|a| biome_color(a, p))
                    .unwrap_or([0.65, 0.79, 0.82])
                {
                    colors.extend_from_slice(&c.to_ne_bytes());
                }
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffers[2]));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &colors, glow::STATIC_DRAW);
            gl.enable_vertex_attrib_array(2);
            gl.vertex_attrib_pointer_f32(2, 3, glow::FLOAT, false, 12, 0);
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(buffers[1]));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &mesh.indices, glow::STATIC_DRAW);
            let mut colours = if let (Some(types), Some(palette)) = (types, palette) {
                match terrain_colours::Gpu::shared(gl, palette, types) {
                    Ok(colours) => Some(colours),
                    Err(error) => {
                        gl.bind_vertex_array(None);
                        gl.delete_vertex_array(vao);
                        for buffer in buffers {
                            gl.delete_buffer(buffer);
                        }
                        return Err(error);
                    }
                }
            } else {
                None
            };
            if let Some(c) = &mut colours {
                c.update(
                    gl,
                    mesh.indices
                        .as_chunks::<4>()
                        .0
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .map(|f| std::array::from_fn(|i| u32::from_ne_bytes(f[i]))),
                );
            }
            gl.bind_vertex_array(None);
            let textured = colours.is_some();
            Ok(Self {
                colours,
                key: entry.key.clone(),
                bounds: mesh.bounds,
                vao,
                buffers,
                count: mesh.count,
                // Actual buffer bytes: vertices, biome colours and
                // indices as uploaded, plus the material type buffer
                // and its element buffer when textured. The old
                // formula counted index bytes four times over.
                bytes: mesh.vertices.len()
                    + colors.len()
                    + mesh.indices.len()
                    + if textured {
                        types_len + mesh.indices.len()
                    } else {
                        0
                    },
            })
        }
    }
    pub(crate) fn destroy(self, gl: &glow::Context) {
        if let Some(c) = self.colours {
            c.destroy(gl);
        }
        // SAFETY: called with a current GL context (egui_glow paint callback or test harness); handles are owned by this struct and slices are sized to the uploads/draws.
        unsafe {
            gl.delete_vertex_array(self.vao);
            for b in self.buffers {
                gl.delete_buffer(b);
            }
        }
    }
}

/// A continuously updated camera snapshot for the bounded fixed-detail worker.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct LoadPriority {
    pub(crate) focus: V3,
    pub(crate) radius: f32,
    pub(crate) top_down: bool,
    pub(crate) matrix: Option<[f32; 16]>,
}
impl LoadPriority {
    pub(crate) fn visible(&self, bounds: [f32; 6]) -> bool {
        if let Some(matrix) = self.matrix {
            let corners: [[f32; 4]; 8] = std::array::from_fn(|bits| {
                let p = [
                    bounds[if bits & 1 == 0 { 0 } else { 3 }],
                    bounds[if bits & 2 == 0 { 1 } else { 4 }],
                    bounds[if bits & 4 == 0 { 2 } else { 5 }],
                    1.,
                ];
                std::array::from_fn(|r| (0..4).map(|c| matrix[c * 4 + r] * p[c]).sum())
            });
            // Reject only boxes wholly beyond one frustum plane. Intersecting
            // chunks stay high priority even if their centres are off screen.
            for axis in 0..3 {
                for sign in [-1., 1.] {
                    if corners.iter().all(|p| sign * p[axis] > p[3] * 1.1) {
                        return false;
                    }
                }
            }
            true
        } else {
            let d = [0, 2]
                .iter()
                .map(|&i| (self.focus[i] - self.focus[i].clamp(bounds[i], bounds[i + 3])).powi(2))
                .sum::<f32>();
            d <= self.radius * self.radius
        }
    }
    pub(crate) fn rank(&self, bounds: [f32; 6]) -> (u8, u32) {
        let distance = (0..3)
            .map(|i| {
                let delta = self.focus[i] - self.focus[i].clamp(bounds[i], bounds[i + 3]);
                delta * delta * if self.top_down && i == 1 { 0.25 } else { 1. }
            })
            .sum::<f32>();
        // Positive float bits have numeric ordering, allowing cached sort keys.
        ((!self.visible(bounds)) as u8, distance.to_bits())
    }
}
pub(crate) type TerrainLoad = Result<terrain_colours::Data, String>;
pub(crate) type DetailLoad = (TileEntry, Result<(Mesh, Option<Vec<u8>>), String>);

pub(crate) fn read_detail(
    root: &Path,
    entry: &TileEntry,
) -> Result<(Mesh, Option<Vec<u8>>), String> {
    read_detail_for_export(root, entry, None, true)
}
pub(crate) fn read_detail_for_export(
    root: &Path,
    entry: &TileEntry,
    materials: Option<&terrain_colours::TileMaterials>,
    textured: bool,
) -> Result<(Mesh, Option<Vec<u8>>), String> {
    let path = root
        .join("mesh3d")
        .join(&entry.file)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let directory = root
        .join("mesh3d")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !path.starts_with(directory) {
        return Err("Tile outside profile directory".into());
    }
    let mut mesh = read_mesh(&path)?;
    if mesh.vertices.len() / 24 != entry.vertices
        || mesh.original_indices != entry.indices
        || !mesh
            .bounds
            .iter()
            .zip(entry.bounds)
            .all(|(a, b)| (*a - b).abs() < 0.1)
    {
        return Err("Tile does not match the selected map import".into());
    }
    let types = if !textured {
        None
    } else if let Some(index) = materials {
        index.types(&entry.key, entry.vertices, entry.indices, &mesh.signature)?
    } else {
        terrain_colours::load_tile_types(
            root,
            &entry.key,
            entry.vertices,
            entry.indices,
            &mesh.signature,
        )?
    };
    // Validate material bindings against the original bytes before transient welding.
    seams::weld(root, entry, &mut mesh)?;
    Ok((mesh, types))
}
