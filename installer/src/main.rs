//! png2svg setup.
//!
//! A per-user installer: no administrator rights, nothing written outside
//! `%LOCALAPPDATA%` and `HKCU`, no PowerShell, no helper scripts. It writes the
//! app (embedded in this file), registers an uninstall entry and an "Open with"
//! association, then starts png2svg.
//!
//!     png2svg-setup.exe              install or update
//!     png2svg-setup.exe /uninstall   remove everything it created

#![windows_subsystem = "windows"]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const APP: &[u8] = include_bytes!("../app/png2svg.exe");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_NAME: &str = "png2svg";
const PROG_ID: &str = "png2svg.Image";
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\png2svg";

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, kind: u32) -> i32;
}

fn message(text: &str, error: bool) {
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = "png2svg"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let kind = if error { 0x10 } else { 0x40 };
    unsafe {
        MessageBoxW(core::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), kind);
    }
}

fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join(APP_NAME)
}

fn reg(args: &[&str]) -> bool {
    Command::new("reg.exe")
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn install(logs: &mut Vec<String>) -> Result<PathBuf, String> {
    let dir = install_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
    let exe = dir.join(format!("{}.exe", APP_NAME));
    fs::write(&exe, APP).map_err(|e| format!("Cannot write {}: {}", exe.display(), e))?;
    let _ = fs::write(
        dir.join("README.txt"),
        "png2svg - PNG and JPEG to SVG, entirely on this machine.\n\
         No upload, no account, no telemetry.\n\n\
         Start it from the Start menu shortcut the installer created, or\n\
         double-click png2svg.exe. Uninstall from Settings > Apps.\n",
    );
    let _ = fs::write(dir.join("LICENSE"), include_str!("../../LICENSE"));

    log(logs, format!("wrote {}", exe.display()));
    let path = exe.display().to_string();
    let display_icon = format!("{},0", path);

    // Uninstall entry: appears in Settings > Apps, removes itself cleanly.
    let setup = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "png2svg-setup.exe".to_string());
    log(
        logs,
        format!(
            "uninstall entry: {}",
            reg(&[
                "add",
                UNINSTALL_KEY,
                "/v",
                "DisplayName",
                "/t",
                "REG_SZ",
                "/d",
                "png2svg",
                "/f",
            ])
        ),
    );
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "DisplayVersion",
        "/t",
        "REG_SZ",
        "/d",
        VERSION,
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "DisplayIcon",
        "/t",
        "REG_SZ",
        "/d",
        &display_icon,
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "Publisher",
        "/t",
        "REG_SZ",
        "/d",
        "png2svg contributors",
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "InstallLocation",
        "/t",
        "REG_SZ",
        "/d",
        &dir.display().to_string(),
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "NoModify",
        "/t",
        "REG_DWORD",
        "/d",
        "1",
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "UninstallString",
        "/t",
        "REG_SZ",
        "/d",
        &format!("\"{}\" /uninstall", setup),
        "/f",
    ]);
    reg(&[
        "add",
        UNINSTALL_KEY,
        "/v",
        "QuietUninstallString",
        "/t",
        "REG_SZ",
        "/d",
        &format!("\"{}\" /uninstall /quiet", setup),
        "/f",
    ]);

    // "Open with" entry: png2svg shows up in the list without stealing the
    // default handler from the user's photo viewer.
    reg(&[
        "add",
        &format!(r"HKCU\Software\Classes\{}\shell\open\command", PROG_ID),
        "/ve",
        "/t",
        "REG_SZ",
        "/d",
        &format!("\"{}\" \"%1\"", path),
        "/f",
    ]);
    reg(&[
        "add",
        &format!(r"HKCU\Software\Classes\{}\DefaultIcon", PROG_ID),
        "/ve",
        "/t",
        "REG_SZ",
        "/d",
        &display_icon,
        "/f",
    ]);
    for ext in [".png", ".jpg", ".jpeg"] {
        reg(&[
            "add",
            &format!(r"HKCU\Software\Classes\{}\OpenWithProgids", ext),
            "/v",
            PROG_ID,
            "/t",
            "REG_NONE",
            "/f",
        ]);
    }
    Ok(exe)
}

fn uninstall(logs: &mut Vec<String>) -> Result<(), String> {
    let dir = install_dir();
    reg(&["delete", UNINSTALL_KEY, "/f"]);
    for ext in [".png", ".jpg", ".jpeg"] {
        reg(&[
            "delete",
            &format!(r"HKCU\Software\Classes\{}\OpenWithProgids", ext),
            "/v",
            PROG_ID,
            "/f",
        ]);
    }
    reg(&["delete", &format!(r"HKCU\Software\Classes\{}", PROG_ID), "/f"]);

    let exe = dir.join(format!("{}.exe", APP_NAME));
    // A running copy locks the file. Deleting it after a short delay from a
    // detached shell is what most installers do; it keeps the uninstall
    // working even when the user forgot to close the window.
    match fs::remove_file(&exe) {
        Ok(()) => {
            log(logs, format!("deleted {}", exe.display()));
            let _ = fs::remove_file(dir.join("README.txt"));
            let _ = fs::remove_file(dir.join("LICENSE"));
            let _ = fs::remove_dir(&dir);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            log(logs, format!("delete failed ({}), scheduling", e));
            let _ = Command::new("cmd.exe")
                .args([
                    "/c",
                    "ping",
                    "-n",
                    "3",
                    "127.0.0.1",
                    ">nul",
                    "&",
                    "del",
                    "/f",
                    "/q",
                    &exe.display().to_string(),
                    "&",
                    "rmdir",
                    "/s",
                    "/q",
                    &dir.display().to_string(),
                ])
                .spawn();
        }
    }
    Ok(())
}

/// Every step writes one line here, so a failed install can be diagnosed
/// without a console (the setup program has no console window).
fn log(lines: &mut Vec<String>, line: impl Into<String>) {
    lines.push(line.into());
}

fn flush_log(lines: &[String]) {
    let path = std::env::temp_dir().join("png2svg-setup.log");
    let _ = fs::write(path, lines.join("\r\n"));
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/quiet") || a.eq_ignore_ascii_case("--quiet"));
    let remove = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/uninstall") || a.eq_ignore_ascii_case("--uninstall"));

    let mut lines = vec![format!(
        "png2svg-setup {} - args: {:?}",
        VERSION, args
    )];
    log(&mut lines, format!("install dir: {}", install_dir().display()));

    let result = if remove {
        uninstall(&mut lines)
    } else {
        install(&mut lines).map(|_| ())
    };
    log(
        &mut lines,
        match &result {
            Ok(()) => "result: ok".to_string(),
            Err(e) => format!("result: error: {}", e),
        },
    );

    match result {
        Ok(()) if remove => {
            flush_log(&lines);
            if !quiet {
                message("png2svg was removed from this account.", false);
            }
            std::process::exit(0);
        }
        Ok(()) => {
            let exe = install_dir().join(format!("{}.exe", APP_NAME));
            log(&mut lines, format!("starting {}", exe.display()));
            flush_log(&lines);
            let _ = Command::new(&exe).spawn();
            if !quiet {
                message(
                    &format!(
                        "png2svg {} is installed.\n\n{}\n\nYou can start it from the Start menu.\nUninstall it in Settings > Apps.",
                        VERSION,
                        exe.parent().unwrap_or(Path::new("")).display()
                    ),
                    false,
                );
            }
        }
        Err(e) => {
            flush_log(&lines);
            if !quiet {
                message(&e, true);
            }
            std::process::exit(1);
        }
    }
}
