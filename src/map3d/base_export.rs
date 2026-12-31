//! Export a planned base as one binary glTF (`.glb`) model.
//!
//! Imported planner meshes use Unity coordinates. glTF is right-handed
//! with Y up, so export reflects Z, reverses triangle winding and
//! converts each instance rotation to the equivalent glTF rotation. Unique
//! meshes, materials and PNG textures are shared between instances.

use super::planner::{Instance, glass_preview_alpha, planner_material_policy, preview_glass};
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_GLB_BYTES: usize = 2_000_000_000;
const MAX_TEXTURE_BYTES: u64 = 300_000_000;

#[derive(Debug)]
pub(crate) struct ExportStats {
    pub path: PathBuf,
    pub pieces: usize,
    pub meshes: usize,
    pub textures: usize,
    pub skipped: usize,
}

#[derive(Default)]
struct Binary {
    bytes: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
}

impl Binary {
    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> Result<usize, String> {
        while !self.bytes.len().is_multiple_of(4) {
            self.bytes.push(0);
        }
        let offset = self.bytes.len();
        let end = offset
            .checked_add(bytes.len())
            .filter(|end| *end <= MAX_GLB_BYTES)
            .ok_or("This base is too large to export as one GLB model.")?;
        self.bytes.reserve(end - offset);
        self.bytes.extend_from_slice(bytes);
        let mut view = json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": bytes.len(),
        });
        if let Some(target) = target {
            view["target"] = json!(target);
        }
        self.views.push(view);
        Ok(self.views.len() - 1)
    }

    fn accessor(
        &mut self,
        view: usize,
        offset: usize,
        component_type: u32,
        count: usize,
        kind: &str,
        min_max: Option<([f32; 3], [f32; 3])>,
    ) -> usize {
        let mut accessor = json!({
            "bufferView": view,
            "byteOffset": offset,
            "componentType": component_type,
            "count": count,
            "type": kind,
        });
        if let Some((min, max)) = min_max {
            accessor["min"] = json!(min);
            accessor["max"] = json!(max);
        }
        self.accessors.push(accessor);
        self.accessors.len() - 1
    }
}

struct LoadedMesh {
    mesh: Mesh,
    surface: Option<ModelSurface>,
}

fn load_mesh(root: &Path, name: &str) -> Result<LoadedMesh, String> {
    let relative = Path::new(name);
    if !relative.starts_with("base-planner-models")
        || relative.is_absolute()
        || !crate::common::all_components_normal(relative)
    {
        return Err(format!("Invalid base model path: {name}"));
    }
    let root = root
        .canonicalize()
        .map_err(|_| "Import Base Planning data before exporting a model.".to_owned())?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|_| format!("Base model is missing: {name}. Reimport Base Planning data."))?;
    if !path.starts_with(&root) {
        return Err("Base model is outside the imported data folder.".into());
    }
    let mesh = read_authored_mesh(&path)?;
    let (mesh, surface) = model_surface_folder_export(
        &path,
        &root,
        &root.join("base-planner-models/textures"),
        mesh,
    )?;
    Ok(LoadedMesh { mesh, surface })
}

fn vertex_values(mesh: &Mesh, offset: usize, reflect_z: bool) -> (Vec<u8>, [f32; 3], [f32; 3]) {
    let mut bytes = Vec::with_capacity(mesh.vertices.len() / 2);
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for vertex in mesh.vertices.as_chunks::<24>().0 {
        let mut value: [f32; 3] = std::array::from_fn(|i| {
            f32::from_ne_bytes(
                vertex[offset + i * 4..offset + i * 4 + 4]
                    .try_into()
                    .unwrap(),
            )
        });
        if reflect_z {
            value[2] = -value[2];
        }
        if offset == 12 {
            let length = value.iter().map(|v| v * v).sum::<f32>().sqrt();
            if length > 1e-8 {
                value = value.map(|v| v / length);
            } else {
                value = [0., 1., 0.];
            }
        }
        for i in 0..3 {
            min[i] = min[i].min(value[i]);
            max[i] = max[i].max(value[i]);
            bytes.extend_from_slice(&value[i].to_le_bytes());
        }
    }
    (bytes, min, max)
}

