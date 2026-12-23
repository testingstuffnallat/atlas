//! Topology-aware vector reconstruction of the surface biome raster.
//!
//! The imported surface grid labels every raster cell with one biome.
//! This module rebuilds that labelling as polygons instead of pixels:
//!
//! - Every boundary between two labels (or between a label and
//!   `REGION_NONE` / the raster edge) becomes one shared branch in a
//!   planar boundary graph. A branch is smoothed exactly once, so the
//!   two faces on either side, the drawn border and the highlight all
//!   use the identical polyline. There are no independently traced
//!   per-biome outlines that could gap or overlap at a junction.
//! - Vertices where the boundary degree is not two (T-junctions,
//!   four-way checkerboard junctions, higher meetings) and every
//!   raster-perimeter vertex are anchors: smoothing never moves them,
//!   so every branch still meets at the one shared junction point.
//! - A boundary segment beside a one-cell-thick strip of either label
//!   is "thin". Thin branches (one-cell peninsulas, islands and
//!   corridors) are smoothed with a much smaller cut and a much
//!   smaller deviation cap, and vertices where thin meets non-thin
//!   become anchors, so a thin feature cannot be smoothed away or
//!   crossed by the boundary on its other side.
//! - Faces are traced from directed cell edges (region always on the
//!   left), which yields outer rings counter-clockwise and hole rings
//!   clockwise in raster coordinates. Each ring is assembled by
//!   substituting the smoothed branch polylines for the raw unit
//!   edges, then triangulated once (holes bridged, ear clipping) and
//!   cached. Rendering transforms the cached triangles; it never
//!   re-triangulates per frame.
//! - Point lookup in Biome Mesh mode is polygon membership in these
//!   same faces, so hover and click agree with the drawn fill even
//!   where smoothing moved the boundary across a raster cell corner.
//!   A point exactly on a shared boundary belongs to the lowest
//!   region index among the faces containing it.
//!
//! Coordinates are raster coordinates throughout: cell `(x, y)` spans
//! `[x, x + 1] x [y, y + 1]`, matching `maps::contour_world`. No
//! reimport is involved; the mesh is derived from the regions already
//! loaded for the surface layer. Other layers, the web map, the 3D
//! map and exports do not use this reconstruction yet.
use atlas_core::REGION_NONE;
use std::collections::{BTreeMap, HashMap, VecDeque};

type Point = [f32; 2];

/// Deviation cap, in raster cells, between a smoothed branch and the
/// raw staircase it replaces. Below half a cell, so a smoothed branch
/// cannot cross the parallel boundary one cell away on the other
/// side of a one-cell feature.
const MAX_DEVIATION: f32 = 0.42;
/// Deviation cap beside a one-cell-thick strip.
const THIN_MAX_DEVIATION: f32 = 0.20;
/// Chaikin cut fraction for a normal branch.
const CUT: f32 = 0.25;
/// Chaikin cut fraction for a thin branch.
const THIN_CUT: f32 = 0.12;

/// One connected face of one region: an outer ring, its hole rings,
/// and a cached triangulation of the ring set.
#[derive(Clone, Debug)]
pub(crate) struct Face {
    pub(crate) region: u16,
    /// Outer rings. A face that touches itself at a junction point
    /// (a pinch) is stored as one simple ring per lobe, so lookup
    /// and triangulation never see a self-touching ring.
    pub(crate) outers: Vec<Vec<Point>>,
    pub(crate) holes: Vec<Vec<Point>>,
    /// Triangulation vertices (outer ring, hole rings and bridge
    /// duplicates) in raster coordinates.
    pub(crate) points: Vec<Point>,
    pub(crate) triangles: Vec<[u32; 3]>,
    /// Raw raster cells in this face, before smoothing. Read by
    /// tests and kept for area reporting; counts shown in the app
    /// still come from the raster.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) cells: usize,
    pub(crate) bounds: [f32; 4],
}

impl Face {
    /// Signed area of the smoothed rings (outer minus holes).
    #[cfg(test)]
    pub(crate) fn area(&self) -> f64 {
        self.outers
            .iter()
            .map(|outer| ring_area(outer))
            .sum::<f64>()
            + self.holes.iter().map(|hole| ring_area(hole)).sum::<f64>()
    }
    /// Area covered by the cached triangles.
    #[cfg(test)]
    pub(crate) fn triangle_area(&self) -> f64 {
        self.triangles
            .iter()
            .map(|triangle| {
                let [a, b, c] = triangle.map(|index| self.points[index as usize]);
                cross(sub(b, a), sub(c, a)).abs() / 2.0
            })
            .sum()
    }
    fn contains(&self, point: Point) -> bool {
        if point[0] < self.bounds[0]
            || point[1] < self.bounds[1]
            || point[0] > self.bounds[2]
            || point[1] > self.bounds[3]
        {
            return false;
        }
        self.outers.iter().any(|outer| ring_contains(outer, point))
            && !self
                .holes
                .iter()
                .any(|hole| ring_contains_strict(hole, point))
    }
}

/// The reconstructed surface biome mesh for one imported grid.
#[derive(Clone, Debug)]
pub(crate) struct BiomeMesh {
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) faces: Vec<Face>,
    /// Smoothed border segments, raster coordinates, excluding the
    /// raster perimeter (matching the existing contour borders).
    pub(crate) borders: Vec<[Point; 2]>,
    /// True when a face could not be triangulated to its ring area
    /// even from the raw staircase, so its fill may be incomplete.
    /// The caller surfaces this instead of hiding it.
    pub(crate) degraded: bool,
}

impl BiomeMesh {
    /// Build from the loaded surface regions. Returns `None` only
    /// for a grid that does not match its dimensions.
    pub(crate) fn build(regions: &[u16], width: usize, height: usize) -> Option<Self> {
        if width == 0 || height == 0 || regions.len() != width.checked_mul(height)? {
            return None;
        }
        let graph = BoundaryGraph::new(regions, width, height);
        let branches = graph.branches();
        let borders = branches
            .iter()
            .filter(|branch| !branch.perimeter)
            .flat_map(|branch| {
                let count = if branch.closed {
                    branch.smoothed.len()
                } else {
                    branch.smoothed.len().saturating_sub(1)
                };
                (0..count).map(move |i| {
                    [
                        branch.smoothed[i],
                        branch.smoothed[(i + 1) % branch.smoothed.len()],
                    ]
                })
            })
            .collect();
        let (faces, degraded) = graph.faces(&branches);
        Some(Self {
            width,
            height,
            faces,
            borders,
            degraded,
        })
    }

    /// Polygon-membership lookup in raster coordinates. A point on a
    /// shared boundary resolves to the lowest region index among the
    /// containing faces; a point inside `REGION_NONE` or outside the
    /// raster resolves to `None`.
    pub(crate) fn region_at(&self, point: Point) -> Option<usize> {
        if !point[0].is_finite() || !point[1].is_finite() {
            return None;
        }
        self.faces
            .iter()
            .filter(|face| face.contains(point))
            .map(|face| face.region as usize)
            .min()
    }

    pub(crate) fn estimated_bytes(&self) -> usize {
        let faces: usize = self
            .faces
            .iter()
            .map(|face| {
                (face.outers.iter().map(Vec::capacity).sum::<usize>()
                    + face.holes.iter().map(Vec::capacity).sum::<usize>()
                    + face.points.capacity())
                    * std::mem::size_of::<Point>()
                    + face.triangles.capacity() * std::mem::size_of::<[u32; 3]>()
            })
            .sum();
        faces + self.borders.capacity() * std::mem::size_of::<[Point; 2]>()
    }
}

