//! png2svg setup.
//!
//! A per-user installer: no administrator rights, nothing written outside
//! `%LOCALAPPDATA%` and `HKCU`, no PowerShell, no helper scripts. It writes the
//! app (embedded in this file), registers an uninstall entry and an "Open with"
//! association, then starts png2svg.
//!
//!     png2svg-setup.exe              the wizard
//!     png2svg-setup.exe /quiet       install without a window
//!     png2svg-setup.exe /uninstall   remove everything it created
//!
//! The window is plain Win32: the crate has no dependencies, and a wizard for
//! one file and four registry values does not need a UI framework.

#![windows_subsystem = "windows"]

use std::ffi::c_void;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const APP: &[u8] = include_bytes!("../app/png2svg.exe");
const VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_NAME: &str = "png2svg";
const PROG_ID: &str = "png2svg.Image";
const SHORTCUT_NAME: &str = "png2svg.lnk";
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\png2svg";

/// The colour of the header band, the same indigo the program icon uses.
const ACCENT: u32 = 0x00D6_5C58; // 0x00BBGGRR
const TEXT: u32 = 0x0020_1C1B;
const DIM: u32 = 0x0054_504F;

// ------------------------------------------------------------------ win32 ----

type Hwnd = *mut c_void;
type Hbrush = *mut c_void;
type Hfont = *mut c_void;
type Hinstance = *mut c_void;
type Hicon = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct WndClassExW {
    size: u32,
    style: u32,
    wnd_proc: Option<unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize>,
    cls_extra: i32,
    wnd_extra: i32,
    instance: Hinstance,
    icon: Hicon,
    cursor: *mut c_void,
    background: Hbrush,
    menu_name: *const u16,
    class_name: *const u16,
    icon_small: Hicon,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
}

#[repr(C)]
struct PaintStruct {
    hdc: *mut c_void,
    erase: i32,
    paint: [i32; 4],
    restore: i32,
    inc_update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct BrowseInfoW {
    owner: Hwnd,
    root: *mut c_void,
    display_name: *mut u16,
    title: *mut u16,
    flags: u32,
    callback: *mut c_void,
    callback_data: isize,
    image: i32,
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: Hwnd, text: *const u16, caption: *const u16, kind: u32) -> i32;
    fn RegisterClassExW(class: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        text: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Hwnd,
        menu: Hwnd,
        instance: Hinstance,
        param: *mut c_void,
    ) -> Hwnd;
    fn DefWindowProcW(hwnd: Hwnd, message: u32, w_param: usize, l_param: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(code: i32);
    fn DestroyWindow(hwnd: Hwnd);
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn UpdateWindow(hwnd: Hwnd);
    fn SendMessageW(hwnd: Hwnd, message: u32, w_param: usize, l_param: isize) -> isize;
    fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
    fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
    fn GetWindowTextLengthW(hwnd: Hwnd) -> i32;
    fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
    fn SetFocus(hwnd: Hwnd);
    fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> *mut c_void;
    fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn AdjustWindowRectEx(rect: *mut Rect, style: u32, menu: i32, ex_style: u32) -> i32;
    fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
    fn FillRect(hdc: *mut c_void, rect: *const Rect, brush: Hbrush) -> i32;
    fn GetSystemMetrics(index: i32) -> i32;
    fn LoadIconW(instance: Hinstance, name: *const u16) -> Hicon;
    fn LoadCursorW(instance: Hinstance, name: *const u16) -> *mut c_void;
    fn SetProcessDPIAware() -> i32;
    fn GetDC(hwnd: Hwnd) -> *mut c_void;
    fn ReleaseDC(hwnd: Hwnd, hdc: *mut c_void) -> i32;
    fn TextOutW(hdc: *mut c_void, x: i32, y: i32, text: *const u16, len: i32) -> i32;
    fn DrawIconEx(
        hdc: *mut c_void,
        x: i32,
        y: i32,
        icon: Hicon,
        width: i32,
        height: i32,
        step: u32,
        brush: Hbrush,
        flags: u32,
    ) -> i32;
    fn SetBkMode(hdc: *mut c_void, mode: i32) -> i32;
    fn SetTextColor(hdc: *mut c_void, colour: u32) -> u32;
    fn IsDlgButtonChecked(hwnd: Hwnd, id: i32) -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(colour: u32) -> Hbrush;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> Hfont;
    fn SelectObject(hdc: *mut c_void, object: *mut c_void) -> *mut c_void;
    fn DeleteObject(object: *mut c_void) -> i32;
    fn GetDeviceCaps(hdc: *mut c_void, index: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Hinstance;
}

#[link(name = "shell32")]
extern "system" {
    fn SHBrowseForFolderW(info: *const BrowseInfoW) -> *mut c_void;
    fn SHGetPathFromIDListW(pidl: *const c_void, path: *mut u16) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(memory: *mut c_void);
}

// Window messages we handle.
const WM_DESTROY: u32 = 0x0002;
const WM_PAINT: u32 = 0x000F;
const WM_COMMAND: u32 = 0x0111;
const WM_SETFONT: u32 = 0x0030;
const WM_CTLCOLORSTATIC: u32 = 0x0138;
const WM_CTLCOLORBTN: u32 = 0x0135;
const WM_CLOSE: u32 = 0x0010;

// Control styles.
const WS_OVERLAPPED: u32 = 0x0000_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_BORDER: u32 = 0x0080_0000;
const ES_AUTOHSCROLL: u32 = 0x0080;
const BS_PUSHBUTTON: u32 = 0x0000_0000;
const BS_DEFPUSHBUTTON: u32 = 0x0000_0001;
const BS_AUTOCHECKBOX: u32 = 0x0000_0003;
const SS_LEFT: u32 = 0x0000_0000;
const SW_SHOW: i32 = 5;
const SW_SHOWNORMAL: i32 = 1;

// Control ids.
const ID_PATH: i32 = 1001;
const ID_BROWSE: i32 = 1002;
const ID_PRIMARY: i32 = 1003;
const ID_BACK: i32 = 1004;
const ID_CANCEL: i32 = 1005;
const ID_START: i32 = 1006;
const ID_LABEL: i32 = 1007;
const ID_HINT: i32 = 1008;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn message(text: &str, error: bool) {
    let text = wide(text);
    let caption = wide("png2svg");
    let kind = if error { 0x10 } else { 0x40 };
    unsafe {
        MessageBoxW(core::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), kind);
    }
}

/// Yes/No question. Returns true for Yes.
fn confirm(text: &str) -> bool {
    let text = wide(text);
    let caption = wide("png2svg");
    // MB_YESNO | MB_ICONQUESTION, and Yes is the default (second button).
    let kind = 0x0000_0004 | 0x0000_0020 | 0x0000_0100;
    unsafe { MessageBoxW(core::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), kind) == 6 }
}

