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

pub(super) enum Message {
    Started,
    Log(String),
    Progress(f32),
    ProgressUnknown,
    Scripts(serde_json::Value),
    Folder(Option<String>),
    /// Map import published but a derived step (Mesh Depth) failed
    /// or was cancelled. The import still counts as complete.
    Warning(String),
    Finished(Result<(), String>),
}
#[derive(Clone, Default)]
pub(super) enum ImportMode {
    #[default]
    Full,
    Encyclopedia,
    Crafting,
    Events,
    Section(String),
    Profile(crate::map_imports::Request),
}
impl ImportMode {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Profile(_) => "Map Imports",
            Self::Section(_) => "Import Data",
            Self::Full => "Set Up Atlas",
            Self::Encyclopedia => "Import Encyclopedia",
            Self::Crafting => "Import Crafting Recipes",
            Self::Events => "Import radio messages and events",
        }
    }
    pub(super) fn description(&self) -> &'static str {
        match self {
            Self::Profile(_) => "Import, reimport or delete Map Data.",
            Self::Section(_) => {
                "Select the installation for the game selected in the bottom-right switcher. Only the selected section is replaced."
            }
            Self::Full => {
                "Select your installed game to build the map and object database locally."
            }
            Self::Encyclopedia => {
                "Select your installed game to import encyclopedia entries and their images."
            }
            Self::Crafting => "Select your installed game to import crafting recipes.",
            Self::Events => {
                "Select your installed game to import radio messages, story events and their triggers."
            }
        }
    }
    pub(super) fn log_label(&self) -> String {
        match self {
            Self::Full => "full".into(),
            Self::Encyclopedia => "encyclopedia".into(),
            Self::Crafting => "crafting".into(),
            Self::Events => "events".into(),
            Self::Section(key) => format!("section-{key}"),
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
    pub(super) fn argument(&self) -> Option<&'static str> {
        match self {
            Self::Profile(_) => None,
            Self::Section(_) => Some("--section"),
            Self::Full => None,
            Self::Encyclopedia => Some("--encyclopedia-only"),
            Self::Crafting => Some("--crafting-only"),
            Self::Events => Some("--events-only"),
        }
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

/// Per-job CPU budget: all cores for a lone import, split across
/// concurrent game lanes (at most two).
pub(crate) fn cpu_budget() -> usize {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2);
    (cores / active_jobs().max(1)).max(1)
}

pub(crate) fn root_env(command: &mut Command, home: &Path, game_id: &str) {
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

fn unique_archive_file(
    dir: &Path,
    base: &str,
    status: &str,
) -> std::io::Result<(PathBuf, std::fs::File)> {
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
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&format!("{base}_")) && name.ends_with(".log"))
        })
    })
}

fn same_file_bytes(left: &Path, right: &Path) -> bool {
    let Ok(left_meta) = std::fs::metadata(left) else {
        return false;
    };
    let Ok(right_meta) = std::fs::metadata(right) else {
        return false;
    };
    left_meta.len() == right_meta.len()
        && std::fs::read(left).is_ok_and(|a| std::fs::read(right).is_ok_and(|b| a == b))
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
    let text = std::fs::read_to_string(&latest).unwrap_or_default();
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
        file.write_all(text.as_bytes())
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
    let bytes = std::fs::read(&latest)
        .map_err(|e| format!("Could not preserve the previous import log: {e}"))?;
    file.write_all(&bytes)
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
const MAX_RESULT_LINES: usize = 512;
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
    /// Per-option result lines from this run, retained in memory.
    /// Failure marking reads these, not a log file: the latest-copy
    /// file may belong to the other game's concurrent import, the
    /// archive may have failed to open, and the file cap may have
    /// dropped later lines.
    result_lines: Vec<String>,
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
                    result_lines: Vec::new(),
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
                    result_lines: Vec::new(),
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
                result_lines: Vec::new(),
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
            result_lines: Vec::new(),
            write_error: None,
        }
    }
    fn write_line(&mut self, line: &str) {
        // Retain per-option evidence regardless of file state.
        if (line.contains("Failed Import: ")
            || line.contains("Imported ")
            || line.contains("Mesh Depth generation failed for ")
            || line.contains("Mesh Depth generation cancelled for ")
            || line.contains("sidecar ready")
            || line.contains("sidecar already current"))
            && self.result_lines.len() < MAX_RESULT_LINES
        {
            self.result_lines.push(line.to_owned());
        }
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

    pub(super) fn result_text(&self) -> String {
        self.result_lines.join("\n")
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
                    let _ = job.sender.send(Message::Finished(Err(format!(
                        "Import queue for {} is full ({MAX_QUEUED_PER_LANE} waiting). Wait for queued imports to finish, then start this one again.",
                        job.options.game_id
                    ))));
                    job.context.request_repaint();
                }
            }
        });
        sender
    })
}