fn sub(a: Point, b: Point) -> [f64; 2] {
    [a[0] as f64 - b[0] as f64, a[1] as f64 - b[1] as f64]
}
fn cross(a: [f64; 2], b: [f64; 2]) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn ring_area(ring: &[Point]) -> f64 {
    let mut area = 0.0;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        area += a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64;
    }
    area / 2.0
}
fn point_segment_distance(point: Point, a: Point, b: Point) -> f64 {
    let vx = b[0] as f64 - a[0] as f64;
    let vy = b[1] as f64 - a[1] as f64;
    let length_sq = vx * vx + vy * vy;
    let t = if length_sq == 0.0 {
        0.0
    } else {
        (((point[0] as f64 - a[0] as f64) * vx + (point[1] as f64 - a[1] as f64) * vy) / length_sq)
            .clamp(0.0, 1.0)
    };
    let dx = point[0] as f64 - (a[0] as f64 + vx * t);
    let dy = point[1] as f64 - (a[1] as f64 + vy * t);
    (dx * dx + dy * dy).sqrt()
}
fn on_ring(ring: &[Point], point: Point) -> bool {
    (0..ring.len())
        .any(|i| point_segment_distance(point, ring[i], ring[(i + 1) % ring.len()]) <= 1e-6)
}
/// Ray casting, boundary included.
fn ring_contains(ring: &[Point], point: Point) -> bool {
    on_ring(ring, point) || ring_contains_strict(ring, point)
}
/// Ray casting, boundary excluded.
fn ring_contains_strict(ring: &[Point], point: Point) -> bool {
    if ring.len() < 3 || on_ring(ring, point) {
        return false;
    }
    let mut inside = false;
    for i in 0..ring.len() {
        let a = ring[i];
        let b = ring[(i + 1) % ring.len()];
        if (a[1] > point[1]) != (b[1] > point[1]) {
            let x = a[0] as f64
                + (point[1] as f64 - a[1] as f64) * (b[0] as f64 - a[0] as f64)
                    / (b[1] as f64 - a[1] as f64);
            if (point[0] as f64) < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// One undirected unit boundary segment between grid vertices.
struct Segment {
    a: [i32; 2],
    b: [i32; 2],
    perimeter: bool,
    thin: bool,
}

/// One directed unit edge with its region on the left.
struct DirectedEdge {
    from: [i32; 2],
    to: [i32; 2],
    region: u16,
}

struct Branch {
    raw: Vec<Point>,
    smoothed: Vec<Point>,
    closed: bool,
    perimeter: bool,
}

struct BoundaryGraph {
    width: usize,
    height: usize,
    segments: Vec<Segment>,
    directed: Vec<DirectedEdge>,
}

impl BoundaryGraph {
    fn new(regions: &[u16], width: usize, height: usize) -> Self {
        let label = |x: i32, y: i32| -> Option<u16> {
            if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
                None
            } else {
                Some(regions[y as usize * width + x as usize])
            }
        };
        // A cell is one cell thick across a segment when the next
        // cell beyond it, away from the segment, has another label
        // (or is outside the raster).
        let thin_across = |cell: [i32; 2], step: [i32; 2]| -> bool {
            match label(cell[0], cell[1]) {
                Some(own) if own != REGION_NONE => {
                    label(cell[0] + step[0], cell[1] + step[1]) != Some(own)
                }
                _ => false,
            }
        };
        let mut segment_index: BTreeMap<([i32; 2], [i32; 2]), usize> = BTreeMap::new();
        let mut segments: Vec<Segment> = Vec::new();
        let mut directed: Vec<DirectedEdge> = Vec::new();
        let mut add_edge = |from: [i32; 2],
                            to: [i32; 2],
                            region: u16,
                            thin: bool,
                            segments: &mut Vec<Segment>,
                            directed: &mut Vec<DirectedEdge>| {
            let key = if from < to { (from, to) } else { (to, from) };
            let perimeter = (key.0[0] == key.1[0] && (key.0[0] == 0 || key.0[0] == width as i32))
                || (key.0[1] == key.1[1] && (key.0[1] == 0 || key.0[1] == height as i32));
            let segment = *segment_index.entry(key).or_insert_with(|| {
                segments.push(Segment {
                    a: key.0,
                    b: key.1,
                    perimeter,
                    thin: false,
                });
                segments.len() - 1
            });
            segments[segment].thin |= thin;
            directed.push(DirectedEdge { from, to, region });
        };
        for y in 0..height as i32 {
            for x in 0..width as i32 {
                let own = label(x, y).unwrap();
                if own == REGION_NONE {
                    continue;
                }
                // Counter-clockwise around the cell, region on the
                // left: bottom east, right north, top west, left
                // south. An edge is boundary when the neighbour
                // across it has another label, is REGION_NONE, or
                // is outside the raster.
                if label(x, y - 1) != Some(own) {
                    let thin = thin_across([x, y], [0, 1]);
                    add_edge([x, y], [x + 1, y], own, thin, &mut segments, &mut directed);
                }
                if label(x + 1, y) != Some(own) {
                    let thin = thin_across([x, y], [-1, 0]);
                    add_edge(
                        [x + 1, y],
                        [x + 1, y + 1],
                        own,
                        thin,
                        &mut segments,
                        &mut directed,
                    );
                }
                if label(x, y + 1) != Some(own) {
                    let thin = thin_across([x, y], [0, -1]);
                    add_edge(
                        [x + 1, y + 1],
                        [x, y + 1],
                        own,
                        thin,
                        &mut segments,
                        &mut directed,
                    );
                }
                if label(x - 1, y) != Some(own) {
                    let thin = thin_across([x, y], [1, 0]);
                    add_edge([x, y + 1], [x, y], own, thin, &mut segments, &mut directed);
                }
            }
        }
        Self {
            width,
            height,
            segments,
            directed,
        }
    }

    fn is_perimeter_vertex(&self, vertex: [i32; 2]) -> bool {
        vertex[0] == 0
            || vertex[1] == 0
            || vertex[0] == self.width as i32
            || vertex[1] == self.height as i32
    }

    /// Split the boundary graph into branches between anchors and
    /// smooth each branch once.
    fn branches(&self) -> Vec<Branch> {
        let mut adjacency: HashMap<[i32; 2], Vec<usize>> = HashMap::new();
        for (index, segment) in self.segments.iter().enumerate() {
            adjacency.entry(segment.a).or_default().push(index);
            adjacency.entry(segment.b).or_default().push(index);
        }
        let anchor = |vertex: [i32; 2]| -> bool {
            let incident = adjacency.get(&vertex).map(Vec::as_slice).unwrap_or(&[]);
            if incident.len() != 2 || self.is_perimeter_vertex(vertex) {
                return true;
            }
            // Where thin meets non-thin, pin the vertex so the thin
            // stretch is smoothed under the thin cap alone and the
            // rest of the boundary keeps normal smoothing.
            let thin = incident.iter().filter(|&&i| self.segments[i].thin).count();
            thin == 1
        };
        let mut used = vec![false; self.segments.len()];
        let mut branches = Vec::new();
        let other = |segment: &Segment, vertex: [i32; 2]| {
            if segment.a == vertex {
                segment.b
            } else {
                segment.a
            }
        };
        // Anchored branches first, started at their anchor.
        let mut anchors: Vec<[i32; 2]> = adjacency
            .keys()
            .copied()
            .filter(|vertex| anchor(*vertex))
            .collect();
        anchors.sort_unstable();
        for vertex in anchors {
            for &start in &adjacency[&vertex] {
                if used[start] {
                    continue;
                }
                let mut points = vec![vertex];
                let mut segment_ids = Vec::new();
                let mut current = vertex;
                let mut index = start;
                loop {
                    used[index] = true;
                    segment_ids.push(index);
                    current = other(&self.segments[index], current);
                    points.push(current);
                    if anchor(current) {
                        break;
                    }
                    let Some(&next) = adjacency[&current]
                        .iter()
                        .find(|&&candidate| candidate != index && !used[candidate])
                    else {
                        break;
                    };
                    index = next;
                }
                branches.push(self.make_branch(points, &segment_ids, false));
            }
        }
        // Anything left has no anchor: a pure degree-two cycle such
        // as a one-cell island or a closed ring around a hole.
        for start in 0..self.segments.len() {
            if used[start] {
                continue;
            }
            let origin = self.segments[start].a;
            let mut points = vec![origin];
            let mut segment_ids = Vec::new();
            let mut current = origin;
            let mut index = start;
            loop {
                used[index] = true;
                segment_ids.push(index);
                current = other(&self.segments[index], current);
                if current == origin {
                    break;
                }
                points.push(current);
                let Some(&next) = adjacency[&current]
                    .iter()
                    .find(|&&candidate| candidate != index && !used[candidate])
                else {
                    break;
                };
                index = next;
            }
            branches.push(self.make_branch(points, &segment_ids, true));
        }
        branches
    }

    fn make_branch(&self, vertices: Vec<[i32; 2]>, segment_ids: &[usize], closed: bool) -> Branch {
        let raw: Vec<Point> = vertices
            .iter()
            .map(|vertex| [vertex[0] as f32, vertex[1] as f32])
            .collect();
        let perimeter = segment_ids
            .iter()
            .all(|&index| self.segments[index].perimeter);
        let thin = segment_ids.iter().any(|&index| self.segments[index].thin);
        let smoothed = if perimeter {
            raw.clone()
        } else {
            smooth_branch(&raw, closed, thin)
        };
        Branch {
            raw,
            smoothed,
            closed,
            perimeter,
        }
    }

    /// Trace directed edges into rings, substitute smoothed branch
    /// polylines, group holes under their outer ring and triangulate.
    fn faces(&self, branches: &[Branch]) -> (Vec<Face>, bool) {
        // Segment to branch mapping, rebuilt from branch geometry:
        // consecutive raw points of a branch are its segments.
        let mut segment_branch: HashMap<([i32; 2], [i32; 2]), (usize, bool)> = HashMap::new();
        for (branch_index, branch) in branches.iter().enumerate() {
            let count = if branch.closed {
                branch.raw.len()
            } else {
                branch.raw.len().saturating_sub(1)
            };
            for i in 0..count {
                let a = branch.raw[i];
                let b = branch.raw[(i + 1) % branch.raw.len()];
                let a = [a[0] as i32, a[1] as i32];
                let b = [b[0] as i32, b[1] as i32];
                let (key, forward) = if a < b {
                    ((a, b), true)
                } else {
                    ((b, a), false)
                };
                segment_branch.insert(key, (branch_index, forward));
            }
        }
        // Outgoing directed edges per vertex, grouped by region.
        let mut outgoing: HashMap<([i32; 2], u16), Vec<usize>> = HashMap::new();
        for (index, edge) in self.directed.iter().enumerate() {
            outgoing
                .entry((edge.from, edge.region))
                .or_default()
                .push(index);
        }
        let direction = |edge: &DirectedEdge| -> usize {
            // 0 east, 1 north, 2 west, 3 south (raster y up).
            match (edge.to[0] - edge.from[0], edge.to[1] - edge.from[1]) {
                (1, 0) => 0,
                (0, 1) => 1,
                (-1, 0) => 2,
                _ => 3,
            }
        };
        struct Ring {
            region: u16,
            points: Vec<Point>,
            raw_points: Vec<Point>,
            area: f64,
        }
        let mut visited = vec![false; self.directed.len()];
        let mut rings: Vec<Ring> = Vec::new();
        for start in 0..self.directed.len() {
            if visited[start] {
                continue;
            }
            let region = self.directed[start].region;
            let mut edge_ids = Vec::new();
            let mut index = start;
            loop {
                visited[index] = true;
                edge_ids.push(index);
                let edge = &self.directed[index];
                // Keep the face on the left: at the head vertex,
                // take the outgoing edge of the same region that is
                // next clockwise from the reverse direction. At a
                // checkerboard junction this completes the cell on
                // the left instead of crossing to the diagonal cell.
                let reverse = (direction(edge) + 2) % 4;
                let candidates = outgoing
                    .get(&(edge.to, region))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let next = (1..=4)
                    .map(|step| (reverse + 4 - step) % 4)
                    .find_map(|wanted| {
                        candidates
                            .iter()
                            .copied()
                            .find(|&candidate| direction(&self.directed[candidate]) == wanted)
                    });
                match next {
                    Some(next) if next != start && !visited[next] => index = next,
                    _ => break,
                }
            }
            // Rotate the trace to a branch boundary: starting
            // mid-branch would split one branch across the ring
            // seam and append its polyline twice.
            let branch_of = |edge_id: usize| {
                let edge = &self.directed[edge_id];
                let key = if edge.from < edge.to {
                    (edge.from, edge.to)
                } else {
                    (edge.to, edge.from)
                };
                segment_branch.get(&key).map(|entry| entry.0)
            };
            if let Some(offset) = (0..edge_ids.len()).find(|&i| {
                branch_of(edge_ids[i])
                    != branch_of(edge_ids[(i + edge_ids.len() - 1) % edge_ids.len()])
            }) {
                edge_ids.rotate_left(offset);
            }
            // Assemble the ring from smoothed branch polylines.
            // Consecutive directed edges of one branch contribute
            // that branch once, in traversal direction.
            let mut points: Vec<Point> = Vec::new();
            let mut raw_points: Vec<Point> = Vec::new();
            let mut i = 0;
            while i < edge_ids.len() {
                let edge = &self.directed[edge_ids[i]];
                raw_points.push([edge.from[0] as f32, edge.from[1] as f32]);
                let key = if edge.from < edge.to {
                    (edge.from, edge.to)
                } else {
                    (edge.to, edge.from)
                };
                let Some(&(branch_index, branch_forward)) = segment_branch.get(&key) else {
                    i += 1;
                    continue;
                };
                let branch = &branches[branch_index];
                // Consume the whole run of this branch.
                let mut j = i;
                while j < edge_ids.len() {
                    let next_edge = &self.directed[edge_ids[j]];
                    let next_key = if next_edge.from < next_edge.to {
                        (next_edge.from, next_edge.to)
                    } else {
                        (next_edge.to, next_edge.from)
                    };
                    if segment_branch.get(&next_key).map(|entry| entry.0) != Some(branch_index) {
                        break;
                    }
                    if j > i {
                        raw_points.push([next_edge.from[0] as f32, next_edge.from[1] as f32]);
                    }
                    j += 1;
                }
                let expected = if branch.closed {
                    branch.raw.len()
                } else {
                    branch.raw.len().saturating_sub(1)
                };
                if j - i != expected {
                    // A partial branch traversal (a pinch where the
                    // face touches the branch without following it
                    // whole): keep the exact staircase for this
                    // stretch rather than appending the full branch.
                    for &edge_id in &edge_ids[i..j] {
                        let edge = &self.directed[edge_id];
                        points.push([edge.from[0] as f32, edge.from[1] as f32]);
                    }
                    i = j;
                    continue;
                }
                let traversal_forward = (edge.from < edge.to) == branch_forward;
                let polyline: Vec<Point> = if traversal_forward {
                    branch.smoothed.clone()
                } else {
                    branch.smoothed.iter().rev().copied().collect()
                };
                if branch.closed {
                    // The whole loop; rotate so it starts at the
                    // traversal entry point when that point is a
                    // smoothed vertex, otherwise keep branch order
                    // (the ring is closed either way).
                    let entry = [edge.from[0] as f32, edge.from[1] as f32];
                    let offset = polyline
                        .iter()
                        .position(|point| *point == entry)
                        .unwrap_or(0);
                    for k in 0..polyline.len() {
                        points.push(polyline[(offset + k) % polyline.len()]);
                    }
                } else {
                    // Exclude the last point: the next branch starts
                    // there, and duplicating it would pinch the ring.
                    points.extend_from_slice(&polyline[..polyline.len().saturating_sub(1)]);
                }
                i = j;
            }
            let points = clean_ring(points);
            let raw_points = clean_ring(raw_points);
            if points.len() >= 3 && raw_points.len() >= 3 {
                rings.push(Ring {
                    region,
                    area: ring_area(&raw_points),
                    points,
                    raw_points,
                });
            }
        }
        // Group holes under the smallest containing outer ring of
        // the same region.
        let mut outers: Vec<usize> = rings
            .iter()
            .enumerate()
            .filter(|(_, ring)| ring.area > 0.0)
            .map(|(index, _)| index)
            .collect();
        outers.sort_by(|&a, &b| rings[a].area.total_cmp(&rings[b].area));
        let mut holes_of: HashMap<usize, Vec<usize>> = HashMap::new();
        for (index, ring) in rings.iter().enumerate() {
            if ring.area >= 0.0 {
                continue;
            }
            let probe = ring.raw_points[0];
            if let Some(&outer) = outers.iter().find(|&&outer| {
                rings[outer].region == ring.region && ring_contains(&rings[outer].raw_points, probe)
            }) {
                holes_of.entry(outer).or_default().push(index);
            }
        }
        let mut faces = Vec::new();
        let mut degraded = false;
        for &outer in &outers {
            let ring = &rings[outer];
            let hole_indices = holes_of.get(&outer).cloned().unwrap_or_default();
            let holes: Vec<Vec<Point>> = hole_indices
                .iter()
                .map(|&index| rings[index].points.clone())
                .collect();
            let cells = (ring.area
                + hole_indices
                    .iter()
                    .map(|&index| rings[index].area)
                    .sum::<f64>())
            .round()
            .max(0.0) as usize;
            let (points, triangles, complete) =
                triangulate(std::slice::from_ref(&ring.points), &holes);
            let (points, triangles) = if complete {
                (points, triangles)
            } else {
                // Smoothed geometry defeated triangulation; fall
                // back to the exact staircase rings for this face
                // rather than drawing a partial fill.
                let raw_holes: Vec<Vec<Point>> = hole_indices
                    .iter()
                    .map(|&index| rings[index].raw_points.clone())
                    .collect();
                let (raw_points, raw_triangles, raw_complete) =
                    triangulate(std::slice::from_ref(&ring.raw_points), &raw_holes);
                if raw_complete {
                    (raw_points, raw_triangles)
                } else {
                    degraded = true;
                    (points, triangles)
                }
            };
            let mut bounds = [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ];
            for point in &ring.points {
                bounds[0] = bounds[0].min(point[0]);
                bounds[1] = bounds[1].min(point[1]);
                bounds[2] = bounds[2].max(point[0]);
                bounds[3] = bounds[3].max(point[1]);
            }
            // Classify split sub-rings by sign: a self-touching
            // ring can contain a clockwise lobe that is outside
            // the face, which is a hole for lookup and area even
            // though it arrived on the outer ring.
            let mut outers: Vec<Vec<Point>> = Vec::new();
            let mut face_holes: Vec<Vec<Point>> = Vec::new();
            for sub in split_ring(&ring.points) {
                if ring_area(&sub) > 0.0 {
                    outers.push(sub);
                } else {
                    face_holes.push(sub);
                }
            }
            for hole in &holes {
                for sub in split_ring(hole) {
                    if ring_area(&sub) < 0.0 {
                        face_holes.push(sub);
                    } else {
                        outers.push(sub);
                    }
                }
            }
            faces.push(Face {
                region: ring.region,
                outers,
                holes: face_holes,
                points,
                triangles,
                cells,
                bounds,
            });
        }
        faces.sort_by_key(|face| face.region);
        (faces, degraded)
    }
}

/// Split a ring at repeated vertices into simple sub-rings. A face
/// that touches itself at a junction point traces as one
/// self-touching ring; each lobe between two visits to the pinch
/// point is a simple ring of its own.
fn split_ring(ring: &[Point]) -> Vec<Vec<Point>> {
    let mut sub_rings = Vec::new();
    let mut stack: Vec<Point> = Vec::new();
    let mut position: HashMap<(u32, u32), usize> = HashMap::new();
    for &point in ring.iter().chain(ring.first()) {
        let key = (point[0].to_bits(), point[1].to_bits());
        if let Some(&index) = position.get(&key) {
            let sub: Vec<Point> = stack[index..].to_vec();
            if sub.len() >= 3 {
                sub_rings.push(clean_ring(sub));
            }
            stack.truncate(index + 1);
            position.retain(|_, &mut at| at <= index);
        } else {
            position.insert(key, stack.len());
            stack.push(point);
        }
    }
    if sub_rings.is_empty() && ring.len() >= 3 {
        sub_rings.push(clean_ring(ring.to_vec()));
    }
    sub_rings
        .into_iter()
        .filter(|sub| sub.len() >= 3 && ring_area(sub).abs() > 1e-9)
        .collect()
}

/// Remove duplicate consecutive points and collinear points that lie
/// between their neighbours.
fn clean_ring(points: Vec<Point>) -> Vec<Point> {
    let mut ring: Vec<Point> = Vec::with_capacity(points.len());
    for point in points {
        if ring.last() != Some(&point) {
            ring.push(point);
        }
    }
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    loop {
        if ring.len() < 4 {
            break;
        }
        let mut removed = false;
        let mut next: Vec<Point> = Vec::with_capacity(ring.len());
        for i in 0..ring.len() {
            let previous = ring[(i + ring.len() - 1) % ring.len()];
            let point = ring[i];
            let following = ring[(i + 1) % ring.len()];
            let collinear = cross(sub(point, previous), sub(following, point)).abs() <= 1e-9
                && point[0] >= previous[0].min(following[0]) - 1e-6
                && point[0] <= previous[0].max(following[0]) + 1e-6
                && point[1] >= previous[1].min(following[1]) - 1e-6
                && point[1] <= previous[1].max(following[1]) + 1e-6;
            if collinear {
                removed = true;
            } else {
                next.push(point);
            }
        }
        ring = next;
        if !removed {
            break;
        }
    }
    ring
}

/// Smooth one branch: two Chaikin corner-cutting passes over the raw
/// unit-step polyline, then simplification bounded by both a small
/// tolerance against the Chaikin curve and the deviation cap against
/// the raw staircase. Open endpoints (junctions) stay exact.
fn smooth_branch(raw: &[Point], closed: bool, thin: bool) -> Vec<Point> {
    if raw.len() < 3 {
        return raw.to_vec();
    }
    let cut = if thin { THIN_CUT } else { CUT };
    // Points carry their arc-length parameter along the raw branch
    // so simplification can check deviation against the raw stretch
    // each chord replaces.
    let mut points: Vec<(Point, f32)> = raw
        .iter()
        .enumerate()
        .map(|(index, point)| (*point, index as f32))
        .collect();
    for _ in 0..2 {
        let mut next: Vec<(Point, f32)> = Vec::with_capacity(points.len() * 2);
        if !closed {
            next.push(points[0]);
        }
        let count = if closed {
            points.len()
        } else {
            points.len() - 1
        };
        for i in 0..count {
            let (a, ta) = points[i];
            let (b, tb) = points[(i + 1) % points.len()];
            let span = if closed && i + 1 == points.len() {
                raw.len() as f32 - ta + tb
            } else {
                tb - ta
            };
            let lerp = |t: f32| -> Point { [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t] };
            next.push((lerp(cut), ta + span * cut));
            next.push((lerp(1.0 - cut), ta + span * (1.0 - cut)));
        }
        if !closed {
            next.push(*points.last().unwrap());
        }
        points = next;
    }
    let tolerance = if thin { 0.03 } else { 0.07 };
    let cap = if thin {
        THIN_MAX_DEVIATION
    } else {
        MAX_DEVIATION
    };
    let max_chord = if thin { 2.5 } else { 6.0 };
    let simplified = if closed {
        // Anchor the loop at its first point and simplify the
        // duplicated-endpoint chain; a loop that would collapse
        // below four points keeps the Chaikin curve.
        let mut chain = points.clone();
        let first = chain[0];
        chain.push((first.0, first.1 + raw.len() as f32));
        let result = simplify(&chain, raw, true, tolerance, cap, max_chord);
        if result.len() >= 5 {
            result[..result.len() - 1].to_vec()
        } else {
            points.iter().map(|entry| entry.0).collect()
        }
    } else {
        simplify(&points, raw, false, tolerance, cap, max_chord)
    };
    clean_ring(simplified)
}

/// Douglas-Peucker simplification with three bounds: intermediate
/// points within `tolerance` of the chord, raw vertices replaced by
/// the chord within `cap` of it, and chord length at most
/// `max_chord`. The cap bound is what stops a chord crossing the
/// boundary on the other side of a thin feature or an adjacent
/// branch at a junction.
fn simplify(
    points: &[(Point, f32)],
    raw: &[Point],
    closed: bool,
    tolerance: f32,
    cap: f32,
    max_chord: f32,
) -> Vec<Point> {
    if points.len() < 3 {
        return points.iter().map(|entry| entry.0).collect();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = points[start].0;
        let b = points[end].0;
        let chord = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        // Raw vertices whose parameter falls in this interval.
        let (t_start, t_end) = (points[start].1, points[end].1);
        // Only raw vertices whose parameter falls in this interval
        // can be replaced by the chord; scanning the whole branch
        // at every split made long branches quadratic.
        let first = (t_start - 0.001).ceil().max(0.0) as usize;
        let last = (t_end + 0.001).floor().max(0.0) as usize;
        let raw_ok = (first..=last).all(|index| {
            let vertex = if closed {
                raw[index % raw.len()]
            } else if index < raw.len() {
                raw[index]
            } else {
                return true;
            };
            point_segment_distance(vertex, a, b) <= cap as f64
        });
        let mut farthest = None;
        let mut farthest_distance = tolerance as f64;
        for (i, point) in points.iter().enumerate().take(end).skip(start + 1) {
            let distance = point_segment_distance(point.0, a, b);
            if distance > farthest_distance {
                farthest_distance = distance;
                farthest = Some(i);
            }
        }
        if chord <= max_chord && raw_ok && farthest.is_none() {
            continue;
        }
        let split = farthest.unwrap_or((start + end) / 2);
        keep[split] = true;
        stack.push((start, split));
        stack.push((split, end));
    }
    points
        .iter()
        .zip(keep)
        .filter(|(_, kept)| *kept)
        .map(|(entry, _)| entry.0)
        .collect()
}

/// Triangulate a face (outer ring plus holes) by bridging each hole
/// into the outer ring and ear clipping. Returns the vertex list,
/// triangles, and whether the triangle area matches the ring area.
fn triangulate(outers: &[Vec<Point>], holes: &[Vec<Point>]) -> (Vec<Point>, Vec<[u32; 3]>, bool) {
    let (points, triangles, complete) = triangulate_ear(outers, holes);
    if complete {
        return (points, triangles, true);
    }
    // Ear clipping can fail on weakly simple faces (pinch points,
    // bays touching the outer ring). Vertical slab decomposition
    // handles those by even-odd fill; it produces more triangles,
    // so it is the fallback rather than the first choice.
    let (slab_points, slab_triangles, slab_complete) = triangulate_slabs(outers, holes);
    if slab_complete {
        (slab_points, slab_triangles, true)
    } else {
        (points, triangles, false)
    }
}

/// Triangulate by vertical slabs between sorted vertex x
/// coordinates. Within a slab no vertex lies in the interior, so
/// the even-odd cross-section intervals at the slab midpoint extend
/// to trapezoids across the whole slab. Handles holes, pinch
/// points and bays uniformly.
fn triangulate_slabs(
    outers: &[Vec<Point>],
    holes: &[Vec<Point>],
) -> (Vec<Point>, Vec<[u32; 3]>, bool) {
    let rings: Vec<&Vec<Point>> = outers.iter().chain(holes.iter()).collect();
    let expected: f64 = rings.iter().map(|ring| ring_area(ring)).sum::<f64>().abs();
    let mut xs: Vec<f32> = rings
        .iter()
        .flat_map(|ring| ring.iter().map(|p| p[0]))
        .collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    let mut points: Vec<Point> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut complete = true;
    for slab in xs.windows(2) {
        let (x0, x1) = (slab[0], slab[1]);
        if x1 - x0 <= 1e-9 {
            continue;
        }
        let xm = (x0 + x1) / 2.0;
        // (y at midpoint, y at x0, y at x1) for each crossing edge.
        let mut crossings: Vec<(f64, f64, f64)> = Vec::new();
        for ring in &rings {
            for i in 0..ring.len() {
                let a = ring[i];
                let b = ring[(i + 1) % ring.len()];
                if (a[0] < xm && xm < b[0]) || (b[0] < xm && xm < a[0]) {
                    let at = |x: f32| {
                        a[1] as f64
                            + (x as f64 - a[0] as f64) * (b[1] as f64 - a[1] as f64)
                                / (b[0] as f64 - a[0] as f64)
                    };
                    crossings.push((at(xm), at(x0), at(x1)));
                }
            }
        }
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        if !crossings.len().is_multiple_of(2) {
            complete = false;
            continue;
        }
        for pair in crossings.as_chunks::<2>().0 {
            let (lower, upper) = (pair[0], pair[1]);
            if lower.1 > upper.1 + 1e-9 || lower.2 > upper.2 + 1e-9 {
                // Edges cross inside the slab; the trapezoid would
                // be a bowtie. Report incomplete rather than fill
                // the wrong area.
                complete = false;
                continue;
            }
            let quad = [
                [x0, lower.1 as f32],
                [x1, lower.2 as f32],
                [x1, upper.2 as f32],
                [x0, upper.1 as f32],
            ];
            if ring_area(&quad).abs() <= 1e-12 {
                continue;
            }
            let base = points.len() as u32;
            points.extend(quad);
            triangles.push([base, base + 1, base + 2]);
            triangles.push([base, base + 2, base + 3]);
        }
    }
    let covered: f64 = triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|index| points[index as usize]);
            cross(sub(b, a), sub(c, a)).abs() / 2.0
        })
        .sum();
    complete = complete && (covered - expected).abs() <= 0.01 + expected * 1e-4;
    (points, triangles, complete)
}

