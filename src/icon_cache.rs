//! Bounded asynchronous icons. Disk access and decoding never run on a UI frame.
use eframe::egui;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
};
const MAX_ENTRIES: usize = 512;
const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_PENDING: usize = 8;
struct Entry {
    image: Option<egui::TextureHandle>,
    bytes: usize,
    used: u64,
}
#[derive(Default)]
pub struct Cache {
    // Keyed by (path, revision): one cache serves callers whose
    // icons come from different datasets (an Inspect base-piece
    // header at revision 0 beside its inventory grid at the
    // crafting-icons revision). A single cache-wide revision
    // cleared every entry and pending decode whenever the two
    // alternated within a frame, so grid icons never finished
    // decoding and cells stayed blank.
    entries: HashMap<(PathBuf, u64), Entry>,
    pending: HashMap<(PathBuf, u64), mpsc::Receiver<Result<egui::ColorImage, String>>>,
    clock: u64,
    bytes: usize,
}
impl Cache {
    #[cfg(test)]
    pub(crate) fn was_requested(&self, root: &Path, name: &str) -> bool {
        let key = root.join(name);
        self.entries.keys().any(|(path, _)| path == &key)
            || self.pending.keys().any(|(path, _)| path == &key)
    }
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.pending.is_empty()
    }
    /// True once decoding this file has finished and failed, so
    /// callers can tell a missing file from a pending decode
    /// instead of leaving the slot blank indefinitely.
    pub fn is_failed(&self, root: &Path, name: &str) -> bool {
        let key = root.join(name);
        self.entries
            .iter()
            .any(|((path, _), entry)| path == &key && entry.image.is_none())
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.pending.clear();
        self.bytes = 0;
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let ready: Vec<_> = self
            .pending
            .iter()
            .filter_map(|(key, rx)| match rx.try_recv() {
                Ok(value) => Some((key.clone(), value)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some((key.clone(), Err("Icon decoder stopped".into())))
                }
                Err(mpsc::TryRecvError::Empty) => None,
            })
            .collect();
        for (key, result) in ready {
            self.pending.remove(&key);
            let image = result.ok().map(|image| {
                ctx.load_texture(key.0.to_string_lossy(), image, egui::TextureOptions::LINEAR)
            });
            let bytes = image
                .as_ref()
                .map(|t| t.size()[0] * t.size()[1] * 4)
                .unwrap_or(0);
            while self.entries.len() >= MAX_ENTRIES || self.bytes + bytes > MAX_BYTES {
                let Some(old) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.used)
                    .map(|(k, _)| k.clone())
                else {
                    break;
                };
                self.bytes -= self.entries.remove(&old).unwrap().bytes;
            }
            if let Some(old) = self.entries.remove(&key) {
                self.bytes -= old.bytes;
            }
            self.bytes += bytes;
            self.entries.insert(
                key,
                Entry {
                    image,
                    bytes,
                    used: self.clock,
                },
            );
        }
        if !self.pending.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
    /// Revision is supplied by the imported icon dataset or a caller's reload event,
    /// and scopes only this icon: a changed revision re-decodes
    /// that file, other revisions' entries stay cached.
    /// A cached hit performs no metadata calls and failed files are remembered too.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        root: &Path,
        name: &str,
        revision: u64,
    ) -> Option<egui::TextureHandle> {
        self.clock = self.clock.wrapping_add(1);
        self.poll(ctx);
        let path = Path::new(name);
        if path.as_os_str().is_empty() || !crate::common::all_components_normal(path) {
            return None;
        }
        let key = (root.join(path), revision);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.used = self.clock;
            return entry.image.clone();
        }
        if !self.pending.contains_key(&key) && self.pending.len() < MAX_PENDING {
            let root = root.to_path_buf();
            let name = name.to_owned();
            self.pending.insert(
                key,
                crate::worker::spawn(ctx.clone(), move || decode(&root, &name)),
            );
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        None
    }
}
fn decode(root: &Path, name: &str) -> Result<egui::ColorImage, String> {
    let relative = Path::new(name);
    if !crate::common::all_components_normal(relative) {
        return Err("Invalid icon path".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = root
        .join(relative)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if !path.starts_with(&root)
        || std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 16 * 1024 * 1024
    {
        return Err("Invalid icon file".into());
    }
    // Imported icons are PNG; save-slot screenshots are JPEG
    // (`screenshot.jpg`). Anything else is rejected by extension
    // before decoding, with the same size/allocation limits.
    let is_jpeg = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"));
    let decoded = crate::common::decode_image_path(
        &path,
        2048,
        32 * 1024 * 1024,
        if is_jpeg {
            None
        } else {
            Some("Expected PNG icon")
        },
    )?;
    let image = decoded.thumbnail(256, 256).to_rgba8();
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [image.width() as usize, image.height() as usize],
        image.as_raw(),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    fn wait(
        cache: &mut Cache,
        ctx: &egui::Context,
        root: &Path,
        revision: u64,
    ) -> egui::TextureHandle {
        let started = std::time::Instant::now();
        let deadline = started + std::time::Duration::from_secs(30);
        loop {
            if let Some(image) = cache.get(ctx, root, "icon.png", revision) {
                return image;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "icon revision {revision} under {} did not load after {:?}",
                root.display(),
                started.elapsed()
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    #[test]
    fn cache_hits_do_not_reopen_files_and_revisions_release_old_textures() {
        let root = crate::common::unique_test_dir("icon-cache");
        std::fs::create_dir_all(&root).unwrap();
        image::RgbaImage::from_pixel(512, 512, image::Rgba([255, 0, 0, 255]))
            .save(root.join("icon.png"))
            .unwrap();
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        let first = wait(&mut cache, &ctx, &root, 1);
        assert_eq!(first.size(), [256, 256]);
        std::fs::remove_file(root.join("icon.png")).unwrap();
        assert_eq!(
            cache.get(&ctx, &root, "icon.png", 1).unwrap().id(),
            first.id()
        );
        assert!(cache.get(&ctx, &root, "icon.png", 2).is_none());
        // The revision-1 entry survives beside the pending
        // revision-2 decode of the same file.
        assert_eq!(cache.entries.len(), 1);
        assert!(decode(&root, "../icon.png").is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn alternating_revisions_in_one_cache_both_decode() {
        // Regression: an Inspect base-piece header (revision 0)
        // beside its inventory grid (crafting-icons revision)
        // alternated revisions every frame; a cache-wide revision
        // cleared pending decodes each time and grid cells stayed
        // blank. Both revisions must finish.
        let root = crate::common::unique_test_dir("icon-cache-alternating");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["header.png", "grid.png"] {
            image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 255, 0, 255]))
                .save(root.join(name))
                .unwrap();
        }
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        let started = std::time::Instant::now();
        loop {
            let header = cache.get(&ctx, &root, "header.png", 0);
            let grid = cache.get(&ctx, &root, "grid.png", 7);
            if header.is_some() && grid.is_some() {
                break;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(30),
                "alternating revisions did not decode"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn jpeg_screenshots_decode_and_failures_are_reported() {
        // Regression: the `image` crate was built PNG-only, so
        // every save-slot `screenshot.jpg` failed decoding and
        // the thumbnail slot stayed blank.
        let root = crate::common::unique_test_dir("icon-cache-jpeg");
        std::fs::create_dir_all(&root).unwrap();
        image::RgbImage::from_pixel(320, 180, image::Rgb([40, 90, 120]))
            .save(root.join("screenshot.jpg"))
            .unwrap();
        let image = decode(&root, "screenshot.jpg").expect("JPEG screenshot decodes");
        assert_eq!(image.size, [256, 144]);
        // A corrupt file is remembered as failed, not pending.
        std::fs::write(root.join("broken.jpg"), b"not a jpeg").unwrap();
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        assert!(cache.get(&ctx, &root, "broken.jpg", 0).is_none());
        assert!(!cache.is_failed(&root, "broken.jpg"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !cache.is_failed(&root, "broken.jpg") {
            assert!(std::time::Instant::now() < deadline);
            let _ = cache.get(&ctx, &root, "broken.jpg", 0);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn completed_textures_are_evicted_to_the_entry_budget() {
        let ctx = egui::Context::default();
        let mut cache = Cache::default();
        for i in 0..MAX_ENTRIES + 20 {
            let (tx, rx) = mpsc::channel();
            tx.send(Ok(egui::ColorImage::filled([1, 1], egui::Color32::WHITE)))
                .unwrap();
            cache.pending.insert((PathBuf::from(i.to_string()), 0), rx);
            cache.poll(&ctx);
            cache.clock += 1;
        }
        assert_eq!(cache.entries.len(), MAX_ENTRIES);
        assert!(!cache.entries.contains_key(&(PathBuf::from("0"), 0)));
        assert!(cache.bytes <= MAX_BYTES);
    }
}
