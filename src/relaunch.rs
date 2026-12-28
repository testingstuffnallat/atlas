//! Relaunch packaged macOS apps through LaunchServices, with the old process
//! gone before the replacement creates its window. Raw child execution does not
//! register/focus the replacement reliably when the original app closes.
use std::{
    path::Path,
    process::{Child, Command},
};

fn command(executable: &Path, parent: u32) -> Command {
    #[cfg(target_os = "macos")]
    if let Some(bundle) = executable
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        && bundle.extension().is_some_and(|s| s == "app")
    {
        let mut command = crate::process::command("/usr/bin/open");
        command.arg("-n");
        // LaunchServices otherwise drops explicit test/developer profile overrides.
        for key in [
            "ATLAS_HOME",
            "ATLAS_DISTRIBUTION_HOME",
            "ATLAS_DISTRIBUTION_RESOURCES",
        ] {
            if let Some(value) = std::env::var_os(key) {
                let mut setting = std::ffi::OsString::from(key);
                setting.push("=");
                setting.push(value);
                command.arg("--env").arg(setting);
            }
        }
        command
            .arg(bundle)
            .arg("--args")
            .arg("--atlas-wait-for")
            .arg(parent.to_string());
        return command;
    }
    let mut command = crate::process::command(executable);
    command.arg("--atlas-wait-for").arg(parent.to_string());
    command
}
/// Unix `kill` takes an `i32` pid: a value above `i32::MAX` would
/// wrap negative and probe a whole process group instead.
fn pid_acceptable(pid: u32) -> bool {
    pid != 0 && pid != std::process::id() && {
        #[cfg(unix)]
        {
            pid <= i32::MAX as u32
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

pub fn launch() -> std::io::Result<Child> {
    command(&std::env::current_exe()?, std::process::id()).spawn()
}
/// Called before Cocoa/winit initialization in the replacement process.
pub fn wait_for_previous() -> Result<(), String> {
    if std::env::args().nth(1).as_deref() != Some("--atlas-wait-for") {
        return Ok(());
    }
    let pid: u32 = std::env::args()
        .nth(2)
        .ok_or("Missing previous process")?
        .parse()
        .map_err(|_| "Invalid previous process")?;
    if !pid_acceptable(pid) {
        return Err("Invalid previous process".into());
    }
    #[cfg(unix)]
    {
        // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
        while unsafe { kill(pid as i32, 0) } == 0 {
            if std::time::Instant::now() > deadline {
                return Err("Previous Atlas instance did not close".into());
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    #[cfg(windows)]
    {
        // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut std::ffi::c_void;
            fn WaitForSingleObject(handle: *mut std::ffi::c_void, millis: u32) -> u32;
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        const SYNCHRONIZE: u32 = 0x0010_0000;
        // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
        let handle = unsafe { OpenProcess(SYNCHRONIZE, 0, pid) };
        if !handle.is_null() {
            // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
            let waited = unsafe { WaitForSingleObject(handle, 30_000) };
            // SAFETY: pid was validated above (non-zero, not this process); signal 0 only probes existence / handle is checked non-null and closed once.
            unsafe { CloseHandle(handle) };
            if waited != 0 {
                return Err("Previous Atlas instance did not close".into());
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pid_acceptability_matches_platform_limits() {
        assert!(!pid_acceptable(0));
        assert!(!pid_acceptable(std::process::id()));
        #[cfg(unix)]
        assert!(!pid_acceptable(i32::MAX as u32 + 1));
        #[cfg(not(unix))]
        assert!(pid_acceptable(i32::MAX as u32 + 1));
    }
    #[test]
    #[cfg(target_os = "macos")]
    fn packaged_restart_uses_launch_services_and_waits_for_previous_process() {
        let cmd = command(
            Path::new("/Applications/Atlas.app/Contents/MacOS/Atlas"),
            123,
        );
        assert_eq!(cmd.get_program(), "/usr/bin/open");
        let args: Vec<_> = cmd
            .get_args()
            .map(|x| x.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args[0], "-n");
        assert_eq!(
            &args[args.len() - 4..],
            [
                "/Applications/Atlas.app",
                "--args",
                "--atlas-wait-for",
                "123"
            ]
        );
    }
}
