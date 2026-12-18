//! Checking GitHub for a newer release, and replacing this program with it.
//!
//! Nothing new is pulled in: WinHTTP ships with Windows and does the HTTPS, and
//! the swap is plain file work. The only network calls are one request for the
//! latest release and one download of the plain `png2svg.exe` asset.
//!
//! The swap cannot happen from inside the running program, because Windows
//! keeps a program's own file locked. So the downloaded copy is started with
//! `--apply-update`: it waits for this process to end, moves the old file
//! aside, puts itself in its place and starts the new version. The user sees a
//! restart, nothing else.

use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Where the releases live. Public, so no token is involved.
const REPO: &str = "tariktech7/png2svg";
/// File name of the plain program asset the updater downloads.
const ASSET_NAME: &str = "png2svg.exe";
const MAX_JSON: usize = 2 * 1024 * 1024;
const MAX_PROGRAM: usize = 128 * 1024 * 1024;
/// Name of the old copy while a swap is in progress.
const BACKUP_NAME: &str = "png2svg-old.exe";

/// A release that is newer than this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Version without the leading `v`, e.g. `1.1.1`.
    pub version: String,
    /// Direct download of the program file.
    pub url: String,
}

// ---------------------------------------------------------------- versions ---

/// `1.2.3`, `v1.2.3` and `1.2` all parse; anything else is `None`.
pub fn version_triple(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let mut parts = [0u64; 3];
    let mut count = 0;
    for piece in text.split('.') {
        if count == 3 {
            break;
        }
        let digits: String = piece.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            break;
        }
        parts[count] = digits.parse().ok()?;
        count += 1;
    }
    (count > 0).then_some((parts[0], parts[1], parts[2]))
}

/// Is `candidate` a later version than `current`?
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (version_triple(candidate), version_triple(current)) {
        (Some(new), Some(old)) => new > old,
        _ => false,
    }
}

// -------------------------------------------------------------------- JSON ---

/// Every string value stored under `key`, in document order.
fn json_strings(json: &str, key: &str) -> Vec<String> {
    let needle = format!("\"{}\"", key);
    let mut out = Vec::new();
    let mut rest = json;
    while let Some(at) = rest.find(&needle) {
        rest = &rest[at + needle.len()..];
        let Some(after) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let Some(after) = after.trim_start().strip_prefix('"') else {
            continue;
        };
        if let Some(end) = after.find('"') {
            out.push(after[..end].to_string());
        }
    }
    out
}

/// The download URL of the plain program asset.
///
/// A release also carries a portable zip and a setup program; only the bare
/// `.exe` can replace a running installation without unpacking anything.
fn program_asset(json: &str) -> Option<String> {
    let urls = json_strings(json, "browser_download_url");
    let wanted = format!("/{}", ASSET_NAME);
    urls.iter()
        .find(|url| url.to_ascii_lowercase().ends_with(&wanted))
        .or_else(|| urls.iter().find(|url| url.to_ascii_lowercase().ends_with(".exe")))
        .cloned()
}

/// Read the newest release out of GitHub's `releases/latest` answer.
pub fn release_from_json(json: &str) -> Option<Release> {
    let tag = json_strings(json, "tag_name").into_iter().next()?;
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if version_triple(&version).is_none() {
        return None;
    }
    let url = program_asset(json)?;
    Some(Release { version, url })
}

// -------------------------------------------------------------------- HTTP ---

/// Split `https://host:port/path?query` into its parts.
fn split_url(url: &str) -> Option<(String, u16, String, bool)> {
    let (rest, secure) = if let Some(rest) = url.strip_prefix("https://") {
        (rest, true)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (rest, false)
    } else {
        return None;
    };
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return None;
    }
    let default_port = if secure { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() => {
            (host.to_string(), port.parse().ok()?)
        }
        _ => (authority.to_string(), default_port),
    };
    Some((host, port, path.to_string(), secure))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One WinHTTP handle, closed however the request ends.
struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// GET a URL and return the body. Follows redirects (GitHub answers release
/// downloads with one).
#[allow(unsafe_code)]
fn http_get(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let (host, port, path, secure) = split_url(url).ok_or_else(|| format!("bad url: {url}"))?;

    unsafe {
        use windows_sys::Win32::Networking::WinHttp::*;

        let agent = wide("png2svg");
        let mut session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            std::ptr::null(),
            std::ptr::null(),
            0,
        );
        if session.is_null() {
            session = WinHttpOpen(
                agent.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            );
        }
        let session = Handle(session);
        if session.0.is_null() {
            return Err("WinHTTP is not available".to_string());
        }

        let host_wide = wide(&host);
        let connect = Handle(WinHttpConnect(session.0, host_wide.as_ptr(), port, 0));
        if connect.0.is_null() {
            return Err(format!("cannot reach {host}"));
        }

        let path_wide = wide(&path);
        let verb = wide("GET");
        let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path_wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        ));
        if request.0.is_null() {
            return Err("cannot build the request".to_string());
        }

        // GitHub redirects the download to its storage host; the default policy
        // would refuse that hop.
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const core::ffi::c_void,
            4,
        );

        let headers = "Accept: application/vnd.github+json\r\n";
        let headers_wide = wide(headers);
        let sent = WinHttpSendRequest(
            request.0,
            headers_wide.as_ptr(),
            headers.len() as u32,
            std::ptr::null(),
            0,
            0,
            0,
        );
        if sent == 0 {
            return Err(format!("cannot send the request to {host}"));
        }
        if WinHttpReceiveResponse(request.0, std::ptr::null_mut()) == 0 {
            return Err(format!("no answer from {host}"));
        }

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let got_status = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut core::ffi::c_void,
            &mut status_len,
            std::ptr::null_mut(),
        );
        if got_status == 0 {
            return Err("cannot read the answer status".to_string());
        }
        if status != 200 {
            return Err(format!("GitHub answered {status}"));
        }

        let mut body: Vec<u8> = Vec::new();
        loop {
            let mut available: u32 = 0;
            if WinHttpQueryDataAvailable(request.0, &mut available) == 0 || available == 0 {
                break;
            }
            let mut chunk = vec![0u8; available.min(64 * 1024) as usize];
            let mut read: u32 = 0;
            let ok = WinHttpReadData(
                request.0,
                chunk.as_mut_ptr() as *mut core::ffi::c_void,
                chunk.len() as u32,
                &mut read,
            );
            if ok == 0 {
                return Err("the download stopped early".to_string());
            }
            chunk.truncate(read as usize);
            body.extend_from_slice(&chunk);
            if body.len() > limit {
                return Err("the download is too large".to_string());
            }
        }
        if body.is_empty() {
            return Err("the download is empty".to_string());
        }
        Ok(body)
    }
}

/// Where the newest release is asked for. `PNG2SVG_UPDATE_URL` points the check
/// at something else, which is how the update is tested without publishing.
fn api_url() -> String {
    match std::env::var("PNG2SVG_UPDATE_URL") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => format!("https://api.github.com/repos/{REPO}/releases/latest"),
    }
}

/// Look for a newer release. `None` covers every "nothing to do" case: no
/// network, no answer, no newer version.
pub fn check() -> Option<Release> {
    if std::env::var_os("PNG2SVG_NO_UPDATE").is_some() {
        return None;
    }
    let body = http_get(&api_url(), MAX_JSON).ok()?;
    let text = String::from_utf8_lossy(&body);
    let release = release_from_json(&text)?;
    is_newer(&release.version, env!("CARGO_PKG_VERSION")).then_some(release)
}

// ----------------------------------------------------------------- install ---

