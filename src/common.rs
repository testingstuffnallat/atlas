//! Small helpers shared across screens, kept in one place so the
//! copies cannot drift apart.

use std::ffi::OsStr;

/// Reveal a folder or URL with the OS opener; best effort, no error
/// surface.
fn open_external_command(target: impl AsRef<OsStr>) -> std::process::Command {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let program = "xdg-open";
    let mut command = crate::process::command(program);
    // End-of-options where the opener supports it, so a target
    // starting with '-' is a path/URL, never a flag. Only macOS
    // `open` accepts `--`; xdg-open and Windows explorer reject it.
    #[cfg(target_os = "macos")]
    command.arg("--");
    command.arg(target);
    command
}

pub(crate) fn open_external(target: impl AsRef<OsStr>) {
    let _ = open_external_command(target).spawn();
}

/// Lowercase hex token from `bytes` of OS randomness.
pub(crate) fn random_hex(bytes: usize) -> Result<String, String> {
    let mut random = vec![0u8; bytes];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    Ok(random.iter().map(|b| format!("{b:02x}")).collect())
}

/// Plain 3D vector. `unit` stays with its callers: the camera and
/// collision code deliberately treat near-zero vectors differently.
pub(crate) type V3 = [f32; 3];

pub(crate) fn add(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] + b[i])
}

pub(crate) fn sub(a: V3, b: V3) -> V3 {
    std::array::from_fn(|i| a[i] - b[i])
}

pub(crate) fn mul(a: V3, s: f32) -> V3 {
    a.map(|v| v * s)
}

pub(crate) fn dot(a: V3, b: V3) -> f32 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

pub(crate) fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// Decode an image file with explicit size/allocation limits.
/// `png_error` requires the guessed format to be PNG and is the
/// error returned when it is not; without it the format comes from
/// the file extension, as before. Callers keep their own
/// downscaling, which differs per surface.
pub(crate) fn decode_image_path(
    path: &std::path::Path,
    max_side: u32,
    max_alloc: u64,
    png_error: Option<&str>,
) -> Result<image::DynamicImage, String> {
    let reader = image::ImageReader::open(path).map_err(|e| e.to_string())?;
    decode_image(reader, max_side, max_alloc, png_error, png_error.is_some())
}

/// Bytes variant of [`decode_image_path`]; the format is always
/// guessed from the contents.
pub(crate) fn decode_image_bytes(
    bytes: &[u8],
    max_side: u32,
    max_alloc: u64,
    png_error: Option<&str>,
) -> Result<image::DynamicImage, String> {
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes));
    decode_image(reader, max_side, max_alloc, png_error, true)
}

fn decode_image<R: std::io::BufRead + std::io::Seek>(
    reader: image::ImageReader<R>,
    max_side: u32,
    max_alloc: u64,
    png_error: Option<&str>,
    guess_format: bool,
) -> Result<image::DynamicImage, String> {
    let mut reader = if guess_format {
        let reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
        if let Some(png_error) = png_error
            && reader.format() != Some(image::ImageFormat::Png)
        {
            return Err(png_error.into());
        }
        reader
    } else {
        reader
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(max_side);
    limits.max_image_height = Some(max_side);
    limits.max_alloc = Some(max_alloc);
    reader.limits(limits);
    reader.decode().map_err(|e| e.to_string())
}

/// Every component is a plain name: no root, prefix, `.` or `..`.
/// An empty path has no components and passes, as the inline
/// checks this replaces did; callers that reject empty keep that
/// check themselves.
pub(crate) fn all_components_normal(path: &std::path::Path) -> bool {
    path.components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// A non-empty relative path of plain names, with no backslash or
/// drive/ADS colon, so it means the same on every OS.
pub(crate) fn valid_relative(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', ':'])
        && all_components_normal(std::path::Path::new(name))
}

/// Exactly one path component, whatever kind it is. Callers pair
/// this with their own containment check, as before.
pub(crate) fn single_component(path: &std::path::Path) -> bool {
    path.components().count() == 1
}

/// Unique per test invocation, including parallel tests in one
/// process and repeated runs sharing a temporary directory.
#[cfg(test)]
pub(crate) fn unique_test_dir(label: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("atlas-{label}-{}-{stamp}-{id}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn relative_path_predicates_keep_their_edges() {
        assert!(valid_relative("a/b.png"));
        assert!(!valid_relative(""));
        assert!(!valid_relative("../a"));
        assert!(!valid_relative("/a"));
        assert!(!valid_relative("a\\b"));
        assert!(!valid_relative("C:a"));
        assert!(all_components_normal(Path::new("")));
        assert!(all_components_normal(Path::new("a/b")));
        assert!(!all_components_normal(Path::new("a/../b")));
        assert!(single_component(Path::new("a.png")));
        assert!(single_component(Path::new("..")));
        assert!(!single_component(Path::new("a/b")));
        assert!(!single_component(Path::new("")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn open_external_ends_options_before_target() {
        let command = open_external_command("-leading-dash");
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, ["--", "-leading-dash"]);
    }

    #[test]
    fn random_hex_has_two_digits_per_byte() {
        let token = random_hex(16).unwrap();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
