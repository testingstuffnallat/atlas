//! Per-game switcher icons sourced from the player's own installation.
//!
//! Resolution order, all on a background worker and cached as textures:
//! `game-icon.png` in the import cache, then the installed game's own icon
//! (macOS `.icns`, Windows `.ico`/executable icon resource, or a loose
//! PNG/BMP) located via the manifest's recorded `source_game` path; a
//! successful decode is cached back to `game-icon.png`. A game
//! with no import manifest reports `imported: false` so the switcher can
//! draw its import placeholder instead. Any failure degrades to the
//! monogram; nothing here runs on a UI frame after the first request.
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

pub struct Loaded {
    pub imported: bool,
    pub image: Option<egui::ColorImage>,
}
enum Slot {
    Unknown,
    Loading(Receiver<Loaded>),
    Ready {
        imported: bool,
        texture: Option<egui::TextureHandle>,
    },
}
/// What the switcher should draw for one game.
pub enum Face<'a> {
    /// Still resolving; draw the monogram meanwhile.
    Pending,
    Imported(Option<&'a egui::TextureHandle>),
    NotImported,
}
pub struct Icons {
    slots: [Slot; 2],
}
impl Default for Icons {
    fn default() -> Self {
        Self {
            slots: [Slot::Unknown, Slot::Unknown],
        }
    }
}
impl Icons {
    /// Forget resolved icons, e.g. after an import completes.
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }
    fn index(game: crate::game_profile::Game) -> usize {
        game.index()
    }
    /// Poll workers and start resolving any unknown game. Cheap per frame:
    /// a channel poll, never disk access.
    pub fn poll(&mut self, ctx: &egui::Context) {
        for (index, game) in crate::game_profile::Game::ALL.into_iter().enumerate() {
            match &mut self.slots[index] {
                Slot::Unknown => {
                    let data = crate::storage::data_dir_for(game);
                    self.slots[index] =
                        Slot::Loading(crate::worker::spawn(ctx.clone(), move || load(&data, game)));
                }
                Slot::Loading(receiver) => match receiver.try_recv() {
                    Ok(loaded) => {
                        let texture = loaded.image.map(|image| {
                            ctx.load_texture(
                                format!("game-icon-{}", game.id()),
                                image,
                                egui::TextureOptions::LINEAR,
                            )
                        });
                        self.slots[index] = Slot::Ready {
                            imported: loaded.imported,
                            texture,
                        };
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        self.slots[index] = Slot::Ready {
                            imported: false,
                            texture: None,
                        };
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => {}
                },
                Slot::Ready { .. } => {}
            }
        }
    }
    pub fn face(&self, game: crate::game_profile::Game) -> Face<'_> {
        match &self.slots[Self::index(game)] {
            Slot::Unknown | Slot::Loading(_) => Face::Pending,
            Slot::Ready {
                imported: true,
                texture,
            } => Face::Imported(texture.as_ref()),
            Slot::Ready {
                imported: false, ..
            } => Face::NotImported,
        }
    }
}
fn load(data: &Path, game: crate::game_profile::Game) -> Loaded {
    let manifest = std::fs::metadata(data.join("manifest.json"))
        .ok()
        .filter(|meta| meta.len() <= 4 * 1024 * 1024)
        .and_then(|_| std::fs::read(data.join("manifest.json")).ok())
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(|manifest| crate::game_profile::validate_manifest(manifest, game).is_ok());
    let Some(manifest) = manifest else {
        return Loaded {
            imported: false,
            image: None,
        };
    };
    let cache = data.join("game-icon.png");
    let mut candidates = vec![cache.clone()];
    if let Some(source) = manifest["source_game"].as_str() {
        candidates.extend(install_icon_candidates(Path::new(source), game));
    }
    // Remember whether the winning candidate was the cache itself: a fresh
    // decode from the installation is written back so later launches (and a
    // moved/uninstalled game) no longer depend on the recorded path.
    let mut image = None;
    let mut from_cache = false;
    for (index, path) in candidates.iter().enumerate() {
        if let Some(decoded) = decode_icon(path) {
            image = Some(decoded);
            from_cache = index == 0;
            break;
        }
    }
    if let Some(image) = &image
        && !from_cache
    {
        write_icon_cache(&cache, image);
    }
    Loaded {
        imported: true,
        image,
    }
}
/// Best-effort atomic cache write; failure only costs a re-resolve.
fn write_icon_cache(cache: &Path, image: &egui::ColorImage) {
    let [width, height] = image.size;
    let Some(buffer) = image::RgbaImage::from_raw(
        width as u32,
        height as u32,
        image
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_array())
            .collect(),
    ) else {
        return;
    };
    let mut png = std::io::Cursor::new(Vec::new());
    if buffer.write_to(&mut png, image::ImageFormat::Png).is_err() {
        return;
    }
    let temporary = cache.with_extension("png.tmp");
    if std::fs::write(&temporary, png.into_inner()).is_ok() {
        let _ = std::fs::rename(&temporary, cache);
    }
}
/// Directories that may hold the game's icon, best first.
///
/// The manifest records the importer's normalized data root, which is
/// `<install>/Subnautica_Data` on Windows and
/// `Subnautica.app/Contents/Resources/Data` on macOS — the executable and
/// `.icns` live one or more levels above it, not inside it. Older or
/// hand-written manifests may instead name the install root, the
/// executable, the `.app`, or a `Managed` folder, so walk up from whatever
/// was recorded and collect every plausible root.
fn install_roots(source: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    let name = source
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if source.is_file() {
        // The executable itself; its folder is the install root.
        push(source.to_path_buf());
        if let Some(parent) = source.parent() {
            push(parent.to_path_buf());
        }
        return roots;
    }
    if name.ends_with("_data") || name == "managed" {
        // Windows: <install>/Subnautica_Data[/Managed]
        let mut dir = source;
        if name == "managed"
            && let Some(parent) = dir.parent()
        {
            push(parent.to_path_buf());
            dir = parent;
        }
        if let Some(parent) = dir.parent() {
            push(parent.to_path_buf());
        }
        push(source.to_path_buf());
        return roots;
    }
    // macOS data root or anything inside the bundle: climb to the .app.
    let mut dir = Some(source);
    for _ in 0..5 {
        let Some(current) = dir else { break };
        if current
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            push(current.to_path_buf());
            break;
        }
        dir = current.parent();
    }
    push(source.to_path_buf());
    // A selected folder containing the .app bundle.
    if let Ok(entries) = std::fs::read_dir(source) {
        for entry in entries.flatten() {
            if entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            {
                push(entry.path());
            }
        }
    }
    roots
}
/// Icon files an installed Unity game ships, best first: dedicated icon
/// files, then the executable's icon resource, then loose PNGs.
fn install_icon_candidates(source: &Path, game: crate::game_profile::Game) -> Vec<PathBuf> {
    fn dir_icons(dir: &Path, extensions: &[&str]) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| path.is_file())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| extensions.contains(&ext.to_ascii_lowercase().as_str()))
            })
            .collect();
        // Prefer files that name themselves icons/logos, then largest.
        found.sort_by_key(|path| {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            let named = name.contains("icon") || name.contains("logo") || name.contains("app");
            let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
            (!named, std::cmp::Reverse(size))
        });
        found
    }
    let exes = game.capabilities().executables;
    let mut candidates: Vec<PathBuf> = Vec::new();
    let push = |path: PathBuf, candidates: &mut Vec<PathBuf>| {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    };
    for root in install_roots(source) {
        if root.is_file() {
            push(root, &mut candidates);
            continue;
        }
        if root
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            for icon in dir_icons(&root.join("Contents/Resources"), &["icns", "ico"]) {
                push(icon, &mut candidates);
            }
            for icon in dir_icons(&root.join("Contents/Resources"), &["png"]) {
                push(icon, &mut candidates);
            }
            continue;
        }
        for icon in dir_icons(&root, &["ico", "icns"]) {
            push(icon, &mut candidates);
        }
        for exe in exes {
            let path = root.join(exe);
            if path.is_file() {
                push(path, &mut candidates);
            }
        }
        for icon in dir_icons(&root, &["png"]) {
            push(icon, &mut candidates);
        }
    }
    candidates
}
fn decode_icon(path: &Path) -> Option<egui::ColorImage> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > 64 * 1024 * 1024 {
        return None;
    }
    decode_icon_bytes(&bytes)
}
/// Decode the largest icon image in a PNG, `.icns`, `.ico`, or Windows
/// executable. Icon entries are PNG-compressed at large sizes but legacy
/// BMP/DIB at small ones — and some executables ship only DIB entries — so
/// both encodings are handled and the largest image wins either way.
fn decode_icon_bytes(bytes: &[u8]) -> Option<egui::ColorImage> {
    let entries = icon_entries(bytes);
    let mut best: Option<(u32, bool, egui::ColorImage)> = None;
    for entry in entries {
        let decoded = if entry.starts_with(b"\x89PNG\r\n\x1a\n") {
            decode_png(entry).map(|image| (image, true))
        } else {
            decode_dib(entry).map(|image| (image, false))
        };
        let Some((image, is_png)) = decoded else {
            continue;
        };
        let pixels = (image.size[0] * image.size[1]) as u32;
        let better = best.as_ref().is_none_or(|(best_pixels, best_png, _)| {
            pixels > *best_pixels || (pixels == *best_pixels && is_png && !best_png)
        });
        if better {
            best = Some((pixels, is_png, image));
        }
    }
    best.map(|(_, _, image)| image)
}
/// Cap at switcher size without upscaling small legacy icons.
fn shrink(image: image::RgbaImage) -> image::RgbaImage {
    if image.width() <= 128 && image.height() <= 128 {
        image
    } else {
        image::DynamicImage::ImageRgba8(image)
            .thumbnail(128, 128)
            .to_rgba8()
    }
}
fn decode_png(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if reader.format() != Some(image::ImageFormat::Png) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let image = shrink(reader.decode().ok()?.to_rgba8());
    let size = [image.width() as usize, image.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(
        size,
        image.as_raw(),
    ))
}
/// Decode a BMP/DIB icon entry: BITMAPINFOHEADER, optional palette, XOR
/// colour mask, then the 1bpp AND transparency mask. The header height
/// counts both masks, so the icon height is half of it.
fn decode_dib(bytes: &[u8]) -> Option<egui::ColorImage> {
    let header_size = u32le(bytes, 0)? as usize;
    if !(40..=124).contains(&header_size) {
        return None;
    }
    let width = i32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?);
    let doubled_height = i32::from_le_bytes(bytes.get(8..12)?.try_into().ok()?);
    let planes = u16le(bytes, 12)?;
    let bit_count = u16le(bytes, 14)? as usize;
    let compression = u32le(bytes, 16)?;
    let colours_used = u32le(bytes, 32)? as usize;
    // BI_RGB, or BI_BITFIELDS (masks follow the header; channel order is
    // still BGRA for the masks Unity/Windows icons use).
    if planes != 1 || !matches!(compression, 0 | 3) {
        return None;
    }
    if !(1..=1024).contains(&width) || doubled_height == 0 || doubled_height % 2 != 0 {
        return None;
    }
    let top_down = doubled_height < 0;
    let height = doubled_height.unsigned_abs() as usize / 2;
    let width = width as usize;
    if height == 0 || height > 1024 || !matches!(bit_count, 1 | 4 | 8 | 24 | 32) {
        return None;
    }
    let mut offset = header_size;
    if compression == 3 && header_size == 40 {
        offset += 12; // channel masks sit between header and palette
    }
    let palette: Vec<[u8; 4]> = if bit_count <= 8 {
        let count = if colours_used == 0 {
            1usize << bit_count
        } else {
            colours_used.min(1usize << bit_count)
        };
        let entries = bytes.get(offset..offset.checked_add(count * 4)?)?;
        offset += count * 4;
        entries
            .as_chunks::<4>()
            .0
            .iter()
            .map(|entry| [entry[2], entry[1], entry[0], 255])
            .collect()
    } else {
        Vec::new()
    };
    let xor_stride = (width * bit_count).div_ceil(32) * 4;
    let and_stride = width.div_ceil(32) * 4;
    let xor = bytes.get(offset..offset.checked_add(xor_stride * height)?)?;
    let and_offset = offset + xor_stride * height;
    // The AND mask may be truncated in some icons; treat missing as opaque.
    let and = bytes.get(and_offset..and_offset + and_stride * height);
    let mut pixels = vec![0u8; width * height * 4];
    let mut any_alpha = false;
    for row in 0..height {
        // DIB rows are bottom-up unless the height is negative.
        let source_row = if top_down { row } else { height - 1 - row };
        let xor_row = &xor[source_row * xor_stride..(source_row + 1) * xor_stride];
        for column in 0..width {
            let rgba: [u8; 4] = match bit_count {
                32 => {
                    let at = column * 4;
                    [
                        xor_row[at + 2],
                        xor_row[at + 1],
                        xor_row[at],
                        xor_row[at + 3],
                    ]
                }
                24 => {
                    let at = column * 3;
                    [xor_row[at + 2], xor_row[at + 1], xor_row[at], 255]
                }
                8 => *palette.get(xor_row[column] as usize)?,
                4 => {
                    let byte = xor_row[column / 2];
                    let index = if column % 2 == 0 {
                        byte >> 4
                    } else {
                        byte & 0x0f
                    };
                    *palette.get(index as usize)?
                }
                _ => {
                    let byte = xor_row[column / 8];
                    let index = (byte >> (7 - column % 8)) & 1;
                    *palette.get(index as usize)?
                }
            };
            any_alpha |= rgba[3] != 0;
            let at = (row * width + column) * 4;
            pixels[at..at + 4].copy_from_slice(&rgba);
        }
    }
    // 32bpp icons sometimes leave alpha zero everywhere and rely on the AND
    // mask; lower depths always do. Apply the mask unless real alpha exists.
    if bit_count < 32 || !any_alpha {
        if let Some(and) = and {
            for row in 0..height {
                let source_row = if top_down { row } else { height - 1 - row };
                let and_row = &and[source_row * and_stride..(source_row + 1) * and_stride];
                for column in 0..width {
                    if (and_row[column / 8] >> (7 - column % 8)) & 1 == 1 {
                        pixels[(row * width + column) * 4 + 3] = 0;
                    } else if bit_count == 32 {
                        pixels[(row * width + column) * 4 + 3] = 255;
                    }
                }
            }
        } else if bit_count == 32 && !any_alpha {
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel[3] = 255;
            }
        }
    }
    let image = shrink(image::RgbaImage::from_raw(
        width as u32,
        height as u32,
        pixels,
    )?);
    let size = [image.width() as usize, image.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(
        size,
        image.as_raw(),
    ))
}
/// Every icon image embedded in a PNG, `.icns`, `.ico`, or PE executable.
fn icon_entries(bytes: &[u8]) -> Vec<&[u8]> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return vec![bytes];
    }
    if bytes.starts_with(b"icns") {
        return icns_entries(bytes);
    }
    if bytes.starts_with(&[0, 0, 1, 0]) {
        return ico_entries(bytes);
    }
    if bytes.starts_with(b"MZ") {
        return pe_icon_entries(bytes);
    }
    Vec::new()
}
fn icns_entries(bytes: &[u8]) -> Vec<&[u8]> {
    let mut entries = Vec::new();
    let mut offset = 8usize;
    while offset + 8 <= bytes.len() {
        let length =
            u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().unwrap_or([0; 4])) as usize;
        if length < 8 || offset + length > bytes.len() {
            break;
        }
        entries.push(&bytes[offset + 8..offset + length]);
        offset += length;
    }
    entries
}
fn ico_entries(bytes: &[u8]) -> Vec<&[u8]> {
    let Some(count) = u16le(bytes, 4) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for index in 0..count as usize {
        let entry = 6 + index * 16;
        let (Some(size), Some(offset)) = (u32le(bytes, entry + 8), u32le(bytes, entry + 12)) else {
            continue;
        };
        if let Some(image) = bytes.get(offset as usize..offset as usize + size as usize) {
            entries.push(image);
        }
    }
    entries
}
fn u16le(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}
fn u32le(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}
/// RT_ICON images from a PE executable's resources.
fn pe_icon_entries(bytes: &[u8]) -> Vec<&[u8]> {
    let mut images = Vec::new();
    let Some(pe) = u32le(bytes, 0x3c).map(|pe| pe as usize) else {
        return images;
    };
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0".as_slice()) {
        return images;
    }
    let (Some(sections), Some(optional_size)) = (u16le(bytes, pe + 6), u16le(bytes, pe + 20))
    else {
        return images;
    };
    let optional = pe + 24;
    let Some(magic) = u16le(bytes, optional) else {
        return images;
    };
    // Data directories follow the fixed optional-header fields.
    let directories = optional + if magic == 0x20b { 112 } else { 96 };
    let Some(resource_rva) = u32le(bytes, directories + 2 * 8).map(|rva| rva as usize) else {
        return images;
    };
    if resource_rva == 0 {
        return images;
    }
    let section_table = optional + optional_size as usize;
    let rva_to_offset = |rva: usize| -> Option<usize> {
        for index in 0..sections as usize {
            let section = section_table + index * 40;
            let virtual_size = u32le(bytes, section + 8)? as usize;
            let virtual_address = u32le(bytes, section + 12)? as usize;
            let raw_size = u32le(bytes, section + 16)? as usize;
            let raw_offset = u32le(bytes, section + 20)? as usize;
            let span = virtual_size.max(raw_size);
            if (virtual_address..virtual_address + span).contains(&rva) {
                return Some(raw_offset + (rva - virtual_address));
            }
        }
        None
    };
    let Some(resource) = rva_to_offset(resource_rva) else {
        return images;
    };
    // Walk type -> name -> language directories collecting RT_ICON data.
    // A malformed entry skips that branch, not the whole icon.
    fn walk<'a>(
        bytes: &'a [u8],
        resource: usize,
        dir: usize,
        depth: usize,
        rva_to_offset: &dyn Fn(usize) -> Option<usize>,
        out: &mut Vec<&'a [u8]>,
    ) {
        if depth > 3 {
            return;
        }
        let (Some(named), Some(ids)) = (u16le(bytes, dir + 12), u16le(bytes, dir + 14)) else {
            return;
        };
        for index in 0..named as usize + ids as usize {
            let entry = dir + 16 + index * 8;
            let (Some(name), Some(target)) = (u32le(bytes, entry), u32le(bytes, entry + 4)) else {
                continue;
            };
            if depth == 0 && name != 3 {
                continue; // RT_ICON only
            }
            if target & 0x8000_0000 != 0 {
                walk(
                    bytes,
                    resource,
                    resource + (target & 0x7fff_ffff) as usize,
                    depth + 1,
                    rva_to_offset,
                    out,
                );
            } else {
                let data_entry = resource + target as usize;
                let (Some(rva), Some(size)) =
                    (u32le(bytes, data_entry), u32le(bytes, data_entry + 4))
                else {
                    continue;
                };
                let Some(offset) = rva_to_offset(rva as usize) else {
                    continue;
                };
                if let Some(image) = bytes.get(offset..offset + size as usize) {
                    out.push(image);
                }
            }
        }
    }
    walk(bytes, resource, resource, 0, &rva_to_offset, &mut images);
    images
}
#[cfg(test)]
mod tests {
    use super::*;

