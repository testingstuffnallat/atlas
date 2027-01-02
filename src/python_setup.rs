//! Automatic Python selection and private runtime setup.
//!
//! Selection order for [`resolve`] is: a valid explicitly configured
//! interpreter, the bundled runtime, a cached Atlas-private runtime,
//! a discovered system interpreter, then (only when downloads are
//! both permitted and this call may acquire) the pinned
//! python-build-standalone runtime from the embedded tool catalog.
//! Automatic discovery deliberately considers only versioned or
//! otherwise specific candidates (for example `python3.13`, the
//! Windows `py` launcher and standard install folders), never the
//! plain `python`/`python3` default names, and never executes a
//! Microsoft Store `WindowsApps` alias. Nothing here modifies PATH,
//! the system Python or anything outside the Atlas tools folder,
//! and no administrator access is used.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const CATALOG_JSON: &str = include_str!("../distribution/tool-catalog.json");

const LABEL_DOWNLOADING: &str = "Downloading Python";
const LABEL_INSTALLING: &str = "Installing Python";
const LABEL_PREPARING: &str = "Preparing Python Environment";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const VENV_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const PY_LIST_TIMEOUT: Duration = Duration::from_secs(15);
const LOCK_WAIT_TIMEOUT: Duration = Duration::from_secs(600);
const LOCK_STALE_AFTER: Duration = Duration::from_secs(180);
const LOCK_HEARTBEAT: Duration = Duration::from_secs(30);
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(30 * 60);
const MAX_REDIRECTS: usize = 5;
const MAX_DOWNLOAD_ATTEMPTS: usize = 4;
/// Bounded backoff between private-runtime rename/cleanup attempts.
/// Mirrors importer/lib/dataset.py::replace_with_retry: ten attempts
/// total, waiting 0.2s, 0.4s, ... 1.8s between them, because on
/// Windows antivirus or a just-probed interpreter can briefly hold
/// a directory and make rename/remove fail with Access is denied.
const RENAME_RETRY_DELAYS: [Duration; 9] = [
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(600),
    Duration::from_millis(800),
    Duration::from_millis(1_000),
    Duration::from_millis(1_200),
    Duration::from_millis(1_400),
    Duration::from_millis(1_600),
    Duration::from_millis(1_800),
];

const MAX_ARCHIVE_ENTRIES: usize = 30_000;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 768 * 1024 * 1024;
const MAX_ARCHIVE_FILE_BYTES: u64 = 384 * 1024 * 1024;
const MAX_ARCHIVE_PATH_CHARS: usize = 1024;
const MAX_ARCHIVE_DEPTH: usize = 32;
const MAX_MARKER_BYTES: u64 = 64 * 1024;
const MAX_CATALOG_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;

const RUNTIME_MARKER: &str = ".atlas-runtime.json";
const RUNTIME_FORMAT: &str = "atlas-python-runtime/1";
const VENV_STAMP: &str = ".atlas-python-env.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Configured,
    Bundled,
    Private,
    System,
}

impl Source {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Source::Configured => "configured",
            Source::Bundled => "bundled",
            Source::Private => "private",
            Source::System => "system",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Selected {
    pub(crate) executable: PathBuf,
    pub(crate) source: Source,
    pub(crate) version: (u32, u32, u32),
    pub(crate) architecture: String,
    pub(crate) notes: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Options {
    pub(crate) resources: PathBuf,
    pub(crate) tools: PathBuf,
    pub(crate) configured: String,
    pub(crate) permit_download: bool,
    pub(crate) acquire: bool,
    pub(crate) cancel_file: Option<PathBuf>,
    pub(crate) cancelled: Option<Arc<AtomicBool>>,
}

/// Cancellation shared by the lock wait, probes, download and
/// extraction. Either signal cancels.
#[derive(Clone, Default)]
struct Cancel {
    file: Option<PathBuf>,
    flag: Option<Arc<AtomicBool>>,
}

impl Cancel {
    fn from_options(options: &Options) -> Self {
        Self {
            file: options.cancel_file.clone(),
            flag: options.cancelled.clone(),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
            || self.file.as_ref().is_some_and(|file| file.exists())
    }

    fn check(&self) -> Result<(), String> {
        if self.is_cancelled() {
            Err("Python setup cancelled.".to_owned())
        } else {
            Ok(())
        }
    }

    fn sleep(&self, duration: Duration) -> Result<(), String> {
        let deadline = Instant::now() + duration;
        loop {
            self.check()?;
            let now = Instant::now();
            if now >= deadline {
                return Ok(());
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
        }
    }
}

/// Why a retried filesystem operation stopped.
enum RetryFailure {
    Io(std::io::Error),
    Cancelled,
}

impl std::fmt::Display for RetryFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RetryFailure::Io(error) => write!(formatter, "{error}"),
            RetryFailure::Cancelled => write!(formatter, "Python setup cancelled."),
        }
    }
}

/// Errors worth retrying: a transient Windows lock surfaces as
/// PermissionDenied (Access is denied, os error 5) or as a sharing/
/// lock violation (os errors 32/33); Interrupted is always transient.
/// Everything else (missing source, cross-device, read-only media)
/// fails immediately so real problems are not masked by delay.
fn is_transient_io_error(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Interrupted
    ) || matches!(error.raw_os_error(), Some(32 | 33))
}

/// Run `operation`, retrying transient lock errors with bounded
/// backoff. Cancellation is checked before every attempt and during
/// every wait, so a cancelled setup stops promptly; callers that
/// must roll back pass a fresh `Cancel::default()` instead.
fn retry_transient<T>(
    cancel: &Cancel,
    delays: &[Duration],
    mut operation: impl FnMut() -> std::io::Result<T>,
) -> Result<T, RetryFailure> {
    let mut attempt = 0;
    loop {
        if cancel.is_cancelled() {
            return Err(RetryFailure::Cancelled);
        }
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !is_transient_io_error(&error) || attempt >= delays.len() {
                    return Err(RetryFailure::Io(error));
                }
                cancel
                    .sleep(delays[attempt])
                    .map_err(|_| RetryFailure::Cancelled)?;
                attempt += 1;
            }
        }
    }
}

fn rename_with_retry(from: &Path, to: &Path, cancel: &Cancel) -> Result<(), RetryFailure> {
    retry_transient(cancel, &RENAME_RETRY_DELAYS, || std::fs::rename(from, to))
}

/// Best-effort directory removal with the same transient-lock
/// retries; a leftover staging/trash folder is cleaned up by a
/// later run, so failure here never fails setup by itself.
fn remove_dir_all_with_retry(path: &Path, cancel: &Cancel) {
    let _ = retry_transient(cancel, &RENAME_RETRY_DELAYS, || {
        std::fs::remove_dir_all(path)
    });
}

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

fn unix_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_owned()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

fn push_note(notes: &mut Vec<String>, note: String) {
    if notes.len() < 24 && !notes.contains(&note) {
        notes.push(note);
    }
}

fn summarise_rejections(rejected: &[String]) -> String {
    if rejected.is_empty() {
        String::new()
    } else {
        format!(" Checked: {}.", truncate(&rejected.join("; "), 900))
    }
}

// ---------------------------------------------------------------------------
// Embedded catalog
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RuntimeEntry {
    url: String,
    sha256: String,
    filename: String,
    size: u64,
}

#[derive(Clone, Debug)]
struct Catalog {
    version: String,
    version_tuple: (u32, u32, u32),
    build: String,
    packages: Vec<(String, String)>,
    runtimes: BTreeMap<String, RuntimeEntry>,
}

fn parse_version_tuple(text: &str) -> Option<(u32, u32, u32)> {
    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let micro = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, micro))
}

fn is_hex_sha256(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn parse_catalog(text: &str) -> Result<Catalog, String> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("Tool catalog is invalid: {error}"))?;
    let python = value
        .get("python")
        .ok_or("Tool catalog has no Python entry.")?;
    let version = python
        .get("version")
        .and_then(|v| v.as_str())
        .ok_or("Tool catalog Python version is missing.")?
        .to_owned();
    let version_tuple =
        parse_version_tuple(&version).ok_or("Tool catalog Python version is invalid.")?;
    if version_tuple.0 != 3 || !(10..=13).contains(&version_tuple.1) {
        return Err(format!(
            "Tool catalog Python {version} is outside the supported 3.10-3.13 range."
        ));
    }
    let build = python
        .get("build")
        .and_then(|v| v.as_str())
        .filter(|build| !build.is_empty() && build.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or("Tool catalog Python build is invalid.")?
        .to_owned();
    let mut packages = Vec::new();
    if let Some(map) = value.get("python_packages").and_then(|v| v.as_object()) {
        for name in ["numpy", "shapely", "Pillow"] {
            let package_version = map
                .get(name)
                .and_then(|v| v.as_str())
                .filter(|v| {
                    !v.is_empty()
                        && v.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
                })
                .ok_or_else(|| format!("Tool catalog package {name} is invalid."))?;
            packages.push((name.to_owned(), package_version.to_owned()));
        }
    }
    let runtimes_value = python
        .get("runtimes")
        .and_then(|v| v.as_object())
        .ok_or("Tool catalog Python runtimes are missing.")?;
    let mut runtimes = BTreeMap::new();
    for (platform, entry) in runtimes_value {
        let url = entry
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or("Tool catalog Python URL is missing.")?
            .to_owned();
        let sha256 = entry
            .get("sha256")
            .and_then(|v| v.as_str())
            .filter(|sha| is_hex_sha256(sha))
            .ok_or("Tool catalog Python checksum is invalid.")?
            .to_owned();
        let filename = entry
            .get("filename")
            .and_then(|v| v.as_str())
            .filter(|name| {
                !name.is_empty() && !name.contains(['/', '\\']) && name.ends_with(".tar.gz")
            })
            .ok_or("Tool catalog Python filename is invalid.")?
            .to_owned();
        let size = entry
            .get("size")
            .and_then(|v| v.as_u64())
            .filter(|size| *size > 0 && *size <= MAX_CATALOG_ARCHIVE_BYTES)
            .ok_or("Tool catalog Python archive size is invalid.")?;
        // The download must be the exact pinned release asset, not
        // merely some HTTPS URL in the catalog.
        let expected_prefix = format!(
            "https://github.com/astral-sh/python-build-standalone/releases/download/{build}/"
        );
        let encoded_filename = filename.replace('+', "%2B");
        if url != format!("{expected_prefix}{encoded_filename}") {
            return Err(format!(
                "Tool catalog Python URL for {platform} is not the pinned release asset."
            ));
        }
        runtimes.insert(
            platform.clone(),
            RuntimeEntry {
                url,
                sha256,
                filename,
                size,
            },
        );
    }
    if runtimes.is_empty() {
        return Err("Tool catalog has no Python runtimes.".to_owned());
    }
    Ok(Catalog {
        version,
        version_tuple,
        build,
        packages,
        runtimes,
    })
}

fn catalog() -> Result<Catalog, String> {
    parse_catalog(CATALOG_JSON)
}

/// Catalog platform key for this build, or a direct explanation of
/// why no private runtime exists for it.
fn platform_key() -> Result<&'static str, String> {
    if cfg!(target_pointer_width = "32") {
        return Err(
            "Atlas's private Python is not available for 32-bit builds. Use a 64-bit Atlas build."
                .to_owned(),
        );
    }
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("osx-arm64"),
        ("macos", "x86_64") => Ok("osx-x64"),
        ("linux", "x86_64") | ("linux", "aarch64") => {
            if cfg!(target_env = "musl") {
                Err("Atlas's private Python is not available for musl Linux. \
                     Use a glibc Atlas build or a compatible installed Python."
                    .to_owned())
            } else if std::env::consts::ARCH == "x86_64" {
                Ok("linux-x64")
            } else {
                Ok("linux-arm64")
            }
        }
        ("windows", "x86_64") => Ok("win-x64"),
        ("windows", "aarch64") => Err(
            "Atlas's private Python is not available for Windows ARM64. \
             Use the x64 Atlas build under Windows emulation."
                .to_owned(),
        ),
        (os, arch) => Err(format!(
            "Atlas's private Python is not available for {os} ({arch})."
        )),
    }
}

/// Interpreter architecture from `sysconfig.get_platform()`, with
/// `platform.machine()` only as a fallback. Under Windows ARM64
/// emulation an x64 Python reports machine `ARM64` (the native host)
/// but platform `win-amd64` (the interpreter), and the interpreter
/// architecture is what package compatibility depends on. The
/// fallback covers ambiguous platforms such as macOS universal2,
/// where the running process architecture decides.
fn normalize_architecture(machine: &str, platform_name: Option<&str>) -> Option<&'static str> {
    if let Some(platform_name) = platform_name {
        let platform_name = platform_name.trim().to_ascii_lowercase();
        let suffix = platform_name.rsplit('-').next().unwrap_or("");
        match suffix {
            "x86_64" | "amd64" | "x64" => return Some("x64"),
            "arm64" | "aarch64" => return Some("arm64"),
            _ => {}
        }
    }
    match machine.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => Some("x64"),
        "arm64" | "aarch64" => Some("arm64"),
        _ => None,
    }
}