fn install_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Programs").join(APP_NAME)
}

// ------------------------------------------------------------ shortcut ----
//
// A Start menu entry is a .lnk file, and the only supported way to write one
// is the shell's IShellLink interface. The installer has no dependencies, so
// the three COM calls it needs are declared here by hand.

#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const CLSID_SHELL_LINK: Guid = Guid {
    data1: 0x0002_1401,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_ISHELL_LINK_W: Guid = Guid {
    data1: 0x0002_14F9,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};
const IID_IPERSIST_FILE: Guid = Guid {
    data1: 0x0000_010B,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

const CLSCTX_INPROC_SERVER: u32 = 1;
const COINIT_APARTMENTTHREADED: u32 = 2;

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, coinit: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        rclsid: *const Guid,
        outer: *mut c_void,
        clsctx: u32,
        riid: *const Guid,
        out: *mut *mut c_void,
    ) -> i32;
}

/// Address of one vtable slot, counted from the start of the interface
/// (0 = QueryInterface, 1 = AddRef, 2 = Release).
unsafe fn slot(iface: *mut c_void, offset: usize) -> *const c_void {
    let vtable = *(iface as *mut *const *const c_void);
    *vtable.add(offset)
}

/// Address of one method, counted from zero after the three IUnknown slots.
unsafe fn method(iface: *mut c_void, index: usize) -> *const c_void {
    slot(iface, 3 + index)
}

unsafe fn com_set_text(iface: *mut c_void, index: usize, text: &str) {
    let text = wide(text);
    let call: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
        std::mem::transmute(method(iface, index));
    call(iface, text.as_ptr());
}

unsafe fn query(iface: *mut c_void, iid: &Guid) -> *mut c_void {
    let call: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        std::mem::transmute(slot(iface, 0));
    let mut out: *mut c_void = std::ptr::null_mut();
    if call(iface, iid, &mut out) < 0 {
        return std::ptr::null_mut();
    }
    out
}