    fn dib(
        width: i32,
        height: i32,
        bit_count: u16,
        palette: &[[u8; 4]],
        xor: &[u8],
        and: &[u8],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend(40u32.to_le_bytes());
        bytes.extend(width.to_le_bytes());
        bytes.extend((height * 2).to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(bit_count.to_le_bytes());
        bytes.extend(0u32.to_le_bytes()); // BI_RGB
        bytes.extend(((xor.len() + and.len()) as u32).to_le_bytes());
        bytes.extend([0u8; 8]);
        bytes.extend((palette.len() as u32).to_le_bytes());
        bytes.extend(0u32.to_le_bytes());
        for entry in palette {
            bytes.extend(*entry);
        }
        bytes.extend(xor);
        bytes.extend(and);
        bytes
    }
    fn ico(entries: &[&[u8]]) -> Vec<u8> {
        let mut bytes = vec![0, 0, 1, 0];
        bytes.extend((entries.len() as u16).to_le_bytes());
        let mut offset = 6 + entries.len() * 16;
        for entry in entries {
            bytes.extend([0; 8]);
            bytes.extend((entry.len() as u32).to_le_bytes());
            bytes.extend((offset as u32).to_le_bytes());
            offset += entry.len();
        }
        for entry in entries {
            bytes.extend(*entry);
        }
        bytes
    }
    fn rgba(image: &egui::ColorImage) -> Vec<[u8; 4]> {
        image.pixels.iter().map(|pixel| pixel.to_array()).collect()
    }

    #[test]
    fn decodes_32bpp_dib_icon_with_alpha() {
        // 2x2, bottom-up BGRA rows: bottom row blue/green, top red/white.
        let xor: Vec<u8> = [
            [255, 0, 0, 255],   // blue (bottom-left)
            [0, 255, 0, 128],   // green, half alpha (bottom-right)
            [0, 0, 255, 255],   // red (top-left)
            [255, 255, 255, 0], // white, transparent (top-right)
        ]
        .concat();
        // Rows padded to 4-byte stride: 2px * 4B = 8, already aligned.
        let image = decode_icon_bytes(&ico(&[&dib(2, 2, 32, &[], &xor, &[0; 8])])).unwrap();
        assert_eq!(image.size, [2, 2]);
        // egui colours are premultiplied: transparent white reads as
        // [0, 0, 0, 0] and half-alpha green halves its channel.
        assert_eq!(
            rgba(&image),
            [
                [255, 0, 0, 255],
                [0, 0, 0, 0],
                [0, 0, 255, 255],
                [0, 128, 0, 128]
            ]
        );
    }
    #[test]
    fn decodes_24bpp_and_paletted_dib_icons_with_and_mask() {
        // 2x1 24bpp BGR + padding; AND mask marks the right pixel clear.
        let xor = [0, 0, 255, 255, 0, 0, 0, 0]; // red, blue, pad
        let image =
            decode_icon_bytes(&ico(&[&dib(2, 1, 24, &[], &xor, &[0b0100_0000, 0, 0, 0])])).unwrap();
        assert_eq!(rgba(&image), [[255, 0, 0, 255], [0, 0, 0, 0]]);
        // 8bpp palette (BGRA entries), 2x1.
        let palette = [[0, 0, 0, 0], [0, 0, 255, 0], [255, 0, 0, 0]];
        let image =
            decode_icon_bytes(&ico(&[&dib(2, 1, 8, &palette, &[1, 2, 0, 0], &[0; 4])])).unwrap();
        assert_eq!(rgba(&image), [[255, 0, 0, 255], [0, 0, 255, 255]]);
        // 32bpp with alpha left zero everywhere falls back to the AND mask.
        let xor: Vec<u8> = [[0, 0, 255, 0], [255, 0, 0, 0]].concat();
        let image =
            decode_icon_bytes(&ico(&[&dib(2, 1, 32, &[], &xor, &[0b0100_0000, 0, 0, 0])])).unwrap();
        assert_eq!(rgba(&image), [[255, 0, 0, 255], [0, 0, 0, 0]]);
    }
    #[test]
    fn largest_icon_entry_wins_across_encodings() {
        let small_png = {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 9, 9, 255]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            png.into_inner()
        };
        let xor: Vec<u8> = [[0, 0, 255, 255]; 4].concat();
        let big_dib = dib(2, 2, 32, &[], &xor, &[0; 8]);
        let image = decode_icon_bytes(&ico(&[&small_png, &big_dib])).unwrap();
        assert_eq!(image.size, [2, 2]);
        assert!(decode_icon_bytes(b"not an icon").is_none());
        assert!(decode_icon_bytes(&[0, 0, 1, 0]).is_none());
    }
    #[test]
    fn extracts_png_from_icns() {
        let png = {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(3, 3, image::Rgba([1, 2, 3, 255]))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            png.into_inner()
        };
        let mut icns = b"icns".to_vec();
        icns.extend(0u32.to_be_bytes());
        for payload in [b"junk".as_slice(), png.as_slice()] {
            icns.extend(b"ic09");
            icns.extend(((payload.len() + 8) as u32).to_be_bytes());
            icns.extend(payload);
        }
        assert_eq!(decode_icon_bytes(&icns).unwrap().size, [3, 3]);
    }
    #[test]
    fn candidates_walk_up_from_data_roots() {
        let base = std::env::temp_dir().join(format!("atlas-icon-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // Windows layout: manifest records Subnautica_Data, exe sits above it.
        let install = base.join("Subnautica");
        std::fs::create_dir_all(install.join("Subnautica_Data/Managed")).unwrap();
        std::fs::write(install.join("Subnautica.exe"), b"MZ").unwrap();
        for source in [
            install.join("Subnautica_Data"),
            install.join("Subnautica_Data/Managed"),
            install.clone(),
            install.join("Subnautica.exe"),
        ] {
            let candidates =
                install_icon_candidates(&source, crate::game_profile::Game::Subnautica);
            assert!(
                candidates.contains(&install.join("Subnautica.exe")),
                "{source:?} -> {candidates:?}"
            );
        }
        // macOS layout: manifest records .../Contents/Resources/Data.
        let app = base.join("SubnauticaZero.app");
        std::fs::create_dir_all(app.join("Contents/Resources/Data")).unwrap();
        std::fs::write(app.join("Contents/Resources/AppIcon.icns"), b"icns").unwrap();
        let candidates = install_icon_candidates(
            &app.join("Contents/Resources/Data"),
            crate::game_profile::Game::BelowZero,
        );
        assert_eq!(candidates[0], app.join("Contents/Resources/AppIcon.icns"));
        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn resolved_icon_is_cached_for_later_launches() {
        let base =
            std::env::temp_dir().join(format!("atlas-game-icon-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data = base.join("data");
        let install = base.join("Subnautica");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(install.join("Subnautica_Data")).unwrap();
        let xor: Vec<u8> = [[0, 0, 255, 255]; 4].concat();
        std::fs::write(
            install.join("game.ico"),
            ico(&[&dib(2, 2, 32, &[], &xor, &[0; 8])]),
        )
        .unwrap();
        std::fs::write(
            data.join("manifest.json"),
            serde_json::json!({
                "game_id": "subnautica",
                "source_game": install.join("Subnautica_Data").to_string_lossy(),
            })
            .to_string(),
        )
        .unwrap();
        let game = crate::game_profile::Game::Subnautica;
        let loaded = load(&data, game);
        assert!(loaded.imported && loaded.image.is_some());
        assert!(data.join("game-icon.png").is_file());
        // Game uninstalled: the cache still resolves.
        std::fs::remove_dir_all(&install).unwrap();
        let loaded = load(&data, game);
        assert!(loaded.imported && loaded.image.is_some());
        let _ = std::fs::remove_dir_all(&base);
    }
    #[test]
    fn unimported_and_corrupt_icons_degrade_gracefully() {
        let dir = std::env::temp_dir().join(format!("atlas-icon-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let game = crate::game_profile::Game::BelowZero;
        assert!(!load(&dir, game).imported);
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"game_id":"below-zero","source_game":"/nonexistent/SubnauticaZero.app"}"#,
        )
        .unwrap();
        std::fs::write(dir.join("game-icon.png"), b"corrupt").unwrap();
        let loaded = load(&dir, game);
        assert!(loaded.imported);
        assert!(loaded.image.is_none());
        // A manifest for the other game is not an import of this one.
        std::fs::write(dir.join("manifest.json"), r#"{"game_id":"subnautica"}"#).unwrap();
        assert!(!load(&dir, game).imported);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