fn expected_architecture() -> Option<&'static str> {
    // Native Windows ARM64 has no private Python, but an x64
    // interpreter and the x64 helpers run emulated, so accept x64
    // there instead of making the build unable to import at all.
    if std::env::consts::OS == "windows" && std::env::consts::ARCH == "aarch64" {
        return Some("x64");
    }
    match std::env::consts::ARCH {
        "x86_64" => Some("x64"),
        "aarch64" => Some("arm64"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Interpreter probing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    program: PathBuf,
    args: Vec<String>,
    label: String,
    source: Source,
    /// Keep `program` as the selected executable (preserves venv and
    /// framework symlinks). The Windows `py` launcher instead
    /// reports the real interpreter through the probe.
    keep_program_path: bool,
}

impl Candidate {
    fn new(program: PathBuf, label: impl Into<String>, source: Source) -> Self {
        Self {
            program,
            args: Vec::new(),
            label: label.into(),
            source,
            keep_program_path: true,
        }
    }
}

fn is_windows_apps_path(path: &Path) -> bool {
    path.to_string_lossy()
        .split(['\\', '/'])
        .any(|component| component.eq_ignore_ascii_case("WindowsApps"))
}

fn executable_regular_file(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Absolute form of `path` that keeps the final component (and so
/// any venv/framework symlink) intact.
fn absolute_path(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    if let (Some(parent), Some(name)) = (joined.parent(), joined.file_name())
        && let Ok(canonical_parent) = std::fs::canonicalize(parent)
    {
        return crate::common::normalize_windows_path(&canonical_parent.join(name));
    }
    crate::common::normalize_windows_path(&joined)
}

fn sanitise_probe_env(command: &mut std::process::Command) {
    command.env_clear();
    command
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("LANG", "C")
        .env("LC_ALL", "C");
    #[cfg(windows)]
    {
        let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_owned());
        command.env("PATH", format!("{system_root}\\System32;{system_root}"));
        command.env("SystemRoot", &system_root);
        command.env("WINDIR", &system_root);
        command.env("PATHEXT", ".EXE;.CMD;.BAT;.COM");
        for name in [
            "TEMP",
            "TMP",
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "ProgramData",
        ] {
            if let Ok(value) = std::env::var(name) {
                command.env(name, value);
            }
        }
    }
    #[cfg(not(windows))]
    {
        command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        for name in ["HOME", "TMPDIR", "USER", "LOGNAME"] {
            if let Ok(value) = std::env::var(name)
                && (name == "USER" || name == "LOGNAME" || Path::new(&value).is_absolute())
            {
                command.env(name, value);
            }
        }
    }
}

fn probe_script(check_packages: bool) -> String {
    // Mirrors the bootstrap base check: CPython identity plus the
    // standard-library modules venv creation and imports rely on.
    let packages = if check_packages {
        "import numpy,shapely,PIL;"
    } else {
        ""
    };
    let package_versions = if check_packages {
        "'packages':{'numpy':numpy.__version__,'shapely':shapely.__version__,'Pillow':PIL.__version__},"
    } else {
        "'packages':{},"
    };
    format!(
        "import ensurepip,hashlib,json,platform,ssl,struct,sys,sysconfig,tarfile,venv,zipfile;{packages}\
         hashlib.sha256(b'atlas').hexdigest();tarfile.data_filter;\
         print(json.dumps({{\
         'implementation':platform.python_implementation(),\
         'version':list(sys.version_info[:3]),\
         'bits':struct.calcsize('P')*8,\
         'machine':platform.machine(),\
         'platform':sysconfig.get_platform(),\
         'executable':sys.executable,\
         'openssl':ssl.OPENSSL_VERSION,\
         'ensurepip':ensurepip.version(),\
         {package_versions}\
         }}))"
    )
}

struct ProbeOutcome {
    version: (u32, u32, u32),
    architecture: String,
    executable: PathBuf,
}

fn read_capped_thread<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> std::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    let retained = count.min(limit.saturating_sub(bytes.len()));
                    bytes.extend_from_slice(&chunk[..retained]);
                }
            }
        }
        let _ = tx.send(bytes);
    });
    rx
}

/// Run a candidate interpreter isolated (`-I -B`), with a sanitised
/// environment and a hard timeout, and validate what it reports.
/// WindowsApps aliases are rejected by path and never executed.
fn probe_candidate(
    candidate: &Candidate,
    cancel: &Cancel,
    timeout: Duration,
    expected_packages: Option<&[(String, String)]>,
) -> Result<ProbeOutcome, String> {
    for attempt in 1..=4 {
        match probe_candidate_once(candidate, cancel, timeout, expected_packages) {
            Err(error) if attempt < 4 && error.starts_with("transient startup failure") => {
                std::thread::sleep(Duration::from_millis(500 << (attempt - 1)));
            }
            result => return result,
        }
    }
    unreachable!()
}

fn probe_candidate_once(
    candidate: &Candidate,
    cancel: &Cancel,
    timeout: Duration,
    expected_packages: Option<&[(String, String)]>,
) -> Result<ProbeOutcome, String> {
    cancel.check()?;
    if is_windows_apps_path(&candidate.program) {
        return Err("Microsoft Store alias".to_owned());
    }
    if candidate.program.components().count() <= 1 && !candidate.program.is_absolute() {
        return Err("not found on PATH".to_owned());
    }
    if !executable_regular_file(&candidate.program) {
        return Err("not an executable file".to_owned());
    }
    if let Ok(canonical) = std::fs::canonicalize(&candidate.program)
        && is_windows_apps_path(&canonical)
    {
        return Err("Microsoft Store alias".to_owned());
    }
    let mut command = crate::process::command(&candidate.program);
    command
        .args(&candidate.args)
        .arg("-I")
        .arg("-B")
        .arg("-c")
        .arg(probe_script(expected_packages.is_some()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    sanitise_probe_env(&mut command);
    crate::process::isolate(&mut command);
    let mut child = command.spawn().map_err(|error| {
        // ETXTBSY: a just-written/replaced interpreter (fresh
        // private Python install) can refuse exec briefly on Unix.
        if crate::process::is_transient_windows_spawn_error(&error)
            || error.raw_os_error() == Some(26)
        {
            format!("transient startup failure: could not start ({error})")
        } else {
            format!("could not start ({error})")
        }
    })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        crate::process::terminate_and_reap(&mut child, Duration::from_secs(2));
        return Err("missing probe output pipe".to_owned());
    };
    let stdout_rx = read_capped_thread(stdout, 64 * 1024);
    let stderr_rx = read_capped_thread(stderr, 64 * 1024);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if cancel.is_cancelled() {
                    crate::process::terminate_and_reap(&mut child, Duration::from_secs(2));
                    return Err("Python setup cancelled.".to_owned());
                }
                if started.elapsed() > timeout {
                    crate::process::terminate_and_reap(&mut child, Duration::from_secs(2));
                    return Err(format!("probe timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                crate::process::terminate_and_reap(&mut child, Duration::from_secs(2));
                return Err(format!("probe failed ({error})"));
            }
        }
    };
    let stdout = stdout_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();
    let stderr = stderr_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_default();
    if !status.success() {
        if crate::process::is_transient_windows_child_status(status) {
            return Err(format!(
                "transient startup failure: probe exited with {status}"
            ));
        }
        let text = String::from_utf8_lossy(&stderr);
        let detail = text
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim();
        let missing = detail
            .split("No module named ")
            .nth(1)
            .map(|rest| rest.trim_matches(|c| c == '\'' || c == '"'));
        return Err(match missing {
            Some(module) if !module.is_empty() => {
                format!("missing Python module {module}")
            }
            _ if !detail.is_empty() => {
                format!("probe exited with {status}: {}", truncate(detail, 240))
            }
            _ => format!("probe exited with {status}"),
        });
    }
    let text = String::from_utf8_lossy(&stdout);
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("probe returned no output")?;
    let info: serde_json::Value =
        serde_json::from_str(line.trim()).map_err(|_| "probe returned unexpected output")?;
    let implementation = info
        .get("implementation")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let version_values = info
        .get("version")
        .and_then(|v| v.as_array())
        .ok_or("probe returned unexpected output")?;
    if version_values.len() < 3 {
        return Err("probe returned unexpected output".to_owned());
    }
    let mut version_parts = [0u32; 3];
    for (slot, value) in version_parts.iter_mut().zip(version_values.iter()) {
        *slot = value
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or("probe returned unexpected output")?;
    }
    let version = (version_parts[0], version_parts[1], version_parts[2]);
    let bits = info.get("bits").and_then(|v| v.as_u64()).unwrap_or(0);
    let machine = info.get("machine").and_then(|v| v.as_str()).unwrap_or("");
    let platform_name = info.get("platform").and_then(|v| v.as_str());
    let reported = info
        .get("executable")
        .and_then(|v| v.as_str())
        .filter(|path| !path.is_empty())
        .ok_or("probe returned unexpected output")?;
    if is_windows_apps_path(Path::new(reported)) {
        return Err("Microsoft Store alias".to_owned());
    }
    if implementation != "CPython" {
        return Err(format!(
            "{implementation} {}.{}.{} is not CPython",
            version.0, version.1, version.2
        ));
    }
    if version.0 != 3 || !(10..=13).contains(&version.1) || bits != 64 {
        return Err(format!(
            "Python {}.{}.{} {bits}-bit ({machine}) is unsupported",
            version.0, version.1, version.2
        ));
    }
    let architecture = normalize_architecture(machine, platform_name).ok_or_else(|| {
        format!(
            "Python architecture {} ({machine}) is unsupported",
            platform_name.unwrap_or("unknown platform")
        )
    })?;
    if let Some(expected) = expected_architecture()
        && architecture != expected
    {
        return Err(format!(
            "Python architecture {architecture} does not match this Atlas build ({expected})"
        ));
    }
    if let Some(expected) = expected_packages {
        let packages = info.get("packages");
        for (name, wanted) in expected {
            let found = packages
                .and_then(|map| map.get(name))
                .and_then(|v| v.as_str());
            if found != Some(wanted.as_str()) {
                return Err(format!(
                    "Python package {name} {} is not the pinned {wanted}",
                    found.unwrap_or("missing")
                ));
            }
        }
    }
    let executable = if candidate.keep_program_path {
        absolute_path(&candidate.program)
    } else {
        let reported_path = PathBuf::from(reported);
        if !executable_regular_file(&reported_path) {
            return Err("launcher reported a missing interpreter".to_owned());
        }
        absolute_path(&reported_path)
    };
    Ok(ProbeOutcome {
        version,
        architecture: architecture.to_owned(),
        executable,
    })
}

fn selected_from_probe(
    candidate: &Candidate,
    outcome: ProbeOutcome,
    notes: Vec<String>,
) -> Selected {
    Selected {
        executable: outcome.executable,
        source: candidate.source,
        version: outcome.version,
        architecture: outcome.architecture,
        notes,
    }
}

/// Probe candidates in order; first valid wins. Rejections are
/// collected for notes and error messages.
fn probe_first(
    candidates: &[Candidate],
    cancel: &Cancel,
    rejected: &mut Vec<String>,
) -> Result<Option<Selected>, String> {
    for candidate in candidates {
        cancel.check()?;
        match probe_candidate(candidate, cancel, PROBE_TIMEOUT, None) {
            Ok(outcome) => return Ok(Some(selected_from_probe(candidate, outcome, Vec::new()))),
            Err(reason) if reason == "Python setup cancelled." => return Err(reason),
            Err(reason) => rejected.push(format!("{}: {reason}", candidate.label)),
        }
    }
    Ok(None)
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct DiscoveryEnv {
    path_var: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    vars: BTreeMap<String, String>,
}

impl DiscoveryEnv {
    fn from_env() -> Self {
        let mut vars = BTreeMap::new();
        for name in [
            "LOCALAPPDATA",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "SystemRoot",
            "SystemDrive",
            "USERPROFILE",
            "PYENV_ROOT",
        ] {
            if let Ok(value) = std::env::var(name) {
                vars.insert(name.to_owned(), value);
            }
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            });
        Self {
            path_var: std::env::var_os("PATH"),
            home,
            vars,
        }
    }

    fn var_path(&self, name: &str) -> Option<PathBuf> {
        self.vars
            .get(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    }
}

fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        let key = if cfg!(any(target_os = "windows", target_os = "macos")) {
            path.to_string_lossy().to_ascii_lowercase()
        } else {
            path.to_string_lossy().into_owned()
        };
        if seen.insert(key) {
            out.push(path);
        }
    }
    out
}

fn path_entries(env: &DiscoveryEnv) -> Vec<PathBuf> {
    let Some(path_var) = &env.path_var else {
        return Vec::new();
    };
    // Relative and empty PATH entries resolve against the working
    // directory; automatic discovery never executes from there.
    // UNC entries are skipped for the same reason.
    let entries: Vec<PathBuf> = std::env::split_paths(path_var)
        .filter(|entry| entry.is_absolute())
        .filter(|entry| !entry.to_string_lossy().starts_with("\\\\"))
        .collect();
    dedupe_paths(entries)
}

/// Every PATH occurrence of each name, name by name (so a newer
/// versioned interpreter anywhere on PATH beats an older one), in
/// PATH order within a name. WindowsApps occurrences are skipped
/// without being executed.
fn path_occurrences(env: &DiscoveryEnv, names: &[String]) -> Vec<PathBuf> {
    let entries = path_entries(env);
    let mut found = Vec::new();
    for name in names {
        for entry in &entries {
            let path = entry.join(name);
            if executable_regular_file(&path) && !is_windows_apps_path(&path) {
                found.push(path);
            }
        }
    }
    dedupe_paths(found)
}

fn dedupe_candidates(candidates: Vec<Candidate>) -> Vec<Candidate> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for candidate in candidates {
        let program = if cfg!(target_os = "windows") {
            candidate.program.to_string_lossy().to_ascii_lowercase()
        } else {
            candidate.program.to_string_lossy().into_owned()
        };
        let key = format!("{program}\0{}", candidate.args.join("\0"));
        if seen.insert(key) {
            out.push(candidate);
        }
    }
    out
}

fn versioned_names() -> Vec<String> {
    let mut names = Vec::new();
    for minor in (10..=13).rev() {
        if cfg!(target_os = "windows") {
            names.push(format!("python3.{minor}.exe"));
            names.push(format!("python3{minor}.exe"));
        } else {
            names.push(format!("python3.{minor}"));
        }
    }
    names
}

fn pyenv_candidates(env: &DiscoveryEnv) -> Vec<Candidate> {
    let root = env
        .var_path("PYENV_ROOT")
        .or_else(|| env.home.as_ref().map(|home| home.join(".pyenv")));
    let Some(versions) = root.map(|root| root.join("versions")) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&versions) else {
        return Vec::new();
    };
    let mut dirs: Vec<(u32, u32, u32, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Version directories look like 3.13.7 or 3.12.4/envs/name;
        // only plain CPython installs are considered.
        if let Some(version) = parse_version_tuple(&name)
            && version.0 == 3
            && (10..=13).contains(&version.1)
        {
            dirs.push((version.0, version.1, version.2, entry.path()));
        }
    }
    dirs.sort_by_key(|b| std::cmp::Reverse((b.0, b.1, b.2)));
    let mut candidates = Vec::new();
    for (major, minor, micro, dir) in dirs {
        for relative in [
            format!("bin/python{major}.{minor}"),
            "bin/python3".to_owned(),
            "bin/python".to_owned(),
        ] {
            let path = dir.join(relative);
            if executable_regular_file(&path) {
                candidates.push(Candidate::new(
                    path,
                    format!("pyenv Python {major}.{minor}.{micro}"),
                    Source::System,
                ));
                break;
            }
        }
    }
    candidates
}

fn windows_py_launchers(env: &DiscoveryEnv) -> Vec<PathBuf> {
    let mut launchers = path_occurrences(env, &["py.exe".to_owned()]);
    if let Some(system_root) = env.var_path("SystemRoot") {
        launchers.push(system_root.join("py.exe"));
    }
    if let Some(local) = env.var_path("LOCALAPPDATA") {
        launchers.push(local.join("Programs/Python/Launcher/py.exe"));
    }
    dedupe_paths(
        launchers
            .into_iter()
            .filter(|path| executable_regular_file(path) && !is_windows_apps_path(path))
            .collect(),
    )
}

