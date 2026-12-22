//! Background helpers must not create Windows console windows beside Atlas.
use std::{
    ffi::OsStr,
    io::{Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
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
        let signal = if force { "-KILL" } else { "-TERM" };
        // Negative PID addresses the process group created by isolate().
        let _ = Command::new("/bin/kill")
            .args([signal, &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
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
                    if bytes.len() + count > limit {
                        // Keep draining so the child cannot block on a
                        // full pipe, but retain nothing past the cap.
                        bytes.truncate(limit);
                    } else {
                        bytes.extend_from_slice(&chunk[..count]);
                    }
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
    isolate(command);
    let mut child = command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    if let Some(input) = input {
        let mut stdin = child.stdin.take().ok_or("Missing stdin pipe")?;
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let stdout_rx = read_capped(
        child.stdout.take().ok_or("Missing stdout pipe")?,
        stdout_limit,
    );
    let stderr_rx = read_capped(
        child.stderr.take().ok_or("Missing stderr pipe")?,
        stderr_limit,
    );
    let started = Instant::now();
    let status = loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => break status,
            None if started.elapsed() > timeout => {
                terminate_tree(&mut child, false);
                let grace = Instant::now();
                loop {
                    match child.try_wait().map_err(|error| error.to_string())? {
                        Some(_) => break,
                        None if grace.elapsed() > Duration::from_secs(5) => {
                            terminate_tree(&mut child, true);
                            let _ = child.wait();
                            break;
                        }
                        None => std::thread::sleep(Duration::from_millis(25)),
                    }
                }
                return Err(format!(
                    "Helper timed out after {} seconds.",
                    timeout.as_secs()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(25)),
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