fn triangulate_ear(
    outers: &[Vec<Point>],
    holes: &[Vec<Point>],
) -> (Vec<Point>, Vec<[u32; 3]>, bool) {
    // Split self-touching rings at pinch points first; each simple
    // outer ring is triangulated with the holes it contains.
    let mut simple_outers: Vec<Vec<Point>> = Vec::new();
    let mut simple_holes: Vec<Vec<Point>> = Vec::new();
    for outer in outers {
        for sub in split_ring(outer) {
            if ring_area(&sub) > 0.0 {
                simple_outers.push(sub);
            } else {
                simple_holes.push(sub);
            }
        }
    }
    for hole in holes {
        for sub in split_ring(hole) {
            if ring_area(&sub) < 0.0 {
                simple_holes.push(sub);
            } else {
                simple_outers.push(sub);
            }
        }
    }
    let expected: f64 = simple_outers
        .iter()
        .map(|ring| ring_area(ring))
        .sum::<f64>()
        + simple_holes.iter().map(|ring| ring_area(ring)).sum::<f64>();
    let mut points: Vec<Point> = Vec::new();
    let mut triangles: Vec<[u32; 3]> = Vec::new();
    let mut assigned = vec![false; simple_holes.len()];
    // Smallest containing outer first, so a hole inside a lobe is
    // not claimed by a larger ring around it.
    let mut order: Vec<usize> = (0..simple_outers.len()).collect();
    order.sort_by(|&a, &b| ring_area(&simple_outers[a]).total_cmp(&ring_area(&simple_outers[b])));
    for &outer_index in &order {
        let outer = &simple_outers[outer_index];
        let mut own_holes: Vec<Vec<Point>> = Vec::new();
        for (hole_index, hole) in simple_holes.iter().enumerate() {
            if !assigned[hole_index] && ring_contains(outer, hole[0]) {
                assigned[hole_index] = true;
                own_holes.push(hole.clone());
            }
        }
        let (face_points, face_triangles) = triangulate_simple(outer, &own_holes);
        let offset = points.len() as u32;
        points.extend(face_points);
        triangles.extend(
            face_triangles
                .into_iter()
                .map(|triangle| triangle.map(|index| index + offset)),
        );
    }
    let covered: f64 = triangles
        .iter()
        .map(|triangle| {
            let [a, b, c] = triangle.map(|index| points[index as usize]);
            cross(sub(b, a), sub(c, a)).abs() / 2.0
        })
        .sum();
    let complete = assigned.iter().all(|done| *done)
        && (covered - expected.abs()).abs() <= 0.01 + expected.abs() * 1e-4;
    (points, triangles, complete)
}

