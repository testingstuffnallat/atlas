//! Import subprocess runner and queue, split from the setup form UI.
//! One job per game at a time: staging, cache and data are per game,
//! while shared tools setup is lock-guarded in bootstrap_tools.py.
use eframe::egui;
use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ImportFailureSummary {
    pub(super) title: String,
    pub(super) message: String,
    pub(super) failed_items: Vec<String>,
    pub(super) root_causes: Vec<(String, usize)>,
}

impl ImportFailureSummary {
    pub(super) fn from_event(event: &serde_json::Value) -> Option<Self> {
        let summary = event.get("failure_summary")?;
        let failed_items = summary
            .get("failed_items")?
            .as_array()?
            .iter()
            .filter_map(|item| item.get("label").and_then(|v| v.as_str()))
            .map(crate::common::concise_failure_message)
            .collect();
        let root_causes = summary
            .get("root_causes")?
            .as_array()?
            .iter()
            .filter_map(|cause| {
                Some((
                    crate::common::concise_failure_message(cause.get("message")?.as_str()?),
                    cause
                        .get("affected_count")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(1) as usize,
                ))
            })
            .collect();
        Some(Self {
            title: "Import Failed".into(),
            message: "Import Failed".into(),
            failed_items,
            root_causes,
        })
    }
}

impl From<String> for ImportFailureSummary {
    fn from(message: String) -> Self {
        let message = crate::common::concise_failure_message(&message);
        Self {
            title: "Import Failed".into(),
            root_causes: vec![(message.clone(), 1)],
            message,
            failed_items: Vec::new(),
        }
    }
}

impl From<&str> for ImportFailureSummary {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl std::fmt::Display for ImportFailureSummary {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub(super) enum Message {
    Started,
    Log(String),
    Progress(f32),
    ProgressUnknown,
    Scripts(serde_json::Value),
    Folder(Option<String>),
    DataFolder(Option<String>),
    /// Map import published but a derived step (Mesh Depth) failed
    /// or was cancelled. The import still counts as complete.
    Finished(Result<(), ImportFailureSummary>),
}
#[derive(Clone, Default)]
pub(super) enum ImportMode {
    #[default]
    Full,
    Encyclopedia,
    Crafting,
    Events,
    Section(String),
    /// Exact catalogue sections imported immediately from Import
    /// Data composite rows (Map Objects, Map Overlays), through
    /// the same setup-sections path as full setup with no map
    /// artifacts requested.
    Sections(std::collections::BTreeSet<String>),
    Profile(crate::map_imports::Request),
    /// Exactly one registry script, from the Debug Import Menu:
    /// a section script imports its section, an intermediate
    /// script imports that intermediate, and an artifact script
    /// imports its default artifact. Verbose logging is on.
    DebugScript(String),
}
impl ImportMode {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Profile(_) => "Map Imports",
            Self::DebugScript(_) => "Debug Import",
            Self::Section(_) | Self::Sections(_) => "Import Data",
            Self::Full => "Set Up Atlas",
            Self::Encyclopedia => "Import Encyclopedia",
            Self::Crafting => "Import Crafting Recipes",
            Self::Events => "Import radio messages and events",
        }
    }
    pub(super) fn log_label(&self) -> String {
        match self {
            Self::Full => "full".into(),
            Self::Encyclopedia => "encyclopedia".into(),
            Self::Crafting => "crafting".into(),
            Self::Events => "events".into(),
            Self::Section(key) => format!("section-{key}"),
            Self::Sections(keys) => {
                format!(
                    "sections-{}",
                    keys.iter().cloned().collect::<Vec<_>>().join("-")
                )
            }
            Self::DebugScript(script_id) => format!("debug-script-{script_id}"),
            Self::Profile(request) => {
                format!(
                    "profile-{}-{}",
                    request.action,
                    request
                        .artifacts
                        .iter()
                        .map(|artifact| artifact.key())
                        .collect::<Vec<_>>()
                        .join("-")
                )
            }
        }
    }
}
impl ImportMode {
    /// Debug script imports log verbosely: script-progress and
    /// node events are forwarded to the log as text.
    pub(super) fn verbose(&self) -> bool {
        matches!(self, Self::DebugScript(_))
    }
}
pub(super) struct ImportOptions {
    pub(super) game_id: &'static str,
    pub(super) game: PathBuf,
    pub(super) python: String,
    pub(super) assetstudio: String,
    pub(super) dotnet: String,
    pub(super) terrain_resolution: u32,
    pub(super) terrain_full: bool,
    pub(super) selection: atlas_core::map_artifacts::Selection,
    pub(super) setup_sections: std::collections::BTreeSet<String>,
    pub(super) download: bool,
    pub(super) root: PathBuf,
    pub(super) home: PathBuf,
    pub(super) data: PathBuf,
    pub(super) scratch: PathBuf,
    pub(super) mode: ImportMode,
    /// Basic Setup preset/cards when the job starts from Basic
    /// with no Advanced edits; the plan then names the preset
    /// and cards exactly instead of expanded sections.
    pub(super) basic: Option<(String, std::collections::BTreeMap<String, bool>)>,
    /// Mesh Depth generation snapshot: `Some` only when the
    /// Unfinished feature is enabled and the import opted in (or
    /// explicitly asked to generate). Changing settings mid-queue
    /// cannot affect a queued job.
    pub(super) mesh_depth: Option<crate::mesh_depth::GenerateOptions>,
    pub(super) cancel_file: PathBuf,
    pub(super) log_file: PathBuf,
}

/// Keep every child-process cache and temporary file inside the
/// Atlas root: tool downloads, .NET/NuGet/pip caches and TMPDIR
/// must not leak into the platform default folder or system temp
/// when a custom data directory is set.
/// Jobs currently running across both game lanes. The global
/// CPU/memory budget divides by this, so two concurrent imports do
/// not each claim every core and the full Mesh Depth memory budget.
static ACTIVE_JOBS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn active_jobs() -> usize {
    ACTIVE_JOBS.load(Ordering::Acquire)
}

/// Decrements [`ACTIVE_JOBS`] on drop, including while unwinding a
/// panicking import, so the CPU/memory budget never leaks a job.
struct ActiveJobGuard;

impl ActiveJobGuard {
    fn new() -> Self {
        ACTIVE_JOBS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for ActiveJobGuard {
    fn drop(&mut self) {
        ACTIVE_JOBS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Run one lane job, converting a panic into a `Finished(Err)` so
/// the lane thread survives and the UI never waits forever for a
/// result that will not arrive.
fn run_queued_import(job: QueuedImport) {
    let sender = job.sender.clone();
    let context = job.context.clone();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        run_queued_import_inner(job)
    }))
    .unwrap_or_else(|payload| {
        let detail = payload
            .downcast_ref::<&str>()
            .map(|message| (*message).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        Err(ImportFailureSummary::from(format!(
            "Import stopped unexpectedly ({detail}). Existing data was retained; try the import again."
        )))
    });
    let _ = sender.send(Message::Finished(result));
    context.request_repaint();
}

/// Per-job CPU budget: all cores for a lone import, split across
/// concurrent game lanes (at most two).
pub(crate) fn cpu_budget() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (cores / active_jobs().max(1)).max(1)
}

pub(crate) fn root_env(command: &mut Command, home: &Path, game_id: &str) {
    let home_owned = crate::common::normalize_windows_path(home);
    let home = &home_owned;
    // Per-game temp: two games importing at once must not share
    // TMPDIR, where helpers may use fixed file names.
    let tmp = home.join("tmp").join(game_id);
    let _ = std::fs::create_dir_all(&tmp);
    let fake_home = home.join("home");
    let _ = std::fs::create_dir_all(&fake_home);
    command
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        // Pin every home/config location a helper might consult, so
        // nothing writes to the real HOME, XDG dirs or APPDATA when
        // a custom data directory is set.
        .env("HOME", &fake_home)
        .env("USERPROFILE", &fake_home)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_DATA_HOME", home.join("data-home"))
        .env("XDG_STATE_HOME", home.join("state-home"))
        .env("APPDATA", home.join("appdata"))
        .env("LOCALAPPDATA", home.join("local-appdata"))
        .env("DOTNET_CLI_HOME", home.join("tools/dotnet-home"))
        .env("NUGET_PACKAGES", home.join("tools/nuget"))
        .env("PIP_CACHE_DIR", home.join("tools/pip-cache"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        // Global budget shared by concurrent lanes; Python pools
        // cap their workers at this instead of each claiming
        // os.cpu_count().
        .env("ATLAS_IMPORT_CPU_BUDGET", cpu_budget().to_string())
        .env("OMP_NUM_THREADS", cpu_budget().to_string())
        .env("OPENBLAS_NUM_THREADS", cpu_budget().to_string())
        .env("MKL_NUM_THREADS", cpu_budget().to_string());
}

/// Stable, discoverable latest-log path:
/// `<Atlas app folder>/atlas-import.log`. Every run also gets its own
/// permanent archive under `<Atlas app folder>/logs/imports/`, named by
/// local start time, game, mode and final status. Starting another
/// import truncates only the latest copy, never an archive.
pub(super) fn import_log_path(home: &Path) -> PathBuf {
    home.join("atlas-import.log")
}

pub(super) fn import_log_history_dir(home: &Path) -> PathBuf {
    home.join("logs").join("imports")
}

fn log_label(value: &str) -> String {
    let mut label = String::new();
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            label.push(ch.to_ascii_lowercase());
        } else if !label.ends_with('-') {
            label.push('-');
        }
    }
    let label = label.trim_matches('-');
    if label.is_empty() {
        "unknown".into()
    } else {
        label.chars().take(80).collect()
    }
}

/// A log archive base is one safe filename component. The legacy
/// migration reads it from log text, so `../../x`, separators and
/// leading dots must never reach a path join.
fn sanitize_archive_base(base: &str) -> String {
    let mut sanitized: String = base
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
                ch
            } else {
                '-'
            }
        })
        .take(120)
        .collect();
    while sanitized.starts_with(['.', '-']) {
        sanitized.remove(0);
    }
    while sanitized.ends_with(['.', '-']) {
        sanitized.pop();
    }
    if sanitized.is_empty() || sanitized == ".." {
        "legacy-import".into()
    } else {
        sanitized
    }
}

fn unique_archive_file(
    dir: &Path,
    base: &str,
    status: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
    let base = sanitize_archive_base(base);
    let status = log_label(status);
    std::fs::create_dir_all(dir)?;
    for suffix in 0..10_000 {
        let stem = if suffix == 0 {
            base.to_owned()
        } else {
            format!("{base}-{suffix}")
        };
        let path = dir.join(format!("{stem}_{status}.log"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not allocate a unique import log archive name",
    ))
}

fn archive_base_exists(dir: &Path, base: &str) -> bool {
    let base = sanitize_archive_base(base);
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&format!("{base}_")) && name.ends_with(".log"))
        })
    })
}

/// Streaming, capped equality: never load either log into memory,
/// and never claim equality past the cap (the caller then preserves
/// another copy rather than discarding the legacy log).
fn same_file_bytes(left: &Path, right: &Path) -> bool {
    let regular_len = |path: &Path| {
        std::fs::symlink_metadata(path).ok().and_then(|metadata| {
            (metadata.is_file() && !metadata.file_type().is_symlink()).then_some(metadata.len())
        })
    };
    let (Some(left_len), Some(right_len)) = (regular_len(left), regular_len(right)) else {
        return false;
    };
    if left_len != right_len || left_len > MAX_LOG_FILE_BYTES {
        return false;
    }
    let (Ok(mut left_file), Ok(mut right_file)) =
        (std::fs::File::open(left), std::fs::File::open(right))
    else {
        return false;
    };
    let mut left_buffer = [0u8; 64 * 1024];
    let mut right_buffer = [0u8; 64 * 1024];
    loop {
        match (
            left_file.read(&mut left_buffer),
            right_file.read(&mut right_buffer),
        ) {
            (Ok(0), Ok(0)) => return true,
            (Ok(left_read), Ok(right_read))
                if left_read == right_read
                    && left_buffer[..left_read] == right_buffer[..right_read] => {}
            _ => return false,
        }
    }
}

fn copy_streaming(source: &Path, destination: &mut std::fs::File) -> std::io::Result<u64> {
    let mut file = std::fs::File::open(source)?;
    std::io::copy(&mut file, destination)
}

