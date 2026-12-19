//! Embeds `assets/icon.ico` into the Windows executable (Explorer/taskbar icon).
//!
//! Uses the `rc.exe` resource compiler from the Windows SDK, so no extra crate
//! is needed. If the toolchain is not MSVC or `rc.exe` cannot be found, the
//! build continues without an icon instead of failing.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        println!("cargo:warning=non-MSVC toolchain; skipping exe icon resource");
        return;
    }

    let manifest_dir = match env::var("CARGO_MANIFEST_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };
    let icon = manifest_dir.join("assets").join("icon.ico");
    if !icon.is_file() {
        println!("cargo:warning=assets/icon.ico not found; skipping exe icon resource");
        return;
    }

    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => return,
    };
    let rc_path = out_dir.join("app.rc");
    // rc.exe accepts forward slashes; avoids escape-sequence problems in .rc.
    let icon_path = icon.to_string_lossy().replace('\\', "/");
    if let Err(e) = fs::write(&rc_path, format!("1 ICON \"{icon_path}\"\n")) {
        println!("cargo:warning=failed to write app.rc: {e}");
        return;
    }

    let rc_exe = match find_rc() {
        Some(path) => path,
        None => {
            println!("cargo:warning=rc.exe not found (Windows SDK); skipping exe icon resource");
            return;
        }
    };

    let res_path = out_dir.join("app.res");
    let output = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .output();

    match output {
        Ok(out) if out.status.success() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(out) => {
            println!(
                "cargo:warning=rc.exe failed; skipping exe icon resource: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Err(e) => println!("cargo:warning=failed to run rc.exe: {e}"),
    }
}

fn find_rc() -> Option<PathBuf> {
    // 1. Explicit override.
    if let Ok(rc) = env::var("RC") {
        let path = PathBuf::from(rc);
        if path.is_file() {
            return Some(path);
        }
    }

    // 2. PATH (Visual Studio developer prompt).
    if let Some(paths) = env::var_os("PATH") {
        for dir in env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    // 3. Windows SDK install tree, newest version first.
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    for root in kits_roots() {
        let bin = if root.ends_with("bin") {
            root
        } else {
            root.join("bin")
        };
        let entries = match fs::read_dir(&bin) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        let mut versions: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        versions.sort();
        for version in versions.iter().rev() {
            let candidate = version.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Candidate Windows 10/11 SDK roots. The SDK can live on any drive, so the
/// registry value `KitsRoot10` is the authoritative source.
fn kits_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(dir));
    }
    for key in [
        r"HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots",
        r"HKLM\SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots",
    ] {
        if let Ok(out) = Command::new("reg")
            .args(["query", key, "/v", "KitsRoot10"])
            .output()
        {
            if !out.status.success() {
                continue;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                if let Some(pos) = line.find("REG_SZ") {
                    let value = line[pos + "REG_SZ".len()..].trim();
                    if !value.is_empty() {
                        roots.push(PathBuf::from(value));
                    }
                }
            }
        }
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(program_files) = env::var_os(var) {
            roots.push(
                Path::new(&program_files)
                    .join("Windows Kits")
                    .join("10"),
            );
        }
    }
    roots
}