/// Parse `py -0p` output. Lines look like
/// `-V:3.13 *        C:\Python313\python.exe` or
/// `-3.12-64         C:\Program Files\Python312\python.exe`.
fn parse_py_list(output: &str) -> Vec<PathBuf> {
    let mut found: Vec<((u32, u32), PathBuf)> = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('-') {
            continue;
        }
        let Some((tag, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let path_text = rest.trim().trim_start_matches('*').trim();
        if path_text.is_empty() || tag.contains("-32") {
            continue;
        }
        // Extract the first 3.<minor> in the tag.
        let version = tag
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .find_map(|part| {
                let mut pieces = part.split('.');
                let major: u32 = pieces.next()?.parse().ok()?;
                let minor: u32 = pieces.next()?.parse().ok()?;
                (major == 3 && (10..=13).contains(&minor)).then_some((major, minor))
            });
        let Some(version) = version else {
            continue;
        };
        let path = PathBuf::from(path_text);
        if !is_windows_apps_path(&path) {
            found.push((version, path));
        }
    }
    found.sort_by_key(|b| std::cmp::Reverse(b.0));
    dedupe_paths(found.into_iter().map(|(_, path)| path).collect())
}

fn run_py_list(launcher: &Path, cancel: &Cancel) -> Vec<PathBuf> {
    if is_windows_apps_path(launcher) || !executable_regular_file(launcher) {
        return Vec::new();
    }
    let mut command = crate::process::command(launcher);
    command
        .arg("-0p")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    sanitise_probe_env(&mut command);
    let Ok(output) = crate::process::output_capped(&mut command, PY_LIST_TIMEOUT, 64 * 1024, 0)
    else {
        return Vec::new();
    };
    let _ = cancel;
    if !output.status.success() {
        return Vec::new();
    }
    parse_py_list(&String::from_utf8_lossy(&output.stdout))
}

fn windows_system_candidates(env: &DiscoveryEnv, cancel: &Cancel) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    let launchers = windows_py_launchers(env);
    for launcher in &launchers {
        for minor in (10..=13).rev() {
            candidates.push(Candidate {
                program: launcher.clone(),
                args: vec![format!("-3.{minor}-64")],
                label: format!("py launcher Python 3.{minor}"),
                source: Source::System,
                keep_program_path: false,
            });
        }
    }
    // Registered installs the launcher knows about, including ones
    // not on PATH.
    for launcher in &launchers {
        let listed = run_py_list(launcher, cancel);
        let listed_any = !listed.is_empty();
        for path in listed {
            if executable_regular_file(&path) {
                candidates.push(Candidate::new(
                    path,
                    "py launcher registered Python",
                    Source::System,
                ));
            }
        }
        // One working listing is enough; later launchers list the
        // same registry.
        if listed_any {
            break;
        }
    }
    // Standard python.org install folders.
    for minor in (10..=13).rev() {
        let mut folders = Vec::new();
        if let Some(local) = env.var_path("LOCALAPPDATA") {
            folders.push(local.join(format!("Programs/Python/Python3{minor}/python.exe")));
            folders.push(local.join(format!("Python/pythoncore-3.{minor}-64/python.exe")));
        }
        let drive = env
            .vars
            .get("SystemDrive")
            .cloned()
            .unwrap_or_else(|| "C:".to_owned());
        folders.push(PathBuf::from(format!(
            "{drive}\\Python3{minor}\\python.exe"
        )));
        if let Some(program_files) = env.var_path("ProgramFiles") {
            folders.push(program_files.join(format!("Python3{minor}/python.exe")));
            folders.push(program_files.join(format!("Python/Python3{minor}/python.exe")));
        }
        for path in folders {
            if executable_regular_file(&path) && !is_windows_apps_path(&path) {
                candidates.push(Candidate::new(
                    path,
                    format!("installed Python 3.{minor}"),
                    Source::System,
                ));
            }
        }
    }
    for path in path_occurrences(env, &versioned_names()) {
        candidates.push(Candidate::new(path, "PATH Python", Source::System));
    }
    dedupe_candidates(candidates)
}

fn macos_clt_installed() -> bool {
    Path::new("/Library/Developer/CommandLineTools").is_dir()
        || Path::new("/Applications/Xcode.app/Contents/Developer").is_dir()
}

fn macos_system_candidates(env: &DiscoveryEnv) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for path in path_occurrences(env, &versioned_names()) {
        candidates.push(Candidate::new(path, "PATH Python", Source::System));
    }
    for minor in (10..=13).rev() {
        for path in [
            PathBuf::from(format!("/opt/homebrew/bin/python3.{minor}")),
            PathBuf::from(format!("/usr/local/bin/python3.{minor}")),
            PathBuf::from(format!(
                "/opt/homebrew/opt/python@3.{minor}/bin/python3.{minor}"
            )),
            PathBuf::from(format!(
                "/usr/local/opt/python@3.{minor}/bin/python3.{minor}"
            )),
            PathBuf::from(format!(
                "/Library/Frameworks/Python.framework/Versions/3.{minor}/bin/python3.{minor}"
            )),
        ] {
            if executable_regular_file(&path) {
                candidates.push(Candidate::new(
                    path,
                    format!("installed Python 3.{minor}"),
                    Source::System,
                ));
            }
        }
        if let Some(home) = &env.home {
            let path = home.join(format!(
                "Library/Frameworks/Python.framework/Versions/3.{minor}/bin/python3.{minor}"
            ));
            if executable_regular_file(&path) {
                candidates.push(Candidate::new(
                    path,
                    format!("installed Python 3.{minor}"),
                    Source::System,
                ));
            }
        }
    }
    candidates.extend(pyenv_candidates(env));
    // /usr/bin/python3 is a stub that prompts to install the
    // Command Line Tools when they are absent; only consider it
    // when they are installed. The probe rejects old versions.
    if macos_clt_installed() {
        let path = PathBuf::from("/usr/bin/python3");
        if executable_regular_file(&path) {
            candidates.push(Candidate::new(
                path,
                "Command Line Tools Python",
                Source::System,
            ));
        }
    }
    dedupe_candidates(candidates)
}

fn linux_system_candidates(env: &DiscoveryEnv) -> Vec<Candidate> {
    let mut candidates = Vec::new();
    for path in path_occurrences(env, &versioned_names()) {
        candidates.push(Candidate::new(path, "PATH Python", Source::System));
    }
    for minor in (10..=13).rev() {
        for path in [
            PathBuf::from(format!("/usr/local/bin/python3.{minor}")),
            PathBuf::from(format!("/usr/bin/python3.{minor}")),
        ] {
            if executable_regular_file(&path) {
                candidates.push(Candidate::new(
                    path,
                    format!("installed Python 3.{minor}"),
                    Source::System,
                ));
            }
        }
    }
    candidates.extend(pyenv_candidates(env));
    dedupe_candidates(candidates)
}

fn system_candidates(env: &DiscoveryEnv, cancel: &Cancel) -> Vec<Candidate> {
    match std::env::consts::OS {
        "windows" => windows_system_candidates(env, cancel),
        "macos" => macos_system_candidates(env),
        "linux" => linux_system_candidates(env),
        _ => dedupe_candidates(
            path_occurrences(env, &versioned_names())
                .into_iter()
                .map(|path| Candidate::new(path, "PATH Python", Source::System))
                .collect(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Explicit, bundled, cached private and venv candidates
// ---------------------------------------------------------------------------

fn expand_configured_path(text: &str, env: &DiscoveryEnv) -> PathBuf {
    let mut expanded = text.to_owned();
    if let Some(rest) = expanded
        .strip_prefix("~/")
        .or_else(|| expanded.strip_prefix("~\\"))
        && let Some(home) = &env.home
    {
        return home.join(rest);
    }
    if expanded == "~"
        && let Some(home) = &env.home
    {
        return home.clone();
    }
    if cfg!(target_os = "windows") {
        // Expand %NAME% from the discovery environment and process
        // environment, leaving unknown names untouched.
        let mut out = String::new();
        let mut rest = expanded.as_str();
        while let Some(start) = rest.find('%') {
            out.push_str(&rest[..start]);
            let after = &rest[start + 1..];
            match after.find('%') {
                Some(end) if end > 0 => {
                    let name = &after[..end];
                    let value = env
                        .vars
                        .get(name)
                        .cloned()
                        .or_else(|| std::env::var(name).ok());
                    match value {
                        Some(value) => out.push_str(&value),
                        None => {
                            out.push('%');
                            out.push_str(name);
                            out.push('%');
                        }
                    }
                    rest = &after[end + 1..];
                }
                _ => {
                    out.push_str(&rest[start..]);
                    rest = "";
                }
            }
        }
        out.push_str(rest);
        expanded = out;
    }
    PathBuf::from(expanded)
}

fn is_py_launcher_name(text: &str) -> bool {
    let name = text
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(text)
        .to_ascii_lowercase();
    name == "py" || name == "py.exe"
}

fn is_py_version_arg(text: &str) -> bool {
    // -3, -3.13, -3.13-64, -3-64 and friends.
    let Some(rest) = text.strip_prefix("-3") else {
        return false;
    };
    let rest = rest
        .strip_suffix("-64")
        .or_else(|| rest.strip_suffix("-32"))
        .unwrap_or(rest);
    rest.is_empty()
        || rest
            .strip_prefix('.')
            .is_some_and(|minor| !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit()))
}

fn explicit_candidates(configured: &str, env: &DiscoveryEnv) -> Vec<Candidate> {
    let mut text = configured.trim().to_owned();
    if text.len() >= 2
        && ((text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\'')))
    {
        text = text[1..text.len() - 1].trim().to_owned();
    }
    if text.is_empty() {
        return Vec::new();
    }
    // `py -3.13-64` style launcher specifications.
    if let Some((prefix, arg)) = text.rsplit_once(char::is_whitespace)
        && is_py_version_arg(arg.trim())
        && is_py_launcher_name(prefix.trim())
    {
        let prefix = prefix.trim();
        let launchers = if prefix.contains(['\\', '/']) {
            vec![expand_configured_path(prefix, env)]
        } else if cfg!(target_os = "windows") {
            windows_py_launchers(env)
        } else {
            path_occurrences(env, &["py".to_owned(), "py.exe".to_owned()])
        };
        if launchers.is_empty() {
            return vec![Candidate {
                program: PathBuf::from("py"),
                args: vec![arg.trim().to_owned()],
                label: "configured py launcher".to_owned(),
                source: Source::Configured,
                keep_program_path: false,
            }];
        }
        return launchers
            .into_iter()
            .map(|launcher| Candidate {
                program: launcher,
                args: vec![arg.trim().to_owned()],
                label: "configured py launcher".to_owned(),
                source: Source::Configured,
                keep_program_path: false,
            })
            .collect();
    }
    if is_py_launcher_name(&text) && !text.contains(['\\', '/']) {
        let launchers = if cfg!(target_os = "windows") {
            windows_py_launchers(env)
        } else {
            path_occurrences(env, &["py".to_owned(), "py.exe".to_owned()])
        };
        if !launchers.is_empty() {
            return launchers
                .into_iter()
                .map(|launcher| Candidate {
                    program: launcher,
                    args: Vec::new(),
                    label: "configured py launcher".to_owned(),
                    source: Source::Configured,
                    keep_program_path: false,
                })
                .collect();
        }
    }
    let path_like = text.contains(['\\', '/'])
        || text.starts_with('~')
        || text.starts_with('%')
        || (text.len() >= 2 && text.as_bytes()[1] == b':');
    if path_like {
        let path = expand_configured_path(&text, env);
        if path.is_dir() {
            let mut candidates = Vec::new();
            for relative in [
                "python.exe",
                "bin/python3.13",
                "bin/python3.12",
                "bin/python3.11",
                "bin/python3.10",
                "bin/python3",
                "bin/python",
                "python/python.exe",
                "python/bin/python3",
            ] {
                let candidate_path = path.join(relative);
                if candidate_path.exists() {
                    candidates.push(Candidate::new(
                        candidate_path,
                        "configured Python",
                        Source::Configured,
                    ));
                }
            }
            if candidates.is_empty() {
                candidates.push(Candidate::new(
                    path,
                    "configured Python",
                    Source::Configured,
                ));
            }
            return candidates;
        }
        return vec![Candidate::new(
            path,
            "configured Python",
            Source::Configured,
        )];
    }
    // Bare name: every PATH occurrence, in order. The plain default
    // names are allowed here because the user configured them
    // explicitly; automatic discovery does not use them.
    let mut names = vec![text.clone()];
    if cfg!(target_os = "windows") && !text.to_ascii_lowercase().ends_with(".exe") {
        names.insert(0, format!("{text}.exe"));
    }
    let occurrences = path_occurrences(env, &names);
    if occurrences.is_empty() {
        return vec![Candidate::new(
            PathBuf::from(&text),
            format!("configured {text}"),
            Source::Configured,
        )];
    }
    occurrences
        .into_iter()
        .map(|path| Candidate::new(path, format!("configured {text}"), Source::Configured))
        .collect()
}

fn bundled_candidates(resources: &Path) -> Vec<Candidate> {
    let relatives: &[&str] = if cfg!(target_os = "windows") {
        &[
            "runtime/python/python.exe",
            "runtime/python/python/python.exe",
        ]
    } else {
        &[
            "runtime/python/bin/python3.13",
            "runtime/python/bin/python3",
            "runtime/python/python/bin/python3.13",
            "runtime/python/python/bin/python3",
        ]
    };
    relatives
        .iter()
        .map(|relative| resources.join(relative))
        .filter(|path| path.exists() || path.symlink_metadata().is_ok())
        .map(|path| Candidate::new(path, "bundled Python", Source::Bundled))
        .collect()
}

fn private_runtimes_dir(tools: &Path) -> PathBuf {
    tools.join("python-runtimes")
}

fn private_runtime_dir(tools: &Path, catalog: &Catalog, platform: &str) -> PathBuf {
    private_runtimes_dir(tools).join(format!("{}-{}-{platform}", catalog.version, catalog.build))
}

fn private_executable(runtime_dir: &Path, minor: u32) -> PathBuf {
    if cfg!(target_os = "windows") {
        runtime_dir.join("python/python.exe")
    } else {
        let versioned = runtime_dir.join(format!("python/bin/python3.{minor}"));
        if versioned.exists() {
            versioned
        } else {
            runtime_dir.join("python/bin/python3")
        }
    }
}

#[derive(Clone, Debug)]
struct PrivateRuntime {
    dir: PathBuf,
    version: (u32, u32, u32),
    build: String,
    platform: String,
    modified: SystemTime,
}

fn parse_private_dir_name(name: &str) -> Option<((u32, u32, u32), String, String)> {
    // {version}-{build}-{platform}, platform itself contains '-'.
    for platform in [
        "osx-arm64",
        "osx-x64",
        "linux-x64",
        "linux-arm64",
        "win-x64",
    ] {
        if let Some(prefix) = name
            .strip_suffix(platform)
            .and_then(|p| p.strip_suffix('-'))
            && let Some((version, build)) = prefix.rsplit_once('-')
            && let Some(version_tuple) = parse_version_tuple(version)
            && !build.is_empty()
            && build.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Some((version_tuple, build.to_owned(), platform.to_owned()));
        }
    }
    None
}

fn scan_private_runtimes(tools: &Path, platform: Option<&str>) -> Vec<PrivateRuntime> {
    let root = private_runtimes_dir(tools);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut runtimes = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((version, build, runtime_platform)) = parse_private_dir_name(&name) else {
            continue;
        };
        if let Some(wanted) = platform
            && runtime_platform != wanted
        {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .unwrap_or(UNIX_EPOCH);
        runtimes.push(PrivateRuntime {
            dir: entry.path(),
            version,
            build,
            platform: runtime_platform,
            modified,
        });
    }
    // Newest version/build first, then most recently modified.
    runtimes
        .sort_by(|a, b| (b.version, &b.build, b.modified).cmp(&(a.version, &a.build, a.modified)));
    runtimes
}

fn read_json_capped(path: &Path, limit: u64) -> Result<serde_json::Value, String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("{} is missing ({error})", path.display()))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || metadata.len() > limit {
        return Err(format!("{} is not a readable marker file", path.display()));
    }
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("{} could not be read ({error})", path.display()))?;
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{} could not be read ({error})", path.display()))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{} is oversized", path.display()));
    }
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("{} is invalid ({error})", path.display()))
}