fn texture_bytes(root: &Path, name: &str) -> Result<Vec<u8>, String> {
    if !crate::common::single_component(Path::new(name)) || !name.ends_with(".png") {
        return Err(format!("Invalid base texture path: {name}"));
    }
    let root = root
        .canonicalize()
        .map_err(|_| "Import Base Planning data before exporting a model.".to_owned())?;
    let path = root
        .join("base-planner-models/textures")
        .join(name)
        .canonicalize()
        .map_err(|_| format!("Base texture is missing: {name}. Reimport Base Planning data."))?;
    if !path.starts_with(&root) {
        return Err("Base texture is outside the imported data folder.".into());
    }
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > MAX_TEXTURE_BYTES {
        return Err(format!("Base texture is too large to export: {name}"));
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(format!("Base texture is not a PNG: {name}"));
    }
    Ok(bytes)
}

/// The destination a chosen path actually exports to: a non-`.glb`
/// extension is replaced. That adjusted destination was never shown
/// in a save dialog, so overwriting an existing file there was
/// never confirmed.
pub(crate) fn glb_destination(path: &Path) -> PathBuf {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("glb"))
    {
        path.to_owned()
    } else {
        path.with_extension("glb")
    }
}

pub(crate) fn write_glb(
    root: &Path,
    name: &str,
    instances: &[Instance],
    path: &Path,
) -> Result<ExportStats, String> {
    let instances: Vec<&Instance> = instances.iter().filter(|i| !i.mesh.is_empty()).collect();
    if instances.is_empty() {
        return Err("This base has no modelled pieces to export.".into());
    }
    let adjusted = glb_destination(path) != path;
    let path = glb_destination(path);
    if adjusted && std::fs::symlink_metadata(&path).is_ok() {
        return Err(format!(
            "{} already exists. Choose that .glb filename directly to confirm replacing it.",
            path.display()
        ));
    }

    let mut binary = Binary::default();
    let mut meshes = Vec::new();
    let mut mesh_index = BTreeMap::<String, Option<usize>>::new();
    let mut materials = Vec::new();
    let mut material_index = BTreeMap::<String, usize>::new();
    let mut textures = Vec::new();
    let mut images = Vec::new();
    let mut texture_index = BTreeMap::<String, usize>::new();

    let mut material_for = |binary: &mut Binary,
                            material: Option<&SurfaceMaterial>|
     -> Result<Option<usize>, String> {
        let Some(material) = material else {
            return Ok(None);
        };
        let policy = planner_material_policy(
            &material.material_name,
            &material.shader_name,
            material.policy,
        );
        if policy.hidden {
            return Ok(None);
        }
        // Glass exports as tint only, matching the planner: its
        // albedo texture is a shared interior atlas on room panes
        // and would paint an opaque panel across the opening.
        let glass = preview_glass(
            &material.material_name,
            &material.shader_name,
            policy.hidden,
        );
        let mut color = material.color;
        if glass {
            color[3] = glass_preview_alpha(color[3]);
        }
        let texture_name = if glass {
            None
        } else {
            material.texture.as_ref()
        };
        let key = format!(
            "{:?}|{:?}|{}|{}|{}|{}",
            texture_name,
            color.map(f32::to_bits),
            policy.alpha_mode,
            policy.cutoff.to_bits(),
            policy.cull_mode,
            material.material_name,
        );
        if let Some(index) = material_index.get(&key) {
            return Ok(Some(*index));
        }
        let texture = if let Some(texture_name) = texture_name {
            if let Some(index) = texture_index.get(texture_name) {
                Some(*index)
            } else {
                let bytes = texture_bytes(root, texture_name)?;
                let view = binary.view(&bytes, None)?;
                images.push(json!({
                    "name": texture_name,
                    "mimeType": "image/png",
                    "bufferView": view,
                }));
                textures.push(json!({
                    "name": texture_name,
                    "sampler": 0,
                    "source": images.len() - 1,
                }));
                let index = textures.len() - 1;
                texture_index.insert(texture_name.clone(), index);
                Some(index)
            }
        } else {
            None
        };
        let mut pbr = json!({
            "baseColorFactor": [
                color[0].clamp(0., 4.),
                color[1].clamp(0., 4.),
                color[2].clamp(0., 4.),
                color[3].clamp(0., 1.),
            ],
            "metallicFactor": 0.0,
            "roughnessFactor": 1.0,
        });
        if let Some(texture) = texture {
            pbr["baseColorTexture"] = json!({ "index": texture });
        }
        let mut value = json!({
            "pbrMetallicRoughness": pbr,
            "doubleSided": policy.cull_mode == 0,
        });
        if !material.material_name.is_empty() {
            value["name"] = json!(material.material_name);
        }
        match policy.alpha_mode {
            1 => {
                value["alphaMode"] = json!("MASK");
                value["alphaCutoff"] = json!(policy.cutoff.clamp(0., 1.));
            }
            2 => value["alphaMode"] = json!("BLEND"),
            _ => {}
        }
        materials.push(value);
        let index = materials.len() - 1;
        material_index.insert(key, index);
        Ok(Some(index))
    };

    for instance in &instances {
        if mesh_index.contains_key(&instance.mesh) {
            continue;
        }
        let loaded = load_mesh(root, &instance.mesh)?;
        let mesh = &loaded.mesh;
        let vertex_count = mesh.vertices.len() / 24;
        let (positions, min, max) = vertex_values(mesh, 0, true);
        let (normals, _, _) = vertex_values(mesh, 12, true);
        let position_view = binary.view(&positions, Some(34962))?;
        let normal_view = binary.view(&normals, Some(34962))?;
        let position_accessor = binary.accessor(
            position_view,
            0,
            5126,
            vertex_count,
            "VEC3",
            Some((min, max)),
        );
        let normal_accessor = binary.accessor(normal_view, 0, 5126, vertex_count, "VEC3", None);
        let uv_accessor = if let Some(surface) = &loaded.surface {
            // Surface UVs already carry each material's scale/offset
            // and the V flip from Unity's bottom-left origin to the
            // PNG's top-left origin. glTF UVs also use the top-left
            // origin, so export them exactly as the planner samples
            // them; flipping V again mirrored every texture.
            let mut uv = Vec::with_capacity(surface.uv_bytes.len());
            for pair in surface.uv_bytes.as_chunks::<8>().0 {
                let u = f32::from_ne_bytes(pair[..4].try_into().unwrap());
                let v = f32::from_ne_bytes(pair[4..].try_into().unwrap());
                uv.extend_from_slice(&u.to_le_bytes());
                uv.extend_from_slice(&v.to_le_bytes());
            }
            let view = binary.view(&uv, Some(34962))?;
            Some(binary.accessor(view, 0, 5126, vertex_count, "VEC2", None))
        } else {
            None
        };

        let batches: Vec<(usize, usize, Option<&SurfaceMaterial>)> =
            if let Some(surface) = &loaded.surface {
                surface
                    .batches
                    .iter()
                    .map(|batch| {
                        (
                            batch.start as usize,
                            batch.count as usize,
                            Some(&surface.materials[batch.material]),
                        )
                    })
                    .collect()
            } else {
                vec![(0, mesh.count as usize, None)]
            };
        let mut indices = vec![0u8; mesh.count as usize * 4];
        let mut primitives = Vec::new();
        // Material creation can append texture buffer views, so resolve
        // every batch before appending this mesh's index view.
        let mut batch_materials = Vec::with_capacity(batches.len());
        for (_, _, material) in &batches {
            batch_materials.push(material_for(&mut binary, *material)?);
        }
        for ((start, count, material), material_index) in batches.iter().zip(batch_materials) {
            let policy = material.map(|material| {
                planner_material_policy(
                    &material.material_name,
                    &material.shader_name,
                    material.policy,
                )
            });
            if policy.is_some_and(|policy| policy.hidden) {
                continue;
            }
            // Reflecting Z reverses winding. A front-culled source
            // material renders its back faces, which are the front
            // faces after that reflection, so it keeps source order.
            let reverse = policy.is_none_or(|policy| policy.cull_mode != 1);
            for triangle in 0..count / 3 {
                let at = start + triangle * 3;
                let ids: [u32; 3] = std::array::from_fn(|i| {
                    u32::from_ne_bytes(
                        mesh.indices[(at + i) * 4..(at + i) * 4 + 4]
                            .try_into()
                            .unwrap(),
                    )
                });
                let ids = if reverse {
                    [ids[0], ids[2], ids[1]]
                } else {
                    ids
                };
                for (i, id) in ids.iter().enumerate() {
                    indices[(at + i) * 4..(at + i) * 4 + 4].copy_from_slice(&id.to_le_bytes());
                }
            }
            let mut primitive = json!({
                "attributes": {
                    "POSITION": position_accessor,
                    "NORMAL": normal_accessor,
                },
                "mode": 4,
            });
            if let Some(uv) = uv_accessor {
                primitive["attributes"]["TEXCOORD_0"] = json!(uv);
            }
            if let Some(material) = material_index {
                primitive["material"] = json!(material);
            }
            primitives.push((primitive, *start, *count));
        }
        if primitives.is_empty() {
            mesh_index.insert(instance.mesh.clone(), None);
            continue;
        }
        let index_view = binary.view(&indices, Some(34963))?;
        let primitives: Vec<Value> = primitives
            .into_iter()
            .map(|(mut primitive, start, count)| {
                primitive["indices"] =
                    json!(binary.accessor(index_view, start * 4, 5125, count, "SCALAR", None));
                primitive
            })
            .collect();
        meshes.push(json!({
            "name": Path::new(&instance.mesh)
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy(),
            "primitives": primitives,
        }));
        mesh_index.insert(instance.mesh.clone(), Some(meshes.len() - 1));
    }

    let mut nodes = Vec::new();
    let mut children = Vec::new();
    let mut skipped = 0;
    for instance in &instances {
        let Some(Some(mesh)) = mesh_index.get(&instance.mesh) else {
            skipped += 1;
            continue;
        };
        // Reflecting Z conjugates the Unity rotation: x/y quaternion
        // components change sign, z/w do not. This preserves pitch and
        // roll for free placements as well as ordinary yaw.
        let [x, y, z, w] = crate::base_planner_rules::normalize_quaternion(instance.rotation)
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        children.push(nodes.len() + 1);
        nodes.push(json!({
            "name": if instance.name.is_empty() { "Base Piece" } else { &instance.name },
            "mesh": mesh,
            "translation": [instance.position[0], instance.position[1], -instance.position[2]],
            "rotation": [-x, -y, z, w],
        }));
    }
    if children.is_empty() {
        return Err("This base has no modelled pieces to export.".into());
    }
    let root_name = if name.trim().is_empty() {
        "Atlas Base"
    } else {
        name.trim()
    };
    nodes.insert(
        0,
        json!({
            "name": root_name,
            "children": children,
        }),
    );

    let mut document = json!({
        "asset": {
            "version": "2.0",
            "generator": "Atlas",
        },
        "scene": 0,
        "scenes": [{ "name": root_name, "nodes": [0] }],
        "nodes": nodes,
        "meshes": meshes,
        "buffers": [{ "byteLength": binary.bytes.len() }],
        "bufferViews": binary.views,
        "accessors": binary.accessors,
    });
    if !materials.is_empty() {
        document["materials"] = json!(materials);
    }
    if !textures.is_empty() {
        document["samplers"] = json!([{
            "magFilter": 9729,
            "minFilter": 9987,
            "wrapS": 10497,
            "wrapT": 10497,
        }]);
        document["textures"] = json!(textures);
        document["images"] = json!(images);
    }

    let mut json_chunk = serde_json::to_vec(&document).map_err(|e| e.to_string())?;
    while !json_chunk.len().is_multiple_of(4) {
        json_chunk.push(b' ');
    }
    while !binary.bytes.len().is_multiple_of(4) {
        binary.bytes.push(0);
    }
    let total = 12usize
        .checked_add(8 + json_chunk.len())
        .and_then(|size| size.checked_add(8 + binary.bytes.len()))
        .filter(|size| *size <= MAX_GLB_BYTES)
        .ok_or("This base is too large to export as one GLB model.")?;
    let mut glb = Vec::with_capacity(total);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total as u32).to_le_bytes());
    glb.extend_from_slice(&(json_chunk.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json_chunk);
    glb.extend_from_slice(&(binary.bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(b"BIN\0");
    glb.extend_from_slice(&binary.bytes);

    if adjusted {
        // No-overwrite create: the adjusted destination must not
        // silently replace a file created after the check above.
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Cannot export this model: {error}"))?;
        }
        crate::persistence::create_new(&path, &glb).map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                format!(
                    "{} already exists. Choose that .glb filename directly to confirm replacing it.",
                    path.display()
                )
            } else {
                format!("Cannot export this model: {error}")
            }
        })?;
    } else {
        crate::persistence::write_bytes(&path, &glb)
            .map_err(|error| format!("Cannot export this model: {error}"))?;
    }
    Ok(ExportStats {
        path,
        pieces: children.len(),
        meshes: meshes.len(),
        textures: textures.len(),
        skipped,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_mesh(root: &Path) {
        let folder = root.join("base-planner-models");
        std::fs::create_dir_all(folder.join("textures")).unwrap();
        let vertices: [[f32; 6]; 6] = [
            [0., 0., 0., 0., 0., 1.],
            [1., 0., 0., 0., 0., 1.],
            [0., 1., 1., 0., 0., 1.],
            [2., 0., 0., 0., 1., 0.],
            [3., 0., 0., 0., 1., 0.],
            [2., 1., 0., 0., 1., 0.],
        ];
        let mut bytes = b"ATLAS3D1".to_vec();
        bytes.extend_from_slice(&6u32.to_le_bytes());
        bytes.extend_from_slice(&6u32.to_le_bytes());
        for value in [0f32, 0., 0., 3., 1., 1.] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        for vertex in vertices {
            for value in vertex {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        for index in 0..6u32 {
            bytes.extend_from_slice(&index.to_le_bytes());
        }
        std::fs::write(folder.join("room.bin"), bytes).unwrap();
        std::fs::write(
            folder.join("textures/room.json"),
            serde_json::to_vec(&json!({
                "uv": [[0.,0.],[1.,0.],[0.,1.],[0.,0.],[1.,0.],[0.,1.]],
                "materials": [
                    {
                        "texture": "glass.png",
                        "scale": [0.5, 0.25],
                        "offset": [0.25, 0.5],
                        "color": [0.5, 0.75, 1.0, 0.4],
                        "material_name": "Glass",
                        "shader_name": "Transparent",
                        "alpha_mode": 2,
                        "cull_mode": 2
                    },
                    {
                        "texture": "glass.png",
                        "color": [1.,1.,1.,1.],
                        "material_name": "Wall",
                        "shader_name": "Opaque",
                        "alpha_mode": 0,
                        "cull_mode": 2
                    }
                ],
                "batches": [
                    {"start": 0, "count": 3, "material": 0},
                    {"start": 3, "count": 3, "material": 1}
                ]
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::write(
            folder.join("textures/glass.png"),
            b"\x89PNG\r\n\x1a\nsynthetic",
        )
        .unwrap();
    }

    fn instance(id: u64, position: [f32; 3], yaw: f32) -> Instance {
        Instance {
            id,
            name: "Multipurpose Room".into(),
            mesh: "base-planner-models/room.bin".into(),
            position,
            rotation: Instance::yaw_rotation(yaw),
            bounds: [0.; 6],
            color: [1.; 3],
        }
    }

    #[test]
    fn glb_shares_meshes_and_textures_and_converts_transforms() {
        let root = std::env::temp_dir().join(format!("atlas-glb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        write_mesh(&root);
        let stats = write_glb(
            &root,
            "Home",
            &[
                instance(1, [10., -20., 30.], 90.),
                instance(2, [20., -20., 30.], 0.),
            ],
            &root.join("home.model"),
        )
        .unwrap();
        assert_eq!(stats.path, root.join("home.glb"));
        assert_eq!((stats.pieces, stats.meshes, stats.textures), (2, 1, 1));
        let glb = std::fs::read(&stats.path).unwrap();
        assert_eq!(&glb[..4], b"glTF");
        assert_eq!(
            u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize,
            glb.len()
        );
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let document: Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();
        assert_eq!(document["asset"]["version"], "2.0");
        assert_eq!(document["nodes"].as_array().unwrap().len(), 3);
        assert_eq!(
            document["nodes"][1]["translation"],
            json!([10., -20., -30.])
        );
        let rotation = document["nodes"][1]["rotation"].as_array().unwrap();
        assert!((rotation[1].as_f64().unwrap() + std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert_eq!(
            document["meshes"][0]["primitives"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(document["materials"][0]["alphaMode"], "BLEND");
        // Glass is double-sided tint only: no atlas texture, and
        // the wall material still shares the exported image.
        assert_eq!(document["materials"][0]["doubleSided"], true);
        assert!(
            document["materials"][0]["pbrMetallicRoughness"]
                .get("baseColorTexture")
                .is_none()
        );
        assert_eq!(document["materials"][1]["doubleSided"], false);
        assert!(
            document["materials"][1]["pbrMetallicRoughness"]
                .get("baseColorTexture")
                .is_some()
        );
        assert_eq!(document["images"][0]["mimeType"], "image/png");

        let binary_at = 20 + json_len + 8;
        let index_accessor = document["meshes"][0]["primitives"][0]["indices"]
            .as_u64()
            .unwrap() as usize;
        let index_view = document["accessors"][index_accessor]["bufferView"]
            .as_u64()
            .unwrap() as usize;
        let index_offset = document["bufferViews"][index_view]["byteOffset"]
            .as_u64()
            .unwrap() as usize;
        let indices: Vec<u32> = (0..3)
            .map(|i| {
                u32::from_le_bytes(
                    glb[binary_at + index_offset + i * 4..binary_at + index_offset + i * 4 + 4]
                        .try_into()
                        .unwrap(),
                )
            })
            .collect();
        assert_eq!(indices, [0, 2, 1]);

        let uv_accessor = document["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"]
            .as_u64()
            .unwrap() as usize;
        let uv_view = document["accessors"][uv_accessor]["bufferView"]
            .as_u64()
            .unwrap() as usize;
        let uv_offset = document["bufferViews"][uv_view]["byteOffset"]
            .as_u64()
            .unwrap() as usize;
        // Exported UVs match the planner's sampling exactly: the
        // material scale/offset is baked in once, and V is flipped
        // once from Unity's bottom-left origin to the PNG/glTF
        // top-left origin. Source UVs [0,0], [1,0], [0,1] with
        // scale [0.5,0.25] and offset [0.25,0.5] therefore export
        // as below; flipping V again mirrored the texture.
        let exported_uv: Vec<[f32; 2]> = (0..3)
            .map(|i| {
                let at = binary_at + uv_offset + i * 8;
                [
                    f32::from_le_bytes(glb[at..at + 4].try_into().unwrap()),
                    f32::from_le_bytes(glb[at + 4..at + 8].try_into().unwrap()),
                ]
            })
            .collect();
        assert_eq!(exported_uv, [[0.25, 0.5], [0.75, 0.5], [0.25, 0.25]]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn glb_adjusted_destination_never_silently_overwrites() {
        let root = std::env::temp_dir().join(format!(
            "atlas-glb-adjusted-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&root);
        write_mesh(&root);
        std::fs::write(root.join("home.glb"), b"keep me").unwrap();
        // Chosen home.model adjusts to existing home.glb: refused.
        let error = write_glb(
            &root,
            "Home",
            &[instance(1, [0.; 3], 0.)],
            &root.join("home.model"),
        )
        .unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read(root.join("home.glb")).unwrap(), b"keep me");
        // Choosing home.glb directly confirms replacing it.
        write_glb(
            &root,
            "Home",
            &[instance(1, [0.; 3], 0.)],
            &root.join("home.glb"),
        )
        .unwrap();
        assert_eq!(&std::fs::read(root.join("home.glb")).unwrap()[..4], b"glTF");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn glb_missing_model_is_an_error_not_a_partial_export() {
        let root = std::env::temp_dir().join(format!("atlas-glb-missing-{}", std::process::id()));
        std::fs::create_dir_all(root.join("base-planner-models")).unwrap();
        let error = write_glb(
            &root,
            "Home",
            &[instance(1, [0.; 3], 0.)],
            &root.join("home.glb"),
        )
        .unwrap_err();
        assert!(error.contains("Base model is missing"), "{error}");
        assert!(!root.join("home.glb").exists());
        std::fs::remove_dir_all(root).unwrap();
    }
}
