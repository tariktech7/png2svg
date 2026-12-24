//! Puts assets/icon.ico and the version facts into the executable, so
//! Explorer, the taskbar and the setup program show the png2svg icon instead of
//! the generic Rust one, and the file properties name png2svg and its version.
//!
//! The resource compiler (rc.exe) ships with the Visual Studio build tools.
//! When it is missing the build still succeeds, only without the icon.

use std::path::{Path, PathBuf};
use std::process::Command;

fn rc_path() -> Option<PathBuf> {
    if let Ok(rc) = std::env::var("RC") {
        let path = PathBuf::from(rc);
        if path.is_file() {
            return Some(path);
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(base) = std::env::var_os(var) {
            roots.push(PathBuf::from(base).join("Windows Kits").join("10").join("bin"));
        }
    }
    let mut found: Vec<(Vec<u32>, PathBuf)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let rc = entry.path().join("x64").join("rc.exe");
            if !rc.is_file() {
                continue;
            }
            let version: Vec<u32> = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .map(|part| part.parse().unwrap_or(0))
                .collect();
            found.push((version, rc));
        }
    }
    found.sort();
    found.pop().map(|(_, path)| path)
}

fn main() {
    let icon = Path::new("assets").join("icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    // These are only for the window. Loaded when they are first used, the
    // command line starts four times as fast. Not user32: the window crashes
    // when that one comes late.
    for dll in ["opengl32", "dwmapi", "uxtheme", "imm32", "comdlg32", "winhttp", "shell32", "shlwapi", "ole32", "gdi32"] {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:{dll}.dll");
    }
    println!("cargo:rustc-link-arg-bins=delayimp.lib");
    let Some(rc) = rc_path() else {
        println!("cargo:warning=rc.exe not found - building without the application icon");
        return;
    };

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let script = out.join("png2svg.rc");
    let res = out.join("png2svg.res");
    let icon = std::fs::canonicalize(&icon).unwrap_or(icon);
    let escaped = icon.display().to_string().replace('\\', "\\\\");
    let version = std::env::var("CARGO_PKG_VERSION").expect("version");
    let comma = format!("{},0", version.replace('.', ","));
    let text = format!(
        "1 ICON \"{escaped}\"\n\
         1 VERSIONINFO\nFILEVERSION {comma}\nPRODUCTVERSION {comma}\nFILETYPE 1\n\
         BEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904b0\"\n  BEGIN\n\
         VALUE \"FileDescription\", \"png2svg\"\n\
         VALUE \"ProductName\", \"png2svg\"\n\
         VALUE \"CompanyName\", \"png2svg contributors\"\n\
         VALUE \"LegalCopyright\", \"MIT license\"\n\
         VALUE \"OriginalFilename\", \"png2svg.exe\"\n\
         VALUE \"FileVersion\", \"{version}\"\n\
         VALUE \"ProductVersion\", \"{version}\"\n\
         END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n"
    );
    if std::fs::write(&script, text).is_err() {
        return;
    }

    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", res.display());
        }
        _ => println!("cargo:warning=rc.exe failed - building without the application icon"),
    }
}