unsafe fn release(iface: *mut c_void) {
    let call: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(slot(iface, 2));
    call(iface);
}

/// The per-user Start menu folder. Per-user install, per-user entry: nothing
/// here needs administrator rights.
fn start_menu_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)?;
    Some(
        base.join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs"),
    )
}

fn shortcut_path() -> Option<PathBuf> {
    Some(start_menu_dir()?.join(SHORTCUT_NAME))
}

/// Writes `png2svg.lnk` into the Start menu, pointing at the installed exe.
fn create_shortcut(exe: &Path) -> Result<PathBuf, String> {
    let link = shortcut_path().ok_or("no APPDATA folder for the Start menu")?;
    if let Some(dir) = link.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
    }

    let target = exe.display().to_string();
    let workdir = exe
        .parent()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let link_text = wide(&link.display().to_string());

    unsafe {
        // The installer runs on a plain thread; apartment-threaded COM is all
        // the shell shortcut object needs. A mode clash is not fatal here.
        let _ = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);

        let mut shell_link: *mut c_void = std::ptr::null_mut();
        let hr = CoCreateInstance(
            &CLSID_SHELL_LINK,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ISHELL_LINK_W,
            &mut shell_link,
        );
        if hr < 0 || shell_link.is_null() {
            CoUninitialize();
            return Err(format!("CoCreateInstance failed: 0x{:08X}", hr as u32));
        }

        // IShellLinkW: 17 = SetPath, 6 = SetWorkingDirectory, 4 = SetDescription,
        // 8 = SetArguments, 14 = SetIconLocation.
        com_set_text(shell_link, 17, &target);
        com_set_text(shell_link, 6, &workdir);
        com_set_text(shell_link, 4, "png2svg - PNG and JPEG to SVG");
        com_set_text(shell_link, 8, "");
        let icon = format!("{},0", target);
        let icon = wide(&icon);
        let set_icon: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
            std::mem::transmute(method(shell_link, 14));
        set_icon(shell_link, icon.as_ptr(), 0);

        let persist = query(shell_link, &IID_IPERSIST_FILE);
        let mut result = Ok(());
        if persist.is_null() {
            result = Err("IPersistFile is unavailable".to_string());
        } else {
            // IPersistFile: 3 = Save.
            let save: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 =
                std::mem::transmute(method(persist, 3));
            let hr = save(persist, link_text.as_ptr(), 1);
            if hr < 0 {
                result = Err(format!("saving the shortcut failed: 0x{:08X}", hr as u32));
            }
            release(persist);
        }
        release(shell_link);
        CoUninitialize();
        result?;
    }

    Ok(link)
}

fn remove_shortcut() {
    if let Some(link) = shortcut_path() {
        let _ = fs::remove_file(link);
    }
}

fn reg(args: &[&str]) -> bool {
    Command::new("reg.exe")
        .args(args)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// A string value from the uninstall key, or `None` when it is not there.
fn reg_read(name: &str) -> Option<String> {
    let output = Command::new("reg.exe")
        .args(["query", UNINSTALL_KEY, "/v", name])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().find(|l| l.contains(name))?;
    let (_, value) = line.split_once("REG_SZ")?;
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn install(dir: &Path, logs: &mut Vec<String>) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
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
    ]);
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
        &format!(r"HKCU\Software\Classes{}\DefaultIcon", PROG_ID),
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
            &format!(r"HKCU\Software\Classes{}\OpenWithProgids", ext),
            "/v",
            PROG_ID,
            "/t",
            "REG_NONE",
            "/f",
        ]);
    }

    // Start menu entry, so "you can start it from the Start menu" is true.
    match create_shortcut(&exe) {
        Ok(link) => log(logs, format!("start menu shortcut: {}", link.display())),
        Err(e) => log(logs, format!("start menu shortcut failed: {}", e)),
    }

    Ok(exe)
}

fn uninstall(logs: &mut Vec<String>) -> Result<(), String> {
    // The folder the user picked at install time, not the default guess.
    let dir = reg_read("InstallLocation")
        .map(PathBuf::from)
        .unwrap_or_else(install_dir);
    remove_shortcut();
    log(logs, "removed the start menu shortcut");
    reg(&["delete", UNINSTALL_KEY, "/f"]);
    for ext in [".png", ".jpg", ".jpeg"] {
        reg(&[
            "delete",
            &format!(r"HKCU\Software\Classes{}\OpenWithProgids", ext),
            "/v",
            PROG_ID,
            "/f",
        ]);
    }
    reg(&[
        "delete",
        &format!(r"HKCU\Software\Classes\{}", PROG_ID),
        "/f",
    ]);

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

// ------------------------------------------------------------------ wizard ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Welcome,
    Location,
    Working,
    Done,
}

