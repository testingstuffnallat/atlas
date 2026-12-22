//! Imported chunks are simplified independently. A shared clustering cell can
//! therefore have different centroids on opposite sides of a chunk boundary.
//! Recover a deterministic centroid/normal from the original neighbouring chunks,
//! irrespective of which chunks are currently resident or which one loaded first.
//! Vertex counts, ordering, material IDs and the stored import remain unchanged.
use super::{Mesh, TileEntry, TileIndex, read_mesh};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::{BufReader, Read},
    path::{Component, Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::SystemTime,
};

type Cell = [i32; 3];
type Vertex = [f32; 6];
type Boundary<V> = HashMap<Cell, V>;
const CACHE_BYTES: usize = 64 * 1024 * 1024;

fn coordinate(key: &str) -> Option<(Cell, f32)> {
    let (key, stride) = if let Some(v) = key.strip_prefix("batch-") {
        (v, crate::grids::BATCH_GRID_SIZE)
    } else {
        (key.strip_prefix("Chunk-")?, crate::grids::CHUNK_GRID_SIZE)
    };
    let values: Vec<_> = key
        .split('-')
        .map(str::parse::<i32>)
        .collect::<Result<_, _>>()
        .ok()?;
    (values.len() == 3).then(|| ([values[0], values[1], values[2]], stride))
}
fn vertex(bytes: &[u8]) -> Vertex {
    std::array::from_fn(|i| f32::from_ne_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()))
}
fn cell(v: [f32; 3], detail: f32) -> Cell {
    std::array::from_fn(|i| (v[i] / detail).floor() as i32)
}

struct Cache<V> {
    entries: HashMap<String, Arc<Boundary<V>>>,
    order: VecDeque<String>,
    bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}
