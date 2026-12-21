//! Local web map server, started and stopped from Settings → Debug.
//!
//! The page itself lives in `web-map/` at the repository root and is
//! embedded as UI code only. Every data response is built at runtime
//! from the already-imported map cache when the server starts (layer
//! images are baked lazily on first request and cached in memory);
//! no game data is compiled in, written to disk, or served from the
//! repository. Terrain textures, object models and save data are
//! never read here.
//!
//! The server binds loopback only on an ephemeral port and requires
//! a random token in the URL path, so other local processes and web
//! pages cannot casually read the imported map data.

use atlas_core::{
    CaveBatch, MapLayer, Metadata, assets, classify_layer, map_index, placements, slots,
    spawn_probabilities,
};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

const INDEX_HTML: &str = include_str!("../web-map/index.html");
const APP_JS: &str = include_str!("../web-map/app.js");
const STYLE_CSS: &str = include_str!("../web-map/style.css");
/// Longest side of a baked layer image. The desktop map keeps full
/// import resolution; the browser only needs a legible overview and
/// object markers carry the detail.
const MAX_IMAGE_SIDE: usize = 1024;
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Runtime snapshot built from the imported cache at server start.
struct Data {
    meta: Metadata,
    meta_json: Vec<u8>,
    objects_bin: Vec<u8>,
    sites_json: Vec<u8>,
    images: Mutex<BTreeMap<String, Arc<Vec<u8>>>>,
}

