//! Checking GitHub for a newer release, and replacing this program with it.
//!
//! WinHTTP ships with Windows and does the HTTPS. The only network calls are one request for the
//! latest release and one download of the plain `png2svg.exe` asset.
//!
//! The swap cannot happen from inside the running program, because Windows
//! keeps a program's own file locked. So the downloaded copy is started with
//! `--apply-update`: it waits for this process to end, replaces the old file
//! and starts the new version.

use std::fs;
use std::io::{self, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where the releases live. Public, so no token is involved.
const REPO: &str = "tariktech7/png2svg";
/// File name of the plain program asset the updater downloads.
const ASSET_NAME: &str = "png2svg.exe";
const MAX_JSON: usize = 2 * 1024 * 1024;
const MAX_PROGRAM: usize = 128 * 1024 * 1024;
/// Backup files left by older versions of the updater.
const BACKUP_NAME: &str = "png2svg-old.exe";

/// A release that is newer than this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Version without the leading `v`, e.g. `1.1.1`.
    pub version: String,
    /// Direct download of the program file.
    pub url: String,
    /// The SHA-256 GitHub took when the file was uploaded, in hex.
    pub sha256: Option<String>,
}

// ---------------------------------------------------------------- versions ---

/// `1.2.3`, `v1.2.3` and `1.2` all parse; anything else is `None`.
pub fn version_triple(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let mut parts = [0u64; 3];
    for (i, piece) in text.split('.').enumerate() {
        if !piece.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *parts.get_mut(i)? = piece.parse().ok()?;
    }
    Some((parts[0], parts[1], parts[2]))
}

/// Is `candidate` a later version than `current`?
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (version_triple(candidate), version_triple(current)) {
        (Some(new), Some(old)) => new > old,
        _ => false,
    }
}

// -------------------------------------------------------------------- JSON ---

const MAX_JSON_DEPTH: usize = 64;