impl<V> Default for Cache<V> {
    fn default() -> Self {
        Self::with_limits(64, CACHE_BYTES)
    }
}
impl<V> Cache<V> {
    fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_entries,
            max_bytes,
        }
    }
    fn set_limits(&mut self, max_entries: usize, max_bytes: usize) {
        self.max_entries = max_entries;
        self.max_bytes = max_bytes;
        self.evict();
    }
    fn evict(&mut self) {
        while self.bytes > self.max_bytes || self.entries.len() > self.max_entries {
            let Some(key) = self.order.pop_front() else {
                break;
            };
            if let Some(old) = self.entries.remove(&key) {
                self.bytes -= bytes(&old);
            }
        }
    }
}
fn bytes<V>(map: &Boundary<V>) -> usize {
    map.capacity() * 64
}
impl<V> Cache<V> {
    fn get(&mut self, key: &str) -> Option<Arc<Boundary<V>>> {
        let result = self.entries.get(key)?.clone();
        self.order.retain(|v| v != key);
        self.order.push_back(key.into());
        Some(result)
    }
    fn put(&mut self, key: &str, boundary: Boundary<V>) -> Arc<Boundary<V>> {
        let boundary = Arc::new(boundary);
        if let Some(old) = self.entries.insert(key.into(), boundary.clone()) {
            self.bytes -= bytes(&old);
        }
        self.bytes += bytes(&boundary);
        self.order.retain(|v| v != key);
        self.order.push_back(key.into());
        self.evict();
        boundary
    }
}
struct Source {
    root: PathBuf,
    origin: [f32; 3],
    stride: f32,
    entries: BTreeMap<Cell, TileEntry>,
    cache: Mutex<Cache<Vertex>>,
    // Position-only boundaries for mesh-depth rasterisation, kept
    // separate so a zero normal can never poison viewer welding.
    position_cache: Mutex<Cache<[f32; 3]>>,
    position_loads: AtomicUsize,
    position_hits: AtomicUsize,
}
impl Source {
    fn on_boundary(&self, coordinate: Cell, v: [f32; 3], detail: f32) -> bool {
        (0..3).any(|i| {
            let low = self.origin[i] + coordinate[i] as f32 * self.stride;
            let high = low + self.stride;
            // Include the game's smoothing halo and cells straddling the cut.
            (v[i] - low).abs().min((v[i] - high).abs()) <= detail * 2. + 4.
        })
    }
    fn boundary(&self, entry: &TileEntry, mesh: &Mesh) -> Boundary<Vertex> {
        let coordinate = coordinate(&entry.key).unwrap().0;
        mesh.vertices
            .as_chunks::<24>()
            .0
            .iter()
            .filter_map(|b| {
                let v = vertex(b);
                self.on_boundary(coordinate, [v[0], v[1], v[2]], entry.cell_metres)
                    .then_some((cell([v[0], v[1], v[2]], entry.cell_metres), v))
            })
            .collect()
    }
    fn boundary_positions(&self, entry: &TileEntry, positions: &[[f32; 3]]) -> Boundary<[f32; 3]> {
        let coordinate = coordinate(&entry.key).unwrap().0;
        positions
            .iter()
            .filter_map(|v| {
                self.on_boundary(coordinate, *v, entry.cell_metres)
                    .then_some((cell(*v, entry.cell_metres), *v))
            })
            .collect()
    }
    /// Neighbours in global coordinate order, so the canonical
    /// result is identical whichever side loads first, corners
    /// included. Shared by viewer and position-only welding.
    fn neighbours<'a>(&'a self, entry: &TileEntry) -> Vec<&'a TileEntry> {
        let own = coordinate(&entry.key).unwrap().0;
        let detail = entry.cell_metres;
        let mut found = Vec::new();
        for x in own[0] - 1..=own[0] + 1 {
            for y in own[1] - 1..=own[1] + 1 {
                for z in own[2] - 1..=own[2] + 1 {
                    let Some(neighbour) = self.entries.get(&[x, y, z]) else {
                        continue;
                    };
                    if (neighbour.cell_metres - detail).abs() > 0.00001 {
                        continue;
                    }
                    if !(0..3).all(|i| {
                        entry.bounds[i] <= neighbour.bounds[i + 3] + detail + 0.01
                            && neighbour.bounds[i] <= entry.bounds[i + 3] + detail + 0.01
                    }) {
                        continue;
                    }
                    found.push(neighbour);
                }
            }
        }
        found
    }
    fn neighbour_path(&self, entry: &TileEntry) -> Result<PathBuf, String> {
        let directory = self
            .root
            .join("mesh3d")
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let path = directory
            .join(&entry.file)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if !path.starts_with(directory) {
            return Err("Neighbour mesh escapes its import".into());
        }
        Ok(path)
    }
    fn load(&self, entry: &TileEntry) -> Result<Arc<Boundary<Vertex>>, String> {
        if let Some(found) = self.cache.lock().unwrap().get(&entry.key) {
            return Ok(found);
        }
        let mesh = read_mesh(&self.neighbour_path(entry)?)?;
        if mesh.vertices.len() / 24 != entry.vertices || mesh.original_indices != entry.indices {
            return Err("Neighbour mesh does not match its index".into());
        }
        let boundary = self.boundary(entry, &mesh);
        Ok(self.cache.lock().unwrap().put(&entry.key, boundary))
    }
    fn load_positions(&self, entry: &TileEntry) -> Result<Arc<Boundary<[f32; 3]>>, String> {
        if let Some(found) = self.position_cache.lock().unwrap().get(&entry.key) {
            self.position_hits.fetch_add(1, Ordering::Relaxed);
            return Ok(found);
        }
        self.position_loads.fetch_add(1, Ordering::Relaxed);
        let positions = read_positions(&self.neighbour_path(entry)?, entry.vertices)?;
        let boundary = self.boundary_positions(entry, &positions);
        Ok(self
            .position_cache
            .lock()
            .unwrap()
            .put(&entry.key, boundary))
    }
    fn weld(&self, entry: &TileEntry, mesh: &mut Mesh) -> Result<usize, String> {
        let own = coordinate(&entry.key).unwrap().0;
        let detail = entry.cell_metres;
        let boundary = self.boundary(entry, mesh);
        if boundary.is_empty() {
            return Ok(0);
        }
        let mut sums: HashMap<Cell, ([f64; 6], usize)> =
            boundary.keys().map(|k| (*k, ([0.; 6], 0))).collect();
        self.cache.lock().unwrap().put(&entry.key, boundary);
        for neighbour in self.neighbours(entry) {
            let vertices = self.load(neighbour)?;
            for (key, (sum, count)) in &mut sums {
                if let Some(v) = vertices.get(key) {
                    for i in 0..6 {
                        sum[i] += v[i] as f64;
                    }
                    *count += 1;
                }
            }
        }
        let mut changed = 0;
        for b in mesh.vertices.as_chunks_mut::<24>().0 {
            let v = vertex(b);
            if !self.on_boundary(own, [v[0], v[1], v[2]], detail) {
                continue;
            }
            let Some((sum, count)) = sums.get(&cell([v[0], v[1], v[2]], detail)) else {
                continue;
            };
            if *count < 2 {
                continue;
            }
            let length = (sum[3] * sum[3] + sum[4] * sum[4] + sum[5] * sum[5]).sqrt();
            for i in 0..6 {
                let value = if i < 3 {
                    sum[i] / (*count as f64)
                } else if length > 1e-9 {
                    sum[i] / length
                } else {
                    v[i] as f64
                } as f32;
                b[i * 4..i * 4 + 4].copy_from_slice(&value.to_ne_bytes());
                if i < 3 {
                    mesh.bounds[i] = mesh.bounds[i].min(value);
                    mesh.bounds[i + 3] = mesh.bounds[i + 3].max(value);
                }
            }
            changed += 1;
        }
        // Preserve winding after moving a small boundary triangle. The signature
        // continues to identify the validated original stream, not transient data.
        for face in mesh.indices.as_chunks_mut::<12>().0 {
            let ids: [usize; 3] = std::array::from_fn(|i| {
                u32::from_ne_bytes(face[i * 4..i * 4 + 4].try_into().unwrap()) as usize
            });
            let v: [Vertex; 3] = ids.map(|i| vertex(&mesh.vertices[i * 24..i * 24 + 24]));
            let a = std::array::from_fn(|i| v[1][i] - v[0][i]);
            let b = std::array::from_fn(|i| v[2][i] - v[0][i]);
            let n = super::cross(a, b);
            if (0..3)
                .map(|i| n[i] * (v[0][i + 3] + v[1][i + 3] + v[2][i + 3]))
                .sum::<f32>()
                < 0.
            {
                for i in 0..4 {
                    face.swap(4 + i, 8 + i);
                }
            }
        }
        Ok(changed)
    }
}
struct Slot {
    root: PathBuf,
    modified: Option<SystemTime>,
    length: u64,
    source: Arc<Source>,
}
fn source(root: &Path) -> Result<Option<Arc<Source>>, String> {
    static SOURCES: OnceLock<Mutex<VecDeque<Slot>>> = OnceLock::new();
    let slots = SOURCES.get_or_init(Default::default);
    let index = root.join("mesh3d/index.json");
    let Ok(meta) = index.metadata() else {
        return Ok(None);
    };
    let modified = meta.modified().ok();
    let length = meta.len();
    if let Some(slot) = slots
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.root == root && s.modified == modified && s.length == length)
    {
        return Ok(Some(slot.source.clone()));
    }
    if length > 64 * 1024 * 1024 {
        return Err("Oversized seam index".into());
    }
    let index: TileIndex = serde_json::from_reader(BufReader::new(
        std::fs::File::open(index).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    let mut entries = BTreeMap::new();
    let mut stride = 0.;
    for entry in index.tiles {
        if let Some((key, spacing)) = coordinate(&entry.key) {
            if !Path::new(&entry.file)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err("Invalid seam mesh path".into());
            }
            if stride != 0. && stride != spacing {
                return Err("Mixed terrain sources in one import".into());
            }
            stride = spacing;
            entries.insert(key, entry);
        }
    }
    if entries.is_empty() {
        return Ok(None);
    }
    #[derive(serde::Deserialize)]
    struct Metadata {
        origin: [f32; 3],
    }
    let metadata: Metadata = serde_json::from_reader(BufReader::new(
        std::fs::File::open(root.join("metadata.json"))
            .map_err(|e| e.to_string())?
            .take(64 * 1024 * 1024),
    ))
    .map_err(|e| e.to_string())?;
    let source = Arc::new(Source {
        root: root.into(),
        origin: metadata.origin,
        stride,
        entries,
        cache: Mutex::new(Cache::default()),
        position_cache: Mutex::new(Cache::default()),
        position_loads: AtomicUsize::new(0),
        position_hits: AtomicUsize::new(0),
    });
    let mut slots = slots.lock().unwrap();
    slots.retain(|s| s.root != root);
    slots.push_back(Slot {
        root: root.into(),
        modified,
        length,
        source: source.clone(),
    });
    while slots.len() > 2 {
        slots.pop_front();
    }
    Ok(Some(source))
}
/// Position-only ATLAS3D1 reader for mesh-depth rasterisation.
/// Stops after the vertex records: no normals are kept, no face
/// dedupe or signature runs, and the index stream is never read,
/// so welding thousands of tiles does not repeat viewer loading.
fn read_positions(path: &Path, expected_vertices: usize) -> Result<Vec<[f32; 3]>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader: Box<dyn Read> = if path.extension().is_some_and(|e| e == "z") {
        Box::new(flate2::read::ZlibDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut header = [0u8; 40];
    reader
        .read_exact(&mut header)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if &header[..8] != b"ATLAS3D1" {
        return Err(format!("{}: not an ATLAS3D1 mesh", path.display()));
    }
    let nv = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    let ni = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    if nv == 0
        || nv > 10_000_000
        || nv != expected_vertices
        || ni == 0
        || ni > 36_000_000
        || !ni.is_multiple_of(3)
    {
        return Err(format!(
            "{}: neighbour mesh does not match its index",
            path.display()
        ));
    }
    let mut positions = vec![[0f32; 3]; nv];
    let mut chunk = vec![0u8; 24 * 8192];
    let mut done = 0usize;
    while done < nv {
        let want = (nv - done).min(8192);
        reader
            .read_exact(&mut chunk[..want * 24])
            .map_err(|e| format!("{}: {e}", path.display()))?;
        for (record, position) in chunk[..want * 24]
            .as_chunks::<24>()
            .0
            .iter()
            .zip(&mut positions[done..done + want])
        {
            for axis in 0..3 {
                let value = f32::from_le_bytes(record[axis * 4..axis * 4 + 4].try_into().unwrap());
                if !value.is_finite() || value.abs() > 10000.0 {
                    return Err(format!("{}: invalid terrain vertex", path.display()));
                }
                position[axis] = value;
            }
        }
        done += want;
    }
    Ok(positions)
}

/// Welds one detail tile's boundary vertex positions to the same
/// canonical centroids the 3D viewer uses. The mesh-depth
/// prototype originally rasterised raw independently clustered
/// tiles, and the rerun showed faint regular lines at the 160 m
/// source-batch boundaries: shared clustering cells had different
/// centroids on each side, cracking the surface along the cut.
pub(crate) struct BoundaryWelder {
    source: Arc<Source>,
    entry: TileEntry,
    canonical: HashMap<Cell, [f32; 3]>,
}

/// Tile coordinate from a batch or chunk key, for ordering tiles
/// so neighbours are processed close together.
pub(crate) fn tile_coordinate(key: &str) -> Option<[i32; 3]> {
    coordinate(key).map(|(cell, _)| cell)
}

impl BoundaryWelder {
    /// `cache_bytes` bounds the shared position-boundary cache.
    /// The viewer cache stays at 64 tiles, but mesh-depth walks
    /// every tile: with only 64 resident boundaries the neighbour
    /// working set (several hundred tiles) thrashes and each
    /// neighbour's vertex stream is decoded many times over,
    /// which cost about 45 extra seconds on the real 2,325-tile
    /// import. A synthetic 2,392-tile grid with the same
    /// neighbour pattern loads boundaries 17,420 times at 64
    /// entries against 2,392 at 512.
    pub(crate) fn new(
        root: &Path,
        entry: &TileEntry,
        cache_bytes: usize,
    ) -> Result<Option<Self>, String> {
        if coordinate(&entry.key).is_none() {
            return Ok(None);
        }
        Ok(source(root)?.map(|source| {
            let max_entries = (cache_bytes / (256 * 1024)).clamp(64, 1024);
            source
                .position_cache
                .lock()
                .unwrap()
                .set_limits(max_entries, cache_bytes);
            Self {
                source,
                entry: entry.clone(),
                canonical: HashMap::new(),
            }
        }))
    }

    /// Boundary cache loads and hits for this import, so a rerun
    /// can prove neighbours are no longer decoded repeatedly.
    pub(crate) fn cache_stats(root: &Path) -> Option<(usize, usize)> {
        source(root).ok().flatten().map(|source| {
            (
                source.position_loads.load(Ordering::Relaxed),
                source.position_hits.load(Ordering::Relaxed),
            )
        })
    }

    /// Compute canonical positions from this tile's boundary
    /// vertices and its neighbours'. Call once per tile, before
    /// `weld`.
    pub(crate) fn prepare(&mut self, positions: &[[f32; 3]]) -> Result<(), String> {
        let boundary = self.source.boundary_positions(&self.entry, positions);
        self.canonical.clear();
        if boundary.is_empty() {
            return Ok(());
        }
        let mut sums: HashMap<Cell, ([f64; 3], usize)> =
            boundary.keys().map(|k| (*k, ([0.; 3], 0))).collect();
        self.source
            .position_cache
            .lock()
            .unwrap()
            .put(&self.entry.key, boundary);
        for neighbour in self.source.neighbours(&self.entry) {
            let vertices = self.source.load_positions(neighbour)?;
            for (key, (sum, count)) in &mut sums {
                if let Some(v) = vertices.get(key) {
                    for i in 0..3 {
                        sum[i] += v[i] as f64;
                    }
                    *count += 1;
                }
            }
        }
        self.canonical = sums
            .into_iter()
            .filter(|(_, (_, count))| *count >= 2)
            .map(|(key, (sum, count))| {
                (key, std::array::from_fn(|i| (sum[i] / count as f64) as f32))
            })
            .collect();
        Ok(())
    }

    /// Replace boundary positions with their canonical centroids.
    /// Interior vertices are untouched. Returns how many changed.
    pub(crate) fn weld(&self, positions: &mut [[f32; 3]]) -> usize {
        let own = coordinate(&self.entry.key).unwrap().0;
        let detail = self.entry.cell_metres;
        let mut changed = 0;
        for position in positions {
            if !self.source.on_boundary(own, *position, detail) {
                continue;
            }
            if let Some(canonical) = self.canonical.get(&cell(*position, detail))
                && *canonical != *position
            {
                *position = *canonical;
                changed += 1;
            }
        }
        changed
    }
}

pub(super) fn weld(root: &Path, entry: &TileEntry, mesh: &mut Mesh) -> Result<usize, String> {
    if coordinate(&entry.key).is_none() {
        return Ok(0);
    }
    if let Some(source) = source(root)? {
        source.weld(entry, mesh)
    } else {
        Ok(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_welding_is_deterministic_and_preserves_interior() {
        let entry = |x, point: Vertex| TileEntry {
            key: format!("batch-{x}-0-0"),
            file: format!("{x}.z"),
            bounds: [point[0], point[1], point[2], point[0], point[1], point[2]],
            vertices: 2,
            indices: 0,
            cell_metres: 1.,
        };
        let va = [160.1, 20.2, 20.3, 0., 1., 0.];
        let vb = [160.8, 20.6, 20.7, 0., 0.8, 0.6];
        let a = entry(0, va);
        let b = entry(1, vb);
        let mesh = |v: Vertex, interior: Vertex| Mesh {
            signature: "original".into(),
            original_indices: 0,
            vertices: [v, interior]
                .into_iter()
                .flatten()
                .flat_map(f32::to_ne_bytes)
                .collect(),
            indices: vec![],
            count: 0,
            bounds: a.bounds,
        };
        let interior = [80., 80., 80., 0., 1., 0.];
        let mut ma = mesh(va, interior);
        let mut mb = mesh(vb, interior);
        let source = Source {
            root: PathBuf::new(),
            origin: [0.; 3],
            stride: 160.,
            entries: BTreeMap::from([([0, 0, 0], a.clone()), ([1, 0, 0], b.clone())]),
            cache: Mutex::new(Cache::default()),
            position_cache: Mutex::new(Cache::default()),
            position_loads: AtomicUsize::new(0),
            position_hits: AtomicUsize::new(0),
        };
        source
            .cache
            .lock()
            .unwrap()
            .put(&a.key, source.boundary(&a, &ma));
        source
            .cache
            .lock()
            .unwrap()
            .put(&b.key, source.boundary(&b, &mb));
        assert_eq!(source.weld(&a, &mut ma).unwrap(), 1);
        assert_eq!(source.weld(&b, &mut mb).unwrap(), 1);
        assert_eq!(&ma.vertices[..24], &mb.vertices[..24]);
        assert_eq!(vertex(&ma.vertices[24..]), interior);
        assert_eq!(ma.signature, "original");
    }

    #[test]
    fn position_welding_matches_across_tiles_and_preserves_interior() {
        // The mesh-depth path: two adjacent tiles whose shared
        // clustering cell has different centroids must rasterise
        // from one canonical position, or the surface cracks along
        // the 160 m batch boundary.
        let entry = |x, point: [f32; 3]| TileEntry {
            key: format!("batch-{x}-0-0"),
            file: format!("{x}.z"),
            bounds: [point[0], point[1], point[2], point[0], point[1], point[2]],
            vertices: 2,
            indices: 0,
            cell_metres: 1.,
        };
        let va = [160.1, -20.2, 20.3];
        let vb = [160.8, -20.6, 20.7];
        let interior = [80., -80., 80.];
        let a = entry(0, va);
        let b = entry(1, vb);
        let source = Arc::new(Source {
            root: PathBuf::new(),
            origin: [0.; 3],
            stride: 160.,
            entries: BTreeMap::from([([0, 0, 0], a.clone()), ([1, 0, 0], b.clone())]),
            cache: Mutex::new(Cache::default()),
            position_cache: Mutex::new(Cache::default()),
            position_loads: AtomicUsize::new(0),
            position_hits: AtomicUsize::new(0),
        });
        let mut pa = vec![va, interior];
        let mut pb = vec![vb, interior];
        source
            .position_cache
            .lock()
            .unwrap()
            .put(&a.key, source.boundary_positions(&a, &pa));
        source
            .position_cache
            .lock()
            .unwrap()
            .put(&b.key, source.boundary_positions(&b, &pb));
        let mut welder_a = BoundaryWelder {
            source: source.clone(),
            entry: a,
            canonical: HashMap::new(),
        };
        let mut welder_b = BoundaryWelder {
            source,
            entry: b,
            canonical: HashMap::new(),
        };
        welder_a.prepare(&pa).unwrap();
        welder_b.prepare(&pb).unwrap();
        assert_eq!(welder_a.weld(&mut pa), 1);
        assert_eq!(welder_b.weld(&mut pb), 1);
        assert_eq!(pa[0], pb[0], "shared cell welds to one position");
        assert_eq!(pa[1], interior);
        assert_eq!(pb[1], interior);
    }

    #[test]
    fn position_cache_retains_neighbour_working_set() {
        // Mesh-depth walks every tile; a 64-entry cache thrashes
        // because each tile's neighbours span several hundred
        // tiles, decoding neighbour vertex streams repeatedly.
        let mut cache: Cache<[f32; 3]> = Cache::with_limits(1024, 256 * 1024 * 1024);
        for i in 0..512 {
            cache.put(
                &format!("batch-{i}-0-0"),
                HashMap::from([([i, 0, 0], [i as f32, 0., 0.])]),
            );
        }
        assert!(
            cache.get("batch-0-0-0").is_some(),
            "oldest neighbour retained"
        );
        assert_eq!(cache.entries.len(), 512);
        // A smaller memory budget still bounds the cache.
        cache.set_limits(64, CACHE_BYTES);
        assert!(cache.entries.len() <= 64);
    }

    /// Exercise the actual independently simplified sections without changing imports.
    #[test]
    #[ignore = "requires a local Full Mesh import in ATLAS_SEAM_DATA"]
    fn imported_neighbours_share_boundary_positions() {
        let root = PathBuf::from(std::env::var_os("ATLAS_SEAM_DATA").unwrap());
        let source = source(&root).unwrap().unwrap();
        let a = source.entries.get(&[13, 18, 13]).unwrap();
        let b = source.entries.get(&[14, 18, 13]).unwrap();
        let mut ma = read_mesh(&root.join("mesh3d").join(&a.file)).unwrap();
        let mut mb = read_mesh(&root.join("mesh3d").join(&b.file)).unwrap();
        let original_a = source.boundary(a, &ma);
        let original_b = source.boundary(b, &mb);
        let shared: Vec<_> = original_a
            .keys()
            .filter(|k| original_b.contains_key(*k))
            .copied()
            .collect();
        assert!(shared.len() > 100);
        let gap = |a: Vertex, b: Vertex| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
        let before = shared
            .iter()
            .map(|k| gap(original_a[k], original_b[k]))
            .fold(0f32, f32::max);
        let signatures = (ma.signature.clone(), mb.signature.clone());
        let lengths = (
            ma.vertices.len(),
            ma.indices.len(),
            mb.vertices.len(),
            mb.indices.len(),
        );
        source.weld(a, &mut ma).unwrap();
        source.weld(b, &mut mb).unwrap();
        let corrected_a = source.boundary(a, &ma);
        let corrected_b = source.boundary(b, &mb);
        let after = shared
            .iter()
            .map(|k| gap(corrected_a[k], corrected_b[k]))
            .fold(0f32, f32::max);
        eprintln!(
            "{} shared cells: maximum crack {before:.6} m -> {after:.6} m",
            shared.len()
        );
        assert!(before > 0.5);
        assert!(after < 0.00001);
        for k in shared {
            assert_eq!(corrected_a[&k], corrected_b[&k]);
        }
        assert_eq!(signatures, (ma.signature, mb.signature));
        assert_eq!(
            lengths,
            (
                ma.vertices.len(),
                ma.indices.len(),
                mb.vertices.len(),
                mb.indices.len()
            )
        );
    }
}