/// Can this program write next to itself? Asked *before* the window closes, so
/// a read-only folder ends in a message instead of a vanished program.
fn folder_is_writable(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else {
        return false;
    };
    let probe = dir.join(".png2svg-write-test");
    match fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn update_command(program: &Path) -> Command {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut cmd = Command::new(program);
    // Rust duplicates inherited standard handles before CreateProcessW.
    // After FreeConsole these can be stale and fail with ERROR_NOT_SUPPORTED.
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// Download the new program and hand the swap to it.
///
/// Returns when the helper is running; the caller must then exit so the helper
/// can replace the file.
pub fn install_and_restart(
    release: &Release,
    current: &Path,
    reopen: Option<&Path>,
) -> Result<(), String> {
    if !folder_is_writable(current) {
        return Err(format!(
            "cannot write to {} - move png2svg to a folder you own, or use the installer",
            current.parent().unwrap_or(Path::new(".")).display()
        ));
    }

    let staged_dir = std::env::temp_dir().join("png2svg-update");
    fs::create_dir_all(&staged_dir)
        .map_err(|e| format!("cannot create {}: {e}", staged_dir.display()))?;
    let staged = staged_dir.join(format!("png2svg-{}.exe", release.version));

    let bytes = http_get(&release.url, MAX_PROGRAM)?;
    if bytes.len() < 1024 || &bytes[..2] != b"MZ" {
        return Err("the download is not a Windows program".to_string());
    }
    fs::write(&staged, &bytes).map_err(|e| format!("cannot write {}: {e}", staged.display()))?;

    let mut cmd = update_command(&staged);
    cmd.arg("--apply-update")
        .arg(current)
        .arg(std::process::id().to_string());
    if let Some(path) = reopen {
        cmd.arg(path);
    }
    cmd.spawn()
        .map_err(|e| format!("cannot start the update: {e}"))?;
    Ok(())
}

/// Wait until a process ends, so its file is no longer in use.
#[allow(unsafe_code)]
fn wait_for_exit(pid: u32, millis: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle != 0 {
            WaitForSingleObject(handle, millis);
            CloseHandle(handle);
        }
    }
}

/// Move the old file aside, put this build in its place, start it.
fn swap(target: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot find the download: {e}"))?;
    if me == target {
        return Ok(());
    }
    let backup = target.with_file_name(BACKUP_NAME);

    let mut last = String::from("the old file is still in use");
    for attempt in 0..40 {
        let _ = fs::remove_file(&backup);
        match fs::rename(target, &backup) {
            Ok(()) => {
                if let Err(e) = fs::copy(&me, target) {
                    // Put the old program back: a failed update must never
                    // leave the user without one.
                    let _ = fs::rename(&backup, target);
                    return Err(format!("cannot replace {}: {e}", target.display()));
                }
                let _ = fs::remove_file(&backup);
                return Ok(());
            }
            Err(e) => {
                last = e.to_string();
                // The old process usually lets go within a few hundred ms.
                std::thread::sleep(std::time::Duration::from_millis(150 + attempt * 20));
            }
        }
    }
    Err(format!("cannot move the old program aside: {last}"))
}

fn start(program: &Path, reopen: Option<&Path>) {
    let mut cmd = update_command(program);
    if let Some(path) = reopen {
        if path.is_file() {
            cmd.arg(path);
        }
    }
    if let Some(dir) = program.parent() {
        cmd.current_dir(dir);
    }
    let _ = cmd.spawn();
}

/// Windows lists the installed version in Settings > Apps. The setup writes it,
/// and an update from inside the program would leave the old number standing. A
/// portable copy has no entry, or one that belongs to another folder: then
/// nothing is written.
#[allow(unsafe_code)]
fn note_installed_version(target: &Path) {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\png2svg");
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: every string is NUL terminated and outlives the call, and `size`
    // is the length of `buf` in bytes.
    let found = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("InstallLocation").as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if found != 0 {
        return;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let listed = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    let same = |a: &Path, b: &Path| {
        matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
    };
    if !target.parent().map_or(false, |dir| same(dir, &listed)) {
        return;
    }
    let version = wide(env!("CARGO_PKG_VERSION"));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            wide("DisplayVersion").as_ptr(),
            REG_SZ,
            version.as_ptr().cast(),
            (version.len() * 2) as u32,
        );
    }
}

/// `png2svg --apply-update <target> <pid> [image]`
///
/// Runs in the freshly downloaded copy. It never returns.
pub fn apply_update(args: &[String]) -> ! {
    crate::console::detach_if_alone();

    let (Some(target), Some(pid)) = (args.get(1), args.get(2)) else {
        std::process::exit(2);
    };
    let target = PathBuf::from(target);
    let pid: u32 = pid.parse().unwrap_or(0);
    let reopen = args.get(3).map(PathBuf::from);

    wait_for_exit(pid, 30_000);
    match swap(&target) {
        Ok(()) => {
            note_installed_version(&target);
            start(&target, reopen.as_deref());
            std::process::exit(0);
        }
        Err(_) => std::process::exit(1),
    }
}

