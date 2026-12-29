//! Background helpers must not create Windows console windows beside Atlas.
use std::{
    ffi::OsStr,
    io::{Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// Suppress Windows modal error dialogs for Atlas and every child it
/// creates.  CREATE_NO_WINDOW hides consoles but does not stop the
/// Application Error dialog when a helper dies in DLL initialisation;
/// that dialog blocked an import until dismissed.  SetErrorMode is
/// inherited by child processes.  Atlas reports failures in its own
/// log/UI, so the OS dialog is never the useful surface.
pub fn suppress_windows_error_dialogs() {
    #[cfg(target_os = "windows")]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetErrorMode(mode: u32) -> u32;
        }
        // SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX |
        // SEM_NOOPENFILEERRORBOX, preserving existing flags.
        let no_dialogs = 0x0001 | 0x0002 | 0x8000;
        let previous = SetErrorMode(no_dialogs);
        if previous & !no_dialogs != 0 {
            SetErrorMode(previous | no_dialogs);
        }
    }
}

pub fn is_transient_windows_child_status(status: ExitStatus) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::ExitStatusExt;
        matches!(
            status.code().map(|code| code as u32),
            Some(0xC000_0017 | 0xC000_009A | 0xC000_0142 | 0xC000_026B)
        )
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = status;
        false
    }
}

pub fn is_transient_windows_spawn_error(error: &std::io::Error) -> bool {
    #[cfg(target_os = "windows")]
    {
        matches!(error.raw_os_error(), Some(8 | 1114 | 1455))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = error;
        false
    }
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    // Helper scripts must not drop __pycache__ beside the installed
    // resources or anywhere outside the Atlas root.
    command.env("PYTHONDONTWRITEBYTECODE", "1");
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW; retain piped output.
    }
    command
}

/// Put a long-running helper in its own process group so cancellation
/// can stop the whole tree it spawns, not only the direct child.
/// Short-lived UI helpers (folder pickers, openers) do not use this.
pub fn isolate(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP.
        command.creation_flags(0x08000000 | 0x00000200);
    }
}

/// Terminate an isolated helper and its descendants. `force` selects
/// SIGKILL/taskkill /F after a graceful request has had time to work.
/// Best effort: the direct child is always killed as a fallback.
pub fn terminate_tree(child: &mut Child, force: bool) {
    let pid = child.id();
    #[cfg(unix)]
    {
        // Negative PID addresses the process group created by
        // isolate(). A pid above i32::MAX would wrap when parsed
        // as a signed pid and address the wrong group: skip the
        // group signal then (force still kills the direct child).
        if pid != 0 && pid <= i32::MAX as u32 {
            let signal = if force { "-KILL" } else { "-TERM" };
            let _ = Command::new("/bin/kill")
                .args([signal, &format!("-{pid}")])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid.to_string(), "/T"]);
        if force {
            command.arg("/F");
        }
        let _ = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    if force {
        let _ = child.kill();
    }
}

/// Terminate a helper tree and reap the direct child, bounded:
/// graceful request, `grace` to exit, then force and a bounded
/// reap wait. Returns whether the child was reaped. Used on every
/// error path (missing pipes, try_wait failure, timeout) so a
/// helper is never leaked running or as a zombie.
pub fn terminate_and_reap(child: &mut Child, grace: Duration) -> bool {
    terminate_tree(child, false);
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => break,
        }
    }
    terminate_tree(child, true);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            _ => return false,
        }
    }
}

pub struct CappedOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

fn read_capped<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 65536];
        let result = loop {
            match reader.read(&mut chunk) {
                Ok(0) => break Ok(bytes),
                Ok(count) => {
                    // Keep draining so the child cannot block on a
                    // full pipe, but retain only the bytes that fit
                    // under the cap, including part of this chunk.
                    let retained = count.min(limit.saturating_sub(bytes.len()));
                    bytes.extend_from_slice(&chunk[..retained]);
                }
                Err(error) => break Err(error),
            }
        };
        let _ = tx.send(result);
    });
    rx
}

/// Run a helper with bounded stdout/stderr retention and a hard
/// timeout that terminates its whole process tree. Output past a cap
/// is drained and dropped; callers that parse stdout must treat a
/// truncated stream as invalid, which their parsers already do.
pub fn output_capped(
    command: &mut Command,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<CappedOutput, String> {
    output_capped_with_input(command, None, timeout, stdout_limit, stderr_limit)
}

pub fn output_capped_with_input(
    command: &mut Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<CappedOutput, String> {
    // Short-lived probes/helpers are idempotent.  Retry only a child
    // that died during Windows startup, before it could do work.
    for attempt in 1..=4 {
        let started = Instant::now();
        match output_capped_once(command, input.clone(), timeout, stdout_limit, stderr_limit) {
            Ok(output)
                if attempt < 4
                    && started.elapsed() <= Duration::from_secs(30)
                    && is_transient_windows_child_status(output.status) =>
            {
                std::thread::sleep(Duration::from_millis(500 << (attempt - 1)));
            }
            Ok(output) => return Ok(output),
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

fn output_capped_once(
    command: &mut Command,
    input: Option<Vec<u8>>,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> Result<CappedOutput, String> {
    isolate(command);
    let mut child = loop {
        match command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => break child,
            Err(error) if is_transient_windows_spawn_error(&error) => {
                std::thread::sleep(Duration::from_millis(500));
                // One immediate retry at this layer; the outer loop
                // handles repeated startup-status deaths.
                match command.spawn() {
                    Ok(child) => break child,
                    Err(error) => return Err(error.to_string()),
                }
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    if let Some(input) = input {
        let Some(mut stdin) = child.stdin.take() else {
            terminate_and_reap(&mut child, Duration::from_secs(2));
            return Err("Missing stdin pipe".into());
        };
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        terminate_and_reap(&mut child, Duration::from_secs(2));
        return Err("Missing helper output pipe".into());
    };
    let stdout_rx = read_capped(stdout, stdout_limit);
    let stderr_rx = read_capped(stderr, stderr_limit);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > timeout => {
                terminate_and_reap(&mut child, Duration::from_secs(5));
                return Err(format!(
                    "Helper timed out after {} seconds.",
                    timeout.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => {
                terminate_and_reap(&mut child, Duration::from_secs(2));
                return Err(error.to_string());
            }
        }
    };
    let stdout = stdout_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "Helper output did not close.".to_owned())?
        .map_err(|error| error.to_string())?;
    let stderr = stderr_rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "Helper error output did not close.".to_owned())?
        .map_err(|error| error.to_string())?;
    Ok(CappedOutput {
        status,
        stdout,
        stderr,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn capped_output_retains_only_the_limit() {
        let mut command = command("sh");
        command.args(["-c", "printf '0123456789'; printf 'abcdefghij' >&2"]);
        let output = output_capped(&mut command, Duration::from_secs(10), 4, 3).unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"0123");
        assert_eq!(output.stderr, b"abc");
    }
}