fn run_queued_import(job: QueuedImport) {
    let result = if job.cancelled.load(Ordering::Acquire) {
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
        ACTIVE_JOBS.fetch_add(1, Ordering::AcqRel);
        let result = run_import(job.options, &job.sender, &job.cancelled);
        ACTIVE_JOBS.fetch_sub(1, Ordering::AcqRel);
        result
    };
    let _ = job.sender.send(Message::Finished(result));
    job.context.request_repaint();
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

fn forward_line(
    line: String,
    tx: &mpsc::SyncSender<Message>,
    events: &mut VecDeque<serde_json::Value>,
    started: std::time::Instant,
    log: &mut LogFile,
) {
    if let Ok(event) = serde_json::from_str::<serde_json::Value>(&line) {
        if send_script_progress(&event, tx) {
            return;
        }
        let message = event
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or(&line);
        send_log(
            tx,
            log,
            format!(
                "{} {message}",
                crate::format::elapsed_clock(started.elapsed())
            ),
        );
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
        // Bound retention: keep the ready event and recent events.
        if events.len() >= MAX_RETAINED_EVENTS
            && event.get("event").and_then(|v| v.as_str()) != Some("ready")
        {
            events.pop_front();
        }
        events.push_back(event);
    } else {
        send_log(
            tx,
            log,
            format!("{} {line}", crate::format::elapsed_clock(started.elapsed())),
        );
    }
}

pub(super) fn run_command(
    command: &mut Command,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
) -> Result<Vec<serde_json::Value>, String> {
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
            format!("Could not start extraction tool: {e}. Check the Python/tool locations.")
        })?;
    let stderr = child.stderr.take().ok_or("Missing stderr pipe")?;
    let errors_rx = read_lines_lossy(stderr);
    let stdout = child.stdout.take().ok_or("Missing stdout pipe")?;
    let lines_rx = read_lines_lossy(stdout);
    let mut events: VecDeque<serde_json::Value> = VecDeque::new();
    let mut errors: VecDeque<String> = VecDeque::new();
    let mut output_bytes = 0usize;
    let mut output_capped = false;
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut cancel_since: Option<std::time::Instant> = None;
    let mut terminate_sent = false;
    let status = loop {
        let mut progressed = false;
        while let Ok(line) = lines_rx.try_recv() {
            progressed = true;
            output_bytes = output_bytes.saturating_add(line.len());
            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                forward_line(line, tx, &mut events, started, log);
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
            output_bytes = output_bytes.saturating_add(line.len());
            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                if errors.len() >= MAX_RETAINED_ERRORS {
                    errors.pop_front();
                }
                errors.push_back(line);
            }
        }
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) => {
                // Drain whatever the pipes still hold, without blocking on a
                // grandchild that inherited them.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while std::time::Instant::now() < deadline && (stdout_open || stderr_open) {
                    match lines_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                        Ok(line) => {
                            output_bytes = output_bytes.saturating_add(line.len());
                            if output_bytes <= MAX_HELPER_OUTPUT_BYTES {
                                forward_line(line, tx, &mut events, started, log);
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
            None => {
                if cancelled.load(Ordering::Acquire) {
                    let since = *cancel_since.get_or_insert_with(std::time::Instant::now);
                    // The cancel file gives tools a grace period to stop
                    // cleanly; after that, terminate the whole process
                    // tree, then force it, so the queue cannot hang and
                    // grandchildren cannot keep writing staging files.
                    if since.elapsed() > std::time::Duration::from_secs(20) {
                        crate::process::terminate_tree(&mut child, true);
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
    if cancelled.load(Ordering::Acquire) {
        return Err("Import cancelled. The existing cache, if any, was retained.".into());
    }
    if !status.success() {
        return Err(format!(
            "Import tool stopped ({status}). {}",
            errors
                .back()
                .map(String::as_str)
                .unwrap_or("See the import log for details.")
        ));
    }
    Ok(events.into_iter().collect())
}
pub(super) fn run_import(
    options: ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
) -> Result<(), String> {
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
    // Failure marking reads this job's own retained result lines:
    // never the latest-copy log (which may belong to the other
    // game's concurrent import) and never an archive that may have
    // failed to open or hit the file cap.
    let result_text = log.result_text();
    update_import_failures(
        &state_dir,
        &attempted,
        &result_text,
        &result,
        deleting,
        cancelled.load(Ordering::Acquire),
    );
    // The file must say how the import ended even when the failure came
    // from the runner itself, not a tool's own log lines.
    let (outcome, status) = match &result {
        Ok(()) => ("Import finished.".to_owned(), "complete"),
        Err(error)
            if cancelled.load(Ordering::Acquire) || error.to_lowercase().contains("cancel") =>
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

fn attempted_option_keys(options: &ImportOptions) -> Vec<String> {
    let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
    let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
    let plan_keys = |requested: &[atlas_core::map_artifacts::ArtifactRef],
                     action: &str,
                     regenerate: bool|
     -> Vec<String> {
        let plan = if action == "delete" {
            atlas_core::map_artifacts::plan_delete(requested, &statuses)
        } else {
            atlas_core::map_artifacts::plan_import(requested, &statuses, regenerate)
        };
        if action == "delete" {
            plan.requested
                .iter()
                .map(|artifact| artifact.failure_key())
                .collect()
        } else {
            plan.artifacts()
                .iter()
                .map(|artifact| artifact.failure_key())
                .collect()
        }
    };
    match &options.mode {
        ImportMode::Full => {
            let mut keys: Vec<_> = options
                .setup_sections
                .iter()
                .flat_map(|key| crate::data_manager::section_option_keys(game, key))
                .collect();
            let mut requested = options.selection.artifacts();
            if options.mesh_depth.is_some() {
                requested.extend(options.selection.mesh_depth_pairs());
            }
            keys.extend(plan_keys(&requested, "import", true));
            keys.sort();
            keys.dedup();
            keys
        }
        ImportMode::Encyclopedia => crate::data_manager::section_option_keys(game, "encyclopedia"),
        ImportMode::Crafting => crate::data_manager::section_option_keys(game, "crafting"),
        ImportMode::Events => crate::data_manager::section_option_keys(game, "events"),
        // Entire-section keys attempt every part in their group:
        // per-part success lines must be recognised so each part's
        // previous Failed Import clears (Tools after field-guide).
        // Routed map sections also attempt their artifacts.
        ImportMode::Section(key) => {
            let mut keys = crate::data_manager::section_option_keys(game, key);
            let artifacts = crate::map_imports::section_artifacts(
                key,
                options.terrain_full,
                options.terrain_resolution,
            );
            if !artifacts.is_empty() {
                keys.extend(plan_keys(&artifacts, "import", true));
            }
            keys.sort();
            keys.dedup();
            keys
        }
        ImportMode::Profile(request) => plan_keys(
            &request.artifacts,
            &request.action,
            request.regenerate_dependents,
        ),
    }
}

/// Exact per-option result lines from this job, in order. The
/// importer names exact user-facing options (`event-entries`,
/// `audio`, `map:<profile>:mesh`, ...), including for the combined
/// events section and partial publishes, so no group expansion is
/// needed or safe: expanding `events` marked event entries failed
/// when only audio had failed. Generic `map`/`map-mesh`/
/// `map-textures` tokens are section-level only and match only when
/// that exact key was attempted.
fn option_results(log: &str, attempted: &[String]) -> Vec<(String, bool)> {
    let mut results: Vec<(String, bool)> = Vec::new();
    for line in log.lines() {
        let (marker, succeeded) = if line.contains("Failed Import: ") {
            ("Failed Import: ", false)
        } else if line.contains("Imported ") {
            ("Imported ", true)
        } else {
            continue;
        };
        let Some(rest) = line.split(marker).nth(1) else {
            continue;
        };
        let Some(token) = rest.split_whitespace().next() else {
            continue;
        };
        // "Imported data is ready." and similar prose is not an
        // option result; only attempted keys count.
        if attempted.iter().any(|key| key == token) {
            results.push((token.to_owned(), succeeded));
        }
    }
    // Mesh Depth has its own result wording, keyed by mesh--grid.
    for key in attempted {
        let Some(identity) = key.strip_prefix("map-artifact:mesh-depth:") else {
            continue;
        };
        // Failure keys are mesh:grid; log lines name mesh--grid.
        let pair = identity.replacen(':', "--", 1);
        if log.contains(&format!("Mesh Depth generation failed for {pair}"))
            || log.contains(&format!("Mesh Depth generation cancelled for {pair}"))
        {
            results.push((key.clone(), false));
        } else if log.contains(&format!("Mesh Depth: {pair} sidecar ready"))
            || log.contains(&format!("Mesh Depth: {pair} sidecar already current"))
        {
            results.push((key.clone(), true));
        }
    }
    results
}

fn update_import_failures(
    state_dir: &Path,
    attempted: &[String],
    log: &str,
    result: &Result<(), String>,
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
    // Last result per option wins. Clearing requires per-option
    // success evidence from this job: an overall success with no
    // result line for an option (skipped, never reached, or a
    // helper that emitted nothing) keeps its previous state instead
    // of presenting it as proven. A partial import publishes some
    // sections and fails others; only genuinely failed options are
    // marked, and published sections clear even when the overall
    // import failed.
    let mut last: std::collections::BTreeMap<String, bool> = Default::default();
    for (key, succeeded) in option_results(log, attempted) {
        last.insert(key, succeeded);
    }
    let mut failed: Vec<String> = last
        .iter()
        .filter(|(_, succeeded)| !**succeeded)
        .map(|(key, _)| key.clone())
        .collect();
    let succeeded: Vec<String> = last
        .iter()
        .filter(|(_, succeeded)| **succeeded)
        .map(|(key, _)| key.clone())
        .collect();
    if result.is_err()
        && !cancelled
        && failed.is_empty()
        && attempted.len() == 1
        && !succeeded.contains(&attempted[0])
    {
        // Single-option job that failed before the importer could
        // emit a result line (bootstrap, missing resources).
        failed = attempted.to_vec();
    }
    if !cancelled {
        for key in &failed {
            if let Err(error) = crate::import_failures::mark(
                state_dir,
                key,
                result
                    .as_ref()
                    .err()
                    .map(String::as_str)
                    .unwrap_or("Failed Import"),
            ) {
                crate::persistence::notice(error);
            }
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
/// must be the one the user configured, a bare system name, live
/// under the Atlas tools/resource roots, or be the exact app-private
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
    if let Some(dotnet) = bootstrap_path(&config_json, "dotnet")?
        && dotnet != "dotnet"
        && dotnet != "dotnet.exe"
        && !executable_regular_file(Path::new(&dotnet))
    {
        return Err("Tool setup returned a missing dotnet path.".into());
    }
    let ready_python = bootstrap_path(ready, "python")?;
    let config_python = bootstrap_path(&config_json, "python")?;
    if let (Some(ready_python), Some(config_python)) = (&ready_python, &config_python)
        && ready_python != config_python
    {
        return Err("Tool setup returned inconsistent Python paths.".into());
    }
    let python = ready_python
        .clone()
        .or_else(|| config_python.clone())
        .unwrap_or_else(|| configured_python.to_owned());
    if !matches!(python.as_str(), "python" | "python3" | "python.exe") {
        let path = Path::new(&python);
        if !executable_regular_file(path) {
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
        let venv = ready_python.as_deref() == Some(python.as_str())
            && config_python.as_deref() == Some(python.as_str())
            && app_private_venv_python(path, &tools);
        if !canonical.starts_with(&tools)
            && !canonical.starts_with(&root)
            && configured.as_ref() != Some(&canonical)
            && !venv
        {
            return Err(
                "Tool setup returned a Python interpreter outside the configured and Atlas locations."
                    .into(),
            );
        }
    }
    Ok((config_path, python))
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
    options: ImportOptions,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
) -> Result<(), String> {
    std::fs::create_dir_all(&options.home).map_err(|e| e.to_string())?;
    let cancel = options.cancel_file.clone();
    if cancel.exists() {
        return Err("Import cancelled.".into());
    }
    // Legacy core/profile map data migrates into modular artifacts
    // before any job reads statuses. Legacy folders are retained;
    // failures warn and the job continues against what verified.
    {
        let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
        match atlas_core::map_artifacts::ensure_migrated(game, &options.data) {
            Ok(report) => {
                for artifact in &report.migrated {
                    send_log(
                        tx,
                        log,
                        format!(
                            "{} Migrated {} to modular Map Data.",
                            crate::format::elapsed_clock(started.elapsed()),
                            artifact.label()
                        ),
                    );
                }
                for warning in &report.warnings {
                    send_log(
                        tx,
                        log,
                        format!(
                            "{} {warning}",
                            crate::format::elapsed_clock(started.elapsed())
                        ),
                    );
                }
            }
            Err(error) => {
                send_log(
                    tx,
                    log,
                    format!(
                        "{} {error}",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
            }
        }
    }
    // Explicit Mesh Depth generation with its mesh and grid ready
    // needs no game folder, bootstrap or Python importer. Missing
    // prerequisites fall through to the artifact import below,
    // then generation runs in the same job.
    let explicit_generate = matches!(&options.mode, ImportMode::Profile(request)
    if request.action == "generate"
        && request.artifacts.iter().any(|artifact| {
            artifact.kind == atlas_core::map_artifacts::ArtifactKind::MeshDepth
        }));
    if explicit_generate {
        let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
        let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
        let requested = match &options.mode {
            ImportMode::Profile(request) => request.artifacts.clone(),
            _ => Vec::new(),
        };
        let plan = atlas_core::map_artifacts::plan_import(&requested, &statuses, true);
        if plan.prerequisites.is_empty() {
            let generate = options
                .mesh_depth
                .ok_or("Enable Mesh Depth in Settings, Unfinished first.")?;
            let result = generate_mesh_depth(&options, generate, true, tx, cancelled, started, log);
            log_final_measured_totals(&options, tx, log, started);
            return result;
        }
        if options.game.as_os_str().is_empty() {
            return Err(
                "Import the Mesh Depth mesh and grid first, or select your game installation so Atlas can import them."
                    .into(),
            );
        }
    }
    let bootstrap = options.root.join("distribution/bootstrap_tools.py");
    let importer = options.root.join("importer/import_game.py");
    let script_ok = |path: &Path| {
        std::fs::symlink_metadata(path)
            .is_ok_and(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
    };
    if !script_ok(&bootstrap) || !script_ok(&importer) {
        let missing = [&bootstrap, &importer]
            .into_iter()
            .filter(|path| !path.is_file())
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Atlas's importer resources are missing under {}. Missing: {missing}. Use the complete application package, or run a source build from inside its checkout.",
            options.root.display()
        ));
    }
    if let ImportMode::Profile(request) = &options.mode
        && request.action == "delete"
    {
        let mut command = crate::process::command(&options.python);
        root_env(&mut command, &options.home, options.game_id);
        command
            .arg("-u")
            .arg(&importer)
            .arg("--output")
            .arg(options.data.clone())
            .arg("--scratch")
            .arg(options.scratch.clone())
            .arg("--cancel-file")
            .arg(&cancel);
        profile_arguments(&mut command, request);
        run_command(&mut command, tx, cancelled, started, log)?;
        // Surgical delete: record suppressions so legacy migration
        // never resurrects the artifacts, and drop composed views
        // that included them. Dependents are retained.
        for artifact in &request.artifacts {
            if let Err(error) = atlas_core::map_artifacts::delete_artifact(&options.data, artifact)
            {
                send_log(
                    tx,
                    log,
                    format!(
                        "{} {error}",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
            }
        }
        return Ok(());
    }
    let mut command = crate::process::command(&options.python);
    root_env(&mut command, &options.home, options.game_id);
    command
        .arg("-u")
        .arg(bootstrap)
        .arg("--tools-dir")
        .arg(options.home.join("tools"))
        .arg("--json")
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
    let tools_before = measured_tree(&options.home.join("tools"));
    let bootstrap_started = std::time::Instant::now();
    let events = run_command(&mut command, tx, cancelled, started, log)?;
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
    let (config, python) =
        validate_bootstrap_ready(ready, &options.home, &options.root, &options.python)?;
    let mut command = crate::process::command(&python);
    root_env(&mut command, &options.home, options.game_id);
    command
        .arg("-u")
        .arg(importer)
        .arg("--terrain-source")
        .arg(if options.terrain_full {
            "full"
        } else {
            "mini2"
        })
        .arg("--terrain-resolution")
        .arg(options.terrain_resolution.to_string())
        .arg("--game")
        .arg(&options.game)
        .arg("--output")
        .arg(options.data.clone())
        .arg("--scratch")
        .arg(options.scratch.clone())
        .arg("--tool-config")
        .arg(config)
        .arg("--cancel-file")
        .arg(&cancel);
    if matches!(options.mode, ImportMode::Full) {
        command
            .arg("--setup-artifacts")
            .arg(atlas_core::map_artifacts::spec_string(
                "import",
                &options.selection.artifacts(),
                true,
            ));
        command.arg("--setup-sections").arg(
            options
                .setup_sections
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    command.arg("--game-id").arg(options.game_id);
    match &options.mode {
        ImportMode::Profile(request) if explicit_generate => {
            // Import only the missing prerequisites, then generate
            // below in this same job.
            let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
            let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
            let plan = atlas_core::map_artifacts::plan_import(&request.artifacts, &statuses, true);
            command
                .arg("--map-artifacts")
                .arg(atlas_core::map_artifacts::spec_string(
                    "import",
                    &plan.prerequisites,
                    true,
                ));
        }
        ImportMode::Profile(request) => {
            profile_arguments(&mut command, request);
        }
        ImportMode::Section(key)
            if matches!(key.as_str(), "terrain" | "mesh3d" | "terrain-colours") =>
        {
            // Routed core sections are modular artifacts now.
            let artifacts = crate::map_imports::section_artifacts(
                key,
                options.terrain_full,
                options.terrain_resolution,
            );
            command
                .arg("--map-artifacts")
                .arg(atlas_core::map_artifacts::spec_string(
                    "import", &artifacts, true,
                ));
        }
        ImportMode::Section(key) if matches!(key.as_str(), "map" | "all") => {
            // Setup-artifacts mode runs the core Map section beside
            // the artifacts; --section plus --map-artifacts would
            // dispatch to artifacts only and skip the core map.
            let artifacts = crate::map_imports::section_artifacts(
                key,
                options.terrain_full,
                options.terrain_resolution,
            );
            command
                .arg("--setup-artifacts")
                .arg(atlas_core::map_artifacts::spec_string(
                    "import", &artifacts, true,
                ));
            if key == "all" {
                let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
                command.arg("--setup-sections").arg(
                    crate::data_manager::default_setup_sections(game)
                        .into_iter()
                        .collect::<Vec<_>>()
                        .join(","),
                );
            }
        }
        mode => {
            if let Some(argument) = mode.argument() {
                command.arg(argument);
                if let ImportMode::Section(key) = mode {
                    command.arg(key);
                }
            }
        }
    }
    run_command(&mut command, tx, cancelled, started, log)?;
    if !options.data.join("manifest.json").is_file() {
        return Err("The importer finished without publishing a complete data manifest.".into());
    }
    // The map import has published. Mesh Depth generation runs in
    // the same queue job so completion reloads see the sidecar.
    // Explicit generation failure is the job's failure; opted-in
    // or regeneration failure warns instead of failing the import.
    if let Some(generate) = options.mesh_depth {
        generate_mesh_depth(
            &options,
            generate,
            explicit_generate,
            tx,
            cancelled,
            started,
            log,
        )?;
    } else if explicit_generate {
        return Err("Enable Mesh Depth in Settings, Unfinished first.".into());
    }
    log_final_measured_totals(&options, tx, log, started);
    Ok(())
}

/// Mesh Depth pairs this job generates: opted-in selection pairs,
/// explicit pairs, requested Mesh Depth artifacts, and existing
/// sidecars regenerated after a mesh/grid reimport.
fn mesh_depth_targets(options: &ImportOptions) -> Vec<(String, String)> {
    use atlas_core::map_artifacts::ArtifactKind;
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut push = |mesh: &str, grid: &str| {
        let pair = (mesh.to_owned(), grid.to_owned());
        if !targets.contains(&pair) {
            targets.push(pair);
        }
    };
    match &options.mode {
        ImportMode::Full => {
            for pair in options.selection.mesh_depth_pairs() {
                if let Some(grid) = &pair.grid_id {
                    push(&pair.id, grid);
                }
            }
        }
        ImportMode::Profile(request) => {
            if request.action == "delete" {
                return Vec::new();
            }
            for artifact in &request.artifacts {
                if artifact.kind == ArtifactKind::MeshDepth
                    && let Some(grid) = &artifact.grid_id
                {
                    push(&artifact.id, grid);
                }
            }
            if request.action == "reimport" && request.regenerate_dependents {
                let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
                let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
                let plan =
                    atlas_core::map_artifacts::plan_import(&request.artifacts, &statuses, true);
                for artifact in plan.regenerate {
                    if artifact.kind == ArtifactKind::MeshDepth
                        && let Some(grid) = &artifact.grid_id
                    {
                        push(&artifact.id, grid);
                    }
                }
            }
        }
        ImportMode::Section(key)
            if matches!(key.as_str(), "terrain" | "mesh3d" | "map" | "all")
                && !options.selection.mesh_depth.is_empty() =>
        {
            for artifact in crate::map_imports::section_artifacts(
                key,
                options.terrain_full,
                options.terrain_resolution,
            ) {
                if artifact.kind == ArtifactKind::Mesh
                    && let Some(grid) = atlas_core::map_artifacts::grid_id_for(&artifact.id)
                {
                    push(&artifact.id, &grid);
                }
            }
        }
        _ => {}
    }
    targets
}

/// A current sidecar at the requested resolution needs no work.
/// Explicit generation always regenerates.
fn mesh_depth_current(options: &ImportOptions, mesh: &str, grid: &str, resolution: usize) -> bool {
    let game = crate::game_profile::Game::from_id(options.game_id).unwrap_or_default();
    let statuses = atlas_core::map_artifacts::statuses_for(game, &options.data);
    let artifact = atlas_core::map_artifacts::ArtifactRef::mesh_depth(mesh, grid);
    statuses
        .get(&artifact)
        .is_some_and(|status| status.usable && status.mesh_depth_resolution == Some(resolution))
}

/// Generate sidecars for every target pair, into the composed
/// view, then publish each into its Mesh Depth artifact. With
/// `explicit`, failure is the operation's failure. After a map
/// import, failure only warns: the map data is already published
/// and must not be reported as a failed import.
#[allow(clippy::too_many_arguments)]
fn generate_mesh_depth(
    options: &ImportOptions,
    generate: crate::mesh_depth::GenerateOptions,
    explicit: bool,
    tx: &mpsc::SyncSender<Message>,
    cancelled: &Arc<AtomicBool>,
    started: std::time::Instant,
    log: &mut LogFile,
) -> Result<(), String> {
    // Global memory budget: concurrent lanes split the chosen Mesh
    // Depth budget instead of each claiming it in full.
    let mut generate = generate;
    let lanes = active_jobs().max(1);
    if lanes > 1 {
        generate.memory_mb = (generate.memory_mb / lanes).max(128);
    }
    let targets = mesh_depth_targets(options);
    if targets.is_empty() {
        return if explicit {
            Err("No Mesh Depth pair selected for generation.".into())
        } else {
            Ok(())
        };
    }
    let total = targets.len() as f32;
    let mut failures = Vec::new();
    for (index, (mesh, grid)) in targets.iter().enumerate() {
        let pair = format!("{mesh}--{grid}");
        let artifact = atlas_core::map_artifacts::ArtifactRef::mesh_depth(mesh, grid);
        let artifact_dir = artifact.dir(&options.data);
        if !explicit && mesh_depth_current(options, mesh, grid, generate.resolution) {
            let (bytes, files, unreadable) = measured_tree(&artifact_dir);
            log_measured_size(
                tx,
                log,
                started,
                serde_json::json!({
                    "format": "atlas-import-size/1",
                    "kind": "mesh-depth",
                    "map": pair,
                    "status": "already-current",
                    "resolution": generate.resolution,
                    "bytes": bytes,
                    "files": files,
                    "unreadable": unreadable,
                    "undercount": unreadable > 0,
                    "seconds": 0.0,
                }),
            );
            send_log(
                tx,
                log,
                format!(
                    "{} Mesh Depth: {pair} sidecar already current at {}.",
                    crate::format::elapsed_clock(started.elapsed()),
                    generate.resolution
                ),
            );
            continue;
        }
        send_log(
            tx,
            log,
            format!(
                "{} Mesh Depth: generating {pair} sidecar at {} × {}, memory budget {} MB. Fresh shading uses Desktop Classic; saved depth settings are preserved.",
                crate::format::elapsed_clock(started.elapsed()),
                generate.resolution,
                generate.resolution,
                generate.memory_mb
            ),
        );
        let _ = tx.try_send(Message::Scripts(serde_json::json!({
            "script_progress": 0.95,
            "steps": [{"name": "mesh-depth", "state": "active", "fraction": index as f32 / total}],
        })));
        let mut last_logged = -1.0f32;
        let generation_started = std::time::Instant::now();
        let result = atlas_core::map_artifacts::compose_view(&options.data, Some(grid), Some(mesh))
            .and_then(|view| {
                let manifest = crate::mesh_depth::generate(
                    &view,
                    generate,
                    &mut |fraction, label| {
                        let overall = (index as f32 + fraction.clamp(0.0, 1.0)) / total;
                        let _ = tx.try_send(Message::Progress(overall));
                        if fraction - last_logged >= 0.25 || fraction >= 1.0 {
                            last_logged = fraction;
                            send_log(
                                tx,
                                log,
                                format!(
                                    "{} {label} ({pair}, {}%)",
                                    crate::format::elapsed_clock(started.elapsed()),
                                    (fraction.clamp(0.0, 1.0) * 100.0) as usize
                                ),
                            );
                        }
                    },
                    cancelled,
                )?;
                atlas_core::map_artifacts::publish_mesh_depth(&options.data, mesh, grid, &view)?;
                // Recompose so the view links the published sidecar.
                let _ =
                    atlas_core::map_artifacts::compose_view(&options.data, Some(grid), Some(mesh));
                Ok(manifest)
            });
        match result {
            Ok(manifest) => {
                let (bytes, files, unreadable) = measured_tree(&artifact_dir);
                log_measured_size(
                    tx,
                    log,
                    started,
                    serde_json::json!({
                        "format": "atlas-import-size/1",
                        "kind": "mesh-depth",
                        "map": pair,
                        "status": "generated",
                        "resolution": manifest.resolution,
                        "bytes": bytes,
                        "files": files,
                        "unreadable": unreadable,
                        "undercount": unreadable > 0,
                        "manifest_compressed_bytes": manifest.compressed_bytes,
                        "seconds": generation_started.elapsed().as_secs_f64(),
                    }),
                );
                send_log(
                    tx,
                    log,
                    format!(
                        "{} Mesh Depth: {pair} sidecar ready, {} × {}, {}.",
                        crate::format::elapsed_clock(started.elapsed()),
                        manifest.resolution,
                        manifest.resolution,
                        crate::format::size_bytes(manifest.compressed_bytes)
                    ),
                );
            }
            Err(error) => {
                let cancelled_now =
                    cancelled.load(Ordering::Acquire) || error.to_lowercase().contains("cancel");
                let message = if cancelled_now {
                    format!(
                        "Mesh Depth generation cancelled for {pair}; the height grid will be used until a sidecar is generated in Import Data, Map Imports, Mesh Depth."
                    )
                } else {
                    format!(
                        "Mesh Depth generation failed for {pair}: {error}. The map import itself is complete and the height grid will be used; regenerate in Import Data, Map Imports, Mesh Depth."
                    )
                };
                send_log(
                    tx,
                    log,
                    format!(
                        "{} {message}",
                        crate::format::elapsed_clock(started.elapsed())
                    ),
                );
                let (bytes, files, unreadable) = measured_tree(&artifact_dir);
                log_measured_size(
                    tx,
                    log,
                    started,
                    serde_json::json!({
                        "format": "atlas-import-size/1",
                        "kind": "mesh-depth",
                        "map": pair,
                        "status": if cancelled_now { "cancelled" } else { "failed" },
                        "resolution": generate.resolution,
                        "bytes": bytes,
                        "files": files,
                        "unreadable": unreadable,
                        "undercount": unreadable > 0,
                        "seconds": generation_started.elapsed().as_secs_f64(),
                    }),
                );
                failures.push(message);
                if cancelled_now {
                    break;
                }
            }
        }
    }
    let _ = tx.try_send(Message::Scripts(serde_json::json!({
        "script_progress": 1.0,
        "steps": [{"name": "mesh-depth", "state": "done", "fraction": 1.0}],
    })));
    if explicit && !failures.is_empty() {
        return Err(failures.join(" "));
    }
    for failure in failures {
        let _ = tx.send(Message::Warning(failure));
    }
    Ok(())
}

pub(super) fn profile_arguments(command: &mut Command, request: &crate::map_imports::Request) {
    command
        .arg("--map-artifacts")
        .arg(atlas_core::map_artifacts::spec_string(
            &request.action,
            &request.artifacts,
            request.regenerate_dependents,
        ));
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

    #[test]
    fn mesh_depth_results_use_pair_failure_keys() {
        let attempted = vec![
            "map-artifact:mesh-depth:full-1m:full-1m".to_owned(),
            "map-artifact:mesh-depth:mini2-2m:mini2-2m".to_owned(),
        ];
        let results = option_results(
            "Mesh Depth: full-1m--full-1m sidecar ready, 8192 \u{d7} 8192, 1 GB.\n\
             Mesh Depth generation failed for mini2-2m--mini2-2m: boom.",
            &attempted,
        );
        assert!(results.contains(&("map-artifact:mesh-depth:full-1m:full-1m".into(), true)));
        assert!(results.contains(&("map-artifact:mesh-depth:mini2-2m:mini2-2m".into(), false)));
    }

    #[test]
    fn partial_import_marks_only_failed_and_clears_published() {
        // Terrain failed but crafting/events/base-planner published:
        // only the map profile options are Failed Import, and the
        // published sections clear previous failures despite the
        // overall import result being an error.
        let home = temp_home("partial-failures");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        for key in ["crafting", "event-entries", "base-planner"] {
            crate::import_failures::mark(&state, key, "previous failure").unwrap();
        }
        let log_path = home.join("import.log");
        std::fs::write(
            &log_path,
            "[00:00:09] Imported crafting\n\
             [00:02:14] Failed Import: map\n\
             [00:02:14] Failed Import: map-artifact:mesh:full-1m\n\
             [00:02:14] Failed Import: map-artifact:mapping:full-1m\n\
             [00:02:21] Imported events\n\
             [00:02:21] Imported event-entries\n\
             [00:02:21] Imported audio\n\
             [00:03:39] Imported base-planner\n\
             [00:03:39] Failed Import: planning\n",
        )
        .unwrap();
        let attempted: Vec<String> = [
            "crafting",
            "event-entries",
            "audio",
            "base-planner",
            "planning",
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
            &std::fs::read_to_string(&log_path).unwrap(),
            &Err("terrain failed".to_owned()),
            false,
            false,
        );
        for key in ["crafting", "event-entries", "audio", "base-planner"] {
            assert!(
                !crate::import_failures::failed_in_state(&state, key),
                "{key} published and must clear"
            );
        }
        for key in [
            "planning",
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
        let log_path = home.join("import.log");
        std::fs::write(
            &log_path,
            "[00:01:00] Failed Import: map\n\
             [00:01:00] Failed Import: map-artifact:mapping:full-1m\n\
             [00:01:00] Imported map-artifact:mesh:full-1m\n",
        )
        .unwrap();
        let attempted: Vec<String> = ["map-artifact:mesh:full-1m", "map-artifact:mapping:full-1m"]
            .iter()
            .map(|key| key.to_string())
            .collect();
        update_import_failures(
            &state,
            &attempted,
            &std::fs::read_to_string(&log_path).unwrap(),
            &Err("sampling failed".to_owned()),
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
            "[00:01:00] Imported crafting\n[00:01:01] Imported events\n",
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
            "[00:02:00] Failed Import: events\n[00:02:00] Failed Import: audio\n[00:02:00] Imported event-entries\n",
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
            &["planning".into()],
            "",
            &Err("Import cancelled.".into()),
            false,
            true,
        );
        assert!(!crate::import_failures::failed_in_state(&state, "planning"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn successful_tools_reimport_clears_every_part_failure() {
        let home = temp_home("tools-clear");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        for key in ["tools", "planning", "fragment-models", "field-guide"] {
            crate::import_failures::mark(&state, key, "previous failure").unwrap();
        }
        let attempted =
            crate::data_manager::section_option_keys(atlas_core::Game::Subnautica, "tools");
        update_import_failures(
            &state,
            &attempted,
            "[00:01:00] Imported tools\n\
             [00:01:00] Imported planning\n\
             [00:01:00] Imported fragment-models\n\
             [00:01:00] Imported field-guide\n",
            &Ok(()),
            false,
            false,
        );
        for key in ["tools", "planning", "field-guide"] {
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
    fn mode_labels_are_filename_safe() {
        assert_eq!(
            ImportMode::Section("event entries".into()).log_label(),
            "section-event entries"
        );
        assert_eq!(log_label("section-event entries"), "section-event-entries");
        assert_eq!(log_label("///"), "unknown");
    }
}
