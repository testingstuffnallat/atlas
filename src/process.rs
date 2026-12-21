//! Background helpers must not create Windows console windows beside Atlas.
use std::{ffi::OsStr, process::Command};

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