fn legacy_log_identity(text: &str) -> (String, String, String) {
    let mut game = "unknown".to_owned();
    let mut mode = "legacy".to_owned();
    let mut status = "unknown".to_owned();
    for line in text.lines() {
        if let Some(json) = line.split("ATLAS_IMPORT_SIZES_JSON ").nth(1)
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(json.trim())
        {
            if let Some(value) = value.get("game").and_then(|v| v.as_str()) {
                game = log_label(value);
            }
            if let Some(value) = value.get("mode").and_then(|v| v.as_str()) {
                mode = log_label(value);
            }
            if let Some(value) = value.get("status").and_then(|v| v.as_str()) {
                status = log_label(value);
            }
        }
        if line.contains("Import finished.") {
            status = "complete".into();
        } else if line.contains("Import cancelled") || line.contains("cancelled while queued") {
            status = "cancelled".into();
        } else if line.contains("Import stopped:") && status == "unknown" {
            status = "failed".into();
        }
        if game == "unknown" && (line.contains("SubnauticaZero") || line.contains("below-zero")) {
            game = "below-zero".into();
        }
    }
    (game, mode, status)
}

/// Preserve a pre-history `atlas-import.log` before the latest copy is
/// truncated. Returns an error only when preservation was needed but
/// failed; the caller then leaves the latest file untouched.
fn migrate_legacy_import_log(home: &Path) -> Result<Option<PathBuf>, String> {
    let latest = import_log_path(home);
    let metadata = match std::fs::metadata(&latest) {
        Ok(metadata) if metadata.is_file() && metadata.len() > 0 => metadata,
        _ => return Ok(None),
    };
    let dir = import_log_history_dir(home);
    if std::fs::read_dir(&dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| same_file_bytes(&latest, &entry.path()))
    }) {
        return Ok(None);
    }
    // Identity/base search reads a capped prefix only; preservation
    // itself streams the whole file, byte for byte.
    let text = std::fs::File::open(&latest)
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take(MAX_LOG_FILE_BYTES)
                .read_to_end(&mut bytes)
                .map(|_| String::from_utf8_lossy(&bytes).into_owned())
        })
        .unwrap_or_default();
    if let Some(base) = text.lines().find_map(|line| {
        line.split("ATLAS_IMPORT_LOG_ARCHIVE base=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .map(str::to_owned)
    }) {
        if archive_base_exists(&dir, &base) {
            return Ok(None);
        }
        let status = legacy_log_identity(&text).2;
        let (path, mut file) = unique_archive_file(&dir, &base, &status)
            .map_err(|e| format!("Could not preserve the previous import log: {e}"))?;
        copy_streaming(&latest, &mut file)
            .map_err(|e| format!("Could not preserve the previous import log: {e}"))?;
        return Ok(Some(path));
    }
    let stamp = metadata
        .created()
        .or_else(|_| metadata.modified())
        .map(chrono::DateTime::<chrono::Local>::from)
        .unwrap_or_else(|_| chrono::Local::now());
    let (game, mode, status) = legacy_log_identity(&text);
    let base = format!("{}_{}_{}", stamp.format("%Y-%m-%d_%H-%M-%S"), game, mode);
    let (path, mut file) = unique_archive_file(&dir, &base, &status)
        .map_err(|e| format!("Could not preserve the previous import log: {e}"))?;
    copy_streaming(&latest, &mut file)
        .map_err(|e| format!("Could not preserve the previous import log: {e}"))?;
    Ok(Some(path))
}

/// Robustness caps for helper output. Legitimate import logs are far
/// below these; a malfunctioning or hostile helper must not be able to
/// grow memory, the UI queue or the log file without bound. Excess
/// output is drained and dropped so the child never blocks on a pipe.
pub(super) const MAX_HELPER_LINE_BYTES: usize = 64 * 1024;
const MAX_HELPER_OUTPUT_BYTES: usize = 64 * 1024 * 1024;
/// Per-run log file cap. Legitimate logs (including the measured
/// size table) are well under this; the cap only stops a flooding
/// helper. Per-option result lines are retained in memory past the
/// cap, so failure marking never depends on the file copy.
const MAX_LOG_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Historical archive retention: newest 50 runs, at most 512 MiB
/// total. Older finished archives are pruned at import start and
/// the pruning is reported in the new run's log, never silent.
const MAX_HISTORY_FILES: usize = 50;
const MAX_HISTORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_RESULT_EVENTS: usize = 512;
const MAX_RETAINED_EVENTS: usize = 200;
const MAX_RETAINED_ERRORS: usize = 200;

/// Prune finished historical archives beyond the retention caps.
/// Running archives and the latest-copy log are never touched.
/// Returns warnings naming what was removed or could not be removed.
fn prune_import_log_history(home: &Path) -> Vec<String> {
    let dir = import_log_history_dir(home);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut archives: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".log") || name.ends_with("_running.log") {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            Some((
                metadata.modified().unwrap_or(std::time::UNIX_EPOCH),
                metadata.len(),
                entry.path(),
            ))
        })
        .collect();
    archives.sort_by_key(|(modified, _, _)| *modified);
    let mut total: u64 = archives.iter().map(|(_, bytes, _)| bytes).sum();
    let mut warnings = Vec::new();
    while archives.len() > MAX_HISTORY_FILES || total > MAX_HISTORY_BYTES {
        let (_, bytes, path) = archives.remove(0);
        match std::fs::remove_file(&path) {
            Ok(()) => {
                total = total.saturating_sub(bytes);
                warnings.push(format!(
                    "Pruned old historical import log {} to keep the archive within {MAX_HISTORY_FILES} runs and {} MiB.",
                    path.display(),
                    MAX_HISTORY_BYTES / (1024 * 1024)
                ));
            }
            Err(error) => {
                warnings.push(format!(
                    "Could not prune old historical import log {}: {error}",
                    path.display()
                ));
                break;
            }
        }
    }
    warnings
}

/// The on-disk log, written live to both the permanent archive and the
/// latest-copy path. Every line is flushed as it arrives, so both
/// survive failure, cancellation and the app closing. A write failure
/// only loses that file copy; the in-app log keeps working.
pub(super) struct LogFile {
    files: Vec<std::fs::File>,
    written: u64,
    capped: bool,
    archive_path: Option<PathBuf>,
    archive_base: Option<String>,
    /// Structured per-option terminal results from this run
    /// (orchestrator section-result events), retained in memory.
    /// Failure marking reads these, never Imported/Failed log
    /// prose and never a log file: the latest-copy file may belong
    /// to the other game's concurrent import, the archive may have
    /// failed to open, and the file cap may have dropped lines.
    result_events: Vec<serde_json::Value>,
    /// First file write error, surfaced once instead of swallowed.
    write_error: Option<String>,
    /// This run owns the shared latest-copy log. Concurrent imports
    /// for the other game write only their own archive, so the
    /// latest copy never interleaves two runs.
    latest_claim: bool,
}

/// Single-writer claim for `<home>/atlas-import.log`.
static LATEST_LOG_CLAIMED: AtomicBool = AtomicBool::new(false);

impl Drop for LogFile {
    fn drop(&mut self) {
        if self.latest_claim {
            LATEST_LOG_CLAIMED.store(false, Ordering::Release);
        }
    }
}
impl LogFile {
    // Only caller is a unix-only test in setup.rs; gating wider
    // makes this dead code in Windows test builds (Clippy -D warnings).
    #[cfg(all(test, unix))]
    pub(super) fn open(path: &Path) -> (Self, Option<String>) {
        let opened = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::File::create(path));
        match opened {
            Ok(file) => (
                Self {
                    files: vec![file],
                    written: 0,
                    capped: false,
                    archive_path: None,
                    archive_base: None,
                    result_events: Vec::new(),
                    write_error: None,
                    latest_claim: false,
                },
                None,
            ),
            Err(error) => (
                Self {
                    files: Vec::new(),
                    written: 0,
                    capped: false,
                    archive_path: None,
                    archive_base: None,
                    result_events: Vec::new(),
                    write_error: None,
                    latest_claim: false,
                },
                Some(format!(
                    "Could not write the import log file {}: {error}",
                    path.display()
                )),
            ),
        }
    }

    pub(super) fn open_historical(
        home: &Path,
        game_id: &str,
        mode: &ImportMode,
    ) -> (Self, Vec<String>) {
        Self::open_historical_at(home, game_id, mode, chrono::Local::now())
    }

    fn open_historical_at(
        home: &Path,
        game_id: &str,
        mode: &ImportMode,
        started: chrono::DateTime<chrono::Local>,
    ) -> (Self, Vec<String>) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut warnings = Vec::new();
        warnings.extend(prune_import_log_history(home));
        let preserve_latest = match migrate_legacy_import_log(home) {
            Ok(_) => false,
            Err(warning) => {
                warnings.push(warning);
                true
            }
        };
        let base = format!(
            "{}_{}_{}_{}-{}",
            started.format("%Y-%m-%d_%H-%M-%S"),
            log_label(game_id),
            log_label(&mode.log_label()),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = import_log_history_dir(home);
        let mut files = Vec::new();
        let mut archive_path = None;
        let mut archive_base = None;
        match unique_archive_file(&dir, &base, "running") {
            Ok((path, file)) => {
                archive_base = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(|stem| stem.trim_end_matches("_running").to_owned());
                archive_path = Some(path);
                files.push(file);
            }
            Err(error) => warnings.push(format!(
                "Could not write the historical import log in {}: {error}",
                dir.display()
            )),
        }
        let latest_claim = !preserve_latest
            && LATEST_LOG_CLAIMED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok();
        if !preserve_latest && !latest_claim {
            warnings.push(
                "Another import is running; this run writes its historical log only, and atlas-import.log stays with the first import."
                    .into(),
            );
        }
        if latest_claim {
            let latest = import_log_path(home);
            match latest
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::File::create(&latest))
            {
                Ok(file) => files.push(file),
                Err(error) => warnings.push(format!(
                    "Could not write the latest import log {}: {error}",
                    latest.display()
                )),
            }
        }
        (
            Self {
                files,
                written: 0,
                capped: false,
                archive_path,
                archive_base,
                result_events: Vec::new(),
                write_error: None,
                latest_claim,
            },
            warnings,
        )
    }

    pub(super) fn archive_path(&self) -> Option<&Path> {
        self.archive_path.as_deref()
    }

    pub(super) fn archive_base(&self) -> Option<&str> {
        self.archive_base.as_deref()
    }

    /// Close the files and rename the archive from `running` to its
    /// final status, without ever replacing an existing archive.
    pub(super) fn finish(mut self, status: &str) -> (Option<PathBuf>, Option<String>) {
        self.files.clear();
        let write_error = self.write_error.take();
        let (archive, warning) = self.finish_archive(status);
        let warning = match (write_error, warning) {
            (Some(error), Some(warning)) => Some(format!("{error} {warning}")),
            (Some(error), None) => Some(error),
            (None, warning) => warning,
        };
        (archive, warning)
    }

    fn finish_archive(mut self, status: &str) -> (Option<PathBuf>, Option<String>) {
        if self.latest_claim {
            self.latest_claim = false;
            LATEST_LOG_CLAIMED.store(false, Ordering::Release);
        }
        let Some(path) = self.archive_path.take() else {
            return (None, None);
        };
        let Some(base) = self.archive_base.take() else {
            return (Some(path), None);
        };
        let dir = path.parent().unwrap_or(Path::new("."));
        for suffix in 0..10_000 {
            let stem = if suffix == 0 {
                base.clone()
            } else {
                format!("{base}-{suffix}")
            };
            let target = dir.join(format!("{stem}_{}.log", log_label(status)));
            if target == path {
                return (Some(path), None);
            }
            if target.exists() {
                continue;
            }
            match std::fs::hard_link(&path, &target).and_then(|()| std::fs::remove_file(&path)) {
                Ok(()) => return (Some(target), None),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return (
                        Some(path.clone()),
                        Some(format!(
                            "Could not label the historical import log {} as {status}: {error}",
                            path.display()
                        )),
                    );
                }
            }
        }
        (
            Some(path.clone()),
            Some(format!(
                "Could not label the historical import log {} as {status}: no unique name",
                path.display()
            )),
        )
    }

    #[cfg(all(test, unix))]
    pub(super) fn disabled() -> Self {
        Self {
            files: Vec::new(),
            written: 0,
            capped: false,
            archive_path: None,
            archive_base: None,
            latest_claim: false,
            result_events: Vec::new(),
            write_error: None,
        }
    }
    fn record_result_event(&mut self, event: &serde_json::Value) {
        if self.result_events.len() < MAX_RESULT_EVENTS {
            self.result_events.push(event.clone());
        }
    }

    fn write_line(&mut self, line: &str) {
        if self.capped {
            return;
        }
        let bytes = line.len() as u64 + 1;
        if self.written.saturating_add(bytes) > MAX_LOG_FILE_BYTES {
            self.capped = true;
            let mut write_error = None;
            for file in &mut self.files {
                if let Err(error) = writeln!(
                    file,
                    "[Atlas: import log file capped at {} MiB; further lines are shown in the app only]",
                    MAX_LOG_FILE_BYTES / (1024 * 1024)
                )
                .and_then(|()| file.flush())
                {
                    write_error.get_or_insert(error);
                }
            }
            if let Some(error) = write_error {
                self.note_write_error(&error);
            }
            return;
        }
        let mut write_error = None;
        for file in &mut self.files {
            if let Err(error) = writeln!(file, "{line}").and_then(|()| file.flush()) {
                write_error.get_or_insert(error);
            }
        }
        if let Some(error) = write_error {
            self.note_write_error(&error);
        }
        self.written += bytes;
    }

    fn note_write_error(&mut self, error: &std::io::Error) {
        if self.write_error.is_none() {
            self.write_error = Some(format!(
                "Could not write the import log file: {error}. The in-app log and failed-import state are unaffected."
            ));
        }
    }

    pub(super) fn result_events(&self) -> &[serde_json::Value] {
        &self.result_events
    }

    pub(super) fn take_write_error(&mut self) -> Option<String> {
        self.write_error.take()
    }
}

