//! Puts the png2svg icon, the version facts and the manifest into the setup
//! program. The manifest asks for the current Windows controls (without it the
//! buttons look like Windows 95) and for no administrator rights. When rc.exe
//! is missing the setup still builds, only plainer.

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
            roots.push(
                PathBuf::from(base)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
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
    let icon = Path::new("..").join("assets").join("icon.ico");
    let icon = std::fs::canonicalize(&icon).unwrap_or(icon);
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-changed=build.rs");

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Some(rc) = rc_path() else {
        println!("cargo:warning=rc.exe not found - building without the setup icon");
        return;
    };

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let script = out.join("png2svg-setup.rc");
    let res = out.join("png2svg-setup.res");
    let escaped = icon.display().to_string().replace('\\', "\\\\");
    println!("cargo:rerun-if-changed=setup.manifest");
    let manifest = std::fs::canonicalize("setup.manifest").expect("setup.manifest");
    let manifest = manifest.display().to_string().replace('\\', "\\\\");
    let version = std::env::var("CARGO_PKG_VERSION").expect("version");
    let comma = format!("{},0", version.replace('.', ","));
    let text = format!(
        "1 ICON \"{escaped}\"\n\
         1 24 \"{manifest}\"\n\
         1 VERSIONINFO\nFILEVERSION {comma}\nPRODUCTVERSION {comma}\nFILETYPE 1\n\
         BEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904b0\"\n  BEGIN\n\
         VALUE \"FileDescription\", \"png2svg setup\"\n\
         VALUE \"ProductName\", \"png2svg\"\n\
         VALUE \"CompanyName\", \"png2svg contributors\"\n\
         VALUE \"LegalCopyright\", \"MIT license\"\n\
         VALUE \"FileVersion\", \"{version}\"\n\
         VALUE \"ProductVersion\", \"{version}\"\n\
         END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n"
    );
    if std::fs::write(&script, text).is_err() {
        return;
    }

    match Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .status()
    {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res.display()),
        _ => println!("cargo:warning=rc.exe failed - building without the setup icon"),
    }
}