fn verify_private_runtime(
    runtime: &PrivateRuntime,
    catalog: &Catalog,
    cancel: &Cancel,
) -> Result<Selected, String> {
    let marker = read_json_capped(&runtime.dir.join(RUNTIME_MARKER), MAX_MARKER_BYTES)
        .map_err(|error| format!("private Python marker: {error}"))?;
    let field = |name: &str| marker.get(name).and_then(|v| v.as_str()).unwrap_or("");
    if field("format") != RUNTIME_FORMAT {
        return Err("private Python marker has an unknown format".to_owned());
    }
    let marker_version =
        parse_version_tuple(field("version")).ok_or("private Python marker version is invalid")?;
    if marker_version != runtime.version
        || field("build") != runtime.build
        || field("platform") != runtime.platform
    {
        return Err("private Python marker does not match its folder".to_owned());
    }
    if !is_hex_sha256(field("sha256")) {
        return Err("private Python marker checksum is invalid".to_owned());
    }
    let is_current = runtime.version == catalog.version_tuple
        && runtime.build == catalog.build
        && catalog.runtimes.contains_key(&runtime.platform);
    if is_current {
        let entry = &catalog.runtimes[&runtime.platform];
        if field("sha256") != entry.sha256
            || field("filename") != entry.filename
            || field("url") != entry.url
            || marker.get("size").and_then(|v| v.as_u64()) != Some(entry.size)
        {
            return Err("private Python marker does not match the pinned catalog".to_owned());
        }
    } else if validate_download_url(field("url")).is_err()
        || marker
            .get("size")
            .and_then(|v| v.as_u64())
            .is_none_or(|size| size == 0 || size > MAX_CATALOG_ARCHIVE_BYTES)
    {
        return Err("private Python marker download record is invalid".to_owned());
    }
    if marker.get("catalog_format").and_then(|v| v.as_u64()) != Some(1) {
        return Err("private Python marker catalog format is invalid".to_owned());
    }
    let executable_relative = field("executable");
    let allowed_executables = [
        "python/python.exe".to_owned(),
        format!("python/bin/python3.{}", runtime.version.1),
        "python/bin/python3".to_owned(),
    ];
    if !allowed_executables
        .iter()
        .any(|allowed| allowed == executable_relative)
    {
        return Err("private Python marker executable is invalid".to_owned());
    }
    let executable = runtime.dir.join(executable_relative);
    let candidate = Candidate::new(executable, "private Python", Source::Private);
    let outcome = probe_candidate(&candidate, cancel, PROBE_TIMEOUT, None)
        .map_err(|reason| format!("private Python: {reason}"))?;
    if outcome.version != runtime.version {
        return Err(format!(
            "private Python reports {}.{}.{} but its marker says {}.{}.{}",
            outcome.version.0,
            outcome.version.1,
            outcome.version.2,
            runtime.version.0,
            runtime.version.1,
            runtime.version.2
        ));
    }
    Ok(selected_from_probe(&candidate, outcome, Vec::new()))
}

/// First valid cached private runtime, current catalog version
/// first. Corrupt runtimes are reported in `rejected`.
fn cached_private(
    tools: &Path,
    catalog: &Catalog,
    cancel: &Cancel,
    rejected: &mut Vec<String>,
) -> Result<Option<Selected>, String> {
    let Ok(platform) = platform_key() else {
        return Ok(None);
    };
    let mut runtimes = scan_private_runtimes(tools, Some(platform));
    // Current pinned runtime before any previous side-by-side one.
    runtimes.sort_by_key(|runtime| {
        !(runtime.version == catalog.version_tuple && runtime.build == catalog.build)
    });
    for runtime in &runtimes {
        cancel.check()?;
        match verify_private_runtime(runtime, catalog, cancel) {
            Ok(selected) => return Ok(Some(selected)),
            Err(reason) if reason == "Python setup cancelled." => return Err(reason),
            Err(reason) => rejected.push(format!(
                "cached private Python {}.{}.{}: {reason}",
                runtime.version.0, runtime.version.1, runtime.version.2
            )),
        }
    }
    Ok(None)
}

fn sha256_file(path: &Path, limit: u64) -> Result<String, String> {
    use sha2::Digest;
    let mut file = std::fs::File::open(path)
        .map_err(|error| format!("{} could not be read ({error})", path.display()))?;
    let mut hasher = sha2::Sha256::new();
    let mut total = 0u64;
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let count = file
            .read(&mut chunk)
            .map_err(|error| format!("{} could not be read ({error})", path.display()))?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > limit {
            return Err(format!("{} is oversized", path.display()));
        }
        hasher.update(&chunk[..count]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// The prepared app-private environment at `tools/python-env`, when
/// its stamp matches the pinned packages and requirements lock and
/// the interpreter itself probes ready with those packages.
fn ready_venv(
    resources: &Path,
    tools: &Path,
    catalog: &Catalog,
    cancel: &Cancel,
    rejected: &mut Vec<String>,
) -> Result<Option<Selected>, String> {
    let venv = tools.join("python-env");
    let executable = if cfg!(target_os = "windows") {
        venv.join("Scripts/python.exe")
    } else {
        venv.join("bin/python")
    };
    if !venv.join("pyvenv.cfg").is_file() || !executable.exists() {
        return Ok(None);
    }
    let stamp = match read_json_capped(&venv.join(VENV_STAMP), MAX_MARKER_BYTES) {
        Ok(stamp) => stamp,
        Err(error) => {
            rejected.push(format!("prepared Python environment: {error}"));
            return Ok(None);
        }
    };
    let packages_match = catalog.packages.iter().all(|(name, version)| {
        stamp
            .get("packages")
            .and_then(|map| map.get(name))
            .and_then(|v| v.as_str())
            == Some(version.as_str())
    });
    let architecture_match = stamp
        .get("architecture")
        .and_then(|v| v.as_str())
        .is_some_and(|arch| Some(arch) == expected_architecture());
    let lock_path = resources.join("distribution/python-requirements.lock");
    let lock_match = lock_path.is_file()
        && sha256_file(&lock_path, 16 * 1024 * 1024).is_ok_and(|digest| {
            stamp
                .get("requirements_lock_sha256")
                .and_then(|v| v.as_str())
                == Some(digest.as_str())
        });
    if !packages_match || !architecture_match || !lock_match {
        rejected.push(
            "prepared Python environment: stamp does not match the pinned packages".to_owned(),
        );
        return Ok(None);
    }
    let candidate = Candidate::new(executable, "prepared Python environment", Source::Private);
    match probe_candidate(
        &candidate,
        cancel,
        VENV_PROBE_TIMEOUT,
        Some(&catalog.packages),
    ) {
        Ok(outcome) => {
            let mut selected = selected_from_probe(&candidate, outcome, Vec::new());
            selected
                .notes
                .push("Using Atlas's prepared Python environment.".to_owned());
            Ok(Some(selected))
        }
        Err(reason) if reason == "Python setup cancelled." => Err(reason),
        Err(reason) => {
            rejected.push(format!("prepared Python environment: {reason}"));
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Tools setup lock (same protocol as distribution/bootstrap_tools.py)
// ---------------------------------------------------------------------------

struct SetupLock {
    dir: PathBuf,
    owner_path: PathBuf,
    pid: u32,
    started: f64,
    stop: Arc<AtomicBool>,
    heartbeat: Option<std::thread::JoinHandle<()>>,
}

fn lock_owner_json(pid: u32, started: f64) -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_owned());
    serde_json::json!({
        "pid": pid,
        "host": truncate(&host, 128),
        "started": started,
    })
    .to_string()
        + "\n"
}

fn lock_owner_identity(owner_path: &Path) -> Option<(u32, f64)> {
    let value = read_json_capped(owner_path, MAX_MARKER_BYTES).ok()?;
    let pid = u32::try_from(value.get("pid")?.as_u64()?).ok()?;
    let started = value.get("started")?.as_f64()?;
    Some((pid, started))
}

fn lock_is_stale(lock_dir: &Path) -> bool {
    // Heartbeat is the owner file mtime; fall back to the lock
    // folder mtime when a crashed owner never wrote it.
    let modified = std::fs::metadata(lock_dir.join("owner.json"))
        .and_then(|metadata| metadata.modified())
        .or_else(|_| std::fs::metadata(lock_dir).and_then(|metadata| metadata.modified()));
    modified.is_ok_and(|modified| {
        SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age > LOCK_STALE_AFTER)
    })
}

fn acquire_setup_lock(
    tools: &Path,
    cancel: &Cancel,
    progress: &mut dyn FnMut(&str, Option<f64>),
    wait_timeout: Duration,
) -> Result<SetupLock, String> {
    std::fs::create_dir_all(tools)
        .map_err(|error| format!("Tools folder could not be created ({error})."))?;
    let lock_dir = tools.join(".setup-lock");
    let deadline = Instant::now() + wait_timeout;
    let mut last_progress = Instant::now() - Duration::from_secs(10);
    loop {
        cancel.check()?;
        match std::fs::create_dir(&lock_dir) {
            Ok(()) => {
                let pid = std::process::id();
                let started = unix_seconds();
                let owner_path = lock_dir.join("owner.json");
                if let Err(error) = std::fs::write(&owner_path, lock_owner_json(pid, started)) {
                    let _ = std::fs::remove_dir_all(&lock_dir);
                    return Err(format!("Tool setup lock could not be recorded ({error})."));
                }
                let stop = Arc::new(AtomicBool::new(false));
                let heartbeat_stop = stop.clone();
                let heartbeat_owner = owner_path.clone();
                let heartbeat = std::thread::spawn(move || {
                    while !heartbeat_stop.load(Ordering::SeqCst) {
                        // Sleep in slices so release is prompt.
                        for _ in 0..LOCK_HEARTBEAT.as_secs() {
                            if heartbeat_stop.load(Ordering::SeqCst) {
                                return;
                            }
                            std::thread::sleep(Duration::from_secs(1));
                        }
                        if heartbeat_stop.load(Ordering::SeqCst) {
                            return;
                        }
                        // Only heartbeat a lock that is still ours;
                        // a stale-broken lock belongs to its new
                        // owner now.
                        if lock_owner_identity(&heartbeat_owner) != Some((pid, started)) {
                            return;
                        }
                        if std::fs::write(&heartbeat_owner, lock_owner_json(pid, started)).is_err()
                        {
                            return;
                        }
                    }
                });
                return Ok(SetupLock {
                    dir: lock_dir,
                    owner_path,
                    pid,
                    started,
                    stop,
                    heartbeat: Some(heartbeat),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                if lock_is_stale(&lock_dir) {
                    // Break a provably stale lock by renaming it
                    // aside first, so two waiters cannot both
                    // delete a fresh lock.
                    let trash = tools.join(format!(".setup-lock.stale-{}", unique_suffix()));
                    if std::fs::rename(&lock_dir, &trash).is_ok() {
                        let _ = std::fs::remove_dir_all(&trash);
                        continue;
                    }
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "Another Atlas setup is using the tools cache. Wait for it to finish, \
                         or remove {} if stale.",
                        lock_dir.display()
                    ));
                }
                if last_progress.elapsed() >= Duration::from_secs(2) {
                    progress(LABEL_PREPARING, None);
                    last_progress = Instant::now();
                }
                cancel.sleep(Duration::from_millis(500))?;
            }
            Err(error) => {
                return Err(format!("Tool setup lock could not be taken ({error})."));
            }
        }
    }
}

impl Drop for SetupLock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(heartbeat) = self.heartbeat.take() {
            let _ = heartbeat.join();
        }
        // Remove only a lock that is still ours.
        if lock_owner_identity(&self.owner_path) == Some((self.pid, self.started)) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

// ---------------------------------------------------------------------------
// Download
// ---------------------------------------------------------------------------

/// Split an absolute URL into (scheme, host, path). Userinfo,
/// fragments and non-443 ports are rejected by returning `None`
/// for the shapes this module must never follow.
fn split_url(url: &str) -> Option<(String, String, String)> {
    if url.contains('#') || url.chars().any(|c| c.is_control() || c == ' ') {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.contains('@') || authority.is_empty() {
        return None;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, "443")) => host,
        Some(_) => return None,
        None => authority,
    };
    if host.is_empty() || host.contains(['[', ']']) {
        return None;
    }
    Some((
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase(),
        path.to_owned(),
    ))
}

fn validate_download_url(url: &str) -> Result<(), String> {
    let (scheme, host, _) =
        split_url(url).ok_or_else(|| format!("Refusing unexpected Python download URL: {url}"))?;
    let host_ok = host == "github.com"
        || host == "githubusercontent.com"
        || host.ends_with(".githubusercontent.com");
    if scheme != "https" || !host_ok {
        return Err(format!(
            "Refusing Python download from unexpected host: {host}"
        ));
    }
    Ok(())
}

fn resolve_redirect(current: &str, location: &str) -> Result<String, String> {
    let location = location.trim();
    let resolved = if location.contains("://") {
        location.to_owned()
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else if location.starts_with('/') {
        let (_, host, _) = split_url(current)
            .ok_or_else(|| "Refusing unexpected Python download redirect.".to_owned())?;
        format!("https://{host}{location}")
    } else {
        // Relative to the current path's folder, normalised.
        let (_, host, path) = split_url(current)
            .ok_or_else(|| "Refusing unexpected Python download redirect.".to_owned())?;
        let folder = path
            .rsplit_once('/')
            .map(|(folder, _)| folder)
            .unwrap_or("");
        let mut parts: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
        for part in location.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                part => parts.push(part),
            }
        }
        format!("https://{host}/{}", parts.join("/"))
    };
    validate_download_url(&resolved)?;
    Ok(resolved)
}

/// Parse `Content-Range: bytes <start>-<end>/<total>`.
fn parse_content_range(value: &str) -> Option<(u64, u64, u64)> {
    let rest = value.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    Some((
        start.trim().parse().ok()?,
        end.trim().parse().ok()?,
        total.trim().parse().ok()?,
    ))
}