/// Triangulate one simple outer ring with its holes by bridging
/// each hole into the ring and ear clipping.
fn triangulate_simple(outer: &[Point], holes: &[Vec<Point>]) -> (Vec<Point>, Vec<[u32; 3]>) {
    let mut polygon: Vec<Point> = clean_ring(outer.to_vec());
    if ring_area(&polygon) < 0.0 {
        polygon.reverse();
    }
    let mut remaining: Vec<Vec<Point>> = holes
        .iter()
        .map(|hole| {
            let mut hole = clean_ring(hole.clone());
            if ring_area(&hole) > 0.0 {
                hole.reverse();
            }
            hole
        })
        .filter(|hole| hole.len() >= 3)
        .collect();
    // Bridge holes leftmost first, as in earcut: the leftmost hole
    // point always sees some outer vertex.
    remaining.sort_by(|a, b| {
        let leftmost = |ring: &[Point]| {
            ring.iter()
                .map(|point| point[0])
                .fold(f32::INFINITY, f32::min)
        };
        leftmost(a).total_cmp(&leftmost(b))
    });
    for hole in &remaining {
        polygon = bridge_hole(polygon, hole, &remaining);
    }
    let triangles = ear_clip(&polygon);
    (polygon, triangles)
}

fn segments_intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    let orient = |p: Point, q: Point, r: Point| cross(sub(q, p), sub(r, p));
    let (o1, o2, o3, o4) = (
        orient(a, b, c),
        orient(a, b, d),
        orient(c, d, a),
        orient(c, d, b),
    );
    // Proper crossing only; touching at endpoints or collinear
    // overlap along a bridge is handled by the caller.
    ((o1 > 1e-9 && o2 < -1e-9) || (o1 < -1e-9 && o2 > 1e-9))
        && ((o3 > 1e-9 && o4 < -1e-9) || (o3 < -1e-9 && o4 > 1e-9))
}

