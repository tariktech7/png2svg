//! The two system dialogs the app needs.
//!
//! Windows' own `comdlg32` dialogs, called on the UI thread. No PowerShell, no
//! helper process, no COM apartment setup - `GetOpenFileNameW` is a plain
//! function call and works from any thread that owns the window.
//!
//! The unsafe block is confined to this file, and `src/main.rs` keeps the
//! crate-wide `deny(unsafe_code)`, so nothing else can quietly grow FFI.

use std::path::PathBuf;

/// Pick a PNG or JPEG to open.
pub fn open_image() -> Option<PathBuf> {
    dialog(
        false,
        "Open an image",
        "Images (*.png;*.jpg;*.jpeg)\0*.png;*.jpg;*.jpeg\0All files\0*.*\0\0",
        "",
    )
}

/// Pick a palette file: one colour per line, or a comma-separated list.
pub fn open_palette() -> Option<PathBuf> {
    dialog(
        false,
        "Open a palette file",
        "Palette files (*.txt;*.pal;*.csv)\0*.txt;*.pal;*.csv\0All files\0*.*\0\0",
        "",
    )
}

/// Choose where an SVG goes.
pub fn save_svg(default_name: &str) -> Option<PathBuf> {
    dialog(
        true,
        "Export SVG",
        "SVG (*.svg)\0*.svg\0All files\0*.*\0\0",
        default_name,
    )
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn dialog(save: bool, title: &str, filter: &str, default_name: &str) -> Option<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, GetSaveFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let filter_w: Vec<u16> = filter.encode_utf16().chain(std::iter::once(0)).collect();
    let title_w = wide(title);
    let mut file_buf = vec![0u16; 2048];
    if !default_name.is_empty() {
        let name = wide(default_name);
        let n = name.len().min(file_buf.len());
        file_buf[..n].copy_from_slice(&name[..n]);
    }

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter_w.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title_w.as_ptr();
    ofn.Flags = OFN_EXPLORER
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | if save {
            OFN_OVERWRITEPROMPT
        } else {
            OFN_FILEMUSTEXIST
        };

    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut ofn)
        } else {
            GetOpenFileNameW(&mut ofn)
        }
    };
    if ok == 0 {
        return None;
    }
    let len = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
    let name = String::from_utf16_lossy(&file_buf[..len]);
    if name.is_empty() {
        None
    } else {
        Some(PathBuf::from(name))
    }
}

#[cfg(not(windows))]
fn dialog(_save: bool, _title: &str, _filter: &str, _default_name: &str) -> Option<PathBuf> {
    None
}
