//! Shared authored Aurora footprints and optional model projections.
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::{Arc, mpsc},
};

/// Ear clipping retains concavities; a triangle fan would paint outside the hull.
pub fn triangulate(rings: &[Vec<[f32; 2]>]) -> Vec<[[f32; 2]; 3]> {
    triangulate_checked(rings).0
}
/// Ear clipping with a degraded flag: true when a malformed or
/// self-intersecting remainder was dropped instead of filled, so
/// callers can label the outline incomplete rather than silently
/// painting a partial shape.
pub fn triangulate_checked(rings: &[Vec<[f32; 2]>]) -> (Vec<[[f32; 2]; 3]>, bool) {
    let cross = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut out = Vec::new();
    let mut degraded = false;
    for ring in rings {
        let mut p = ring.clone();
        p.dedup();
        if p.first() == p.last() {
            p.pop();
        }
        if p.len() < 3 {
            degraded = true;
            continue;
        }
        let area: f32 = (0..p.len())
            .map(|i| {
                let q = p[(i + 1) % p.len()];
                p[i][0] * q[1] - q[0] * p[i][1]
            })
            .sum();
        if area < 0. {
            p.reverse();
        }
        let mut ids: Vec<_> = (0..p.len()).collect();
        while ids.len() > 2 {
            let mut found = false;
            for j in 0..ids.len() {
                let a = p[ids[(j + ids.len() - 1) % ids.len()]];
                let b = p[ids[j]];
                let c = p[ids[(j + 1) % ids.len()]];
                if cross(a, b, c).abs() < 1e-5 {
                    ids.remove(j);
                    found = true;
                    break;
                }
                if cross(a, b, c) < 0. {
                    continue;
                }
                if ids.iter().copied().any(|k| {
                    let v = p[k];
                    v != a
                        && v != b
                        && v != c
                        && cross(a, b, v) >= -1e-5
                        && cross(b, c, v) >= -1e-5
                        && cross(c, a, v) >= -1e-5
                }) {
                    continue;
                }
                out.push([a, b, c]);
                ids.remove(j);
                found = true;
                break;
            }
            if !found {
                degraded = true;
                break;
            } // Reject malformed/self-intersecting remainder, never fan-fill it.
        }
    }
    (out, degraded)
}
#[derive(Clone, serde::Deserialize)]
pub struct ProjectionInfo {
    pub image: String,
    pub bounds: [f32; 4],
}
#[derive(serde::Deserialize)]
struct Index {
    schema_version: u32,
    states: BTreeMap<String, ProjectionInfo>,
}
pub struct Projection {
    pub pixels: Arc<image::RgbaImage>,
    pub bounds: [f32; 4],
}
pub fn read_projection(root: &Path, exploded: bool) -> Result<Projection, String> {
    let folder = root.join("aurora-models");
    let index: Index = serde_json::from_reader(std::io::BufReader::new(
        std::fs::File::open(folder.join("index.json"))
            .map_err(|_| "Import Aurora models and textures in Import data.".to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    if index.schema_version != 1 {
        return Err("Unsupported Aurora models".into());
    }
    let info = index
        .states
        .get(if exploded { "exploded" } else { "intact" })
        .ok_or("Missing Aurora state")?;
    read_image(&folder, info)
}
pub fn read_image(folder: &Path, info: &ProjectionInfo) -> Result<Projection, String> {
    if !crate::common::single_component(Path::new(&info.image))
        || !info.bounds.iter().all(|v| v.is_finite())
        || info.bounds[2] <= info.bounds[0]
        || info.bounds[3] <= info.bounds[1]
    {
        return Err("Invalid Aurora projection".into());
    }
    let path = folder.join(&info.image);
    if !path
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(folder.canonicalize().map_err(|e| e.to_string())?)
    {
        return Err("Invalid Aurora image path".into());
    }
    Ok(Projection {
        pixels: Arc::new(
            crate::common::decode_image_path(&path, 8192, 300_000_000, None)?.to_rgba8(),
        ),
        bounds: info.bounds,
    })
}
#[derive(Default)]
pub struct Projections {
    loaded: BTreeMap<bool, (Projection, egui::TextureHandle)>,
    attempted: BTreeSet<bool>,
    receiver: Option<mpsc::Receiver<(bool, Result<Projection, String>)>>,
    pub error: Option<String>,
    root: Option<std::path::PathBuf>,
}
impl Projections {
    /// Forget attempts and errors so the next ensure retries, for
    /// example after importing Aurora models.
    pub fn retry(&mut self) {
        self.attempted.clear();
        self.error = None;
    }
    pub fn ensure(&mut self, ctx: &egui::Context, exploded: bool) {
        // A reimport or profile switch changes the data root; a
        // failed load from the old root must not block the new one
        // for the rest of the session.
        let root = crate::storage::data_dir();
        if self.root.as_ref() != Some(&root) {
            self.root = Some(root);
            self.loaded.clear();
            self.attempted.clear();
            self.receiver = None;
            self.error = None;
        }
        if let Some(polled) = crate::worker::poll(&mut self.receiver) {
            let (state, result) = match polled {
                Ok(pair) => pair,
                Err(e) => {
                    self.error = Some(e.into());
                    return;
                }
            };
            match result {
                Ok(p) => {
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [p.pixels.width() as usize, p.pixels.height() as usize],
                        p.pixels.as_raw(),
                    );
                    let texture = ctx.load_texture(
                        format!("Aurora-{state}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.loaded.insert(state, (p, texture));
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
            }
        }
        if !self.attempted.contains(&exploded) && self.receiver.is_none() {
            self.attempted.insert(exploded);
            let (tx, rx) = mpsc::channel();
            self.receiver = Some(rx);
            let repaint = ctx.clone();
            let root = self.root.clone().unwrap_or_else(crate::storage::data_dir);
            std::thread::spawn(move || {
                let _ = tx.send((exploded, read_projection(&root, exploded)));
                repaint.request_repaint();
            });
        }
    }
    pub fn paint(
        &self,
        painter: &egui::Painter,
        exploded: bool,
        screen: impl Fn(f32, f32) -> egui::Pos2,
    ) -> bool {
        let Some((p, t)) = self.loaded.get(&exploded) else {
            return false;
        };
        let b = p.bounds;
        painter.image(
            t.id(),
            egui::Rect::from_two_pos(screen(b[0], b[3]), screen(b[2], b[1])),
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
            egui::Color32::WHITE,
        );
        true
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn malformed_ring_reports_degraded() {
        let (triangles, degraded) = triangulate_checked(&[vec![[0., 0.], [1., 0.]]]);
        assert!(triangles.is_empty() && degraded);
        let (_, degraded) = triangulate_checked(&[vec![[0., 0.], [2., 0.], [0., 2.]]]);
        assert!(!degraded);
    }
    #[test]
    fn concave_fill_preserves_projected_area() {
        let ring = vec![
            [0., 0.],
            [2., 0.],
            [2., 1.],
            [1., 1.],
            [1., 2.],
            [0., 2.],
            [0., 0.],
        ];
        let t = triangulate(&[ring]);
        assert_eq!(t.len(), 4);
        let area: f32 = t
            .iter()
            .map(|v| {
                ((v[1][0] - v[0][0]) * (v[2][1] - v[0][1])
                    - (v[2][0] - v[0][0]) * (v[1][1] - v[0][1]))
                    .abs()
                    * 0.5
            })
            .sum();
        assert!((area - 3.).abs() < 1e-5);
    }
    #[test]
    #[ignore = "requires a local Aurora footprint in ATLAS_AURORA_SHAPE"]
    fn actual_footprint_triangulation_preserves_area() {
        let path = std::env::var_os("ATLAS_AURORA_SHAPE").unwrap();
        let shape: crate::Footprint =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for state in [false, true] {
            let rings = if state {
                &shape.polygons
            } else {
                &shape.intact_polygons
            };
            let expected: f64 = rings
                .iter()
                .map(|p| {
                    (0..p.len())
                        .map(|i| {
                            let q = p[(i + 1) % p.len()];
                            p[i][0] as f64 * q[1] as f64 - q[0] as f64 * p[i][1] as f64
                        })
                        .sum::<f64>()
                        .abs()
                        * 0.5
                })
                .sum();
            let triangles = shape.triangles(state);
            let actual: f64 = triangles
                .iter()
                .map(|v| {
                    let a = v[0].map(f64::from);
                    let b = v[1].map(f64::from);
                    let c = v[2].map(f64::from);
                    ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5
                })
                .sum();
            assert!(
                (expected - actual).abs() < expected * 0.001,
                "{state}: area {expected} vs {actual}"
            );
        }
    }
}
