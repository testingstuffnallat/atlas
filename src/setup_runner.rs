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
            Self::Profile(_) => {
                "Import or remove one independently saved map. Other saved maps and core data are preserved."
            }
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
                format!("profile-{}-{}-{}", request.id, request.part, request.action)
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
    pub(super) setup_maps: std::collections::BTreeSet<String>,
    pub(super) setup_textures: std::collections::BTreeSet<String>,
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
fn root_env(command: &mut Command, home: &Path, game_id: &str) {
    // Per-game temp: two games importing at once must not share
    // TMPDIR, where helpers may use fixed file names.
    let tmp = home.join("tmp").join(game_id);
    let _ = std::fs::create_dir_all(&tmp);
    command
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp)
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("DOTNET_CLI_HOME", home.join("tools/dotnet-home"))
        .env("NUGET_PACKAGES", home.join("tools/nuget"))
        .env("PIP_CACHE_DIR", home.join("tools/pip-cache"))
        .env("PYTHONDONTWRITEBYTECODE", "1");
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
const MAX_LOG_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RETAINED_EVENTS: usize = 200;
const MAX_RETAINED_ERRORS: usize = 200;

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
    #[cfg(test)]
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
                "Another import is running; this run writes its historical log only,                  and atlas-import.log stays with the first import."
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
        }
    }
    fn write_line(&mut self, line: &str) {
        if self.capped {
            return;
        }
        let bytes = line.len() as u64 + 1;
        if self.written.saturating_add(bytes) > MAX_LOG_FILE_BYTES {
            self.capped = true;
            for file in &mut self.files {
                let _ = writeln!(
                    file,
                    "[Atlas: import log file capped at {} MiB; further lines are shown in the app only]",
                    MAX_LOG_FILE_BYTES / (1024 * 1024)
                );
                let _ = file.flush();
            }
            return;
        }
        for file in &mut self.files {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
        self.written += bytes;
    }
}

