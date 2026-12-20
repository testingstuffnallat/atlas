//! Embed the Windows icon at build time; other platforms package icons separately.
//!
//! The icon needs the Windows SDK resource compiler (rc.exe). It is only on
//! PATH in a Developer PowerShell / VS Developer Command Prompt, so a plain
//! `cargo build` in regular PowerShell used to panic here. Instead, look in
//! the standard SDK install locations, and if rc.exe still cannot be found,
//! warn and build without the embedded icon rather than failing the build.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/Atlas.ico");
    println!("cargo:rerun-if-changed=assets/Atlas.rc");
    println!("cargo:rerun-if-env-changed=PATH");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc_exe() else {
        println!(
            "cargo:warning=rc.exe (Windows SDK resource compiler) not found on PATH or in \
             the standard Windows Kits install locations; building without the embedded \
             Atlas icon. Install the Windows SDK, or build from Developer PowerShell, \
             to embed it."
        );
        return;
    };
    let output = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("atlas-icon.res");
    let status = std::process::Command::new(&rc)
        .arg("/nologo")
        .arg(format!("/fo{}", output.display()))
        .arg("assets/Atlas.rc")
        .status()
        .unwrap_or_else(|error| panic!("Could not run {}: {error}", rc.display()));
    assert!(
        status.success(),
        "Could not compile Atlas Windows icon with {}",
        rc.display()
    );
    println!("cargo:rustc-link-arg-bins={}", output.display());
}

/// Locate rc.exe: first on PATH, then in the Windows SDK layout
/// `Windows Kits\10\bin\<version>\<arch>\rc.exe` under the usual roots,
/// preferring the newest SDK version for the target architecture.
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        Ok("x86_64") => "x64",
        other => {
            // Do not silently embed an x64 icon resource in a build
            // for an architecture we do not recognise.
            println!(
                "cargo:warning=unknown Windows target architecture {other:?}; \
                 building without the embedded Atlas icon"
            );
            return None;
        }
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(sdk) = std::env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(sdk));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(program_files) = std::env::var_os(var) {
            roots.push(PathBuf::from(program_files).join("Windows Kits").join("10"));
        }
    }
    // Fallbacks for shells where ProgramFiles variables are unset.
    roots.push(PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10"));
    roots.push(PathBuf::from(r"C:\Program Files\Windows Kits\10"));

    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for root in roots {
        let bin = root.join("bin");
        let Ok(entries) = std::fs::read_dir(&bin) else {
            continue;
        };
        for entry in entries.flatten() {
            let version = parse_version(&entry.file_name().to_string_lossy());
            let candidate = entry.path().join(arch).join("rc.exe");
            if candidate.is_file()
                && best
                    .as_ref()
                    .is_none_or(|(best_version, _)| version > *best_version)
            {
                best = Some((version, candidate));
            }
        }
        // Older SDK layouts put rc.exe directly under bin\<arch>.
        let candidate = bin.join(arch).join("rc.exe");
        if candidate.is_file() && best.is_none() {
            best = Some((Vec::new(), candidate));
        }
    }
    best.map(|(_, path)| path)
}

/// "10.0.26100.0" -> [10, 0, 26100, 0]; non-numeric names sort lowest.
fn parse_version(name: &str) -> Vec<u64> {
    name.split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}