fn download_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .http_status_as_error(false)
        .user_agent(format!("Atlas/{}", env!("CARGO_PKG_VERSION")))
        .accept("application/octet-stream")
        .accept_encoding("identity")
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .timeout_global(None)
        .build()
        .into()
}

struct DownloadProgress<'a> {
    progress: &'a mut dyn FnMut(&str, Option<f64>),
    last_fraction: f64,
    last_emit: Instant,
}

impl DownloadProgress<'_> {
    fn emit(&mut self, label: &str, fraction: Option<f64>, force: bool) {
        let changed = match fraction {
            Some(fraction) => (fraction - self.last_fraction).abs() >= 0.002,
            None => true,
        };
        if force || changed || self.last_emit.elapsed() >= Duration::from_millis(250) {
            if let Some(fraction) = fraction {
                self.last_fraction = fraction;
            }
            self.last_emit = Instant::now();
            (self.progress)(label, fraction);
        }
    }
}

/// One HTTP attempt, resuming from `part` when the server honours
/// the range. Returns the number of bytes now in `part`.
fn download_attempt(
    agent: &ureq::Agent,
    entry: &RuntimeEntry,
    part: &Path,
    cancel: &Cancel,
    progress: &mut DownloadProgress,
    deadline: Instant,
) -> Result<u64, String> {
    validate_download_url(&entry.url)?;
    let mut offset = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if offset > entry.size {
        let _ = std::fs::remove_file(part);
        offset = 0;
    }
    let mut url = entry.url.clone();
    let mut redirects = 0usize;
    let mut response = loop {
        cancel.check()?;
        if Instant::now() > deadline {
            return Err("Python download timed out.".to_owned());
        }
        let mut request = agent.get(url.as_str());
        if offset > 0 {
            request = request.header("Range", format!("bytes={offset}-"));
        }
        let response = request
            .call()
            .map_err(|error| format!("Python download failed: {error}"))?;
        let status = response.status().as_u16();
        if [301, 302, 303, 307, 308].contains(&status) {
            redirects += 1;
            if redirects > MAX_REDIRECTS {
                return Err("Python download redirected too many times.".to_owned());
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or("Python download redirect had no location.")?
                .to_owned();
            url = resolve_redirect(&url, &location)?;
            continue;
        }
        break response;
    };
    let status = response.status().as_u16();
    let append = match status {
        200 => {
            // Range ignored or not requested: start again.
            if let Some(length) = response.body().content_length()
                && length != entry.size
            {
                return Err(format!(
                    "Python download size {length} does not match the pinned {} bytes.",
                    entry.size
                ));
            }
            offset = 0;
            false
        }
        206 => {
            let range = response
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok())
                .and_then(parse_content_range)
                .ok_or("Python download resume response was invalid.")?;
            if range.0 != offset || range.2 != entry.size || range.1 < range.0 {
                return Err("Python download resume response was invalid.".to_owned());
            }
            true
        }
        416 => {
            // Already complete, or the part file is unusable; the
            // caller verifies the checksum either way.
            return Ok(offset);
        }
        408 | 429 | 500 | 502 | 503 | 504 => {
            return Err(format!("Python download failed with HTTP {status}."));
        }
        _ => {
            return Err(format!("Python download failed with HTTP {status}."));
        }
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(part)
        .map_err(|error| format!("Python download could not be written ({error})."))?;
    let mut written = offset;
    let mut reader = response.body_mut().as_reader();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        cancel.check()?;
        if Instant::now() > deadline {
            return Err("Python download timed out.".to_owned());
        }
        let count = reader
            .read(&mut chunk)
            .map_err(|error| format!("Python download failed: {error}"))?;
        if count == 0 {
            break;
        }
        written += count as u64;
        if written > entry.size {
            drop(file);
            let _ = std::fs::remove_file(part);
            return Err(
                "Python download was larger than the pinned archive and was discarded.".to_owned(),
            );
        }
        file.write_all(&chunk[..count])
            .map_err(|error| format!("Python download could not be written ({error})."))?;
        progress.emit(
            LABEL_DOWNLOADING,
            Some(written as f64 / entry.size as f64),
            false,
        );
    }
    file.sync_all()
        .map_err(|error| format!("Python download could not be written ({error})."))?;
    Ok(written)
}

/// The verified pinned archive in `downloads`, downloading or
/// resuming it as needed. A cached archive with the pinned size
/// and checksum is reused without network access.
fn ensure_archive(
    entry: &RuntimeEntry,
    downloads: &Path,
    cancel: &Cancel,
    progress: &mut DownloadProgress,
    notes: &mut Vec<String>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(downloads)
        .map_err(|error| format!("Downloads folder could not be created ({error})."))?;
    let archive = downloads.join(&entry.filename);
    let part = downloads.join(format!("{}.part", entry.filename));
    if archive.is_file() {
        let size_ok = std::fs::metadata(&archive).is_ok_and(|m| m.len() == entry.size);
        if size_ok && sha256_file(&archive, entry.size).is_ok_and(|sha| sha == entry.sha256) {
            push_note(notes, "Using the cached pinned Python download.".to_owned());
            return Ok(archive);
        }
        push_note(
            notes,
            "Discarding a corrupt cached Python download.".to_owned(),
        );
        let _ = std::fs::remove_file(&archive);
    }
    let agent = download_agent();
    let deadline = Instant::now() + DOWNLOAD_DEADLINE;
    progress.emit(LABEL_DOWNLOADING, Some(0.0), true);
    let mut last_error = String::new();
    let mut retried_fresh_after_checksum = false;
    for attempt in 0..MAX_DOWNLOAD_ATTEMPTS {
        cancel.check()?;
        let resumed_from = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        match download_attempt(&agent, entry, &part, cancel, progress, deadline) {
            Ok(written) if written == entry.size => {
                match sha256_file(&part, entry.size) {
                    Ok(sha) if sha == entry.sha256 => {
                        progress.emit(LABEL_DOWNLOADING, Some(1.0), true);
                        if archive.exists() {
                            let _ = std::fs::remove_file(&archive);
                        }
                        std::fs::rename(&part, &archive).map_err(|error| {
                            format!("Python download could not be finished ({error}).")
                        })?;
                        return Ok(archive);
                    }
                    Ok(_) => {
                        let _ = std::fs::remove_file(&part);
                        if resumed_from > 0 && !retried_fresh_after_checksum {
                            // A resumed file can be corrupt at the
                            // seam; one fresh attempt settles it.
                            retried_fresh_after_checksum = true;
                            push_note(
                                notes,
                                "Resumed Python download failed its checksum; downloading again."
                                    .to_owned(),
                            );
                            continue;
                        }
                        return Err(
                            "Python download failed its pinned SHA-256 checksum and was discarded."
                                .to_owned(),
                        );
                    }
                    Err(error) => return Err(error),
                }
            }
            Ok(written) => {
                last_error = format!(
                    "Python download was incomplete ({written} of {} bytes).",
                    entry.size
                );
            }
            Err(error) if error == "Python setup cancelled." => return Err(error),
            Err(error) => {
                last_error = error;
            }
        }
        if attempt + 1 < MAX_DOWNLOAD_ATTEMPTS {
            // Resume with backoff; the part file is kept.
            cancel.sleep(Duration::from_secs(1 << attempt))?;
        }
    }
    Err(format!(
        "{last_error} The partial download was kept and will resume next time."
    ))
}

// ---------------------------------------------------------------------------
// Safe extraction and installation
// ---------------------------------------------------------------------------

fn is_reserved_component(component: &str) -> bool {
    // Windows device names, with or without an extension.
    let stem = component
        .split('.')
        .next()
        .unwrap_or(component)
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_archive_component(component: &str) -> Result<(), String> {
    if component.is_empty()
        || component == "."
        || component == ".."
        || component.len() > 255
        || component.ends_with(['.', ' '])
        || component
            .chars()
            .any(|c| c.is_control() || "<>:\"|?*\\".contains(c))
        || is_reserved_component(component)
    {
        return Err(format!(
            "Python archive contains an unsafe path: {component}"
        ));
    }
    Ok(())
}

/// Normalise a tar entry path to safe relative components under
/// `python/`. Absolute paths, traversal, drive prefixes, backslash
/// separators and Windows-reserved names are rejected.
fn archive_components(path: &str) -> Result<Vec<String>, String> {
    if path.len() > MAX_ARCHIVE_PATH_CHARS || path.contains('\\') || path.starts_with('/') {
        return Err(format!("Python archive contains an unsafe path: {path}"));
    }
    let trimmed = path.strip_prefix("./").unwrap_or(path);
    let trimmed = trimmed.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("Python archive contains an empty path.".to_owned());
    }
    if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
        return Err(format!("Python archive contains an unsafe path: {path}"));
    }
    let components: Vec<String> = trimmed.split('/').map(|part| part.to_owned()).collect();
    if components.len() > MAX_ARCHIVE_DEPTH {
        return Err(format!("Python archive path is too deep: {path}"));
    }
    for component in &components {
        validate_archive_component(component)?;
    }
    if components.first().map(|part| part.as_str()) != Some("python") {
        return Err(format!(
            "Python archive has an unexpected layout at: {path}"
        ));
    }
    Ok(components)
}

/// Lexically resolve a symlink target against its parent components;
/// the result must stay inside the staging folder.
fn symlink_target_inside(parent: &[String], target: &str) -> Result<Vec<String>, String> {
    if target.is_empty()
        || target.starts_with('/')
        || target.contains('\\')
        || (target.len() >= 2 && target.as_bytes()[1] == b':')
    {
        return Err(format!("Python archive contains an unsafe link: {target}"));
    }
    let mut resolved: Vec<String> = parent.to_vec();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if resolved.pop().is_none() {
                    return Err(format!("Python archive link escapes its folder: {target}"));
                }
            }
            part => {
                validate_archive_component(part)?;
                resolved.push(part.to_owned());
            }
        }
    }
    if resolved.is_empty() || resolved.first().map(|part| part.as_str()) != Some("python") {
        return Err(format!("Python archive link escapes its folder: {target}"));
    }
    Ok(resolved)
}

struct CountingReader<R> {
    inner: R,
    count: Arc<AtomicU64>,
}

impl<R: Read> Read for CountingReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.count.fetch_add(count as u64, Ordering::SeqCst);
        Ok(count)
    }
}

/// Whether the staging filesystem folds case. The Linux Python
/// archive legitimately contains case variants (terminfo entries
/// such as `2621A` and `2621a`) that coexist on a case-sensitive
/// filesystem but would collide on a case-insensitive one, so
/// collision detection follows the actual destination rather than
/// rejecting the pinned archive outright.
fn filesystem_case_insensitive(dir: &Path) -> bool {
    let probe = dir.join(format!(".atlas-case-probe-{}", unique_suffix()));
    if std::fs::write(&probe, b"").is_err() {
        return cfg!(any(target_os = "windows", target_os = "macos"));
    }
    let folded = probe.with_file_name(
        probe
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_uppercase(),
    );
    let insensitive = folded.exists();
    let _ = std::fs::remove_file(&probe);
    insensitive
}

fn archive_key(components: &[String], case_insensitive: bool) -> String {
    let joined = components.join("/");
    if case_insensitive {
        joined.to_lowercase()
    } else {
        joined
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Directory,
    File,
    Symlink,
    Hardlink,
}

fn set_unix_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
}