/// Splice a hole ring into the polygon with a bridge segment between
/// the hole's leftmost point and the nearest visible polygon vertex.
/// Bridge endpoints are duplicated, making a weakly simple polygon
/// whose ear clipping covers the face exactly once.
fn bridge_hole(polygon: Vec<Point>, hole: &[Point], all_holes: &[Vec<Point>]) -> Vec<Point> {
    let hole_index = hole
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])))
        .map(|(index, _)| index)
        .unwrap_or(0);
    // A hole that touches the polygon at a pinch point (a bay lobe
    // split from a self-touching ring) splices in at the shared
    // vertex with no bridge segment at all.
    if let Some((shared_hole, shared_polygon)) = hole.iter().enumerate().find_map(|(hi, point)| {
        polygon
            .iter()
            .position(|vertex| vertex == point)
            .map(|pi| (hi, pi))
    }) {
        let mut spliced = Vec::with_capacity(polygon.len() + hole.len() + 1);
        spliced.extend_from_slice(&polygon[..=shared_polygon]);
        for i in 1..hole.len() {
            spliced.push(hole[(shared_hole + i) % hole.len()]);
        }
        spliced.push(hole[shared_hole]);
        spliced.extend_from_slice(&polygon[shared_polygon + 1..]);
        return spliced;
    }
    let hole_point = hole[hole_index];
    let mut candidates: Vec<usize> = (0..polygon.len()).collect();
    candidates.sort_by(|&a, &b| {
        let distance = |index: usize| {
            (polygon[index][0] - hole_point[0]).powi(2)
                + (polygon[index][1] - hole_point[1]).powi(2)
        };
        distance(a).total_cmp(&distance(b))
    });
    let visible = |candidate: usize| -> bool {
        let target = polygon[candidate];
        if target == hole_point {
            return false;
        }
        let midpoint = [
            (target[0] + hole_point[0]) / 2.0,
            (target[1] + hole_point[1]) / 2.0,
        ];
        // The bridge must run through the face: inside the current
        // polygon and outside every hole (its own hole included,
        // except at the endpoint).
        if !ring_contains(&polygon, midpoint) {
            return false;
        }
        if all_holes
            .iter()
            .any(|other| ring_contains_strict(other, midpoint))
        {
            return false;
        }
        let crosses = |ring: &[Point]| {
            (0..ring.len()).any(|i| {
                let a = ring[i];
                let b = ring[(i + 1) % ring.len()];
                if a == target || b == target || a == hole_point || b == hole_point {
                    return false;
                }
                segments_intersect(hole_point, target, a, b)
                    || point_segment_distance(a, hole_point, target) <= 1e-6
                    || point_segment_distance(b, hole_point, target) <= 1e-6
            })
        };
        !crosses(&polygon) && !all_holes.iter().any(|other| crosses(other))
    };
    let Some(&candidate) = candidates.iter().find(|&&index| visible(index)) else {
        // No visible vertex found; leave the hole unbridged. The
        // area check in `triangulate` reports the face incomplete
        // and the caller falls back to the staircase rings.
        return polygon;
    };
    let mut spliced = Vec::with_capacity(polygon.len() + hole.len() + 2);
    spliced.extend_from_slice(&polygon[..=candidate]);
    for i in 0..hole.len() {
        spliced.push(hole[(hole_index + i) % hole.len()]);
    }
    spliced.push(hole_point);
    spliced.push(polygon[candidate]);
    spliced.extend_from_slice(&polygon[candidate + 1..]);
    spliced
}