/// One log line to both destinations: file first, so a line visible in
/// the UI is already on disk if the app dies.
fn send_log(tx: &mpsc::SyncSender<Message>, log: &mut LogFile, line: String) {
    log.write_line(&line);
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
pub(super) fn import_queue() -> &'static mpsc::Sender<QueuedImport> {
    static QUEUE: OnceLock<mpsc::Sender<QueuedImport>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<QueuedImport>();
        thread::spawn(move || {
            let mut lanes: std::collections::HashMap<&'static str, mpsc::Sender<QueuedImport>> =
                std::collections::HashMap::new();
            while let Ok(job) = receiver.recv() {
                let lane = lanes.entry(job.options.game_id).or_insert_with(|| {
                    let (lane_sender, lane_receiver) = mpsc::channel::<QueuedImport>();
                    thread::spawn(move || {
                        while let Ok(job) = lane_receiver.recv() {
                            run_queued_import(job);
                        }
                    });
                    lane_sender
                });
                if lane.send(job).is_err() {
                    break;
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
        run_import(job.options, &job.sender, &job.cancelled)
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
    let state_dir = options
        .data
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| options.home.clone());
    let deleting =
        matches!(&options.mode, ImportMode::Profile(request) if request.action == "delete");
    // Failure marking reads this job's own archive: the latest-copy
    // log may belong to another game's concurrent import.
    let log_path = log
        .archive_path()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| options.log_file.clone());
    let result = run_import_inner(options, tx, cancelled, started, &mut log);
    update_import_failures(&state_dir, &attempted, &log_path, &result, deleting);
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
    match &options.mode {
        ImportMode::Full => {
            let mut keys: Vec<_> = options.setup_sections.iter().cloned().collect();
            for id in &options.setup_maps {
                keys.push(format!("map:{id}:mesh"));
                if options.setup_textures.contains(id) {
                    keys.push(format!("map:{id}:textures"));
                }
            }
            keys
        }
        ImportMode::Encyclopedia => vec!["encyclopedia".into()],
        ImportMode::Crafting => vec!["crafting".into()],
        ImportMode::Events => vec!["events".into(), "event-entries".into(), "audio".into()],
        ImportMode::Section(key) => vec![key.clone()],
        ImportMode::Profile(request) => {
            let ids: Vec<_> = if request.id == "all" {
                crate::map_imports::options()
                    .into_iter()
                    .map(|o| o.id)
                    .collect()
            } else {
                vec![request.id.clone()]
            };
            let parts: Vec<&str> = match request.part.as_str() {
                "all" => vec!["mesh", "textures"],
                part => vec![part],
            };
            ids.into_iter()
                .flat_map(|id| parts.iter().map(move |part| format!("map:{id}:{part}")))
                .collect()
        }
    }
}

/// Expand one importer result token to the attempted options it covers.
///
/// The importer names exact user-facing options (`event-entries`,
/// `audio`, `map:<profile>:mesh`, ...). The combined `events` section
/// covers both event options. Generic `map`/`map-mesh`/`map-textures`
/// tokens are section-level only: the setup map node also emits the
/// exact profile options, and expanding the generic token would mark
/// or clear every selected profile for one profile's outcome.
fn expand_option_token(token: &str, attempted: &[String]) -> Vec<String> {
    if token == "events" {
        return attempted
            .iter()
            .filter(|key| matches!(key.as_str(), "events" | "event-entries" | "audio"))
            .cloned()
            .collect();
    }
    if attempted.iter().any(|key| key == token) {
        return vec![token.to_owned()];
    }
    Vec::new()
}

fn option_result_keys(log: &str, marker: &str, attempted: &[String]) -> Vec<String> {
    let mut keys = Vec::new();
    for line in log.lines() {
        let Some(rest) = line.split(marker).nth(1) else {
            continue;
        };
        let Some(token) = rest.split_whitespace().next() else {
            continue;
        };
        for key in expand_option_token(token, attempted) {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

fn update_import_failures(
    state_dir: &Path,
    attempted: &[String],
    log_path: &Path,
    result: &Result<(), String>,
    deleting: bool,
) {
    if deleting {
        if result.is_ok() {
            crate::import_failures::clear(state_dir, attempted.iter().cloned());
        }
        return;
    }
    let log = std::fs::read_to_string(log_path).unwrap_or_default();
    // Exact per-option result lines, not substring matches: a partial
    // import publishes some sections and fails others, and only the
    // genuinely failed options may be marked Failed Import. Sections
    // that published clear any previous failure even when the overall
    // import failed; attempted options with no result line (never
    // reached) keep their previous state.
    let mut failed = option_result_keys(&log, "Failed Import: ", attempted);
    for key in attempted {
        if !failed.contains(key)
            && log.contains(&format!(
                "Mesh Depth generation failed for {}",
                key.trim_start_matches("map:")
                    .trim_end_matches(":mesh-depth")
            ))
        {
            failed.push(key.clone());
        }
    }
    let succeeded = option_result_keys(&log, "Imported ", attempted);
    if result.is_err()
        && failed.is_empty()
        && attempted.len() == 1
        && !succeeded.contains(&attempted[0])
    {
        failed = attempted.to_vec();
    }
    for key in &failed {
        crate::import_failures::mark(
            state_dir,
            key,
            result
                .as_ref()
                .err()
                .map(String::as_str)
                .unwrap_or("Failed Import"),
        );
    }
    crate::import_failures::clear(
        state_dir,
        attempted
            .iter()
            .filter(|key| !failed.contains(key) && (result.is_ok() || succeeded.contains(key)))
            .cloned(),
    );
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

fn measured_tree(path: &Path) -> (u64, u64) {
    fn walk(path: &Path, bytes: &mut u64, files: &mut u64) {
        let Ok(metadata) = std::fs::symlink_metadata(path) else {
            return;
        };
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    walk(&entry.path(), bytes, files);
                }
            }
        } else if metadata.is_file() || metadata.file_type().is_symlink() {
            *bytes = bytes.saturating_add(metadata.len());
            *files = files.saturating_add(1);
        }
    }
    let mut bytes = 0;
    let mut files = 0;
    walk(path, &mut bytes, &mut files);
    (bytes, files)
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
    let (data_bytes, data_files) = measured_tree(&options.data);
    let (tools_bytes, tools_files) = measured_tree(&options.home.join("tools"));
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
    // Explicit Mesh Depth generation uses the already imported
    // mesh: no game folder, bootstrap or Python importer.
    if let ImportMode::Profile(request) = &options.mode
        && request.part == "mesh-depth"
        && request.action == "generate"
    {
        let generate = options
            .mesh_depth
            .ok_or("Enable Mesh Depth in Settings, Unfinished first.")?;
        let result = generate_mesh_depth(&options, generate, true, tx, cancelled, started, log);
        log_final_measured_totals(&options, tx, log, started);
        return result;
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
        command.arg("--setup-maps").arg(
            options
                .setup_maps
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(","),
        );
        command.arg("--setup-textures").arg(
            options
                .setup_textures
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(","),
        );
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
    if let Some(argument) = options.mode.argument() {
        command.arg(argument);
        if let ImportMode::Section(key) = &options.mode {
            command.arg(key);
        }
    }
    if let ImportMode::Profile(request) = &options.mode {
        profile_arguments(&mut command, request);
    }
    run_command(&mut command, tx, cancelled, started, log)?;
    if !options.data.join("manifest.json").is_file() {
        return Err("The importer finished without publishing a complete data manifest.".into());
    }
    // The map import has published. Mesh Depth generation runs in
    // the same queue job so completion reloads see the sidecar,
    // and its failure warns instead of failing the import.
    if let Some(generate) = options.mesh_depth {
        generate_mesh_depth(&options, generate, false, tx, cancelled, started, log)?;
    }
    log_final_measured_totals(&options, tx, log, started);
    Ok(())
}

fn mesh_depth_targets(options: &ImportOptions) -> Vec<(String, PathBuf)> {
    let profile = |id: &str| {
        (
            id.to_owned(),
            crate::map_imports::root_for(&options.data, id),
        )
    };
    match &options.mode {
        ImportMode::Full => crate::map_imports::options()
            .into_iter()
            .filter(|option| options.setup_maps.contains(&option.id))
            .map(|option| profile(&option.id))
            .collect(),
        ImportMode::Profile(request) => {
            if request.action == "delete"
                || !matches!(request.part.as_str(), "mesh" | "all" | "mesh-depth")
            {
                return Vec::new();
            }
            if request.id == "all" {
                crate::map_imports::options()
                    .into_iter()
                    .map(|option| profile(&option.id))
                    .collect()
            } else {
                vec![profile(&request.id)]
            }
        }
        ImportMode::Section(key)
            if matches!(key.as_str(), "terrain" | "mesh3d" | "map" | "all") =>
        {
            vec![("legacy".into(), options.data.clone())]
        }
        _ => Vec::new(),
    }
}

/// A current sidecar at the requested resolution needs no work.
/// Explicit generation always regenerates.
fn mesh_depth_current(root: &Path, resolution: usize) -> bool {
    let Ok(bytes) = std::fs::read(root.join("metadata.json")) else {
        return false;
    };
    if bytes.len() > 64 * 1024 * 1024 {
        return false;
    }
    let Ok(meta) = serde_json::from_slice::<atlas_core::Metadata>(&bytes) else {
        return false;
    };
    let (sidecar, status) = crate::mesh_depth::discover(root, &meta);
    status.is_available() && sidecar.is_some_and(|sidecar| sidecar.resolution() == resolution)
}

/// Keep `profile.json` size accounting honest after generation:
/// the sidecar is classified separately from mesh and textures.
fn update_profile_record(root: &Path, manifest: &crate::mesh_depth::Manifest) {
    let path = root.join("profile.json");
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    let Ok(mut doc) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return;
    };
    let previous = doc["mesh_depth_bytes"].as_u64().unwrap_or(0);
    let total = doc["bytes"].as_u64().unwrap_or(0);
    doc["bytes"] = (total.saturating_sub(previous) + manifest.compressed_bytes).into();
    doc["mesh_depth_ready"] = true.into();
    doc["mesh_depth_bytes"] = manifest.compressed_bytes.into();
    doc["mesh_depth_resolution"] = manifest.resolution.into();
    let _ = crate::persistence::write_json(&path, &doc);
}

/// Generate sidecars for every target. With `explicit`, failure is
/// the operation's failure. After a map import, failure only warns:
/// the map data is already published and must not be reported as a
/// failed import.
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
    let targets = mesh_depth_targets(options);
    if targets.is_empty() {
        return if explicit {
            Err("No map import selected for Mesh Depth generation.".into())
        } else {
            Ok(())
        };
    }
    let total = targets.len() as f32;
    let mut failures = Vec::new();
    for (index, (id, root)) in targets.iter().enumerate() {
        if !explicit && mesh_depth_current(root, generate.resolution) {
            let (bytes, files) = measured_tree(&root.join("mesh-depth"));
            log_measured_size(
                tx,
                log,
                started,
                serde_json::json!({
                    "format": "atlas-import-size/1",
                    "kind": "mesh-depth",
                    "map": id,
                    "status": "already-current",
                    "resolution": generate.resolution,
                    "bytes": bytes,
                    "files": files,
                    "seconds": 0.0,
                }),
            );
            send_log(
                tx,
                log,
                format!(
                    "{} Mesh Depth: {id} sidecar already current at {}.",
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
                "{} Mesh Depth: generating {id} sidecar at {} × {}, memory budget {} MB. Fresh shading uses Desktop Classic; saved depth settings are preserved.",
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
        let result = crate::mesh_depth::generate(
            root,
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
                            "{} {label} ({id}, {}%)",
                            crate::format::elapsed_clock(started.elapsed()),
                            (fraction.clamp(0.0, 1.0) * 100.0) as usize
                        ),
                    );
                }
            },
            cancelled,
        );
        match result {
            Ok(manifest) => {
                update_profile_record(root, &manifest);
                let (bytes, files) = measured_tree(&root.join("mesh-depth"));
                log_measured_size(
                    tx,
                    log,
                    started,
                    serde_json::json!({
                        "format": "atlas-import-size/1",
                        "kind": "mesh-depth",
                        "map": id,
                        "status": "generated",
                        "resolution": manifest.resolution,
                        "bytes": bytes,
                        "files": files,
                        "manifest_compressed_bytes": manifest.compressed_bytes,
                        "seconds": generation_started.elapsed().as_secs_f64(),
                    }),
                );
                send_log(
                    tx,
                    log,
                    format!(
                        "{} Mesh Depth: {id} sidecar ready, {} × {}, {}.",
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
                        "Mesh Depth generation cancelled for {id}; the height grid will be used until a sidecar is generated in Import Data, Map Imports, Mesh Depth."
                    )
                } else {
                    format!(
                        "Mesh Depth generation failed for {id}: {error}. The map import itself is complete and the height grid will be used; regenerate in Import Data, Map Imports, Mesh Depth."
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
                let (bytes, files) = measured_tree(&root.join("mesh-depth"));
                log_measured_size(
                    tx,
                    log,
                    started,
                    serde_json::json!({
                        "format": "atlas-import-size/1",
                        "kind": "mesh-depth",
                        "map": id,
                        "status": if cancelled_now { "cancelled" } else { "failed" },
                        "resolution": generate.resolution,
                        "bytes": bytes,
                        "files": files,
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
        .arg("--map-profile")
        .arg(&request.id)
        .arg("--profile-part")
        .arg(&request.part)
        .arg("--profile-action")
        .arg(&request.action);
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
    fn partial_import_marks_only_failed_and_clears_published() {
        // Terrain failed but crafting/events/base-planner published:
        // only the map profile options are Failed Import, and the
        // published sections clear previous failures despite the
        // overall import result being an error.
        let home = temp_home("partial-failures");
        let state = home.join("state");
        std::fs::create_dir_all(&state).unwrap();
        for key in ["crafting", "event-entries", "base-planner"] {
            crate::import_failures::mark(&state, key, "previous failure");
        }
        let log_path = home.join("import.log");
        std::fs::write(
            &log_path,
            "[00:00:09] Imported crafting\n\
             [00:02:14] Failed Import: map\n\
             [00:02:14] Failed Import: map:full-1m:mesh\n\
             [00:02:14] Failed Import: map:full-1m:textures\n\
             [00:02:21] Imported events\n\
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
            "map:full-1m:mesh",
            "map:full-1m:textures",
            "map:mini2-2m:mesh",
        ]
        .iter()
        .map(|key| key.to_string())
        .collect();
        update_import_failures(
            &state,
            &attempted,
            &log_path,
            &Err("terrain failed".to_owned()),
            false,
        );
        for key in ["crafting", "event-entries", "audio", "base-planner"] {
            assert!(
                !crate::import_failures::failed_in_state(&state, key),
                "{key} published and must clear"
            );
        }
        for key in ["planning", "map:full-1m:mesh", "map:full-1m:textures"] {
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
        crate::import_failures::mark(&state, "map:full-1m:mesh", "previous");
        let log_path = home.join("import.log");
        std::fs::write(
            &log_path,
            "[00:01:00] Failed Import: map\n\
             [00:01:00] Failed Import: map:full-1m:textures\n\
             [00:01:00] Imported map:full-1m:mesh\n",
        )
        .unwrap();
        let attempted: Vec<String> = ["map:full-1m:mesh", "map:full-1m:textures"]
            .iter()
            .map(|key| key.to_string())
            .collect();
        update_import_failures(
            &state,
            &attempted,
            &log_path,
            &Err("sampling failed".to_owned()),
            false,
        );
        assert!(!crate::import_failures::failed_in_state(
            &state,
            "map:full-1m:mesh"
        ));
        assert!(crate::import_failures::failed_in_state(
            &state,
            "map:full-1m:textures"
        ));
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