/// Extract the verified archive into a fresh staging folder.
/// Bounds on entries, sizes, paths and link targets are enforced;
/// setuid/setgid bits are stripped and ownership and extended
/// attributes are never applied.
fn extract_archive(
    archive_path: &Path,
    staging: &Path,
    entry: &RuntimeEntry,
    cancel: &Cancel,
    progress: &mut DownloadProgress,
) -> Result<(), String> {
    progress.emit(LABEL_INSTALLING, Some(0.0), true);
    let file = std::fs::File::open(archive_path)
        .map_err(|error| format!("Python archive could not be opened ({error})."))?;
    let counter = Arc::new(AtomicU64::new(0));
    let counting = CountingReader {
        inner: file,
        count: counter.clone(),
    };
    let decoder = flate2::read::GzDecoder::new(counting);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| format!("Python archive is unreadable ({error})."))?;
    let case_insensitive = filesystem_case_insensitive(staging);
    let mut kinds: HashMap<String, ArchiveKind> = HashMap::new();
    let mut file_sizes: HashMap<String, u64> = HashMap::new();
    let mut directory_modes: Vec<(PathBuf, u32)> = Vec::new();
    let mut entry_count = 0usize;
    let mut total_bytes = 0u64;
    for entry_result in entries {
        cancel.check()?;
        let mut tar_entry =
            entry_result.map_err(|error| format!("Python archive is unreadable ({error})."))?;
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err("Python archive contains too many files.".to_owned());
        }
        let raw_path = String::from_utf8(tar_entry.path_bytes().into_owned())
            .map_err(|_| "Python archive contains a non-UTF-8 path.".to_owned())?;
        let components = archive_components(&raw_path)?;
        let relative: PathBuf = components.iter().collect();
        let destination = staging.join(&relative);
        let header = tar_entry.header();
        let entry_type = header.entry_type();
        let size = header
            .size()
            .map_err(|error| format!("Python archive is unreadable ({error})."))?;
        // Setuid, setgid and sticky bits are never applied.
        let mode = header.mode().unwrap_or(0o644) & 0o777;
        let kind = match entry_type {
            tar::EntryType::Directory => ArchiveKind::Directory,
            tar::EntryType::Regular => ArchiveKind::File,
            tar::EntryType::Symlink => ArchiveKind::Symlink,
            tar::EntryType::Link => ArchiveKind::Hardlink,
            _ => {
                return Err(format!(
                    "Python archive contains an unsupported entry at {raw_path}."
                ));
            }
        };
        // Duplicate and case-collision checks (case folding only
        // where the destination filesystem folds case), including
        // implicit parent folders. A path through a file or link is
        // rejected before anything is written there.
        for depth in 1..components.len() {
            let parent_key = archive_key(&components[..depth], case_insensitive);
            match kinds.get(&parent_key) {
                Some(ArchiveKind::Directory) => {}
                Some(_) => {
                    return Err(format!(
                        "Python archive path passes through a non-folder: {raw_path}"
                    ));
                }
                None => {
                    kinds.insert(parent_key, ArchiveKind::Directory);
                }
            }
        }
        let key = archive_key(&components, case_insensitive);
        match kinds.get(&key) {
            Some(existing)
                if *existing == ArchiveKind::Directory && kind == ArchiveKind::Directory => {}
            Some(_) => {
                return Err(format!(
                    "Python archive contains a duplicate or colliding path: {raw_path}"
                ));
            }
            None => {
                kinds.insert(key.clone(), kind);
            }
        }
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("Python install failed ({error})."))?;
            // Defence in depth against a parent swapped for a link.
            if std::fs::symlink_metadata(parent)
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
            {
                return Err(format!(
                    "Python archive path passes through a link: {raw_path}"
                ));
            }
        }
        match kind {
            ArchiveKind::Directory => {
                if size != 0 {
                    return Err(format!("Python archive folder entry has data: {raw_path}"));
                }
                std::fs::create_dir_all(&destination)
                    .map_err(|error| format!("Python install failed ({error})."))?;
                directory_modes.push((destination.clone(), mode | 0o700));
            }
            ArchiveKind::File => {
                if size > MAX_ARCHIVE_FILE_BYTES {
                    return Err(format!("Python archive file is too large: {raw_path}"));
                }
                total_bytes = total_bytes.saturating_add(size);
                if total_bytes > MAX_ARCHIVE_TOTAL_BYTES {
                    return Err("Python archive expands to too much data.".to_owned());
                }
                file_sizes.insert(key.clone(), size);
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destination)
                    .map_err(|error| format!("Python install failed ({error})."))?;
                let copied = std::io::copy(&mut tar_entry.by_ref().take(size + 1), &mut out)
                    .map_err(|error| format!("Python install failed ({error})."))?;
                if copied != size {
                    return Err(format!("Python archive file was truncated: {raw_path}"));
                }
                out.sync_all()
                    .map_err(|error| format!("Python install failed ({error})."))?;
                drop(out);
                // Normalised permissions: executable files stay
                // executable, nothing is world-writable.
                set_unix_mode(&destination, if mode & 0o111 != 0 { 0o755 } else { 0o644 });
            }
            ArchiveKind::Symlink => {
                if size != 0 {
                    return Err(format!("Python archive link entry has data: {raw_path}"));
                }
                let target_bytes = tar_entry
                    .link_name_bytes()
                    .ok_or_else(|| format!("Python archive link has no target: {raw_path}"))?;
                let target = String::from_utf8(target_bytes.into_owned())
                    .map_err(|_| "Python archive contains a non-UTF-8 link.".to_owned())?;
                let parent_components = &components[..components.len() - 1];
                let resolved = symlink_target_inside(parent_components, &target)?;
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(&target, &destination)
                        .map_err(|error| format!("Python install failed ({error})."))?;
                }
                #[cfg(not(unix))]
                {
                    // The Windows archive contains no links; if one
                    // appears, materialise a copy of an already
                    // extracted regular file instead of creating a
                    // link that may need administrator rights.
                    let resolved_path: PathBuf = resolved.iter().collect();
                    let source = staging.join(resolved_path);
                    if !source.is_file()
                        || std::fs::symlink_metadata(&source)
                            .is_ok_and(|metadata| metadata.file_type().is_symlink())
                    {
                        return Err(format!(
                            "Python archive contains an unsupported link: {raw_path}"
                        ));
                    }
                    std::fs::copy(&source, &destination)
                        .map_err(|error| format!("Python install failed ({error})."))?;
                }
                #[cfg(unix)]
                let _ = resolved;
            }
            ArchiveKind::Hardlink => {
                if size != 0 {
                    return Err(format!("Python archive link entry has data: {raw_path}"));
                }
                let target_bytes = tar_entry
                    .link_name_bytes()
                    .ok_or_else(|| format!("Python archive link has no target: {raw_path}"))?;
                let target = String::from_utf8(target_bytes.into_owned())
                    .map_err(|_| "Python archive contains a non-UTF-8 link.".to_owned())?;
                let target_components = archive_components(&target)?;
                let target_key = archive_key(&target_components, case_insensitive);
                if !matches!(
                    kinds.get(&target_key),
                    Some(ArchiveKind::File | ArchiveKind::Hardlink)
                ) {
                    return Err(format!(
                        "Python archive hardlink target must be an earlier file: {raw_path}"
                    ));
                }
                let target_size = file_sizes.get(&target_key).copied().ok_or_else(|| {
                    format!("Python archive hardlink target is unknown: {raw_path}")
                })?;
                total_bytes = total_bytes.saturating_add(target_size);
                if total_bytes > MAX_ARCHIVE_TOTAL_BYTES {
                    return Err("Python archive expands to too much data.".to_owned());
                }
                file_sizes.insert(key.clone(), target_size);
                let target_path: PathBuf = target_components.iter().collect();
                let source = staging.join(target_path);
                if !source.is_file()
                    || std::fs::symlink_metadata(&source)
                        .is_ok_and(|metadata| metadata.file_type().is_symlink())
                {
                    return Err(format!(
                        "Python archive hardlink target is unavailable: {raw_path}"
                    ));
                }
                if std::fs::hard_link(&source, &destination).is_err() {
                    std::fs::copy(&source, &destination)
                        .map_err(|error| format!("Python install failed ({error})."))?;
                    set_unix_mode(&destination, if mode & 0o111 != 0 { 0o755 } else { 0o644 });
                }
            }
        }
        let fraction = (counter.load(Ordering::SeqCst) as f64 / entry.size as f64).min(0.99);
        progress.emit(LABEL_INSTALLING, Some(fraction), false);
    }
    // Folder modes last, deepest first, so a restrictive folder
    // cannot block extraction of its contents.
    directory_modes.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode) in directory_modes {
        set_unix_mode(&path, mode);
    }
    progress.emit(LABEL_INSTALLING, Some(1.0), true);
    Ok(())
}

fn write_runtime_marker(
    staging: &Path,
    catalog: &Catalog,
    platform: &str,
    entry: &RuntimeEntry,
) -> Result<(), String> {
    let executable = private_executable(staging, catalog.version_tuple.1);
    let executable_relative = executable
        .strip_prefix(staging)
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let marker = serde_json::json!({
        "format": RUNTIME_FORMAT,
        "catalog_format": 1,
        "executable": executable_relative,
        "version": catalog.version,
        "build": catalog.build,
        "platform": platform,
        "filename": entry.filename,
        "url": entry.url,
        "sha256": entry.sha256,
        "size": entry.size,
        "installed_at": unix_seconds(),
    });
    std::fs::write(
        staging.join(RUNTIME_MARKER),
        serde_json::to_string_pretty(&marker).unwrap_or_default() + "\n",
    )
    .map_err(|error| format!("Python install marker could not be written ({error})."))
}

/// Download (or reuse), extract, verify and atomically install the
/// pinned private runtime side by side with any previous one. The
/// caller holds the setup lock.
fn install_private(
    options: &Options,
    catalog: &Catalog,
    platform: &str,
    cancel: &Cancel,
    progress: &mut DownloadProgress,
    notes: &mut Vec<String>,
) -> Result<Selected, String> {
    let entry = catalog
        .runtimes
        .get(platform)
        .ok_or_else(|| format!("No pinned Python runtime exists for {platform}."))?
        .clone();
    let archive = ensure_archive(
        &entry,
        &options.tools.join("downloads"),
        cancel,
        progress,
        notes,
    )?;
    let runtimes_dir = private_runtimes_dir(&options.tools);
    std::fs::create_dir_all(&runtimes_dir)
        .map_err(|error| format!("Python runtime folder could not be created ({error})."))?;
    let staging = runtimes_dir.join(format!(".staging-{}", unique_suffix()));
    let result = (|| -> Result<Selected, String> {
        std::fs::create_dir(&staging)
            .map_err(|error| format!("Python staging folder could not be created ({error})."))?;
        extract_archive(&archive, &staging, &entry, cancel, progress)?;
        write_runtime_marker(&staging, catalog, platform, &entry)?;
        progress.emit(LABEL_PREPARING, None, true);
        cancel.check()?;
        // Verify the staged interpreter before it becomes visible
        // under its final name.
        let staged_executable = private_executable(&staging, catalog.version_tuple.1);
        let candidate = Candidate::new(staged_executable, "private Python", Source::Private);
        let outcome = probe_candidate(&candidate, cancel, PROBE_TIMEOUT, None)
            .map_err(|reason| format!("Downloaded Python failed verification: {reason}"))?;
        if outcome.version != catalog.version_tuple {
            return Err(format!(
                "Downloaded Python reports {}.{}.{} instead of the pinned {}.",
                outcome.version.0, outcome.version.1, outcome.version.2, catalog.version
            ));
        }
        let final_dir = private_runtime_dir(&options.tools, catalog, platform);
        let mut trash: Option<PathBuf> = None;
        if final_dir.exists() {
            // Repair swap: move the corrupt runtime aside, move the
            // verified one in, then delete the old copy.
            let aside = runtimes_dir.join(format!(".trash-{}", unique_suffix()));
            rename_with_retry(&final_dir, &aside, cancel).map_err(|error| {
                format!("Existing private Python could not be replaced ({error}).")
            })?;
            trash = Some(aside);
        }
        if let Err(error) = rename_with_retry(&staging, &final_dir, cancel) {
            // Roll the previous runtime back even when setup was
            // cancelled mid-swap: a fresh Cancel keeps the restore
            // itself from being cancelled, and it gets the same
            // transient-lock retries as the install rename.
            if let Some(aside) = &trash
                && let Err(restore_error) = rename_with_retry(aside, &final_dir, &Cancel::default())
            {
                return Err(format!(
                    "Private Python could not be installed ({error}), and the previous runtime could not be restored from {} ({restore_error}).",
                    aside.display()
                ));
            }
            return Err(format!("Private Python could not be installed ({error})."));
        }
        if let Some(aside) = trash {
            remove_dir_all_with_retry(&aside, cancel);
        }
        // Final verification at the installed location.
        let runtime = PrivateRuntime {
            dir: final_dir,
            version: catalog.version_tuple,
            build: catalog.build.clone(),
            platform: platform.to_owned(),
            modified: SystemTime::now(),
        };
        let mut selected = verify_private_runtime(&runtime, catalog, cancel)
            .map_err(|reason| format!("Installed Python failed verification: {reason}"))?;
        selected.notes = notes.clone();
        Ok(selected)
    })();
    if result.is_err() && staging.exists() {
        remove_dir_all_with_retry(&staging, cancel);
    }
    result
}

/// Acquire the pinned private runtime under the shared setup lock,
/// re-checking the cache once the lock is held.
fn acquire_private(
    options: &Options,
    catalog: &Catalog,
    cancel: &Cancel,
    progress: &mut dyn FnMut(&str, Option<f64>),
    notes: &mut Vec<String>,
) -> Result<Selected, String> {
    let platform = platform_key()?;
    let _lock = acquire_setup_lock(&options.tools, cancel, progress, LOCK_WAIT_TIMEOUT)?;
    let mut rejected = Vec::new();
    if let Some(selected) = cached_private(&options.tools, catalog, cancel, &mut rejected)?
        && selected.version == catalog.version_tuple
    {
        let mut selected = selected;
        selected.notes = notes.clone();
        return Ok(selected);
    }
    let mut download_progress = DownloadProgress {
        progress,
        last_fraction: -1.0,
        last_emit: Instant::now() - Duration::from_secs(10),
    };
    install_private(
        options,
        catalog,
        platform,
        cancel,
        &mut download_progress,
        notes,
    )
}

