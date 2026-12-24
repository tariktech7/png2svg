//! The two system dialogs the app needs.
//!
//! Windows' own `comdlg32` dialogs, called on the UI thread. No PowerShell, no
//! helper process, no COM apartment setup - `GetOpenFileNameW` is a plain
//! function call and works from any thread that owns the window.
//!
//! The unsafe block is confined to this file, and `src/main.rs` keeps the
//! crate-wide `deny(unsafe_code)`, so nothing else can quietly grow FFI.

use std::path::PathBuf;

/// Pick a picture to open.
pub fn open_image() -> Option<PathBuf> {
    dialog(false, "Open a picture", &pictures(), "")
}

/// The filter for every format that can be read.
fn pictures() -> String {
    let all: Vec<String> = crate::decode::EXTENSIONS.iter().map(|e| format!("*.{e}")).collect();
    format!("Pictures\0{}\0All files\0*.*\0\0", all.join(";"))
}

/// Open Explorer with this file selected.
pub fn reveal(path: &std::path::Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer reads its own quoting: the quotes go around the path, not
        // around the whole argument, which is what `arg` would do.
        let _ = std::process::Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn();
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Ask a yes/no question with the system box.
///
/// Used before an action that throws away the edit history, so the user has to
/// say yes on purpose.
pub fn confirm(title: &str, text: &str) -> bool {
    ask(title, text)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn ask(title: &str, text: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_YESNO,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let title_w = wide(title);
    let text_w = wide(text);
    let answer = unsafe {
        MessageBoxW(
            0,
            text_w.as_ptr(),
            title_w.as_ptr(),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        )
    };
    answer == IDYES as i32
}

#[cfg(not(windows))]
fn ask(_title: &str, _text: &str) -> bool {
    // Without a window to ask in, refuse: nothing is thrown away unseen.
    false
}

/// Pick a project file to reopen.
pub fn open_project() -> Option<PathBuf> {
    dialog(
        false,
        "Open a png2svg project",
        "png2svg project (*.pspj)\0*.pspj\0All files\0*.*\0\0",
        "",
    )
}

/// Choose where a project file goes.
pub fn save_project(default_name: &str) -> Option<PathBuf> {
    dialog(
        true,
        "Save the png2svg project",
        "png2svg project (*.pspj)\0*.pspj\0All files\0*.*\0\0",
        default_name,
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

/// Pick several pictures at once: a batch run of exactly those files.
///
/// The same `GetOpenFileNameW` as every other dialog here, with
/// `OFN_ALLOWMULTISELECT`. Ctrl+A picks the whole folder, and the files may come
/// from different folders: the run needs no common parent.
pub fn open_images() -> Vec<PathBuf> {
    multiple_images()
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn multiple_images() -> Vec<PathBuf> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let filter_w: Vec<u16> = pictures().encode_utf16().chain(std::iter::once(0)).collect();
    let title_w = wide("Pick the pictures to convert");
    // 64 KiB of names: enough for a folder of several hundred pictures.
    let mut buf = vec![0u16; 32 * 1024];

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter_w.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title_w.as_ptr();
    ofn.Flags = OFN_EXPLORER
        | OFN_ALLOWMULTISELECT
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | OFN_FILEMUSTEXIST;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Vec::new();
    }

    // The buffer holds NUL separated strings: the folder, then one name per
    // picked file, closed by an empty string. One picked file comes back as its
    // whole path in a single string instead.
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    for i in 0..buf.len() {
        if buf[i] != 0 {
            continue;
        }
        if i == start {
            break;
        }
        parts.push(String::from_utf16_lossy(&buf[start..i]));
        start = i + 1;
    }
    match parts.len() {
        0 => Vec::new(),
        1 => vec![PathBuf::from(&parts[0])],
        _ => {
            let dir = PathBuf::from(&parts[0]);
            parts[1..].iter().map(|name| dir.join(name)).collect()
        }
    }
}

#[cfg(not(windows))]
fn multiple_images() -> Vec<PathBuf> {
    Vec::new()
}

/// Choose where an export goes. Every format of a page can be picked in the
/// box, `first` stands on top.
pub fn save_as(default_name: &str, first: crate::export::Format) -> Option<PathBuf> {
    let mut all: Vec<_> = crate::export::Format::ALL.into_iter().filter(|f| !f.is_solid()).collect();
    all.sort_by_key(|f| *f != first);
    let filter: String = all
        .iter()
        .map(|f| {
            let e = f.extension();
            format!("{} (*.{e})\0*.{e}\0", e.to_uppercase())
        })
        .collect();
    dialog(true, "Export", &format!("{filter}\0"), default_name)
}

/// Choose where a printable STL goes.
pub fn save_stl(default_name: &str) -> Option<PathBuf> {
    dialog(
        true,
        "Export STL",
        "STL (*.stl)\0*.stl\0All files\0*.*\0\0",
        default_name,
    )
}

/// Pick where the 3MF goes: the same solid with one part per colour.
pub fn save_3mf(default_name: &str) -> Option<PathBuf> {
    dialog(
        true,
        "Export 3MF",
        "3MF (*.3mf)\0*.3mf\0All files\0*.*\0\0",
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
    // "logo" typed into a save box becomes logo.svg, not a file without a type.
    let extension = std::path::Path::new(default_name)
        .extension()
        .map(|e| wide(&e.to_string_lossy()));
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
    if let Some(extension) = &extension {
        ofn.lpstrDefExt = extension.as_ptr();
    }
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
