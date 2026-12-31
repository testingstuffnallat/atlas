//! Optional facility models share one authored world-space record across all views.
use crate::{Atlas, MapLayer, aurora};
use eframe::egui;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::Path,
    sync::{OnceLock, mpsc},
};
#[derive(serde::Deserialize)]
pub struct Record {
    pub id: String,
    #[serde(skip)]
    pub dataset: String,
    #[serde(skip)]
    pub material_version: u32,
    #[serde(default)]
    pub facility: String,
    pub bounds_xyz: [f32; 6],
    pub category: String,
    pub name: String,
    pub mesh: String,
    pub positions: Vec<[f32; 3]>,
    pub polygons: Vec<Vec<[f32; 2]>>,
    #[serde(flatten)]
    pub projection: aurora::ProjectionInfo,
    #[serde(skip)]
    triangles: OnceLock<Vec<[[f32; 2]; 3]>>,
}
impl Record {
    pub fn key(&self) -> &str {
        if self.facility.is_empty() {
            &self.id
        } else {
            &self.facility
        }
    }
    pub fn visible(&self, a: &Atlas) -> bool {
        let enabled = match self.category.as_str() {
            "alien" => a.alien_bases,
            "degasi" => a.degasi_bases,
            "wreck" => a.render_wrecks,
            "lifepod" => a.render_lifepods,
            "prop" => a.render_props,
            _ => false,
        };
        a.object_renders_enabled
            && enabled
            && self.positions.iter().any(|p| {
                // Large authored rooms can have pivots in a neighbouring
                // terrain cell. Their named facility determines the main
                // biome layer, including the aquarium below the ALZ floor.
                let layer = match self.key() {
                    "alien-prison" => MapLayer::DeepestCaves,
                    "alien-thermal" => MapLayer::DeepCaves,
                    "alien-research" => MapLayer::MidCaves,
                    _ => a.saved_layer(*p, None),
                };
                a.in_layer(*p, layer, None)
            })
    }
    pub fn textured(&self, a: &Atlas) -> bool {
        a.object_renders_enabled
            && match self.category.as_str() {
                "alien" => a.alien_base_textures,
                "degasi" => a.degasi_base_textures,
                _ => a.object_textures,
            }
    }
    pub fn colour(&self) -> egui::Color32 {
        // Same muted categorical palette as the map categories.
        match self.category.as_str() {
            "alien" => crate::map_category::PRECURSOR,
            "lifepod" => crate::map_category::LIFEPOD,
            "prop" => crate::ui_polish::MUTED(),
            _ => crate::map_category::LARGE_WRECK,
        }
    }
    pub fn triangles(&self) -> &[[[f32; 2]; 3]] {
        self.triangles
            .get_or_init(|| aurora::triangulate(&self.polygons))
    }
    pub fn paint_fill(&self, painter: &egui::Painter, screen: impl Fn(f32, f32) -> egui::Pos2) {
        let mut mesh = egui::Mesh::default();
        let c = self.colour();
        let c = egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), 77);
        for tri in self.triangles() {
            let base = mesh.vertices.len() as u32;
            for p in tri {
                mesh.colored_vertex(screen(p[0], p[1]), c);
            }
            mesh.indices.extend([base, base + 1, base + 2]);
        }
        painter.add(egui::Shape::mesh(mesh));
    }
}
#[cfg(test)]
pub fn read_index(root: &Path) -> Result<Vec<Record>, String> {
    read_dataset(root, "base-models")
}
pub fn read_indexes(root: &Path) -> Result<Vec<Record>, String> {
    let mut records = Vec::new();
    for dataset in ["base-models", "object-models"] {
        if root.join(dataset).join("index.json").is_file() {
            records.extend(read_dataset(root, dataset)?);
        }
    }
    Ok(records)
}
fn read_dataset(root: &Path, dataset: &str) -> Result<Vec<Record>, String> {
    #[derive(serde::Deserialize)]
    struct Index {
        schema_version: u32,
        #[serde(default)]
        material_version: u32,
        models: Vec<Record>,
    }
    let path = root.join(dataset).join("index.json");
    let meta = path
        .metadata()
        .map_err(|_| "Import Precursor and Degasi Base Models in Import Data.".to_string())?;
    if meta.len() > 32 * 1024 * 1024 {
        return Err("Base model index exceeds budget".into());
    }
    let mut index: Index = serde_json::from_reader(std::io::BufReader::new(
        std::fs::File::open(path).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())?;
    if index.schema_version != 1 || index.models.len() > 8192 {
        return Err("Unsupported base model index".into());
    }
    let mut ids = BTreeSet::new();
    for r in &mut index.models {
        r.dataset = dataset.to_owned();
        r.material_version = index.material_version;
        if r.name.is_empty()
            || !ids.insert(&r.id)
            || !r.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            || !crate::common::single_component(Path::new(&r.mesh))
            || r.positions.is_empty()
            || !r
                .positions
                .iter()
                .flatten()
                .chain(r.bounds_xyz.iter())
                .all(|v| v.is_finite())
            || (0..3).any(|i| r.bounds_xyz[i] > r.bounds_xyz[i + 3])
            || !r.polygons.iter().flatten().flatten().all(|v| v.is_finite())
            || !matches!(
                r.category.as_str(),
                "alien" | "degasi" | "wreck" | "lifepod" | "prop"
            )
        {
            return Err("Invalid base model record".into());
        }
    }
    Ok(index.models)
}
#[derive(Default)]
pub struct Models {
    records: Vec<Record>,
    attempted: bool,
    index: Option<mpsc::Receiver<Result<Vec<Record>, String>>>,
    images: BTreeMap<String, (aurora::Projection, egui::TextureHandle)>,
    image_order: VecDeque<String>,
    attempted_images: BTreeSet<String>,
    image: Option<mpsc::Receiver<(String, Result<aurora::Projection, String>)>>,
    pub error: Option<String>,
}
impl Models {
    pub fn records(&self) -> &[Record] {
        &self.records
    }
    pub fn poll(&mut self, ctx: &egui::Context) {
        if !self.attempted {
            self.attempted = true;
            let (tx, rx) = mpsc::channel();
            self.index = Some(rx);
            let ctx = ctx.clone();
            let root = crate::storage::data_dir();
            std::thread::spawn(move || {
                let _ = tx.send(read_indexes(&root));
                ctx.request_repaint();
            });
        }
        if let Some(result) = crate::worker::poll(&mut self.index) {
            match result {
                Ok(Ok(records)) => self.records = records,
                Ok(Err(e)) => self.error = Some(e),
                Err(e) => self.error = Some(e.into()),
            }
        }
        if let Some(polled) = crate::worker::poll(&mut self.image) {
            let (id, result) = match polled {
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
                    let texture =
                        ctx.load_texture(format!("base-{id}"), image, egui::TextureOptions::LINEAR);
                    // Bound retained projection images: each holds
                    // CPU pixels plus a GPU texture, and the map
                    // otherwise keeps every structure ever shown.
                    const MAX_IMAGES: usize = 32;
                    const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;
                    self.image_order.retain(|key| key != &id);
                    self.image_order.push_back(id.clone());
                    self.images.insert(id, (p, texture));
                    let bytes =
                        |images: &BTreeMap<String, (aurora::Projection, egui::TextureHandle)>| {
                            images
                                .values()
                                .map(|(p, _)| p.pixels.as_raw().len() * 2)
                                .sum::<usize>()
                        };
                    while self.images.len() > MAX_IMAGES || bytes(&self.images) > MAX_IMAGE_BYTES {
                        let Some(old) = self.image_order.pop_front() else {
                            break;
                        };
                        if self.images.remove(&old).is_some() {
                            self.attempted_images.remove(&old);
                        }
                    }
                }
                Err(e) => self.error = Some(e),
            }
        }
    }
    pub fn ensure_images(&mut self, ctx: &egui::Context, ids: &[String]) {
        if self.image.is_some() {
            return;
        }
        if let Some(r) = self
            .records
            .iter()
            .find(|r| ids.contains(&r.id) && !self.attempted_images.contains(r.key()))
        {
            let id = r.key().to_owned();
            self.attempted_images.insert(id.clone());
            let info = r.projection.clone();
            let dataset = r.dataset.clone();
            let (tx, rx) = mpsc::channel();
            self.image = Some(rx);
            let ctx = ctx.clone();
            let root = crate::storage::data_dir();
            std::thread::spawn(move || {
                let _ = tx.send((id, aurora::read_image(&root.join(dataset), &info)));
                ctx.request_repaint();
            });
        }
    }
    pub fn paint(
        &self,
        r: &Record,
        painter: &egui::Painter,
        screen: impl Fn(f32, f32) -> egui::Pos2,
    ) -> bool {
        let Some((p, texture)) = self.images.get(r.key()) else {
            return false;
        };
        let b = p.bounds;
        painter.image(
            texture.id(),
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
    fn invalid_model_paths_and_categories_are_rejected() {
        let folder =
            std::env::temp_dir().join(format!("atlas-structure-index-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("base-models")).unwrap();
        let mut r = serde_json::json!({"id":"base-a","category":"alien","name":"Base","mesh":"a.bin","positions":[[0.,0.,0.]],"polygons":[],"bounds_xyz":[0.,0.,0.,1.,1.,1.],"image":"a.png","bounds":[0.,0.,1.,1.]});
        let write = |r: &serde_json::Value| {
            std::fs::write(
                folder.join("base-models/index.json"),
                serde_json::json!({"schema_version":1,"models":[r]}).to_string(),
            )
            .unwrap()
        };
        write(&r);
        assert_eq!(read_index(&folder).unwrap().len(), 1);
        r["mesh"] = "../outside.bin".into();
        write(&r);
        assert!(read_index(&folder).is_err());
        r["mesh"] = "a.bin".into();
        r["category"] = "unrecognised".into();
        write(&r);
        assert!(read_index(&folder).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
