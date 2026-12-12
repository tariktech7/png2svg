//! The local editor: a tiny HTTP/1.1 server plus the embedded UI.
//!
//! Deliberately dependency-free and small. It binds `127.0.0.1` only, serves a
//! handful of routes, and keeps the whole editing session in one `Mutex`. The
//! browser is the only client, so there is no keep-alive, no chunked encoding
//! and no compression: every response is a single `Content-Length` body and
//! the connection closes.
//!
//! Editing happens on the label map; geometry is re-derived through
//! [`crate::pipeline`] after every change, so the preview is exactly what the
//! command line would write.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use crate::cli::{Config, FitMode};
use crate::decode;
use crate::editor::{Editor, Expand};
use crate::image::Image;
use crate::pipeline::{self, Geometry};
use crate::png;
use crate::quantize;
const INDEX_HTML: &str = include_str!("web/index.html");
const APP_JS: &str = include_str!("web/app.js");
const STYLE_CSS: &str = include_str!("web/style.css");
/// Everything the browser can change, plus the derived SVG.
struct Session {
    input: PathBuf,
    /// True only after a source PNG is loaded; blank/new canvases remain false.
    has_image: bool,
    /// Kept so the palette can be recomputed if the user asks for it.
    source: Image,
    /// The decoded source exactly as it came off disk / out of the upload,
    /// before `pipeline::prepare` resampled or blurred it.
    ///
    /// `source` is the image the trace runs on, and after `--upscale 2` it is
    /// four times its size. Re-tracing at a different resolution means starting
    /// from *this*, not from `source`, or every change would compound the last.
    original: Image,
    cfg: Config,
    /// The config exactly as the user supplied it, before `pipeline::prepare`
    /// resampled and rescaled it.
    ///
    /// `cfg` is post-prepare: `scale` has been divided by the upscale factor,
    /// `min_area` multiplied by its square, and the quality flags reset to
    /// "off". Preparing it again compounds all of those - re-tracing twice at
    /// 2x would halve the output size twice over and write an 8x8 SVG for a
    /// 16x16 image. So every new trace starts from `base_cfg` and `prepare`
    /// is applied exactly once.
    base_cfg: Config,
    /// The trace resolution and blur radius the current label map was built at.
    ///
    /// `pipeline::prepare` resets `cfg.upscale`/`cfg.denoise` after consuming
    /// them (it has to, or a second call would resample twice), so the config
    /// cannot remember them. Without these the UI would show "1x / 0" after a
    /// 2x trace and a re-trace would silently drop back to 1x.
    trace_upscale: u32,
    trace_denoise: f64,
    editor: Editor,
    selection: Vec<u32>,
    /// The selection as it was before each wheel-up growth.
    ///
    /// Peeling the outer ring off a selection cannot express "undo the last
    /// notch", and it cannot shrink at all once the whole map is selected. So
    /// scrolling back down replays this stack in reverse instead: a scroll
    /// becomes a reversible gesture rather than a one-way ratchet.
    growth: Vec<Vec<u32>>,
    /// The component the selection started from; `Shift` gestures need it to
    /// know what counts as a "fragment".
    seed: Option<u32>,
    svg: String,
    geometry: Geometry,
    /// Bumped on every re-render so the client can bust its own cache.
    version: u64,
    /// Bumped only when the *label map* changes. Smoothing sliders re-render
    /// the SVG but leave the raster identical, and re-uploading a megabyte of
    /// pixels on every slider tick would make the editor crawl.
    raster_version: u64,
}
impl Session {
    fn re_render(&mut self) {
        let title = format!("generated locally by png2svg {}", crate::cli::VERSION);
        // There is exactly one palette: removing a colour relabels its pixels,
        // so the SVG and the raster cannot disagree about how anything is
        // drawn. Both read the same array.
        let (svg, layers) = pipeline::render_from(
            &self.editor.labels,
            &self.editor.palette,
            self.editor.width,
            self.editor.height,
            &self.cfg,
            Some(&title),
        );
        self.geometry = pipeline::analyse(&layers, self.editor.width, self.editor.height);
        self.svg = svg;
        self.version += 1;
    }
    /// The raster preview: the same label map and the same palette the SVG
    /// uses, so the two panes always show the same colours.
    fn render_raster(&self) -> Vec<crate::image::Rgba> {
        self.editor
            .labels
            .iter()
            .map(|&l| if l < 0 {
                crate::image::Rgba { r: 0, g: 0, b: 0, a: 0 }
            } else {
                self.editor.palette[l as usize]
            })
            .collect()
    }
    /// Re-render and tell the client the pixels changed too.
    fn re_render_after_edit(&mut self) {
        self.raster_version += 1;
        self.re_render();
    }
    /// Drop the selection, and with it everything that referred to the old
    /// component ids: the seed and the recorded scroll history.
    fn clear_selection(&mut self) {
        self.selection.clear();
        self.seed = None;
        self.growth.clear();
    }
    /// Re-trace the *original* image at a new trace resolution / blur radius.
    ///
    /// This is the only way to fix the complaint that uploads come in looking
    /// soft and staircased: the two knobs that cure it both work by resampling
    /// before the trace, so they cannot be applied to an already-traced label
    /// map. It rebuilds the label map from scratch, which is why it discards
    /// every edit - the alternative is silently keeping regions that no longer
    /// exist, and then "undo" merges colours back in ways nobody asked for.
    ///
    /// `cfg.upscale`/`cfg.denoise` are set on a *clone* of the config and fed to
    /// `prepare`, which scales the pixel tolerances to match and then resets
    /// both fields - so the stored config keeps the adjusted `scale` and a
    /// second re-trace cannot compound the first.
    fn retrace(&mut self, upscale: u32, denoise: f64) -> Result<(), String> {
        if !self.has_image {
            return Err("no image loaded".to_string());
        }
        let mut cfg = self.base_cfg.clone();
        cfg.upscale = upscale.clamp(1, 4);
        cfg.denoise = denoise.clamp(0.0, 4.0);
        let (source, cfg) = crate::pipeline::prepare(&self.original, &cfg);
        let colors = cfg.colors.clamp(2, MAX_EDITOR_COLORS);
        let q = quantize::quantize(
            &source,
            &cfg.qopts(colors),
        );
        self.editor = Editor::new(&q);
        self.source = source;
        // Keep the prepared config: it carries the adjusted `scale`, so the
        // written SVG keeps the source size instead of the traced size.
        self.cfg = cfg;
        self.trace_upscale = upscale;
        self.trace_denoise = denoise;
        self.clear_selection();
        self.re_render_after_edit();
        Ok(())
    }
    /// Total pixel count covered by the current selection.
    fn selection_pixels(&self) -> usize {
        self.selection
            .iter()
            .filter_map(|&c| self.editor.component(c))
            .map(|c| c.area)
            .sum()
    }
    /// A packed 1-bit mask of every component flagged in `include`, MSB first,
    /// stride `ceil(w/8)`.
    ///
    /// Far smaller than a PNG overlay: the browser repaints the highlight on
    /// every wheel notch and on every hover, and shipping a few kilobytes of
    /// bits beats shipping a megabyte of uncompressed RGBA each time.
    fn mask_bits(&self, include: &[bool]) -> Vec<u8> {
        let (w, h) = (self.editor.width, self.editor.height);
        let stride = (w + 7) / 8;
        let mut bits = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                if let Some(id) = self.editor.component_at(x, y) {
                    if include.get(id as usize).copied().unwrap_or(false) {
                        bits[y * stride + x / 8] |= 1 << (7 - (x % 8));
                    }
                }
            }
        }
        bits
    }
    /// The current selection as a mask.
    fn selection_bits(&self) -> Vec<u8> {
        let mut include = vec![false; self.editor.components().len()];
        for &c in &self.selection {
            if (c as usize) < include.len() {
                include[c as usize] = true;
            }
        }
        self.mask_bits(&include)
    }
}
pub fn run(input: &Path, port: u16, cfg: &Config) -> Result<(), String> {
    let source = if input.as_os_str().is_empty() {
        // blank mode: start with a 1x1 transparent image
        Image::blank(1, 1)
    } else {
        let bytes = std::fs::read(input).map_err(|e| format!("cannot read {}: {}", input.display(), e))?;
        decode::decode_image(&bytes)
            .map_err(|e| format!("{}: {}", input.display(), e))?
    };
    if cfg.colors > MAX_EDITOR_COLORS {
        return Err(format!(
            "serve supports at most {} colours (the editor indexes the label map with one byte); \
             got {}. Try `--colors {}`.",
            MAX_EDITOR_COLORS, cfg.colors, MAX_EDITOR_COLORS
        ));
    }
    // `--upscale`: trace a resampled copy, keep the original output size. The
    // editor stores the prepared pair, so `/api/requantize` re-quantises the
    // same high-resolution image the initial trace used.
    //
    // `prepare` resets both quality flags once it has consumed them, so read
    // them off the incoming config before it is moved in.
    let trace_upscale = cfg.upscale;
    let trace_denoise = cfg.denoise;
    let base_cfg = cfg.clone();
    let (source, cfg) = pipeline::prepare(&source, cfg);
    let q = quantize::quantize(
        &source,
        &cfg.qopts(cfg.colors),
    );
    let editor = Editor::new(&q);
    let mut session = Session {
        input: input.to_path_buf(),
        has_image: !input.as_os_str().is_empty(),
        original: source.clone(),
        source,
        cfg: cfg.clone(),
        base_cfg,
        trace_upscale,
        trace_denoise,
        editor,
        selection: Vec::new(),
        growth: Vec::new(),
        seed: None,
        svg: String::new(),
        geometry: Geometry::default(),
        version: 0,
        raster_version: 0,
    };
    session.re_render();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let listener = TcpListener::bind(addr)
        .map_err(|e| format!("cannot listen on 127.0.0.1:{}: {}", port, e))?;
    let actual = listener
        .local_addr()
        .map_err(|e| format!("cannot read the bound address: {}", e))?;
    let url = format!("http://127.0.0.1:{}/", actual.port());
    println!("png2svg editor");
    println!("  image    : {}", input.display());
    println!(
        "  size     : {}x{}, {} colours, {} components",
        session.editor.width,
        session.editor.height,
        session.editor.palette.len(),
        session.editor.components().len()
    );
    println!("  url      : {}", url);
    println!("  stop     : Ctrl+C");
    let mut window: Option<std::process::Child> = None;
    match cfg.open_mode() {
        crate::cli::OpenMode::Window => {
            window = open_app_window(&url);
            if window.is_none() {
                open_in_browser(&url);
            }
        }
        crate::cli::OpenMode::Tab => open_in_browser(&url),
        // `--pick` was already resolved into a file before parsing, so the
        // server should never see it. If it does (a stale config), opening the
        // window is the friendly answer: the editor can pick a file itself.
        crate::cli::OpenMode::Pick => {
            window = open_app_window(&url);
            if window.is_none() {
                open_in_browser(&url);
            }
        }
        crate::cli::OpenMode::None => {}
    }
    // `--once`: the process lives exactly as long as the editor window. A
    // shortcut or a file association starts this program without a console, and
    // without this the server would keep the (invisible) process alive forever
    // after the user closed the editor.
    //
    // The window is a Chromium `--app=` child, so "closed" means "the child
    // exited". Only armed when a window was actually started - with `--browser`
    // or `--no-open` there is nothing to watch.
    if cfg.once {
        if let Some(mut child) = window {
            std::thread::spawn(move || {
                let _ = child.wait();
                // Give the last save request a moment to land before the
                // socket closes underneath it.
                std::thread::sleep(std::time::Duration::from_millis(400));
                std::process::exit(0);
            });
        }
    }
    let session = Arc::new(Mutex::new(session));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let session = Arc::clone(&session);
                std::thread::spawn(move || {
                    if let Err(e) = handle(stream, &session) {
                        // A browser that closes a connection early is normal;
                        // only report real failures.
                        if e.kind() != std::io::ErrorKind::BrokenPipe {
                            eprintln!("  request failed: {}", e);
                        }
                    }
                });
            }
            Err(e) => eprintln!("  accept failed: {}", e),
        }
    }
    Ok(())
}
/// One byte per pixel addresses the palette, so 254 entries plus a spare for
/// "transparent" is the ceiling. The editor is for cleaning up traces; nobody
/// does that with 256 colours.
const MAX_EDITOR_COLORS: usize = 254;
/// How many wheel-up steps can be retraced. A selection is a list of component
/// ids, so this is cheap, but it is still bounded: nobody scrolls 128 notches
/// and expects the history to survive a merge.
const MAX_GROWTH_STEPS: usize = 128;
// ------------------------------------------------------------------ routing ----
fn handle(stream: TcpStream, session: &Arc<Mutex<Session>>) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    // Headers: we only care about Content-Length, but the body must be drained
    // so the client is not left waiting.
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    
    // Read the body if present
    let body = if content_length > 0 {
        let mut body = vec![0u8; content_length];
        reader.read_exact(&mut body)?;
        body
    } else {
        Vec::new()
    };
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), parse_query(q)),
        None => (target.clone(), Vec::new()),
    };
    let mut stream = stream;
    let result = route(&method, &path, &query, session, &body, &mut stream);
    match result {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = respond(&mut stream, 500, "text/plain; charset=utf-8", e.as_bytes());
            Ok(())
        }
    }
}
fn route(
    method: &str,
    path: &str,
    query: &[(String, String)],
    session: &Arc<Mutex<Session>>,
    body: &[u8],
    stream: &mut TcpStream,
) -> Result<(), String> {
    let arg = |name: &str| -> Option<String> {
        query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    let num = |name: &str| -> Option<f64> { arg(name).and_then(|v| v.parse::<f64>().ok()) };
    match (method, path) {
        ("GET", "/") | ("GET", "/index.html") => {
            respond(stream, 200, "text/html; charset=utf-8", INDEX_HTML.as_bytes())
        }
        ("GET", "/app.js") => respond(stream, 200, "text/javascript; charset=utf-8", APP_JS.as_bytes()),
        ("GET", "/style.css") => respond(stream, 200, "text/css; charset=utf-8", STYLE_CSS.as_bytes()),
        ("GET", "/api/image.png") => {
            let s = session.lock().unwrap();
            let png_bytes = png::encode_rgba(
                s.editor.width,
                s.editor.height,
                &s.render_raster(),
            );
            respond(stream, 200, "image/png", &png_bytes)
        }
        ("GET", "/api/svg") => {
            let s = session.lock().unwrap();
            respond(stream, 200, "image/svg+xml; charset=utf-8", s.svg.as_bytes())
        }
        ("GET", "/api/state") => {
            let s = session.lock().unwrap();
            respond_json(stream, &state_json(&s))
        }
        // Re-trace from the untouched pixels at a new trace resolution and/or
        // blur radius. This is the only cure for a first pass that came in
        // soft and staircased: both knobs resample *before* the label map is
        // built, so neither can be applied to the map that is already there.
        ("POST", "/api/retrace") => {
            // Clamp here as well as inside `retrace`, so the state reports what
            // was actually applied rather than what was asked for.
            let upscale: u32 = arg("upscale")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1)
                .clamp(1, 4);
            let denoise: f64 = arg("denoise")
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0)
                .clamp(0.0, 4.0);
            let mut s = session.lock().unwrap();
            s.retrace(upscale, denoise)?;
            respond_json(stream, &state_json(&s))
        }
        // Replace the session with a fresh, empty canvas. The browser calls
        // this from the topbar "New" button so the editor can start with no
        // image loaded - exactly like opening a new document.
        ("POST", "/api/new") => {
            let cfg = session.lock().unwrap().cfg.clone();
            let source = Image::blank(1, 1);
            let q = quantize::quantize(
                &source,
                &cfg.qopts(2),
            );
            let editor = Editor::new(&q);
            let mut s = session.lock().unwrap();
            s.editor = editor;
            s.source = source.clone();
            s.original = source;
            s.input = PathBuf::from("new");            s.has_image = false;
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        // Drag-and-drop upload: the body is the raw PNG bytes. The browser
        // sends this as a multipart or raw fetch body from the dropzone.
        ("POST", "/api/upload") => {
            if body.is_empty() {
                return Err("no image data in the request body".to_string());
            }
            let source = decode::decode_image(body)
                .map_err(|e| format!("not a valid image: {}", e))?;
            // Remember the untouched pixels: only from these can a later
            // re-trace start over at a different resolution.
            let original = source.clone();
            // Capture the quality flags before `prepare` consumes and resets
            // them, so the re-trace can start from the untouched pixels.
            let trace_upscale = session.lock().unwrap().trace_upscale.max(1);
            let trace_denoise = session.lock().unwrap().trace_denoise;
            let mut cfg = session.lock().unwrap().base_cfg.clone();
            cfg.upscale = trace_upscale;
            cfg.denoise = trace_denoise;
            let (source, cfg) = pipeline::prepare(&source, &cfg);
            let colors = cfg.colors.clamp(2, MAX_EDITOR_COLORS);
            let q = quantize::quantize(
                &source,
                &cfg.qopts(colors),
            );
            let editor = Editor::new(&q);
            let mut s = session.lock().unwrap();
            s.editor = editor;
            s.source = source;
            s.original = original;
            // Keep the prepared config: it carries the adjusted `scale`, so the
            // written SVG keeps the source size instead of the traced size.
            // `prepare` resets `upscale`, so a second upload cannot compound it.
            s.cfg = cfg;
            // The uploaded pixels were resampled with whatever quality flags
            // the session was last built with. Read them before `prepare`
            // resets them on the copy stored in `s.cfg`.
            s.trace_upscale = s.cfg.upscale.max(trace_upscale);
            s.trace_denoise = s.trace_denoise.max(trace_denoise);
            s.has_image = true;
            s.input = PathBuf::from(
                arg("name")
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| "upload.png".to_string()),
            );
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        // Which component sits under a pixel? The editor draws this as a hover
        // outline so a user can tell one leftover fragment from another before
        // committing to a selection. Stateless on purpose: hovering must never
        // touch the session, or a stray mouse move would clobber the selection.
        //
        // With `edge=1` and something selected, the reply instead previews the
        // Edge-Fix candidate: every component the next scroll-up would absorb
        // (the frontier colour with the smallest total area). Same bits shape,
        // so the client paints it with the existing hover machinery.
        ("GET", "/api/hover") => {
            let s = session.lock().unwrap();
            if arg("edge").as_deref() == Some("1") && !s.selection.is_empty() {
                let focus = num("x")
                    .zip(num("y"))
                    .or_else(|| {
                        s.seed.and_then(|c| s.editor.component(c)).map(|c| {
                            let b = c.bbox;
                            ((b.x0 + b.x1) as f64 / 2.0, (b.y0 + b.y1) as f64 / 2.0)
                        })
                    });
                let candidates = s.editor.edge_fix_frontier(&s.selection, focus);
                if !candidates.is_empty() {
                    let mut include = vec![false; s.editor.components().len()];
                    let mut area = 0usize;
                    let label = s.editor.component(candidates[0]).map(|c| c.label).unwrap_or(-1);
                    for &id in &candidates {
                        include[id as usize] = true;
                        if let Some(c) = s.editor.component(id) {
                            area += c.area;
                        }
                    }
                    let colour = s
                        .editor
                        .palette
                        .get(label.max(0) as usize)
                        .map(|c| c.to_hex())
                        .unwrap_or_else(|| "#000000".to_string());
                    let body = format!(
                        "{{\"ok\":true,\"edge\":true,\"id\":\"edge\",\"label\":{},\
\"area\":{},\"count\":{},\"colour\":\"{}\",\"bits\":\"{}\"}}",
                        label,
                        area,
                        candidates.len(),
                        colour,
                        base64(&s.mask_bits(&include))
                    );
                    return respond_json(stream, &body);
                }
            }
            let hit = match (num("x"), num("y")) {
                // A coordinate outside the image is a miss, not a hit on the
                // corner: clamping -5 to 0 would report the top-left area.
                (Some(x), Some(y)) if x >= 0.0 && y >= 0.0 => s
                    .editor
                    .component_at(x as usize, y as usize)
                    .and_then(|id| s.editor.component(id).map(|c| (id, c))),
                _ => None,
            };
            let body = match hit {
                Some((id, c)) => {
                    let mut include = vec![false; s.editor.components().len()];
                    include[id as usize] = true;
                    let colour = s
                        .editor
                        .palette
                        .get(c.label.max(0) as usize)
                        .map(|c| c.to_hex())
                        .unwrap_or_else(|| "#000000".to_string());
                    format!(
                        "{{\"ok\":true,\"id\":{},\"area\":{},\"label\":{},\"colour\":\"{}\",\
\"bbox\":[{},{},{},{}],\"bits\":\"{}\"}}",
                        id,
                        c.area,
                        c.label,
                        colour,
                        c.bbox.x0,
                        c.bbox.y0,
                        c.bbox.x1,
                        c.bbox.y1,
                        base64(&s.mask_bits(&include))
                    )
                }
                None => "{\"ok\":true,\"id\":null}".to_string(),
            };
            respond_json(stream, &body)
        }
        // Reduce the image to its N largest colours. Every other palette entry
        // is merged into the most similar colour that is kept, so the result is
        // a real image with fewer colours — not a recoloured preview. The whole
        // reduction is one undo step.
        ("POST", "/api/palette") => {
            {
                let mut s = session.lock().unwrap();
                let n = num("active")
                    .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 0.0)
                    .ok_or_else(|| "palette needs `active=N`".to_string())?
                    as usize;
                let areas = s.editor.label_areas();
                let colours = areas.iter().filter(|&&a| a > 0).count();
                // `N = 0` and `N >= colours` both mean "nothing to do".
                if n > 0 && n < colours {
                    let mut order: Vec<usize> =
                        (0..areas.len()).filter(|&i| areas[i] > 0).collect();
                    order.sort_unstable_by(|&a, &b| areas[b].cmp(&areas[a]).then(a.cmp(&b)));
                    let mut kept = vec![false; areas.len()];
                    for &i in &order[..n] {
                        kept[i] = true;
                    }
                    // Component-level fold: each piece of a removed colour goes
                    // to the surface it is embedded in, so a shading tone that
                    // spans two surfaces is split between them instead of
                    // turning one of them the wrong colour.
                    s.editor.fold_to(&kept)?;
                    s.clear_selection();
                    s.re_render_after_edit();
                }
            }
            let s = session.lock().unwrap();
            respond_json(stream, &state_json(&s))
        }
        // Preview data for removing one colour: the entry it touches most, and
        // the perceptually nearest entry. Read-only on purpose — hovering over
        // a palette swatch must never change the session.
        ("GET", "/api/merge-targets") => {
            let s = session.lock().unwrap();
            let label = num("label")
                .filter(|v| {
                    v.is_finite()
                        && v.fract() == 0.0
                        && *v >= 0.0
                        && *v < s.editor.palette.len() as f64
                })
                .ok_or_else(|| "merge-targets needs a palette label in range".to_string())?
                as i32;
            let areas = s.editor.label_areas();
            let palette = &s.editor.palette;
            let colours = areas.iter().filter(|&&a| a > 0).count();
            // Only colours that still have pixels can be a target; a label
            // that was already absorbed would point at an invisible colour.
            //
            // "Adjacent" means the neighbouring *shade*, not the neighbour with
            // the longest border: a shading tone is bounded by the surface it
            // shades AND by the black line art, and the line art almost always
            // wins on border length. Ranking the touching colours by ΔE picks
            // the surface, which is what "merge the dark orange into the light
            // orange" actually means. The border count stays as the tie-break
            // and is still reported, so the chooser can show it.
            let mut touching: Vec<(i32, usize)> = s
                .editor
                .label_border_pixels(label)
                .into_iter()
                .filter(|&(other, _)| areas.get(other as usize).copied().unwrap_or(0) > 0)
                .collect();
            touching.sort_by(|&(a, a_border), &(b, b_border)| {
                crate::image::lab_distance(palette[label as usize], palette[a as usize])
                    .total_cmp(&crate::image::lab_distance(palette[label as usize], palette[b as usize]))
                    .then(b_border.cmp(&a_border))
                    .then(a.cmp(&b))
            });
            let adjacent = touching.first().copied();
            let mut similar: Option<(usize, f64)> = None;
            for (i, &area) in areas.iter().enumerate() {
                if i == label as usize || area == 0 {
                    continue;
                }
                let d = crate::image::lab_distance(palette[label as usize], palette[i]);
                let better = match similar {
                    None => true,
                    Some((best_i, best_d)) => match d.total_cmp(&best_d) {
                        std::cmp::Ordering::Less => true,
                        std::cmp::Ordering::Greater => false,
                        // Tie: larger area first, then the lower label index.
                        std::cmp::Ordering::Equal => {
                            area > areas[best_i] || (area == areas[best_i] && i < best_i)
                        }
                    },
                };
                if better {
                    similar = Some((i, d));
                }
            }
            let adjacent_json = match adjacent {
                Some((other, border)) => format!(
                    "{{\"label\":{},\"hex\":\"{}\",\"border\":{},\"area\":{}}}",
                    other,
                    palette[other as usize].to_hex(),
                    border,
                    areas[other as usize]
                ),
                None => "null".to_string(),
            };
            let similar_json = match similar {
                Some((i, d)) => format!(
                    "{{\"label\":{},\"hex\":\"{}\",\"distance\":{:.2},\"area\":{}}}",
                    i,
                    palette[i].to_hex(),
                    d,
                    areas[i]
                ),
                None => "null".to_string(),
            };
            let body = format!(
                "{{\"ok\":true,\"label\":{},\"hex\":\"{}\",\"area\":{},\"colours\":{},\
\"adjacent\":{},\"similar\":{}}}",
                label,
                palette[label as usize].to_hex(),
                areas[label as usize],
                colours,
                adjacent_json,
                similar_json
            );
            respond_json(stream, &body)
        }
        // Remove one colour: fold every pixel carrying `label` into `to`. The
        // palette entry stays in the array (indices are label ids) but ends up
        // with zero pixels, so `render_from` drops it from the SVG by itself.
        ("POST", "/api/merge-colour") => {
            let mut s = session.lock().unwrap();
            let len = s.editor.palette.len() as f64;
            let label_arg = |name: &str| -> Result<i32, String> {
                num(name)
                    .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 0.0 && *v < len)
                    .map(|v| v as i32)
                    .ok_or_else(|| format!("`{}` must be a palette label in range", name))
            };
            let from = label_arg("label")?;
            let to = label_arg("to")?;
            if from == to {
                return Err("cannot merge a colour into itself".to_string());
            }
            if s.editor.label_areas().get(to as usize).copied().unwrap_or(0) == 0 {
                return Err(format!("colour {} has no pixels left to merge into", to));
            }
            s.editor.merge_labels(&[(from, to)])?;
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        // Make one palette colour transparent. This is the literal "mark a
        // colour and remove it" request: the pixels are gone from the SVG
        // instead of being folded into a neighbour.
        ("POST", "/api/remove-colour") => {
            let mut s = session.lock().unwrap();
            let len = s.editor.palette.len() as f64;
            let label = num("label")
                .filter(|v| v.is_finite() && v.fract() == 0.0 && *v >= 0.0 && *v < len)
                .ok_or_else(|| "`label` must be a palette label in range".to_string())?
                as i32;
            let changed = s.editor.remove_label(label)?;
            if changed == 0 {
                return Err(format!("colour {} has no pixels left to remove", label));
            }
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        // Make the selected areas transparent. The selection is component-wide,
        // so the rest of the same colour stays where it is.
        ("POST", "/api/remove-selection") => {
            let mut s = session.lock().unwrap();
            if s.selection.is_empty() {
                return Err("nothing is selected".to_string());
            }
            let sel = s.selection.clone();
            let changed = s.editor.remove_components(&sel)?;
            if changed == 0 {
                return Err("nothing to remove".to_string());
            }
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        // One-click background: every area that reaches the image edge becomes
        // transparent, plus the area under `x,y` when a point is given. A rule,
        // not a model - the subject is enclosed by the border regions.
        ("POST", "/api/remove-background") => {
            let mut s = session.lock().unwrap();
            let mut targets = s.editor.border_components();
            if let (Some(x), Some(y)) = (num("x"), num("y")) {
                if x.is_finite() && y.is_finite() && x >= 0.0 && y >= 0.0 {
                    if let Some(id) = s.editor.component_at(x as usize, y as usize) {
                        targets.push(id);
                    }
                }
            }
            targets.sort_unstable();
            targets.dedup();
            if targets.is_empty() {
                return Err("no area touches the image edge".to_string());
            }
            let changed = s.editor.remove_components(&targets)?;
            if changed == 0 {
                return Err("nothing to remove".to_string());
            }
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/select") => {
            let mut s = session.lock().unwrap();
            if arg("circle").as_deref() == Some("1") {
                let x = num("x")
                    .filter(|v| v.is_finite() && *v >= 0.0 && *v < s.editor.width as f64)
                    .ok_or_else(|| "circle selection x is outside the image".to_string())?;
                let y = num("y")
                    .filter(|v| v.is_finite() && *v >= 0.0 && *v < s.editor.height as f64)
                    .ok_or_else(|| "circle selection y is outside the image".to_string())?;
                let radius = num("radius")
                    .filter(|r| r.is_finite() && (0.0..=4096.0).contains(r))
                    .ok_or_else(|| "circle radius must be between 0 and 4096 pixels".to_string())?;
                let label = num("label")
                    .filter(|v| {
                        v.is_finite()
                            && v.fract() == 0.0
                            && *v >= 0.0
                            && *v < s.editor.palette.len() as f64
                    })
                    .ok_or_else(|| "circle selection needs a palette colour".to_string())?
                    as i32;
                let added = s.editor.components_with_label_in_circle(label, x, y, radius);
                if s.seed.is_none() {
                    s.seed = added.first().copied();
                }
                for id in added {
                    if !s.selection.contains(&id) {
                        s.selection.push(id);
                    }
                }
                s.growth.clear();
                s.selection.sort_unstable();
                s.selection.dedup();
                return respond_json(stream, &state_json(&s));
            }
            let mode = arg("mode").unwrap_or_else(|| "replace".to_string());
            let wheel = num("wheel").unwrap_or(0.0) as i32;
            let shift = arg("shift").map(|v| v == "1").unwrap_or(false);
            // A click re-anchors the selection, which makes any recorded
            // scroll history meaningless.
            let mut reanchored = false;
            if let (Some(x), Some(y)) = (num("x"), num("y")) {
                let (x, y) = (x.max(0.0) as usize, y.max(0.0) as usize);
                if let Some(id) = s.editor.component_at(x, y) {
                    match mode.as_str() {
                        "add" => {
                            if !s.selection.contains(&id) {
                                s.selection.push(id);
                            }
                            s.seed.get_or_insert(id);
                            reanchored = true;
                        }
                        "toggle" => {
                            if let Some(pos) = s.selection.iter().position(|&c| c == id) {
                                s.selection.remove(pos);
                            } else {
                                s.selection.push(id);
                            }
                            reanchored = true;
                        }
                        // Grow-only gestures send the cursor position so the
                        // very first scroll can seed a selection, but must not
                        // disturb one the user already built.
                        "keep" => {}
                        _ => {
                            s.selection = vec![id];
                            s.seed = Some(id);
                            reanchored = true;
                        }
                    }
                } else if mode == "replace" {
                    s.selection.clear();
                    s.seed = None;
                    reanchored = true;
                }
            }
            if reanchored {
                s.growth.clear();
            }
            if wheel != 0 {
                let rings = wheel.unsigned_abs() as usize;
                if wheel > 0 && arg("edge").as_deref() == Some("1") {
                    // Edge-Fix: absorb the frontier colour with the smallest
                    // total area first; big fields come last. The distance
                    // tie-break focuses on the cursor when the client sent
                    // one, else on the seed component's centre. One notch =
                    // one colour, and every notch is recorded in `growth`,
                    // so scrolling back retraces it exactly like a standard
                    // grow step.
                    let focus = num("x")
                        .zip(num("y"))
                        .or_else(|| {
                            s.seed.and_then(|c| s.editor.component(c)).map(|c| {
                                let b = c.bbox;
                                ((b.x0 + b.x1) as f64 / 2.0, (b.y0 + b.y1) as f64 / 2.0)
                            })
                        });
                    let added = s.editor.edge_fix_frontier(&s.selection, focus);
                    if !added.is_empty() {
                        let previous = s.selection.clone();
                        for id in added {
                            if !s.selection.contains(&id) {
                                s.selection.push(id);
                            }
                        }
                        s.selection.sort_unstable();
                        s.growth.push(previous);
                        if s.growth.len() > MAX_GROWTH_STEPS {
                            s.growth.remove(0);
                        }
                    }
                    return respond_json(stream, &state_json(&s));
                }
                s.selection = if wheel > 0 {
                    let previous = s.selection.clone();
                    let seed_area = s
                        .seed
                        .and_then(|c| s.editor.component(c))
                        .map(|c| c.area)
                        .unwrap_or(0);
                    let expand = if shift {
                        Expand::FragmentsOnly
                    } else {
                        Expand::Touching
                    };
                    let grown = s.editor.grow(&s.selection, rings, expand, seed_area);
                    // Only a notch that actually changed something is a step.
                    // Recording the dead ones would make scrolling back
                    // through them look like a stuck control.
                    if grown != previous {
                        s.growth.push(previous);
                        if s.growth.len() > MAX_GROWTH_STEPS {
                            s.growth.remove(0);
                        }
                    }
                    grown
                } else {
                    // Retrace as many recorded growths as we have, then peel
                    // whatever is left of the requested amount.
                    let mut restored: Option<Vec<u32>> = None;
                    let mut popped = 0usize;
                    for _ in 0..rings {
                        match s.growth.pop() {
                            Some(prev) => {
                                restored = Some(prev);
                                popped += 1;
                            }
                            None => break,
                        }
                    }
                    match restored {
                        Some(prev) => {
                            let left = rings - popped;
                            if left > 0 {
                                s.editor.shrink(&prev, left)
                            } else {
                                prev
                            }
                        }
                        None => s.editor.shrink(&s.selection, rings),
                    }
                };
            }
            if arg("touching").as_deref() == Some("1") {
                s.selection = s.editor.touching_closure(&s.selection);
                s.growth.clear();
            }
            if let Some(label) = num("sameLabel") {
                let label = label as i32;
                let mut ids = s.editor.components_with_label(label);
                for &c in &s.selection {
                    if !ids.contains(&c) {
                        ids.push(c);
                    }
                }
                ids.sort_unstable();
                s.selection = ids;
                s.growth.clear();
            }
            if arg("clear").as_deref() == Some("1") {
                s.selection.clear();
                s.seed = None;
                s.growth.clear();
            }
            s.selection.sort_unstable();
            s.selection.dedup();
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/merge") => {
            let mut s = session.lock().unwrap();
            let label = match num("label") {
                Some(v) => v as i32,
                None => {
                    // Default to the seed's own colour: merging the fragments
                    // into the region you started from is the common case.
                    s.seed
                        .and_then(|c| s.editor.component(c))
                        .map(|c| c.label)
                        .ok_or_else(|| "no label given and nothing selected".to_string())?
                }
            };
            let sel = s.selection.clone();
            s.editor.merge(&sel, label)?;
            // The old component ids no longer exist, so the selection cannot
            // be carried across; the client re-selects from a fresh click.
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/undo") => {
            let mut s = session.lock().unwrap();
            if s.editor.undo().is_some() {
                s.clear_selection();
                s.re_render_after_edit();
            }
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/redo") => {
            let mut s = session.lock().unwrap();
            if s.editor.redo().is_some() {
                s.clear_selection();
                s.re_render_after_edit();
            }
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/params") => {
            let mut s = session.lock().unwrap();
            if let Some(v) = arg("fit") {
                s.cfg.fit = match v.as_str() {
                    "polygon" => FitMode::Polygon,
                    _ => FitMode::Spline,
                };
            }
            if let Some(v) = num("corner") {
                s.cfg.corner_deg = v.clamp(0.0, 180.0);
            }
            if let Some(v) = num("length") {
                s.cfg.length_threshold = v.clamp(0.5, 64.0);
            }
            if let Some(v) = num("splice") {
                s.cfg.splice_deg = v.clamp(0.0, 180.0);
            }
            if let Some(v) = num("fitError") {
                s.cfg.fit_error = v.clamp(0.1, 100.0);
            }
            if let Some(v) = num("minArea") {
                s.cfg.min_area = v.max(0.0);
            }
            if let Some(v) = num("tolerance") {
                s.cfg.tolerance = v.max(0.0);
            }
            if let Some(v) = num("smooth") {
                s.cfg.smooth = (v.max(0.0) as u32).min(5);
            }
            s.re_render();
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/requantize") => {
            let mut s = session.lock().unwrap();
            let colors = num("colors").unwrap_or(s.cfg.colors as f64) as usize;
            if !(2..=MAX_EDITOR_COLORS).contains(&colors) {
                return Err(format!("colours must be 2..={}", MAX_EDITOR_COLORS));
            }
            s.cfg.colors = colors;
            let q = quantize::quantize(
                &s.source,
                &s.cfg.qopts(s.cfg.colors),
            );
            s.editor = Editor::new(&q);
            s.clear_selection();
            s.re_render_after_edit();
            respond_json(stream, &state_json(&s))
        }
        ("POST", "/api/save") => {
            let s = session.lock().unwrap();
            let out = save_target(&s.input, &s.cfg);
            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
                }
            }
            std::fs::write(&out, s.svg.as_bytes())
                .map_err(|e| format!("cannot write {}: {}", out.display(), e))?;
            let body = format!(
                "{{\"ok\":true,\"path\":\"{}\",\"bytes\":{}}}",
                json_escape(&out.display().to_string()),
                s.svg.len()
            );
            respond_json(stream, &body)
        }
        _ => respond(stream, 404, "text/plain; charset=utf-8", b"not found"),
    }
}
// --------------------------------------------------------------------- JSON ----
/// Where `POST /api/save` writes the current preview.
///
/// An explicit `-o` (the converter's path) is honoured exactly.  Without one,
/// `serve` must **not** write next to its input: the input directory holds the
/// source image, and in tooling it holds *tracked* fixtures (the QA harness
/// opens the editor on `testdata/editor/fragments.png`, and every save used to
/// rewrite `fragments.svg` in place, collapsing it to whatever the current edit
/// produced — see docs/CONVERTER-ISSUES.md §13).  The editor's primary export
/// is the in-memory `/api/svg` download, so the disk copy is a convenience and
/// lands in the OS temp dir instead.
fn save_target(input: &Path, cfg: &Config) -> PathBuf {
    match &cfg.output {
        Some(o) => o.clone(),
        None => default_save_path(input),
    }
}
/// The default `serve` save target: `<temp>/png2svg/<stem>.svg`.
fn default_save_path(input: &Path) -> PathBuf {
    let stem = input
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "output".to_string());
    std::env::temp_dir().join("png2svg").join(format!("{}.svg", stem))
}
fn state_json(s: &Session) -> String {
    let palette: Vec<String> = s
        .editor
        .palette
        .iter()
        .map(|c| format!("\"{}\"", c.to_hex()))
        .collect();
    let selection: Vec<String> = s.selection.iter().map(|c| c.to_string()).collect();
    let bits = base64(&s.selection_bits());
    let g = &s.geometry;
    // The colour a merge would land on by default, so the UI can ring the
    // right swatch without duplicating the "seed" rule on the client.
    let seed_label = s
        .seed
        .and_then(|c| s.editor.component(c))
        .map(|c| c.label.to_string())
        .unwrap_or_else(|| "null".to_string());
    let name = s
        .input
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image.png".to_string());
    // Real usage per palette entry. `0` means the colour has been merged away,
    // so the UI can hide its swatch instead of offering a dead target.
    let label_areas: Vec<String> = s.editor.label_areas().iter().map(|a| a.to_string()).collect();
    // Transparent pixels are a real state of the document after a removal, not
    // an edge case: the UI needs the count to disable its remove buttons.
    let transparent = s.editor.transparent_pixels();
    format!(
        "{{\"ok\":true,\"version\":{version},\"rasterVersion\":{raster_version},\
\"width\":{w},\"height\":{h},\"name\":\"{name}\",\"hasImage\":{has_image},\
\"palette\":[{palette}],\"components\":{components},\"selection\":[{selection}],\
\"selCount\":{sel_count},\"selPixels\":{sel_pixels},\"seed\":{seed},\"seedLabel\":{seed_label},\
\"canUndo\":{can_undo},\"canRedo\":{can_redo},\"selBits\":\"{bits}\",\
\"labelAreas\":[{label_areas}],\
\"geometry\":{{\"rings\":{rings},\"segments\":{segments},\"meanKink\":{mean},\"worstKink\":{worst},\
\"crossings\":{crossings},\"excluded\":{excluded}}},\
\"params\":{{\"fit\":\"{fit}\",\"corner\":{corner},\"length\":{length},\"splice\":{splice},\
\"fitError\":{fit_error},\"minArea\":{min_area},\"tolerance\":{tolerance},\"smooth\":{smooth},\
\"colors\":{colors},\"upscale\":{upscale},\"denoise\":{denoise}}},
\"transparentPixels\":{transparent},\"hasTransparency\":{has_transparency}}}",
        version = s.version,
        raster_version = s.raster_version,
        w = s.editor.width,
        h = s.editor.height,
        name = json_escape(&name),
        has_image = s.has_image,
        palette = palette.join(","),
        components = s.editor.components().len(),
        selection = selection.join(","),
        sel_count = s.selection.len(),
        sel_pixels = s.selection_pixels(),
        seed = s
            .seed
            .map(|c| c.to_string())
            .unwrap_or_else(|| "null".to_string()),
        can_undo = s.editor.can_undo(),
        can_redo = s.editor.can_redo(),
        bits = bits,
        label_areas = label_areas.join(","),
        transparent = transparent,
        has_transparency = transparent > 0,
        rings = g.rings,
        segments = g.segments,
        mean = g.mean_kink_deg,
        worst = g.worst_kink_deg,
        crossings = g.self_crossings,
        excluded = g.excluded,
        fit = match s.cfg.fit {
            FitMode::Spline => "spline",
            FitMode::Polygon => "polygon",
        },
        corner = s.cfg.corner_deg,
        length = s.cfg.length_threshold,
        splice = s.cfg.splice_deg,
        fit_error = s.cfg.fit_error,
        min_area = s.cfg.min_area,
        tolerance = s.cfg.tolerance,
        smooth = s.cfg.smooth,
        colors = s.cfg.colors,
        upscale = s.trace_upscale,
        denoise = s.trace_denoise,
    )
}
fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}
// ------------------------------------------------------------------ plumbing ----
fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(pair), String::new()),
        })
        .collect()
}
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Internal Server Error",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n\
Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        status,
        reason,
        content_type,
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| format!("cannot write the response: {}", e))
}
fn respond_json(stream: &mut TcpStream, body: &str) -> Result<(), String> {
    respond(stream, 200, "application/json; charset=utf-8", body.as_bytes())
}
fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}
/// Locate a Chromium-based browser that can host an `--app=` window.
///
/// Windows always ships Edge, so this is effectively "always found" on a normal
/// machine; Chrome is checked first only because someone who installed it
/// probably prefers it.
fn find_app_browser() -> Option<std::path::PathBuf> {
    if !cfg!(target_os = "windows") {
        return None;
    }
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".into());
    let pf86 = std::env::var("ProgramFiles(x86)")
        .unwrap_or_else(|_| "C:\\Program Files (x86)".into());
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let candidates = [
        format!("{}\\Google\\Chrome\\Application\\chrome.exe", pf),
        format!("{}\\Google\\Chrome\\Application\\chrome.exe", pf86),
        format!("{}\\Google\\Chrome\\Application\\chrome.exe", local),
        format!("{}\\Microsoft\\Edge\\Application\\msedge.exe", pf86),
        format!("{}\\Microsoft\\Edge\\Application\\msedge.exe", pf),
    ];
    candidates
        .iter()
        .map(std::path::PathBuf::from)
        .find(|p| p.is_file())
}
/// Open the editor the way a desktop program opens: its own window, no address
/// bar, no tab strip, its own taskbar entry.
///
/// This is deliberately *not* an embedded webview. A webview would mean either a
/// dependency (wry/tao) or `unsafe` COM calls, and this crate promises neither.
/// A Chromium `--app=` window is the same engine, one process spawn, and it
/// inherits the page's favicon as its taskbar icon. The profile lives in its own
/// directory so the app never merges into an existing browser session.
///
/// Returns false when no app-capable browser was found; the caller then falls
/// back to the default browser.
///
/// The child is returned so `--once` can watch it: when the editor window is
/// closed, the Chromium process exits, and that is the signal to shut down.
fn open_app_window(url: &str) -> Option<std::process::Child> {
    let browser = find_app_browser()?;
    let profile = std::env::var("LOCALAPPDATA")
        .map(|base| format!("{}\\png2svg\\window", base))
        .unwrap_or_else(|_| String::new());
    let mut cmd = std::process::Command::new(&browser);
    cmd.arg(format!("--app={}", url))
        .arg("--window-size=1440,920")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-features=Translate,MediaRouter");
    if !profile.is_empty() {
        cmd.arg(format!("--user-data-dir={}", profile));
    }
    cmd.spawn().ok()
}
fn open_in_browser(url: &str) {
    if open_app_window(url).is_some() {
        return;
    }
    let result = if cfg!(target_os = "windows") {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
    } else if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).spawn()
    } else {
        std::process::Command::new("xdg-open").arg(url).spawn()
    };
    if result.is_err() {
        eprintln!("  could not open a browser automatically; visit {}", url);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Rgba;
    fn session_with(labels: Vec<i32>, w: usize, h: usize) -> Session {
        let q = quantize::Quantized {
            palette: vec![Rgba::new(255, 0, 0, 255)],
            labels,
            width: w,
            height: h,
        };
        Session {
            input: PathBuf::from("test.png"),
            has_image: true,
            source: Image::blank(w, h),
            original: Image::blank(w, h),
            cfg: Config::default(),
            base_cfg: Config::default(),
            trace_upscale: 1,
            trace_denoise: 0.0,
            editor: Editor::new(&q),
            selection: Vec::new(),
            growth: Vec::new(),
            seed: None,
            svg: String::new(),
            geometry: Geometry::default(),
            version: 0,
            raster_version: 0,
        }
    }
    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        // All three trailing-byte counts must pad correctly.
        assert_eq!(base64(&[0xff, 0xff, 0xff]), "////");
        assert_eq!(base64(&[0xff, 0xff]), "//8=");
    }
    /// The client decodes this layout bit by bit, so the packing is a wire
    /// contract: MSB first, `ceil(w/8)` bytes per row, no padding between rows.
    /// A drift here shows up as a highlight that is smeared diagonally, which
    /// is exactly the kind of bug that is painful to trace back.
    #[test]
    fn selection_mask_packs_msb_first_with_a_ceil_stride() {
        let (w, h) = (10usize, 2usize);
        let mut labels = vec![-1i32; w * h];
        for x in 0..3 {
            labels[x] = 0;
        }
        labels[w + 9] = 0; // the last pixel of the row, to pin the second byte
        let mut s = session_with(labels, w, h);
        assert_eq!(s.editor.components().len(), 2);
        // ceil(10 / 8) = 2 bytes per row.
        s.selection = vec![0];
        assert_eq!(s.selection_bits(), vec![0b1110_0000, 0, 0, 0]);
        s.selection = vec![1];
        assert_eq!(s.selection_bits(), vec![0, 0, 0, 0b0100_0000]);
        // Both together, which is what a merge selection looks like.
        s.selection = vec![0, 1];
        assert_eq!(s.selection_bits(), vec![0b1110_0000, 0, 0, 0b0100_0000]);
    }
    #[test]
    fn query_parsing_handles_escapes_and_flags() {
        let q = parse_query("x=12&y=7&mode=add&path=a%20b%2Fc&flag");
        assert_eq!(q[0], ("x".to_string(), "12".to_string()));
        assert_eq!(q[2], ("mode".to_string(), "add".to_string()));
        assert_eq!(q[3], ("path".to_string(), "a b/c".to_string()));
        assert_eq!(q[4], ("flag".to_string(), String::new()));
    }
    #[test]
    fn json_escaping_covers_quotes_and_control_characters() {
        assert_eq!(json_escape("a\"b\\c"), "a\\\"b\\\\c");
        assert_eq!(json_escape("x\ny"), "x\\ny");
        assert_eq!(json_escape("\u{1}"), "\\u0001");
    }
    /// A private test helper: a unique directory under the OS temp dir that
    /// removes itself when the test ends, pass or fail.
    struct Scratch(PathBuf);
    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "png2svg-test-{}-{}",
                std::process::id(),
                name
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    /// Drives one request through the real HTTP handler over a real socket.
    /// `handler` runs on the server side; the raw `request` goes over the wire.
    fn http_roundtrip(handler: impl FnOnce(TcpListener) + Send + 'static, request: &str) -> String {
        String::from_utf8(http_roundtrip_raw(handler, request.as_bytes())).unwrap()
    }
    fn http_roundtrip_raw(
        handler: impl FnOnce(TcpListener) + Send + 'static,
        request: &[u8],
    ) -> Vec<u8> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || handler(listener));
        let mut client = TcpStream::connect(addr).unwrap();
        use std::io::Write;
        client.write_all(request).unwrap();
        client.flush().unwrap();
        // `handle` writes the response and then drops the stream. On Windows a
        // socket closed while the peer is still reading can surface as
        // WSAECONNRESET (10054) instead of a clean EOF - a shutdown(Send) makes
        // the close orderly, so `read_to_end` sees the end of the body rather
        // than an aborted connection. Flaky in parallel runs before this.
        client.shutdown(std::net::Shutdown::Write).ok();
        let mut resp = Vec::new();
        match client.read_to_end(&mut resp) {
            Ok(_) => {}
            // A reset after the full body has arrived is harmless: everything
            // we asked for is already in `resp`.
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset && !resp.is_empty() => {}
            Err(e) => panic!("reading the response failed: {}", e),
        }
        server.join().unwrap();
        resp
    }
    fn session_roundtrip(shared: Arc<Mutex<Session>>, request: &[u8]) -> Vec<u8> {
        http_roundtrip_raw(
            move |listener| {
                let (stream, _) = listener.accept().unwrap();
                handle(stream, &shared).unwrap();
            },
            request,
        )
    }
    fn json_string_field(json: &str, key: &str) -> String {
        let needle = format!("\"{}\":\"", key);
        let start = json.find(&needle).unwrap_or_else(|| panic!("no key {} in {}", key, json))
            + needle.len();
        let rest = &json[start..];
        let end = rest.find('"').expect("unterminated string value");
        rest[..end].replace("\\\\", "\\")
    }
    #[test]
    fn circle_selection_adds_matching_regions_without_dropping_previous_colours() {
        let (w, h) = (7usize, 3usize);
        let mut labels = vec![-1i32; w * h];
        labels[w + 1] = 0;
        labels[w + 5] = 1;
        let q = quantize::Quantized {
            palette: vec![Rgba::new(255, 0, 0, 255), Rgba::new(0, 0, 255, 255)],
            labels,
            width: w,
            height: h,
        };
        let mut session = session_with(vec![-1; w * h], w, h);
        session.editor = Editor::new(&q);
        let shared = Arc::new(Mutex::new(session));
        for (x, label) in [(1.5, 0), (5.5, 1)] {
            let request = format!(
                "POST /api/select?circle=1&x={}&y=1.5&radius=0.4&label={} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
                x, label
            );
            let response = session_roundtrip(Arc::clone(&shared), request.as_bytes());
            let response = String::from_utf8(response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
            let body = response.split("\r\n\r\n").nth(1).unwrap();
            assert!(body.contains("\"selCount\":1") || body.contains("\"selCount\":2"));
        }
        let s = shared.lock().unwrap();
        assert_eq!(s.selection.len(), 2, "the second colour-circle click adds to selection");
        assert_eq!(s.selection_bits().iter().map(|b| b.count_ones()).sum::<u32>(), 2);
    }
    /// Reads `"key":[...]` as a list of unsigned numbers.
    fn json_number_array(json: &str, key: &str) -> Vec<usize> {
        let needle = format!("\"{}\":[", key);
        let start = json
            .find(&needle)
            .unwrap_or_else(|| panic!("no key {} in {}", key, json))
            + needle.len();
        let rest = &json[start..];
        let end = rest.find(']').expect("unterminated number array");
        rest[..end]
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.trim().parse().expect("array element is a number"))
            .collect()
    }
    fn two_colour_session(w: usize, h: usize) -> Arc<Mutex<Session>> {
        // Left half red (label 0), right half blue (label 1): one shared edge
        // down the middle, so the colours genuinely touch.
        let mut labels = vec![0i32; w * h];
        for y in 0..h {
            for x in w / 2..w {
                labels[y * w + x] = 1;
            }
        }
        let q = quantize::Quantized {
            palette: vec![Rgba::new(255, 0, 0, 255), Rgba::new(0, 0, 255, 255)],
            labels,
            width: w,
            height: h,
        };
        let mut session = session_with(vec![-1; w * h], w, h);
        session.editor = Editor::new(&q);
        session.re_render();
        Arc::new(Mutex::new(session))
    }
    fn post(shared: &Arc<Mutex<Session>>, target: &str) -> (String, String) {
        let request = format!(
            "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
            target
        );
        let response = String::from_utf8(session_roundtrip(Arc::clone(shared), request.as_bytes()))
            .unwrap();
        let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
        (response, body)
    }
    /// Removing a colour must make its pixels transparent, not fold them
    /// somewhere: no layer for it survives, and the count is reported.
    #[test]
    fn remove_colour_clears_pixels_and_reports_transparency() {
        let shared = two_colour_session(8, 4);
        let (response, body) = post(&shared, "/api/remove-colour?label=1");
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        assert_eq!(
            json_number_array(&body, "labelAreas"),
            vec![16, 0],
            "the removed colour must lose every pixel: {}",
            body
        );
        assert!(body.contains("\"transparentPixels\":16"), "{}", body);
        assert!(body.contains("\"hasTransparency\":true"), "{}", body);
        let (_, undo_body) = post(&shared, "/api/undo");
        assert_eq!(json_number_array(&undo_body, "labelAreas"), vec![16, 16]);
        assert!(undo_body.contains("\"hasTransparency\":false"), "{}", undo_body);
        assert!(
            !shared.lock().unwrap().svg.contains("fill-opacity"),
            "a restored colour must be painted again"
        );
    }
    /// Removing a colour that has no pixels left is an error, not a silent
    /// no-op: the UI must not report success for a press that changed nothing.
    #[test]
    fn remove_colour_refuses_an_unknown_label_and_a_second_removal() {
        let shared = two_colour_session(4, 4);
        let (out_of_range, _) = post(&shared, "/api/remove-colour?label=9");
        assert!(out_of_range.starts_with("HTTP/1.1 500"), "{}", out_of_range);
        let (first, _) = post(&shared, "/api/remove-colour?label=1");
        assert!(first.starts_with("HTTP/1.1 200"), "{}", first);
        let (second, _) = post(&shared, "/api/remove-colour?label=1");
        assert!(second.starts_with("HTTP/1.1 500"), "{}", second);
    }
    /// The selection removal must not touch the rest of the same colour.
    #[test]
    fn remove_selection_only_clears_the_selected_area() {
        let shared = two_colour_session(8, 4);
        post(&shared, "/api/select?x=0&y=1&mode=replace");
        let (response, body) = post(&shared, "/api/remove-selection");
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        assert_eq!(json_number_array(&body, "labelAreas"), vec![0, 16]);
        assert!(body.contains("\"transparentPixels\":16"), "{}", body);
        assert!(body.contains("\"selCount\":0"), "the selection is dropped");
        let (empty, _) = post(&shared, "/api/remove-selection");
        assert!(empty.starts_with("HTTP/1.1 500"), "{}", empty);
    }
    /// Background removal takes every area that reaches the edge. Both halves
    /// of this fixture touch it, so the document ends up fully transparent.
    #[test]
    fn remove_background_clears_the_areas_at_the_image_edge() {
        let shared = two_colour_session(6, 4);
        let (response, body) = post(&shared, "/api/remove-background");
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        assert_eq!(json_number_array(&body, "labelAreas"), vec![0, 0]);
        assert!(body.contains("\"transparentPixels\":24"), "{}", body);
        let (again, _) = post(&shared, "/api/remove-background");
        assert!(again.starts_with("HTTP/1.1 500"), "{}", again);
    }
    /// Removing a colour must fold its pixels into the target, not grey them
    /// out: the source entry ends up with no pixels and no layer in the SVG.
    #[test]
    fn merge_colour_folds_pixels_into_the_target() {
        let shared = two_colour_session(8, 4);
        let (response, body) = post(&shared, "/api/merge-colour?label=1&to=0");
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        assert_eq!(
            json_number_array(&body, "labelAreas"),
            vec![32, 0],
            "the source colour must lose every pixel: {}",
            body
        );
        let s = shared.lock().unwrap();
        assert_eq!(s.editor.label_areas(), vec![32, 0]);
        assert!(
            s.svg.contains("#ff0000"),
            "the surviving colour must still be drawn"
        );
        assert!(
            !s.svg.contains("#0000ff"),
            "the removed colour must be gone from the SVG, not just recoloured"
        );
    }
    /// The adjacency answer must be the colour the region actually touches.
    #[test]
    fn merge_targets_prefers_the_touching_colour() {
        let shared = two_colour_session(8, 4);
        let response = session_roundtrip(
            Arc::clone(&shared),
            b"GET /api/merge-targets?label=0 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        let body = response.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"colours\":2"), "{}", body);
        assert!(body.contains("\"area\":16"), "{}", body);
        assert!(
            body.contains("\"adjacent\":{\"label\":1,\"hex\":\"#0000ff\",\"border\":4,\"area\":16}"),
            "the touching colour is the blue half: {}",
            body
        );
        // A preview must never mutate the session.
        assert_eq!(shared.lock().unwrap().editor.label_areas(), vec![16, 16]);
    }
    #[test]
    fn merge_colour_rejects_a_bad_target() {
        let shared = two_colour_session(8, 4);
        let (out_of_range, _) = post(&shared, "/api/merge-colour?label=0&to=9");
        assert!(
            out_of_range.starts_with("HTTP/1.1 500"),
            "out-of-range target must fail: {}",
            out_of_range
        );
        let (same, _) = post(&shared, "/api/merge-colour?label=1&to=1");
        assert!(
            same.starts_with("HTTP/1.1 500"),
            "merging a colour into itself must fail: {}",
            same
        );
        // Neither rejection may have changed the image.
        assert_eq!(shared.lock().unwrap().editor.label_areas(), vec![16, 16]);
    }
    /// `active=N` keeps the N largest colours and merges the rest away.
    #[test]
    fn active_n_keeps_the_biggest_colours() {
        let (w, h) = (8usize, 4usize);
        let mut labels = vec![0i32; w * h];
        for y in 0..2 {
            for x in 0..w {
                labels[y * w + x] = if x < 4 { 0 } else { 1 };
            }
        }
        for y in 2..4 {
            for x in 0..w {
                labels[y * w + x] = if x < 2 { 2 } else { 3 };
            }
        }
        // Areas: 0 = 8, 1 = 8, 2 = 4, 3 = 12.
        let q = quantize::Quantized {
            palette: vec![
                Rgba::new(255, 0, 0, 255),
                Rgba::new(0, 0, 255, 255),
                Rgba::new(0, 255, 0, 255),
                Rgba::new(255, 255, 255, 255),
            ],
            labels,
            width: w,
            height: h,
        };
        let mut session = session_with(vec![-1; w * h], w, h);
        session.editor = Editor::new(&q);
        session.re_render();
        let shared = Arc::new(Mutex::new(session));
        let (response, body) = post(&shared, "/api/palette?active=2");
        assert!(response.starts_with("HTTP/1.1 200"), "{}", response);
        let areas = json_number_array(&body, "labelAreas");
        assert_eq!(areas.len(), 4);
        assert_eq!(
            areas.iter().filter(|&&a| a > 0).count(),
            2,
            "exactly two colours may survive: {:?}",
            areas
        );
        // 3 (12 px) and 0 (8 px, lower index wins the tie with 1) are kept.
        // Both dropped colours are nearest to white, so their pixels land in 3.
        assert_eq!(areas[0], 8);
        assert_eq!(areas[3], 24);
        assert_eq!(areas[1], 0);
        assert_eq!(areas[2], 0);
        assert_eq!(areas.iter().sum::<usize>(), w * h, "no pixel may be lost");
    }
    /// Edge-Fix over the wire: seed under the cursor, one wheel notch with
    /// `edge=1` absorbs the smallest frontier colour, hover previews the next
    /// candidate, and a plain scroll-back retraces the step.
    #[test]
    fn edge_fix_wheel_absorbs_the_smallest_colour_and_retraces() {
        let (w, h) = (9usize, 3usize);
        let mut labels = vec![0i32; w * h];
        labels[1 * w + 2] = 1; // 1-px island of colour 1
        for x in 5..8 {
            labels[1 * w + x] = 2; // 3-px island of colour 2
        }
        let q = quantize::Quantized {
            palette: vec![
                Rgba::new(20, 20, 20, 255),
                Rgba::new(255, 0, 0, 255),
                Rgba::new(0, 0, 255, 255),
            ],
            labels,
            width: w,
            height: h,
        };
        let mut session = session_with(vec![-1; w * h], w, h);
        session.editor = Editor::new(&q);
        let shared = Arc::new(Mutex::new(session));
        let post = |shared: &Arc<Mutex<Session>>, target: &str| {
            let request = format!(
                "POST {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
                target
            );
            let response = session_roundtrip(Arc::clone(shared), request.as_bytes());
            let response = String::from_utf8(response).unwrap();
            let body = response.split("\r\n\r\n").nth(1).unwrap().to_string();
            (response, body)
        };
        // Seed the big field under the cursor.
        let (_, body) = post(&shared, "/api/select?x=0&y=1&mode=replace");
        assert!(body.contains("\"selCount\":1"), "{}", body);
        // One edge-fix notch: the 1-px colour joins, the 3-px one stays out.
        let (_, body) = post(&shared, "/api/select?wheel=1&edge=1");
        assert!(body.contains("\"selCount\":2"), "{}", body);
        // The hover preview now offers the 3-px colour as the next candidate.
        let preview = session_roundtrip(
            Arc::clone(&shared),
            b"GET /api/hover?x=6&y=1&edge=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        let preview = String::from_utf8(preview).unwrap();
        let body = preview.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"edge\":true"), "{}", body);
        assert!(body.contains("\"label\":2"), "{}", body);
        assert!(body.contains("\"area\":3"), "{}", body);
        // A plain scroll-back (no edge flag) retraces the recorded step.
        let (_, body) = post(&shared, "/api/select?wheel=-1");
        assert!(body.contains("\"selCount\":1"), "{}", body);
        // Edge-fix on an empty selection is a no-op, not a crash.
        {
            let mut s = shared.lock().unwrap();
            s.clear_selection();
        }
        let (_, body) = post(&shared, "/api/select?wheel=1&edge=1");
        assert!(body.contains("\"selCount\":0"), "{}", body);
    }
    #[test]
    fn upload_route_returns_a_loaded_session_and_preview_assets() {
        use crate::image::Rgba;
        let mut session = session_with(vec![-1], 1, 1);
        session.input = PathBuf::new();
        session.has_image = false;
        session.re_render();
        let shared = Arc::new(Mutex::new(session));
        let (w, h) = (8usize, 8usize);
        let mut pixels = vec![Rgba::new(240, 240, 240, 255); w * h];
        for y in 2..6 {
            for x in 2..6 {
                pixels[y * w + x] = Rgba::new(20, 60, 200, 255);
            }
        }
        let png_bytes = png::encode_rgba(w, h, &pixels);
        let mut request = format!(
            "POST /api/upload?name=uploaded.png HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n",
            png_bytes.len()
        )
        .into_bytes();
        request.extend_from_slice(&png_bytes);
        let response = session_roundtrip(Arc::clone(&shared), &request);
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "upload failed: {}", response);
        let body = response.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"hasImage\":true"), "{}", body);
        assert!(body.contains("\"name\":\"uploaded.png\""), "{}", body);
        assert!(body.contains("\"width\":8,\"height\":8"), "{}", body);
        let image_response = session_roundtrip(
            Arc::clone(&shared),
            b"GET /api/image.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        let image_body = image_response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|at| &image_response[at + 4..])
            .expect("image response has headers");
        let raster = png::decode_png(image_body).expect("raster endpoint returns a PNG");
        assert_eq!((raster.width, raster.height), (8, 8));
        assert!(raster.pixels.iter().any(|p| p.b > p.r));
        let svg_response = session_roundtrip(
            Arc::clone(&shared),
            b"GET /api/svg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        let svg_body = svg_response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|at| &svg_response[at + 4..])
            .expect("SVG response has headers");
        let svg = std::str::from_utf8(svg_body).unwrap();
        assert!(svg.contains("<svg"), "{}", svg);
        assert!(svg.contains("<path"), "uploaded artwork produced no SVG path");
        let new_response = session_roundtrip(
            shared,
            b"POST /api/new HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        );
        let new_response = String::from_utf8(new_response).unwrap();
        let new_body = new_response.split("\r\n\r\n").nth(1).unwrap();
        assert!(new_body.contains("\"hasImage\":false"), "{}", new_body);
    }
    /// Re-tracing has to start from the untouched pixels, not from the last
    /// traced copy. If it used `source`, a 2x re-trace of an already-2x session
    /// would trace at 4x (and eventually run out of memory), which is exactly
    /// what "re-trace at 2x" does not mean.
    ///
    /// The other half of the contract is the output size: the SVG is written at
    /// the *source* size no matter what resolution was traced at, so
    /// `prepare` rescaling `scale` has to survive the round trip.
    #[test]
    fn retrace_uses_the_original_pixels_and_keeps_the_output_size() {
        // A diagonal edge: at 1x its boundary is a staircase, and at 2x the
        // resampled copy puts the same edge between the old pixel centres, so
        // the traced geometry genuinely differs between the two.
        let (w, h) = (16usize, 16usize);
        let mut pixels = vec![crate::image::Rgba::new(240, 240, 240, 255); w * h];
        for y in 0..h {
            for x in 0..w {
                if x > y * 2 {
                    pixels[y * w + x] = crate::image::Rgba::new(20, 60, 200, 255);
                }
            }
        }
        let png_bytes = crate::png::encode_rgba(w, h, &pixels);
        let mut session = session_with(vec![-1], 1, 1);
        session.input = PathBuf::new();
        session.has_image = false;
        session.re_render();
        let shared = Arc::new(Mutex::new(session));
        let upload = format!(
            "POST /api/upload?name=diag.png HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n",
            png_bytes.len()
        )
        .into_bytes();
        let mut request = upload;
        request.extend_from_slice(&png_bytes);
        let response = session_roundtrip(Arc::clone(&shared), &request);
        assert!(String::from_utf8(response).unwrap().starts_with("HTTP/1.1 200"));
        let svg_at_1x = {
            let r = session_roundtrip(
                Arc::clone(&shared),
                b"GET /api/svg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            let at = r.windows(4).position(|s| s == b"\r\n\r\n").unwrap();
            String::from_utf8(r[at + 4..].to_vec()).unwrap()
        };
        assert!(
            svg_at_1x.contains("width=\"16\"") && svg_at_1x.contains("height=\"16\""),
            "a 1x trace must still write the source size: {}",
            &svg_at_1x[..120.min(svg_at_1x.len())]
        );
        // Re-trace twice at 2x. The second call must start from the original
        // again, so the traced resolution has to stay 32 rather than climb to 64.
        for _ in 0..2 {
            let r = session_roundtrip(
                Arc::clone(&shared),
                b"POST /api/retrace?upscale=2 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
            );
            let r = String::from_utf8(r).unwrap();
            assert!(r.starts_with("HTTP/1.1 200"), "retrace failed: {}", r);
            let body = r.split("\r\n\r\n").nth(1).unwrap();
            assert!(body.contains("\"width\":32,\"height\":32"),
                "retrace must trace at 2x but never compound it: {}", body);
            assert!(body.contains("\"upscale\":2"), "state must report the re-trace: {}", body);
        }
        let svg_at_2x = {
            let r = session_roundtrip(
                Arc::clone(&shared),
                b"GET /api/svg HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
            );
            let at = r.windows(4).position(|s| s == b"\r\n\r\n").unwrap();
            String::from_utf8(r[at + 4..].to_vec()).unwrap()
        };
        assert!(svg_at_2x.contains("width=\"16\"") && svg_at_2x.contains("height=\"16\""),
            "a 2x trace must still render at the 16x16 source size");
        assert_ne!(svg_at_1x, svg_at_2x,
            "tracing at a higher resolution must actually change the geometry");
        // An out-of-range upscale is clamped, not rejected: a typo in the
        // querystring should not lose the user's session.
        let r = session_roundtrip(
            Arc::clone(&shared),
            b"POST /api/retrace?upscale=99&denoise=-5 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        );
        let r = String::from_utf8(r).unwrap();
        assert!(r.starts_with("HTTP/1.1 200"), "clamped retrace failed: {}", r);
        let body = r.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"width\":64,\"height\":64"),
            "upscale 99 clamps to 4x: {}", body);
        assert!(body.contains("\"upscale\":4"), "{}", body);
        // An empty session has nothing to re-trace, and must say so rather than
        // blanking the canvas or panicking.
        let r = session_roundtrip(
            shared,
            b"POST /api/new HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        );
        assert!(String::from_utf8(r).unwrap().starts_with("HTTP/1.1 200"));
        let mut empty = session_with(vec![-1], 1, 1);
        empty.has_image = false;
        let r = session_roundtrip(
            Arc::new(Mutex::new(empty)),
            b"POST /api/retrace?upscale=2 HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        );
        let r = String::from_utf8(r).unwrap();
        assert!(!r.starts_with("HTTP/1.1 200"),
            "re-tracing with no image loaded must be an error: {}", &r[..80.min(r.len())]);
    }
    /// The upload route must accept JPEG as well as PNG. Behind
    /// `decode::decode_image` the decoder is format-agnostic, so this really
    /// proves the route was rewired and that a JPEG produces a usable editor
    /// session end to end.
    #[test]
    fn upload_route_accepts_a_jpeg() {
        let jpeg = std::fs::read(format!(
            "{}/testdata/jpeg/baseline-420.jpg",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("jpeg fixture");
        let mut session = session_with(vec![-1], 1, 1);
        session.input = PathBuf::new();
        session.has_image = false;
        session.re_render();
        let shared = Arc::new(Mutex::new(session));
        let mut request = format!(
            "POST /api/upload?name=photo.jpg HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n",
            jpeg.len()
        )
        .into_bytes();
        request.extend_from_slice(&jpeg);
        let response = session_roundtrip(Arc::clone(&shared), &request);
        let response = String::from_utf8(response).unwrap();
        assert!(response.starts_with("HTTP/1.1 200"), "jpeg upload failed: {}", response);
        let body = response.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"hasImage\":true"), "{}", body);
        assert!(body.contains("\"name\":\"photo.jpg\""), "{}", body);
        assert!(body.contains("\"width\":280,\"height\":175"), "{}", body);
        // The raster endpoint re-encodes the session image as PNG, so reading a
        // correct PNG back proves the decoded JPEG pixels actually landed in
        // the session rather than an empty buffer.
        let image_response = session_roundtrip(
            Arc::clone(&shared),
            b"GET /api/image.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        let image_body = image_response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|at| &image_response[at + 4..])
            .expect("image response has headers");
        let raster = png::decode_png(image_body).expect("raster endpoint returns a PNG");
        assert_eq!((raster.width, raster.height), (280, 175));
        // A real photo is not a single flat colour.
        let first = raster.pixels[0];
        assert!(
            raster.pixels.iter().any(|p| *p != first),
            "decoded JPEG is uniform, so the pixels were probably never read"
        );
    }
    /// A file that is neither PNG nor JPEG must be rejected with a message that
    /// names the supported formats, not a generic decode failure.
    #[test]
    fn upload_route_rejects_an_unsupported_format() {
        let mut session = session_with(vec![-1], 1, 1);
        session.input = PathBuf::new();
        session.has_image = false;
        session.re_render();
        let shared = Arc::new(Mutex::new(session));
        let payload = b"GIF89a-not-really";
        let mut request = format!(
            "POST /api/upload?name=x.gif HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\n\r\n",
            payload.len()
        )
        .into_bytes();
        request.extend_from_slice(payload);
        let response = session_roundtrip(Arc::clone(&shared), &request);
        let response = String::from_utf8(response).unwrap();
        assert!(
            !response.starts_with("HTTP/1.1 200"),
            "an unsupported format must not succeed: {}",
            response
        );
        assert!(response.contains("unsupported image format"), "{}", response);
        assert!(response.contains("PNG, JPEG"), "{}", response);
    }
    /// Regression for docs/CONVERTER-ISSUES.md §13: `serve` must never write
    /// next to its input.  This is the root cause the QA harness kept hitting
    /// — its "export" state clicks Save, and the save used to land on
    /// `testdata/editor/fragments.svg`, collapsing the tracked fixture to a
    /// single blue circle on every run.
    #[test]
    fn save_defaults_outside_the_input_directory() {
        let input = PathBuf::from("testdata/editor/fragments.png");
        let out = default_save_path(&input);
        assert_eq!(out.file_name().unwrap(), "fragments.svg");
        assert!(
            out.starts_with(std::env::temp_dir()),
            "default save must live in the temp dir, got {:?}",
            out
        );
        assert!(
            !out.starts_with(input.parent().unwrap()),
            "default save must not target the input's directory: {:?}",
            out
        );
    }
    #[test]
    fn save_target_honours_an_explicit_output() {
        let input = PathBuf::from("photo.png");
        let mut cfg = Config::default();
        assert_eq!(save_target(&input, &cfg), default_save_path(&input));
        cfg.output = Some(PathBuf::from("somewhere/explicit.svg"));
        assert_eq!(save_target(&input, &cfg), PathBuf::from("somewhere/explicit.svg"));
    }
    /// The whole stack, over a real socket: a genuine PNG in a scratch dir, a
    /// session built exactly like `serve` builds it, one `POST /api/save`.
    /// The file must appear in the temp dir; the sibling `<input>.svg` must
    /// not exist.
    #[test]
    fn save_route_writes_outside_the_input_directory() {
        use crate::image::Rgba;
        let scratch = Scratch::new("save-e2e");
        // A real two-colour PNG, encoded through the project's own codec.
        let (w, h) = (8usize, 8usize);
        let mut pixels = vec![Rgba::new(240, 240, 240, 255); w * h];
        for y in 2..6 {
            for x in 2..6 {
                pixels[y * w + x] = Rgba::new(20, 60, 200, 255);
            }
        }
        let input = scratch.path().join("save-e2e.png");
        std::fs::write(&input, png::encode_rgba(w, h, &pixels)).unwrap();
        // Build the session the way `serve` does.
        let source = png::decode_png(&std::fs::read(&input).unwrap()).unwrap();
        let q = quantize::quantize(&source, &Config::default().qopts(4));
        let session = Session {
            input: input.clone(),
            has_image: true,
            source: source.clone(),
            original: source,
            cfg: Config::default(),
            base_cfg: Config::default(),
            trace_upscale: 1,
            trace_denoise: 0.0,
            editor: Editor::new(&q),
            selection: Vec::new(),
            growth: Vec::new(),
            seed: None,
            svg: String::new(),
            geometry: Geometry::default(),
            version: 0,
            raster_version: 0,
        };
        let mut session = session;
        session.re_render();
        assert!(!session.svg.is_empty(), "re_render must produce an SVG");
        let shared = std::sync::Arc::new(std::sync::Mutex::new(session));
        let resp = http_roundtrip(
            {
                let shared = std::sync::Arc::clone(&shared);
                move |listener| {
                    let (stream, _) = listener.accept().unwrap();
                    handle(stream, &shared).unwrap();
                }
            },
            "POST /api/save HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\n\r\n",
        );
        assert!(resp.starts_with("HTTP/1.1 200"), "save failed: {}", resp);
        let body = resp.split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("\"ok\":true"), "unexpected body: {}", body);
        let saved = PathBuf::from(json_string_field(body, "path"));
        assert_eq!(saved, default_save_path(&input));
        let sibling = input.with_extension("svg");
        assert!(
            !sibling.exists(),
            "§13 regression: save wrote next to the input: {:?}",
            sibling
        );
        let written = std::fs::read_to_string(&saved).unwrap();
        assert!(written.contains("<svg"), "saved file is not an SVG: {}", written);
        let _ = std::fs::remove_file(&saved); // do not litter the temp dir
    }
}
