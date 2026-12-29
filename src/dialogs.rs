//! Native dialogs share platform dispatch, cancellation handling and background jobs.
use eframe::egui;
use std::{io, process::Output, sync::mpsc::Receiver};
#[derive(Clone)]
pub enum Kind {
    GameFolder,
    SaveFolder,
    DataFolder,
    OpenPlan,
    SavePlan,
    SavePlanNamed(String),
    SaveModel(String),
}
pub fn spawn(kind: Kind, ctx: egui::Context) -> Receiver<Result<Option<String>, String>> {
    crate::worker::spawn(ctx, move || pick(kind))
}
pub fn pick(kind: Kind) -> Result<Option<String>, String> {
    // A picker that dies during Windows DLL initialisation looks
    // exactly like a cancellation; retry it instead of silently
    // doing nothing.
    let mut attempt = 1;
    loop {
        match pick_once(kind.clone()) {
            Err(error) if error == "__transient_windows_startup__" && attempt < 4 => {
                std::thread::sleep(std::time::Duration::from_secs(1 << (attempt - 1)));
                attempt += 1;
            }
            Err(error) if error == "__transient_windows_startup__" => {
                return Err(
                    "File picker unavailable. Enter a path instead. Windows helper startup failed (DLL initialisation)"
                        .to_owned(),
                );
            }
            result => return result,
        }
    }
}
fn pick_once(kind: Kind) -> Result<Option<String>, String> {
    match kind {
        Kind::GameFolder => pick_directory(0),
        Kind::SaveFolder => pick_directory(1),
        Kind::DataFolder => pick_directory(2),
        Kind::OpenPlan => pick_plan(false, None),
        Kind::SavePlan => pick_plan(true, None),
        Kind::SavePlanNamed(name) => pick_plan(true, Some(&name)),
        Kind::SaveModel(name) => pick_model(&name),
    }
}
fn decode_output(output: io::Result<Output>) -> Result<Option<String>, String> {
    let output = match output {
        Ok(output) => output,
        Err(error) if crate::process::is_transient_windows_spawn_error(&error) => {
            return Err("__transient_windows_startup__".to_owned());
        }
        Err(error) => {
            return Err(format!(
                "File picker unavailable. Enter a path instead. {error}"
            ));
        }
    };
    if crate::process::is_transient_windows_child_status(output.status) {
        return Err("__transient_windows_startup__".to_owned());
    }
    if !output.status.success() {
        return Ok(None);
    }
    // Strip only the dialog's trailing newline: leading/trailing
    // spaces are part of a real selected path and must survive.
    let text =
        String::from_utf8(output.stdout).map_err(|e| format!("Cannot read selected path: {e}"))?;
    let path = text
        .strip_suffix('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .unwrap_or(&text)
        .to_owned();
    Ok((!path.is_empty()).then_some(path))
}
fn pick_plan(save: bool, name: Option<&str>) -> Result<Option<String>, String> {
    let filename = default_plan_filename(name.unwrap_or("My Base"));
    #[cfg(target_os = "macos")]
    let output = {
        let escaped = filename.replace('\\', "\\\\").replace('"', "\\\"");
        crate::process::command("osascript")
            .args([
                "-e",
                &if save {
                    format!("POSIX path of (choose file name with prompt \"Export Atlas base plan\" default name \"{escaped}\")")
                } else {
                    "POSIX path of (choose file with prompt \"Open Atlas base plan\")".into()
                },
            ])
            .output()
    };
    #[cfg(target_os = "windows")]
    let output = {
        let escaped = filename.replace('\'', "''");
        crate::process::command("powershell.exe")
            .args([
                "-NoProfile",
                "-STA",
                "-Command",
                &if save {
                    format!("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.SaveFileDialog; $d.Filter='Atlas base plans (*.atlasplan)|*.atlasplan'; $d.FileName='{escaped}'; if($d.ShowDialog() -eq 'OK'){{[Console]::WriteLine($d.FileName)}}")
                } else {
                    "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='Atlas base plans (*.atlasplan)|*.atlasplan|All files (*.*)|*.*'; if($d.ShowDialog() -eq 'OK'){{[Console]::WriteLine($d.FileName)}}".into()
                },
            ])
            .output()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let output = {
        let mut c = crate::process::command("zenity");
        c.arg("--file-selection").arg("--title=Atlas base plan");
        if save {
            c.args([
                "--save",
                "--confirm-overwrite",
                &format!("--filename={filename}"),
            ]);
        }
        c.output()
    };
    decode_output(output)
}
pub(crate) fn default_plan_filename(name: &str) -> String {
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    let stem = stem.trim().trim_matches('.').trim_end_matches(".atlasplan");
    format!(
        "{}.atlasplan",
        if stem.is_empty() { "My Base" } else { stem }
    )
}
pub(crate) fn default_model_filename(name: &str) -> String {
    let stem: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(100)
        .collect();
    let stem = stem.trim().trim_matches('.');
    format!("{}.glb", if stem.is_empty() { "Atlas Base" } else { stem })
}
fn pick_model(name: &str) -> Result<Option<String>, String> {
    let filename = default_model_filename(name);
    #[cfg(target_os = "macos")]
    let output = {
        let escaped = filename.replace('\\', "\\\\").replace('"', "\\\"");
        crate::process::command("osascript")
            .args([
                "-e",
                &format!(
                    "POSIX path of (choose file name with prompt \"Export 3D Model\" default name \"{escaped}\")"
                ),
            ])
            .output()
    };
    #[cfg(target_os = "windows")]
    let output = {
        let escaped = filename.replace('\'', "''");
        crate::process::command("powershell.exe")
            .args([
                "-NoProfile",
                "-STA",
                "-Command",
                &format!(
                    "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.SaveFileDialog; $d.Filter='glTF Binary (*.glb)|*.glb'; $d.FileName='{escaped}'; if($d.ShowDialog() -eq 'OK'){{[Console]::WriteLine($d.FileName)}}"
                ),
            ])
            .output()
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let output = crate::process::command("zenity")
        .args([
            "--file-selection",
            "--title=Export 3D Model",
            "--save",
            "--confirm-overwrite",
            &format!("--filename={filename}"),
        ])
        .output();
    decode_output(output)
}
fn pick_directory(purpose: u8) -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    let result = crate::process::command("osascript")
        .args([
            "-e",
            if purpose == 2 {
                "POSIX path of (choose folder with prompt \"Select Atlas import data storage folder\")"
            } else if purpose == 1 {
                "POSIX path of (choose folder with prompt \"Select a save slot folder\")"
            } else {
                "POSIX path of (choose folder with prompt \"Select your game installation\")"
            },
        ])
        .output();
    #[cfg(target_os="windows")]
    let result=crate::process::command("powershell.exe").args(["-NoProfile","-STA","-Command", if purpose == 2 { "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; $dialog.Description = 'Select Atlas import data storage folder'; if ($dialog.ShowDialog() -eq 'OK') { Write-Output $dialog.SelectedPath }" } else if purpose == 1 { "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; $dialog.Description = 'Select a save slot folder'; if ($dialog.ShowDialog() -eq 'OK') { Write-Output $dialog.SelectedPath }" } else { "[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $dialog = New-Object System.Windows.Forms.FolderBrowserDialog; $dialog.Description = 'Select your game installation'; if ($dialog.ShowDialog() -eq 'OK') { Write-Output $dialog.SelectedPath }" }]).output();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let result = crate::process::command("zenity")
        .args([
            "--file-selection",
            "--directory",
            if purpose == 2 {
                "--title=Select Atlas import data storage folder"
            } else if purpose == 1 {
                "--title=Select a save slot folder"
            } else {
                "--title=Select your game installation"
            },
        ])
        .output()
        .or_else(|_| {
            crate::process::command("kdialog")
                .args(["--getexistingdirectory", "."])
                .output()
        });
    decode_output(result)
}

/// Display persistence errors before shutdown, when an in-app panel is unavailable.
pub fn show_error(message: &str) {
    #[cfg(target_os = "macos")]
    let _ = crate::process::command("osascript").args(["-e", "on run argv\ndisplay alert \"Atlas could not save changes\" message (item 1 of argv) as critical\nend run", message]).status();
    #[cfg(target_os = "windows")]
    let _ = crate::process::command("powershell.exe").env("ATLAS_SAVE_ERROR", message).args(["-NoProfile", "-Command", "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show($env:ATLAS_SAVE_ERROR, 'Atlas could not save changes')"]).status();
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = crate::process::command("zenity")
        .args([
            "--error",
            "--title=Atlas could not save changes",
            "--text",
            message,
        ])
        .status();
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    #[test]
    fn model_filename_is_safe_and_glb() {
        assert_eq!(default_model_filename("Home/Base"), "Home_Base.glb");
        assert_eq!(default_model_filename("  "), "Atlas Base.glb");
    }
    #[test]
    fn plan_filename_is_safe_and_atlasplan() {
        assert_eq!(default_plan_filename("Home/Base"), "Home_Base.atlasplan");
        assert_eq!(default_plan_filename("Home.atlasplan"), "Home.atlasplan");
        assert_eq!(default_plan_filename("  "), "My Base.atlasplan");
    }
    #[test]
    fn selected_cancelled_and_unavailable_dialogs_are_distinct() {
        let output = |code, bytes: &[u8]| Output {
            status: std::process::ExitStatus::from_raw(code),
            stdout: bytes.to_vec(),
            stderr: vec![],
        };
        // Spaces in a selected path are preserved; only the
        // trailing newline is stripped.
        assert_eq!(
            decode_output(Ok(output(0, " /tmp/海 .atlasplan \r\n".as_bytes()))).unwrap(),
            Some(" /tmp/海 .atlasplan ".into())
        );
        assert_eq!(decode_output(Ok(output(256, b""))).unwrap(), None);
        assert!(decode_output(Err(io::Error::new(io::ErrorKind::NotFound, "missing"))).is_err());
    }
}