/// Keep the selected private runtime and the newest previous one;
/// delete older Atlas private runtimes. Best effort: anything that
/// does not look like an Atlas runtime with a marker is left alone,
/// and links are never followed.
pub(crate) fn prune_private_runtimes(tools: &Path, selected: &Selected) {
    let platform = platform_key().ok();
    let runtimes = scan_private_runtimes(tools, platform);
    let runtimes_dir = private_runtimes_dir(tools);
    let protected = selected
        .executable
        .ancestors()
        .find(|ancestor| ancestor.parent() == Some(runtimes_dir.as_path()))
        .map(|ancestor| ancestor.to_path_buf());
    let mut keep: HashSet<PathBuf> = HashSet::new();
    if let Some(protected) = &protected {
        keep.insert(protected.clone());
    }
    // Keep two runtimes: the selected one plus the newest previous
    // as a rollback, or simply the two newest when the selection is
    // not itself a private runtime.
    let keep_count = 2;
    for runtime in &runtimes {
        if keep.len() >= keep_count {
            break;
        }
        keep.insert(runtime.dir.clone());
    }
    for runtime in &runtimes {
        if keep.contains(&runtime.dir) {
            continue;
        }
        if selected.executable.starts_with(&runtime.dir) {
            continue;
        }
        if runtime.dir.join(RUNTIME_MARKER).is_file() {
            let _ = std::fs::remove_dir_all(&runtime.dir);
        }
    }
    // Stale staging and trash folders from interrupted installs.
    if let Ok(entries) = std::fs::read_dir(&runtimes_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with(".staging-") || name.starts_with(".trash-")) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_dir() || file_type.is_symlink() {
                continue;
            }
            let stale = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| {
                    SystemTime::now()
                        .duration_since(modified)
                        .is_ok_and(|age| age > Duration::from_secs(24 * 60 * 60))
                });
            if stale {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Public selection entry points
// ---------------------------------------------------------------------------

fn finish(mut selected: Selected, notes: Vec<String>, rejected: &[String]) -> Selected {
    let mut all_notes = notes;
    if !rejected.is_empty() {
        push_note(
            &mut all_notes,
            format!(
                "Skipped {} incompatible Python candidate{}.",
                rejected.len(),
                if rejected.len() == 1 { "" } else { "s" }
            ),
        );
    }
    all_notes.extend(selected.notes);
    selected.notes = all_notes;
    selected
}

/// Resolve a Python interpreter: explicit configured, bundled,
/// cached private, discovered system, then the pinned private
/// download when `permit_download` and `acquire` both allow it.
pub(crate) fn resolve(
    options: &Options,
    progress: &mut dyn FnMut(&str, Option<f64>),
) -> Result<Selected, String> {
    progress(LABEL_PREPARING, None);
    let cancel = Cancel::from_options(options);
    cancel.check()?;
    let catalog = catalog()?;
    let env = DiscoveryEnv::from_env();
    let mut notes: Vec<String> = Vec::new();
    let mut rejected: Vec<String> = Vec::new();

    if !options.configured.trim().is_empty() {
        let candidates = explicit_candidates(&options.configured, &env);
        let mut explicit_rejected = Vec::new();
        if let Some(selected) = probe_first(&candidates, &cancel, &mut explicit_rejected)? {
            return Ok(finish(selected, notes, &explicit_rejected));
        }
        push_note(
            &mut notes,
            format!(
                "Configured Python could not be used ({}); using automatic setup.",
                truncate(&explicit_rejected.join("; "), 400)
            ),
        );
        rejected.extend(explicit_rejected);
    }

    let bundled = bundled_candidates(&options.resources);
    if !bundled.is_empty() {
        if let Some(selected) = probe_first(&bundled, &cancel, &mut rejected)? {
            return Ok(finish(selected, notes, &rejected));
        }
        push_note(
            &mut notes,
            "Bundled Python could not be used; checking other Python options.".to_owned(),
        );
    } else if options.resources.join("runtime/python").exists() {
        push_note(
            &mut notes,
            "Bundled Python is incomplete; checking other Python options.".to_owned(),
        );
    }

    if let Some(selected) = cached_private(&options.tools, &catalog, &cancel, &mut rejected)? {
        return Ok(finish(selected, notes, &rejected));
    }

    let system = system_candidates(&env, &cancel);
    if let Some(selected) = probe_first(&system, &cancel, &mut rejected)? {
        return Ok(finish(selected, notes, &rejected));
    }

    // A ready prepared environment still works when its original
    // base interpreter has since been removed, including offline.
    if let Some(selected) = ready_venv(
        &options.resources,
        &options.tools,
        &catalog,
        &cancel,
        &mut rejected,
    )? {
        return Ok(finish(selected, notes, &rejected));
    }

    // Nothing usable exists locally. The private download is the
    // last resort and needs both permission and an acquiring call.
    if let Err(unsupported) = platform_key() {
        return Err(format!(
            "No compatible Python was found. {unsupported}{}",
            summarise_rejections(&rejected)
        ));
    }
    if !options.permit_download {
        return Err(format!(
            "No compatible Python was found, and tool downloads are disabled. \
             Enable tool downloads so Atlas can fetch its private Python {}.{}",
            catalog.version,
            summarise_rejections(&rejected)
        ));
    }
    if !options.acquire {
        return Err(format!(
            "No compatible Python was found. Atlas's private Python {} \
             will be downloaded during tool setup.{}",
            catalog.version,
            summarise_rejections(&rejected)
        ));
    }
    let selected = acquire_private(options, &catalog, &cancel, progress, &mut notes)?;
    Ok(finish(selected, Vec::new(), &rejected))
}

/// Resolve only Atlas's pinned private runtime, ignoring configured,
/// bundled and system interpreters. A corrupt cached runtime is
/// repaired by re-downloading when downloads are permitted; a valid
/// previous runtime is used when they are not.
pub(crate) fn force_private(
    options: &Options,
    progress: &mut dyn FnMut(&str, Option<f64>),
) -> Result<Selected, String> {
    progress(LABEL_PREPARING, None);
    let cancel = Cancel::from_options(options);
    cancel.check()?;
    // Unsupported platforms fail directly, before any cache scan.
    let platform = platform_key()?;
    let catalog = catalog()?;
    let mut notes: Vec<String> = Vec::new();
    let mut rejected: Vec<String> = Vec::new();

    let runtimes = scan_private_runtimes(&options.tools, Some(platform));
    let mut previous: Option<Selected> = None;
    for runtime in &runtimes {
        cancel.check()?;
        match verify_private_runtime(runtime, &catalog, &cancel) {
            Ok(selected) => {
                if runtime.version == catalog.version_tuple && runtime.build == catalog.build {
                    return Ok(finish(selected, notes, &rejected));
                }
                if previous.is_none() {
                    previous = Some(selected);
                }
            }
            Err(reason) if reason == "Python setup cancelled." => return Err(reason),
            Err(reason) => rejected.push(format!(
                "cached private Python {}.{}.{}: {reason}",
                runtime.version.0, runtime.version.1, runtime.version.2
            )),
        }
    }

    if options.permit_download && options.acquire {
        if !rejected.is_empty() {
            push_note(
                &mut notes,
                "Cached private Python could not be used; repairing it.".to_owned(),
            );
        }
        let selected = acquire_private(options, &catalog, &cancel, progress, &mut notes)?;
        return Ok(finish(selected, Vec::new(), &rejected));
    }
    if let Some(selected) = previous {
        push_note(
            &mut notes,
            format!(
                "Using the previous private Python {}.{}.{} because downloads are not enabled.",
                selected.version.0, selected.version.1, selected.version.2
            ),
        );
        return Ok(finish(selected, notes, &rejected));
    }
    Err(format!(
        "Atlas's private Python {} is not installed, and tool downloads are {}. \
         Enable tool downloads so Atlas can fetch it.{}",
        catalog.version,
        if options.permit_download {
            "not started in this step"
        } else {
            "disabled"
        },
        summarise_rejections(&rejected)
    ))
}

/// Resolve an already-available interpreter without downloading:
/// the prepared environment, bundled, cached private, then a
/// discovered system interpreter.
pub(crate) fn resolve_existing(resources: &Path, tools: &Path) -> Result<Selected, String> {
    let cancel = Cancel::default();
    let catalog = catalog()?;
    let env = DiscoveryEnv::from_env();
    let mut rejected: Vec<String> = Vec::new();

    if let Some(selected) = ready_venv(resources, tools, &catalog, &cancel, &mut rejected)? {
        return Ok(finish(selected, Vec::new(), &rejected));
    }
    let bundled = bundled_candidates(resources);
    if let Some(selected) = probe_first(&bundled, &cancel, &mut rejected)? {
        return Ok(finish(selected, Vec::new(), &rejected));
    }
    if let Some(selected) = cached_private(tools, &catalog, &cancel, &mut rejected)? {
        return Ok(finish(selected, Vec::new(), &rejected));
    }
    let system = system_candidates(&env, &cancel);
    if let Some(selected) = probe_first(&system, &cancel, &mut rejected)? {
        return Ok(finish(selected, Vec::new(), &rejected));
    }
    Err(format!(
        "No existing compatible Python was found.{}",
        summarise_rejections(&rejected)
    ))
}

/// Prepare a Python for helper scripts: resolve one (downloading
/// Atlas's private runtime when nothing compatible exists), record
/// its path in `tools/python-path.txt`, and return the executable.
pub(crate) fn prepare_python_file(resources: &Path, tools: &Path) -> Result<PathBuf, String> {
    let options = Options {
        resources: resources.to_path_buf(),
        tools: tools.to_path_buf(),
        configured: String::new(),
        permit_download: true,
        acquire: true,
        cancel_file: None,
        cancelled: None,
    };
    let mut progress = |_stage: &str, _fraction: Option<f64>| {};
    let selected = resolve(&options, &mut progress)?;
    std::fs::create_dir_all(tools)
        .map_err(|error| format!("Tools folder could not be created ({error})."))?;
    let target = tools.join("python-path.txt");
    let temporary = tools.join(format!(".python-path-{}.tmp", unique_suffix()));
    std::fs::write(&temporary, format!("{}\n", selected.executable.display()))
        .map_err(|error| format!("Python path file could not be written ({error})."))?;
    if std::fs::rename(&temporary, &target).is_err() {
        // Windows rename does not replace an existing file.
        let _ = std::fs::remove_file(&target);
        std::fs::rename(&temporary, &target).map_err(|error| {
            let _ = std::fs::remove_file(&temporary);
            format!("Python path file could not be written ({error}).")
        })?;
    }
    Ok(selected.executable)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("atlas-python-setup-{name}-{}", unique_suffix()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn write_fake_python(path: &Path, version: (u32, u32, u32)) {
        let (machine, platform_name) = if std::env::consts::ARCH == "aarch64" {
            ("arm64", "macosx-11.0-arm64")
        } else {
            ("x86_64", "linux-x86_64")
        };
        write_fake_python_arch(path, version, machine, platform_name);
    }

    #[cfg(unix)]
    fn write_fake_python_arch(
        path: &Path,
        version: (u32, u32, u32),
        machine: &str,
        platform_name: &str,
    ) {
        use std::os::unix::fs::PermissionsExt;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' '{{\"implementation\":\"CPython\",\"version\":[{},{},{}],\"bits\":64,\"machine\":\"{machine}\",\"platform\":\"{platform_name}\",\"executable\":\"/fake/python\",\"packages\":{{\"numpy\":\"2.2.6\",\"shapely\":\"2.1.2\",\"Pillow\":\"11.3.0\"}}}}'\n",
            version.0, version.1, version.2
        );
        std::fs::write(path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn catalog_is_pinned_with_sizes() {
        let catalog = catalog().unwrap();
        assert_eq!(catalog.version, "3.13.7");
        assert_eq!(catalog.version_tuple, (3, 13, 7));
        assert_eq!(catalog.build, "20250818");
        let sizes: BTreeMap<&str, u64> = catalog
            .runtimes
            .iter()
            .map(|(platform, entry)| (platform.as_str(), entry.size))
            .collect();
        assert_eq!(sizes["osx-arm64"], 15_618_039);
        assert_eq!(sizes["osx-x64"], 15_950_816);
        assert_eq!(sizes["linux-x64"], 32_349_402);
        assert_eq!(sizes["linux-arm64"], 26_506_248);
        assert_eq!(sizes["win-x64"], 21_072_753);
        for entry in catalog.runtimes.values() {
            assert!(validate_download_url(&entry.url).is_ok());
            assert!(is_hex_sha256(&entry.sha256));
        }
    }

    #[test]
    fn source_labels_match_bootstrap() {
        assert_eq!(Source::Configured.as_str(), "configured");
        assert_eq!(Source::Bundled.as_str(), "bundled");
        assert_eq!(Source::Private.as_str(), "private");
        assert_eq!(Source::System.as_str(), "system");
    }

    #[test]
    fn rename_retry_recovers_from_transient_locks() {
        let delays = [Duration::ZERO, Duration::ZERO];
        let mut attempts = 0;
        let result = retry_transient(&Cancel::default(), &delays, || {
            attempts += 1;
            if attempts < 3 {
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            } else {
                Ok(attempts)
            }
        });
        assert_eq!(result.ok(), Some(3));
        assert_eq!(attempts, 3);
    }

    #[test]
    fn rename_retry_does_not_retry_permanent_errors() {
        let delays = [Duration::ZERO, Duration::ZERO];
        let mut attempts = 0;
        let result: Result<(), RetryFailure> = retry_transient(&Cancel::default(), &delays, || {
            attempts += 1;
            Err(std::io::Error::from(std::io::ErrorKind::NotFound))
        });
        assert!(matches!(result, Err(RetryFailure::Io(_))));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn rename_retry_is_bounded() {
        let delays = [Duration::ZERO, Duration::ZERO];
        let mut attempts = 0;
        let result: Result<(), RetryFailure> = retry_transient(&Cancel::default(), &delays, || {
            attempts += 1;
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        });
        assert!(matches!(result, Err(RetryFailure::Io(_))));
        // One initial attempt plus one per delay, then it gives up.
        assert_eq!(attempts, delays.len() + 1);
        assert_eq!(RENAME_RETRY_DELAYS.len(), 9);
    }

    #[test]
    fn rename_retry_stops_when_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = Cancel {
            file: None,
            flag: Some(flag.clone()),
        };
        let delays = [Duration::ZERO, Duration::ZERO];
        let mut attempts = 0;
        let result: Result<(), RetryFailure> = retry_transient(&cancel, &delays, || {
            attempts += 1;
            flag.store(true, Ordering::SeqCst);
            Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        });
        assert!(matches!(result, Err(RetryFailure::Cancelled)));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn transient_error_classification() {
        assert!(is_transient_io_error(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(is_transient_io_error(&std::io::Error::from(
            std::io::ErrorKind::Interrupted
        )));
        assert!(is_transient_io_error(&std::io::Error::from_raw_os_error(
            32
        )));
        assert!(is_transient_io_error(&std::io::Error::from_raw_os_error(
            33
        )));
        assert!(!is_transient_io_error(&std::io::Error::from(
            std::io::ErrorKind::NotFound
        )));
        assert!(!is_transient_io_error(&std::io::Error::from(
            std::io::ErrorKind::AlreadyExists
        )));
    }

    #[test]
    fn discovery_names_are_versioned_not_default() {
        let names = versioned_names();
        assert!(
            !names
                .iter()
                .any(|name| name == "python" || name == "python3")
        );
        assert!(names.iter().any(|name| name.contains("3.13")));
        assert!(names.iter().any(|name| name.contains("3.10")));
    }

    #[test]
    fn py_list_parsing_sorts_and_filters() {
        let output = "\
 -V:3.12 *        C:\\Python312\\python.exe\n\
 -V:3.14          C:\\Python314\\python.exe\n\
 -3.13-64         C:\\Program Files\\Python313\\python.exe\n\
 -3.11-32         C:\\Python311-32\\python.exe\n\
 -V:3.10          C:\\Users\\x\\AppData\\Local\\Microsoft\\WindowsApps\\python.exe\n";
        let paths = parse_py_list(output);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("C:\\Program Files\\Python313\\python.exe"),
                PathBuf::from("C:\\Python312\\python.exe"),
            ]
        );
    }

    #[test]
    fn redirect_and_range_validation() {
        assert!(
            validate_download_url(
                "https://github.com/astral-sh/python-build-standalone/releases/download/x/y.tar.gz"
            )
            .is_ok()
        );
        assert!(validate_download_url("https://objects.githubusercontent.com/abc").is_ok());
        assert!(validate_download_url("http://github.com/x").is_err());
        assert!(validate_download_url("https://github.com.evil.example/x").is_err());
        assert!(validate_download_url("https://user@github.com/x").is_err());
        assert_eq!(
            resolve_redirect(
                "https://github.com/a/b/c.tar.gz",
                "https://release-assets.githubusercontent.com/d?sig=1"
            )
            .unwrap(),
            "https://release-assets.githubusercontent.com/d?sig=1"
        );
        assert!(resolve_redirect("https://github.com/a/b", "https://evil.example/x").is_err());
        assert_eq!(
            parse_content_range("bytes 100-199/200"),
            Some((100, 199, 200))
        );
        assert_eq!(parse_content_range("bytes */200"), None);
    }

    #[test]
    fn archive_path_safety() {
        assert_eq!(
            archive_components("python/bin/python3.13").unwrap(),
            vec!["python", "bin", "python3.13"]
        );
        // Case variants collide only where the filesystem folds
        // case; the Linux archive's terminfo entries rely on this.
        let upper = vec!["python".to_owned(), "2621A".to_owned()];
        let lower = vec!["python".to_owned(), "2621a".to_owned()];
        assert_eq!(archive_key(&upper, true), archive_key(&lower, true));
        assert_ne!(archive_key(&upper, false), archive_key(&lower, false));
        for bad in [
            "../python/bin/python3",
            "python/../../etc/passwd",
            "/python/bin/python3",
            "C:/python/python.exe",
            "python\\bin\\python3",
            "other/bin/python3",
            "python/CON.txt",
            "python/com1",
            "python/trailing./file",
            "python/with:colon",
        ] {
            assert!(archive_components(bad).is_err(), "{bad} must be rejected");
        }
        assert!(
            symlink_target_inside(&["python".to_owned(), "bin".to_owned()], "python3.13").is_ok()
        );
        assert!(
            symlink_target_inside(
                &["python".to_owned(), "lib".to_owned()],
                "../bin/python3.13"
            )
            .is_ok()
        );
        assert!(symlink_target_inside(&["python".to_owned()], "../../etc/passwd").is_err());
        assert!(symlink_target_inside(&["python".to_owned()], "/etc/passwd").is_err());
    }

    #[test]
    fn explicit_parsing() {
        let env = DiscoveryEnv::default();
        assert!(explicit_candidates("", &env).is_empty());
        assert!(explicit_candidates("   ", &env).is_empty());
        let py = explicit_candidates("py -3.13-64", &env);
        assert_eq!(py.len(), 1);
        assert_eq!(py[0].args, vec!["-3.13-64".to_owned()]);
        assert!(!py[0].keep_program_path);
        assert!(is_py_version_arg("-3.13-64"));
        assert!(is_py_version_arg("-3"));
        assert!(!is_py_version_arg("-4.0"));
        let path = explicit_candidates("/opt/python/bin/python3.12", &env);
        assert_eq!(path[0].program, PathBuf::from("/opt/python/bin/python3.12"));
        // A bare name with no PATH occurrence becomes a placeholder
        // that probing rejects without executing from the cwd.
        let bare = explicit_candidates("python3.13", &env);
        assert_eq!(bare[0].program, PathBuf::from("python3.13"));
        let cancel = Cancel::default();
        assert_eq!(
            probe_candidate(&bare[0], &cancel, PROBE_TIMEOUT, None).err(),
            Some("not found on PATH".to_owned())
        );
        // WindowsApps is never executed.
        let stub = Candidate::new(
            PathBuf::from("C:\\Users\\x\\AppData\\Local\\Microsoft\\WindowsApps\\python.exe"),
            "stub",
            Source::System,
        );
        assert_eq!(
            probe_candidate(&stub, &cancel, PROBE_TIMEOUT, None).err(),
            Some("Microsoft Store alias".to_owned())
        );
    }

    #[cfg(unix)]
    #[test]
    fn probe_accepts_fake_cpython_and_rejects_old() {
        let dir = temp_dir("probe");
        let good = dir.join("python3.13");
        write_fake_python(&good, (3, 13, 7));
        let candidate = Candidate::new(good.clone(), "fake", Source::System);
        let outcome = probe_candidate(
            &candidate,
            &Cancel::default(),
            Duration::from_secs(60),
            None,
        )
        .unwrap();
        assert_eq!(outcome.version, (3, 13, 7));
        assert_eq!(outcome.executable, absolute_path(&good));
        let old = dir.join("python3.9");
        write_fake_python(&old, (3, 9, 6));
        let candidate = Candidate::new(old, "fake old", Source::System);
        assert!(
            probe_candidate(
                &candidate,
                &Cancel::default(),
                Duration::from_secs(60),
                None,
            )
            .err()
            .unwrap()
            .contains("unsupported")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn architecture_comes_from_interpreter_platform_not_host_machine() {
        // x64 Python emulated on Windows ARM64: machine is the
        // native host, sysconfig platform is the interpreter.
        assert_eq!(
            normalize_architecture("ARM64", Some("win-amd64")),
            Some("x64")
        );
        assert_eq!(
            normalize_architecture("AMD64", Some("win-arm64")),
            Some("arm64")
        );
        // Ambiguous platform falls back to the process machine.
        assert_eq!(
            normalize_architecture("arm64", Some("macosx-10.9-universal2")),
            Some("arm64")
        );
        assert_eq!(normalize_architecture("i386", Some("win32")), None);
    }

    #[cfg(unix)]
    #[test]
    fn probe_accepts_emulated_interpreter_architecture() {
        let dir = temp_dir("probe-emulated");
        // Simulate the opposite host machine with this build's
        // interpreter platform, as Windows ARM64 emulation reports.
        let (machine, platform_name, expected) = if std::env::consts::ARCH == "aarch64" {
            ("AMD64", "win-arm64", "arm64")
        } else {
            ("ARM64", "win-amd64", "x64")
        };
        let python = dir.join("python3.13");
        write_fake_python_arch(&python, (3, 13, 7), machine, platform_name);
        let candidate = Candidate::new(python, "emulated fake", Source::System);
        let outcome = probe_candidate(
            &candidate,
            &Cancel::default(),
            Duration::from_secs(60),
            None,
        )
        .unwrap();
        assert_eq!(outcome.architecture, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One test archive entry: path, entry type, contents, mode
    /// and link target.
    type ArchiveEntry<'a> = (&'a str, tar::EntryType, &'a [u8], u32, Option<&'a str>);

    fn make_archive(path: &Path, entries: &[ArchiveEntry<'_>]) {
        let file = std::fs::File::create(path).unwrap();
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        for (name, entry_type, data, mode, link) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(*entry_type);
            header.set_mode(*mode);
            header.set_size(data.len() as u64);
            match link {
                Some(target) => builder.append_link(&mut header, name, target).unwrap(),
                None => builder.append_data(&mut header, name, *data).unwrap(),
            }
        }
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn test_entry(size: u64) -> RuntimeEntry {
        RuntimeEntry {
            url: "https://github.com/astral-sh/python-build-standalone/releases/download/20250818/x.tar.gz".to_owned(),
            sha256: "0".repeat(64),
            filename: "x.tar.gz".to_owned(),
            size,
        }
    }

    fn extract_for_test(archive: &Path, staging: &Path) -> Result<(), String> {
        std::fs::create_dir_all(staging).unwrap();
        let size = std::fs::metadata(archive).unwrap().len();
        let mut progress = |_stage: &str, _fraction: Option<f64>| {};
        let mut download_progress = DownloadProgress {
            progress: &mut progress,
            last_fraction: -1.0,
            last_emit: Instant::now(),
        };
        extract_archive(
            archive,
            staging,
            &test_entry(size),
            &Cancel::default(),
            &mut download_progress,
        )
    }

    #[cfg(unix)]
    #[test]
    fn extraction_strips_setuid_and_keeps_links_inside() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("extract-good");
        let archive = dir.join("python.tar.gz");
        make_archive(
            &archive,
            &[
                (
                    "python/bin/python3.13",
                    tar::EntryType::Regular,
                    b"fake",
                    0o4755,
                    None,
                ),
                (
                    "python/bin/python3",
                    tar::EntryType::Symlink,
                    b"",
                    0o777,
                    Some("python3.13"),
                ),
                (
                    "python/lib/readme.txt",
                    tar::EntryType::Regular,
                    b"hi",
                    0o666,
                    None,
                ),
            ],
        );
        let staging = dir.join("staging");
        extract_for_test(&archive, &staging).unwrap();
        let mode = std::fs::metadata(staging.join("python/bin/python3.13"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7000, 0, "setuid must be stripped");
        assert_ne!(mode & 0o111, 0, "executable bit must remain");
        assert_eq!(
            std::fs::read_link(staging.join("python/bin/python3")).unwrap(),
            PathBuf::from("python3.13")
        );
        let readme_mode = std::fs::metadata(staging.join("python/lib/readme.txt"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(readme_mode & 0o777, 0o644);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_rejects_collisions_reserved_and_escaping_links() {
        let dir = temp_dir("extract-bad");
        for (name, entries) in [
            (
                "duplicate",
                vec![
                    (
                        "python/lib/a.txt",
                        tar::EntryType::Regular,
                        &b"a"[..],
                        0o644,
                        None,
                    ),
                    (
                        "python/lib/a.txt",
                        tar::EntryType::Regular,
                        &b"b"[..],
                        0o644,
                        None,
                    ),
                ],
            ),
            (
                "reserved",
                vec![(
                    "python/CON.txt",
                    tar::EntryType::Regular,
                    &b"a"[..],
                    0o644,
                    None,
                )],
            ),
            (
                "escape-hardlink",
                vec![(
                    "python/bin/python3",
                    tar::EntryType::Link,
                    &b""[..],
                    0o755,
                    Some("../../etc/passwd"),
                )],
            ),
            (
                "escape-link",
                vec![(
                    "python/bin/python3",
                    tar::EntryType::Symlink,
                    &b""[..],
                    0o777,
                    Some("../../../etc/passwd"),
                )],
            ),
        ] {
            let archive = dir.join(format!("{name}.tar.gz"));
            make_archive(&archive, &entries);
            let staging = dir.join(format!("staging-{name}"));
            assert!(
                extract_for_test(&archive, &staging).is_err(),
                "{name} archive must be rejected"
            );
        }
        // An internal hardlink to an earlier regular file is kept.
        let archive = dir.join("hardlink.tar.gz");
        make_archive(
            &archive,
            &[
                (
                    "python/bin/python3.13",
                    tar::EntryType::Regular,
                    &b"interpreter"[..],
                    0o755,
                    None,
                ),
                (
                    "python/bin/python3",
                    tar::EntryType::Link,
                    &b""[..],
                    0o755,
                    Some("python/bin/python3.13"),
                ),
            ],
        );
        let staging = dir.join("staging-hardlink");
        extract_for_test(&archive, &staging).unwrap();
        assert_eq!(
            std::fs::read(staging.join("python/bin/python3")).unwrap(),
            b"interpreter"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn setup_lock_roundtrip_and_timeout() {
        let dir = temp_dir("lock");
        let mut progress = |_stage: &str, _fraction: Option<f64>| {};
        let lock = acquire_setup_lock(
            &dir,
            &Cancel::default(),
            &mut progress,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(dir.join(".setup-lock/owner.json").is_file());
        // A second waiter times out while the heartbeat is fresh.
        let mut progress2 = |_stage: &str, _fraction: Option<f64>| {};
        let error = acquire_setup_lock(
            &dir,
            &Cancel::default(),
            &mut progress2,
            Duration::from_millis(600),
        )
        .err()
        .unwrap();
        assert!(error.contains("Another Atlas setup"));
        drop(lock);
        assert!(!dir.join(".setup-lock").exists());
        // Cancellation is honoured while waiting.
        let lock = acquire_setup_lock(
            &dir,
            &Cancel::default(),
            &mut progress,
            Duration::from_secs(5),
        )
        .unwrap();
        let cancel = Cancel {
            file: None,
            flag: Some(Arc::new(AtomicBool::new(true))),
        };
        assert_eq!(
            acquire_setup_lock(&dir, &cancel, &mut progress, Duration::from_secs(5)).err(),
            Some("Python setup cancelled.".to_owned())
        );
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_keeps_current_and_previous() {
        let dir = temp_dir("prune");
        let tools = dir.join("tools");
        let platform = platform_key().unwrap_or("linux-x64");
        let mut dirs = Vec::new();
        for version in ["3.11.9", "3.12.7", "3.13.7"] {
            let runtime =
                private_runtimes_dir(&tools).join(format!("{version}-20250818-{platform}"));
            std::fs::create_dir_all(runtime.join("python/bin")).unwrap();
            std::fs::write(runtime.join(RUNTIME_MARKER), "{}").unwrap();
            dirs.push(runtime);
        }
        // A folder without our marker is left alone.
        let foreign = private_runtimes_dir(&tools).join(format!("3.10.1-20250818-{platform}"));
        std::fs::create_dir_all(&foreign).unwrap();
        let selected = Selected {
            executable: dirs[2].join("python/bin/python3.13"),
            source: Source::Private,
            version: (3, 13, 7),
            architecture: "x64".to_owned(),
            notes: Vec::new(),
        };
        prune_private_runtimes(&tools, &selected);
        assert!(dirs[2].exists(), "current runtime kept");
        assert!(dirs[1].exists(), "previous runtime kept");
        assert!(!dirs[0].exists(), "oldest runtime pruned");
        assert!(foreign.exists(), "unmarked folder left alone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sha256_file_matches_known_digest() {
        let dir = temp_dir("sha");
        let file = dir.join("data");
        std::fs::write(&file, b"atlas").unwrap();
        // hashlib.sha256(b"atlas").hexdigest()
        assert_eq!(
            sha256_file(&file, 1024).unwrap(),
            "7c82602500857aa6ed0cf38c4c3e4ec645bdcaa82c00b9155eb08be100c778a9"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_existing_and_prepare_file_use_bundled() {
        let dir = temp_dir("bundled");
        let resources = dir.join("resources");
        let tools = dir.join("tools");
        write_fake_python(&resources.join("runtime/python/bin/python3.13"), (3, 13, 7));
        let selected = resolve_existing(&resources, &tools).unwrap();
        assert_eq!(selected.source, Source::Bundled);
        assert_eq!(selected.version, (3, 13, 7));
        let executable = prepare_python_file(&resources, &tools).unwrap();
        assert_eq!(executable, selected.executable);
        let recorded = std::fs::read_to_string(tools.join("python-path.txt")).unwrap();
        assert_eq!(recorded.trim(), executable.to_string_lossy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn ready_venv_is_reused_without_a_base() {
        let dir = temp_dir("ready-venv");
        let resources = dir.join("resources");
        let tools = dir.join("tools");
        let lock = resources.join("distribution/python-requirements.lock");
        std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
        std::fs::write(&lock, "pinned packages\n").unwrap();
        let venv = tools.join("python-env");
        write_fake_python(&venv.join("bin/python"), (3, 12, 7));
        std::fs::write(venv.join("pyvenv.cfg"), "home = /removed\n").unwrap();
        let catalog = catalog().unwrap();
        let stamp = serde_json::json!({
            "format": "atlas-python-env/1",
            "base_executable": "/removed/python3.12",
            "base_version": "3.12.7",
            "architecture": expected_architecture().unwrap(),
            "source": "system",
            "requirements_lock_sha256": sha256_file(&lock, 1024).unwrap(),
            "packages": {"numpy": "2.2.6", "shapely": "2.1.2", "Pillow": "11.3.0"},
        });
        std::fs::write(venv.join(VENV_STAMP), stamp.to_string()).unwrap();
        let mut rejected = Vec::new();
        let selected = ready_venv(
            &resources,
            &tools,
            &catalog,
            &Cancel::default(),
            &mut rejected,
        )
        .unwrap()
        .unwrap();
        // Selected paths canonicalise the parent (macOS temp dirs
        // live under the /var -> /private/var symlink) while keeping
        // the final component, so a real venv symlink stays intact.
        assert_eq!(
            selected.executable,
            std::fs::canonicalize(venv.join("bin"))
                .unwrap()
                .join("python")
        );
        assert_eq!(selected.version, (3, 12, 7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn corrupt_cached_private_is_rejected_with_note() {
        let dir = temp_dir("corrupt-private");
        let tools = dir.join("tools");
        let catalog = catalog().unwrap();
        let platform = platform_key().unwrap();
        let runtime_dir = private_runtime_dir(&tools, &catalog, platform);
        write_fake_python(&runtime_dir.join("python/bin/python3.13"), (3, 13, 7));
        // No marker: not trusted.
        let mut rejected = Vec::new();
        let selected = cached_private(&tools, &catalog, &Cancel::default(), &mut rejected).unwrap();
        assert!(selected.is_none());
        assert!(rejected.iter().any(|note| note.contains("marker")));
        // A correct marker makes it selectable.
        let entry = catalog.runtimes[platform].clone();
        write_runtime_marker(&runtime_dir, &catalog, platform, &entry).unwrap();
        let mut rejected = Vec::new();
        let selected = cached_private(&tools, &catalog, &Cancel::default(), &mut rejected)
            .unwrap()
            .unwrap();
        assert_eq!(selected.source, Source::Private);
        assert_eq!(selected.version, (3, 13, 7));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