/// One log line to both destinations: file first, so a line visible in
/// the UI is already on disk if the app dies.
fn send_log(tx: &mpsc::SyncSender<Message>, log: &mut LogFile, line: String) {
    log.write_line(&line);
    if let Some(error) = log.take_write_error() {
        let _ = tx.try_send(Message::Log(error));
    }
    // Bounded UI channel: if the UI stalls or the user switches games
    // repeatedly, droppable log/progress updates cannot accumulate
    // without limit. The complete log remains on disk; Started,
    // Warning and Finished use blocking sends so state transitions
    // are not lost.
    let _ = tx.try_send(Message::Log(line));
}
pub(super) struct QueuedImport {
    pub(super) options: ImportOptions,
    pub(super) sender: mpsc::SyncSender<Message>,
    pub(super) context: egui::Context,
    pub(super) cancelled: Arc<AtomicBool>,
}
// Imports for different games may run at the same time: staging,
// caches, data and failure state are per game, shared tools setup is
// lock-guarded, and the latest-copy log has a single writer. Jobs for
// the same game stay serial FIFO, because they share that game's
// scratch, cache and dataset. Each import already parallelises its
// own stages, so concurrent games contend for CPU, memory and disk
// rather than finishing sooner in total.
/// Queue bounds: at most this many jobs waiting per game lane and
/// in the dispatcher. Imports are long; an unbounded queue only
/// accumulates stale requests, log state and memory.
pub(super) const MAX_QUEUED_PER_LANE: usize = 4;
const MAX_QUEUED_TOTAL: usize = 8;

pub(super) fn import_queue() -> &'static mpsc::SyncSender<QueuedImport> {
    static QUEUE: OnceLock<mpsc::SyncSender<QueuedImport>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::sync_channel::<QueuedImport>(MAX_QUEUED_TOTAL);
        thread::spawn(move || {
            let mut lanes: std::collections::HashMap<
                &'static str,
                mpsc::SyncSender<QueuedImport>,
            > = std::collections::HashMap::new();
            while let Ok(job) = receiver.recv() {
                let lane = lanes.entry(job.options.game_id).or_insert_with(|| {
                    let (lane_sender, lane_receiver) =
                        mpsc::sync_channel::<QueuedImport>(MAX_QUEUED_PER_LANE);
                    thread::spawn(move || {
                        while let Ok(job) = lane_receiver.recv() {
                            run_queued_import(job);
                        }
                    });
                    lane_sender
                });
                if let Err(error) = lane.try_send(job) {
                    // Lane full (or gone): finish the job with a
                    // clear error instead of blocking the dispatcher
                    // or silently dropping it.
                    let job = match error {
                        mpsc::TrySendError::Full(job)
                        | mpsc::TrySendError::Disconnected(job) => job,
                    };
                    let _ = job.sender.send(Message::Finished(Err(
                        ImportFailureSummary::from(format!(
                            "Import queue for {} is full ({MAX_QUEUED_PER_LANE} waiting). Wait for queued imports to finish, then start this one again.",
                            job.options.game_id
                        )),
                    )));
                    job.context.request_repaint();
                }
            }
        });
        sender
    })
}

/// Per-game dataset lock: queued imports hold it for the whole
/// job, and Data Manager deletes take the same lock, so a delete
/// can never run against a dataset/scratch an import is using
/// (the UI busy check alone is check-then-act). In-process only:
/// a second Atlas process is not serialised by this.
pub(crate) fn dataset_lock(game_id: &'static str) -> std::sync::MutexGuard<'static, ()> {
    type DatasetLocks =
        std::sync::Mutex<std::collections::HashMap<&'static str, Arc<std::sync::Mutex<()>>>>;
    static LOCKS: OnceLock<DatasetLocks> = OnceLock::new();
    let lock = {
        let mut locks = LOCKS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        locks
            .entry(game_id)
            .or_insert_with(|| std::sync::Arc::new(std::sync::Mutex::new(())))
            .clone()
    };
    // Leak one Arc per game (at most two) so the guard can be
    // 'static without a self-referential struct.
    let lock: &'static std::sync::Mutex<()> = Box::leak(Box::new(lock));
    lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn run_queued_import_inner(job: QueuedImport) -> Result<(), ImportFailureSummary> {
    let _dataset_guard = dataset_lock(job.options.game_id);
    if job.cancelled.load(Ordering::Acquire) {
        // Still leave a log file for this attempt at the
        // advertised path instead of a stale previous import.
        let (mut log, warnings) =
            LogFile::open_historical(&job.options.home, job.options.game_id, &job.options.mode);
        for warning in warnings {
            let _ = job.sender.try_send(Message::Log(warning));
        }
        if let (Some(archive), Some(base)) = (
            log.archive_path().map(Path::to_owned),
            log.archive_base().map(str::to_owned),
        ) {
            send_log(
                &job.sender,
                &mut log,
                format!(
                    "[00:00:00] ATLAS_IMPORT_LOG_ARCHIVE base={} game={} mode={}",
                    base,
                    job.options.game_id,
                    job.options.mode.log_label()
                ),
            );
            send_log(
                &job.sender,
                &mut log,
                format!("[00:00:00] Historical import log: {}", archive.display()),
            );
        }
        send_log(
            &job.sender,
            &mut log,
            "[00:00:00] Import cancelled while queued.".into(),
        );
        let (archive, warning) = log.finish("cancelled");
        if let Some(archive) = archive {
            let _ = job.sender.try_send(Message::Log(format!(
                "[00:00:00] Historical import log: {}",
                archive.display()
            )));
        }
        if let Some(warning) = warning {
            let _ = job.sender.try_send(Message::Log(warning));
        }
        Err("Queued import cancelled.".into())
    } else {
        let _ = job.sender.send(Message::Started);
        job.context.request_repaint();
        let _active = ActiveJobGuard::new();
        run_import(job.options, &job.sender, &job.cancelled)
    }
}
// Forward worker progress and cancellation without blocking the UI thread.
/// Route script telemetry separately: it must never become user-facing log text.
pub(super) fn send_script_progress(
    event: &serde_json::Value,
    tx: &mpsc::SyncSender<Message>,
) -> bool {
    if event.get("event").and_then(serde_json::Value::as_str) != Some("script-progress") {
        return false;
    }
    if let Some(fraction) = event
        .get("script_progress")
        .or_else(|| event.get("progress"))
        .and_then(|value| value.as_f64())
        .filter(|value| value.is_finite())
    {
        let _ = tx.try_send(Message::Progress(fraction as f32));
    }
    let _ = tx.try_send(Message::Scripts(event.clone()));
    true
}

pub(super) fn read_lines_lossy<R: Read + Send + 'static>(reader: R) -> mpsc::Receiver<String> {
    // Bounded queue: a flooding helper back-pressures on its pipe
    // instead of growing Atlas memory through the channel.
    let (tx, rx) = mpsc::sync_channel(1024);
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        let mut line: Vec<u8> = Vec::new();
        let mut truncated = false;
        loop {
            let chunk = match reader.fill_buf() {
                Ok([]) | Err(_) => break,
                Ok(chunk) => chunk,
            };
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(chunk.len(), |index| index + 1);
            let content = &chunk[..newline.unwrap_or(take)];
            if line.len() < MAX_HELPER_LINE_BYTES {
                let keep = content.len().min(MAX_HELPER_LINE_BYTES - line.len());
                line.extend_from_slice(&content[..keep]);
                truncated |= keep < content.len();
            } else if !content.is_empty() {
                truncated = true;
            }
            reader.consume(take);
            if newline.is_some() {
                while matches!(line.last(), Some(b'\r')) {
                    line.pop();
                }
                let mut text = String::from_utf8_lossy(&line).into_owned();
                if truncated {
                    text.push_str(" [Atlas: line truncated]");
                }
                line.clear();
                truncated = false;
                // Invalid UTF-8 must not stop pipe draining: a child
                // blocked on a full pipe would hang the import queue.
                if tx.send(text).is_err() {
                    break;
                }
            }
        }
        if !line.is_empty() || truncated {
            let mut text = String::from_utf8_lossy(&line).into_owned();
            if truncated {
                text.push_str(" [Atlas: line truncated]");
            }
            let _ = tx.send(text);
        }
    });
    rx
}

/// Bound retained events at [`MAX_RETAINED_EVENTS`] in all cases:
/// the first `ready` event is kept (bootstrap validation reads it),
/// later `ready` events are not retained, and other events evict
/// the oldest non-ready event. A helper flooding `ready` events
/// cannot grow retention without limit.
fn retain_event(events: &mut VecDeque<serde_json::Value>, event: serde_json::Value) {
    let is_ready = event.get("event").and_then(|v| v.as_str()) == Some("ready");
    if is_ready
        && events
            .iter()
            .any(|retained| retained.get("event").and_then(|v| v.as_str()) == Some("ready"))
    {
        return;
    }
    if events.len() >= MAX_RETAINED_EVENTS {
        match events
            .iter()
            .position(|retained| retained.get("event").and_then(|v| v.as_str()) != Some("ready"))
        {
            Some(index) => {
                events.remove(index);
            }
            None => {
                events.pop_front();
            }
        }
    }
    events.push_back(event);
}

