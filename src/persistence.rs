//! Atomic writes for user preferences and progress. Failures are shown before exit.
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
static ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static NOTICES: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Poison-tolerant lock: reporting an error must never crash
/// because an earlier panic poisoned the queue.
fn lock(queue: &Mutex<Vec<String>>) -> std::sync::MutexGuard<'_, Vec<String>> {
    queue.lock().unwrap_or_else(|e| e.into_inner())
}
/// Bound retained notices/errors: a repeated failure (for example a
/// corrupt state file read every frame) must not grow memory or spam
/// stderr without limit. Exact duplicates are dropped; once the cap
/// is reached further distinct messages are suppressed behind one
/// marker. Returns whether the message was newly retained.
fn push_capped(queue: &mut Vec<String>, message: String) -> bool {
    const MAX_RETAINED: usize = 50;
    const SUPPRESSED: &str = "Further notices were suppressed.";
    if queue.iter().any(|existing| existing == &message) {
        return false;
    }
    if queue.len() >= MAX_RETAINED {
        if queue.last().is_some_and(|last| last != SUPPRESSED) {
            // Reserve the final slot for the suppression marker.
            queue.truncate(MAX_RETAINED - 1);
            queue.push(SUPPRESSED.into());
            eprintln!("{SUPPRESSED}");
        }
        return false;
    }
    queue.push(message);
    true
}
pub fn notice(message: String) {
    let mut notices = lock(&NOTICES);
    if push_capped(&mut notices, message.clone()) {
        eprintln!("{message}");
    }
}
/// Drain user-visible notices recorded while loading state (for example a
/// corrupt file backed up at startup), so the app can show them in-window
/// instead of only in the exit dialog.
pub fn take_notices() -> Vec<String> {
    std::mem::take(&mut *lock(&NOTICES))
}
/// Move a state file that could not be loaded aside, untouched, so the
/// defaults that replace it in memory can never overwrite the only copy.
/// The backup sits beside the original as `<name>.corrupt-<unix time>`.
pub fn backup_unreadable(path: &Path) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "state".into());
    for suffix in 0..100 {
        let backup = path.with_file_name(if suffix == 0 {
            format!("{name}.corrupt-{stamp}")
        } else {
            format!("{name}.corrupt-{stamp}-{suffix}")
        });
        if backup.exists() {
            continue;
        }
        return std::fs::rename(path, &backup)
            .or_else(|_| std::fs::copy(path, &backup).map(|_| ()))
            .map(|_| backup)
            .map_err(|e| e.to_string());
    }
    Err("too many existing backups".into())
}
/// Load one piece of persisted user state.
///
/// A missing file is a first run and yields `fallback` quietly. A file
/// that exists but cannot be read or parsed is backed up beside the
/// original (see `backup_unreadable`) and reported through
/// `take_notices`/`report_errors`, instead of being silently replaced
/// with defaults and then overwritten on exit.
pub fn load_state<T: serde::de::DeserializeOwned>(path: &Path, fallback: T) -> T {
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > 64 * 1024 * 1024) {
        report_unreadable(path, "file is unexpectedly large");
        return fallback;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return fallback,
        Err(error) => {
            report_unreadable(path, &error.to_string());
            return fallback;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => {
            report_unreadable(path, &error.to_string());
            fallback
        }
    }
}
fn report_unreadable(path: &Path, error: &str) {
    match backup_unreadable(path) {
        Ok(backup) => notice(format!(
            "{} could not be loaded ({error}). The original was kept as {} and defaults are being used, so nothing was overwritten.",
            path.display(),
            backup.display()
        )),
        Err(backup_error) => notice(format!(
            "{} could not be loaded ({error}), and it could not be backed up either ({backup_error}). Defaults are being used; the original file was left in place.",
            path.display()
        )),
    }
}
pub fn save(path: &Path, value: &impl serde::Serialize) {
    if let Err(error) = write_json(path, value) {
        push_capped(&mut lock(&ERRORS), format!("{}: {error}", path.display()));
    }
}
/// Serialize before touching the destination; replace it only after a complete flush.
pub fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value).map_err(|e| e.to_string())?;
    write_bytes(path, &bytes)
}
/// Reserve a new file without overwriting existing plans. Remove only files we created.
pub fn create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = std::fs::remove_file(path);
    }
    result
}
pub fn write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = parent.join(format!(".atlas-state-{}-{stamp}.tmp", std::process::id()));
    // If reservation fails, do not remove a file another writer may own.
    create_new(&temp, bytes).map_err(|e| e.to_string())?;
    let result = replace(&temp, path);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map_err(|e| e.to_string())
}
#[cfg(not(windows))]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}
#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    // SAFETY: both paths are NUL-terminated wide strings alive for the call; flags are documented MoveFileExW constants.
    unsafe extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both paths are NUL-terminated wide strings alive for the call; flags are documented MoveFileExW constants.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0x1 | 0x8) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub fn report_errors() {
    let errors = std::mem::take(&mut *lock(&ERRORS));
    // Notices the app did not already show in-window (for example a
    // corrupt state file backed up during a later profile switch).
    let notices = take_notices();
    if errors.is_empty() && notices.is_empty() {
        return;
    }
    let mut sections = Vec::new();
    if !notices.is_empty() {
        sections.push(notices.join("\n"));
    }
    if !errors.is_empty() {
        sections.push(format!(
            "Atlas could not save some changes. Existing saved files were preserved.\n\n{}",
            errors.join("\n")
        ));
    }
    let message = sections.join("\n\n");
    eprintln!("{message}");
    crate::dialogs::show_error(&message);
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_files_never_replace_existing_content_and_failed_replacements_clean_up() {
        let dir = std::env::temp_dir().join(format!("atlas-reserve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("plan.json");
        create_new(&path, b"original").unwrap();
        assert_eq!(
            create_new(&path, b"replacement").unwrap_err().kind(),
            std::io::ErrorKind::AlreadyExists
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
        let blocked = dir.join("directory");
        std::fs::create_dir(&blocked).unwrap();
        assert!(write_bytes(&blocked, b"replacement").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }
    fn temp_dir(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("atlas-{name}-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    #[test]
    fn notices_are_deduped_and_capped() {
        let mut queue = Vec::new();
        assert!(push_capped(&mut queue, "same".into()));
        assert!(!push_capped(&mut queue, "same".into()));
        for index in 0..200 {
            push_capped(&mut queue, format!("notice {index}"));
        }
        assert_eq!(queue.len(), 50);
        assert_eq!(queue.last().unwrap(), "Further notices were suppressed.");
    }
    #[test]
    fn corrupt_state_is_backed_up_not_overwritten() {
        let dir = temp_dir("corrupt-state");
        let path = dir.join("crafting.json");
        std::fs::write(&path, b"{\"selected\": {\"peeper\": 2}").unwrap();
        let loaded: Vec<String> = load_state(&path, vec!["default".into()]);
        assert_eq!(loaded, ["default"]);
        // The corrupt original survives byte-for-byte beside the state
        // file, so the defaults saved on exit cannot destroy it.
        assert!(!path.exists());
        let backups: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        assert!(
            backups[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("crafting.json.corrupt-"),
            "{backups:?}"
        );
        assert_eq!(
            std::fs::read(&backups[0]).unwrap(),
            b"{\"selected\": {\"peeper\": 2}"
        );
        assert!(
            take_notices()
                .iter()
                .any(|n| n.contains("crafting.json") && n.contains("corrupt-")),
            "corrupt load must be reported, not silent"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn missing_and_valid_state_load_quietly() {
        let dir = temp_dir("valid-state");
        let path = dir.join("visited.json");
        let loaded: Vec<String> = load_state(&path, vec!["default".into()]);
        assert_eq!(loaded, ["default"]);
        assert!(!path.exists(), "missing state must not create a backup");
        std::fs::write(&path, b"[\"kelp\"]").unwrap();
        let loaded: Vec<String> = load_state(&path, Vec::new());
        assert_eq!(loaded, ["kelp"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"[\"kelp\"]");
        assert!(
            take_notices().iter().all(|n| !n.contains("visited.json")),
            "valid/missing state must not raise a notice"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn replacement_preserves_previous_file_on_serialization_failure() {
        struct Broken;
        impl serde::Serialize for Broken {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("failed"))
            }
        }
        let dir = std::env::temp_dir().join(format!("atlas-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.json");
        write_json(&path, &vec![1]).unwrap();
        write_json(&path, &vec![2]).unwrap();
        assert!(write_json(&path, &Broken).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[\n  2\n]");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