/// Is this copy installed from the Microsoft Store (an MSIX package)? Then the
/// Store keeps it up to date, the program folder is read-only, and the store
/// rules forbid an update of its own.
#[allow(unsafe_code)]
pub fn store_managed() -> bool {
    use windows_sys::Win32::Foundation::APPMODEL_ERROR_NO_PACKAGE;
    use windows_sys::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
    let mut len = 0u32;
    // SAFETY: a length of 0 with a null buffer only asks whether there is a
    // package; nothing is written but `len`.
    let found = unsafe { GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) };
    found != APPMODEL_ERROR_NO_PACKAGE
}

/// Remove the leftover copy of an interrupted update. Called at start-up.
pub fn cleanup() {
    if store_managed() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        let backup = exe.with_file_name(BACKUP_NAME);
        if backup.is_file() {
            let _ = fs::remove_file(backup);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_with_and_without_a_leading_v() {
        assert_eq!(version_triple("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(version_triple("1.2.3"), Some((1, 2, 3)));
        assert_eq!(version_triple("1.2"), Some((1, 2, 0)));
        assert_eq!(version_triple("2"), Some((2, 0, 0)));
        assert_eq!(version_triple("nightly"), None);
    }

    #[test]
    fn only_a_higher_version_counts_as_newer() {
        assert!(is_newer("1.1.1", "1.1.0"));
        assert!(is_newer("v1.2.0", "1.1.9"));
        assert!(!is_newer("1.1.0", "1.1.0"));
        assert!(!is_newer("1.0.9", "1.1.0"));
        assert!(!is_newer("garbage", "1.1.0"));
    }

    /// The answer carries three assets; the updater must take the bare
    /// program, not the zip and not the setup.
    #[test]
    fn the_program_asset_is_picked_from_a_release() {
        let json = r#"{"tag_name":"v1.2.0","assets":[
            {"name":"png2svg-portable.zip","browser_download_url":"https://example.test/download/v1.2.0/png2svg-portable.zip"},
            {"name":"png2svg.exe","browser_download_url":"https://example.test/download/v1.2.0/png2svg.exe"},
            {"name":"png2svg-setup.exe","browser_download_url":"https://example.test/download/v1.2.0/png2svg-setup.exe"}
        ]}"#;
        let release = release_from_json(json).expect("release");
        assert_eq!(release.version, "1.2.0");
        assert_eq!(
            release.url,
            "https://example.test/download/v1.2.0/png2svg.exe"
        );
    }

    #[test]
    fn a_release_without_a_program_file_is_ignored() {
        let json = r#"{"tag_name":"v9.9.9","assets":[{"browser_download_url":"https://example.test/x.zip"}]}"#;
        assert!(release_from_json(json).is_none());
        assert!(release_from_json(r#"{"message":"Not Found"}"#).is_none());
    }

    #[test]
    fn urls_split_into_host_port_and_path() {
        assert_eq!(
            split_url("https://api.github.com/repos/a/b/releases/latest"),
            Some((
                "api.github.com".to_string(),
                443,
                "/repos/a/b/releases/latest".to_string(),
                true
            ))
        );
        assert_eq!(
            split_url("http://127.0.0.1:8899/release.json"),
            Some((
                "127.0.0.1".to_string(),
                8899,
                "/release.json".to_string(),
                false
            ))
        );
        assert_eq!(
            split_url("https://example.test"),
            Some(("example.test".to_string(), 443, "/".to_string(), true))
        );
        assert!(split_url("ftp://example.test/x").is_none());
        assert!(split_url("not a url").is_none());
    }

    /// The JSON reader must not be fooled by the key appearing inside another
    /// string, and must survive compact as well as spaced formatting.
    #[test]
    fn json_reader_finds_the_tag() {
        assert_eq!(
            json_strings(r#"{"tag_name":"v3.0.0"}"#, "tag_name"),
            vec!["v3.0.0".to_string()]
        );
        assert_eq!(
            json_strings(
                r#"{ "body": "text about tag_name", "tag_name" : "v3.1.0" }"#,
                "tag_name"
            ),
            vec!["v3.1.0".to_string()]
        );
    }
}
