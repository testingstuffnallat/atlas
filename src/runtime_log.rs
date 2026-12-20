//! Opt-in runtime diagnostics.
//!
//! Enabled by the `--log` launch flag or Settings → Debug → Runtime
//! Log. Either way the choice is persisted in `debug-options.json`, so
//! a launch with `--log` keeps logging on later launches without the
//! flag, until it is switched off in Settings. Toggling in Settings
//! takes effect immediately, without a restart.
//!
//! While disabled nothing is opened or written and every call site is
//! a single atomic check: the field-building closure is never invoked,
//! so there is no formatting or allocation overhead in normal use.
//!
//! While enabled, structured JSON lines (one event per line) are
//! appended to `atlas-runtime.log` in the Atlas app folder, or to
//! `--log=<path>` / `--log <path>` when a path is given. Each line
//! carries `ts_unix_ms`, `elapsed_ms` since launch, and an `event`
//! name, plus event fields. This is for diagnosing
//! map/profile/terrain-texture loading from a log the user can send
//! back; it is separate from the import log.

use std::{
    fs::OpenOptions,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Log {
    file: Mutex<std::fs::File>,
    started: Instant,
    path: PathBuf,
}

static LOG: OnceLock<Mutex<Option<Log>>> = OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static STARTED: OnceLock<Instant> = OnceLock::new();

fn state() -> &'static Mutex<Option<Log>> {
    LOG.get_or_init(|| Mutex::new(None))
}

/// Parse `--log`, `--log=<path>` and `--log <path>` from launch arguments.
/// Returns `None` when the flag is absent, `Some(None)` for the default
/// location, and `Some(Some(path))` for an explicit path.
fn parse_args(args: impl Iterator<Item = String>) -> Option<Option<PathBuf>> {
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        if arg == "--log" {
            return Some(match args.peek() {
                Some(next) if !next.starts_with("--") => Some(PathBuf::from(args.next().unwrap())),
                _ => None,
            });
        }
        if let Some(path) = arg.strip_prefix("--log=") {
            return Some(Some(PathBuf::from(path)));
        }
    }
    None
}

/// Whether this launch was given `--log`, and with which path. `main`
/// uses this to persist the choice before initialising.
pub fn launch_request() -> Option<Option<PathBuf>> {
    parse_args(std::env::args().skip(1))
}

fn open(path: &Path) -> Option<Log> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        let _ = std::fs::create_dir_all(parent);
    }
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(file) => Some(Log {
            file: Mutex::new(file),
            started: *STARTED.get_or_init(Instant::now),
            path: path.to_path_buf(),
        }),
        Err(error) => {
            eprintln!("Atlas: cannot open runtime log {}: {error}", path.display());
            None
        }
    }
}

/// Initialise once, early in `main`, from the persisted debug options
/// (already updated for any `--log` on this launch). A failure to open
/// the log file is reported on stderr and otherwise ignored:
/// diagnostics must never stop the app from starting.
pub fn init(enabled: bool, path: PathBuf) {
    STARTED.get_or_init(Instant::now);
    if enabled {
        set_enabled(true, &path);
        if self::enabled() {
            event("app.start", || {
                serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "log_path": self::path().map(|p| p.display().to_string()),
                    "pid": std::process::id(),
                })
            });
        }
    }
}

/// Switch logging on or off immediately (Settings → Debug). Turning it
/// on opens `path` for appending; turning it off closes the file.
/// Returns whether logging is now actually on, which is false if the
/// file could not be opened.
pub fn set_enabled(enabled: bool, path: &Path) -> bool {
    let mut log = state().lock().unwrap();
    if enabled {
        if log.as_ref().is_none_or(|log| log.path != path) {
            *log = open(path);
        }
    } else {
        *log = None;
    }
    let on = log.is_some();
    ENABLED.store(on, Ordering::Release);
    on
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Acquire)
}

pub fn path() -> Option<PathBuf> {
    state().lock().unwrap().as_ref().map(|log| log.path.clone())
}

/// Record one structured event. `fields` is only called when logging is
/// enabled, so call sites can build JSON freely without paying for it in
/// normal launches.
pub fn event(name: &str, fields: impl FnOnce() -> serde_json::Value) {
    if !enabled() {
        return;
    }
    let log = state().lock().unwrap();
    let Some(log) = log.as_ref() else {
        return;
    };
    let mut record = match fields() {
        serde_json::Value::Object(map) => map,
        other => {
            let mut map = serde_json::Map::new();
            map.insert("value".into(), other);
            map
        }
    };
    record.insert(
        "ts_unix_ms".into(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
            .into(),
    );
    record.insert(
        "elapsed_ms".into(),
        (log.started.elapsed().as_millis() as u64).into(),
    );
    record.insert("event".into(), name.into());
    if let Ok(mut file) = log.file.lock() {
        let _ = writeln!(file, "{}", serde_json::Value::Object(record));
        let _ = file.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Option<Option<PathBuf>> {
        parse_args(args.iter().map(|a| a.to_string()))
    }

    #[test]
    fn log_flag_is_opt_in() {
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&["--mcp"]), None);
        assert_eq!(parse(&["--log"]), Some(None));
        assert_eq!(parse(&["--log", "--mcp"]), Some(None));
        assert_eq!(
            parse(&["--log=/tmp/atlas.log"]),
            Some(Some(PathBuf::from("/tmp/atlas.log")))
        );
        assert_eq!(
            parse(&["--mcp", "--log", "/tmp/atlas.log"]),
            Some(Some(PathBuf::from("/tmp/atlas.log")))
        );
    }

    #[test]
    fn disabled_log_never_builds_fields() {
        // Other tests may toggle the global log; only assert while off.
        if !enabled() {
            event("test.disabled", || panic!("fields built while disabled"));
        }
    }
}