/// Ear clipping with a spatial hash for point-in-triangle tests.
/// The polygon is counter-clockwise and may be weakly simple
/// (bridge duplicates, pinch points). Collinear vertices are clipped
/// without emitting a triangle so progress is always possible.
fn ear_clip(polygon: &[Point]) -> Vec<[u32; 3]> {
    let n = polygon.len();
    if n < 3 {
        return Vec::new();
    }
    let mut previous: Vec<usize> = (0..n).map(|i| (i + n - 1) % n).collect();
    let mut next: Vec<usize> = (0..n).map(|i| (i + 1) % n).collect();
    let mut alive = vec![true; n];
    let mut remaining = n;
    // Spatial hash of vertices for ear containment tests.
    const BUCKET: f32 = 8.0;
    let mut buckets: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (index, point) in polygon.iter().enumerate() {
        buckets
            .entry((
                (point[0] / BUCKET).floor() as i32,
                (point[1] / BUCKET).floor() as i32,
            ))
            .or_default()
            .push(index);
    }
    let in_triangle = |point: Point, a: Point, b: Point, c: Point| -> bool {
        // Strictly inside blocks an ear. A vertex lying exactly on
        // the ear diagonal does not: clipping that ear leaves a
        // weakly simple polygon with the vertex on its new edge,
        // which ear clipping still triangulates to the same area,
        // and treating it as blocking can leave an orthogonal
        // polygon with no ear at all. Vertices coincident with the
        // ear corners (bridge duplicates) are excluded by the
        // caller.
        cross(sub(b, a), sub(point, a)) > 1e-9
            && cross(sub(c, b), sub(point, b)) > 1e-9
            && cross(sub(a, c), sub(point, c)) > 1e-9
    };
    let is_ear = |index: usize, previous: &[usize], next: &[usize], alive: &[bool]| -> bool {
        let a = polygon[previous[index]];
        let b = polygon[index];
        let c = polygon[next[index]];
        if cross(sub(b, a), sub(c, b)) <= 1e-9 {
            return false;
        }
        let min_x = a[0].min(b[0]).min(c[0]);
        let max_x = a[0].max(b[0]).max(c[0]);
        let min_y = a[1].min(b[1]).min(c[1]);
        let max_y = a[1].max(b[1]).max(c[1]);
        let bucket_span = ((max_x - min_x) / BUCKET + 1.0) * ((max_y - min_y) / BUCKET + 1.0);
        let mut blocked = false;
        let check = |candidate: usize, blocked: &mut bool| {
            if alive[candidate]
                && candidate != index
                && candidate != previous[index]
                && candidate != next[index]
                && polygon[candidate] != a
                && polygon[candidate] != b
                && polygon[candidate] != c
                && in_triangle(polygon[candidate], a, b, c)
            {
                *blocked = true;
            }
        };
        if bucket_span > 4096.0 {
            for candidate in 0..n {
                check(candidate, &mut blocked);
                if blocked {
                    break;
                }
            }
        } else {
            for bx in (min_x / BUCKET).floor() as i32..=(max_x / BUCKET).floor() as i32 {
                for by in (min_y / BUCKET).floor() as i32..=(max_y / BUCKET).floor() as i32 {
                    if let Some(indices) = buckets.get(&(bx, by)) {
                        for &candidate in indices {
                            check(candidate, &mut blocked);
                        }
                    }
                    if blocked {
                        break;
                    }
                }
                if blocked {
                    break;
                }
            }
        }
        !blocked
    };
    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut queued = vec![false; n];
    for (index, queued) in queued.iter_mut().enumerate() {
        if is_ear(index, &previous, &next, &alive) {
            queue.push_back(index);
            *queued = true;
        }
    }
    let mut triangles = Vec::with_capacity(n);
    while remaining > 3 {
        let Some(index) = queue.pop_front() else {
            // No queued ear: rescan once, then clip a collinear
            // vertex, then force the most convex vertex. Forcing is
            // a last resort for degenerate input; the caller's area
            // check decides whether the result is usable.
            let mut found = false;
            for candidate in 0..n {
                if alive[candidate] && is_ear(candidate, &previous, &next, &alive) {
                    queue.push_back(candidate);
                    found = true;
                }
            }
            if found {
                continue;
            }
            let collinear = (0..n).find(|&candidate| {
                alive[candidate] && {
                    let a = polygon[previous[candidate]];
                    let b = polygon[candidate];
                    let c = polygon[next[candidate]];
                    cross(sub(b, a), sub(c, b)).abs() <= 1e-9
                }
            });
            let forced = collinear.or_else(|| {
                (0..n)
                    .filter(|&candidate| alive[candidate])
                    .max_by(|&a, &b| {
                        let turn = |index: usize| {
                            cross(
                                sub(polygon[index], polygon[previous[index]]),
                                sub(polygon[next[index]], polygon[index]),
                            )
                        };
                        turn(a).total_cmp(&turn(b))
                    })
            });
            match forced {
                Some(index) => queue.push_back(index),
                None => break,
            }
            continue;
        };
        queued[index] = false;
        if !alive[index] || remaining <= 3 {
            continue;
        }
        // Re-test: neighbours may have changed since queueing. A
        // forced vertex from the rescan path may not be a true ear;
        // clip it anyway only when no true ear exists anywhere.
        if !is_ear(index, &previous, &next, &alive) {
            let a = polygon[previous[index]];
            let b = polygon[index];
            let c = polygon[next[index]];
            let collinear = cross(sub(b, a), sub(c, b)).abs() <= 1e-9;
            if !collinear
                && (0..n).any(|candidate| {
                    alive[candidate]
                        && candidate != index
                        && is_ear(candidate, &previous, &next, &alive)
                })
            {
                continue;
            }
            if !collinear {
                triangles.push([previous[index] as u32, index as u32, next[index] as u32]);
            }
        } else {
            triangles.push([previous[index] as u32, index as u32, next[index] as u32]);
        }
        let before = previous[index];
        let after = next[index];
        next[before] = after;
        previous[after] = before;
        alive[index] = false;
        remaining -= 1;
        for neighbour in [before, after] {
            if alive[neighbour] && !queued[neighbour] && is_ear(neighbour, &previous, &next, &alive)
            {
                queue.push_back(neighbour);
                queued[neighbour] = true;
            }
        }
    }
    if remaining == 3 {
        let start = (0..n).find(|&index| alive[index]).unwrap_or(0);
        let second = next[start];
        let third = next[second];
        triangles.push([start as u32, second as u32, third as u32]);
    }
    triangles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(rows: &[&str]) -> (Vec<u16>, usize, usize) {
        // Rows are given top (highest y) first, as drawn.
        let height = rows.len();
        let width = rows[0].len();
        let mut regions = vec![0u16; width * height];
        for (row, line) in rows.iter().enumerate() {
            let y = height - 1 - row;
            for (x, ch) in line.chars().enumerate() {
                regions[y * width + x] = match ch {
                    '.' => REGION_NONE,
                    'a'..='z' => (ch as u8 - b'a') as u16,
                    _ => panic!("bad cell {ch}"),
                };
            }
        }
        (regions, width, height)
    }
    fn build(rows: &[&str]) -> BiomeMesh {
        let (regions, width, height) = grid(rows);
        BiomeMesh::build(&regions, width, height).unwrap()
    }
    fn area_by_region(mesh: &BiomeMesh) -> BTreeMap<u16, f64> {
        let mut areas = BTreeMap::new();
        for face in &mesh.faces {
            *areas.entry(face.region).or_insert(0.0) += face.area();
        }
        areas
    }
    fn cells_by_region(mesh: &BiomeMesh) -> BTreeMap<u16, usize> {
        let mut cells = BTreeMap::new();
        for face in &mesh.faces {
            *cells.entry(face.region).or_insert(0) += face.cells;
        }
        cells
    }
    fn assert_triangulated(mesh: &BiomeMesh) {
        assert!(!mesh.degraded, "mesh degraded");
        for face in &mesh.faces {
            let ring = face.area().abs();
            let triangles = face.triangle_area();
            assert!(
                (ring - triangles).abs() <= 0.01 + ring * 1e-4,
                "face region {} ring {ring} triangles {triangles} outers {:?} holes {:?}",
                face.region,
                face.outers,
                face.holes
            );
        }
    }

    #[test]
    fn four_way_junction_is_shared_exactly() {
        // Four biomes in four quadrants meet at the centre vertex.
        let mesh = build(&["ab", "cd"]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.faces.len(), 4);
        // Every border branch endpoint at the junction is the exact
        // shared point, and all four branches are present.
        let endpoints = mesh
            .borders
            .iter()
            .flatten()
            .filter(|point| **point == [1.0, 1.0])
            .count();
        assert_eq!(endpoints, 4, "borders {:?}", mesh.borders);
        // Lookup resolves each quadrant and the junction tie goes to
        // the lowest region index.
        assert_eq!(mesh.region_at([0.5, 1.5]), Some(0));
        assert_eq!(mesh.region_at([1.5, 1.5]), Some(1));
        assert_eq!(mesh.region_at([0.5, 0.5]), Some(2));
        assert_eq!(mesh.region_at([1.5, 0.5]), Some(3));
        assert_eq!(mesh.region_at([1.0, 1.0]), Some(0));
        // Areas stay close to one cell each; junction corners are
        // pinned, so only the outer corners are cut.
        for (region, area) in area_by_region(&mesh) {
            assert!((area - 1.0).abs() < 0.2, "region {region} area {area}");
        }
    }

    #[test]
    fn t_junction_branches_meet_at_one_point() {
        let mesh = build(&["aab", "aac", "aac"]);
        assert_triangulated(&mesh);
        // The a/b/c junction at (2, 2) is one exact point shared by
        // the three branches.
        let endpoints = mesh
            .borders
            .iter()
            .flatten()
            .filter(|point| **point == [2.0, 2.0])
            .count();
        assert_eq!(endpoints, 3, "borders {:?}", mesh.borders);
        assert_eq!(mesh.region_at([0.5, 2.5]), Some(0));
        assert_eq!(mesh.region_at([2.5, 2.5]), Some(1));
        assert_eq!(mesh.region_at([2.5, 0.5]), Some(2));
    }

    #[test]
    fn checkerboard_diagonal_cells_stay_separate() {
        // Diagonal same-label cells touch at a point only; they must
        // not merge into one pinched face or swap area.
        let mesh = build(&["ab", "ba"]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.faces.iter().filter(|face| face.region == 0).count(), 2);
        assert_eq!(mesh.faces.iter().filter(|face| face.region == 1).count(), 2);
        assert_eq!(cells_by_region(&mesh)[&0], 2);
        assert_eq!(cells_by_region(&mesh)[&1], 2);
        assert_eq!(mesh.region_at([0.5, 1.5]), Some(0));
        assert_eq!(mesh.region_at([1.5, 0.5]), Some(0));
    }

    #[test]
    fn one_cell_island_is_protected() {
        let mesh = build(&["aaaaa", "aaaaa", "aabaa", "aaaaa", "aaaaa"]);
        assert_triangulated(&mesh);
        let island = mesh.faces.iter().find(|face| face.region == 1).unwrap();
        assert_eq!(island.cells, 1);
        // Thin smoothing keeps most of the cell: the island is not
        // rounded away.
        assert!(island.area() > 0.85, "island area {}", island.area());
        assert_eq!(mesh.region_at([2.5, 2.5]), Some(1));
        assert_eq!(mesh.region_at([2.25, 2.25]), Some(1));
        assert_eq!(mesh.region_at([1.5, 2.5]), Some(0));
        // The surrounding face carries the island as a hole.
        let surround = mesh.faces.iter().find(|face| face.region == 0).unwrap();
        assert_eq!(surround.holes.len(), 1);
        assert_eq!(surround.cells, 24);
    }

    #[test]
    fn one_cell_peninsula_keeps_its_width_and_tip() {
        // A one-cell-wide peninsula of b reaching into a.
        let mesh = build(&[
            "aaaaaaa", "aaabaaa", "aaabaaa", "aaabaaa", "bbbbbbb", "bbbbbbb",
        ]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.region_at([3.5, 4.5]), Some(1), "peninsula tip");
        assert_eq!(mesh.region_at([3.5, 2.5]), Some(1), "peninsula shaft");
        assert_eq!(mesh.region_at([2.5, 4.5]), Some(0));
        assert_eq!(mesh.region_at([4.5, 4.5]), Some(0));
        // No border segment crosses the peninsula shaft: every
        // border point near the shaft stays outside its centreline
        // band or on the tip edge.
        for segment in &mesh.borders {
            for point in segment {
                if point[1] > 2.0 && point[1] < 4.8 {
                    assert!(
                        point[0] <= 3.25 || point[0] >= 3.75,
                        "border point {point:?} inside peninsula shaft"
                    );
                }
            }
        }
        let areas = area_by_region(&mesh);
        let cells = cells_by_region(&mesh);
        for region in [0u16, 1] {
            assert!(
                (areas[&region] - cells[&region] as f64).abs() < 1.0,
                "region {region} area {} cells {}",
                areas[&region],
                cells[&region]
            );
        }
    }

    #[test]
    fn one_cell_corridor_between_two_regions_survives() {
        let mesh = build(&["aaabccc", "aaabccc", "aaabccc", "aaabccc"]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.region_at([3.5, 1.5]), Some(1));
        let corridor = mesh.faces.iter().find(|face| face.region == 1).unwrap();
        assert_eq!(corridor.cells, 4);
        assert!(corridor.area() > 3.4, "corridor area {}", corridor.area());
    }

    #[test]
    fn hole_and_nested_island_topology() {
        // a surrounds b surrounds a one-cell c island.
        let mesh = build(&[
            "aaaaaaa", "abbbbba", "abcccba", "abcccba", "abcccba", "abbbbba", "aaaaaaa",
        ]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.region_at([3.5, 3.5]), Some(2));
        assert_eq!(mesh.region_at([1.5, 3.5]), Some(1));
        assert_eq!(mesh.region_at([0.5, 3.5]), Some(0));
        let cells = cells_by_region(&mesh);
        assert_eq!(cells[&0], 24);
        assert_eq!(cells[&1], 16);
        assert_eq!(cells[&2], 9);
        // Total smoothed area is the raster area minus only the
        // outer corner cuts.
        let total: f64 = area_by_region(&mesh).values().sum();
        assert!((total - 49.0).abs() < 0.5, "total area {total}");
    }

    #[test]
    fn region_none_is_a_hole_not_a_face() {
        let mesh = build(&["aaa", "a.a", "aaa"]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.faces.len(), 1);
        assert_eq!(mesh.faces[0].holes.len(), 1);
        assert_eq!(mesh.region_at([1.5, 1.5]), None);
        assert_eq!(mesh.region_at([0.5, 0.5]), Some(0));
        assert_eq!(mesh.region_at([-1.0, 0.5]), None);
        assert_eq!(mesh.region_at([3.5, 0.5]), None);
    }

    #[test]
    fn diagonal_staircase_reconstructs_as_diagonal() {
        // A diagonal boundary: reconstruction should follow the
        // diagonal, not the staircase, while keeping area.
        let size = 24;
        let mut regions = vec![0u16; size * size];
        for y in 0..size {
            for x in 0..size {
                regions[y * size + x] = if x + y >= size { 1 } else { 0 };
            }
        }
        let mesh = BiomeMesh::build(&regions, size, size).unwrap();
        assert_triangulated(&mesh);
        // Border points stay within the deviation cap of the true
        // diagonal line x + y = size.
        for segment in &mesh.borders {
            for point in segment {
                let distance = (point[0] + point[1] - size as f32).abs() / std::f32::consts::SQRT_2;
                assert!(distance < 0.75, "border point {point:?} off diagonal");
            }
        }
        // Lookup follows the polygon: a point just across the
        // staircase corner but on the diagonal side resolves by
        // membership, consistently with the fill.
        assert_eq!(mesh.region_at([11.5, 11.5]), Some(0));
        assert_eq!(mesh.region_at([12.5, 12.5]), Some(1));
        let areas = area_by_region(&mesh);
        let cells = cells_by_region(&mesh);
        for region in [0u16, 1] {
            assert!(
                (areas[&region] - cells[&region] as f64).abs() < 2.0,
                "region {region} area {} cells {}",
                areas[&region],
                cells[&region]
            );
        }
    }

    #[test]
    fn random_grids_preserve_cells_area_and_lookup() {
        // Deterministic pseudo-random labels, including REGION_NONE:
        // worst case for junctions, pinches and thin features.
        for (width, height, labels, seed) in [
            (37usize, 29usize, 3u16, 0x12345678u32),
            (24, 24, 4, 0x9e3779b9),
            (16, 31, 2, 0xdeadbeef),
        ] {
            let mut state = seed;
            let regions: Vec<u16> = (0..width * height)
                .map(|i| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    if i % 97 == 0 {
                        REGION_NONE
                    } else {
                        ((state >> 24) % labels as u32) as u16
                    }
                })
                .collect();
            let mesh = BiomeMesh::build(&regions, width, height).unwrap();
            assert_triangulated(&mesh);
            // Every labelled cell is accounted for exactly once.
            let labelled = regions.iter().filter(|r| **r != REGION_NONE).count();
            let accounted: usize = mesh.faces.iter().map(|face| face.cells).sum();
            assert_eq!(accounted, labelled);
            // Smoothed area per region stays near the cell count:
            // corner cuts transfer area between neighbours but the
            // caps bound the drift.
            let areas = area_by_region(&mesh);
            let cells = cells_by_region(&mesh);
            for (region, count) in &cells {
                let drift = (areas[region] - *count as f64).abs();
                assert!(
                    drift <= 0.35 * *count as f64 + 1.0,
                    "region {region} area {} cells {count}",
                    areas[region]
                );
            }
            // Cell centres resolve to their own label unless the
            // centre sits in a one-cell feature whose smoothed
            // boundary legitimately moved across it, which the thin
            // cap prevents: centres are half a cell from every raw
            // boundary and deviation is capped below that.
            for y in 0..height {
                for x in 0..width {
                    let own = regions[y * width + x];
                    let found = mesh.region_at([x as f32 + 0.5, y as f32 + 0.5]);
                    if own == REGION_NONE {
                        assert_eq!(found, None, "centre {x},{y}");
                    } else {
                        assert_eq!(found, Some(own as usize), "centre {x},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn smooth_blob_area_and_topology() {
        // A disc of b in a: one face each, b has no holes, a has
        // one hole, areas near cell counts.
        let size = 48;
        let mut regions = vec![0u16; size * size];
        for y in 0..size {
            for x in 0..size {
                let dx = x as f32 + 0.5 - size as f32 / 2.0;
                let dy = y as f32 + 0.5 - size as f32 / 2.0;
                if dx * dx + dy * dy < 15.0 * 15.0 {
                    regions[y * size + x] = 1;
                }
            }
        }
        let mesh = BiomeMesh::build(&regions, size, size).unwrap();
        assert_triangulated(&mesh);
        assert_eq!(mesh.faces.len(), 2);
        let disc = mesh.faces.iter().find(|face| face.region == 1).unwrap();
        assert!(disc.holes.is_empty());
        assert!(
            (disc.area() - disc.cells as f64).abs() < 0.03 * disc.cells as f64,
            "disc area {} cells {}",
            disc.area(),
            disc.cells
        );
        // Simplification actually reduces vertex count well below
        // the raw staircase length.
        assert!(
            disc.outers.iter().map(Vec::len).sum::<usize>() < disc.cells,
            "disc vertices {}",
            disc.outers.iter().map(Vec::len).sum::<usize>()
        );
    }

    #[test]
    fn bay_touching_at_a_pinch_point_triangulates() {
        // b reaches the outside only through the diagonal pinch
        // point at (2, 1); a's ring touches itself there and the
        // bay lobe must not be filled as a.
        let mesh = build(&["aaaa", "abba", "aaab", "aaab"]);
        assert_triangulated(&mesh);
        assert_eq!(mesh.region_at([1.5, 2.5]), Some(1));
        assert_eq!(mesh.region_at([3.5, 0.5]), Some(1));
        assert_eq!(mesh.region_at([0.5, 0.5]), Some(0));
        let cells = cells_by_region(&mesh);
        assert_eq!(cells[&0], 12);
        assert_eq!(cells[&1], 4);
    }

    #[test]
    fn borders_are_emitted_once_per_shared_boundary() {
        let mesh = build(&["aabbcc", "aabbcc", "ddeeff", "ddeeff"]);
        assert_triangulated(&mesh);
        let mut seen = std::collections::BTreeSet::new();
        for segment in &mesh.borders {
            let key = (
                segment[0][0].to_bits(),
                segment[0][1].to_bits(),
                segment[1][0].to_bits(),
                segment[1][1].to_bits(),
            );
            let reverse = (key.2, key.3, key.0, key.1);
            assert!(seen.insert(key), "duplicate border {segment:?}");
            assert!(!seen.contains(&reverse), "reversed duplicate {segment:?}");
        }
        // The four-way junction at (2, 2) is one shared point.
        let endpoints = mesh
            .borders
            .iter()
            .flatten()
            .filter(|point| **point == [2.0, 2.0])
            .count();
        assert_eq!(endpoints, 4);
    }

    #[test]
    fn invalid_grid_is_rejected() {
        assert!(BiomeMesh::build(&[0, 1], 2, 2).is_none());
        assert!(BiomeMesh::build(&[], 0, 0).is_none());
        let mesh = BiomeMesh::build(&[REGION_NONE; 4], 2, 2).unwrap();
        assert!(mesh.faces.is_empty());
        assert_eq!(mesh.region_at([0.5, 0.5]), None);
    }
}
