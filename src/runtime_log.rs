//! Opt-in runtime diagnostics, enabled only by the `--log` launch flag.
//!
//! Without `--log` nothing is opened or written and every call site is a
//! single `OnceLock` check: the field-building closure is never invoked, so
//! there is no formatting or allocation overhead in normal use.
//!
//! With `--log`, structured JSON lines (one event per line) are appended to
//! `atlas-runtime.log` in the Atlas app folder, or to `--log=<path>` /
//! `--log <path>` when a path is given. Each line carries `ts_unix_ms`,
//! `elapsed_ms` since launch, and an `event` name, plus event fields. This
//! is for diagnosing map/profile/terrain-texture loading from a log the
//! user can send back; it is separate from the import log.

use std::{
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Log {
    file: Mutex<std::fs::File>,
    started: Instant,
    path: PathBuf,
}

static LOG: OnceLock<Option<Log>> = OnceLock::new();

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

/// Initialise from process arguments. Call once, early in `main`.
/// A failure to open the log file is reported on stderr and otherwise
/// ignored: diagnostics must never stop the app from starting.
pub fn init(default_path: PathBuf) {
    let requested = parse_args(std::env::args().skip(1));
    let log = requested.and_then(|path| {
        let path = path.unwrap_or(default_path);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            let _ = std::fs::create_dir_all(parent);
        }
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => Some(Log {
                file: Mutex::new(file),
                started: Instant::now(),
                path,
            }),
            Err(error) => {
                eprintln!("Atlas: cannot open runtime log {}: {error}", path.display());
                None
            }
        }
    });
    let _ = LOG.set(log);
    if enabled() {
        event("app.start", || {
            serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "log_path": path().map(|p| p.display().to_string()),
                "pid": std::process::id(),
            })
        });
    }
}

pub fn enabled() -> bool {
    LOG.get().is_some_and(|log| log.is_some())
}

pub fn path() -> Option<PathBuf> {
    LOG.get()
        .and_then(|log| log.as_ref())
        .map(|log| log.path.clone())
}

/// Record one structured event. `fields` is only called when logging is
/// enabled, so call sites can build JSON freely without paying for it in
/// normal launches.
pub fn event(name: &str, fields: impl FnOnce() -> serde_json::Value) {
    let Some(Some(log)) = LOG.get() else {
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
        // LOG is unset in this test process unless another test initialised
        // it; either way the closure must not run while disabled.
        if !enabled() {
            event("test.disabled", || panic!("fields built while disabled"));
        }
    }
}
