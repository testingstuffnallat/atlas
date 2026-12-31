//! Small helpers shared across screens, kept in one place so the
//! copies cannot drift apart.

use std::ffi::OsStr;

/// Ordinary spelling of a Windows verbatim drive/UNC path.
/// Canonicalisation is still used internally for containment and
/// equality; this is only for values that escape to display,
/// persistence, environment, plans, configs or subprocesses, where
/// `\\?\` breaks tools that string-join path components. Other
/// device paths have no ordinary equivalent and are unchanged.
pub(crate) fn normalize_windows_path(path: &std::path::Path) -> std::path::PathBuf {
    let text = path.to_string_lossy();
    let slash = text.replace('/', "\\");
    if let Some(rest) = slash.strip_prefix("\\\\?\\UNC\\") {
        return std::path::PathBuf::from(format!("\\\\{rest}"));
    }
    if let Some(rest) = slash.strip_prefix("\\\\?\\")
        && rest.len() >= 3
        && rest.as_bytes()[1] == b':'
        && rest.as_bytes()[2] == b'\\'
        && rest.as_bytes()[0].is_ascii_alphabetic()
    {
        return std::path::PathBuf::from(rest);
    }
    path.to_path_buf()
}

pub(crate) fn normalize_windows_path_str(text: &str) -> String {
    normalize_windows_path(std::path::Path::new(text))
        .to_string_lossy()
        .into_owned()
}

/// Reject ordinary Windows spellings that cannot safely represent
/// the path handed to a helper. Callers validate the actual final
/// argument where suffixes are appended by that helper.
pub(crate) fn validate_windows_handoff_path(path: &std::path::Path) -> Result<(), String> {
    let ordinary = normalize_windows_path(path);
    let text = ordinary.to_string_lossy();
    let is_windows_absolute = (text.len() >= 3
        && text.as_bytes()[1] == b':'
        && matches!(text.as_bytes()[2], b'\\' | b'/'))
        || text.starts_with("\\\\");
    if !is_windows_absolute {
        return Ok(());
    }
    if text.chars().count() > 259 {
        return Err(format!(
            "Path is too long for Windows import tools: {}. Choose a shorter Atlas folder.",
            ordinary.display()
        ));
    }
    for component in text.split(['\\', '/']).filter(|part| !part.is_empty()) {
        if component.ends_with(['.', ' ']) && !component.ends_with(':') {
            return Err(format!(
                "Path contains a folder name Windows import tools cannot use safely: {}. Choose a different Atlas folder.",
                ordinary.display()
            ));
        }
        let stem = component
            .split('.')
            .next()
            .unwrap_or(component)
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (stem.len() == 4
                && (stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.as_bytes()[3].is_ascii_digit()
                && stem.as_bytes()[3] != b'0')
        {
            return Err(format!(
                "Path contains a reserved Windows folder name: {}. Choose a different Atlas folder.",
                ordinary.display()
            ));
        }
    }
    Ok(())
}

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
    command.arg(normalize_windows_path_str(
        &target.as_ref().to_string_lossy(),
    ));
    command
}

/// Concise failure text for banners/records. Full command, log,
/// traceback and paths remain in the import log only.
pub(crate) fn concise_failure_message(message: &str) -> String {
    if message.contains("assembly architecture is not compatible") {
        return "Game Schema failed: .NET architecture incompatible".into();
    }
    if message.contains("-1073741502")
        || message.contains("3221225794")
        || message.to_lowercase().contains("0xc0000142")
    {
        return "Import failed: Windows helper startup failed (DLL initialisation)".into();
    }
    if message.contains("filename, directory name, or volume label syntax is incorrect") {
        return "AssetStudio export failed: invalid Windows path syntax".into();
    }
    let mut line = message
        .lines()
        .map(str::trim)
        .find(|line| {
            !line.is_empty()
                && !line.starts_with("COMMAND ")
                && !line.starts_with("Traceback")
                && !line.starts_with("File \"")
        })
        .unwrap_or("Import Failed")
        .to_owned();
    if line.contains("Also Required data failed to import:") {
        line = "Required data failed to import".into();
    }
    if let Some(index) = line.find(" See ") {
        let tail = &line[index + 5..];
        if tail.contains('\\') || tail.contains('/') {
            line.truncate(index);
        }
    }
    // Replace absolute-path-looking tokens without a regex dependency.
    let mut cleaned = String::new();
    for token in line.split_whitespace() {
        let trimmed = token.trim_matches(|c| matches!(c, '\'' | '"' | '(' | ')' | ','));
        let is_path = (trimmed.len() >= 3
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'))
            || trimmed.starts_with("\\\\")
            || (trimmed.starts_with('/') && trimmed.matches('/').count() >= 2);
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        cleaned.push_str(if is_path { "<path>" } else { token });
    }
    if cleaned.chars().count() > 240 {
        cleaned = cleaned
            .chars()
            .take(237)
            .collect::<String>()
            .trim_end()
            .to_owned()
            + "...";
    }
    if cleaned.is_empty() {
        "Import Failed".into()
    } else {
        cleaned
    }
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
    use std::path::{Path, PathBuf};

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
    fn windows_verbatim_paths_normalise_for_handoff() {
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\C:\Users\user\atlas-data")),
            PathBuf::from(r"C:\Users\user\atlas-data")
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\UNC\server\share\atlas")),
            PathBuf::from(r"\\server\share\atlas")
        );
        assert_eq!(
            normalize_windows_path(Path::new("//?/C:/Users/user/atlas")),
            PathBuf::from(r"C:\Users\user\atlas")
        );
        assert_eq!(
            normalize_windows_path(Path::new(r"\\?\GLOBALROOT\Device\HarddiskVolume1")),
            PathBuf::from(r"\\?\GLOBALROOT\Device\HarddiskVolume1")
        );
        assert_eq!(
            normalize_windows_path(Path::new("/home/user/atlas")),
            PathBuf::from("/home/user/atlas")
        );
        assert!(validate_windows_handoff_path(Path::new(r"C:\Users\user\atlas-data")).is_ok());
        assert!(validate_windows_handoff_path(Path::new(r"\\?\C:\atlas-data.")).is_err());
        assert!(validate_windows_handoff_path(Path::new(r"C:\CON\atlas")).is_err());
        let long = format!(r"C:\{}", "a".repeat(260));
        assert!(validate_windows_handoff_path(Path::new(&long)).is_err());
    }

    #[test]
    fn failure_messages_are_concise() {
        let raw = "COMMAND ['dotnet']\nSystem.IO.FileLoadException: assembly architecture is not compatible with the current process architecture.\nTraceback";
        assert_eq!(
            concise_failure_message(raw),
            "Game Schema failed: .NET architecture incompatible"
        );
        assert_eq!(
            concise_failure_message(&"x".repeat(5000)).chars().count(),
            240
        );
    }

    #[test]
    fn random_hex_has_two_digits_per_byte() {
        let token = random_hex(16).unwrap();
        assert_eq!(token.len(), 32);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    }
}