impl Data {
    fn from_imported() -> Result<Self, String> {
        if !assets::is_loaded() {
            return Err(
                "No imported map data is loaded yet. Import a game and open the Map first.".into(),
            );
        }
        let meta: Metadata = serde_json::from_str(assets::text("metadata.json"))
            .map_err(|e| format!("Imported metadata is unreadable: {e}"))?;
        let batch_list: Vec<CaveBatch> = serde_json::from_str(assets::text("cave-batches.json"))
            .map_err(|e| format!("Imported cave batches are unreadable: {e}"))?;
        let batches: BTreeMap<_, _> = batch_list.into_iter().map(|b| (b.batch, b.biome)).collect();
        // Placed objects, with the desktop layer classification
        // appended so the page can filter by layer without save data.
        let mut objects_bin = Vec::new();
        for object in placements(assets::bytes("objects.bin"))? {
            for value in object.position {
                objects_bin.extend_from_slice(&value.to_le_bytes());
            }
            objects_bin.extend_from_slice(&(object.entity as u32).to_le_bytes());
            objects_bin.extend_from_slice(&(object.source as u32).to_le_bytes());
            let layer = classify_layer(&meta, &batches, object.position, None);
            objects_bin.extend_from_slice(&(layer.index() as u32).to_le_bytes());
        }
        let layers: Vec<_> = MapLayer::MAJOR
            .into_iter()
            .map(|layer| {
                serde_json::json!({
                    "id": layer.id(),
                    "name": meta.layer_name(layer),
                })
            })
            .collect();
        let types: Vec<_> = meta
            .types
            .iter()
            .map(|t| serde_json::json!({"id": t.id, "name": t.name, "tech": t.tech, "prefab": t.prefab}))
            .collect();
        let meta_json = serde_json::to_vec(&serde_json::json!({
            "game": meta.game().map(|g| g.label()).unwrap_or("Atlas"),
            "width": meta.width,
            "height": meta.height,
            "world_size": meta.world_size,
            "origin": meta.origin,
            "biomes": meta.biomes,
            "layers": layers,
            "types": types,
            "sources": meta.sources,
        }))
        .map_err(|e| e.to_string())?;
        // Authored sites only, trimmed to what the map draws.
        let sites: serde_json::Value = serde_json::from_str(assets::text("overlay-sites.json"))
            .unwrap_or_else(|_| serde_json::json!({"sites": []}));
        let trimmed: Vec<_> = sites["sites"]
            .as_array()
            .map(|sites| {
                sites
                    .iter()
                    .map(|site| {
                        serde_json::json!({
                            "name": site["name"],
                            "kind": site["kind"],
                            "position_xyz": site["position_xyz"],
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let sites_json = serde_json::to_vec(&serde_json::json!({"sites": trimmed}))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            meta,
            meta_json,
            objects_bin,
            sites_json,
            images: Mutex::new(BTreeMap::new()),
        })
    }

    fn layer_image(&self, layer: MapLayer, mode: &str) -> Result<Arc<Vec<u8>>, String> {
        let key = format!("{}/{mode}", layer.id());
        if let Some(image) = self.images.lock().unwrap().get(&key) {
            return Ok(image.clone());
        }
        let file = layer.storage_file().ok_or("Layer has no raster")?;
        let image = Arc::new(bake_png(
            &self.meta,
            layer,
            mode,
            assets::bytes("biomes.bin"),
            assets::bytes(file),
        )?);
        self.images.lock().unwrap().insert(key, image.clone());
        Ok(image)
    }

    fn slots_for(&self, entity: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let Ok(all_slots) = slots(assets::bytes("slots.bin")) else {
            return out;
        };
        for slot in &all_slots {
            let Some(candidates) = self.meta.candidates.get(&slot.biome.to_string()) else {
                continue;
            };
            for (candidate, probability) in spawn_probabilities(candidates, slot) {
                if candidate.entity == entity {
                    for value in slot.position {
                        out.extend_from_slice(&value.to_le_bytes());
                    }
                    let expected = (probability * candidate.count as f64) as f32;
                    out.extend_from_slice(&expected.to_le_bytes());
                }
            }
        }
        out
    }

    fn point(&self, x: f32, z: f32) -> Vec<u8> {
        let (biome, height) = match map_index(&self.meta, x, z) {
            Some(index) => {
                let biome = assets::bytes("biomes.bin")
                    .get(index)
                    .and_then(|b| self.meta.biomes.get(*b as usize))
                    .cloned();
                let heights = assets::bytes("depth-surface.bin");
                let height = heights
                    .get(index * 4..index * 4 + 4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
                    .filter(|h| h.is_finite());
                (biome, height)
            }
            None => (None, None),
        };
        serde_json::to_vec(&serde_json::json!({"biome": biome, "height": height}))
            .unwrap_or_default()
    }
}

/// Bake one layer image from the imported rasters, mirroring the
/// desktop biome/depth colours at browser-friendly resolution.
/// Output row 0 is north so the page can draw it unflipped.
fn bake_png(
    meta: &Metadata,
    layer: MapLayer,
    mode: &str,
    biomes: &[u8],
    depth: &[u8],
) -> Result<Vec<u8>, String> {
    let pixels = meta
        .width
        .checked_mul(meta.height)
        .ok_or("Map dimensions overflow")?;
    if biomes.len() != pixels || depth.len() != pixels * 4 {
        return Err("Imported map rasters do not match metadata".into());
    }
    let height_at =
        |index: usize| f32::from_le_bytes(depth[index * 4..index * 4 + 4].try_into().unwrap());
    let region_at = |index: usize| -> Option<usize> {
        match layer {
            MapLayer::Land => (height_at(index) > 0.1).then_some(0),
            MapLayer::Surface => Some(biomes[index] as usize),
            _ => height_at(index)
                .is_finite()
                .then_some(biomes[index] as usize),
        }
    };
    let step = (meta.width.max(meta.height))
        .div_ceil(MAX_IMAGE_SIDE)
        .max(1);
    let out_w = meta.width.div_ceil(step);
    let out_h = meta.height.div_ceil(step);
    // Depth range from finite samples, excluding spikes by percentile
    // like the desktop relief shading.
    let mut samples: Vec<f32> = (0..pixels)
        .step_by((pixels / 65536).max(1))
        .map(height_at)
        .filter(|h| h.is_finite())
        .collect();
    samples.sort_unstable_by(f32::total_cmp);
    let (low, high) = if samples.is_empty() {
        (0.0, 1.0)
    } else {
        (
            samples[samples.len() / 50],
            samples[(samples.len() * 49 / 50).min(samples.len() - 1)],
        )
    };
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for out_y in 0..out_h {
        // Flip vertically: raster row 0 is the southern edge.
        let y = meta.height - 1 - (out_y * step).min(meta.height - 1);
        for out_x in 0..out_w {
            let x = (out_x * step).min(meta.width - 1);
            let index = y * meta.width + x;
            let out = (out_y * out_w + out_x) * 4;
            let Some(region) = region_at(index) else {
                rgba[out..out + 4].copy_from_slice(&[6, 21, 33, 255]);
                continue;
            };
            if mode == "borders" {
                let edge = (x + 1 < meta.width && region_at(index + 1) != Some(region))
                    || (y + 1 < meta.height && region_at(index + meta.width) != Some(region));
                if edge {
                    rgba[out..out + 4].copy_from_slice(&[220, 238, 248, 200]);
                }
                continue;
            }
            let colour = crate::map_screen::color(region);
            let [mut r, mut g, mut b, _] = colour.to_array();
            if mode == "depth" {
                let h = height_at(index);
                if !h.is_finite() {
                    rgba[out..out + 4].copy_from_slice(&[6, 21, 33, 255]);
                    continue;
                }
                // Hillshade from the east/west gradient plus a
                // logarithmic depth tone, as on the desktop map.
                let east = height_at(y * meta.width + (x + step).min(meta.width - 1));
                let west = height_at(y * meta.width + x.saturating_sub(step));
                let gradient = if east.is_finite() && west.is_finite() {
                    (east - west) / (2.0 * step as f32 * meta.world_size / meta.width as f32)
                } else {
                    0.0
                };
                let shade = (0.72 - gradient * 0.35).clamp(0.3, 1.05);
                let depth_below = (high - h).max(0.0);
                let span = (high - low).max(1.0);
                let fraction =
                    ((depth_below / 60.0).ln_1p() / (span / 60.0).ln_1p()).clamp(0.0, 1.0);
                let light = shade * (0.98 - 0.42 * fraction);
                let pigment = |channel: u8| {
                    ((95.0 + 160.0 * channel as f32 / 255.0) * light).clamp(0.0, 255.0) as u8
                };
                r = pigment(r);
                g = pigment(g);
                b = pigment(b);
            }
            rgba[out..out + 4].copy_from_slice(&[r, g, b, 255]);
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, out_w as u32, out_h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(png)
}

struct Response {
    status: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Response {
    fn ok(content_type: &'static str, body: Vec<u8>) -> Self {
        Self {
            status: "200 OK",
            content_type,
            body,
        }
    }
    fn not_found() -> Self {
        Self {
            status: "404 Not Found",
            content_type: "text/plain; charset=utf-8",
            body: b"Not found".to_vec(),
        }
    }
}

fn query_value<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        (name == key).then_some(value)
    })
}

/// Route one request path (already stripped of the token prefix).
fn route(data: &Data, path: &str) -> Response {
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    match path {
        "" | "/" | "/index.html" => {
            Response::ok("text/html; charset=utf-8", INDEX_HTML.as_bytes().to_vec())
        }
        "/app.js" => Response::ok("text/javascript; charset=utf-8", APP_JS.as_bytes().to_vec()),
        "/style.css" => Response::ok("text/css; charset=utf-8", STYLE_CSS.as_bytes().to_vec()),
        "/api/meta.json" => Response::ok("application/json", data.meta_json.clone()),
        "/api/objects.bin" => Response::ok("application/octet-stream", data.objects_bin.clone()),
        "/api/sites.json" => Response::ok("application/json", data.sites_json.clone()),
        "/api/slots" => match query_value(query, "entity").and_then(|v| v.parse().ok()) {
            Some(entity) => Response::ok("application/octet-stream", data.slots_for(entity)),
            None => Response::not_found(),
        },
        "/api/point" => {
            let parse = |key: &str| query_value(query, key).and_then(|v| v.parse::<f32>().ok());
            match (parse("x"), parse("z")) {
                (Some(x), Some(z)) => Response::ok("application/json", data.point(x, z)),
                _ => Response::not_found(),
            }
        }
        _ => {
            // /api/layer/{id}/{biome|depth|borders}.png
            let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
            if parts.len() == 4 && parts[0] == "api" && parts[1] == "layer" {
                let mode = parts[3].strip_suffix(".png").unwrap_or("");
                if let Some(layer) = MapLayer::from_id(parts[2])
                    && layer.is_major()
                    && matches!(mode, "biome" | "depth" | "borders")
                    && let Ok(image) = data.layer_image(layer, mode)
                {
                    return Response::ok("image/png", (*image).clone());
                }
            }
            Response::not_found()
        }
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn handle(stream: &mut TcpStream, data: &Data, token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(clone) => clone,
        Err(_) => return,
    });
    let mut request_line = String::new();
    if reader
        .by_ref()
        .take(MAX_REQUEST_BYTES as u64)
        .read_line(&mut request_line)
        .is_err()
    {
        return;
    }
    // Drain headers, bounded.
    let mut total = request_line.len();
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(n) => {
                total += n;
                if line == "\r\n" || line == "\n" || total > MAX_REQUEST_BYTES {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let response = if method != "GET" {
        Response {
            status: "405 Method Not Allowed",
            content_type: "text/plain; charset=utf-8",
            body: b"GET only".to_vec(),
        }
    } else if let Some(rest) = target.strip_prefix('/')
        && let Some((supplied, path)) = rest.split_once('/')
        && constant_time_eq(supplied.as_bytes(), token.as_bytes())
    {
        route(data, &format!("/{path}"))
    } else if constant_time_eq(target.trim_start_matches('/').as_bytes(), token.as_bytes()) {
        route(data, "/")
    } else {
        Response::not_found()
    };
    let header = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        response.status,
        response.content_type,
        response.body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
}

/// A running web map server. Dropping it stops the server.
pub(crate) struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    pub(crate) fn start() -> Result<Self, String> {
        Self::start_with(Data::from_imported()?)
    }

    fn start_with(data: Data) -> Result<Self, String> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let url = format!("http://127.0.0.1:{port}/{token}/");
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let data = Arc::new(data);
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if cancel.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream else { break };
                if stream
                    .peer_addr()
                    .is_ok_and(|peer| !peer.ip().is_loopback())
                {
                    continue;
                }
                let data = data.clone();
                let token = token.clone();
                std::thread::spawn(move || handle(&mut stream, &data, &token));
            }
        });
        Ok(Self {
            url,
            stop,
            thread: Some(thread),
        })
    }

    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    pub(crate) fn open_in_browser(&self) {
        #[cfg(target_os = "macos")]
        let program = "open";
        #[cfg(target_os = "windows")]
        let program = "explorer";
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let program = "xdg-open";
        let _ = crate::process::command(program).arg(&self.url).spawn();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the blocking accept so the thread can observe the stop.
        if let Some(address) = self
            .url
            .strip_prefix("http://")
            .and_then(|rest| rest.split('/').next())
        {
            let _ = TcpStream::connect(address);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_meta() -> Metadata {
        serde_json::from_value(serde_json::json!({
            "game_id": "subnautica",
            "width": 4, "height": 4, "world_size": 4096.0,
            "origin": [-2048, -500, -2048],
            "biomes": ["safe", "void"],
            "types": [], "sources": [], "slot_biomes": {}, "candidates": {}
        }))
        .unwrap()
    }

    #[test]
    fn bake_png_flips_rows_and_marks_borders() {
        let meta = synthetic_meta();
        // Southern row biome 0, northern row biome 1.
        let mut biomes = vec![0u8; 16];
        biomes[12..16].fill(1);
        let depth: Vec<u8> = [-100.0f32; 16]
            .iter()
            .flat_map(|h| h.to_le_bytes())
            .collect();
        let png = bake_png(&meta, MapLayer::Surface, "biome", &biomes, &depth).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        let decoder = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = decoder.read_info().unwrap();
        let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buffer).unwrap();
        assert_eq!((info.width, info.height), (4, 4));
        // First output row is north (biome 1), last is south (biome 0).
        let north = crate::map_screen::color(1).to_array();
        let south = crate::map_screen::color(0).to_array();
        assert_eq!(&buffer[0..4], &north);
        assert_eq!(&buffer[48..52], &south);
        // Depth mode and borders also bake; bad rasters are rejected.
        assert!(bake_png(&meta, MapLayer::Surface, "depth", &biomes, &depth).is_ok());
        assert!(bake_png(&meta, MapLayer::Surface, "borders", &biomes, &depth).is_ok());
        assert!(bake_png(&meta, MapLayer::Surface, "biome", &[0], &depth).is_err());
    }

    #[test]
    fn routes_serve_page_and_reject_unknown_paths() {
        let data = Data {
            meta: synthetic_meta(),
            meta_json: b"{}".to_vec(),
            objects_bin: Vec::new(),
            sites_json: b"{\"sites\":[]}".to_vec(),
            images: Mutex::new(BTreeMap::new()),
        };
        assert_eq!(route(&data, "/").status, "200 OK");
        assert_eq!(route(&data, "/app.js").status, "200 OK");
        assert_eq!(route(&data, "/api/meta.json").body, b"{}");
        assert_eq!(route(&data, "/api/slots").status, "404 Not Found");
        assert_eq!(route(&data, "/terrain-colours.bin").status, "404 Not Found");
        assert_eq!(route(&data, "/save.json").status, "404 Not Found");
    }

    #[test]
    fn server_requires_token_and_stops_on_drop() {
        let data = Data {
            meta: synthetic_meta(),
            meta_json: b"{}".to_vec(),
            objects_bin: Vec::new(),
            sites_json: b"{\"sites\":[]}".to_vec(),
            images: Mutex::new(BTreeMap::new()),
        };
        let server = Server::start_with(data).unwrap();
        let address = server
            .url()
            .strip_prefix("http://")
            .unwrap()
            .split('/')
            .next()
            .unwrap()
            .to_owned();
        let get = |path: &str| {
            let mut stream = TcpStream::connect(&address).unwrap();
            stream
                .write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
                .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            response
        };
        let token_path = server
            .url()
            .strip_prefix(&format!("http://{address}"))
            .unwrap();
        assert!(get(token_path).contains("200 OK"));
        assert!(get("/").contains("404"));
        assert!(get("/wrong-token/").contains("404"));
        drop(server);
        assert!(TcpStream::connect(&address).is_err());
    }
}