/// Everything the window procedure needs. One instance, owned by `main` and
/// reached through the window's user data, so no globals are needed.
struct Wizard {
    hwnd: Hwnd,
    page: Page,
    scale: i32,
    font: Hfont,
    font_bold: Hfont,
    font_title: Hfont,
    white: Hbrush,
    accent: Hbrush,
    icon: Hicon,
    label: Hwnd,
    hint: Hwnd,
    path: Hwnd,
    browse: Hwnd,
    primary: Hwnd,
    back: Hwnd,
    cancel: Hwnd,
    start: Hwnd,
    installed: PathBuf,
    logs: Vec<String>,
}

impl Wizard {
    fn px(&self, value: i32) -> i32 {
        (value * self.scale) / 96
    }
}

const WINDOW_W: i32 = 560;
const WINDOW_H: i32 = 392;

/// The wizard behind a window, or `None` while the window is still being built.
unsafe fn wizard(hwnd: Hwnd) -> Option<&'static mut Wizard> {
    let raw = GetWindowLongPtrW(hwnd, -21) as *mut Wizard; // GWLP_USERDATA
    if raw.is_null() {
        None
    } else {
        Some(&mut *raw)
    }
}

#[link(name = "user32")]
extern "system" {
    fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
}

fn set_window_data(hwnd: Hwnd, value: isize) {
    unsafe {
        SetWindowLongPtrW(hwnd, -21, value);
    }
}

unsafe fn create_child(
    parent: Hwnd,
    class: &str,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    id: i32,
    font: Hfont,
) -> Hwnd {
    let class = wide(class);
    let text = wide(text);
    let hwnd = CreateWindowExW(
        0,
        class.as_ptr(),
        text.as_ptr(),
        WS_CHILD | WS_VISIBLE | style,
        x,
        y,
        width,
        height,
        parent,
        id as Hwnd,
        GetModuleHandleW(core::ptr::null()),
        core::ptr::null_mut(),
    );
    if !hwnd.is_null() && !font.is_null() {
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
    }
    hwnd
}

fn text_of(hwnd: Hwnd) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; len as usize + 1];
        GetWindowTextW(hwnd, buf.as_mut_ptr(), len + 1);
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn set_text(hwnd: Hwnd, text: &str) {
    let text = wide(text);
    unsafe {
        SetWindowTextW(hwnd, text.as_ptr());
    }
}

fn show(hwnd: Hwnd, visible: bool) {
    unsafe {
        ShowWindow(hwnd, if visible { SW_SHOW } else { 0 });
    }
}

fn set_label(hwnd: Hwnd, text: &str) {
    set_text(hwnd, text);
}

// --------------------------------------------------------------- messages ----

unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
    match msg {
        WM_COMMAND => {
            let id = (w & 0xFFFF) as i32;
            if let Some(app) = wizard(hwnd) {
                match id {
                    ID_PRIMARY => app.primary(),
                    ID_BACK => app.show_page(Page::Welcome),
                    ID_CANCEL => {
                        if app.page == Page::Working {
                            return 0;
                        }
                        DestroyWindow(hwnd);
                    }
                    ID_BROWSE => app.browse(),
                    _ => {}
                }
            } else if id == ID_CANCEL {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_CLOSE => {
            if let Some(app) = wizard(hwnd) {
                if app.page == Page::Working {
                    return 0;
                }
                if app.page == Page::Done {
                    DestroyWindow(hwnd);
                    return 0;
                }
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            // Labels and the checkbox sit on the white body, not on the
            // window's default grey.
            let hdc = w as Hwnd;
            SetBkMode(hdc, 1);
            SetTextColor(hdc, TEXT);
            if let Some(app) = wizard(hwnd) {
                if msg == WM_CTLCOLORSTATIC && l as Hwnd == app.hint {
                    SetTextColor(hdc, DIM);
                }
                return app.white as isize;
            }
            0
        }
        WM_PAINT => {
            let mut ps: PaintStruct = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut client = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut client);
            if let Some(app) = wizard(hwnd) {
                // White body, indigo band with the icon and the product name.
                let body = Rect {
                    left: 0,
                    top: 0,
                    right: client.right,
                    bottom: client.bottom,
                };
                FillRect(hdc, &body, app.white);
                let band = Rect {
                    left: 0,
                    top: 0,
                    right: client.right,
                    bottom: app.px(84),
                };
                FillRect(hdc, &band, app.accent);
                let size = app.px(40);
                DrawIconEx(
                    hdc,
                    app.px(24),
                    app.px(22),
                    app.icon,
                    size,
                    size,
                    0,
                    core::ptr::null_mut(),
                    0x0003,
                );
                SetBkMode(hdc, 1);
                SetTextColor(hdc, 0x00FF_FFFF);
                SelectObject(hdc, app.font_title);
                let title = wide("png2svg");
                TextOutW(hdc, app.px(76), app.px(20), title.as_ptr(), 7);
                SelectObject(hdc, app.font);
                let sub = wide(&format!(
                    "PNG and JPEG to SVG, entirely on this PC  ·  version {}",
                    VERSION
                ));
                TextOutW(
                    hdc,
                    app.px(78),
                    app.px(48),
                    sub.as_ptr(),
                    sub.len() as i32 - 1,
                );
            }
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

impl Wizard {
    /// The one button that changes meaning per page.
    fn primary(&mut self) {
        match self.page {
            Page::Welcome => self.show_page(Page::Location),
            Page::Location => self.install_now(),
            Page::Done => {
                if unsafe { IsDlgButtonChecked(self.hwnd, ID_START) } != 0 {
                    let _ = Command::new(&self.installed).spawn();
                }
                let hwnd = self.hwnd;
                unsafe {
                    DestroyWindow(hwnd);
                }
            }
            Page::Working => {}
        }
    }

    fn show_page(&mut self, page: Page) {
        self.page = page;
        match page {
            Page::Welcome => {
                set_label(
                    self.label,
                    "This installs png2svg for your account.\r\n\r\n\
                     \u{2022}  No administrator rights needed.\r\n\
                     \u{2022}  Everything stays on this PC: no upload, no account.\r\n\
                     \u{2022}  About 5 MB in your own program folder.\r\n\
                     \u{2022}  You can remove it any time in Settings > Apps.",
                );
                show(self.label, true);
                show(self.hint, false);
                show(self.path, false);
                show(self.browse, false);
                show(self.start, false);
                set_text(self.primary, "Next");
                show(self.primary, true);
                show(self.back, false);
                set_text(self.cancel, "Cancel");
                unsafe {
                    SetFocus(self.primary);
                }
            }
            Page::Location => {
                set_label(self.label, "Install location");
                set_label(
                    self.hint,
                    "png2svg.exe, a short README and the licence go here.",
                );
                show(self.label, true);
                show(self.hint, true);
                show(self.path, true);
                show(self.browse, true);
                show(self.start, false);
                set_text(self.primary, "Install");
                show(self.primary, true);
                show(self.back, true);
                set_text(self.cancel, "Cancel");
                unsafe {
                    SendMessageW(self.path, 0x00B1, 0, -1); // EM_SETSEL: select all
                    SetFocus(self.path);
                }
            }
            Page::Working => {
                set_label(self.label, "Installing\u{2026}");
                set_label(self.hint, "");
                show(self.label, true);
                show(self.hint, true);
                show(self.path, false);
                show(self.browse, false);
                show(self.start, false);
                show(self.primary, false);
                show(self.back, false);
                set_text(self.cancel, "Cancel");
                unsafe {
                    EnableWindow(self.cancel, 0);
                    InvalidateRect(self.hwnd, core::ptr::null(), 1);
                    UpdateWindow(self.hwnd);
                }
            }
            Page::Done => {
                set_label(
                    self.label,
                    &format!(
                        "png2svg {} is installed.\r\n\r\n{}",
                        VERSION,
                        self.installed.display()
                    ),
                );
                set_label(
                    self.hint,
                    "Start it from the Start menu, or open a PNG or JPEG with it.\r\n\
                     Uninstall it any time in Settings > Apps.",
                );
                show(self.label, true);
                show(self.hint, true);
                show(self.path, false);
                show(self.browse, false);
                show(self.start, true);
                show(self.primary, true);
                set_text(self.primary, "Finish");
                show(self.back, false);
                show(self.cancel, false);
                unsafe {
                    SetFocus(self.primary);
                }
            }
        }
    }

    fn install_now(&mut self) {
        let target = PathBuf::from(text_of(self.path).trim());
        if target.as_os_str().is_empty() {
            message("Choose a folder for png2svg.", true);
            return;
        }
        self.show_page(Page::Working);
        let mut logs = vec![format!(
            "png2svg-setup {} - install to {}",
            VERSION,
            target.display()
        )];
        match install(&target, &mut logs) {
            Ok(exe) => {
                log(&mut logs, "result: ok");
                flush_log(&logs);
                self.installed = exe;
                self.logs = logs;
                self.show_page(Page::Done);
            }
            Err(e) => {
                log(&mut logs, format!("result: error: {}", e));
                flush_log(&logs);
                self.logs = logs;
                self.show_page(Page::Location);
                message(&e, true);
            }
        }
    }

    fn browse(&mut self) {
        let mut name = vec![0u16; 260];
        let title = wide("Where should png2svg be installed?");
        let mut info = BrowseInfoW {
            owner: self.hwnd,
            root: core::ptr::null_mut(),
            display_name: name.as_mut_ptr(),
            title: title.as_ptr() as *mut u16,
            // Only real folders, with the resizable explorer-style dialog.
            flags: 0x0000_0001 | 0x0000_0040,
            callback: core::ptr::null_mut(),
            callback_data: 0,
            image: 0,
        };
        unsafe {
            let pidl = SHBrowseForFolderW(&mut info);
            if pidl.is_null() {
                return;
            }
            let mut path = vec![0u16; 1024];
            if SHGetPathFromIDListW(pidl, path.as_mut_ptr()) != 0 {
                let text = String::from_utf16_lossy(
                    &path[..path.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                // The chooser returns the parent; the app gets its own folder.
                let chosen = Path::new(&text).join(APP_NAME);
                set_text(self.path, &chosen.display().to_string());
            }
            CoTaskMemFree(pidl);
        }
    }
}

fn run_wizard() -> i32 {
    unsafe {
        let _ = SetProcessDPIAware();
        let instance = GetModuleHandleW(core::ptr::null());

        // Every size below is written for 96 dpi and scaled here.
        let screen_dc = GetDC(core::ptr::null_mut());
        let dpi = GetDeviceCaps(screen_dc, 88); // LOGPIXELSX
        ReleaseDC(core::ptr::null_mut(), screen_dc);
        let scale = if dpi >= 96 { dpi } else { 96 };
        let px = |v: i32| (v * scale) / 96;

        let icon = LoadIconW(instance, 1 as *const u16);
        let class_name = wide("png2svg-setup");
        let class = WndClassExW {
            size: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            wnd_proc: Some(wnd_proc),
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon,
            cursor: LoadCursorW(core::ptr::null_mut(), 32512 as *const u16),
            background: CreateSolidBrush(0x00FF_FFFF),
            menu_name: core::ptr::null(),
            class_name: class_name.as_ptr(),
            icon_small: icon,
        };
        if RegisterClassExW(&class) == 0 {
            return 1;
        }

        // The window style adds a title bar and a frame around the client, so
        // the sizes above are for the *client* and the window is grown to fit.
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = Rect {
            left: 0,
            top: 0,
            right: px(WINDOW_W),
            bottom: px(WINDOW_H),
        };
        AdjustWindowRectEx(&mut frame, style, 0, 0);
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        let screen_w = GetSystemMetrics(0);
        let screen_h = GetSystemMetrics(1);
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            wide("png2svg setup").as_ptr(),
            style,
            (screen_w - width) / 2,
            (screen_h - height) / 2,
            width,
            height,
            core::ptr::null_mut(),
            core::ptr::null_mut(),
            instance,
            core::ptr::null_mut(),
        );
        if hwnd.is_null() {
            return 1;
        }

        let face = wide("Segoe UI");
        let font = CreateFontW(
            -px(12), 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
        );
        let font_bold = CreateFontW(
            -px(12), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
        );
        let font_title = CreateFontW(
            -px(19), 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0, face.as_ptr(),
        );
        let white = CreateSolidBrush(0x00FF_FFFF);
        let accent = CreateSolidBrush(ACCENT);

        let default_dir = install_dir();
        let label = create_child(
            hwnd,
            "static",
            "",
            SS_LEFT,
            px(24),
            px(104),
            px(512),
            px(150),
            ID_LABEL,
            font,
        );
        let hint = create_child(
            hwnd,
            "static",
            "",
            SS_LEFT,
            px(24),
            px(160),
            px(512),
            px(40),
            ID_HINT,
            font,
        );
        let path = create_child(
            hwnd,
            "edit",
            &default_dir.display().to_string(),
            WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL,
            px(24),
            px(124),
            px(408),
            px(24),
            ID_PATH,
            font,
        );
        let browse = create_child(
            hwnd,
            "button",
            "Browse\u{2026}",
            BS_PUSHBUTTON | WS_TABSTOP,
            px(440),
            px(123),
            px(96),
            px(26),
            ID_BROWSE,
            font,
        );
        let primary = create_child(
            hwnd,
            "button",
            "Next",
            BS_DEFPUSHBUTTON | WS_TABSTOP,
            px(348),
            px(340),
            px(188),
            px(30),
            ID_PRIMARY,
            font,
        );
        let back = create_child(
            hwnd,
            "button",
            "Back",
            BS_PUSHBUTTON | WS_TABSTOP,
            px(240),
            px(340),
            px(100),
            px(30),
            ID_BACK,
            font,
        );
        let cancel = create_child(
            hwnd,
            "button",
            "Cancel",
            BS_PUSHBUTTON | WS_TABSTOP,
            px(24),
            px(340),
            px(100),
            px(30),
            ID_CANCEL,
            font,
        );
        let start = create_child(
            hwnd,
            "button",
            "Start png2svg now",
            BS_AUTOCHECKBOX | WS_TABSTOP,
            px(24),
            px(300),
            px(240),
            px(24),
            ID_START,
            font,
        );
        if start.is_null() {
            return 1;
        }
        SendMessageW(start, 0x00F1, 1, 0); // BM_SETCHECK
        SendMessageW(label, WM_SETFONT, font_bold as usize, 1);

        let app = Box::new(Wizard {
            hwnd,
            page: Page::Welcome,
            scale,
            font,
            font_bold,
            font_title,
            white,
            accent,
            icon,
            label,
            hint,
            path,
            browse,
            primary,
            back,
            cancel,
            start,
            installed: PathBuf::new(),
            logs: Vec::new(),
        });
        let app = Box::into_raw(app);
        set_window_data(hwnd, app as isize);
        {
            let app = &mut *app;
            app.show_page(Page::Welcome);
        }

        ShowWindow(hwnd, SW_SHOWNORMAL);
        UpdateWindow(hwnd);

        let mut msg: Msg = std::mem::zeroed();
        while GetMessageW(&mut msg, core::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // The window is gone; the box and its GDI objects go with it.
        if !(*app).font.is_null() {
            DeleteObject((*app).font);
            DeleteObject((*app).font_bold);
            DeleteObject((*app).font_title);
            DeleteObject((*app).white);
            DeleteObject((*app).accent);
        }
        drop(Box::from_raw(app));
        0
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/quiet") || a.eq_ignore_ascii_case("--quiet"));
    let remove = args
        .iter()
        .any(|a| a.eq_ignore_ascii_case("/uninstall") || a.eq_ignore_ascii_case("--uninstall"));

    if remove {
        let mut lines = vec![format!("png2svg-setup {} - uninstall", VERSION)];
        if !quiet && !confirm("Remove png2svg from this account?") {
            std::process::exit(0);
        }
        let result = uninstall(&mut lines);
        log(
            &mut lines,
            match &result {
                Ok(()) => "result: ok".to_string(),
                Err(e) => format!("result: error: {}", e),
            },
        );
        flush_log(&lines);
        match result {
            Ok(()) => {
                if !quiet {
                    message("png2svg was removed from this account.", false);
                }
                std::process::exit(0);
            }
            Err(e) => {
                if !quiet {
                    message(&e, true);
                }
                std::process::exit(1);
            }
        }
    }

    if quiet {
        // Silent install, for a script or a machine setup.
        let mut lines = vec![format!("png2svg-setup {} - quiet install", VERSION)];
        let result = install(&install_dir(), &mut lines);
        log(
            &mut lines,
            match &result {
                Ok(_) => "result: ok".to_string(),
                Err(e) => format!("result: error: {}", e),
            },
        );
        flush_log(&lines);
        std::process::exit(if result.is_ok() { 0 } else { 1 });
    }

    std::process::exit(run_wizard());
}