fn forward_line(
    line: String,
    tx: &mpsc::SyncSender<Message>,
    events: &mut VecDeque<serde_json::Value>,
    started: std::time::Instant,
    log: &mut LogFile,
    verbose: bool,
) {
    if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) {
        if send_script_progress(&event, tx) {
            if verbose {
                // Compact text, never the raw JSON: the setup
                // log view intercepts script-progress JSON lines
                // as telemetry and would drop them.
                let progress = event
                    .get("script_progress")
                    .or_else(|| event.get("progress"))
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0);
                let current = event
                    .get("current_step")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let steps = event
                    .get("steps")
                    .and_then(serde_json::Value::as_array)
                    .map(|steps| {
                        steps
                            .iter()
                            .map(|step| {
                                format!(
                                    "{}={}",
                                    step.get("id")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("?"),
                                    step.get("state")
                                        .and_then(serde_json::Value::as_str)
                                        .unwrap_or("?")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default();
                send_log(
                    tx,
                    log,
                    format!(
                        "{} [verbose] script-progress progress={progress:.3} current={current} steps: {steps}",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
            }
            return;
        }
        // Typed orchestrator events: job-plan, section-result,
        // section-complete, section-failed, job-result, error,
        // complete. The message is the log line; error detail
        // follows it in the log. Structured terminal results are
        // retained for failure marking, prose never is.
        let kind = event.get("event").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "section-result" {
            log.record_result_event(&event);
        }
        let message = match kind {
            "job-plan" if verbose && event.get("message").is_some() => event
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or(&line)
                .to_owned(),
            "job-plan" => {
                let sections = event["sections"].as_array().map_or(0, Vec::len);
                let artifacts = event["artifacts"].as_array().map_or(0, Vec::len);
                let scripts = event["scripts"].as_array().map_or(0, Vec::len);
                format!(
                    "Import plan: {sections} sections, {artifacts} map artifacts, {scripts} scripts."
                )
            }
            _ => event
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or(&line)
                .to_owned(),
        };
        send_log(
            tx,
            log,
            format!(
                "{} {message}",
                crate::format::elapsed_clock(started.elapsed())
            ),
        );
        if verbose
            && (kind.starts_with("node-")
                || kind == "script-complete"
                || event.get("node").is_some())
        {
            let node = event
                .get("node")
                .or_else(|| event.get("script"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let status = event
                .get("status")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let seconds = event
                .get("seconds")
                .and_then(serde_json::Value::as_f64)
                .map(|seconds| format!(" seconds={seconds:.1}"))
                .unwrap_or_default();
            send_log(
                tx,
                log,
                format!(
                    "{} [verbose] {kind} node={node} status={status}{seconds}",
                    crate::format::elapsed_clock(started.elapsed())
                ),
            );
        }
        if kind == "error"
            && let Some(detail) = event.get("detail").and_then(|v| v.as_str())
            && !detail.trim().is_empty()
        {
            for detail_line in detail.lines() {
                send_log(
                    tx,
                    log,
                    format!(
                        "{} {detail_line}",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
            }
        }
        if let Some(progress) = event
            .get("progress")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
        {
            let _ = tx.try_send(Message::Progress(progress as f32));
        } else if event
            .get("progress")
            .is_some_and(serde_json::Value::is_null)
        {
            let _ = tx.try_send(Message::ProgressUnknown);
        }
        if kind != "job-result" {
            retain_event(events, event);
        }
    } else {
        send_log(
            tx,
            log,
            format!("{} {line}", crate::format::elapsed_clock(started.elapsed())),
        );
    }
}

const MAX_FORCE_ATTEMPTS: usize = 5;

fn force_due(attempts: usize, last_force: Option<std::time::Instant>) -> bool {
    attempts < MAX_FORCE_ATTEMPTS
        && last_force.is_none_or(|last| last.elapsed() >= std::time::Duration::from_secs(2))
}

pub(super) struct CommandFailure {
    message: ImportFailureSummary,
    events: Vec<serde_json::Value>,
    transient_startup: bool,
}

pub(super) fn run_command(
    command: &mut Command,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
    verbose: bool,
) -> Result<Vec<serde_json::Value>, ImportFailureSummary> {
    run_command_detailed(command, tx, cancelled, started, log, verbose)
        .map_err(|failure| failure.message)
}

fn run_command_detailed(
    command: &mut Command,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
    verbose: bool,
) -> Result<Vec<serde_json::Value>, Box<CommandFailure>> {
    for attempt in 1..=4 {
        match run_command_once(command, tx, cancelled, started, log, verbose) {
            Err(failure) if attempt < 4 && failure.transient_startup => {
                send_log(
                    tx,
                    log,
                    format!(
                        "{} [Atlas: helper died during Windows startup; retrying ({}/4)]",
                        crate::format::elapsed_clock(started.elapsed()),
                        attempt + 1
                    ),
                );
                std::thread::sleep(std::time::Duration::from_millis(500 << (attempt - 1)));
            }
            result => return result,
        }
    }
    unreachable!()
}

fn run_command_once(
    command: &mut Command,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
    verbose: bool,
) -> Result<Vec<serde_json::Value>, Box<CommandFailure>> {
    let attempt_started = std::time::Instant::now();
    // Python's Windows locale can be cp1252. Every worker and its children
    // must agree with Rust's UTF-8 JSON/log readers.
    command
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    crate::process::isolate(command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            Box::new(CommandFailure {
                message: ImportFailureSummary::from(format!(
                    "Could not start extraction tool: {e}. Check the Python/tool locations."
                )),
                events: Vec::new(),
                transient_startup: crate::process::is_transient_windows_spawn_error(&e),
            })
        })?;
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        crate::process::terminate_and_reap(&mut child, std::time::Duration::from_secs(2));
        return Err(Box::new(CommandFailure {
            message: "Missing helper output pipe".into(),
            events: Vec::new(),
            transient_startup: false,
        }));
    };
    let errors_rx = read_lines_lossy(stderr);
    let lines_rx = read_lines_lossy(stdout);
    let mut events: VecDeque<serde_json::Value> = VecDeque::new();
    let mut errors: VecDeque<String> = VecDeque::new();
    let mut output_bytes = 0usize;
    let mut output_capped = false;
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut cancel_since: Option<std::time::Instant> = None;
    let mut terminate_sent = false;
    let mut force_attempts = 0usize;
    let mut last_force: Option<std::time::Instant> = None;
    let mut force_exhausted_logged = false;
    // Inactivity deadline: the orchestrator emits progress at
    // least every 15 s while alive, so 30 minutes of silence means
    // a hung helper, not a slow import. Distinct from cancel.
    let mut last_activity = std::time::Instant::now();
    let mut timed_out = false;
    let status = loop {
        let mut progressed = false;
        while let Ok(line) = lines_rx.try_recv() {
            progressed = true;
            last_activity = std::time::Instant::now();
            output_bytes = output_bytes.saturating_add(line.len());
            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                forward_line(line, tx, &mut events, started, log, verbose);
            } else if !output_capped {
                output_capped = true;
                send_log(
                    tx,
                    log,
                    format!(
                        "{} [Atlas: helper output capped; further output is drained and dropped]",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
            }
        }
        while let Ok(line) = errors_rx.try_recv() {
            progressed = true;
            last_activity = std::time::Instant::now();
            output_bytes = output_bytes.saturating_add(line.len());
            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                if errors.len() >= MAX_RETAINED_ERRORS {
                    errors.pop_front();
                }
                errors.push_back(line);
            }
        }
        match child.try_wait() {
            Err(error) => {
                crate::process::terminate_and_reap(&mut child, std::time::Duration::from_secs(2));
                return Err(Box::new(CommandFailure {
                    message: error.to_string().into(),
                    events: events.into_iter().collect(),
                    transient_startup: false,
                }));
            }
            Ok(Some(status)) => {
                // Drain whatever the pipes still hold, without blocking on a
                // grandchild that inherited them.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while std::time::Instant::now() < deadline && (stdout_open || stderr_open) {
                    match lines_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                        Ok(line) => {
                            output_bytes = output_bytes.saturating_add(line.len());
                            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                                forward_line(line, tx, &mut events, started, log, verbose);
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => stdout_open = false,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    match errors_rx.try_recv() {
                        Ok(line) => {
                            output_bytes = output_bytes.saturating_add(line.len());
                            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                                if errors.len() >= MAX_RETAINED_ERRORS {
                                    errors.pop_front();
                                }
                                errors.push_back(line);
                            }
                        }
                        Err(mpsc::TryRecvError::Disconnected) => stderr_open = false,
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
                break status;
            }
            Ok(None) => {
                if !timed_out && last_activity.elapsed() > std::time::Duration::from_secs(1800) {
                    timed_out = true;
                    send_log(
                        tx,
                        log,
                        format!(
                            "{} [Atlas: import tool produced no output for 30 minutes; stopping it]",
                            crate::format::elapsed_clock(started.elapsed())
                        ),
                    );
                    crate::process::terminate_tree(&mut child, false);
                }
                if cancelled.load(Ordering::Acquire) {
                    let since = *cancel_since.get_or_insert_with(std::time::Instant::now);
                    // The cancel file gives tools a grace period to stop
                    // cleanly; after that, terminate the whole process
                    // tree, then force it, so the queue cannot hang and
                    // grandchildren cannot keep writing staging files.
                    if since.elapsed() > std::time::Duration::from_secs(20) {
                        // Bounded force retries: at most five,
                        // spaced out, instead of spawning a kill
                        // every poll for an unkillable helper. The
                        // wait itself continues; abandoning a live
                        // helper writing staging files is worse.
                        if force_due(force_attempts, last_force) {
                            force_attempts += 1;
                            last_force = Some(std::time::Instant::now());
                            crate::process::terminate_tree(&mut child, true);
                        } else if force_attempts >= MAX_FORCE_ATTEMPTS && !force_exhausted_logged {
                            force_exhausted_logged = true;
                            send_log(
                                tx,
                                log,
                                format!(
                                    "{} [Atlas: helper did not stop after {MAX_FORCE_ATTEMPTS} force attempts; still waiting for it to exit]",
                                    crate::format::elapsed_clock(started.elapsed())
                                ),
                            );
                        }
                    } else if since.elapsed() > std::time::Duration::from_secs(15)
                        && !terminate_sent
                    {
                        terminate_sent = true;
                        crate::process::terminate_tree(&mut child, false);
                    }
                }
                if !progressed {
                    thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    };
    for line in errors.iter().rev().take(20).rev() {
        send_log(
            tx,
            log,
            format!("{} {line}", crate::format::elapsed_clock(started.elapsed())),
        );
    }
    if timed_out {
        return Err(Box::new(CommandFailure {
            message:
                "Import tool produced no output for 30 minutes and was stopped. Reimport to retry."
                    .into(),
            events: events.into_iter().collect(),
            transient_startup: false,
        }));
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(Box::new(CommandFailure {
            message: "Import cancelled. The existing cache, if any, was retained.".into(),
            events: events.into_iter().collect(),
            transient_startup: false,
        }));
    }
    if !status.success() {
        // The orchestrator's typed error event carries every failed
        // section/artifact and its reason; surface that in the
        // banner instead of a generic exit-status line.
        let detailed = events
            .iter()
            .rev()
            .find(|event| event.get("event").and_then(|value| value.as_str()) == Some("error"))
            .and_then(ImportFailureSummary::from_event)
            .or_else(|| {
                events
                    .iter()
                    .rev()
                    .find(|event| {
                        event.get("event").and_then(|value| value.as_str()) == Some("error")
                    })
                    .and_then(|event| event.get("message").and_then(|value| value.as_str()))
                    .filter(|message| !message.trim().is_empty())
                    .map(ImportFailureSummary::from)
            });
        return Err(Box::new(CommandFailure {
            message: detailed.unwrap_or_else(|| {
                ImportFailureSummary::from(format!(
                    "Import tool stopped ({status}). {}",
                    errors
                        .back()
                        .map(String::as_str)
                        .unwrap_or("See the import log for details.")
                ))
            }),
            transient_startup: attempt_started.elapsed() <= std::time::Duration::from_secs(30)
                && events.is_empty()
                && crate::process::is_transient_windows_child_status(status),
            events: events.into_iter().collect(),
        }));
    }
    Ok(events.into_iter().collect())
}
pub(super) fn run_import(
    options: ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
) -> Result<(), ImportFailureSummary> {
    let started = std::time::Instant::now();
    let started_local = chrono::Local::now();
    let (mut log, warnings) =
        LogFile::open_historical_at(&options.home, options.game_id, &options.mode, started_local);
    for warning in warnings {
        let _ = tx.try_send(Message::Log(format!(
            "{} {warning}",
            crate::format::elapsed_clock(started.elapsed())
        )));
    }
    if let (Some(archive), Some(base)) = (
        log.archive_path().map(Path::to_owned),
        log.archive_base().map(str::to_owned),
    ) {
        send_log(
            tx,
            &mut log,
            format!(
                "{} ATLAS_IMPORT_LOG_ARCHIVE base={} game={} mode={} started_local={}",
                crate::format::elapsed_clock(started.elapsed()),
                base,
                options.game_id,
                options.mode.log_label(),
                started_local.to_rfc3339()
            ),
        );
        send_log(
            tx,
            &mut log,
            format!(
                "{} Historical import log: {}",
                crate::format::elapsed_clock(started.elapsed()),
                archive.display()
            ),
        );
    }
    send_log(
        tx,
        &mut log,
        format!(
            "{} Latest import log: {}",
            crate::format::elapsed_clock(started.elapsed()),
            options.log_file.display()
        ),
    );
    let attempted = attempted_option_keys(&options);
    // Flat legacy datasets keep failure state inside the root, not
    // in its parent.
    let state_dir = crate::import_failures::state_dir_for_data(&options.data);
    let deleting =
        matches!(&options.mode, ImportMode::Profile(request) if request.action == "delete");
    let result = run_import_inner(options, tx, cancelled, started, &mut log);
    // Failure marking reads this job's own structured terminal
    // results: never log prose, never the latest-copy log (which
    // may belong to the other game's concurrent import) and never
    // an archive that may have failed to open or hit the file cap.
    update_import_failures(
        &state_dir,
        &attempted,
        log.result_events(),
        &result,
        deleting,
        cancelled.load(Ordering::Acquire),
    );
    // The file must say how the import ended even when the failure came
    // from the runner itself, not a tool's own log lines.
    let (outcome, status) = match &result {
        Ok(()) => ("Import finished.".to_owned(), "complete"),
        Err(error)
            if cancelled.load(Ordering::Acquire)
                || error.message.to_lowercase().contains("cancel") =>
        {
            (format!("Import stopped: {error}"), "cancelled")
        }
        Err(error) => (format!("Import stopped: {error}"), "failed"),
    };
    send_log(
        tx,
        &mut log,
        format!(
            "{} {outcome}",
            crate::format::elapsed_clock(started.elapsed())
        ),
    );
    let (archive, warning) = log.finish(status);
    if let Some(archive) = archive {
        let _ = tx.try_send(Message::Log(format!(
            "{} Historical import log saved: {}",
            crate::format::elapsed_clock(started.elapsed()),
            archive.display()
        )));
    }
    if let Some(warning) = warning {
        let _ = tx.try_send(Message::Log(format!(
            "{} {warning}",
            crate::format::elapsed_clock(started.elapsed())
        )));
    }
    result
}

/// One job's orchestrator selection: action, exact sections,
/// checkbox ids, optional Basic preset/cards, and artifacts.
struct PlanSelection {
    action: &'static str,
    sections: Vec<String>,
    /// Exact intermediate ids (Debug Import Menu only; ordinary
    /// imports pull intermediates in through their sections and
    /// artifacts).
    intermediates: Vec<String>,
    checkboxes: Vec<String>,
    basic: Option<(String, std::collections::BTreeMap<String, bool>)>,
    artifacts: Vec<atlas_core::map_artifacts::ArtifactRef>,
    exact_artifacts: bool,
}

fn plan_selection(options: &ImportOptions) -> PlanSelection {
    use atlas_core::map_artifacts::ArtifactKind;
    let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
    let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
    // Profile/Section jobs plan prerequisites and dependent
    // regeneration from verified statuses and pass that exact
    // artifact set to the orchestrator.
    let planned_artifacts =
        |requested: &[atlas_core::map_artifacts::ArtifactRef], action: &str, regenerate: bool| {
            if action == "delete" {
                atlas_core::map_artifacts::plan_delete(requested, &statuses).requested
            } else {
                // Dependent mappings regenerate; Mesh Depth only when
                // it was explicitly requested.
                atlas_core::map_artifacts::plan_import(requested, &statuses, regenerate)
                    .artifacts()
                    .into_iter()
                    .filter(|artifact| {
                        artifact.kind != atlas_core::map_artifacts::ArtifactKind::MeshDepth
                            || requested.contains(artifact)
                    })
                    .collect()
            }
        };
    match &options.mode {
        ImportMode::Full => {
            if let Some(basic) = &options.basic {
                return PlanSelection {
                    action: "import",
                    sections: Vec::new(),
                    intermediates: Vec::new(),
                    checkboxes: Vec::new(),
                    basic: Some(basic.clone()),
                    artifacts: Vec::new(),
                    exact_artifacts: false,
                };
            }
            let mut artifacts = options.selection.artifacts();
            // Mesh Depth only when explicitly selected/opted in.
            if options.mesh_depth.is_some() {
                artifacts.extend(options.selection.mesh_depth_pairs());
            }
            PlanSelection {
                action: "import",
                sections: options.setup_sections.iter().cloned().collect(),
                intermediates: Vec::new(),
                checkboxes: Vec::new(),
                basic: None,
                artifacts,
                exact_artifacts: false,
            }
        }
        ImportMode::Encyclopedia => PlanSelection {
            action: "reimport",
            sections: Vec::new(),
            intermediates: Vec::new(),
            checkboxes: vec!["encyclopedia".into()],
            basic: None,
            artifacts: Vec::new(),
            exact_artifacts: false,
        },
        ImportMode::Crafting => PlanSelection {
            action: "reimport",
            sections: Vec::new(),
            intermediates: Vec::new(),
            checkboxes: vec!["crafting".into()],
            basic: None,
            artifacts: Vec::new(),
            exact_artifacts: false,
        },
        ImportMode::Events => PlanSelection {
            action: "reimport",
            sections: Vec::new(),
            intermediates: Vec::new(),
            checkboxes: vec!["events".into()],
            basic: None,
            artifacts: Vec::new(),
            exact_artifacts: false,
        },
        ImportMode::Sections(sections) => PlanSelection {
            action: "reimport",
            sections: sections.iter().cloned().collect(),
            intermediates: Vec::new(),
            checkboxes: Vec::new(),
            basic: None,
            artifacts: Vec::new(),
            exact_artifacts: false,
        },
        ImportMode::Section(key) => {
            let (sections, checkboxes, artifacts) = match key.as_str() {
                // All Import Data reimports the ordinary default
                // sections (never Unfinished) plus the artifacts
                // currently imported, so a seamless dataset stays
                // seamless; Mesh Depth only if already present.
                "all" => {
                    let artifacts: Vec<_> = statuses
                        .all()
                        .into_iter()
                        .filter(|status| status.present)
                        .map(|status| status.artifact.clone())
                        .collect();
                    (
                        crate::data_manager::default_setup_sections(game)
                            .into_iter()
                            .collect(),
                        Vec::new(),
                        artifacts,
                    )
                }
                "map" => (
                    crate::data_manager::member_section_keys(game, "map"),
                    Vec::new(),
                    crate::map_imports::section_artifacts(
                        key,
                        game,
                        &statuses,
                        options.terrain_full,
                        options.terrain_resolution,
                    ),
                ),
                "terrain" | "mesh3d" | "terrain-colours" => (
                    Vec::new(),
                    Vec::new(),
                    crate::map_imports::section_artifacts(
                        key,
                        game,
                        &statuses,
                        options.terrain_full,
                        options.terrain_resolution,
                    ),
                ),
                _ if crate::import_registry::checkbox(key).is_some() => {
                    (Vec::new(), vec![key.clone()], Vec::new())
                }
                _ => (vec![key.clone()], Vec::new(), Vec::new()),
            };
            let artifacts = if artifacts
                .iter()
                .any(|artifact| artifact.kind == ArtifactKind::MeshDepth)
            {
                artifacts
            } else {
                planned_artifacts(&artifacts, "import", true)
            };
            PlanSelection {
                action: "reimport",
                sections,
                intermediates: Vec::new(),
                checkboxes,
                basic: None,
                artifacts,
                exact_artifacts: true,
            }
        }
        ImportMode::Profile(request) => {
            let action = if request.action == "delete" {
                "delete"
            } else if request.action == "generate" {
                "import"
            } else {
                "reimport"
            };
            PlanSelection {
                action,
                sections: Vec::new(),
                intermediates: Vec::new(),
                checkboxes: Vec::new(),
                basic: None,
                artifacts: planned_artifacts(
                    &request.artifacts,
                    &request.action,
                    request.regenerate_dependents,
                ),
                exact_artifacts: true,
            }
        }
        ImportMode::DebugScript(script_id) => {
            // Exactly one script: a section script names its
            // section, an intermediate script names its
            // intermediate, and an artifact script names its
            // default artifact with no prerequisite or dependent
            // expansion. Reimport, so the named script always
            // runs even when its output is already current.
            let script = crate::import_registry::registry()
                .scripts
                .iter()
                .find(|script| &script.id == script_id);
            let (sections, intermediates, artifacts) = match script {
                Some(script) if script.kind == "section" => (
                    script.section.iter().cloned().collect(),
                    Vec::new(),
                    Vec::new(),
                ),
                Some(script) if script.kind == "intermediate" => (
                    Vec::new(),
                    script.intermediate.iter().cloned().collect(),
                    Vec::new(),
                ),
                Some(_) => (
                    Vec::new(),
                    Vec::new(),
                    crate::debug_import_menu::default_artifact_ref(script_id)
                        .into_iter()
                        .collect(),
                ),
                None => (Vec::new(), Vec::new(), Vec::new()),
            };
            PlanSelection {
                action: "reimport",
                sections,
                intermediates,
                checkboxes: Vec::new(),
                basic: None,
                artifacts,
                exact_artifacts: true,
            }
        }
    }
}

fn artifact_selection(
    artifact: &atlas_core::map_artifacts::ArtifactRef,
) -> crate::import_registry::ArtifactSelection {
    use crate::import_registry::ArtifactSelection;
    use atlas_core::map_artifacts::ArtifactKind;
    match artifact.kind {
        ArtifactKind::Grid => ArtifactSelection::new("grids", &artifact.id),
        ArtifactKind::Mesh => ArtifactSelection::new("mesh", &artifact.id),
        ArtifactKind::Palette => ArtifactSelection::new("palette", "palette"),
        ArtifactKind::Mapping => ArtifactSelection::new("mapping", &artifact.id),
        // A missing grid stays missing so selection expansion
        // fails with a clear "requires a Terrain Grid" error,
        // never a "none" grid id reaching a path or failure key.
        ArtifactKind::MeshDepth => crate::import_registry::ArtifactSelection {
            kind: "mesh-depth".into(),
            id: artifact.id.clone(),
            grid_id: artifact.grid_id.clone(),
        },
    }
}

/// The exact plan JSON written for the orchestrator.
fn plan_json(
    options: &ImportOptions,
    selection: &PlanSelection,
    tool_config: Option<&Path>,
    job_elapsed_seconds: f64,
) -> serde_json::Value {
    let mut tools = serde_json::json!({
        "atlas_executable": std::env::current_exe()
            .map(|path| crate::common::normalize_windows_path(&path).display().to_string())
            .unwrap_or_default(),
    });
    if let Some(config) = tool_config {
        tools["tool_config"] = serde_json::json!(crate::common::normalize_windows_path(config));
    }
    if !options.assetstudio.trim().is_empty() {
        tools["assetstudio"] = serde_json::json!(crate::common::normalize_windows_path_str(
            &options.assetstudio
        ));
    }
    if !options.dotnet.trim().is_empty() {
        tools["dotnet"] =
            serde_json::json!(crate::common::normalize_windows_path_str(&options.dotnet));
    }
    let mut plan = serde_json::json!({
        "action": selection.action,
        "game_id": options.game_id,
        "game": crate::common::normalize_windows_path(&options.game),
        "output": crate::common::normalize_windows_path(&options.data),
        "scratch": crate::common::normalize_windows_path(&options.scratch),
        "cancel_file": crate::common::normalize_windows_path(&options.cancel_file),
        "failure_file": crate::common::normalize_windows_path(&crate::import_failures::path_for_data(&options.data)),
        "tools": tools,
        "sections": selection.sections,
        "intermediates": selection.intermediates,
        "checkboxes": selection.checkboxes,
        // Debug script imports log verbosely; the per-script
        // status file is always named so every import updates it.
        "verbose": options.mode.verbose(),
        "script_status_file": crate::common::normalize_windows_path(
            &crate::debug_import_menu::status_file_for_data(&options.data)
        ),
        "artifacts": selection
            .artifacts
            .iter()
            .map(artifact_selection)
            .collect::<Vec<_>>(),
        "exact_artifacts": selection.exact_artifacts,
        // One job clock: bootstrap time already spent is part of
        // elapsed progress when the orchestrator starts.
        "job_elapsed_seconds": job_elapsed_seconds.max(0.0),
    });
    if let Some((preset, cards)) = &selection.basic {
        plan["basic_preset"] = serde_json::json!(preset);
        plan["basic_cards"] = serde_json::json!(cards);
    }
    if let Some(mesh_depth) = options.mesh_depth {
        plan["mesh_depth"] = serde_json::json!({
            "resolution": mesh_depth.resolution,
            "memory_mb": mesh_depth.memory_mb,
        });
    }
    plan
}

fn attempted_option_keys(options: &ImportOptions) -> Vec<String> {
    let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
    let selection = plan_selection(options);
    let artifacts: Vec<_> = selection.artifacts.iter().map(artifact_selection).collect();
    let (preset, cards) = match &selection.basic {
        Some((preset, cards)) => (Some(preset.as_str()), cards.clone()),
        None => (None, Default::default()),
    };
    let expanded = crate::import_registry::expand_selection(
        game,
        &selection.sections,
        &selection.checkboxes,
        preset,
        &cards,
        &artifacts,
        selection.exact_artifacts,
    );
    let mut keys: Vec<String> =
        match expanded {
            Ok((sections, artifacts)) => {
                let mut keys = sections;
                keys.extend(artifacts.iter().map(|artifact| {
                    crate::import_failures::normalize_key(&artifact.failure_key())
                }));
                keys
            }
            Err(_) => selection.sections.clone(),
        };
    if let ImportMode::Section(key) = &options.mode {
        keys.push(key.clone());
    }
    keys.sort();
    keys.dedup();
    keys
}

/// One structured terminal result for an attempted option.
/// Only `published` is success evidence: `staged` work that was
/// later `discarded`, and `cancelled` work, neither clear nor
/// create a failure record. `failed`, `dependency-failed` and
/// `unschedulable` are failures with their structured message.
#[derive(Debug, PartialEq)]
enum OptionOutcome {
    Published,
    Failed(String),
    Neutral,
}

fn option_results(
    events: &[serde_json::Value],
    attempted: &[String],
) -> Vec<(String, OptionOutcome)> {
    let mut results = Vec::new();
    for event in events {
        if event.get("event").and_then(|v| v.as_str()) != Some("section-result") {
            continue;
        }
        let Some(key) = event.get("key").and_then(|v| v.as_str()) else {
            continue;
        };
        let key = crate::import_failures::normalize_key(key);
        if !attempted.iter().any(|attempted_key| attempted_key == &key) {
            continue;
        }
        let message = event
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("Failed Import")
            .to_owned();
        let outcome = match event.get("status").and_then(|v| v.as_str()) {
            Some("published") => OptionOutcome::Published,
            Some("failed" | "dependency-failed" | "unschedulable") => {
                OptionOutcome::Failed(message)
            }
            Some("staged" | "discarded" | "cancelled") => OptionOutcome::Neutral,
            _ => continue,
        };
        results.push((key, outcome));
    }
    results
}

fn update_import_failures(
    state_dir: &Path,
    attempted: &[String],
    events: &[serde_json::Value],
    result: &Result<(), ImportFailureSummary>,
    deleting: bool,
    cancelled: bool,
) {
    if deleting {
        if result.is_ok()
            && let Err(error) = crate::import_failures::clear(state_dir, attempted.iter().cloned())
        {
            crate::persistence::notice(error);
        }
        return;
    }
    // Last structured result per option wins, so a staged result
    // superseded by published clears, and one superseded by
    // discarded does neither. Clearing requires published
    // evidence from this job: an overall success with no result
    // for an option (skipped, never reached, or a helper that
    // emitted nothing) keeps its previous state instead of
    // presenting it as proven. A partial import publishes some
    // sections and fails others; only genuinely failed options
    // are marked, and published sections clear even when the
    // overall import failed. Cancelled options are never marked.
    let mut last: std::collections::BTreeMap<String, OptionOutcome> = Default::default();
    for (key, outcome) in option_results(events, attempted) {
        last.insert(key, outcome);
    }
    let mut failed: Vec<(String, String)> = last
        .iter()
        .filter_map(|(key, outcome)| match outcome {
            OptionOutcome::Failed(message) => Some((key.clone(), message.clone())),
            _ => None,
        })
        .collect();
    let succeeded: Vec<String> = last
        .iter()
        .filter(|(_, outcome)| **outcome == OptionOutcome::Published)
        .map(|(key, _)| key.clone())
        .collect();
    if result.is_err()
        && !cancelled
        && failed.is_empty()
        && attempted.len() == 1
        && !last.contains_key(&attempted[0])
    {
        // Single-option job that failed before the orchestrator
        // could emit a structured result (bootstrap, missing
        // resources).
        failed = vec![(
            attempted[0].clone(),
            result
                .as_ref()
                .err()
                .map(|summary| summary.message.clone())
                .unwrap_or_else(|| "Failed Import".to_owned()),
        )];
    }
    for (key, message) in &failed {
        if let Err(error) = crate::import_failures::mark(state_dir, key, message) {
            crate::persistence::notice(error);
        }
    }
    if let Err(error) = crate::import_failures::clear(state_dir, succeeded) {
        crate::persistence::notice(error);
    }
}

const MAX_BOOTSTRAP_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_BOOTSTRAP_PATH_CHARS: usize = 4096;

fn bootstrap_path(value: &serde_json::Value, field: &str) -> Result<Option<String>, String> {
    match value.get(field) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(path))
            if path.chars().count() <= MAX_BOOTSTRAP_PATH_CHARS && !path.contains('\0') =>
        {
            Ok(Some(path.clone()))
        }
        Some(_) => Err(format!("Tool setup returned an invalid {field} path.")),
    }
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

fn python_options(
    options: &ImportOptions,
    cancelled: &Arc<AtomicBool>,
) -> crate::python_setup::Options {
    crate::python_setup::Options {
        resources: options.root.clone(),
        tools: options.home.join("tools"),
        configured: options.python.clone(),
        permit_download: options.download,
        acquire: true,
        cancel_file: Some(options.cancel_file.clone()),
        cancelled: Some(cancelled.clone()),
    }
}

fn resolve_python_for_import(
    options: &ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
    force_private: bool,
) -> Result<crate::python_setup::Selected, String> {
    let mut last_stage = String::new();
    let mut progress = |stage: &str, fraction: Option<f64>| {
        if stage != last_stage {
            last_stage = stage.to_owned();
            send_log(
                tx,
                log,
                format!(
                    "{} {stage}",
                    crate::format::elapsed_clock(started.elapsed())
                ),
            );
        }
        match fraction {
            Some(fraction) => {
                let _ = tx.try_send(Message::Progress(fraction.clamp(0.0, 1.0) as f32));
            }
            None => {
                let _ = tx.try_send(Message::ProgressUnknown);
            }
        }
    };
    let setup_options = python_options(options, cancelled);
    let selected = if force_private {
        crate::python_setup::force_private(&setup_options, &mut progress)
    } else {
        crate::python_setup::resolve(&setup_options, &mut progress)
    }?;
    for note in &selected.notes {
        send_log(
            tx,
            log,
            format!("{} {note}", crate::format::elapsed_clock(started.elapsed())),
        );
    }
    send_log(
        tx,
        log,
        format!(
            "{} Using {} Python {}.{}.{} ({}) at {}",
            crate::format::elapsed_clock(started.elapsed()),
            selected.source.as_str(),
            selected.version.0,
            selected.version.1,
            selected.version.2,
            selected.architecture,
            selected.executable.display()
        ),
    );
    Ok(selected)
}

/// The app-private environment bootstrap creates at
/// `<tools>/python-env`. On Unix its `bin/python` is normally a
/// symlink to the base system interpreter, so canonicalising the
/// interpreter would erase the very location that makes it Atlas's
/// environment (and executing the canonical target directly would
/// lose the venv's packages). Trust therefore comes from the exact
/// link location: resolve only the parent directory, require it to
/// be the canonical venv `bin`/`Scripts` directory, require a real
/// `pyvenv.cfg`, and require the final target to be a regular
/// executable. A symlink elsewhere under tools gets no exception.
fn app_private_venv_python(path: &Path, tools: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(file_name) = path.file_name() else {
        return false;
    };
    let Ok(parent) = parent.canonicalize() else {
        return false;
    };
    let located = parent.join(file_name);
    let venv = tools.join("python-env");
    if located != venv.join("bin/python") && located != venv.join("Scripts/python.exe") {
        return false;
    }
    let marker = venv.join("pyvenv.cfg");
    std::fs::symlink_metadata(&marker)
        .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
        && executable_regular_file(path)
}

/// Validate bootstrap's ready event before Atlas executes the Python
/// it names or hands its config to the importer. The config must be a
/// small, real file under the Atlas tools directory; the interpreter
/// must be the selected interpreter, live under the Atlas
/// tools/resource roots, or be the exact app-private
/// venv interpreter described above. Other tool paths must at least
/// exist with the expected kind: system dotnet, checkout SchemaProbe
/// and rasterizers, and data-tools AssetStudio/TerrainProbe are all
/// legitimate source-build locations.
pub(super) fn validate_bootstrap_ready(
    ready: &serde_json::Value,
    home: &Path,
    root: &Path,
    configured_python: &str,
) -> Result<(PathBuf, String), String> {
    let config =
        bootstrap_path(ready, "config_path")?.ok_or("Tool setup did not return config_path")?;
    let config_path = PathBuf::from(&config);
    let metadata = std::fs::symlink_metadata(&config_path)
        .map_err(|error| format!("Tool setup config is unavailable: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err("Tool setup config is not a regular file.".into());
    }
    if metadata.len() > MAX_BOOTSTRAP_CONFIG_BYTES {
        return Err("Tool setup config is unexpectedly large.".into());
    }
    let tools = home
        .join("tools")
        .canonicalize()
        .map_err(|error| format!("Atlas tools directory is unavailable: {error}"))?;
    let config_path = config_path
        .canonicalize()
        .map_err(|error| format!("Tool setup config is unavailable: {error}"))?;
    if !config_path.starts_with(&tools) {
        return Err("Tool setup config is outside the Atlas tools directory.".into());
    }
    let bytes = std::fs::read(&config_path)
        .map_err(|error| format!("Tool setup config could not be read: {error}"))?;
    if bytes.len() as u64 > MAX_BOOTSTRAP_CONFIG_BYTES {
        return Err("Tool setup config is unexpectedly large.".into());
    }
    let config_json: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("Tool setup config is invalid: {error}"))?;
    let object = config_json
        .as_object()
        .ok_or("Tool setup config is not an object.")?;
    if object.len() > 32 {
        return Err("Tool setup config has too many fields.".into());
    }
    // Bootstrap emits the ready event from the same values it writes
    // to the config the importer reads. Require them to agree for
    // every tool path, so the log cannot name one set of tools while
    // the importer executes another.
    for field in [
        "assetstudio",
        "schema_probe",
        "terrain_probe",
        "rasterizers",
        "dotnet",
        "platform",
        "dotnet_architecture",
        "dotnet_rid",
    ] {
        if bootstrap_path(ready, field)? != bootstrap_path(&config_json, field)? {
            return Err(format!("Tool setup returned inconsistent {field} paths."));
        }
    }
    for (field, directory) in [
        ("assetstudio", false),
        ("schema_probe", false),
        ("terrain_probe", false),
        ("rasterizers", true),
    ] {
        if let Some(path) = bootstrap_path(&config_json, field)? {
            let path = Path::new(&path);
            if (directory && !path.is_dir()) || (!directory && !path.is_file()) {
                return Err(format!("Tool setup returned a missing {field} path."));
            }
        }
    }
    if let Some(platform) = bootstrap_path(&config_json, "platform")? {
        let expected_architecture = platform.rsplit('-').next().unwrap_or_default();
        if bootstrap_path(&config_json, "dotnet_rid")?.as_deref() != Some(platform.as_str())
            || bootstrap_path(&config_json, "dotnet_architecture")?.as_deref()
                != Some(expected_architecture)
        {
            return Err(format!(
                "Tool setup returned dotnet for the wrong architecture (expected {platform})."
            ));
        }
    }
    if let Some(dotnet) = bootstrap_path(&config_json, "dotnet")?
        && dotnet != "dotnet"
        && dotnet != "dotnet.exe"
        && !executable_regular_file(Path::new(&dotnet))
    {
        return Err("Tool setup returned a missing dotnet path.".into());
    }
    let ready_python = bootstrap_path(ready, "python")?;
    let config_python = bootstrap_path(&config_json, "python")?;
    if ready_python.is_none() || ready_python != config_python {
        return Err("Tool setup returned inconsistent Python paths.".into());
    }
    let python = ready_python.unwrap();
    let path = Path::new(&python);
    if !path.is_absolute() || !executable_regular_file(path) {
        return Err("Tool setup returned a missing Python interpreter.".into());
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| format!("Tool setup Python is unavailable: {error}"))?;
    let configured = Path::new(configured_python)
        .canonicalize()
        .ok()
        .filter(|_| executable_regular_file(Path::new(configured_python)));
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    // The venv exception needs the ready event and the config
    // the importer will read to name the same interpreter;
    // either one alone is not enough to trust a symlink whose
    // target lives outside Atlas.
    let venv = app_private_venv_python(path, &tools);
    if !canonical.starts_with(&tools)
        && !canonical.starts_with(&root)
        && configured.as_ref() != Some(&canonical)
        && !venv
    {
        return Err(
            "Tool setup returned a Python interpreter outside the selected and Atlas locations."
                .into(),
        );
    }
    Ok((
        crate::common::normalize_windows_path(&config_path),
        crate::common::normalize_windows_path_str(&python),
    ))
}

/// (bytes, files, unreadable). Anything that cannot be stat'ed or
/// listed counts as unreadable and flags the total as an undercount
/// instead of presenting a smaller number as exact.
fn measured_tree(path: &Path) -> (u64, u64, u64) {
    fn walk(path: &Path, bytes: &mut u64, files: &mut u64, unreadable: &mut u64) {
        let metadata = match std::fs::symlink_metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                *unreadable = unreadable.saturating_add(1);
                return;
            }
        };
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            match std::fs::read_dir(path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => walk(&entry.path(), bytes, files, unreadable),
                            Err(_) => *unreadable = unreadable.saturating_add(1),
                        }
                    }
                }
                Err(_) => *unreadable = unreadable.saturating_add(1),
            }
        } else if metadata.is_file() || metadata.file_type().is_symlink() {
            *bytes = bytes.saturating_add(metadata.len());
            *files = files.saturating_add(1);
        }
    }
    let (mut bytes, mut files, mut unreadable) = (0, 0, 0);
    walk(path, &mut bytes, &mut files, &mut unreadable);
    (bytes, files, unreadable)
}

fn log_measured_size(
    tx: &mpsc::SyncSender<Message>,
    log: &mut LogFile,
    started: std::time::Instant,
    value: serde_json::Value,
) {
    send_log(
        tx,
        log,
        format!(
            "{} ATLAS_IMPORT_SIZE_JSON {}",
            crate::format::elapsed_clock(started.elapsed()),
            value
        ),
    );
}

fn log_final_measured_totals(
    options: &ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    log: &mut LogFile,
    started: std::time::Instant,
) {
    let (data_bytes, data_files, data_unreadable) = measured_tree(&options.data);
    let (tools_bytes, tools_files, tools_unreadable) = measured_tree(&options.home.join("tools"));
    log_measured_size(
        tx,
        log,
        started,
        serde_json::json!({
            "format": "atlas-import-size/1",
            "kind": "final-totals",
            "data_bytes": data_bytes,
            "data_files": data_files,
            "tools_bytes": tools_bytes,
            "tools_files": tools_files,
            "combined_bytes": data_bytes.saturating_add(tools_bytes),
            "combined_files": data_files.saturating_add(tools_files),
            "data_unreadable": data_unreadable,
            "tools_unreadable": tools_unreadable,
            "undercount": data_unreadable > 0 || tools_unreadable > 0,
            "elapsed_seconds": started.elapsed().as_secs_f64(),
        }),
    );
}

fn run_import_inner(
    mut options: ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
) -> Result<(), ImportFailureSummary> {
    options.game = crate::common::normalize_windows_path(&options.game);
    options.root = crate::common::normalize_windows_path(&options.root);
    options.home = crate::common::normalize_windows_path(&options.home);
    options.data = crate::common::normalize_windows_path(&options.data);
    options.scratch = crate::common::normalize_windows_path(&options.scratch);
    options.cancel_file = crate::common::normalize_windows_path(&options.cancel_file);
    options.log_file = crate::common::normalize_windows_path(&options.log_file);
    options.assetstudio = crate::common::normalize_windows_path_str(&options.assetstudio);
    options.dotnet = crate::common::normalize_windows_path_str(&options.dotnet);
    crate::common::validate_windows_handoff_path(&options.home)?;
    crate::common::validate_windows_handoff_path(&options.root)?;
    std::fs::create_dir_all(&options.home).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&options.scratch).map_err(|e| e.to_string())?;
    let cancel = options.cancel_file.clone();
    if cancel.exists() {
        return Err("Import cancelled.".into());
    }
    let selection = plan_selection(&options);
    let deleting = selection.action == "delete";
    let bootstrap = options.root.join("distribution/bootstrap_tools.py");
    let orchestrator = options.root.join("importer/orchestrator.py");
    let script_ok = |path: &Path| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
    };
    if !script_ok(&orchestrator) || (!deleting && !script_ok(&bootstrap)) {
        return Err(ImportFailureSummary::from(
            "Atlas importer resources are missing. Use the complete application package, or run a source build from inside its checkout.",
        ));
    }
    let mut selected_python =
        resolve_python_for_import(&options, tx, cancelled, started, log, false)?;
    // Delete needs no tool bootstrap, but it uses the same automatic
    // Python resolution and may acquire Atlas's private runtime when
    // downloads are enabled.
    let (python, tool_config) = if deleting {
        (
            selected_python.executable.to_string_lossy().into_owned(),
            None,
        )
    } else {
        let tools_before = measured_tree(&options.home.join("tools"));
        let bootstrap_started = std::time::Instant::now();
        let mut retried_private = false;
        let events = loop {
            let mut command = crate::process::command(&selected_python.executable);
            root_env(&mut command, &options.home, options.game_id);
            command
                .arg("-u")
                .arg(&bootstrap)
                .arg("--tools-dir")
                .arg(options.home.join("tools"))
                .arg("--json")
                .arg("--python")
                .arg(&selected_python.executable)
                .arg("--python-source")
                .arg(selected_python.source.as_str())
                .arg("--rasterizers")
                .arg(options.root.join("bin"))
                .arg("--schema-probe")
                .arg(options.root.join("schema-probe/SchemaProbe.dll"))
                .arg("--terrain-probe")
                .arg(options.root.join("terrain-probe/TerrainProbe.dll"))
                .arg("--cancel-file")
                .arg(&cancel);
            if options.download {
                command.arg("--download-tools");
            }
            if !options.assetstudio.trim().is_empty() {
                command.arg("--assetstudio").arg(&options.assetstudio);
            }
            if !options.dotnet.trim().is_empty() {
                command.arg("--dotnet").arg(&options.dotnet);
            }
            match run_command_detailed(&mut command, tx, cancelled, started, log, false) {
                Ok(events) => break events,
                Err(failure) => {
                    let base_unusable = failure.events.iter().any(|event| {
                        event.get("code").and_then(|value| value.as_str())
                            == Some("python_base_unusable")
                    });
                    if !base_unusable
                        || retried_private
                        || selected_python.source == crate::python_setup::Source::Private
                        || !options.download
                    {
                        return Err(failure.message);
                    }
                    retried_private = true;
                    send_log(
                        tx,
                        log,
                        format!(
                            "{} Selected Python could not prepare its environment; retrying with Atlas's private Python",
                            crate::format::elapsed_clock(started.elapsed())
                        ),
                    );
                    selected_python =
                        resolve_python_for_import(&options, tx, cancelled, started, log, true)?;
                }
            }
        };
        let tools_after = measured_tree(&options.home.join("tools"));
        log_measured_size(
            tx,
            log,
            started,
            serde_json::json!({
                "format": "atlas-import-size/1",
                "kind": "tools",
                "download_selected": options.download,
                "bytes_before": tools_before.0,
                "files_before": tools_before.1,
                "bytes_after": tools_after.0,
                "files_after": tools_after.1,
                "bytes_delta": tools_after.0 as i128 - tools_before.0 as i128,
                "files_delta": tools_after.1 as i128 - tools_before.1 as i128,
                "unreadable_before": tools_before.2,
                "unreadable_after": tools_after.2,
                "undercount": tools_before.2 > 0 || tools_after.2 > 0,
                "seconds": bootstrap_started.elapsed().as_secs_f64(),
            }),
        );
        if cancel.exists() {
            return Err("Import cancelled. The existing cache, if any, was retained.".into());
        }
        let ready = events
            .iter()
            .rev()
            .find(|e| e.get("event").and_then(|v| v.as_str()) == Some("ready"))
            .ok_or("Tool setup did not return a ready configuration.")?;
        let selected_path = selected_python.executable.to_string_lossy().into_owned();
        let (config, python) =
            validate_bootstrap_ready(ready, &options.home, &options.root, &selected_path)?;
        crate::python_setup::prune_private_runtimes(&options.home.join("tools"), &selected_python);
        (python, Some(config))
    };
    // One plan file in scratch, one orchestrator invocation.
    // Mesh Depth is in the plan only when explicitly selected;
    // there is no post-import silent regeneration.
    let plan = plan_json(
        &options,
        &selection,
        tool_config.as_deref(),
        started.elapsed().as_secs_f64(),
    );
    let plan_path = options.scratch.join(format!(
        "import-plan-{}-{}.json",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::write(
        &plan_path,
        serde_json::to_string_pretty(&plan).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    send_log(
        tx,
        log,
        format!(
            "{} Import plan: {}",
            crate::format::elapsed_clock(started.elapsed()),
            plan
        ),
    );
    let mut command = crate::process::command(&python);
    root_env(&mut command, &options.home, options.game_id);
    command
        .arg("-u")
        .arg(&orchestrator)
        .arg("--plan-file")
        .arg(&plan_path);
    let result = run_command(
        &mut command,
        tx,
        cancelled,
        started,
        log,
        options.mode.verbose(),
    );
    let _ = std::fs::remove_file(&plan_path);
    result?;
    let intermediate_only = !selection.intermediates.is_empty()
        && selection.sections.is_empty()
        && selection.artifacts.is_empty();
    if !deleting && !intermediate_only && !options.data.join("manifest.json").is_file() {
        return Err("The importer finished without publishing a complete data manifest.".into());
    }
    log_final_measured_totals(&options, tx, log, started);
    Ok(())
}

#[cfg(test)]
mod historical_log_tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "atlas-historical-log-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn archive_and_latest_both_written_and_status_renames_without_overwrite() {
        let home = temp_home("status");
        let started =
            chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 24, 23, 11, 59).unwrap();
        let (mut log, warnings) =
            LogFile::open_historical_at(&home, "subnautica", &ImportMode::Full, started);
        assert!(warnings.is_empty(), "{warnings:?}");
        let running = log.archive_path().unwrap().to_owned();
        assert!(
            running
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("2026-12-24_23-11-59_subnautica_full_")
        );
        assert!(running.to_str().unwrap().ends_with("_running.log"));
        log.write_line("hello");
        let (saved, warning) = log.finish("complete");
        assert!(warning.is_none());
        let saved = saved.unwrap();
        assert!(saved.to_str().unwrap().ends_with("_complete.log"));
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "hello\n");
        assert_eq!(
            std::fs::read_to_string(import_log_path(&home)).unwrap(),
            "hello\n"
        );
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn next_import_preserves_previous_archive_and_legacy_log() {
        let home = temp_home("legacy");
        std::fs::write(
            import_log_path(&home),
            "[00:01:00] ATLAS_IMPORT_SIZES_JSON {\"game\":\"subnautica\",\"mode\":\"setup\",\"status\":\"complete\"}\n[00:01:01] Import finished.\n",
        )
        .unwrap();
        let started =
            chrono::TimeZone::with_ymd_and_hms(&chrono::Local, 2026, 12, 24, 23, 12, 0).unwrap();
        let (mut first, warnings) =
            LogFile::open_historical_at(&home, "below-zero", &ImportMode::Full, started);
        assert!(warnings.is_empty(), "{warnings:?}");
        first.write_line("below zero");
        let (first_saved, _) = first.finish("failed");
        let first_saved = first_saved.unwrap();

        let (mut second, warnings) =
            LogFile::open_historical_at(&home, "subnautica", &ImportMode::Events, started);
        assert!(warnings.is_empty(), "{warnings:?}");
        second.write_line("events");
        let (second_saved, _) = second.finish("cancelled");
        let second_saved = second_saved.unwrap();

        assert_eq!(
            std::fs::read_to_string(&first_saved).unwrap(),
            "below zero\n"
        );
        assert_eq!(std::fs::read_to_string(&second_saved).unwrap(), "events\n");
        assert!(second_saved.to_str().unwrap().contains("_events_"));
        assert!(second_saved.to_str().unwrap().ends_with("_cancelled.log"));
        let names: Vec<_> = std::fs::read_dir(import_log_history_dir(&home))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names
                .iter()
                .any(|name| name.contains("_subnautica_setup_complete.log")),
            "{names:?}"
        );
        assert_eq!(names.len(), 3, "{names:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    fn result_events(pairs: &[(&str, &str)]) -> Vec<serde_json::Value> {
        pairs
            .iter()
            .map(|(key, status)| {
                serde_json::json!({
                    "event": "section-result",
                    "key": key,
                    "status": status,
                    "published": *status == "published",
                    "message": format!("{status} {key}"),
                })
            })
            .collect()
    }

    #[test]
    fn mesh_depth_results_use_pair_failure_keys() {
        let attempted = vec![
            "map-artifact:mesh-depth:full-1m:full-1m".to_owned(),
            "map-artifact:mesh-depth:mini2-2m:mini2-2m".to_owned(),
        ];
        let results = option_results(
            &result_events(&[
                ("map-artifact:mesh-depth:full-1m:full-1m", "published"),
                (
                    "map-artifact:mesh-depth:mini2-2m:mini2-2m",
                    "dependency-failed",
                ),
                // Staged then discarded is neutral, never a clear.
                ("map-artifact:mesh-depth:full-1m:full-1m", "staged"),
            ]),
            &attempted,
        );
        assert!(results.contains(&(
            "map-artifact:mesh-depth:full-1m:full-1m".into(),
            OptionOutcome::Published
        )));
        assert!(matches!(results[1].1, OptionOutcome::Failed(_)));
        assert_eq!(results[2].1, OptionOutcome::Neutral);
    }

    #[test]
    fn partial_import_marks_only_failed_and_clears_published() {
        // Terrain failed but crafting/events/base planning published:
        // only the map profile options are Failed Import, and the
        // published sections clear previous failures despite the
        // overall import result being an error.
        let home = temp_home("partial-failures");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        for key in ["crafting", "event-entries", "base-planning"] {
            crate::import_failures::mark(&state, key, "previous failure").unwrap();
        }
        let events = result_events(&[
            ("crafting", "published"),
            ("map", "failed"),
            ("map-artifact:mesh:full-1m", "failed"),
            ("map-artifact:mapping:full-1m", "dependency-failed"),
            ("events", "published"),
            ("event-entries", "published"),
            ("audio", "published"),
            ("builder-catalogue", "published"),
            ("blueprint-rules", "failed"),
        ]);
        let attempted: Vec<String> = [
            "crafting",
            "event-entries",
            "audio",
            "builder-catalogue",
            "blueprint-rules",
            "map-artifact:mesh:full-1m",
            "map-artifact:mapping:full-1m",
            "map:mini2-2m:mesh",
        ]
        .iter()
        .map(|key| key.to_string())
        .collect();
        update_import_failures(
            &state,
            &attempted,
            &events,
            &Err("terrain failed".into()),
            false,
            false,
        );
        for key in ["crafting", "event-entries", "audio", "builder-catalogue"] {
            assert!(
                !crate::import_failures::failed_in_state(&state, key),
                "{key} published and must clear"
            );
        }
        for key in [
            "blueprint-rules",
            "map-artifact:mesh:full-1m",
            "map-artifact:mapping:full-1m",
        ] {
            assert!(
                crate::import_failures::failed_in_state(&state, key),
                "{key} genuinely failed and must mark"
            );
        }
        // The generic map line must not mark other profiles, and an
        // attempted option with no result line keeps previous state.
        assert!(!crate::import_failures::failed_in_state(
            &state,
            "map:mini2-2m:mesh"
        ));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn partial_map_textures_failure_keeps_mesh_imported() {
        let home = temp_home("partial-textures");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        crate::import_failures::mark(&state, "map-artifact:mesh:full-1m", "previous").unwrap();
        let events = result_events(&[
            ("map", "failed"),
            ("map-artifact:mapping:full-1m", "failed"),
            ("map-artifact:mesh:full-1m", "published"),
        ]);
        let attempted: Vec<String> = ["map-artifact:mesh:full-1m", "map-artifact:mapping:full-1m"]
            .iter()
            .map(|key| key.to_string())
            .collect();
        update_import_failures(
            &state,
            &attempted,
            &events,
            &Err("sampling failed".into()),
            false,
            false,
        );
        assert!(!crate::import_failures::failed_in_state(
            &state,
            "map-artifact:mesh:full-1m"
        ));
        assert!(crate::import_failures::failed_in_state(
            &state,
            "map-artifact:mapping:full-1m"
        ));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn overall_success_without_evidence_keeps_previous_failure() {
        let home = temp_home("no-evidence");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        crate::import_failures::mark(&state, "crafting", "previous").unwrap();
        crate::import_failures::mark(&state, "audio", "previous").unwrap();
        // Job succeeded overall but only crafting emitted evidence;
        // audio was skipped and must stay marked. The combined
        // events line alone is not evidence for either suboption.
        update_import_failures(
            &state,
            &["crafting".into(), "event-entries".into(), "audio".into()],
            &result_events(&[("crafting", "published"), ("events", "published")]),
            &Ok(()),
            false,
            false,
        );
        assert!(!crate::import_failures::failed_in_state(&state, "crafting"));
        assert!(crate::import_failures::failed_in_state(&state, "audio"));
        // Events partial: entries published, audio failed. The
        // generic events failure line must not mark entries.
        update_import_failures(
            &state,
            &["events".into(), "event-entries".into(), "audio".into()],
            &result_events(&[
                ("events", "failed"),
                ("audio", "failed"),
                ("event-entries", "published"),
            ]),
            &Err("audio failed".into()),
            false,
            false,
        );
        assert!(!crate::import_failures::failed_in_state(
            &state,
            "event-entries"
        ));
        assert!(crate::import_failures::failed_in_state(&state, "audio"));
        assert!(crate::import_failures::failed_in_state(&state, "events"));
        // Cancellation marks nothing new.
        update_import_failures(
            &state,
            &["blueprint-rules".into()],
            &result_events(&[("blueprint-rules", "cancelled")]),
            &Err("Import cancelled.".into()),
            false,
            true,
        );
        assert!(!crate::import_failures::failed_in_state(
            &state,
            "blueprint-rules"
        ));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn successful_tools_reimport_clears_every_part_failure() {
        let home = temp_home("tools-clear");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        for key in ["tools", "blueprint-rules", "fragment-models", "food-rules"] {
            crate::import_failures::mark(&state, key, "previous failure").unwrap();
        }
        let attempted =
            crate::data_manager::section_option_keys(atlas_core::Game::Subnautica, "tools");
        update_import_failures(
            &state,
            &attempted,
            &result_events(&[
                ("tools", "published"),
                ("blueprint-rules", "published"),
                ("fragment-models", "published"),
                ("food-rules", "published"),
            ]),
            &Ok(()),
            false,
            false,
        );
        for key in ["tools", "blueprint-rules", "food-rules"] {
            assert!(
                !crate::import_failures::failed_in_state(&state, key),
                "{key} must clear after a successful Tools reimport"
            );
        }
        // Fragment Models are Unfinished; a Tools reimport does not
        // attempt them, so their failure record stays.
        assert!(crate::import_failures::failed_in_state(
            &state,
            "fragment-models"
        ));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn history_pruning_keeps_newest_and_never_running() {
        let home = temp_home("prune");
        let dir = import_log_history_dir(&home);
        std::fs::create_dir_all(&dir).unwrap();
        for index in 0..(MAX_HISTORY_FILES + 3) {
            std::fs::write(
                dir.join(format!(
                    "2026-01-01_00-00-{index:02}_subnautica_full_complete.log"
                )),
                "x",
            )
            .unwrap();
        }
        std::fs::write(
            dir.join("2026-01-02_00-00-00_subnautica_full_running.log"),
            "x",
        )
        .unwrap();
        let warnings = prune_import_log_history(&home);
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        let remaining = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(remaining, MAX_HISTORY_FILES + 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn active_job_guard_decrements_on_panic() {
        let before = active_jobs();
        let result = std::panic::catch_unwind(|| {
            let _guard = ActiveJobGuard::new();
            assert_eq!(active_jobs(), before + 1);
            panic!("lane boom");
        });
        assert!(result.is_err());
        assert_eq!(active_jobs(), before);
    }

    #[test]
    fn archive_base_is_sanitized_to_one_component() {
        assert_eq!(
            sanitize_archive_base("2026-01-01_00-00-00_subnautica_full"),
            "2026-01-01_00-00-00_subnautica_full"
        );
        for hostile in [
            "../../etc/passwd",
            "..\\..\\evil",
            "/absolute",
            "..",
            "...",
            "",
        ] {
            let sanitized = sanitize_archive_base(hostile);
            assert!(
                !sanitized.contains(['/', '\\']) && !sanitized.starts_with('.'),
                "{hostile} -> {sanitized}"
            );
            assert_eq!(Path::new(&sanitized).components().count(), 1);
        }
    }

    #[test]
    fn force_cancel_retries_are_bounded_and_spaced() {
        assert!(force_due(0, None));
        assert!(!force_due(1, Some(std::time::Instant::now())));
        assert!(force_due(
            1,
            Some(std::time::Instant::now() - std::time::Duration::from_secs(3))
        ));
        assert!(!force_due(MAX_FORCE_ATTEMPTS, None));
    }

    #[test]
    fn retained_ready_events_are_capped() {
        let mut events = VecDeque::new();
        for index in 0..(MAX_RETAINED_EVENTS * 3) {
            retain_event(
                &mut events,
                serde_json::json!({"event": "ready", "index": index}),
            );
        }
        assert_eq!(events.len(), 1, "only the first ready event is retained");
        assert_eq!(events[0]["index"], 0);
        for index in 0..(MAX_RETAINED_EVENTS * 3) {
            retain_event(
                &mut events,
                serde_json::json!({"event": "progress", "index": index}),
            );
        }
        assert_eq!(events.len(), MAX_RETAINED_EVENTS);
        assert_eq!(events[0]["event"], "ready", "ready survives eviction");
    }

    fn debug_options(home: &Path, script_id: &str) -> ImportOptions {
        ImportOptions {
            game_id: "subnautica",
            game: home.join("game"),
            python: String::new(),
            assetstudio: String::new(),
            dotnet: String::new(),
            terrain_resolution: 2048,
            terrain_full: true,
            selection: Default::default(),
            setup_sections: Default::default(),
            download: false,
            root: home.to_owned(),
            home: home.to_owned(),
            data: home.join("data"),
            scratch: home.join("import-work/subnautica"),
            mode: ImportMode::DebugScript(script_id.to_owned()),
            basic: None,
            mesh_depth: None,
            cancel_file: home.join("cancel"),
            log_file: home.join("import.log"),
        }
    }

    #[test]
    fn debug_script_plan_names_exactly_one_script_output() {
        let home = temp_home("debug-plan");
        // Section script: its section only.
        let options = debug_options(&home, "extract_recipes");
        let selection = plan_selection(&options);
        assert_eq!(selection.sections, ["recipes"]);
        assert!(selection.intermediates.is_empty());
        assert!(selection.artifacts.is_empty());
        assert!(selection.exact_artifacts);
        // Intermediate script: its intermediate only.
        let options = debug_options(&home, "prepare_asset_exports");
        let selection = plan_selection(&options);
        assert!(selection.sections.is_empty());
        assert_eq!(selection.intermediates, ["asset-exports"]);
        assert!(selection.artifacts.is_empty());
        // Artifact scripts: the exact default artifact, Small
        // Caves through the default grid, Mesh Depth as its pair.
        for (script_id, kind, id, grid_id) in [
            ("extract_palette", "palette", "palette", None),
            ("build_grid", "grids", "full-1m", None),
            ("build_small_caves", "grids", "full-1m", None),
            ("build_mesh", "mesh", "full-1m", None),
            ("sample_mapping", "mapping", "full-1m", None),
            ("build_mesh_depth", "mesh-depth", "full-1m", Some("full-1m")),
        ] {
            let options = debug_options(&home, script_id);
            let selection = plan_selection(&options);
            assert!(selection.sections.is_empty(), "{script_id}");
            assert!(selection.intermediates.is_empty(), "{script_id}");
            assert_eq!(selection.artifacts.len(), 1, "{script_id}");
            let plan = plan_json(&options, &selection, None, 0.0);
            assert_eq!(plan["artifacts"][0]["kind"], kind, "{script_id}");
            assert_eq!(plan["artifacts"][0]["id"], id, "{script_id}");
            assert_eq!(
                plan["artifacts"][0].get("grid_id").and_then(|v| v.as_str()),
                grid_id,
                "{script_id}"
            );
            assert_eq!(plan["exact_artifacts"], true, "{script_id}");
            assert_eq!(plan["verbose"], true, "{script_id}");
            assert!(
                plan["script_status_file"]
                    .as_str()
                    .unwrap()
                    .ends_with("import-script-status.json"),
                "{script_id}"
            );
        }
        // Ordinary imports are not verbose but still name the
        // status file and an empty intermediates list.
        let mut options = debug_options(&home, "extract_recipes");
        options.mode = ImportMode::Section("recipes".into());
        let selection = plan_selection(&options);
        let plan = plan_json(&options, &selection, None, 0.0);
        assert_eq!(plan["verbose"], false);
        assert_eq!(plan["intermediates"], serde_json::json!([]));
        assert!(
            plan["script_status_file"]
                .as_str()
                .unwrap()
                .ends_with("import-script-status.json")
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn verbose_forwarding_logs_script_progress_and_node_events() {
        let (tx, rx) = mpsc::sync_channel(64);
        let mut events = VecDeque::new();
        let mut log = LogFile::disabled();
        let started = std::time::Instant::now();
        let progress = serde_json::json!({
            "event": "script-progress",
            "script_progress": 0.5,
            "current_step": "Recipes",
            "steps": [{"id": "section:recipes", "state": "active"}],
        })
        .to_string();
        // Quiet by default: telemetry only, no log line.
        forward_line(progress.clone(), &tx, &mut events, started, &mut log, false);
        let quiet: Vec<_> = rx.try_iter().collect();
        assert!(
            !quiet
                .iter()
                .any(|message| matches!(message, Message::Log(_))),
            "non-verbose script-progress stays out of the log"
        );
        forward_line(progress, &tx, &mut events, started, &mut log, true);
        forward_line(
            serde_json::json!({
                "event": "node-timing",
                "node": "section:recipes",
                "seconds": 1.25,
                "message": "Recipes timing: 1.2s",
            })
            .to_string(),
            &tx,
            &mut events,
            started,
            &mut log,
            true,
        );
        let logs: Vec<String> = rx
            .try_iter()
            .filter_map(|message| match message {
                Message::Log(line) => Some(line),
                _ => None,
            })
            .collect();
        assert!(
            logs.iter()
                .any(|line| line.contains("[verbose] script-progress")
                    && line.contains("section:recipes=active")),
            "{logs:?}"
        );
        assert!(
            logs.iter()
                .any(|line| line.contains("[verbose] node-timing node=section:recipes")),
            "{logs:?}"
        );
    }

    #[test]
    fn mode_labels_are_filename_safe() {
        assert_eq!(
            ImportMode::Section("event entries".into()).log_label(),
            "section-event entries"
        );
        assert_eq!(log_label("section-event entries"), "section-event-entries");
        assert_eq!(log_label("///"), "unknown");
    }
}