enum Json {
    Null,
    Bool(bool),
    Number,
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(fields) => fields.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }
    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }
    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn parse(text: &'a str) -> Option<Json> {
        let mut p = JsonParser { bytes: text.as_bytes(), pos: 0 };
        let value = p.value(0)?;
        p.ws();
        (p.pos == p.bytes.len()).then_some(value)
    }

    fn ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, b: u8) -> bool {
        if self.bytes.get(self.pos) == Some(&b) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<Json> {
        if depth > MAX_JSON_DEPTH {
            return None;
        }
        self.ws();
        match *self.bytes.get(self.pos)? {
            b'"' => self.string().map(Json::Str),
            b'{' => self.object(depth + 1),
            b'[' => self.array(depth + 1),
            b't' => self.literal(b"true", Json::Bool(true)),
            b'f' => self.literal(b"false", Json::Bool(false)),
            b'n' => self.literal(b"null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn literal(&mut self, word: &[u8], out: Json) -> Option<Json> {
        if self.bytes.get(self.pos..self.pos + word.len()) == Some(word) {
            self.pos += word.len();
            Some(out)
        } else {
            None
        }
    }

    fn number(&mut self) -> Option<Json> {
        let _ = self.eat(b'-');
        match *self.bytes.get(self.pos)? {
            b'0' => self.pos += 1,
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return None,
        }
        if self.eat(b'.') {
            if !matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if self.eat(b'e') || self.eat(b'E') {
            let _ = self.eat(b'+') || self.eat(b'-');
            if !matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                return None;
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        Some(Json::Number)
    }

    fn hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        let s = std::str::from_utf8(slice).ok()?;
        let v = u16::from_str_radix(s, 16).ok()?;
        self.pos += 4;
        Some(v)
    }

    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut out = String::new();
        loop {
            let b = *self.bytes.get(self.pos)?;
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if !self.eat(b'\\') || !self.eat(b'u') {
                                    return None;
                                }
                                let low = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return None;
                                }
                                let scalar = 0x10000
                                    + (((code - 0xD800) as u32) << 10)
                                    + (low - 0xDC00) as u32;
                                out.push(char::from_u32(scalar)?);
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return None;
                            } else {
                                out.push(char::from_u32(code as u32)?);
                            }
                        }
                        _ => return None,
                    }
                }
                0..=0x1F => return None,
                _ if b < 0x80 => out.push(b as char),
                _ => {
                    let start = self.pos - 1;
                    let mut end = self.pos;
                    while end < self.bytes.len() && (self.bytes[end] & 0xC0) == 0x80 {
                        end += 1;
                    }
                    let ch = std::str::from_utf8(&self.bytes[start..end]).ok()?;
                    out.push_str(ch);
                    self.pos = end;
                }
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<Json> {
        if !self.eat(b'[') {
            return None;
        }
        let mut items = Vec::new();
        self.ws();
        if self.eat(b']') {
            return Some(Json::Array(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.ws();
            if self.eat(b']') {
                return Some(Json::Array(items));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn object(&mut self, depth: usize) -> Option<Json> {
        if !self.eat(b'{') {
            return None;
        }
        let mut fields = Vec::new();
        self.ws();
        if self.eat(b'}') {
            return Some(Json::Object(fields));
        }
        loop {
            self.ws();
            let key = self.string()?;
            self.ws();
            if !self.eat(b':') {
                return None;
            }
            let val = self.value(depth)?;
            fields.push((key, val));
            self.ws();
            if self.eat(b'}') {
                return Some(Json::Object(fields));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }
}

/// Read the newest release out of GitHub's `releases/latest` answer.
pub fn release_from_json(json: &str) -> Option<Release> {
    let response = JsonParser::parse(json)?;
    if response.get("draft").and_then(Json::as_bool) == Some(true)
        || response.get("prerelease").and_then(Json::as_bool) == Some(true)
    {
        return None;
    }
    let tag = response.get("tag_name")?.as_str()?;
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    version_triple(version)?;
    if version.split('.').count() != 3 {
        return None;
    }
    let asset = response
        .get("assets")?
        .as_array()?
        .iter()
        .find(|asset| asset.get("name").and_then(Json::as_str) == Some(ASSET_NAME))?;
    let url = asset.get("browser_download_url")?.as_str()?;
    let digest = asset.get("digest").and_then(Json::as_str);
    let sha256 = digest.and_then(|d| d.strip_prefix("sha256:")).map(str::to_ascii_lowercase);
    Some(Release { version: version.into(), url: url.into(), sha256 })
}

// -------------------------------------------------------------------- HTTP ---

#[derive(Clone, Debug, PartialEq, Eq)]
struct ParsedUrl {
    secure: bool,
    host: String,
    port: u16,
    explicit_port: Option<u16>,
    path_and_query: String,
}

impl ParsedUrl {
    fn origin(&self) -> (bool, &str, u16) {
        (self.secure, self.host.as_str(), self.port)
    }

    fn path(&self) -> &str {
        self.path_and_query
            .split_once('?')
            .map_or(self.path_and_query.as_str(), |(p, _)| p)
    }
}

fn is_loopback_host(host: &str) -> bool {
    let bare = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    bare.eq_ignore_ascii_case("localhost")
        || bare.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || bare.parse::<std::net::Ipv6Addr>().is_ok_and(|ip| ip.is_loopback())
}

fn loopback(url: &ParsedUrl) -> bool {
    is_loopback_host(&url.host)
}

fn request_url(raw: &str) -> Option<ParsedUrl> {
    let raw = raw.trim();
    if raw.bytes().any(|b| b <= 0x20 || b == 0x7F) {
        return None;
    }
    let (rest, secure) = if let Some(rest) = raw.strip_prefix("https://") {
        (rest, true)
    } else if let Some(rest) = raw.strip_prefix("http://") {
        (rest, false)
    } else {
        return None;
    };
    let rest = rest.split_once('#').map_or(rest, |(before, _)| before);
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, explicit_port) = if let Some(after_open) = authority.strip_prefix('[') {
        let (addr, after_close) = after_open.split_once(']')?;
        if addr.parse::<std::net::Ipv6Addr>().is_err() {
            return None;
        }
        let port = if after_close.is_empty() {
            None
        } else {
            let p = after_close.strip_prefix(':')?;
            if p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(p.parse::<u16>().ok()?)
        };
        (format!("[{}]", addr.to_ascii_lowercase()), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()) => {
                (h.to_ascii_lowercase(), Some(p.parse::<u16>().ok()?))
            }
            Some(_) => return None,
            None => (authority.to_ascii_lowercase(), None),
        }
    };
    if host.is_empty() || host.contains(['\\', ' ']) {
        return None;
    }
    let default_port = if secure { 443 } else { 80 };
    let port = explicit_port.unwrap_or(default_port);
    if port == 0 || (!secure && !is_loopback_host(&host)) {
        return None;
    }
    let path_and_query = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    Some(ParsedUrl { secure, host, port, explicit_port, path_and_query })
}

fn release_asset(api: &ParsedUrl, url: &ParsedUrl, version: &str) -> bool {
    if loopback(api) && api.origin() == url.origin() {
        return url.path().rsplit('/').next() == Some(ASSET_NAME);
    }
    url.secure
        && url.host == "github.com"
        && url.explicit_port.is_none()
        && url.path() == format!("/{REPO}/releases/download/v{version}/{ASSET_NAME}")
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
fn http_get(url: &ParsedUrl, limit: usize) -> Result<Vec<u8>, String> {
    let host = url.host.as_str();
    let port = url.port;
    let path = url.path_and_query.as_str();
    let secure = url.secure;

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
        if WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000) == 0 {
            return Err("cannot set update request timeouts".into());
        }

        let host_wide = wide(host);
        let connect = Handle(WinHttpConnect(session.0, host_wide.as_ptr(), port, 0));
        if connect.0.is_null() {
            return Err(format!("cannot reach {host}"));
        }

        let path_wide = wide(path);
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

        // GitHub redirects to its HTTPS asset host. The local test server does
        // not redirect, so a plain HTTP request stays on the loopback address.
        let policy = if loopback(url) {
            WINHTTP_OPTION_REDIRECT_POLICY_NEVER
        } else {
            WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP
        };
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const core::ffi::c_void,
            4,
        ) == 0 {
            return Err("cannot set update redirect policy".into());
        }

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

        let mut body = Vec::new();
        let mut chunk = [0u8; 64 * 1024];
        loop {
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
            if read == 0 {
                break;
            }
            if body.len() + read as usize > limit {
                return Err("the download is too large".to_string());
            }
            body.extend_from_slice(&chunk[..read as usize]);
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
    let api = request_url(&api_url())?;
    let body = http_get(&api, MAX_JSON).ok()?;
    let release = release_from_json(std::str::from_utf8(&body).ok()?)?;
    let asset = request_url(&release.url)?;
    (release_asset(&api, &asset, &release.version)
        && is_newer(&release.version, env!("CARGO_PKG_VERSION"))).then_some(release)
}

// ----------------------------------------------------------------- install ---

/// Can this program write next to itself? Asked *before* the window closes, so
/// a read-only folder ends in a message instead of a vanished program.
fn staging_file(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    let instant = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let path = dir.join(format!(".png2svg-update-{}-{instant}.exe", std::process::id()));
    let file = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    Ok((path, file))
}

fn stage_program(dir: &Path, mut source: impl Read) -> Result<PathBuf, String> {
    let (path, mut file) = staging_file(dir)
        .map_err(|e| format!("cannot create an update file in {}: {e}", dir.display()))?;
    let result = io::copy(&mut source, &mut file).and_then(|_| file.sync_all());
    drop(file);
    if let Err(e) = result {
        let _ = fs::remove_file(&path);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    Ok(path)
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

/// Download and validate the asset while the editor is still available.
pub fn download(release: &Release) -> Result<Vec<u8>, String> {
    let api = request_url(&api_url()).ok_or("invalid update API URL")?;
    let url = request_url(&release.url).ok_or("invalid update asset URL")?;
    if !release_asset(&api, &url, &release.version) {
        return Err("unexpected update download location".into());
    }
    let bytes = http_get(&url, MAX_PROGRAM)?;
    if !windows_program(&bytes) {
        return Err("the download is not a Windows program".into());
    }
    if release.sha256.as_ref().is_some_and(|want| *want != sha256(&bytes)) {
        return Err("the download is damaged: its checksum is another one".into());
    }
    Ok(bytes)
}

/// SHA-256 (FIPS 180-4), in hex.
fn sha256(bytes: &[u8]) -> String {
    // The constants are the fractions of square and cube roots of the primes.
    let primes = (2u32..).filter(|n| (2..*n).take_while(|d| d * d <= *n).all(|d| n % d != 0));
    let primes: Vec<u128> = primes.take(64).map(u128::from).collect();
    let root = |n: u128, power: u32| {
        let (mut low, mut high) = (0u128, 1u128 << 40);
        while high - low > 1 {
            let mid = (low + high) / 2;
            if mid.pow(power) <= n << (32 * power) { low = mid } else { high = mid }
        }
        low as u32
    };
    let k: Vec<u32> = primes.iter().map(|&p| root(p, 3)).collect();
    let mut state: Vec<u32> = primes[..8].iter().map(|&p| root(p, 2)).collect();

    let whole = bytes.len() / 64 * 64;
    let mut tail = bytes[whole..].to_vec();
    tail.push(0x80);
    tail.resize(if tail.len() > 56 { 120 } else { 56 }, 0);
    tail.extend_from_slice(&(bytes.len() as u64 * 8).to_be_bytes());
    for block in bytes[..whole].chunks_exact(64).chain(tail.chunks_exact(64)) {
        let mut w = [0u32; 64];
        for (w, b) in w.iter_mut().zip(block.chunks_exact(4)) {
            *w = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        }
        for i in 16..64 {
            let (a, b) = (w[i - 15], w[i - 2]);
            let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3);
            let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut s = [0u32; 8];
        s.copy_from_slice(&state);
        for i in 0..64 {
            let [a, b, c, d, e, f, g, h] = s;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let one = h.wrapping_add(s1).wrapping_add((e & f) ^ (!e & g)).wrapping_add(k[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let two = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            s = [one.wrapping_add(two), a, b, c, d.wrapping_add(one), e, f, g];
        }
        state.iter_mut().zip(s).for_each(|(a, b)| *a = a.wrapping_add(b));
    }
    state.iter().map(|v| format!("{v:08x}")).collect()
}

fn windows_program(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"MZ") || bytes.len() < 1024 {
        return false;
    }
    let offset = u32::from_le_bytes(bytes[60..64].try_into().unwrap()) as usize;
    bytes.get(offset..).is_some_and(|pe| pe.starts_with(b"PE\0\0"))
}

/// Hand the swap to the downloaded program after pending edits are saved.
///
/// Returns when the helper is running; the caller must then exit so the helper
/// can replace the file.
pub fn install_and_restart(
    bytes: &[u8],
    current: &Path,
    reopen: Option<&Path>,
) -> Result<(), String> {
    let dir = current.parent().ok_or("cannot find the installation folder")?;
    let (probe, file) = staging_file(dir)
        .map_err(|e| format!("cannot write to {}: {e}", dir.display()))?;
    drop(file);
    fs::remove_file(&probe).map_err(|e| format!("cannot remove {}: {e}", probe.display()))?;
    let staged = stage_program(&std::env::temp_dir(), bytes)?;

    let mut cmd = update_command(&staged);
    cmd.arg("--apply-update")
        .arg(current)
        .arg(std::process::id().to_string());
    if let Some(path) = reopen {
        cmd.arg(path);
    }
    if let Err(e) = cmd.spawn() {
        let _ = fs::remove_file(&staged);
        return Err(format!("cannot start the update: {e}"));
    }
    Ok(())
}

/// Wait until a process ends, so its file is no longer in use.
#[allow(unsafe_code)]
fn wait_for_exit(pid: u32, millis: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle == 0 {
            return GetLastError() == ERROR_INVALID_PARAMETER; // The parent already exited.
        }
        let result = WaitForSingleObject(handle, millis);
        CloseHandle(handle);
        result == WAIT_OBJECT_0
    }
}

/// Finish the copy next to the target, then replace the old file in one rename.
fn swap(target: &Path) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| format!("cannot find the download: {e}"))?;
    if me == target {
        return Ok(());
    }
    let dir = target.parent().ok_or("missing installation folder")?;
    let source = fs::File::open(&me).map_err(|e| format!("cannot read {}: {e}", me.display()))?;
    let replacement = stage_program(dir, source)?;

    let mut last = String::from("the old file is still in use");
    for attempt in 0..40 {
        match fs::rename(&replacement, target) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = e.to_string();
                // The old process usually lets go within a few hundred ms.
                std::thread::sleep(Duration::from_millis(150 + attempt * 20));
            }
        }
    }
    let _ = fs::remove_file(&replacement);
    Err(format!("cannot replace the old program: {last}"))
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

    if !wait_for_exit(pid, 30_000) {
        std::process::exit(1);
    }
    match swap(&target) {
        Ok(()) => {
            note_installed_version(&target);
            start(&target, reopen.as_deref());
            std::process::exit(0);
        }
        Err(_) => {
            start(&target, reopen.as_deref());
            std::process::exit(1);
        }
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
    fn a_checksum_is_the_one_everybody_gets() {
        assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256(&[b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn a_release_brings_its_checksum() {
        let json = r#"{"tag_name":"v9.0.0","assets":[{"name":"png2svg.exe","digest":"sha256:AB12",
            "browser_download_url":"https://example.test/png2svg.exe"}]}"#;
        assert_eq!(release_from_json(json).unwrap().sha256.as_deref(), Some("ab12"));
    }

    #[test]
    fn versions_parse_with_and_without_a_leading_v() {
        assert_eq!(version_triple("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(version_triple("1.2.3"), Some((1, 2, 3)));
        assert_eq!(version_triple("1.2"), Some((1, 2, 0)));
        assert_eq!(version_triple("2"), Some((2, 0, 0)));
        assert_eq!(version_triple("nightly"), None);
        assert_eq!(version_triple("v1.2.3-beta"), None);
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
        let json = r#"{"tag_name":"v9.9.9","assets":[{"name":"png2svg-setup.exe","browser_download_url":"https://example.test/png2svg-setup.exe"}]}"#;
        assert!(release_from_json(json).is_none());
        assert!(release_from_json(r#"{"message":"Not Found"}"#).is_none());
    }

    #[test]
    fn update_assets_must_come_from_the_release_or_the_local_test_server() {
        let api = request_url("https://api.github.com/repos/tariktech7/png2svg/releases/latest").unwrap();
        let asset = request_url("https://github.com/tariktech7/png2svg/releases/download/v1.2.3/png2svg.exe").unwrap();
        assert!(release_asset(&api, &asset, "1.2.3"));
        assert!(!release_asset(&api, &asset, "1.2.4"));
        assert!(!release_asset(&api, &request_url("https://example.test/png2svg.exe").unwrap(), "1.2.3"));
        assert!(request_url("http://example.test/png2svg.exe").is_none());
        let api = request_url("http://127.0.0.1:8899/release.json").unwrap();
        let asset = request_url("http://127.0.0.1:8899/png2svg.exe").unwrap();
        assert!(release_asset(&api, &asset, "1.2.3"));
    }

    /// The JSON reader must not be fooled by the key appearing inside another
    /// string, and must survive compact as well as spaced formatting.
    #[test]
    fn json_reader_uses_the_top_level_tag_and_ignores_prereleases() {
        let json = r#"{"body":"\"tag_name\":\"v9.0.0\"", "tag_name":"v3.1.0",
            "assets":[{"name":"png2svg.exe","browser_download_url":"https://example.test/png2svg.exe"}]}"#;
        assert_eq!(release_from_json(json).unwrap().version, "3.1.0");
        assert!(release_from_json(&json.replacen('{', "{\"prerelease\":true,", 1)).is_none());
        assert!(release_from_json(&json.replacen('{', "{\"draft\":true,", 1)).is_none());
        // Escaped unicode and nested objects/numbers must parse cleanly.
        let escaped = r#"{"id":123,"ratio":1.5e-2,"notes":"ok \u00e4 \ud83d\ude80","tag_name":"v3.2.1","draft":false,"prerelease":false,"meta":{"nested":[true,null,false]},"assets":[{"name":"png2svg.exe","browser_download_url":"https:\/\/example.test\/png2svg.exe"}]}"#;
        let rel = release_from_json(escaped).unwrap();
        assert_eq!(rel.version, "3.2.1");
        assert_eq!(rel.url, "https://example.test/png2svg.exe");
        assert!(release_from_json(r#"{"tag_name":"v3.2.1","assets":[]} trailing"#).is_none());
    }

    #[test]
    fn program_validation_requires_a_pe_header() {
        let mut bytes = vec![0u8; 1024];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60] = 128;
        assert!(!windows_program(&bytes));
        bytes[128..132].copy_from_slice(b"PE\0\0");
        assert!(windows_program(&bytes));
    }
}
