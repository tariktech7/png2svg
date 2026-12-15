//! Native editor window.
//!
//! One process, one window: no HTTP server, no helper scripts, no browser. The
//! engine is unchanged - `quantize`, `trace`, `curve`, `editor`, `pipeline` and
//! `svg` do exactly what the command line does, so the window and `png2svg
//! convert` produce the same document from the same label map.
//!
//! The window shows the result of the *vector* pipeline, not just the
//! quantised raster: every layer's rings are rasterised here (`rasterize`)
//! with the same even-odd rule the SVG uses. What you see in "Vector" is what
//! the file contains.

use std::path::{Path, PathBuf};

use eframe::egui;

use crate::cli::{Config, Source};
use crate::preset::PresetKind;
use crate::editor::{Editor, Expand};
use crate::image::Image;
use crate::pipeline::Geometry;
use crate::preview::{rasterize_layers, vector_scale};
use crate::svg::Layer;

// ------------------------------------------------------------------ palette ----

// A quiet neutral scale with one accent, the way a picture editor should read:
// the interface steps back and the picture is the brightest thing on screen.
const BG: egui::Color32 = egui::Color32::from_rgb(20, 22, 26);
const PANEL: egui::Color32 = egui::Color32::from_rgb(30, 33, 39);
const CARD: egui::Color32 = egui::Color32::from_rgb(41, 45, 53);
const CARD_HOVER: egui::Color32 = egui::Color32::from_rgb(51, 56, 66);
const LINE: egui::Color32 = egui::Color32::from_rgb(55, 60, 70);
const TEXT: egui::Color32 = egui::Color32::from_rgb(233, 236, 241);
const DIM: egui::Color32 = egui::Color32::from_rgb(148, 156, 168);
const FAINT: egui::Color32 = egui::Color32::from_rgb(112, 120, 132);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(72, 140, 255);
const ACCENT_DIM: egui::Color32 = egui::Color32::from_rgb(46, 76, 128);
const WARN: egui::Color32 = egui::Color32::from_rgb(255, 176, 92);
const DANGER: egui::Color32 = egui::Color32::from_rgb(255, 110, 110);
/// Radius shared by buttons, cards and the segmented controls.
const RADIUS: f32 = 7.0;
/// Height of a control row, so the panel lines up down the whole column.
const ROW: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Circle,
    EdgeFix,
    Remove,
}

impl Tool {
    fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Circle => "Circle colour",
            Tool::EdgeFix => "Edge-Fix",
            Tool::Remove => "Remove",
        }
    }
    /// The shape the rail draws for this tool.
    fn icon(self) -> Icon {
        match self {
            Tool::Select => Icon::Select,
            Tool::Circle => Icon::Circle,
            Tool::EdgeFix => Icon::Edge,
            Tool::Remove => Icon::Remove,
        }
    }
    fn hint(self) -> &'static str {
        match self {
            Tool::Select => "Click an area. Shift+scroll grows it, plain scroll zooms.",
            Tool::Circle => "Pick a palette colour, then click to add matching areas in a circle.",
            Tool::EdgeFix => "Shift+scroll absorbs the smallest frontier colour first.",
            Tool::Remove => "Delete removes the selection, Shift+Delete the marked colour.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Raster,
    Overlay,
    Vector,
}

impl ViewMode {
    fn label(self) -> &'static str {
        match self {
            ViewMode::Raster => "Raster",
            ViewMode::Overlay => "Overlay",
            ViewMode::Vector => "Vector",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WheelMode {
    Touching,
    Fragments,
}

/// Result of the background update check, or of an install attempt.
enum UpdateEvent {
    Checked(Option<crate::update::Release>),
    Installed(Result<(), String>),
}

/// What the window knows about updates. "Later" only hides the banner for this
/// run; the next start checks again and asks again.
#[derive(Default)]
struct UpdateUi {
    release: Option<crate::update::Release>,
    hidden: bool,
    busy: bool,
    error: Option<String>,
    /// The user asked for a check from the Help menu, so the answer belongs in
    /// the status line - even when there is nothing new to report.
    asked: bool,
}

/// State of a folder run. `jobs[next..]` is still to do.
struct BatchUi {
    /// Where the pictures came from, for the window's first line.
    folder: String,
    jobs: Vec<crate::batch::Job>,
    next: usize,
    results: Vec<crate::batch::Done>,
    /// Pictures that already had an SVG and were left alone.
    skipped: usize,
    overwrite: bool,
    started: std::time::Instant,
    /// The picture being converted right now, on its worker thread.
    rx: Option<std::sync::mpsc::Receiver<crate::batch::Done>>,
    /// The summary was written to the status line already.
    finished: bool,
}

/// Everything one full build produces.
///
/// The build is the slow part of opening a picture - a 4000 x 6000 photo takes
/// about ten seconds - so it runs on a worker thread and arrives as this
/// package. The window stays live while it works.
struct Built {
    original: Image,
    source: Image,
    cfg: Config,
    trace_cfg: Config,
    editor: Editor,
    svg: String,
    geometry: Geometry,
    raster_buf: Vec<u8>,
    vector_buf: Vec<u8>,
    vector_size: (usize, usize),
    quality: crate::quality::Report,
    ring_cache: crate::pipeline::RingCache,
    /// The vector layers themselves, in the pixel size of `editor`.
    layers: Vec<Layer>,
    ms: u128,
    /// What Auto picked, when it was asked.
    plan: Option<crate::auto::Plan>,
}

/// One picture on its way in: the worker that reads and traces it.
struct Loading {
    name: String,
    /// `None` for a pasted picture.
    path: Option<PathBuf>,
    /// The picture is open already and only traced again. Holds what the status
    /// line says when that is done; zoom and place stay.
    again: Option<String>,
    rx: std::sync::mpsc::Receiver<Result<Built, String>>,
}

pub struct EditorApp {
    input: Option<PathBuf>,
    /// A picture being read and traced on a worker thread.
    loading: Option<Loading>,
    /// Dev hook: `PNG2SVG_SHOT=<file.bmp>` saves one shot of the window and
    /// closes it. The GL surface cannot be captured from outside the process,
    /// so this is how the real window is looked at while the UI is worked on.
    shot_target: Option<PathBuf>,
    shot_frames: u32,
    shot_done: bool,
    /// Untouched source pixels; a re-trace starts from here.
    original: Option<Image>,
    /// Prepared pixels (upscale/denoise applied), what the label map came from.
    source: Option<Image>,
    /// The user's settings, in pixels of the source image. This is what the
    /// sliders show and what a re-trace starts from.
    cfg: Config,
    /// The same settings scaled for a trace at `upscale`x. `render` uses this.
    trace_cfg: Config,
    editor: Option<Editor>,
    /// Outline cache for the render path: dragging a curve slider only fits the
    /// outlines again instead of walking the picture per colour.
    ring_cache: crate::pipeline::RingCache,
    svg: String,
    geometry: Geometry,

    view: ViewMode,
    /// Two panes: the original on the left, the result on the right. Both use
    /// one zoom and one pan, so they always show the same part of the image.
    compare: bool,
    tool: Tool,
    wheel_mode: WheelMode,
    multi_select: bool,
    brush_label: Option<i32>,

    selection: Vec<u32>,
    seed: Option<u32>,
    growth: Vec<Vec<u32>>,

    zoom: f32,
    pan: egui::Vec2,
    fit_pending: bool,

    raster_buf: Vec<u8>,
    vector_buf: Vec<u8>,
    /// Pixel size of `vector_buf`, which is finer than the label map.
    vector_size: (usize, usize),
    overlay_buf: Vec<u8>,

    original_tex: Option<egui::TextureHandle>,
    raster_tex: Option<egui::TextureHandle>,
    vector_tex: Option<egui::TextureHandle>,
    overlay_tex: Option<egui::TextureHandle>,

    marked: Option<i32>,
    status: String,
    warn: Option<String>,
    upscale: u32,
    denoise: f64,
    fold_n: usize,
    show_help: bool,
    show_about: bool,
    window_title: String,
    last_ms: u128,
    update: UpdateUi,
    update_rx: Option<std::sync::mpsc::Receiver<UpdateEvent>>,
    /// When the window was built. The first seconds repaint on their own, so a
    /// start that leaves the GL surface blank recovers without a click.
    started: std::time::Instant,
    /// The file the fixed palette came from, for the label under the palette.
    palette_path: Option<PathBuf>,
    /// Where this session was last saved on purpose.
    project_path: Option<PathBuf>,
    /// The label-map version already on disk, so the autosave knows what is new.
    saved_version: u64,
    autosave_at: std::time::Instant,
    /// The autosave failed once; say it once, not every few seconds.
    autosave_warned: bool,
    /// The first frame looked for the copy a closed session left behind.
    restore_checked: bool,
    /// That copy, and how old it is, waiting for the user's answer in the
    /// window. An offer, not a modal box: the start never opens a second window
    /// that stands in front of the first.
    restore_offer: Option<(PathBuf, String)>,
    /// How far the result strays from the picture, and where it looks worst.
    quality: crate::quality::Report,
    /// The weak spot the user clicked; the canvas jumps to it and marks it.
    spot: Option<(f32, f32)>,
    spot_pending: bool,
    /// Where the seam between original and result sits, as a share of the
    /// stage: 0 shows the original only, 1 the result only.
    wipe: f32,
    /// Compare with two panes instead of the one seam.
    compare_side: bool,
    /// A folder run, while its window is open.
    batch: Option<BatchUi>,
    /// Width of the right-hand column in points. The user drags it, and the
    /// next start opens with the same width.
    panel_width: f32,
    /// The sections of that column the user folded away, by title.
    closed_sections: Vec<String>,
    /// Counts the resets of that width. egui keeps the dragged width per panel
    /// id, so a reset opens the column under a fresh id.
    panel_epoch: u32,
    /// The traced geometry, kept so a print export needs no second trace.
    layers: Vec<Layer>,
    /// 3D print: body thickness, printed size and the back of the model.
    stl_thickness: f64,
    stl_width: f64,
    stl_height: f64,
    /// Height follows the picture while this is on. It is on by default, so
    /// nobody stretches a logo by accident.
    stl_keep: bool,
    stl_back: crate::stl::BackSide,
    /// The print preview, while its window is open.
    preview: Option<Preview>,
    /// New pictures get their settings picked for them. On from the start, off
    /// as soon as a preset or a slider says otherwise.
    auto: bool,
    /// What was picked for the open picture.
    plan: Option<crate::auto::Plan>,
    /// Size of the pane the picture is drawn in, for zooming around its middle.
    stage: egui::Vec2,
    /// The files opened last, newest first.
    recent: Vec<PathBuf>,
    /// The file just written, shown with a button that leads to it.
    toast: Option<(PathBuf, std::time::Instant)>,
    /// The SVG this session wrote: writing it again needs no question.
    written: Option<PathBuf>,
    /// The label-map version the user kept on purpose, in a project file.
    kept_version: u64,
    /// V is held down. egui swallows the press of Ctrl+V, so a release without
    /// a press is how a paste shows.
    v_down: bool,
    /// The palette size while its slider is being dragged.
    color_drag: Option<f32>,
}

/// The print preview window: the mesh it shows, where the camera stands and the
/// picture drawn for that camera.
struct Preview {
    view: crate::view3d::View,
    tris: Vec<crate::stl::Triangle>,
    /// One colour per triangle: the picture in its own colours.
    colours: Vec<[u8; 3]>,
    report: crate::stl::Report,
    /// Why the model could not be built, if it could not.
    error: Option<String>,
    /// The settings and the picture the mesh was built from.
    mesh_key: u64,
    /// The camera and size the last image was drawn for.
    image_key: u64,
    tex: Option<egui::TextureHandle>,
    /// True while a drag turns the model: the picture is drawn small and quick,
    /// then once at full size when the hand lets go.
    dragging: bool,
    /// What the check said about the solid: closed, how much material, how big,
    /// and how many areas are too narrow to print.
    check: crate::meshcheck::Check,
}

impl EditorApp {
    fn new(cc: &eframe::CreationContext<'_>, input: Option<PathBuf>, panel_width: f32) -> Self {
        let mut app = EditorApp::blank(&cc.egui_ctx);
        app.panel_width = panel_width;
        // The sections the last start folded away stay folded, exactly like the
        // width of the column.
        let remembered = crate::window::load();
        app.closed_sections = remembered.closed_sections;
        app.recent = remembered.recent;
        app.seed_sections(&cc.egui_ctx);
        if let Some(path) = input {
            app.open_path(&path);
        }
        app.check_for_update(&cc.egui_ctx);
        app
    }

    /// The window with nothing open yet.
    ///
    /// Separate from `new` so a test can build the real window from a bare
    /// `egui::Context`: no display, no creation context, no update check.
    fn blank(ctx: &egui::Context) -> Self {
        apply_style(ctx, true);
        EditorApp {
            input: None,
            original: None,
            source: None,
            cfg: tuned_cfg(),
            trace_cfg: Config::default(),
            editor: None,
            ring_cache: crate::pipeline::RingCache::default(),
            svg: String::new(),
            geometry: Geometry::default(),
            view: ViewMode::Vector,
            compare: true,
            tool: Tool::Select,
            wheel_mode: WheelMode::Touching,
            multi_select: false,
            brush_label: None,
            selection: Vec::new(),
            seed: None,
            growth: Vec::new(),
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            fit_pending: true,
            raster_buf: Vec::new(),
            vector_buf: Vec::new(),
            vector_size: (0, 0),
            overlay_buf: Vec::new(),
            original_tex: None,
            raster_tex: None,
            vector_tex: None,
            overlay_tex: None,
            loading: None,
            shot_target: std::env::var_os("PNG2SVG_SHOT").map(PathBuf::from),
            shot_frames: 0,
            shot_done: false,
            marked: None,
            status: "Open a PNG, JPEG or BMP to begin.".to_string(),
            warn: None,
            upscale: 1,
            denoise: 0.0,
            fold_n: 5,
            show_help: false,
            show_about: false,
            window_title: String::new(),
            last_ms: 0,
            update: UpdateUi::default(),
            update_rx: None,
            started: std::time::Instant::now(),
            palette_path: None,
            project_path: None,
            saved_version: 0,
            autosave_at: std::time::Instant::now(),
            autosave_warned: false,
            restore_checked: false,
            restore_offer: None,
            quality: crate::quality::Report::default(),
            spot: None,
            spot_pending: false,
            wipe: 0.5,
            compare_side: false,
            batch: None,
            panel_width: crate::window::START_PANEL_WIDTH,
            closed_sections: Vec::new(),
            panel_epoch: 0,
            layers: Vec::new(),
            stl_thickness: crate::stl::DEFAULT_THICKNESS_MM,
            stl_width: crate::stl::DEFAULT_LONG_SIDE_MM,
            stl_height: crate::stl::DEFAULT_LONG_SIDE_MM,
            stl_keep: true,
            stl_back: crate::stl::BackSide::Flat,
            preview: None,
            auto: true,
            plan: None,
            stage: egui::Vec2::ZERO,
            recent: Vec::new(),
            toast: None,
            written: None,
            kept_version: 0,
            v_down: false,
            color_drag: None,
        }
    }

    // ------------------------------------------------------------- document ----

    /// Open whatever was dropped, pasted or picked: one picture or project goes
    /// into the window, a folder or several files into the Batch window.
    fn open_paths(&mut self, paths: &[PathBuf]) {
        match paths {
            [] => {}
            [one] if !one.is_dir() => self.open_path(one),
            _ => match crate::files::expand(paths, false) {
                Ok((files, _)) => self.open_batch(&files),
                Err(e) => self.fail(e),
            },
        }
    }

    fn open_path(&mut self, path: &Path) {
        if !path.is_file() {
            self.recent.retain(|p| p != path);
            self.fail(format!("{} is not there any more.", path.display()));
            return;
        }
        if !self.confirm_replace() {
            self.note("Nothing changed.");
            return;
        }
        if path.extension().map_or(false, |e| e.eq_ignore_ascii_case("pspj")) {
            self.open_project_file(path);
        } else {
            self.load(path);
        }
    }

    fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(crate::window::MAX_RECENT);
    }

    /// Open a file. Reading and tracing run on a worker thread: a big photo
    /// takes seconds, and the window must not stop answering while it does.
    fn load(&mut self, path: &Path) {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let auto = self.auto_active();
        self.start_build(name, Some(path.to_path_buf()), None, auto, None);
    }

    /// Take the picture or the files on the clipboard.
    fn paste(&mut self) {
        match crate::clipboard::read() {
            Some(crate::clipboard::Pasted::Files(paths)) => self.open_paths(&paths),
            Some(crate::clipboard::Pasted::Picture(image)) => {
                if self.confirm_replace() {
                    let auto = self.auto_active();
                    self.start_build("pasted picture".into(), None, Some(image), auto, None);
                }
            }
            None => self.note("There is no picture on the clipboard."),
        }
    }

    /// Read (unless the pixels are here already) and trace on a worker thread.
    fn start_build(
        &mut self,
        name: String,
        path: Option<PathBuf>,
        picture: Option<Image>,
        auto: bool,
        again: Option<String>,
    ) {
        let worker_path = path.clone();
        let worker_name = name.clone();
        let cfg = self.cfg.clone();
        let (upscale, denoise) = (self.upscale, self.denoise);
        let colors = self.cfg.colors.clamp(2, 254);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let picture = match (picture, worker_path) {
                (Some(picture), _) => Ok(picture),
                (None, Some(path)) => std::fs::read(&path)
                    .map_err(|e| format!("Cannot read {}: {}", path.display(), e))
                    .and_then(|bytes| {
                        crate::decode::decode_image(&bytes)
                            .map_err(|e| format!("Not a PNG, JPEG or BMP: {}", e))
                    }),
                (None, None) => Err("There is nothing to open.".to_string()),
            };
            let _ = tx.send(picture.map(|image| {
                build_document(&image, cfg, upscale, denoise, colors, Some(&worker_name), auto)
            }));
        });
        self.status = format!("Tracing {}\u{2026}", name);
        self.warn = None;
        self.loading = Some(Loading { name, path, again, rx });
    }

    /// Trace the open picture again with the settings of the window. A small
    /// one at once, so the sliders stay live; a big one on the worker thread.
    fn rebuild(&mut self, note: String) {
        let Some(image) = self.original.clone() else {
            return;
        };
        let factor = self.upscale.max(1) as usize;
        if image.width * image.height * factor * factor <= 1_600_000 {
            self.rebuild_from(&image);
            self.note(note);
        } else {
            self.start_build(self.document_name(), self.input.clone(), Some(image), false, Some(note));
        }
    }

    /// The Auto button: look at the picture and pick the settings for it.
    fn apply_auto(&mut self) {
        self.auto = true;
        self.plan = None;
        let Some(image) = self.original.clone() else {
            self.note("Auto is on: the next picture gets its own settings.");
            return;
        };
        if !self.confirm_rebuild("Auto") {
            self.note("Nothing changed.");
            return;
        }
        let name = self.document_name();
        self.start_build(name, self.input.clone(), Some(image), true, Some(String::new()));
    }

    /// Does the next picture get its settings picked? Yes, until somebody moved
    /// a slider or chose a preset.
    fn auto_active(&self) -> bool {
        let mut cfg = self.cfg.clone();
        cfg.upscale = self.upscale;
        cfg.denoise = self.denoise;
        self.auto && self.plan.map_or(true, |plan| plan.fits(&cfg))
    }

    /// What is open, for the title and the panel.
    fn document_name(&self) -> String {
        match self.input.as_ref().and_then(|p| p.file_name()) {
            Some(name) => name.to_string_lossy().into_owned(),
            None if self.editor.is_some() => "pasted picture".to_string(),
            None => String::new(),
        }
    }

    /// Pick up what the worker thread sent, once it is there.
    fn poll_load(&mut self, ctx: &egui::Context) {
        let Some(loading) = &self.loading else {
            return;
        };
        let polled = loading.rx.try_recv();
        if matches!(polled, Err(std::sync::mpsc::TryRecvError::Empty)) {
            // Come back for the answer without waiting for the mouse.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some(Loading { name, path, again, .. }) = self.loading.take() else {
            return;
        };
        match polled {
            Ok(Ok(built)) => {
                let picked = built.plan.map(|plan| plan.describe());
                let facts = format!("{} \u{00b7} {} x {}", name, built.original.width, built.original.height);
                self.apply_built(built);
                if let Some(note) = again.filter(|note| !note.is_empty()) {
                    self.note(note);
                    return;
                }
                if let Some(path) = &path {
                    self.remember(path);
                }
                if self.input != path {
                    self.written = None;
                    self.project_path = None;
                }
                self.input = path;
                self.fit_pending = true;
                self.spot = None;
                self.spot_pending = false;
                self.note(match picked {
                    Some(picked) => format!("{} \u{00b7} Auto: {}", facts, picked),
                    None => facts,
                });
            }
            Ok(Err(message)) => self.fail(message),
            Err(_) => self.fail("The trace stopped unexpectedly.".to_string()),
        }
    }

    /// Put a finished build into the window.
    fn apply_built(&mut self, built: Built) {
        self.original = Some(built.original);
        self.source = Some(built.source);
        self.cfg = built.cfg;
        self.denoise = self.cfg.denoise;
        self.upscale = self.cfg.upscale;
        self.auto = built.plan.is_some();
        self.plan = built.plan;
        self.trace_cfg = built.trace_cfg;
        self.editor = Some(built.editor);
        self.ring_cache = built.ring_cache;
        self.svg = built.svg;
        self.geometry = built.geometry;
        self.raster_buf = built.raster_buf;
        self.vector_buf = built.vector_buf;
        self.vector_size = built.vector_size;
        self.quality = built.quality;
        self.layers = built.layers;
        // A new picture starts at its own proportions, not at the square the
        // last one may have left behind.
        if let Some(img) = &self.original {
            let (w, h) = crate::stl::resolve_size(img.width, img.height, None, None);
            self.stl_width = w;
            self.stl_height = h;
        }
        self.original_tex = None;
        self.raster_tex = None;
        self.vector_tex = None;
        self.overlay_tex = None;
        self.selection.clear();
        self.seed = None;
        self.growth.clear();
        self.marked = None;
        // A fresh label map has no edits to lose yet, so nothing is unsaved and
        // the autosave stays quiet until the user changes something.
        self.saved_version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        self.kept_version = self.saved_version;
        self.last_ms = built.ms;
    }

    /// Full rebuild from source pixels: prepare -> quantise -> render.
    ///
    /// The settings come from `self.cfg`, which holds whatever the user has set
    /// in the window, so a re-trace never falls back to the values the image
    /// was opened with.
    fn rebuild_from(&mut self, image: &Image) {
        let title = self
            .input
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let colors = self.cfg.colors.clamp(2, 254);
        let built = build_document(
            image,
            self.cfg.clone(),
            self.upscale,
            self.denoise,
            colors,
            title.as_deref(),
            false,
        );
        self.apply_built(built);
    }

    fn requantize(&mut self, colors: usize) {
        let Some(source) = self.source.clone() else { return };
        let started = std::time::Instant::now();
        let q = crate::quantize::quantize(&source, &self.trace_cfg.qopts(colors));
        self.editor = Some(Editor::new(&q));
        self.cfg.colors = colors;
        self.selection.clear();
        self.seed = None;
        self.growth.clear();
        self.marked = None;
        self.render();
        // A fresh label map has no edits to lose yet, so nothing is unsaved and
        // the autosave stays quiet until the user changes something.
        self.saved_version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        self.kept_version = self.saved_version;
        self.last_ms = started.elapsed().as_millis();
    }

    /// Re-trace the label map into SVG, raster and vector preview.
    fn render(&mut self) {
        let Some(ed) = &self.editor else { return };
        let title = self
            .input
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());
        let t = std::time::Instant::now();
        let (svg, layers) = crate::pipeline::render_from_cached(
            &ed.labels,
            &ed.palette,
            ed.width,
            ed.height,
            &self.trace_cfg,
            title.as_deref(),
            ed.version(),
            &mut self.ring_cache,
        );
        crate::pipeline::timing("gui svg", t);
        let t = std::time::Instant::now();
        self.geometry = crate::pipeline::analyse(&layers, ed.width, ed.height);
        crate::pipeline::timing("gui analyse", t);
        self.svg = svg;
        let t = std::time::Instant::now();
        self.raster_buf = raster_from(ed);
        crate::pipeline::timing("gui raster", t);
        let vs = vector_scale(ed.width, ed.height);
        let t = std::time::Instant::now();
        self.vector_buf = rasterize_layers(&layers, ed.width, ed.height, vs);
        crate::pipeline::timing("gui vector", t);
        self.vector_size = (ed.width * vs, ed.height * vs);
        // Judge the result against the pixels it came from. Only what the SVG
        // paints counts, so a background the user removed on purpose is not an
        // error, and a palette change shows up as the difference it is.
        let t = std::time::Instant::now();
        self.quality = match &self.source {
            Some(src) => {
                crate::quality::compare(&src.pixels, &self.vector_buf, ed.width, ed.height, vs)
            }
            None => crate::quality::Report::default(),
        };
        crate::pipeline::timing("gui quality", t);
        self.layers = layers;
        self.raster_tex = None;
        self.vector_tex = None;
        self.overlay_tex = None;
    }

    fn fail(&mut self, message: String) {
        self.warn = Some(message.clone());
        self.status = message;
    }

    fn note(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.warn = None;
    }

    // ------------------------------------------------------------ selection ----

    fn select_at(&mut self, x: usize, y: usize, add: bool, toggle: bool) {
        let Some(ed) = &self.editor else { return };
        let Some(id) = ed.component_at(x, y) else {
            if !add && !toggle {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.overlay_tex = None;
            }
            return;
        };
        let label = ed.component(id).map(|c| c.label).unwrap_or(-1);

        if toggle {
            if let Some(pos) = self.selection.iter().position(|&c| c == id) {
                self.selection.remove(pos);
            } else {
                                let hits = self.circle_hits(label, x as f64 + 0.5, y as f64 + 0.5);
                        self.selection.extend(hits);
            }
        } else if add || self.multi_select {
            if !self.selection.contains(&id) {
                self.selection.push(id);
            }
        } else {
            self.selection.clear();
            self.selection.push(id);
        }
        if self.seed.is_none() {
            self.seed = Some(id);
        }
        self.marked = Some(label);
        self.growth.clear();
        self.selection.sort_unstable();
        self.selection.dedup();
        self.overlay_tex = None;
    }

    fn circle_hits(&mut self, label: i32, cx: f64, cy: f64) -> Vec<u32> {
        let Some(ed) = &self.editor else {
            return Vec::new();
        };
        let radius = (self.brush_radius() as f64).max(1.0);
        ed.components_with_label_in_circle(label, cx, cy, radius)
    }

    fn brush_radius(&self) -> u32 {
        12
    }

    fn grow(&mut self, rings: usize, shift: bool) {
        let Some(ed) = &self.editor else { return };
        if self.selection.is_empty() {
            return;
        }
        let mode = match (self.wheel_mode, shift) {
            (WheelMode::Fragments, false) | (WheelMode::Touching, true) => Expand::FragmentsOnly,
            _ => Expand::Touching,
        };
        if self.tool == Tool::EdgeFix {
            let focus = self.selection.iter().filter_map(|&c| ed.component(c)).last().map(|c| {
                (
                    (c.bbox.x0 + c.bbox.x1) as f64 / 2.0,
                    (c.bbox.y0 + c.bbox.y1) as f64 / 2.0,
                )
            });
            let next = ed.edge_fix_frontier(&self.selection, focus);
            if !next.is_empty() {
                for id in next {
                    if !self.selection.contains(&id) {
                        self.selection.push(id);
                    }
                }
                self.selection.sort_unstable();
                self.overlay_tex = None;
            }
            return;
        }
        let seed_area = self
            .seed
            .and_then(|c| ed.component(c))
            .map(|c| c.area)
            .unwrap_or(1);
        if rings > 0 {
            self.growth.push(self.selection.clone());
            let grown = ed.grow(&self.selection, rings, mode, seed_area);
            if grown.len() > self.selection.len() {
                self.selection = grown;
                self.overlay_tex = None;
            } else {
                self.growth.pop();
            }
        } else if let Some(prev) = self.growth.pop() {
            self.selection = prev;
            self.overlay_tex = None;
        }
    }

    fn seed_label(&self) -> Option<i32> {
        self.seed
            .and_then(|c| self.editor.as_ref().and_then(|e| e.component(c)))
            .map(|c| c.label)
    }

    // ---------------------------------------------------------------- edits ----

    /// Which colour "Merge" should turn the selection into.
    ///
    /// The marked palette colour wins. When the selection already carries it,
    /// merging would change nothing, so the colour the selection shares most
    /// border with is used instead - that is what "merge this into its
    /// surroundings" means to the person clicking the button.
    /// Add every area that sits completely inside the selection.
    ///
    /// A click grabs one field, but the specks inside it are their own
    /// components and stay behind. One press of *Select holes* takes them all,
    /// so a following *Merge selection* or *Remove area* acts on the whole
    /// field at once.
    fn select_holes(&mut self) {
        if self.selection.is_empty() {
            self.fail("Select an area first.".to_string());
            return;
        }
        let Some(ed) = &self.editor else { return };
        let holes = ed.holes_inside(&self.selection);
        let pixels: usize = holes
            .iter()
            .filter_map(|&c| ed.component(c))
            .map(|c| c.area)
            .sum();
        if holes.is_empty() {
            self.note("Nothing sits completely inside the selection.".to_string());
            return;
        }
        let count = holes.len();
        self.selection.extend(holes);
        self.selection.sort_unstable();
        self.selection.dedup();
        self.overlay_tex = None;
        self.note(format!(
            "Selected {} more area(s) inside the selection \u{00b7} {} pixels.",
            count, pixels
        ));
    }

    fn merge_target(&self, selection: &[u32]) -> Option<i32> {
        let explicit = self.marked.or_else(|| self.seed_label());
        let ed = self.editor.as_ref()?;
        let own: Vec<i32> = selection
            .iter()
            .filter_map(|&c| ed.component(c).map(|c| c.label))
            .collect();
        if let Some(target) = explicit {
            if own.iter().any(|&label| label != target) {
                return Some(target);
            }
        }
        let mut border: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
        for id in ed.grow(selection, 1, Expand::Touching, 0) {
            if selection.contains(&id) {
                continue;
            }
            if let Some(component) = ed.component(id) {
                *border.entry(component.label).or_insert(0) += component.area;
            }
        }
        let surrounding = border
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(label, _)| label);
        surrounding.or(explicit)
    }

    fn merge_selection(&mut self) {
        if self.selection.is_empty() {
            self.fail("Nothing is selected.".to_string());
            return;
        }
        let Some(target) = self.merge_target(&self.selection) else {
            self.fail(
                "Nothing to merge into: no other colour touches the selection. Use Remove area instead."
                    .to_string(),
            );
            return;
        };
        let same_colour = self.selection.iter().all(|&id| {
            self.editor
                .as_ref()
                .and_then(|e| e.component(id))
                .map(|c| c.label)
                == Some(target)
        });
        if same_colour {
            self.fail(
                "Nothing to merge into: no other colour touches the selection. Use Remove area instead."
                    .to_string(),
            );
            return;
        }
        let selection = self.selection.clone();
        let Some(ed) = &mut self.editor else { return };
        match ed.merge(&selection, target) {
            Ok(()) => {
                let hex = ed
                    .palette
                    .get(target as usize)
                    .map(|c| c.to_hex())
                    .unwrap_or_default();
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!("Merged the selection into {}.", hex));
            }
            Err(e) => self.fail(e),
        }
    }

    fn remove_selection(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        if self.selection.is_empty() {
            self.fail("Nothing is selected.".to_string());
            return;
        }
        let sel = self.selection.clone();
        match ed.remove_components(&sel) {
            Ok(0) => self.fail("Nothing to remove.".to_string()),
            Ok(n) => {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!("Removed {} pixels \u{2014} now transparent.", n));
            }
            Err(e) => self.fail(e),
        }
    }

    fn remove_colour(&mut self) {
        let Some(label) = self.marked.or_else(|| self.seed_label()) else {
            self.fail("Click a palette colour first.".to_string());
            return;
        };
        let Some(ed) = &mut self.editor else { return };
        match ed.remove_label(label) {
            Ok(0) => self.fail("This colour has no pixels left.".to_string()),
            Ok(n) => {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!("Removed {} pixels of that colour.", n));
            }
            Err(e) => self.fail(e),
        }
    }

    fn remove_background(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        let targets = ed.border_components();
        if targets.is_empty() {
            self.fail("No area touches the image edge.".to_string());
            return;
        }
        match ed.remove_components_named(&targets, "Remove background") {
            Ok(0) => self.fail("Nothing to remove.".to_string()),
            Ok(n) => {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!(
                    "Removed the background ({} pixels at the image edge).",
                    n
                ));
            }
            Err(e) => self.fail(e),
        }
    }

    fn fold(&mut self) {
        let n = self.fold_n;
        let Some(ed) = &mut self.editor else { return };
        let areas = ed.label_areas();
        let used = areas.iter().filter(|&&a| a > 0).count();
        if used <= n || n < 2 {
            self.fail("That is already the number of colours.".to_string());
            return;
        }
        let mut order: Vec<usize> = (0..areas.len()).filter(|&i| areas[i] > 0).collect();
        order.sort_unstable_by(|&a, &b| areas[b].cmp(&areas[a]).then(a.cmp(&b)));
        let mut kept = vec![false; areas.len()];
        for &i in &order[..n] {
            kept[i] = true;
        }
        match ed.fold_to(&kept) {
            Ok(()) => {
                self.selection.clear();
                self.seed = None;
                self.render();
                self.note(format!("Folded every smaller colour into the {} kept ones.", n));
            }
            Err(e) => self.fail(e),
        }
    }

    // --------------------------------------------------------------- presets ----


    /// Apply one of the documented flag bundles (docs/SETTINGS.md \u{00a7}1).
    ///
    /// A preset that only touches the curves keeps the label map, so the user's
    /// merges survive. One that changes the palette or the colour count has to
    /// quantise again, and that drops the merge history - the status line says
    /// which of the two happened.
    fn apply_preset(&mut self, kind: PresetKind) {
        if self.original.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        self.cfg.upscale = self.upscale;
        self.cfg.denoise = self.denoise;
        let saved = self.cfg.clone();
        let before = quantise_key(&self.cfg);
        self.cfg.apply_overlay(&kind.bundle(), Source::Preset);
        self.cfg.preset = Some(kind);
        if quantise_key(&self.cfg) == before && self.editor.is_some() {
            self.trace_cfg = crate::pipeline::scale_cfg(&self.cfg, self.upscale);
            self.render();
            self.note(format!(
                "Preset {} applied to the curves; the edits stay.",
                kind.name()
            ));
            return;
        }
        if !self.confirm_rebuild(&format!("Preset {}", kind.name())) {
            self.cfg = saved;
            self.note("Nothing changed.");
            return;
        }
        // The bundle may set the trace factor and the blur too.
        self.upscale = self.cfg.upscale;
        self.denoise = self.cfg.denoise;
        self.rebuild(format!("Preset {} applied.", kind.name()));
    }

    /// Fix the palette to the colours in a file, so nothing else can appear.
    fn load_palette(&mut self) {
        let Some(path) = crate::dialog::open_palette() else {
            return;
        };
        match crate::cli::read_palette_file(&path) {
            Ok(colours) => {
                if !self.confirm_rebuild("A new palette") {
                    self.note("Nothing changed.");
                    return;
                }
                self.cfg.palette = colours;
                self.palette_path = Some(path.clone());
                let n = self.cfg.palette.len();
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                if self.original.is_some() {
                    self.rebuild(format!(
                        "Palette fixed to {} colours from {}. Only those can appear now.",
                        n, name
                    ));
                } else {
                    self.note(format!("Palette fixed to {} colours from {}.", n, name));
                }
            }
            Err(e) => self.fail(e),
        }
    }

    /// Drop the fixed palette; the colours come from the image again.
    fn clear_palette(&mut self) {
        if self.cfg.palette.is_empty() {
            return;
        }
        if !self.confirm_rebuild("Freeing the palette") {
            self.note("Nothing changed.");
            return;
        }
        self.cfg.palette.clear();
        self.palette_path = None;
        self.rebuild("Palette freed: the colours come from the image again.".to_string());
    }

    fn undo(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        match ed.undo() {
            Some(name) => {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!("Undone: {}.", name));
            }
            None => self.note("Nothing to undo."),
        }
    }

    fn redo(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        match ed.redo() {
            Some(name) => {
                self.selection.clear();
                self.seed = None;
                self.growth.clear();
                self.render();
                self.note(format!("Redone: {}.", name));
            }
            None => self.note("Nothing to redo."),
        }
    }

    /// How many edits a rebuild would throw away.
    fn edits_at_risk(&self) -> usize {
        self.editor.as_ref().map(|e| e.steps()).unwrap_or(0)
    }

    /// Ask before an action that starts the label map over.
    ///
    /// Returns true when it may go ahead: there is nothing to lose, or the user
    /// said yes. The question names the action, because "are you sure?" without
    /// a subject is how people lose work.
    fn confirm_rebuild(&mut self, action: &str) -> bool {
        let steps = self.edits_at_risk();
        if steps == 0 {
            return true;
        }
        let text = format!(
            "{} starts the label map over.\n\n{} edit{} would be lost, and Undo cannot bring {} back after this.\n\nGo on?",
            action,
            steps,
            if steps == 1 { "" } else { "s" },
            if steps == 1 { "it" } else { "them" }
        );
        crate::dialog::confirm("png2svg", &text)
    }

    /// Ask before another picture takes the place of one with edits. A session
    /// kept in a project file has nothing to lose.
    fn confirm_replace(&mut self) -> bool {
        let steps = self.edits_at_risk();
        let version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        steps == 0
            || version == self.kept_version
            || crate::dialog::confirm(
                "png2svg",
                &format!(
                    "{} has {} edit{} that are in no project file.\n\nOpen another one and drop them?",
                    self.document_name(),
                    steps,
                    if steps == 1 { "" } else { "s" },
                ),
            )
    }

    // -------------------------------------------------------------- projects ----

    /// The current session as a file. `None` when there is nothing to save.
    fn collect_project(&self) -> Option<crate::project::Project> {
        let ed = self.editor.as_ref()?;
        Some(crate::project::Project {
            input: self.input.clone(),
            width: ed.width,
            height: ed.height,
            palette: ed.palette.clone(),
            labels: ed.labels.clone(),
            cfg: self.cfg.clone(),
            upscale: self.upscale,
            denoise: self.denoise,
        })
    }

    /// Save on purpose, to a path the user picks.
    fn save_project_as(&mut self) {
        let Some(project) = self.collect_project() else {
            self.fail("Open an image first.".to_string());
            return;
        };
        let default = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| format!("{}.pspj", s.to_string_lossy()))
            .unwrap_or_else(|| "session.pspj".to_string());
        let Some(path) = crate::dialog::save_project(&default) else {
            return;
        };
        match project.save(&path) {
            Ok(()) => {
                self.project_path = Some(path.clone());
                self.saved_version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
                self.kept_version = self.saved_version;
                self.remember(&path);
                // The copy on disk is no longer needed: the real one exists.
                crate::project::drop_autosave();
                self.note(format!("Saved {}.", path.display()));
            }
            Err(e) => self.fail(e),
        }
    }

    /// Pick a saved session and continue with it.
    fn open_project(&mut self) {
        if let Some(path) = crate::dialog::open_project() {
            self.open_path(&path);
        }
    }

    fn open_project_file(&mut self, path: &Path) {
        match crate::project::Project::load(path) {
            Ok(project) => {
                self.apply_project(project);
                self.project_path = Some(path.to_path_buf());
                self.remember(path);
                self.note(format!("Opened {}.", path.display()));
            }
            Err(e) => self.fail(e),
        }
    }

    /// Put a loaded session back into the window.
    fn apply_project(&mut self, project: crate::project::Project) {
        self.input = project.input.clone();
        self.original = project
            .input
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| crate::decode::decode_image(&bytes).ok());
        let mut cfg = project.cfg.clone();
        cfg.upscale = project.upscale;
        cfg.denoise = project.denoise;
        self.cfg = cfg;
        self.upscale = project.upscale;
        self.denoise = project.denoise;
        self.palette_path = None;
        // The pixels are prepared again the way a rebuild does it, so the
        // colour slider still works; the label map itself comes from the file.
        if let Some(image) = self.original.clone() {
            let (source, prepared) = crate::pipeline::prepare(&image, &self.cfg);
            self.source = Some(source);
            self.trace_cfg = prepared;
        } else {
            self.source = None;
            self.trace_cfg = crate::pipeline::scale_cfg(&self.cfg, self.upscale);
        }
        let q = crate::quantize::Quantized {
            palette: project.palette.clone(),
            labels: project.labels.clone(),
            width: project.width,
            height: project.height,
        };
        self.editor = Some(Editor::new(&q));
        self.selection.clear();
        self.seed = None;
        self.growth.clear();
        self.marked = None;
        self.fit_pending = true;
        self.ring_cache.clear();
        self.original_tex = None;
        // The settings belong to this session; nothing is picked over them.
        self.auto = false;
        self.plan = None;
        self.written = None;
        self.render();
        self.saved_version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        self.kept_version = self.saved_version;
        self.status = match &self.input {
            Some(path) => format!(
                "{} \u{00b7} session restored",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            None => "Session restored.".to_string(),
        };
    }

    /// Ask once about a session that was left behind, then get out of the way.
    fn check_restore(&mut self) {
        self.restore_checked = true;
        let path = crate::project::autosave_path();
        if !path.exists() {
            return;
        }
        let age = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
            .map(|d| {
                let mins = d.as_secs() / 60;
                if mins < 1 {
                    "a minute ago".to_string()
                } else if mins < 60 {
                    format!("{} minutes ago", mins)
                } else {
                    format!("{} hours ago", mins / 60)
                }
            })
            .unwrap_or_else(|| "earlier".to_string());
        self.restore_offer = Some((path, age));
    }

    /// Take the offer: open the copy the last close left behind.
    fn restore_session(&mut self, path: &Path) {
        match crate::project::Project::load(path) {
            Ok(project) => {
                self.apply_project(project);
                // Only the autosave knows these edits, so they are still at risk.
                self.kept_version = u64::MAX;
                self.note("Restored the last session.");
            }
            Err(e) => self.fail(e),
        }
    }

    /// Say no to the offer, and drop the copy so the next start is asked once.
    fn discard_session(&mut self) {
        crate::project::drop_autosave();
        self.note("The old session was dropped.");
    }

    /// Write the folded sections into the window state of egui, before the first
    /// frame draws them: a section with no state yet would open by itself.
    fn seed_sections(&self, ctx: &egui::Context) {
        for title in SECTION_TITLES {
            let open = !self.closed_sections.iter().any(|name| name == title);
            ctx.data_mut(|d| d.insert_temp(section_id(title), open));
        }
    }

    /// The sections folded away right now. A section that was never drawn since
    /// the start keeps what the last run remembered.
    fn folded_now(&mut self, ctx: &egui::Context) -> Vec<String> {
        for title in SECTION_TITLES {
            match ctx.data(|d| d.get_temp::<bool>(section_id(title))) {
                Some(false) => {
                    if !self.closed_sections.iter().any(|name| name == title) {
                        self.closed_sections.push(title.to_string());
                    }
                }
                Some(true) => self.closed_sections.retain(|name| name != title),
                None => {}
            }
        }
        self.closed_sections.clone()
    }

    /// Keep the shape of the window for the next start.
    fn save_window(&mut self, ctx: &egui::Context) {
        let (inner, outer, maximized) = ctx.input(|i| {
            let v = i.viewport();
            (v.inner_rect, v.outer_rect, v.maximized)
        });
        let mut state = window_state(inner, outer, maximized, crate::window::load());
        state.panel_width = self.panel_width;
        state.closed_sections = self.folded_now(ctx);
        state.recent = self.recent.clone();
        crate::window::save(&state);
    }

    /// The offer to restore, as one small panel inside the window.
    fn restore_banner(&mut self, ctx: &egui::Context) {
        let Some((path, age)) = self.restore_offer.clone() else {
            return;
        };
        let mut answer = None;
        let style = ctx.style();
        egui::Area::new(egui::Id::new("restore-offer"))
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 90.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(&style).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(format!("A session from {} was left open. Restore it?", age));
                        if ui.button("Restore").clicked() {
                            answer = Some(true);
                        }
                        if ui.button("Discard").clicked() {
                            answer = Some(false);
                        }
                    });
                });
            });
        match answer {
            Some(true) => {
                self.restore_session(&path);
                self.restore_offer = None;
            }
            Some(false) => {
                self.discard_session();
                self.restore_offer = None;
            }
            None => {}
        }
    }

    /// Keep a copy on disk while the user works, at most every few seconds.
    fn autosave_tick(&mut self) {
        if self.editor.is_none() {
            return;
        }
        let version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        if version == self.saved_version {
            return;
        }
        if self.autosave_at.elapsed() < std::time::Duration::from_secs(4) {
            return;
        }
        self.autosave_at = std::time::Instant::now();
        let Some(project) = self.collect_project() else {
            return;
        };
        match crate::project::save_autosave(&project) {
            Ok(_) => {
                self.saved_version = version;
                self.autosave_warned = false;
            }
            Err(e) => {
                if !self.autosave_warned {
                    self.autosave_warned = true;
                    self.fail(format!("Autosave failed: {}", e));
                }
            }
        }
    }

    fn export(&mut self) {
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        let name = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| format!("{}.svg", s.to_string_lossy()))
            .unwrap_or_else(|| "vector.svg".to_string());
        let Some(path) = crate::dialog::save_svg(&name) else {
            return;
        };
        self.write_svg(path);
    }

    fn write_svg(&mut self, path: PathBuf) {
        match std::fs::write(&path, self.svg.as_bytes()) {
            Ok(()) => {
                self.note(format!("Wrote {}", path.display()));
                self.written = Some(path.clone());
                self.toast = Some((path, std::time::Instant::now()));
            }
            Err(e) => self.fail(format!("Cannot write {}: {}", path.display(), e)),
        }
    }

    /// One press: the SVG next to its picture. A pasted picture has no place of
    /// its own, so that one asks.
    fn quick_export(&mut self) {
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        let Some(path) = self.input.as_ref().map(|p| p.with_extension("svg")) else {
            self.export();
            return;
        };
        // An SVG this session did not write may be somebody's work.
        if path.exists()
            && self.written.as_ref() != Some(&path)
            && !crate::dialog::confirm(
                "png2svg",
                &format!(
                    "{} exists already.\n\nReplace it?",
                    path.file_name().unwrap_or_default().to_string_lossy()
                ),
            )
        {
            self.note("Nothing written. Ctrl+E picks another place.");
            return;
        }
        self.write_svg(path);
    }

    fn copy_svg(&mut self, ctx: &egui::Context) {
        if self.editor.is_none() {
            self.fail("Open an image first.".to_string());
            return;
        }
        ctx.copy_text(self.svg.clone());
        self.note(format!(
            "The SVG is on the clipboard ({} KB of text).",
            self.svg.len().div_ceil(1024)
        ));
    }

    /// The file just written, with the way to it.
    fn toast_window(&mut self, ctx: &egui::Context) {
        const SHOWN: std::time::Duration = std::time::Duration::from_secs(8);
        let Some((path, since)) = self.toast.clone() else {
            return;
        };
        let Some(left) = SHOWN.checked_sub(since.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        let mut done = false;
        let style = ctx.style();
        egui::Area::new(egui::Id::new("written"))
            .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -44.0))
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(&style).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        ui.label(egui::RichText::new(format!("{name} is written")).color(TEXT))
                            .on_hover_text(path.display().to_string());
                        if ui.button("Show in folder").clicked() {
                            crate::dialog::reveal(&path);
                            done = true;
                        }
                        done |= ui.button("Close").clicked();
                    });
                });
            });
        if done {
            self.toast = None;
        }
    }

    /// Covers the stage while a picture is traced.
    fn loading_window(&mut self, ctx: &egui::Context) {
        let Some(loading) = &self.loading else {
            return;
        };
        let style = ctx.style();
        egui::Area::new(egui::Id::new("loading"))
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::popup(&style)
                    .inner_margin(egui::Margin::same(16.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(20.0).color(ACCENT));
                            ui.label(
                                egui::RichText::new(format!("Tracing {}\u{2026}", loading.name))
                                    .color(TEXT),
                            );
                            if loading.again.is_none() {
                                ui.label(egui::RichText::new("Esc cancels").size(11.0).color(FAINT));
                            }
                        });
                    });
            });
    }

    /// While files hang over the window: say that this is the place, and what
    /// will happen with them.
    fn drop_hint(&self, ctx: &egui::Context) {
        let hovering = ctx.input(|i| i.raw.hovered_files.len());
        if hovering == 0 {
            return;
        }
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("drop-hint"),
        ));
        let screen = ctx.screen_rect();
        painter.rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
        painter.rect_stroke(screen.shrink(14.0), 14.0, egui::Stroke::new(2.0f32, ACCENT));
        painter.text(
            screen.center(),
            egui::Align2::CENTER_CENTER,
            match hovering {
                1 => "Drop to open".to_string(),
                n => format!("Drop to convert {n} pictures"),
            },
            egui::FontId::proportional(22.0),
            TEXT,
        );
    }

    // ---------------------------------------------------------------- batch ----

    /// The settings a run uses: what the sliders show, with the trace factor
    /// and the blur, and the same blur floor `rebuild_from` applies.
    fn current_cfg(&self) -> Config {
        let mut cfg = self.cfg.clone();
        cfg.upscale = self.upscale;
        cfg.denoise = self.denoise;
        if cfg.upscale >= 2 {
            let floor = 0.4 * cfg.upscale as f64;
            if cfg.denoise < floor {
                cfg.denoise = floor;
            }
        }
        // With Auto on, every picture of the run gets its own settings.
        cfg.auto = self.auto_active();
        cfg
    }

    /// Pick the pictures and show the run window for them. Nothing is converted
    /// until the user presses Start.
    fn pick_batch_files(&mut self) {
        let picked = crate::dialog::open_images();
        if !picked.is_empty() {
            self.open_batch(&picked);
        }
    }

    fn open_batch(&mut self, picked: &[PathBuf]) {
        let jobs = crate::batch::jobs_for(picked);
        if jobs.is_empty() {
            self.fail("That was not a PNG, JPEG or BMP.".to_string());
            return;
        }
        // One folder name when every picture comes from the same place, so the
        // first line of the window says something useful.
        let parent = jobs[0].input.parent().map(|p| p.to_path_buf());
        let folder = match &parent {
            Some(p) if jobs.iter().all(|j| j.input.parent() == Some(p.as_path())) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string()),
            _ => "several folders".to_string(),
        };
        let n = jobs.len();
        self.batch = Some(BatchUi {
            folder,
            jobs,
            // Past the end: nothing runs before Start is pressed.
            next: n,
            results: Vec::new(),
            skipped: 0,
            overwrite: false,
            started: std::time::Instant::now(),
            rx: None,
            finished: true,
        });
        self.note(format!(
            "{} picture(s) picked. Press Start in the Batch window.",
            n
        ));
    }

    /// Keep the open batch going: one picture at a time, on a worker thread, so
    /// the window answers while a big photo is traced.
    fn batch_tick(&mut self, ctx: &egui::Context) {
        if self.batch.is_none() {
            return;
        }
        let cfg = self.current_cfg();
        let mut just_finished = false;
        if let Some(b) = self.batch.as_mut() {
            if let Some(rx) = &b.rx {
                match rx.try_recv() {
                    Ok(done) => b.results.push(done),
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        ctx.request_repaint_after(std::time::Duration::from_millis(40));
                        return;
                    }
                    Err(_) => {
                        let job = &b.jobs[b.next - 1];
                        b.results.push(crate::batch::Done {
                            input: job.input.clone(),
                            output: job.output.clone(),
                            error: Some("The trace stopped unexpectedly.".to_string()),
                            ms: 0,
                            bytes: 0,
                        });
                    }
                }
                b.rx = None;
            }
            if b.next < b.jobs.len() {
                let job = b.jobs[b.next].clone();
                b.next += 1;
                if !b.overwrite && job.output.exists() {
                    // Never overwrite a file the user did not agree to lose.
                    b.skipped += 1;
                } else {
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let _ = tx.send(crate::batch::run_one(&job, &cfg));
                    });
                    b.rx = Some(rx);
                }
                ctx.request_repaint();
            } else if !b.finished {
                b.finished = true;
                just_finished = true;
            }
        }
        if just_finished {
            if let Some(b) = self.batch.as_ref() {
                let written = b.results.iter().filter(|r| r.ok()).count();
                let failed = b.results.len() - written;
                let text = format!(
                    "Batch finished: {} written, {} failed, {} skipped \u{00b7} {} ms.",
                    written,
                    failed,
                    b.skipped,
                    b.started.elapsed().as_millis()
                );
                if failed > 0 {
                    self.fail(text);
                } else {
                    self.note(text);
                }
            }
        }
    }

    fn batch_window(&mut self, ctx: &egui::Context) {
        let Some(b) = self.batch.as_ref() else { return };
        let mut open = true;
        let mut start = false;
        let mut overwrite = b.overwrite;
        let total = b.jobs.len();
        let done = b.results.len() + b.skipped;
        let running = b.next < total || b.rx.is_some();
        let auto = self.auto_active();
        let mut show = None;
        let folder = b.folder.clone();
        let screen = ctx.screen_rect();
        egui::Window::new("Batch")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .default_pos(egui::pos2(
                (screen.width() - 540.0) / 2.0,
                (screen.height() - 420.0) / 2.0,
            ))
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(folder.clone()).size(12.0).color(TEXT),
                );
                ui.label(
                    egui::RichText::new(format!(
                        "{} picture(s) \u{00b7} each SVG is written next to its image \u{00b7} {}",
                        total,
                        if auto {
                            "Auto picks the settings per picture"
                        } else {
                            "with the settings of the window"
                        }
                    ))
                    .size(11.0)
                    .color(DIM),
                );
                ui.add_space(8.0);
                ui.add_enabled_ui(!running, |ui| {
                    ui.checkbox(&mut overwrite, "Replace SVG files that already exist")
                        .on_hover_text(
                            "Off: a picture with an SVG is skipped, so nothing is lost by accident",
                        );
                });
                ui.add_space(6.0);
                let share = if total == 0 {
                    0.0
                } else {
                    done as f32 / total as f32
                };
                ui.add(
                    egui::ProgressBar::new(share)
                        .desired_width(ui.available_width())
                        .text(format!("{} / {}", done, total)),
                );
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(!running && total > 0, egui::Button::new("Start"))
                        .on_hover_text("Convert every picture of the list")
                        .clicked()
                    {
                        start = true;
                    }
                    if running {
                        let name = b
                            .jobs
                            .get(b.next.saturating_sub(1))
                            .and_then(|j| j.input.file_name())
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        ui.label(egui::RichText::new(name).size(11.0).color(DIM));
                    } else if let Some(r) = b.results.iter().find(|r| r.ok()) {
                        if ui.button("Show in folder").clicked() {
                            show = Some(r.output.clone());
                        }
                    }
                });
                if !b.results.is_empty() {
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical()
                        .max_height(240.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Newest first: the file that just finished is the
                            // one the user is looking for.
                            for r in b.results.iter().rev() {
                                let name = r
                                    .input
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let written = r.output.display().to_string();
                                match &r.error {
                                    None => {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} \u{00b7} {} ms \u{00b7} {} B",
                                                name, r.ms, r.bytes
                                            ))
                                            .size(11.0)
                                            .color(DIM),
                                        )
                                        .on_hover_text(written);
                                    }
                                    Some(e) => {
                                        ui.label(
                                            egui::RichText::new(format!("{} \u{00b7} {}", name, e))
                                                .size(11.0)
                                                .color(DANGER),
                                        )
                                        .on_hover_text(written);
                                    }
                                }
                            }
                        });
                }
            });
        if let Some(path) = show {
            crate::dialog::reveal(&path);
        }
        if let Some(b) = self.batch.as_mut() {
            b.overwrite = overwrite;
        }
        if start {
            if let Some(b) = self.batch.as_mut() {
                b.next = 0;
                b.results.clear();
                b.skipped = 0;
                b.started = std::time::Instant::now();
                b.finished = false;
            }
        }
        if !open {
            self.batch = None;
        }
    }

    // --------------------------------------------------------------- update ----

    /// Ask GitHub for a newer release in the background, so the window never
    /// waits for the network.
    fn check_for_update(&mut self, ctx: &egui::Context) {
        if self.update_rx.is_some() || std::env::var_os("PNG2SVG_NO_UPDATE").is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let found = crate::update::check();
            let _ = tx.send(UpdateEvent::Checked(found));
            ctx.request_repaint();
        });
    }

    /// The Help-menu entry. It answers in the status line, because the banner
    /// stays away when there is nothing newer.
    fn check_for_update_now(&mut self, ctx: &egui::Context) {
        if let Some(release) = self.update.release.clone() {
            self.update.hidden = false;
            self.note(format!(
                "Version {} is available. The box in the corner installs it.",
                release.version
            ));
            return;
        }
        if self.update_rx.is_some() {
            self.note("Already asking GitHub for a newer version.");
            return;
        }
        if std::env::var_os("PNG2SVG_NO_UPDATE").is_some() {
            self.note(format!(
                "Update checks are off (PNG2SVG_NO_UPDATE). This is version {}.",
                crate::cli::VERSION
            ));
            return;
        }
        self.update.asked = true;
        self.note("Asking GitHub for a newer version\u{2026}");
        self.check_for_update(ctx);
    }

    fn poll_update(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        let mut finished = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        finished = true;
                        break;
                    }
                }
            }
        } else {
            return;
        }
        // Dropping the finished channel is what lets the Help menu ask again
        // later in the same run.
        if finished {
            self.update_rx = None;
        }
        let mut any = false;
        for event in events {
            any = true;
            match event {
                UpdateEvent::Checked(Some(release)) => {
                    let asked = self.update.asked;
                    self.update.asked = false;
                    self.update.hidden = false;
                    self.update.release = Some(release.clone());
                    if asked {
                        self.note(format!("Version {} is available.", release.version));
                    }
                }
                UpdateEvent::Checked(None) => {
                    if self.update.asked {
                        self.update.asked = false;
                        self.note(format!(
                            "You have the newest version ({}).",
                            crate::cli::VERSION
                        ));
                    }
                }
                // The downloaded copy waits for this process to end before it
                // swaps the file, so leaving now is part of the install.
                UpdateEvent::Installed(Ok(())) => std::process::exit(0),
                UpdateEvent::Installed(Err(message)) => {
                    self.update.busy = false;
                    self.update.error = Some(message);
                }
            }
        }
        if any {
            ctx.request_repaint();
        }
    }

    /// Download the new version and hand the swap to it. Nothing is replaced
    /// from here: the downloaded copy does that after this window closes.
    fn install_update(&mut self, ctx: &egui::Context) {
        let Some(release) = self.update.release.clone() else {
            return;
        };
        if self.update.busy {
            return;
        }
        self.update.busy = true;
        self.update.error = None;
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        let current = std::env::current_exe().ok();
        let reopen = self.input.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = match current {
                Some(current) => {
                    crate::update::install_and_restart(&release, &current, reopen.as_deref())
                }
                None => Err("cannot find this program's own file".to_string()),
            };
            let _ = tx.send(UpdateEvent::Installed(result));
            ctx.request_repaint();
        });
    }

    /// The notification in the top-left corner of the window.
    fn update_banner(&mut self, ctx: &egui::Context) {
        if self.update.release.is_none() || self.update.hidden {
            return;
        }
        let version = self
            .update
            .release
            .as_ref()
            .map(|r| r.version.clone())
            .unwrap_or_default();
        let busy = self.update.busy;
        let error = self.update.error.clone();

        let mut install = false;
        let mut later = false;
        egui::Area::new(egui::Id::new("update-banner"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(72.0, 64.0))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(CARD)
                    .stroke(egui::Stroke::new(1.0f32, ACCENT))
                    .rounding(10.0f32)
                    .inner_margin(egui::Margin::symmetric(14.0, 12.0))
                    .show(ui, |ui| {
                        ui.set_max_width(340.0);
                        ui.label(
                            egui::RichText::new("Update available")
                                .size(14.0)
                                .strong()
                                .color(TEXT),
                        );
                        ui.add_space(4.0);
                        if let Some(message) = &error {
                            ui.label(egui::RichText::new(message).size(11.5).color(DANGER));
                        } else if busy {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new("Installing the new version…")
                                        .size(11.5)
                                        .color(DIM),
                                );
                            });
                            return;
                        } else {
                            ui.label(
                                egui::RichText::new(format!(
                                    "png2svg {} is ready. Your image and settings stay as they are.",
                                    version
                                ))
                                .size(11.5)
                                .color(DIM),
                            );
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let label = if error.is_some() {
                                "Try again"
                            } else {
                                "Install now"
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(label).strong().color(egui::Color32::WHITE),
                                    )
                                    .fill(ACCENT)
                                    .rounding(6.0),
                                )
                                .clicked()
                            {
                                install = true;
                            }
                            if ui.button("Later").clicked() {
                                later = true;
                            }
                        });
                    });
            });

        if install {
            self.install_update(ctx);
        }
        if later {
            self.update.hidden = true;
        }
    }

    /// What Undo and Redo would do right now: the names of the steps.
    fn undo_state(&self) -> (Option<&'static str>, Option<&'static str>) {
        match &self.editor {
            Some(e) => (e.undo_name(), e.redo_name()),
            None => (None, None),
        }
    }

    // ---------------------------------------------------------------- layout ----

    fn top_bar(&mut self, ctx: &egui::Context) {
        // A narrow window drops the parts that live in a menu or have a key.
        let compact = ctx.screen_rect().width() < 1180.0;
        egui::TopBottomPanel::top("top")
            .exact_height(48.0)
            .frame(
                egui::Frame::none().fill(PANEL).inner_margin(egui::Margin {
                    left: 8.0,
                    right: 10.0,
                    top: 0.0,
                    bottom: 0.0,
                }),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // The mark anchors the bar, the way an app icon does in a
                    // picture editor's title row.
                    let (mark, _) =
                        ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::hover());
                    ui.painter().rect_filled(mark, 7.0, ACCENT);
                    draw_tool_icon(ui.painter(), mark, Icon::Edge, egui::Color32::WHITE);
                    ui.add_space(8.0);
                    ui.scope(|ui| {
                        flat_menu_style(ui);
                        self.menu_bar(ui);
                    });
                    ui.add_space(12.0);

                    // What is open, in one line: the name first, the facts small.
                    let name = Some(self.document_name()).filter(|n| !n.is_empty());
                    match name {
                        Some(name) => {
                            let mut job = egui::text::LayoutJob::default();
                            job.append(
                                &name,
                                0.0,
                                egui::TextFormat {
                                    font_id: egui::FontId::proportional(13.5),
                                    color: TEXT,
                                    ..Default::default()
                                },
                            );
                            // A long name gets a capped share of the bar, so the
                            // view modes and the export group keep their room.
                            let reserve = if compact { 430.0 } else { 800.0 };
                            let room = (ui.available_width() - reserve).max(90.0);
                            // The facts are shown whole or not at all: half a
                            // number is worse than none, and the panel has them.
                            let bare = job.clone();
                            if let Some(img) = &self.original {
                                job.append(
                                    &format!(
                                        "     {} x {}     {} colours",
                                        img.width,
                                        img.height,
                                        self.used_colours()
                                    ),
                                    0.0,
                                    egui::TextFormat {
                                        font_id: egui::FontId::proportional(11.5),
                                        color: FAINT,
                                        ..Default::default()
                                    },
                                );
                            }
                            let width = |job: &egui::text::LayoutJob| {
                                ui.fonts(|f| f.layout_job(job.clone())).size().x
                            };
                            if width(&job) > room {
                                job = bare;
                            }
                            let natural = width(&job);
                            ui.allocate_ui_with_layout(
                                egui::vec2(natural.min(room), 22.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(job).selectable(false).truncate(true),
                                    );
                                },
                            );
                        }
                        None => {
                            ui.label(egui::RichText::new("No picture open").size(13.0).color(FAINT));
                        }
                    }

                    if !compact {
                        ui.add_space(16.0);
                        let current = match self.view {
                            ViewMode::Raster => 0,
                            ViewMode::Overlay => 1,
                            ViewMode::Vector => 2,
                        };
                        if let Some(pick) = segmented(
                            ui,
                            &[
                                ("Raster", "The quantised pixels: what the tracer sees"),
                                ("Overlay", "The result over the picture, one colour per area"),
                                ("Vector", "Only the SVG, drawn from its curves"),
                            ],
                            current,
                        ) {
                            self.view = match pick {
                                0 => ViewMode::Raster,
                                1 => ViewMode::Overlay,
                                _ => ViewMode::Vector,
                            };
                        }
                        ui.add_space(6.0);
                        let compare = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Compare").size(12.0).color(
                                        if self.compare {
                                            egui::Color32::WHITE
                                        } else {
                                            DIM
                                        },
                                    ),
                                )
                                .fill(if self.compare { ACCENT_DIM } else { CARD })
                                .rounding(RADIUS)
                                .min_size(egui::vec2(0.0, 24.0)),
                            )
                            .on_hover_text(
                                "Original and result over one picture, with a seam you can drag (C)",
                            );
                        if compare.clicked() {
                            self.compare = !self.compare;
                            self.fit_pending = true;
                        }
                        if self.compare
                            && ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("Split").size(12.0).color(
                                            if self.compare_side { TEXT } else { FAINT },
                                        ),
                                    )
                                    .fill(egui::Color32::TRANSPARENT),
                                )
                                .on_hover_text("Two panes side by side instead of one seam")
                                .clicked()
                        {
                            self.compare_side = !self.compare_side;
                            self.fit_pending = true;
                        }
                    } else {
                        egui::ComboBox::from_id_source("view-mode")
                            .selected_text(self.view.label())
                            .width(96.0)
                            .show_ui(ui, |ui| {
                                for mode in [ViewMode::Raster, ViewMode::Overlay, ViewMode::Vector]
                                {
                                    ui.selectable_value(&mut self.view, mode, mode.label());
                                }
                            });
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // The one action that ends the job sits on the far right.
                        let open = self.editor.is_some();
                        if ui
                            .add_enabled(
                                open,
                                egui::Button::new(
                                    egui::RichText::new(if compact {
                                        "Export"
                                    } else {
                                        "Export SVG"
                                    })
                                    .strong()
                                    .color(egui::Color32::WHITE),
                                )
                                .fill(if open {
                                    ACCENT
                                } else {
                                    ACCENT.gamma_multiply(0.35)
                                })
                                .rounding(RADIUS)
                                .min_size(egui::vec2(0.0, 28.0)),
                            )
                            .on_hover_text("Write the SVG next to the picture (Ctrl+S)")
                            .clicked()
                        {
                            self.quick_export();
                        }
                        if !compact
                            && ui
                                .add_enabled(
                                    open,
                                    egui::Button::new(
                                        egui::RichText::new("Save as\u{2026}")
                                            .size(12.5)
                                            .color(if open { DIM } else { FAINT }),
                                    )
                                    .fill(egui::Color32::TRANSPARENT),
                                )
                                .on_hover_text("Choose where the SVG goes (Ctrl+E)")
                                .clicked()
                        {
                            self.export();
                        }
                        ui.add_space(4.0);
                        // Zoom as one control, the way a picture editor shows it.
                        egui::Frame::none()
                            .fill(CARD)
                            .rounding(RADIUS)
                            .inner_margin(egui::Margin::same(2.0))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = egui::vec2(2.0, 0.0);
                                ui.horizontal(|ui| {
                                    let fit = !compact
                                        && ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("Fit")
                                                        .size(12.0)
                                                        .color(DIM),
                                                )
                                                .fill(egui::Color32::TRANSPARENT)
                                                .min_size(egui::vec2(34.0, 24.0)),
                                            )
                                            .on_hover_text("Fit to window (0)")
                                            .clicked();
                                    if fit {
                                        self.fit_pending = true;
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(egui::RichText::new("+").size(13.0))
                                                .fill(egui::Color32::TRANSPARENT)
                                                .min_size(egui::vec2(24.0, 24.0)),
                                        )
                                        .on_hover_text("Zoom in (+)")
                                        .clicked()
                                    {
                                        self.zoom_to(self.zoom * 1.25);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new(format!(
                                                    "{:.0}%",
                                                    self.percent()
                                                ))
                                                .size(12.0)
                                                .color(TEXT),
                                            )
                                            .fill(egui::Color32::TRANSPARENT)
                                            .min_size(egui::vec2(48.0, 24.0)),
                                        )
                                        .on_hover_text("Click for 100%")
                                        .clicked()
                                    {
                                        self.actual_size();
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("\u{2212}").size(13.0),
                                            )
                                            .fill(egui::Color32::TRANSPARENT)
                                            .min_size(egui::vec2(24.0, 24.0)),
                                        )
                                        .on_hover_text("Zoom out (\u{2212})")
                                        .clicked()
                                    {
                                        self.zoom_to(self.zoom / 1.25);
                                    }
                                });
                            });
                        ui.add_space(6.0);
                        ui.separator();
                        let (undo_name, redo_name) = self.undo_state();
                        let redo_hint = match &redo_name {
                            Some(n) => format!("Redo: {} (Ctrl+Shift+Z)", n),
                            None => "Redo (Ctrl+Shift+Z)".to_string(),
                        };
                        if history_button(ui, false, redo_name.is_some(), &redo_hint) {
                            self.redo();
                        }
                        let undo_hint = match &undo_name {
                            Some(n) => format!("Undo: {} (Ctrl+Z)", n),
                            None => "Undo (Ctrl+Z)".to_string(),
                        };
                        if history_button(ui, true, undo_name.is_some(), &undo_hint) {
                            self.undo();
                        }
                    });
                });
            });
    }
    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("File", |ui| {
            ui.set_min_width(250.0);
            if menu_item(ui, "Open\u{2026}", "Ctrl+O", "Open a PNG, JPEG or BMP", true) {
                self.open_dialog();
                ui.close_menu();
            }
            if !self.recent.is_empty() {
                let mut pick = None;
                ui.menu_button(egui::RichText::new("Open recent").size(13.0), |ui| {
                    ui.set_min_width(250.0);
                    for path in &self.recent {
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        if menu_item(ui, &name, "", &path.display().to_string(), true) {
                            pick = Some(path.clone());
                        }
                    }
                });
                if let Some(path) = pick {
                    ui.close_menu();
                    self.open_path(&path);
                }
            }
            if menu_item(
                ui,
                "Paste picture",
                "Ctrl+V",
                "A screenshot, a picture copied in a browser, or files copied in Explorer",
                true,
            ) {
                ui.close_menu();
                self.paste();
            }
            ui.separator();
            if menu_item(
                ui,
                "Save project\u{2026}",
                "Ctrl+Shift+S",
                "The label map, the palette and the settings in one file",
                self.editor.is_some(),
            ) {
                self.save_project_as();
                ui.close_menu();
            }
            if menu_item(ui, "Open project\u{2026}", "", "Continue a saved session", true) {
                self.open_project();
                ui.close_menu();
            }
            ui.separator();
            if menu_item(
                ui,
                "Batch convert\u{2026}",
                "",
                "Pick several pictures; each one becomes an SVG with the current settings, next to its image",
                true,
            ) {
                self.pick_batch_files();
                ui.close_menu();
            }
            ui.separator();
            if menu_item(
                ui,
                "Export SVG",
                "Ctrl+S",
                "Write the SVG next to the picture",
                self.editor.is_some(),
            ) {
                self.quick_export();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Save as\u{2026}",
                "Ctrl+E",
                "Choose where the SVG goes",
                self.editor.is_some(),
            ) {
                self.export();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Copy SVG",
                "Ctrl+Shift+C",
                "The SVG as text, for an editor or a web page",
                self.editor.is_some(),
            ) {
                let ctx = ui.ctx().clone();
                self.copy_svg(&ctx);
                ui.close_menu();
            }
            ui.separator();
            if menu_item(ui, "Exit", "", "", true) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });

        ui.menu_button("Edit", |ui| {
            ui.set_min_width(250.0);
            let (undo_name, redo_name) = self.undo_state();
            let undo_label = match &undo_name {
                Some(name) => format!("Undo {}", name),
                None => "Undo".to_string(),
            };
            if menu_item(ui, &undo_label, "Ctrl+Z", "", undo_name.is_some()) {
                self.undo();
                ui.close_menu();
            }
            let redo_label = match &redo_name {
                Some(name) => format!("Redo {}", name),
                None => "Redo".to_string(),
            };
            if menu_item(ui, &redo_label, "Ctrl+Shift+Z", "", redo_name.is_some()) {
                self.redo();
                ui.close_menu();
            }
            ui.separator();
            if menu_item(
                ui,
                "Merge selection",
                "M",
                "Merge the selected areas into the marked colour",
                !self.selection.is_empty(),
            ) {
                self.merge_selection();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Select holes",
                "H",
                "Also select every area that sits inside the selection",
                !self.selection.is_empty(),
            ) {
                self.select_holes();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Remove selection",
                "Del",
                "Make the selected areas transparent",
                !self.selection.is_empty(),
            ) {
                self.remove_selection();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Remove colour",
                "Shift+Del",
                "Make every pixel of the marked colour transparent",
                self.marked.is_some(),
            ) {
                self.remove_colour();
                ui.close_menu();
            }
            if menu_item(
                ui,
                "Remove background",
                "G",
                "Everything that touches the image edge",
                self.editor.is_some(),
            ) {
                self.remove_background();
                ui.close_menu();
            }
        });

        ui.menu_button("View", |ui| {
            ui.set_min_width(250.0);
            let compare_label = if self.compare {
                "Compare: on"
            } else {
                "Compare: off"
            };
            if menu_item(ui, compare_label, "C", "Original and result over one picture", true) {
                self.compare = !self.compare;
                self.fit_pending = true;
                ui.close_menu();
            }
            let split_label = if self.compare_side {
                "Split view: on"
            } else {
                "Split view: off"
            };
            if menu_item(ui, split_label, "", "Two panes side by side", self.compare) {
                self.compare_side = !self.compare_side;
                self.fit_pending = true;
                ui.close_menu();
            }
            ui.separator();
            for (mode, key, hint) in [
                (ViewMode::Raster, "1", "The quantised pixels"),
                (ViewMode::Overlay, "2", "The result over the picture"),
                (ViewMode::Vector, "3", "Only the SVG, drawn from its curves"),
            ] {
                let label = if self.view == mode {
                    format!("{}  \u{2713}", mode.label())
                } else {
                    mode.label().to_string()
                };
                if menu_item(ui, &label, key, hint, true) {
                    self.view = mode;
                    ui.close_menu();
                }
            }
            ui.separator();
            // A submenu, the way a picture editor nests the view controls.
            ui.menu_button(
                egui::RichText::new(format!("Zoom  ({:.0}%)", self.percent())).size(13.0),
                |ui| {
                    ui.set_min_width(210.0);
                    if menu_item(ui, "Fit to window", "0", "", true) {
                        self.fit_pending = true;
                        ui.close_menu();
                    }
                    if menu_item(ui, "Actual size", "", "100%", true) {
                        self.actual_size();
                        ui.close_menu();
                    }
                    ui.separator();
                    if menu_item(ui, "Zoom in", "+", "", true) {
                        self.zoom_to(self.zoom * 1.25);
                        ui.close_menu();
                    }
                    if menu_item(ui, "Zoom out", "\u{2212}", "", true) {
                        self.zoom_to(self.zoom / 1.25);
                        ui.close_menu();
                    }
                },
            );
        });

        ui.menu_button("Help", |ui| {
            ui.set_min_width(250.0);
            if menu_item(
                ui,
                "Keyboard & mouse",
                "F1",
                "Every key and gesture in one window",
                true,
            ) {
                self.show_help = true;
                ui.close_menu();
            }
            if menu_item(ui, "About png2svg", "", "", true) {
                self.show_about = true;
                ui.close_menu();
            }
            ui.separator();
            // The banner only appears when there is something new. This entry is
            // for the other case: ask on purpose and get an answer either way.
            if menu_item(
                ui,
                "Check for updates\u{2026}",
                "",
                "Ask GitHub for a newer version",
                true,
            ) {
                ui.close_menu();
                self.check_for_update_now(ui.ctx());
            }
        });
    }

    fn open_dialog(&mut self) {
        if let Some(path) = crate::dialog::open_image() {
            self.open_path(&path);
        }
    }

    /// Zoom around the middle of the stage. The wheel zooms around the pointer;
    /// a button or a key has no place of its own.
    fn zoom_to(&mut self, zoom: f32) {
        let zoom = zoom.clamp(0.02, 32.0);
        let middle = self.stage / 2.0;
        self.pan = middle - (middle - self.pan) * (zoom / self.zoom);
        self.zoom = zoom;
    }

    /// How many traced pixels one pixel of the picture has: 2 at detail 2x.
    fn detail(&self) -> f32 {
        match (&self.editor, &self.original) {
            (Some(ed), Some(img)) if img.width > 0 => ed.width as f32 / img.width as f32,
            _ => 1.0,
        }
    }

    /// The zoom as the user reads it, in pixels of the picture.
    fn percent(&self) -> f32 {
        self.zoom * self.detail() * 100.0
    }

    /// One pixel of the picture is one pixel of the screen.
    fn actual_size(&mut self) {
        self.zoom_to(1.0 / self.detail());
    }

    fn tool_rail(&mut self, ctx: &egui::Context) {
        const WIDTH: f32 = 58.0;
        const BUTTON: f32 = 38.0;
        let side = ((WIDTH - BUTTON) / 2.0).max(0.0);
        egui::SidePanel::left("tools")
            .exact_width(WIDTH)
            .resizable(false)
            .frame(egui::Frame::none().fill(PANEL))
            .show(ctx, |ui| {
                ui.add_space(12.0);
                // A shape per tool, not a letter: the word is in the tooltip,
                // so the rail stays narrow and reads at a glance.
                for (tool, key) in [
                    (Tool::Select, "V"),
                    (Tool::Circle, "B"),
                    (Tool::EdgeFix, "E"),
                    (Tool::Remove, "X"),
                ] {
                    let on = self.tool == tool;
                    let mut clicked = false;
                    ui.horizontal(|ui| {
                        ui.add_space(side);
                        clicked = rail_button(ui, BUTTON, tool.icon(), on)
                            .on_hover_text(format!("{} ({})", tool.label(), key))
                            .clicked();
                    });
                    if clicked {
                        self.tool = tool;
                    }
                    ui.add_space(6.0);
                }
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(8.0);
                let mut clicked = false;
                ui.horizontal(|ui| {
                    ui.add_space(side);
                    clicked = rail_button(ui, BUTTON, Icon::Background, false)
                        .on_hover_text("Remove background (G)")
                        .clicked();
                });
                if clicked {
                    self.remove_background();
                }
            });
    }

    fn side_panel(&mut self, ctx: &egui::Context) {
        // The column is the user's to size: the handle between picture and
        // column drags, a double click on it puts the width back, and the width
        // stays for the next start.
        // egui keeps the dragged width of a panel under its id and does not let
        // anyone write it, so the reset moves to a fresh id and the panel opens
        // at its start width again.
        let id = egui::Id::new(("props", self.panel_epoch));
        let showed = egui::SidePanel::right(id)
            .resizable(true)
            .default_width(self.panel_width)
            .width_range(crate::window::MIN_PANEL_WIDTH..=crate::window::MAX_PANEL_WIDTH)
            .frame(egui::Frame::none().fill(PANEL))
            .show(ctx, |ui| {
                // The margin sits on an inner frame: a margin on the panel's
                // own frame leaves the scroll area at the full width and the
                // right-hand values end up under the window edge.
                egui::Frame::none()
                    .inner_margin(egui::Margin {
                        left: 12.0,
                        right: 12.0,
                        top: 10.0,
                        bottom: 0.0,
                    })
                    .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                    .show(ui, |ui| {
                        // Room for the scroll bar: it is drawn inside the
                        // column, so a full-width row would slide under it.
                        // Set here, not around the scroll area: a narrower
                        // frame would make the column shrink every frame.
                        ui.set_max_width((ui.available_width() - 12.0).max(120.0));
                        if self.editor.is_none() {
                            // Nothing to tune yet: one honest card instead of
                            // six sections of dead controls.
                            section(ui, "Start", true, |ui| {
                                ui.label(
                                    egui::RichText::new("Nothing is open yet.")
                                        .size(12.5)
                                        .color(TEXT),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Open a PNG, JPEG or BMP. This panel then holds the palette, the curve settings and the quality report.",
                                    )
                                    .size(11.0)
                                    .color(FAINT),
                                );
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(
                                        "Tip: drag a file onto the window, paste a screenshot with Ctrl+V, or press Ctrl+O.\nWhen it is open: clean up the colours, then press Ctrl+S.",
                                    )
                                    .size(11.0)
                                    .color(FAINT),
                                );
                            });
                        } else {
                            self.document_section(ui);
                            self.presets_section(ui);
                            self.selection_section(ui);
                            self.palette_section(ui);
                            self.vectorize_section(ui);
                            self.output_section(ui);
                            self.print_section(ui);
                            self.quality_section(ui);
                        }
                        ui.add_space(18.0);
                    });
                    });
            });
        // A quiet handle: the edge lights up under the pointer, so the column
        // reads as draggable without a second control.
        let rect = showed.response.rect;
        let hot = ctx.pointer_hover_pos().map_or(false, |p| {
            (p.x - rect.left()).abs() <= 4.0 && p.y > rect.top() && p.y < rect.bottom()
        });
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("panel-grab"),
        ));
        painter.line_segment(
            [rect.left_top(), rect.left_bottom()],
            egui::Stroke::new(
                if hot { 2.0f32 } else { 1.0 },
                if hot { ACCENT } else { LINE },
            ),
        );
        if hot {
            ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        // A double click on the edge puts the column back to its start width,
        // so nobody has to drag it back by eye.
        let twice = ctx.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary));
        let reset = twice && hot;
        if reset {
            self.panel_width = crate::window::START_PANEL_WIDTH;
            self.panel_epoch = self.panel_epoch.wrapping_add(1);
        }
        let dragged = showed.response.rect.width();
        if !reset && dragged.is_finite() && (dragged - self.panel_width).abs() > 0.5 {
            self.panel_width = dragged.clamp(
                crate::window::MIN_PANEL_WIDTH,
                crate::window::MAX_PANEL_WIDTH,
            );
        }
    }

    /// The picture itself: what is open, and how hard the tracer works on it.
    fn document_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Document", true, |ui| {
            match &self.original {
                Some(img) => {
                    stat_row(ui, "file", &self.document_name(), false);
                    stat_row(ui, "size", &format!("{} x {}", img.width, img.height), false);
                    stat_row(ui, "colours", &format!("{}", self.used_colours()), false);
                }
                _ => {
                    stat_row(ui, "file", "\u{2014}", false);
                }
            }

            if self.editor.is_none()
                && ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("Open a picture\u{2026}").size(12.5),
                        )
                        .fill(CARD)
                        .rounding(RADIUS)
                        .min_size(egui::vec2(ui.available_width(), ROW)),
                    )
                    .on_hover_text("Open a PNG, JPEG or BMP (Ctrl+O)")
                    .clicked()
            {
                self.open_dialog();
            }

            ui.add_space(10.0);
            ui.label(egui::RichText::new("TRACE QUALITY").size(10.0).color(FAINT));
            ui.add_space(2.0);

            let mut up = self.upscale as f64;
            let up_changed = slider_row(ui, "detail", &mut up, 1.0, 4.0, 0, "x");
            let mut blur = self.denoise;
            let blur_changed = slider_row(ui, "blur", &mut blur, 0.0, 4.0, 2, "");
            if up_changed || blur_changed {
                self.upscale = up.round() as u32;
                self.denoise = blur;
                // Resampling and quantising again is the expensive part, so a
                // small picture follows the slider and a big one waits for
                // Re-trace.
                let pixels = self
                    .original
                    .as_ref()
                    .map(|i| i.width * i.height)
                    .unwrap_or(0);
                if pixels <= 1_600_000 && self.edits_at_risk() == 0 {
                    if let Some(img) = self.original.clone() {
                        self.rebuild_from(&img);
                    }
                } else {
                    self.note("New quality setting. Press Re-trace to apply it.");
                }
            }
            ui.label(
                egui::RichText::new("Higher detail resamples the picture before tracing: smoother curves, slower.")
                    .size(10.5)
                    .color(FAINT),
            );
            if ui
                .add_enabled(
                    self.original.is_some(),
                    egui::Button::new(egui::RichText::new("Re-trace").size(12.5))
                        .fill(CARD)
                        .rounding(RADIUS)
                        .min_size(egui::vec2(ui.available_width(), ROW)),
                )
                .on_hover_text("Start over from the original pixels; edits are discarded")
                .clicked()
                && self.confirm_rebuild("Re-trace")
            {
                self.rebuild("Re-traced from the original image.".to_string());
            }
        });
    }

    /// One-click starting points, so nobody has to tune seven sliders first.
    fn presets_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Presets", false, |ui| {
            let auto = self.auto_active();
            let button = egui::Button::new(
                egui::RichText::new("Auto")
                    .size(12.5)
                    .strong()
                    .color(if auto { egui::Color32::WHITE } else { TEXT }),
            )
            .fill(if auto { ACCENT } else { CARD })
            .rounding(RADIUS)
            .min_size(egui::vec2(ui.available_width(), ROW));
            if ui
                .add(button)
                .on_hover_text(
                    "Look at the picture and pick palette, curves and cleanup for it. While this is on, every new picture gets its own settings.",
                )
                .clicked()
            {
                self.apply_auto();
            }
            if let Some(plan) = self.plan.filter(|_| auto) {
                ui.label(egui::RichText::new(plan.describe()).size(10.5).color(FAINT));
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                for kind in [
                    PresetKind::Logo,
                    PresetKind::Icon,
                    PresetKind::Photo,
                    PresetKind::Scan,
                    PresetKind::Lineart,
                ] {
                    let on = self.cfg.preset == Some(kind);
                    let hint = match kind {
                        PresetKind::Logo => "Sharp corners, small palette",
                        PresetKind::Icon => "Tiny palette, strong anti-aliasing filter",
                        PresetKind::Photo => "Many colours, highest curve fidelity",
                        PresetKind::Scan => "One ink colour, polygon edges, small file",
                        PresetKind::Lineart => "One ink colour, faithful strokes, no background",
                    };
                    let button = egui::Button::new(
                        egui::RichText::new(title_case(kind.name()))
                            .size(12.0)
                            .color(if on { egui::Color32::WHITE } else { TEXT }),
                    )
                    .fill(if on { ACCENT } else { CARD })
                    .rounding(RADIUS)
                    .min_size(egui::vec2(0.0, 26.0));
                    if ui.add(button).on_hover_text(hint).clicked() {
                        self.apply_preset(kind);
                    }
                }
            });
            ui.label(
                egui::RichText::new("Or choose the kind of picture yourself.")
                    .size(10.5)
                    .color(FAINT),
            );
        });
    }

    fn selection_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Selection", true, |ui| {
            let pixels: usize = self
                .selection
                .iter()
                .filter_map(|&c| self.editor.as_ref()?.component(c))
                .map(|c| c.area)
                .sum();
            let summary = if self.selection.is_empty() || pixels == 0 {
                "Nothing selected".to_string()
            } else {
                format!("{} area(s) - {} pixels", self.selection.len(), pixels)
            };
            ui.label(egui::RichText::new(summary).size(12.0).color(DIM));
            ui.add_space(4.0);

            let full = ui.available_width();
            let half = (full - 6.0) / 2.0;
            let has = !self.selection.is_empty();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                if ui
                    .add_enabled(
                        has,
                        egui::Button::new(egui::RichText::new("Holes").size(12.0))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(half, ROW)),
                    )
                    .on_hover_text(
                        "Also select every area that sits completely inside the selection (H)",
                    )
                    .clicked()
                {
                    self.select_holes();
                }
                if ui
                    .add_enabled(
                        has,
                        egui::Button::new(egui::RichText::new("Merge").size(12.0))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(half, ROW)),
                    )
                    .on_hover_text("Merge into the marked palette colour (M)")
                    .clicked()
                {
                    self.merge_selection();
                }
            });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                if ui
                    .add_enabled(
                        has,
                        egui::Button::new(egui::RichText::new("Remove area").size(12.0))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(half, ROW)),
                    )
                    .on_hover_text("Make the selected areas transparent (Delete)")
                    .clicked()
                {
                    self.remove_selection();
                }
                if ui
                    .add_enabled(
                        self.marked.is_some(),
                        egui::Button::new(egui::RichText::new("Remove colour").size(12.0))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(half, ROW)),
                    )
                    .on_hover_text("Make every pixel of the marked colour transparent (Shift+Delete)")
                    .clicked()
                {
                    self.remove_colour();
                }
            });
            if ui
                .add_enabled(
                    self.editor.is_some(),
                    egui::Button::new(egui::RichText::new("Remove background").size(12.0))
                        .fill(CARD)
                        .rounding(RADIUS)
                        .min_size(egui::vec2(full, ROW)),
                )
                .on_hover_text("Everything that touches the image edge (G)")
                .clicked()
            {
                self.remove_background();
            }

            ui.add_space(6.0);
            ui.checkbox(&mut self.multi_select, egui::RichText::new("Multi-select").size(12.0));
            if let Some(pick) = segmented(
                ui,
                &[
                    ("Any neighbour", "Shift+scroll grows into any touching area"),
                    ("Fragments", "Shift+scroll grows into small pieces only"),
                ],
                match self.wheel_mode {
                    WheelMode::Touching => 0,
                    WheelMode::Fragments => 1,
                },
            ) {
                self.wheel_mode = if pick == 0 {
                    WheelMode::Touching
                } else {
                    WheelMode::Fragments
                };
            }
            ui.label(egui::RichText::new(self.tool.hint()).size(10.5).color(FAINT));
        });
    }

    fn palette_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Palette", true, |ui| {
            let used = self.used_colours();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("{} colours", used)).size(12.0).color(DIM));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !self.cfg.palette.is_empty() && ui.button("Unfix").clicked() {
                        self.clear_palette();
                    }
                    if ui
                        .button("From file\u{2026}")
                        .on_hover_text(
                            "Fix the palette to the colours in a file: one per line, or comma separated (#rgb, #rrggbb)",
                        )
                        .clicked()
                    {
                        self.load_palette();
                    }
                });
            });
            self.palette_grid(ui);
            if !self.cfg.palette.is_empty() {
                let from = self
                    .palette_path
                    .as_ref()
                    .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned());
                let text = match from {
                    Some(name) => format!(
                        "fixed to {} colours from {}",
                        self.cfg.palette.len(),
                        name
                    ),
                    None => format!("fixed to {} colours", self.cfg.palette.len()),
                };
                ui.label(egui::RichText::new(text).size(10.5).color(FAINT));
            }

            ui.add_space(8.0);
            ui.label(egui::RichText::new("FOLD COLOURS").size(10.0).color(FAINT));
            let mut keep = self.fold_n as f64;
            let changed = slider_row(ui, "keep", &mut keep, 2.0, 16.0, 0, "");
            if changed {
                self.fold_n = keep.round() as usize;
            }
            if ui
                .add(
                    egui::Button::new(egui::RichText::new("Fold").size(12.5))
                        .fill(CARD)
                        .rounding(RADIUS)
                        .min_size(egui::vec2(ui.available_width(), ROW)),
                )
                .on_hover_text("Fold the smallest colours into the surfaces they sit on. One undo step.")
                .clicked()
            {
                self.fold();
            }
        });
    }

    fn vectorize_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Vectorize", true, |ui| {
            let mut changed = false;
            let spline = matches!(self.cfg.fit, crate::cli::FitMode::Spline);
            if let Some(pick) = segmented(
                ui,
                &[
                    ("Spline", "Smooth curves fitted to the edge"),
                    ("Polygon", "Straight lines: smaller files, harder corners"),
                ],
                if spline { 0 } else { 1 },
            ) {
                self.cfg.fit = if pick == 0 {
                    crate::cli::FitMode::Spline
                } else {
                    crate::cli::FitMode::Polygon
                };
                changed = true;
            }
            ui.add_space(4.0);
            changed |= slider_row(ui, "corner", &mut self.cfg.corner_deg, 10.0, 120.0, 0, "\u{00b0}");
            changed |= slider_row(ui, "detail", &mut self.cfg.length_threshold, 1.0, 12.0, 1, "px");
            changed |= slider_row(ui, "splice", &mut self.cfg.splice_deg, 10.0, 90.0, 0, "\u{00b0}");
            changed |= slider_row(ui, "fit error", &mut self.cfg.fit_error, 1.0, 20.0, 1, "px");
            changed |= slider_row(ui, "simplify", &mut self.cfg.simplify, 0.0, 2.0, 2, "");
            changed |= slider_row(ui, "drop areas", &mut self.cfg.min_area, 1.0, 200.0, 0, "px");
            changed |= slider_row(ui, "seam cover", &mut self.cfg.seam_cover, 0.0, 1.5, 2, "");
            if matches!(self.cfg.fit, crate::cli::FitMode::Polygon) {
                changed |= slider_row(ui, "tolerance", &mut self.cfg.tolerance, 0.0, 6.0, 2, "px");
                let mut smooth = self.cfg.smooth as f64;
                if slider_row(ui, "smooth", &mut smooth, 0.0, 5.0, 0, "") {
                    self.cfg.smooth = smooth.round() as u32;
                    changed = true;
                }
            }
            if ui
                .checkbox(&mut self.cfg.gradients, egui::RichText::new("Gradients").size(12.0))
                .on_hover_text(
                    "Fold a ramp of nested colour bands into one path with a smooth radial gradient. Needs three bands that sit inside each other.",
                )
                .changed()
            {
                changed = true;
            }
            if changed {
                // The sliders hold source pixels; the trace runs on the
                // upscaled image, so the copy needs the same scaling.
                self.trace_cfg = crate::pipeline::scale_cfg(&self.cfg, self.upscale);
                self.render();
            }
        });
    }

    fn output_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Output", true, |ui| {
            let mut colors = self.color_drag.unwrap_or(self.cfg.colors as f32);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("palette size").size(12.5).color(TEXT));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!("{:.0}", colors))
                            .size(12.0)
                            .monospace()
                            .color(TEXT),
                    );
                });
            });
            ui.spacing_mut().slider_width = ui.available_width();
            let resp = ui.add(
                egui::Slider::new(&mut colors, 2.0..=64.0)
                    .step_by(1.0)
                    .show_value(false),
            );
            if resp.dragged() {
                self.color_drag = Some(colors);
            }
            if resp.drag_stopped() || resp.lost_focus() || (resp.changed() && !resp.dragged()) {
                self.color_drag = None;
                let colors = colors.round() as usize;
                if colors != self.cfg.colors
                    && self.confirm_rebuild(&format!(
                        "{} colours instead of {}",
                        colors, self.cfg.colors
                    ))
                {
                    self.requantize(colors);
                    self.note(format!("Re-quantised to {} colours.", colors));
                }
            }
            ui.label(
                egui::RichText::new("Re-quantises the picture; this discards your merges, so finish the cleanup first.")
                    .size(10.5)
                    .color(FAINT),
            );

            ui.add_space(8.0);
            ui.label(egui::RichText::new("FILE SIZE").size(10.0).color(FAINT));
            if let Some(pick) = segmented(
                ui,
                &[
                    ("Plain", "Absolute coordinates: the biggest text"),
                    ("Relative", "Relative coordinates: smaller text"),
                    ("Compact", "Relative plus shorthand: the smallest text"),
                ],
                self.cfg.optimize as usize,
            ) {
                self.cfg.optimize = pick as u8;
                // `render` reads the scaled copy; without this the switch said
                // it had changed something and had not.
                self.trace_cfg.optimize = self.cfg.optimize;
                self.render();
                self.note(format!(
                    "File size mode changed; the SVG is {} KB now.",
                    (self.svg.len() as f64 / 1024.0).round() as usize
                ));
            }
            ui.label(
                egui::RichText::new(format!(
                    "the SVG is {} KB",
                    (self.svg.len() as f64 / 1024.0).round() as usize
                ))
                .size(10.5)
                .color(FAINT),
            );
        });
    }

    /// The picture as a printable solid: one object, every colour area its own
    /// raised surface.
    fn print_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "3D print", true, |ui| {
            let mut thickness = self.stl_thickness;
            if slider_row(ui, "thickness", &mut thickness, 0.4, 10.0, 1, " mm") {
                self.stl_thickness = thickness;
            }

            let mut width = self.stl_width;
            if slider_row(ui, "width", &mut width, 10.0, 400.0, 1, " mm") {
                self.stl_width = width;
            }

            if ui
                .checkbox(
                    &mut self.stl_keep,
                    egui::RichText::new("Keep proportions").size(12.0),
                )
                .on_hover_text(
                    "The height follows the picture. Clear the box to set width and height yourself, which stretches the result.",
                )
                .changed()
                && self.stl_keep
            {
                // Back on: snap the height to the picture again.
                let (_, h) = self.print_size();
                self.stl_height = h;
            }

            if self.stl_keep {
                let (_, h) = self.print_size();
                stat_row(ui, "height", &format!("{:.1} mm", h), false);
            } else {
                let mut height = self.stl_height;
                if slider_row(ui, "height", &mut height, 10.0, 400.0, 1, " mm") {
                    self.stl_height = height;
                }
            }

            ui.add_space(6.0);
            ui.label(egui::RichText::new("BACK").size(10.0).color(FAINT));
            let current = match self.stl_back {
                crate::stl::BackSide::Flat => 0,
                crate::stl::BackSide::Mirror => 1,
                crate::stl::BackSide::Through => 2,
            };
            if let Some(pick) = segmented(
                ui,
                &[
                    ("Flat", "One colour on the back, like a plain plate"),
                    ("Mirror", "The picture again on the back, readable from behind"),
                    (
                        "Through",
                        "The picture straight through, so it reads the wrong way round from behind",
                    ),
                ],
                current,
            ) {
                self.stl_back = match pick {
                    0 => crate::stl::BackSide::Flat,
                    1 => crate::stl::BackSide::Mirror,
                    _ => crate::stl::BackSide::Through,
                };
            }

            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(
                    "One object. Every colour area rises one step (0.02 mm), so each one is its own surface in the slicer.",
                )
                .size(10.5)
                .color(FAINT),
            );
            let ready = self.editor.is_some();
            let mut look = false;
            let mut write = false;
            ui.horizontal(|ui| {
                let half = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                look = ui
                    .add_enabled(
                        ready,
                        egui::Button::new(egui::RichText::new("Preview").size(12.5))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(half, ROW)),
                    )
                    .on_hover_text("Look at the model: drag to turn it, scroll to zoom")
                    .clicked();
                write = ui
                    .add_enabled(
                        ready,
                        egui::Button::new(egui::RichText::new("Export STL\u{2026}").size(12.5))
                            .fill(CARD)
                            .rounding(RADIUS)
                            .min_size(egui::vec2(ui.available_width(), ROW)),
                    )
                    .on_hover_text("Write a printable model next to the picture")
                    .clicked();
            });
            let colour = ui
                .add_enabled(
                    ready,
                    egui::Button::new(
                        egui::RichText::new("Export 3MF with colours\u{2026}").size(12.5),
                    )
                    .fill(CARD)
                    .rounding(RADIUS)
                    .min_size(egui::vec2(ui.available_width(), ROW)),
                )
                .on_hover_text(
                    "One part per colour, with the colour written down: the slicer colours the areas by itself",
                )
                .clicked();
            if look {
                self.open_preview();
            }
            if write {
                self.export_stl();
            }
            if colour {
                self.export_3mf();
            }
        });
    }

    /// Write the print as a 3MF: the same solid, one part per colour, so the
    /// slicer knows which colour goes where without any painting.
    fn export_3mf(&mut self) {
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let stem = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png2svg".to_string());
        let Some(path) = crate::dialog::save_3mf(&format!("{}.3mf", stem)) else {
            return;
        };
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        // A picture with a removed background prints as its own outline.
        let base = if ed.labels.iter().any(|&l| l < 0) {
            Some(crate::stl::silhouette_rings(
                &ed.labels,
                w,
                h,
                &self.trace_cfg.fit_params(),
                self.trace_cfg.min_area,
            ))
        } else {
            None
        };
        let outcome = crate::stl::build_coloured_with_base(
            &self.layers,
            base.as_deref(),
            w,
            h,
            &options,
        )
        .and_then(
            |(tris, colours, report)| {
                let parts = crate::threemf::parts_from(&tris, &colours);
                crate::threemf::write(&path, &parts, &stem)
                    .map(|_| (report, parts.len()))
                    .map_err(|e| format!("Cannot write {}: {}", path.display(), e))
            },
        );
        match outcome {
            Ok((report, parts)) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.note(format!(
                    "{} \u{00b7} {:.1} x {:.1} x {:.2} mm \u{00b7} {} parts",
                    name,
                    report.width_mm,
                    report.height_mm,
                    report.total_mm(),
                    parts
                ));
                self.toast = Some((path.clone(), std::time::Instant::now()));
            }
            Err(message) => self.fail(message),
        }
    }

    /// The settings and the picture the printed model is built from, as one
    /// number: the preview rebuilds only when it changes.
    fn preview_mesh_key(&self) -> u64 {
        use std::hash::Hash;
        use std::hash::Hasher;
        #[inline]
        fn hash_f64(v: f64, h: &mut impl Hasher) {
            // The bits, not the value: -0.0 and 0.0 are the same point, but a
            // changed coordinate must always give another fingerprint.
            v.to_bits().hash(h);
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.stl_thickness.to_bits().hash(&mut h);
        self.stl_width.to_bits().hash(&mut h);
        self.stl_height.to_bits().hash(&mut h);
        self.stl_keep.hash(&mut h);
        let (w, hh) = self.print_size();
        w.to_bits().hash(&mut h);
        hh.to_bits().hash(&mut h);
        (self.stl_back as u8).hash(&mut h);
        self.layers.len().hash(&mut h);
        for layer in &self.layers {
            // The colour of a ring is part of the model, and so is every point:
            // a picture can keep the same number of areas and still move one
            // point, and the preview must not show the old shape then.
            layer.color.r.hash(&mut h);
            layer.color.g.hash(&mut h);
            layer.color.b.hash(&mut h);
            layer.color.a.hash(&mut h);
            layer.gradient.is_some().hash(&mut h);
            layer.rings.len().hash(&mut h);
            for ring in &layer.rings {
                match ring {
                    crate::svg::Ring::Polygon(points) => {
                        0u8.hash(&mut h);
                        points.len().hash(&mut h);
                        for (x, y) in points {
                            hash_f64(*x, &mut h);
                            hash_f64(*y, &mut h);
                        }
                    }
                    crate::svg::Ring::Cubic(curves) => {
                        1u8.hash(&mut h);
                        curves.len().hash(&mut h);
                        for curve in curves {
                            for point in curve {
                                hash_f64(point.x, &mut h);
                                hash_f64(point.y, &mut h);
                            }
                        }
                    }
                }
            }
        }
        h.finish()
    }

    /// Open the preview with the model the panel describes right now.
    fn open_preview(&mut self) {
        self.preview = Some(Preview {
            view: crate::view3d::View::default(),
            tris: Vec::new(),
            colours: Vec::new(),
            report: crate::stl::Report::default(),
            error: None,
            mesh_key: 0,
            image_key: 0,
            tex: None,
            dragging: false,
            check: crate::meshcheck::Check::default(),
        });
        self.rebuild_preview();
    }

    /// Build the mesh the preview shows. The layers are already in the window,
    /// so this is the same work as the export, without writing a file.
    fn rebuild_preview(&mut self) {
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        let key = self.preview_mesh_key();
        let base = if ed.labels.iter().any(|&l| l < 0) {
            Some(crate::stl::silhouette_rings(
                &ed.labels,
                w,
                h,
                &self.trace_cfg.fit_params(),
                self.trace_cfg.min_area,
            ))
        } else {
            None
        };
        let built = crate::stl::build_coloured_with_base(
            &self.layers,
            base.as_deref(),
            w,
            h,
            &options,
        );
        let Some(p) = self.preview.as_mut() else { return };
        p.mesh_key = key;
        p.image_key = 0;
        match built {
            Ok((tris, colours, report)) => {
                // The check runs with the build: it is cheap, and a user who
                // opens the preview should not have to ask for the facts.
                p.check = crate::meshcheck::check(&tris);
                p.tris = tris;
                p.colours = colours;
                p.report = report;
                p.error = None;
            }
            Err(message) => {
                p.tris.clear();
                p.colours.clear();
                p.check = crate::meshcheck::Check::default();
                p.error = Some(message);
            }
        }
    }

    /// The printed size in millimetres. While "keep proportions" is on, the
    /// height follows the picture; otherwise both numbers are the user's.
    fn print_size(&self) -> (f64, f64) {
        if !self.stl_keep {
            return (self.stl_width, self.stl_height);
        }
        let (w, h) = match (&self.editor, &self.original) {
            (Some(ed), _) => (ed.width, ed.height),
            (None, Some(img)) => (img.width, img.height),
            (None, None) => return (self.stl_width, self.stl_height),
        };
        crate::stl::resolve_size(w, h, Some(self.stl_width), None)
    }

    /// Write the traced layers as an STL. The layers are already in the window,
    /// so this needs no second trace.
    fn export_stl(&mut self) {
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let stem = self
            .input
            .as_ref()
            .and_then(|p| p.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "png2svg".to_string());
        let Some(path) = crate::dialog::save_stl(&format!("{}.stl", stem)) else {
            return;
        };
        let (width_mm, height_mm) = self.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: self.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: self.stl_back,
        };
        let outcome = crate::stl::build(&self.layers, w, h, &options).and_then(|(tris, report)| {
            crate::stl::write(&path, &tris)
                .map(|_| report)
                .map_err(|e| format!("Cannot write {}: {}", path.display(), e))
        });
        match outcome {
            Ok(report) => {
                let name = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                self.note(format!(
                    "{} \u{00b7} {:.1} x {:.1} x {:.2} mm \u{00b7} {} triangles",
                    name,
                    report.width_mm,
                    report.height_mm,
                    report.total_mm(),
                    report.triangles
                ));
                self.toast = Some((path.clone(), std::time::Instant::now()));
            }
            Err(message) => self.fail(message),
        }
    }

    /// The print in a 3D space: drag to turn it, scroll to zoom.
    fn preview_window(&mut self, ctx: &egui::Context) {
        if self.preview.is_none() {
            return;
        }
        // The panel may have changed since the window opened.
        if self.preview.as_ref().map(|p| p.mesh_key) != Some(self.preview_mesh_key()) {
            self.rebuild_preview();
        }
        let Some(p) = self.preview.as_mut() else { return };
        let mut open = true;
        let mut reset = false;
        let screen = ctx.screen_rect();
        egui::Window::new("3D preview")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(720.0)
            .default_height(560.0)
            .min_width(360.0)
            .min_height(300.0)
            .default_pos(egui::pos2(
                (screen.width() - 740.0) / 2.0,
                (screen.height() - 600.0) / 2.0,
            ))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(e) = &p.error {
                        ui.label(egui::RichText::new(e).size(11.5).color(WARN));
                    } else {
                        ui.label(
                            egui::RichText::new("drag to turn \u{00b7} scroll to zoom")
                                .size(11.0)
                                .color(DIM),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Reset view").clicked() {
                            reset = true;
                        }
                        if !p.tris.is_empty() {
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1} \u{00d7} {:.1} \u{00d7} {:.2} mm \u{00b7} {} triangles",
                                    p.report.width_mm,
                                    p.report.height_mm,
                                    p.report.total_mm(),
                                    p.tris.len()
                                ))
                                .size(11.0)
                                .color(DIM),
                            );
                        }
                    });
                });
                if p.error.is_some() {
                    return;
                }
                ui.add_space(4.0);
                // An auto-sizing window reports no limit on its first frame, so
                // the picture gets a sensible size instead of a huge one. The
                // room for the two lines of the check is kept free here.
                let room = ui.available_size();
                let tucked = if p.report.thin > 0 { 46.0 } else { 26.0 };
                let size = egui::vec2(
                    if room.x.is_finite() {
                        room.x.clamp(240.0, 1600.0)
                    } else {
                        700.0
                    },
                    if room.y.is_finite() {
                        (room.y - tucked).clamp(160.0, 1200.0)
                    } else {
                        420.0
                    },
                );
                let (rect, response) =
                    ui.allocate_exact_size(size, egui::Sense::click_and_drag());
                if response.dragged() {
                    let d = response.drag_delta();
                    p.view.orbit(d.x, d.y);
                    p.dragging = true;
                    p.image_key = 0;
                }
                if response.drag_stopped() {
                    // The hand is still: draw the sharp picture once.
                    p.dragging = false;
                    p.image_key = 0;
                }
                if response.hovered() {
                    let scroll = ui.input(|i| i.raw_scroll_delta.y);
                    if scroll != 0.0 {
                        p.view.wheel(scroll);
                        p.image_key = 0;
                    }
                    ui.ctx().set_cursor_icon(if response.dragged() {
                        egui::CursorIcon::Grabbing
                    } else {
                        egui::CursorIcon::Grab
                    });
                }
                // A drag draws a quarter of the pixels and no extra samples,
                // which keeps a heavy model under the hand quick. The picture
                // after it is sharp again.
                let share = if p.dragging { 0.5 } else { 1.0 };
                let px = [
                    ((rect.width() * share) as usize).clamp(80, 1600),
                    ((rect.height() * share) as usize).clamp(80, 1200),
                ];
                let samples = if p.dragging || p.tris.len() > 6000 {
                    1
                } else {
                    2
                };
                let key = view_key(&p.view, px, p.tris.len(), samples);
                if p.tex.is_none() || p.image_key != key {
                    let frame = crate::view3d::render(
                        &p.tris, &p.colours, &p.view, px[0], px[1], samples,
                    );
                    let image = egui::ColorImage::from_rgba_unmultiplied(
                        [frame.width, frame.height],
                        &frame.rgba,
                    );
                    p.tex = Some(ui.ctx().load_texture(
                        "view3d",
                        image,
                        egui::TextureOptions::LINEAR,
                    ));
                    p.image_key = key;
                }
                if let Some(tex) = &p.tex {
                    ui.painter().image(
                        tex.id(),
                        rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                // What the check found: is it closed, how much material, how
                // big, and which areas are too narrow for a nozzle.
                ui.add_space(4.0);
                let solid = if p.check.watertight() {
                    egui::Color32::from_rgb(126, 200, 140)
                } else {
                    WARN
                };
                ui.label(egui::RichText::new(p.check.summary()).size(11.0).color(solid));
                if p.report.thin > 0 {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} area(s) narrower than {:.2} mm (thinnest {:.2} mm) - a {:.1} mm nozzle cannot lay them down on their own",
                            p.report.thin,
                            crate::stl::NOZZLE_MM,
                            p.report.thinnest_mm,
                            crate::stl::NOZZLE_MM
                        ))
                        .size(11.0)
                        .color(DIM),
                    );
                }
            });
        if reset {
            if let Some(p) = self.preview.as_mut() {
                p.view.reset();
                p.image_key = 0;
            }
        }
        if !open {
            self.preview = None;
        }
    }

    fn quality_section(&mut self, ui: &mut egui::Ui) {
        section(ui, "Quality", false, |ui| {
            self.quality_rows(ui);
        });
    }

    fn used_colours(&self) -> usize {
        self.editor
            .as_ref()
            .map(|e| e.label_areas().iter().filter(|&&a| a > 0).count())
            .unwrap_or(0)
    }

    fn palette_grid(&mut self, ui: &mut egui::Ui) {
        let Some(ed) = &self.editor else { return };
        let areas = ed.label_areas();
        let colours = ed.palette.clone();
        let mut clicked: Option<i32> = None;
        ui.horizontal_wrapped(|ui| {
            for (i, colour) in colours.iter().enumerate() {
                if areas.get(i).copied().unwrap_or(0) == 0 {
                    continue;
                }
                let c = egui::Color32::from_rgba_unmultiplied(colour.r, colour.g, colour.b, colour.a);
                let size = egui::vec2(26.0, 26.0);
                let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
                ui.painter().rect_filled(rect, 4.0f32, c);
                let stroke = if self.marked == Some(i as i32) {
                    egui::Stroke::new(2.0f32, DANGER)
                } else if self.seed_label() == Some(i as i32) {
                    egui::Stroke::new(2.0f32, ACCENT)
                } else {
                    egui::Stroke::new(1.0f32, LINE)
                };
                ui.painter()
                    .rect_stroke(rect, 4.0f32, stroke);
                if response.clicked() {
                    clicked = Some(i as i32);
                }
                response.on_hover_text(format!(
                    "{} \u{00b7} {} px",
                    colour.to_hex(),
                    areas.get(i).copied().unwrap_or(0)
                ));
            }
        });
        if let Some(label) = clicked {
            if self.tool == Tool::Circle {
                self.brush_label = Some(label);
                self.note(format!("Circle colour set to {}", colours[label as usize].to_hex()));
            }
            self.marked = Some(label);
            self.note(format!(
                "Marked {} as the merge target.",
                colours[label as usize].to_hex()
            ));
        }
    }

    /// Geometry and the measured difference from the picture, and the list of
    /// the places that look worst. A click on one of them jumps there.
    fn quality_rows(&mut self, ui: &mut egui::Ui) {
        let g = self.geometry;
        let q = self.quality.clone();
        let measured = q.checked > 0;
        let dash = || "\u{2014}".to_string();
        let rows = [
            ("rings", format!("{}", g.rings), false),
            ("curves / vertices", format!("{}", g.segments), false),
            ("mean kink", format!("{:.2}\u{00b0}", g.mean_kink_deg), false),
            (
                "worst kink",
                format!("{:.2}\u{00b0}", g.worst_kink_deg),
                g.worst_kink_deg > 25.0,
            ),
            (
                "self-crossings",
                format!("{}", g.self_crossings),
                g.self_crossings > 0,
            ),
            ("dropped areas", format!("{}", g.excluded), false),
            (
                "deviation",
                if measured {
                    format!("{:.1} / 255", q.mean_error)
                } else {
                    dash()
                },
                measured && q.mean_error > 24.0,
            ),
            (
                "off pixels",
                if measured {
                    format!("{:.1} %", q.off_share * 100.0)
                } else {
                    dash()
                },
                measured && q.off_share > 0.1,
            ),
        ];
        for (k, v, loud) in rows {
            stat_row(ui, k, &v, loud);
        }
        if self.last_ms > 0 {
            ui.label(
                egui::RichText::new(format!("last render: {} ms", self.last_ms))
                    .size(11.0)
                    .color(DIM),
            );
        }

        ui.add_space(8.0);
        ui.label(egui::RichText::new("worst spots").size(11.0).color(DIM));
        if !measured {
            ui.label(
                egui::RichText::new("Open an image to measure it.")
                    .size(11.0)
                    .color(DIM),
            );
            return;
        }
        if q.spots.is_empty() {
            ui.label(
                egui::RichText::new("Nothing stands out: every area is close to the picture.")
                    .size(11.0)
                    .color(DIM),
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (i, s) in q.spots.iter().enumerate() {
                let text = format!("{} \u{00b7} {:.0}", i + 1, s.error);
                let hint = format!(
                    "x {:.0}, y {:.0} \u{00b7} mean difference {:.0} of 255 over {} pixels. Click to jump there.",
                    s.x, s.y, s.error, s.pixels
                );
                if ui
                    .add(egui::Button::new(egui::RichText::new(text).size(11.0)))
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.spot = Some((s.x as f32, s.y as f32));
                    self.spot_pending = true;
                    self.note(format!(
                        "Jumped to a weak spot at x {:.0}, y {:.0} \u{00b7} {:.0} of 255.",
                        s.x, s.y, s.error
                    ));
                }
            }
        });
        ui.label(
            egui::RichText::new("Difference between the picture and the SVG, per 24 px cell.")
                .size(10.5)
                .color(DIM),
        );
    }

    // ---------------------------------------------------------------- canvas ----

    fn canvas(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().rect_filled(full, 0.0, BG);

                let Some((iw, ih)) = self.editor.as_ref().map(|e| (e.width, e.height)) else {
                    // The whole empty stage is the open button: clicking the
                    // sentence in the middle must do the same as File > Open.
                    let response = ui.interact(
                        full,
                        ui.id().with("stage-open"),
                        egui::Sense::click(),
                    );
                    let hover = response.hovered();
                    ui.ctx().set_cursor_icon(if hover {
                        egui::CursorIcon::PointingHand
                    } else {
                        egui::CursorIcon::Default
                    });
                    // A start screen, not a blank stage: one card in the middle
                    // that says what to do, and a first step that is a button.
                    let recent: Vec<PathBuf> = self.recent.iter().take(4).cloned().collect();
                    let more = if recent.is_empty() { 0.0 } else { 26.0 + 26.0 * recent.len() as f32 };
                    let card = egui::Rect::from_center_size(
                        full.center(),
                        egui::vec2(470.0, 300.0 + more),
                    );
                    let painter = ui.painter();
                    painter.rect_filled(
                        card.translate(egui::vec2(0.0, 3.0)),
                        16.0,
                        egui::Color32::from_black_alpha(70),
                    );
                    painter.rect_filled(card, 16.0, PANEL);
                    painter.rect_stroke(
                        card,
                        16.0,
                        egui::Stroke::new(1.0f32, if hover { CARD_HOVER } else { LINE }),
                    );
                    let mut child = ui.child_ui(
                        card.shrink(28.0),
                        egui::Layout::top_down(egui::Align::Center),
                    );
                    let (mark, _) = child.allocate_exact_size(
                        egui::vec2(56.0, 56.0),
                        egui::Sense::hover(),
                    );
                    let badge = egui::Rect::from_center_size(mark.center(), egui::vec2(52.0, 52.0));
                    child.painter().rect_filled(badge, 14.0, ACCENT);
                    draw_tool_icon(child.painter(), badge, Icon::Edge, egui::Color32::WHITE);
                    child.add_space(10.0);
                    child.label(
                        egui::RichText::new("Start with a picture")
                            .size(18.0)
                            .color(TEXT),
                    );
                    child.add_space(2.0);
                    child.label(
                        egui::RichText::new("PNG, JPEG or BMP. The SVG is written next to it.")
                            .size(12.0)
                            .color(DIM),
                    );
                    child.add_space(14.0);
                    if child
                        .add_sized(
                            [210.0, 34.0],
                            egui::Button::new(
                                egui::RichText::new("Open a picture\u{2026}")
                                    .size(13.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(ACCENT)
                            .rounding(RADIUS),
                        )
                        .clicked()
                    {
                        self.open_dialog();
                    }
                    child.add_space(12.0);
                    child.label(
                        egui::RichText::new("or drag a file here  \u{00b7}  Ctrl+O  \u{00b7}  paste with Ctrl+V")
                            .size(11.0)
                            .color(FAINT),
                    );
                    child.add_space(14.0);
                    child.label(
                        egui::RichText::new("1  Open      2  Clean up      3  Export")
                            .size(11.0)
                            .color(FAINT),
                    );
                    let mut pick = None;
                    if !recent.is_empty() {
                        child.add_space(12.0);
                        child.label(egui::RichText::new("RECENT").size(10.0).color(FAINT));
                        child.spacing_mut().item_spacing.y = 2.0;
                        for path in &recent {
                            let name = path.file_name().unwrap_or_default().to_string_lossy();
                            let button = egui::Button::new(
                                egui::RichText::new(name).size(12.0).color(DIM),
                            )
                            .fill(egui::Color32::TRANSPARENT)
                            .min_size(egui::vec2(0.0, 24.0))
                            .wrap(false);
                            if child.add(button).on_hover_text(path.display().to_string()).clicked() {
                                pick = Some(path.clone());
                            }
                        }
                    }
                    if let Some(path) = pick {
                        self.open_path(&path);
                    } else if response.clicked() {
                        self.open_dialog();
                    }
                    return;
                };
                let (w, h) = (iw as f32, ih as f32);

                // Two ways to compare, with one zoom and one pan either way, so
                // original and result always show the same place at the same
                // size: one seam the user drags over a single picture (the
                // default), or two panes. Below 420 points there is no room for
                // two panes, below 320 not even for the seam.
                let side = self.compare && self.compare_side && full.width() >= 420.0;
                let wipe = self.compare && !self.compare_side && full.width() >= 320.0;
                let gap = if side { 12.0 } else { 0.0 };
                let pane_w = if side {
                    (full.width() - gap) / 2.0
                } else {
                    full.width()
                };
                let left = egui::Rect::from_min_size(full.min, egui::vec2(pane_w, full.height()));
                let right = if side {
                    egui::Rect::from_min_size(
                        egui::pos2(full.min.x + pane_w + gap, full.min.y),
                        egui::vec2(pane_w, full.height()),
                    )
                } else {
                    left
                };

                self.stage = egui::vec2(pane_w, full.height());
                if self.fit_pending && pane_w > 40.0 && full.height() > 40.0 {
                    self.zoom = ((pane_w - 40.0) / w)
                        .min((full.height() - 40.0) / h)
                        .clamp(0.02, 32.0);
                    self.pan = egui::vec2(
                        (pane_w - w * self.zoom) / 2.0,
                        (full.height() - h * self.zoom) / 2.0,
                    );
                    self.fit_pending = false;
                }
                // A spot from the report lands in the middle of the pane that
                // shows the result, at a zoom where an edge fills the eye. A
                // view that is already closer stays, so the click never zooms
                // out on the user.
                if self.spot_pending {
                    if let Some(spot) = self.spot {
                        let pane = if side { right } else { full };
                        self.zoom = self.zoom.max(3.0).min(32.0);
                        self.pan = pan_to_centre(pane.size(), spot, self.zoom);
                        self.fit_pending = false;
                    }
                    self.spot_pending = false;
                }
                let size = egui::vec2(w, h) * self.zoom;
                let left_img = egui::Rect::from_min_size(left.min + self.pan, size);
                let right_img = egui::Rect::from_min_size(right.min + self.pan, size);

                // Textures first, so the painting below only reads them.
                if self.original_tex.is_none() {
                    if let Some(img) = &self.original {
                        // The untouched source. Graphics cards stop at 8192 or
                        // 16384 pixels a side, so a bigger scan is shown smaller.
                        let img = crate::preview::fit(img.clone(), 8192);
                        let pixels = img
                            .pixels
                            .iter()
                            .map(|p| egui::Color32::from_rgba_unmultiplied(p.r, p.g, p.b, p.a))
                            .collect();
                        self.original_tex = Some(ui.ctx().load_texture(
                            "original",
                            egui::ColorImage { size: [img.width, img.height], pixels },
                            egui::TextureOptions {
                                magnification: egui::TextureFilter::Nearest,
                                minification: egui::TextureFilter::Linear,
                                ..Default::default()
                            },
                        ));
                    }
                }
                if self.raster_tex.is_none() && !self.raster_buf.is_empty() {
                    let img = egui::ColorImage::from_rgba_unmultiplied([iw, ih], &self.raster_buf);
                    self.raster_tex =
                        Some(ui.ctx().load_texture("raster", img, egui::TextureOptions::NEAREST));
                }
                if self.vector_tex.is_none() && !self.vector_buf.is_empty() {
                    let (vw, vh) = self.vector_size;
                    let img = egui::ColorImage::from_rgba_unmultiplied([vw, vh], &self.vector_buf);
                    // Linear, not nearest: this is a picture of curves, and a
                    // zoomed view must not show the raster grid.
                    self.vector_tex =
                        Some(ui.ctx().load_texture("vector", img, egui::TextureOptions::LINEAR));
                }
                if self.overlay_tex.is_none() && !self.selection.is_empty() {
                    // Drawn from the selection of this moment. Growing it with
                    // the wheel used to show the overlay of the last click.
                    self.rebuild_overlay();
                    let img = egui::ColorImage::from_rgba_unmultiplied([iw, ih], &self.overlay_buf);
                    self.overlay_tex = Some(ui.ctx().load_texture(
                        "selection",
                        img,
                        egui::TextureOptions::NEAREST,
                    ));
                }

                let caption = match self.view {
                    ViewMode::Raster => "Result",
                    ViewMode::Overlay => "Result \u{00b7} overlay",
                    ViewMode::Vector => "Result \u{00b7} SVG",
                };
                // Where the seam sits on screen. Both halves read the same
                // image rect, so the seam cuts through one picture instead of
                // standing between two.
                let seam = (full.min.x + full.width() * self.wipe).clamp(full.min.x, full.max.x);
                if wipe {
                    let left_half =
                        egui::Rect::from_min_max(full.min, egui::pos2(seam, full.max.y));
                    let right_half =
                        egui::Rect::from_min_max(egui::pos2(seam, full.min.y), full.max);
                    self.paint_pane(ui, left_half, left_img, None, "Original");
                    self.paint_pane(ui, right_half, left_img, Some(self.view), caption);
                } else if side {
                    self.paint_pane(ui, left, left_img, None, "Original");
                    self.paint_pane(ui, right, right_img, Some(self.view), caption);
                } else {
                    self.paint_pane(ui, left, left_img, Some(self.view), caption);
                }

                if side {
                    // A white line in the gap, so the eye reads two panes and
                    // not one picture that stops in the middle.
                    let x = full.center().x;
                    ui.painter_at(full).rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(x - 1.0, full.min.y),
                            egui::pos2(x + 1.0, full.max.y),
                        ),
                        0.0f32,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 120),
                    );
                }

                if wipe {
                    let painter = ui.painter_at(full);
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(seam - 1.0, full.min.y),
                            egui::pos2(seam + 1.0, full.max.y),
                        ),
                        0.0f32,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 200),
                    );
                    let handle = egui::pos2(seam, full.center().y);
                    painter.circle_filled(handle, 15.0, egui::Color32::from_black_alpha(200));
                    painter.circle_stroke(
                        handle,
                        15.0,
                        egui::Stroke::new(
                            1.5f32,
                            egui::Color32::from_rgba_unmultiplied(255, 255, 255, 200),
                        ),
                    );
                    // Two small arrows, drawn as triangles: the default font
                    // has no arrow glyph at this size.
                    for dir in [-1.0f32, 1.0] {
                        painter.add(egui::Shape::convex_polygon(
                            vec![
                                handle + egui::vec2(dir * 7.0, 0.0),
                                handle + egui::vec2(dir * 2.0, -4.0),
                                handle + egui::vec2(dir * 2.0, 4.0),
                            ],
                            TEXT,
                            egui::Stroke::NONE,
                        ));
                    }
                }

                // The weak spot the report sent the user to.
                if let Some((sx, sy)) = self.spot {
                    let marked = if side { right_img } else { left_img };
                    let halo = egui::Rect::from_min_size(
                        marked.min + egui::vec2(sx, sy) * self.zoom,
                        egui::vec2(crate::quality::CELL as f32, crate::quality::CELL as f32)
                            * self.zoom,
                    );
                    ui.painter_at(if side { right } else { full })
                        .rect_stroke(halo, 2.0f32, egui::Stroke::new(2.0f32, WARN));
                }

                let left_resp = ui.interact(
                    left,
                    ui.id().with("stage-original"),
                    egui::Sense::click_and_drag(),
                );
                let right_resp = if side {
                    ui.interact(
                        right,
                        ui.id().with("stage-result"),
                        egui::Sense::click_and_drag(),
                    )
                } else {
                    left_resp.clone()
                };

                let shift = ui.input(|i| i.modifiers.shift);
                let alt = ui.input(|i| i.modifiers.alt);
                let pointer = ui.input(|i| i.pointer.hover_pos());

                // The seam is dragged by a strip around it: wide enough to hit,
                // narrow enough to leave the picture alone.
                let grip = if wipe {
                    egui::Rect::from_min_max(
                        egui::pos2(seam - 9.0, full.min.y),
                        egui::pos2(seam + 9.0, full.max.y),
                    )
                } else {
                    egui::Rect::NOTHING
                };
                let grip_resp = ui.interact(
                    grip,
                    ui.id().with("compare-seam"),
                    egui::Sense::click_and_drag(),
                );
                if wipe && (grip_resp.hovered() || grip_resp.dragged()) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                }
                if wipe && grip_resp.dragged() {
                    if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                        self.wipe = ((p.x - full.min.x) / full.width().max(1.0)).clamp(0.03, 0.97);
                    }
                }
                // A drag on the seam must not also paint a selection or pan.
                let seam_used = wipe && (grip_resp.dragged() || grip_resp.clicked());

                // The wheel zooms around the pointer, the way every viewer and
                // image editor does. Shift + wheel grows the selection instead
                // (up for more areas, down for fewer). Windows turns
                // Shift + wheel into horizontal scrolling on many machines, so
                // both axes are read when Shift is held.
                let (mut scroll, sideways) =
                    ui.input(|i| (i.raw_scroll_delta.y, i.raw_scroll_delta.x));
                if shift && scroll.abs() < 0.5 && sideways.abs() > 0.5 {
                    scroll = sideways;
                }
                // Whichever pane is under the pointer takes the wheel; the
                // shared zoom and pan carry the other pane along.
                let hovered = pointer.and_then(|p| {
                    if side && right.contains(p) {
                        Some(right)
                    } else if left.contains(p) {
                        Some(left)
                    } else {
                        None
                    }
                });
                if let Some(pane) = hovered {
                    if scroll.abs() > 0.5 {
                        if shift {
                            if scroll > 0.0 {
                                self.grow(1, false);
                            } else {
                                self.grow(0, false);
                            }
                        } else {
                            let factor = if scroll > 0.0 { 1.15 } else { 1.0 / 1.15 };
                            let old = self.zoom;
                            self.zoom = (self.zoom * factor).clamp(0.02, 32.0);
                            if let Some(p) = pointer {
                                let local = p - (pane.min + self.pan);
                                let k = self.zoom / old;
                                self.pan = (p - pane.min) - local * k;
                            }
                        }
                    }
                }

                let hit = if seam_used {
                    None
                } else if right_resp.clicked() {
                    Some(right_img)
                } else if left_resp.clicked() {
                    Some(left_img)
                } else {
                    None
                };
                if let Some(hit) = hit {
                    if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
                        if hit.contains(p) {
                            let x = ((p.x - hit.min.x) / self.zoom) as isize;
                            let y = ((p.y - hit.min.y) / self.zoom) as isize;
                            if x >= 0 && y >= 0 && (x as usize) < iw && (y as usize) < ih {
                                let (x, y) = (x as usize, y as usize);
                                if self.tool == Tool::Circle {
                                    if let Some(label) = self.brush_label.or(self.marked) {
                                        let cx = x as f64 + 0.5;
                                        let cy = y as f64 + 0.5;
                                        if let Some(ed) = &self.editor {
                                            let hits = ed.components_with_label_in_circle(
                                                label,
                                                cx,
                                                cy,
                                                self.brush_radius() as f64,
                                            );
                                            for id in hits {
                                                if !self.selection.contains(&id) {
                                                    self.selection.push(id);
                                                }
                                            }
                                            self.selection.sort_unstable();
                                        }
                                        self.overlay_tex = None;
                                        self.note("Added matching areas in the circle.");
                                    } else {
                                        self.fail("Click a palette colour first.".to_string());
                                    }
                                } else {
                                    self.select_at(x, y, shift, alt);
                                }
                            }
                        }
                    }
                }

                // Right drag, middle drag or Space + drag moves both panes
                // together. Right drag comes first because it needs no third
                // button and no second hand: a plain two-button mouse and a
                // touchpad can do it.
                let drag = if right_resp.dragged() {
                    Some(right_resp.drag_delta())
                } else if left_resp.dragged() {
                    Some(left_resp.drag_delta())
                } else {
                    None
                };
                if let Some(delta) = drag {
                    let right = right_resp.dragged_by(egui::PointerButton::Secondary)
                        || left_resp.dragged_by(egui::PointerButton::Secondary);
                    let middle = right_resp.dragged_by(egui::PointerButton::Middle)
                        || left_resp.dragged_by(egui::PointerButton::Middle);
                    let space = ui.input(|i| i.key_down(egui::Key::Space));
                    if !seam_used && (right || middle || space) {
                        self.pan += delta;
                    }
                }
            });
    }

    /// Paint one pane: the sheet behind the picture, the picture itself, the
    /// selection and a small caption that says what this pane shows. No view
    /// means the untouched source picture.
    fn paint_pane(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        image_rect: egui::Rect,
        view: Option<ViewMode>,
        caption: &str,
    ) {
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, BG);

        // Checkerboard, so transparency is visible.
        let step = 12.0f32;
        // Only the tiles inside the pane: at 3200 % the picture is as large as a
        // house, and every tile of it would be painted on every frame.
        let seen = image_rect.intersect(rect);
        let skip = |from: f32, to: f32| ((to - from) / step).floor().max(0.0);
        let mut row = skip(image_rect.top(), seen.top()) as i32;
        let mut y = image_rect.top() + row as f32 * step;
        while y < seen.bottom() {
            let mut col = skip(image_rect.left(), seen.left()) as i32;
            let mut x = image_rect.left() + col as f32 * step;
            while x < seen.right() {
                let c = if (row + col) % 2 == 0 {
                    egui::Color32::from_rgb(34, 37, 43)
                } else {
                    egui::Color32::from_rgb(42, 46, 53)
                };
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x.max(rect.left()), y.max(rect.top())),
                        egui::pos2(
                            (x + step).min(image_rect.right()).min(rect.right()),
                            (y + step).min(image_rect.bottom()).min(rect.bottom()),
                        ),
                    ),
                    0.0,
                    c,
                );
                x += step;
                col += 1;
            }
            y += step;
            row += 1;
        }

        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        match view {
            None => {
                // A project whose picture is gone still has its label map.
                if let Some(t) = self.original_tex.as_ref().or(self.raster_tex.as_ref()) {
                    painter.image(t.id(), image_rect, uv, egui::Color32::WHITE);
                }
            }
            Some(ViewMode::Raster) => {
                if let Some(t) = &self.raster_tex {
                    painter.image(t.id(), image_rect, uv, egui::Color32::WHITE);
                }
            }
            Some(ViewMode::Vector) => {
                if let Some(t) = &self.vector_tex {
                    painter.image(t.id(), image_rect, uv, egui::Color32::WHITE);
                }
            }
            Some(ViewMode::Overlay) => {
                if let Some(t) = &self.raster_tex {
                    painter.image(t.id(), image_rect, uv, egui::Color32::WHITE);
                }
                if let Some(t) = &self.vector_tex {
                    painter.image(
                        t.id(),
                        image_rect,
                        uv,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 140),
                    );
                }
            }
        }

        if !self.selection.is_empty() {
            if let Some(t) = &self.overlay_tex {
                painter.image(t.id(), image_rect, uv, egui::Color32::WHITE);
            }
        }

        painter.rect_stroke(image_rect, 0.0f32, egui::Stroke::new(1.0f32, LINE));

        // The caption sits in the corner of the pane, on a soft plate so it
        // stays readable over a bright picture.
        let galley = painter.layout_no_wrap(
            caption.to_string(),
            egui::FontId::proportional(10.5),
            TEXT,
        );
        let plate = egui::Rect::from_min_size(
            rect.min + egui::vec2(10.0, 10.0),
            galley.size() + egui::vec2(14.0, 7.0),
        );
        painter.rect_filled(plate, 10.0f32, egui::Color32::from_rgba_unmultiplied(18, 20, 24, 200));
        painter.rect_stroke(
            plate,
            10.0f32,
            egui::Stroke::new(1.0f32, egui::Color32::from_rgba_unmultiplied(90, 98, 112, 120)),
        );
        painter.galley(plate.min + egui::vec2(7.0, 3.5), galley, TEXT);
    }

    fn rebuild_overlay(&mut self) {
        let Some(ed) = &self.editor else { return };
        let (w, h) = (ed.width, ed.height);
        let mut buf = vec![0u8; w * h * 4];
        if self.selection.is_empty() {
            self.overlay_buf = buf;
            self.overlay_tex = None;
            return;
        }
        let mut include = vec![false; ed.components().len()];
        for &c in &self.selection {
            if (c as usize) < include.len() {
                include[c as usize] = true;
            }
        }
        for y in 0..h {
            for x in 0..w {
                let Some(id) = ed.component_at(x, y) else { continue };
                if !include[id as usize] {
                    continue;
                }
                let edge = x == 0
                    || y == 0
                    || x + 1 >= w
                    || y + 1 >= h
                    || ed.component_at(x - 1, y) != Some(id)
                    || ed.component_at(x + 1, y) != Some(id)
                    || ed.component_at(x, y - 1) != Some(id)
                    || ed.component_at(x, y + 1) != Some(id);
                let o = (y * w + x) * 4;
                if edge {
                    buf[o] = 150;
                    buf[o + 1] = 249;
                    buf[o + 2] = 255;
                    buf[o + 3] = 255;
                } else {
                    buf[o] = 52;
                    buf[o + 1] = 224;
                    buf[o + 2] = 240;
                    buf[o + 3] = 60;
                }
            }
        }
        self.overlay_buf = buf;
        self.overlay_tex = None;
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status")
            .exact_height(28.0)
            .frame(
                egui::Frame::none().fill(PANEL).inner_margin(egui::Margin {
                    left: 14.0,
                    right: 14.0,
                    top: 0.0,
                    bottom: 0.0,
                }),
            )
            .show(ctx, |ui| {
                // One hairline separates the bar from the stage.
                ui.painter().line_segment(
                    [ui.max_rect().left_top(), ui.max_rect().right_top()],
                    egui::Stroke::new(1.0f32, LINE),
                );
                ui.horizontal_centered(|ui| {
                    let colour = if self.warn.is_some() { DANGER } else { DIM };
                    // The hint on the right keeps its place, and a long status
                    // line is cut with an ellipsis instead of running under it.
                    let room = (ui.available_width() - 260.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(room, 18.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(room);
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&self.status).size(11.5).color(colour),
                                )
                                .truncate(true),
                            );
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new("Local \u{00b7} nothing leaves this machine")
                                .size(11.0)
                                .color(FAINT),
                        );
                        if self.editor.is_some() {
                            ui.add_space(14.0);
                            ui.label(
                                egui::RichText::new(format!("{} ms", self.last_ms))
                                    .size(11.0)
                                    .color(FAINT),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                egui::RichText::new(format!("{:.0}%", self.percent()))
                                    .size(11.0)
                                    .monospace()
                                    .color(FAINT),
                            );
                        }
                    });
                });
            });
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        if !self.show_help {
            return;
        }
        let screen = ctx.screen_rect();
        egui::Window::new("Keyboard & mouse")
            .open(&mut self.show_help)
            .collapsible(false)
            .resizable(false)
            .default_width(430.0)
            .min_width(430.0)
            .default_pos(egui::pos2(
                (screen.width() - 420.0) / 2.0,
                (screen.height() - 520.0) / 2.0,
            ))
            .show(ctx, |ui| {
                let groups: [(&str, &[(&str, &str)]); 3] = [
                    (
                        "Tools",
                        &[
                            ("V", "select an area"),
                            ("B", "circle colour"),
                            ("E", "edge fix"),
                            ("X", "remove"),
                            ("G", "remove the background"),
                        ],
                    ),
                    (
                        "Mouse",
                        &[
                            ("click", "select an area"),
                            ("shift + click", "add an area"),
                            ("alt + click", "remove an area"),
                            ("scroll", "zoom around the pointer"),
                            ("shift + scroll", "grow / shrink the selection"),
                            ("right drag", "pan"),
                            ("drag the seam", "compare original and result"),
                            ("space + drag", "pan"),
                            ("middle drag", "pan"),
                        ],
                    ),
                    (
                        "Keys",
                        &[
                            ("M", "merge the selection"),
                            ("H", "select the holes inside the selection"),
                            ("\u{2190} / \u{2192}", "move the compare seam"),
                            ("delete", "remove the selected areas"),
                            ("shift + delete", "remove the marked colour"),
                            ("ctrl + Z", "undo"),
                            ("ctrl + shift + Z", "redo"),
                            ("ctrl + O", "open an image"),
                            ("ctrl + V", "paste a picture or files"),
                            ("ctrl + S", "export the SVG next to the picture"),
                            ("ctrl + E", "export the SVG somewhere else"),
                            ("ctrl + shift + C", "copy the SVG as text"),
                            ("ctrl + shift + S", "save the session as a project"),
                            ("1 / 2 / 3", "raster / overlay / vector"),
                            ("C", "compare with the original"),
                            ("+ / \u{2212} / 0", "zoom in / out / fit"),
                            ("esc", "clear the selection"),
                            ("F1 or ?", "this window"),
                        ],
                    ),
                ];
                for (i, (title, rows)) in groups.iter().enumerate() {
                    if i > 0 {
                        ui.add_space(14.0);
                    }
                    ui.label(
                        egui::RichText::new(title.to_uppercase())
                            .size(10.5)
                            .strong()
                            .color(DIM),
                    );
                    ui.add_space(4.0);
                    egui::Grid::new(format!("shortcuts-{i}"))
                        .num_columns(2)
                        .min_col_width(160.0)
                        .spacing([22.0, 5.0])
                        .show(ui, |ui| {
                            for (key, action) in rows.iter() {
                                ui.label(
                                    egui::RichText::new(*key)
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT)
                                        .background_color(CARD),
                                );
                                ui.label(egui::RichText::new(*action).size(12.5).color(DIM));
                                ui.end_row();
                            }
                        });
                }
            });
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let screen = ctx.screen_rect();
        egui::Window::new("About png2svg")
            .open(&mut self.show_about)
            .collapsible(false)
            .resizable(false)
            .default_width(340.0)
            .min_width(340.0)
            .default_pos(egui::pos2(
                (screen.width() - 340.0) / 2.0,
                (screen.height() - 240.0) / 2.0,
            ))
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("png2svg").size(20.0).strong());
                ui.add_space(2.0);
                ui.label(
                    egui::RichText::new(format!("Version {}", env!("CARGO_PKG_VERSION")))
                        .size(12.0)
                        .color(DIM),
                );
                ui.add_space(12.0);
                ui.label("PNG, JPEG and BMP to SVG, entirely on this machine.");
                ui.label("No upload, no account, no telemetry.");
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new("MIT license \u{00b7} made with Rust")
                        .size(11.5)
                        .color(DIM),
                );
            });
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (ctrl, shift) = ctx.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        let pressed = |key| ctx.input(|i| i.key_pressed(key));
        // A key typed into a value box belongs to the box.
        let typing = ctx.wants_keyboard_input();
        let (mut paste, mut copy, mut question) = (false, false, false);
        ctx.input(|i| {
            for event in &i.events {
                match event {
                    // egui keeps the press of Ctrl+V to itself and hands out
                    // text only, so the release is what tells of a paste.
                    egui::Event::Key { key: egui::Key::V, pressed, .. } => {
                        paste |= !pressed && !self.v_down;
                        self.v_down = *pressed;
                    }
                    egui::Event::Copy => copy = shift,
                    egui::Event::Text(text) => question |= text == "?",
                    _ => {}
                }
            }
        });
        if pressed(egui::Key::F1) || (question && !typing) {
            self.show_help = !self.show_help;
        }
        if self.loading.is_some() {
            // The picture is about to be replaced: an edit now would be lost.
            let opening = self.loading.as_ref().map_or(false, |l| l.again.is_none());
            if opening && pressed(egui::Key::Escape) {
                self.loading = None;
                self.note("Cancelled.");
            }
            return;
        }
        if paste && !typing {
            self.paste();
            return;
        }
        if copy && !typing {
            self.copy_svg(ctx);
            return;
        }
        if ctrl {
            if pressed(egui::Key::Z) && !typing {
                if shift {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            if pressed(egui::Key::Y) && !typing {
                self.redo();
            }
            if pressed(egui::Key::O) {
                self.open_dialog();
            }
            if pressed(egui::Key::E) {
                self.export();
            }
            if pressed(egui::Key::S) {
                if shift {
                    self.save_project_as();
                } else {
                    self.quick_export();
                }
            }
            return;
        }
        if typing {
            return;
        }
        for (key, view) in [
            (egui::Key::Num1, ViewMode::Raster),
            (egui::Key::Num2, ViewMode::Overlay),
            (egui::Key::Num3, ViewMode::Vector),
        ] {
            if pressed(key) {
                self.view = view;
            }
        }
        if pressed(egui::Key::C) {
            self.compare = !self.compare;
        }
        if pressed(egui::Key::G) {
            self.remove_background();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::V)) {
            self.tool = Tool::Select;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::B)) {
            self.tool = Tool::Circle;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::E)) {
            self.tool = Tool::EdgeFix;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::X)) {
            self.tool = Tool::Remove;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::M)) {
            self.merge_selection();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::H)) {
            self.select_holes();
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
            if shift {
                self.remove_colour();
            } else {
                self.remove_selection();
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.selection.clear();
            self.seed = None;
            self.growth.clear();
            self.overlay_tex = None;
        }
        // The compare seam takes keys as well, so it can be placed without
        // aiming at a two-pixel line: one step per press, ten with Shift.
        if self.compare {
            let step = if shift { 0.1 } else { 0.02 };
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                self.wipe = (self.wipe - step).clamp(0.03, 0.97);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
                self.wipe = (self.wipe + step).clamp(0.03, 0.97);
            }
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)) {
            self.zoom_to(self.zoom * 1.25);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Minus)) {
            self.zoom_to(self.zoom / 1.25);
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Num0)) {
            self.fit_pending = true;
        }
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }
}

impl EditorApp {
    /// One frame of the window.
    ///
    /// Separate from `eframe::App::update` so a test can draw the real window
    /// with nothing but an `egui::Context`.
    /// Save one screenshot of the window, when `PNG2SVG_SHOT` is set.
    fn shot_tick(&mut self, ctx: &egui::Context) {
        let Some(target) = self.shot_target.clone() else {
            return;
        };
        if self.shot_done {
            return;
        }
        // Paint a few frames first: fonts, textures and a loaded picture all
        // arrive after the first one.
        self.shot_frames += 1;
        if self.shot_frames < 8 || self.loading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
            return;
        }
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        match shot {
            Some(image) => {
                self.shot_done = true;
                if let Err(e) = write_bmp(&target, &image) {
                    eprintln!("shot: {e}");
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            None => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
    }

    fn frame(&mut self, ctx: &egui::Context) {
        self.poll_load(ctx);
        self.shot_tick(ctx);
        // Dev hook: `PNG2SVG_SHOT_PREVIEW=1` opens the preview, so a screenshot
        // can show it without a click.
        if self.preview.is_none()
            && self.editor.is_some()
            && std::env::var_os("PNG2SVG_SHOT_PREVIEW").is_some()
        {
            self.open_preview();
        }
        let title = match &self.input {
            Some(path) => format!(
                "{} \u{2014} png2svg",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
            None => "png2svg".to_string(),
        };
        if self.window_title != title {
            self.window_title = title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
        }
        // Two starts after a hard kill once left the window white until the
        // user clicked. A repaint that runs on its own for the first seconds
        // covers that case, then stops - it costs nothing when all is well.
        if self.started.elapsed() < std::time::Duration::from_secs(3) {
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
        }
        if !self.restore_checked {
            self.check_restore();
        }
        self.autosave_tick();
        // A deliberate close keeps the copy when work is not saved, so the next
        // start can offer it; a saved project already has its own file.
        if ctx.input(|i| i.viewport().close_requested()) {
            self.save_window(ctx);
            let version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
            if version != self.saved_version {
                if let Some(project) = self.collect_project() {
                    let _ = crate::project::save_autosave(&project);
                }
            }
        }
        self.shortcuts(ctx);
        self.batch_tick(ctx);
        self.poll_update(ctx);

        // Drag and drop from Explorer.
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let dropped: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
        self.open_paths(&dropped);

        self.top_bar(ctx);
        self.status_bar(ctx);
        self.tool_rail(ctx);
        self.side_panel(ctx);
        self.canvas(ctx);
        self.batch_window(ctx);
        self.preview_window(ctx);
        self.update_banner(ctx);
        self.help_window(ctx);
        self.about_window(ctx);
        self.restore_banner(ctx);
        self.toast_window(ctx);
        self.loading_window(ctx);
        self.drop_hint(ctx);
    }
}

// ------------------------------------------------------------------ raster ----

/// The settings the window opens with.
///
/// Tuned on the fixtures in `testdata`: tracing at 2x with a little blur turns
/// the pixel staircase of a curve into a smooth edge, and a tight fit error
/// keeps the curve on the shape instead of floating over it. A large `min_area`
/// and `despeckle` drop the slivers a hand-made drawing would not have. Every
/// value is still a slider, and the user's own values survive a re-trace.
/// The settings that decide the label map.
///
/// A preset whose bundle leaves all of these alone is a pure re-trace: the
/// components stay, so every merge the user made stays too.
fn quantise_key(
    cfg: &Config,
) -> (
    crate::quantize::Mode,
    usize,
    u8,
    u32,
    u8,
    usize,
    Vec<crate::image::Rgba>,
) {
    (
        cfg.mode,
        cfg.colors,
        cfg.alpha_threshold,
        cfg.kmeans,
        cfg.color_precision,
        cfg.despeckle,
        cfg.palette.clone(),
    )
}

/// `logo` -> `Logo`: the preset buttons are sentence case, like the panel.
fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn tuned_cfg() -> Config {
    let mut cfg = Config::default();
    cfg.fit_error = 3.0;
    // Two neighbouring layers meet along a shared edge, and the renderer leaves
    // a light hairline there; a same-colour stroke of under a pixel closes it.
    cfg.seam_cover = 0.4;
    // A tight fit error cuts a smooth arc into short curves. This puts the ones
    // back together that one curve can hold to within a fifth of a pixel.
    cfg.simplify = 0.2;
    cfg.corner_deg = 55.0;
    cfg.splice_deg = 35.0;
    cfg.length_threshold = 2.5;
    cfg.min_area = 6.0;
    cfg.despeckle = 6;
    cfg
}

/// The pan that puts `spot` (in image pixels) in the middle of a pane.
///
/// The image starts at `pane.min + pan`, so a point sits at
/// `pan + spot * zoom` from the pane corner; the middle of the pane is half its
/// size. Split out of the canvas so the arithmetic can be checked without a
/// window.
fn pan_to_centre(pane: egui::Vec2, spot: (f32, f32), zoom: f32) -> egui::Vec2 {
    pane / 2.0 - egui::vec2(spot.0, spot.1) * zoom
}

/// Write a screenshot as an uncompressed 24-bit BMP.
/// The camera, the image size and the model, as one number: the preview draws
/// a new picture only when it changes.
fn view_key(view: &crate::view3d::View, px: [usize; 2], tris: usize, samples: usize) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    view.yaw.to_bits().hash(&mut h);
    view.pitch.to_bits().hash(&mut h);
    view.zoom.to_bits().hash(&mut h);
    px.hash(&mut h);
    tris.hash(&mut h);
    samples.hash(&mut h);
    h.finish()
}

fn write_bmp(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let (w, h) = (image.size[0], image.size[1]);
    let row = w * 3;
    let pad = (4 - row % 4) % 4;
    let data_len = (row + pad) * h;
    let mut out = Vec::with_capacity(54 + data_len);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = image.pixels[y * w + x];
            out.extend_from_slice(&[p.b(), p.g(), p.r()]);
        }
        out.extend(std::iter::repeat(0u8).take(pad));
    }
    std::fs::write(path, out)
}

/// The whole pipeline for one picture: prepare, quantise, trace, preview.
///
/// A free function, because the load runs it on a worker thread: the window
/// keeps drawing while a 4000 x 6000 photo is traced.
fn build_document(
    image: &Image,
    mut cfg: Config,
    upscale: u32,
    denoise: f64,
    colors: usize,
    title: Option<&str>,
    auto: bool,
) -> Built {
    let started = std::time::Instant::now();
    cfg.upscale = upscale;
    cfg.denoise = denoise;
    let plan = auto.then(|| crate::auto::plan(image));
    let colors = match &plan {
        Some(plan) => {
            plan.apply(&mut cfg);
            cfg.preset = None;
            plan.colors
        }
        None => colors,
    };
    // A trace above 1:1 resamples the picture, and the interpolation invents
    // ramp pixels along every edge. Without a blur first, those ramps become
    // thin rings in their own colour: 94 paths on a four-shape logo at 2x,
    // 5 paths with a blur of 0.8. So the blur floor follows the factor.
    if cfg.upscale >= 2 {
        let floor = 0.4 * cfg.upscale as f64;
        if cfg.denoise < floor {
            cfg.denoise = floor;
        }
    }
    let t = std::time::Instant::now();
    let (source, prepared_cfg) = crate::pipeline::prepare(image, &cfg);
    crate::pipeline::timing("prepare", t);
    let t = std::time::Instant::now();
    let q = crate::quantize::quantize(&source, &prepared_cfg.qopts(colors));
    crate::pipeline::timing("quantise", t);
    let editor = Editor::new(&q);
    let mut ring_cache = crate::pipeline::RingCache::default();
    let t = std::time::Instant::now();
    let (svg, layers) = crate::pipeline::render_from_cached(
        &editor.labels,
        &editor.palette,
        editor.width,
        editor.height,
        &prepared_cfg,
        title,
        editor.version(),
        &mut ring_cache,
    );
    crate::pipeline::timing("svg", t);
    let t = std::time::Instant::now();
    let geometry = crate::pipeline::analyse(&layers, editor.width, editor.height);
    crate::pipeline::timing("analyse", t);
    let raster_buf = raster_from(&editor);
    let vs = vector_scale(editor.width, editor.height);
    let t = std::time::Instant::now();
    let vector_buf = rasterize_layers(&layers, editor.width, editor.height, vs);
    crate::pipeline::timing("vector", t);
    let t = std::time::Instant::now();
    let quality =
        crate::quality::compare(&source.pixels, &vector_buf, editor.width, editor.height, vs);
    crate::pipeline::timing("quality", t);
    Built {
        original: image.clone(),
        source,
        cfg,
        trace_cfg: prepared_cfg,
        editor,
        svg,
        geometry,
        raster_buf,
        vector_buf,
        vector_size: (q.width * vs, q.height * vs),
        quality,
        ring_cache,
        layers,
        ms: started.elapsed().as_millis(),
        plan,
    }
}

fn raster_from(ed: &Editor) -> Vec<u8> {
    let mut buf = vec![0u8; ed.width * ed.height * 4];
    for (i, &l) in ed.labels.iter().enumerate() {
        if l < 0 {
            continue;
        }
        if let Some(c) = ed.palette.get(l as usize) {
            let o = i * 4;
            buf[o] = c.r;
            buf[o + 1] = c.g;
            buf[o + 2] = c.b;
            buf[o + 3] = c.a;
        }
    }
    buf
}

/// What a rail button draws. A drawn shape instead of a letter: the default
/// font has no icon glyphs, and a box glyph in a rail is worse than a letter,
/// but a shape says what the tool does at a glance.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Icon {
    /// Selecting areas: a marquee.
    Select,
    /// Growing a colour: the ring it covers.
    Circle,
    /// Pulling an edge into shape: a curve with a handle at each end.
    Edge,
    /// Deleting: an eraser.
    Remove,
    /// The transparent area at the border: a frame with a checkerboard.
    Background,
}

/// One square button on the tool rail. The word lives in the tooltip.
fn rail_button(ui: &mut egui::Ui, size: f32, icon: Icon, on: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let fill = if on {
            ACCENT
        } else if hovered {
            CARD_HOVER
        } else {
            CARD
        };
        ui.painter().rect_filled(rect, 8.0, fill);
        let colour = if on {
            egui::Color32::WHITE
        } else if hovered {
            TEXT
        } else {
            DIM
        };
        draw_tool_icon(ui.painter(), rect, icon, colour);
    }
    response
}

/// Draw one tool icon into a square, in a single colour. Only strokes and
/// convex fills, so every shape tessellates the same way at any size.
fn draw_tool_icon(painter: &egui::Painter, rect: egui::Rect, icon: Icon, colour: egui::Color32) {
    let centre = rect.center();
    let p = |x: f32, y: f32| centre + egui::vec2(x, y);
    let stroke = egui::Stroke::new(1.6_f32, colour);
    let thin = egui::Stroke::new(1.3_f32, colour);
    match icon {
        Icon::Select => {
            // A dashed square, the way a selection is drawn, with the point the
            // click lands on in the middle.
            let half = 8.0;
            let (dash, gap) = (3.0, 2.6);
            for (a, b) in [
                (p(-half, -half), p(half, -half)),
                (p(half, -half), p(half, half)),
                (p(half, half), p(-half, half)),
                (p(-half, half), p(-half, -half)),
            ] {
                let length = (b - a).length();
                let dir = (b - a) / length.max(0.001);
                let mut at = 0.0;
                while at < length {
                    let end = (at + dash).min(length);
                    painter.line_segment([a + dir * at, a + dir * end], thin);
                    at += dash + gap;
                }
            }
            painter.circle_filled(centre, 1.8, colour);
        }
        Icon::Circle => {
            painter.circle_stroke(centre, 7.6, stroke);
            painter.circle_filled(centre, 2.6, colour);
        }
        Icon::Edge => {
            // A curve with a handle at each end: the edge as the tool leaves it.
            let (a, b) = (p(-8.0, 6.0), p(8.0, -6.0));
            let (c1, c2) = (p(-2.0, 6.0), p(2.0, -6.0));
            let mut points = Vec::with_capacity(17);
            for i in 0..=16 {
                let t = i as f32 / 16.0;
                let u = 1.0 - t;
                let x = u * u * u * a.x + 3.0 * u * u * t * c1.x + 3.0 * u * t * t * c2.x + t * t * t * b.x;
                let y = u * u * u * a.y + 3.0 * u * u * t * c1.y + 3.0 * u * t * t * c2.y + t * t * t * b.y;
                points.push(egui::pos2(x, y));
            }
            painter.add(egui::Shape::line(points, stroke));
            for handle in [a, b] {
                painter.rect_filled(
                    egui::Rect::from_center_size(handle, egui::vec2(3.4, 3.4)),
                    1.0,
                    colour,
                );
            }
        }
        Icon::Remove => {
            // A bin: lid, handle and body. Removing is throwing away, and a
            // bin says that faster than an eraser says it.
            painter.line_segment([p(-7.0, -5.0), p(7.0, -5.0)], stroke);
            painter.add(egui::Shape::line(
                vec![p(-2.6, -5.0), p(-2.6, -7.2), p(2.6, -7.2), p(2.6, -5.0)],
                thin,
            ));
            painter.add(egui::Shape::convex_polygon(
                vec![p(-5.2, -3.2), p(5.2, -3.2), p(4.0, 7.6), p(-4.0, 7.6)],
                egui::Color32::TRANSPARENT,
                stroke,
            ));
            painter.line_segment([p(-1.6, -0.6), p(-1.6, 5.0)], thin);
            painter.line_segment([p(1.6, -0.6), p(1.6, 5.0)], thin);
        }
        Icon::Background => {
            // A frame with a checkerboard: the transparent area at the border.
            painter.rect_stroke(
                egui::Rect::from_center_size(centre, egui::vec2(17.0, 17.0)),
                2.0,
                thin,
            );
            for (dx, dy) in [(-4.2, -4.2), (4.2, 4.2)] {
                painter.rect_filled(
                    egui::Rect::from_center_size(p(dx, dy), egui::vec2(7.0, 7.0)),
                    0.0,
                    colour,
                );
            }
        }
    }
}

/// A slider over an `f64` field.
///
/// egui's `Slider` only speaks `f32`; without this it silently falls back to
/// that conversion and says so on every single one. Converting here keeps the
/// engine's own `f64` config values, which is where the precision belongs.
/// A collapsible section: one row with a chevron and a small title, then the
/// controls under it. The open state is remembered for the running window, so
/// a user who folds a group away finds it folded the next time.
/// Every section of the properties column, in the order it is drawn. The file
/// that keeps the window keeps which of them are folded away.
const SECTION_TITLES: [&str; 9] = [
    "Start",
    "Document",
    "Presets",
    "Selection",
    "Palette",
    "Vectorize",
    "Output",
    "3D print",
    "Quality",
];

/// Where the open state of one section lives. The plain title, not a nested id,
/// so the app can seed it at start and read it back when it saves the window.
fn section_id(title: &str) -> egui::Id {
    egui::Id::new(("panel-section", title))
}

fn section<R>(
    ui: &mut egui::Ui,
    title: &str,
    default_open: bool,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let id = section_id(title);
    let mut open: bool = ui.data(|d| d.get_temp(id)).unwrap_or(default_open);
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 32.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = response.hovered();
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(
                rect.shrink2(egui::vec2(2.0, 2.0)),
                RADIUS,
                CARD.gamma_multiply(0.55),
            );
        }
        let (cx, cy) = (rect.left() + 8.0, rect.center().y);
        let stroke = egui::Stroke::new(1.6f32, if hovered { TEXT } else { DIM });
        if open {
            painter.line_segment(
                [egui::pos2(cx, cy - 2.0), egui::pos2(cx + 4.0, cy + 2.0)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(cx + 4.0, cy + 2.0), egui::pos2(cx + 8.0, cy - 2.0)],
                stroke,
            );
        } else {
            painter.line_segment(
                [egui::pos2(cx, cy - 4.0), egui::pos2(cx + 4.0, cy)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(cx + 4.0, cy), egui::pos2(cx, cy + 4.0)],
                stroke,
            );
        }
        painter.text(
            egui::pos2(rect.left() + 22.0, cy),
            egui::Align2::LEFT_CENTER,
            title.to_uppercase(),
            egui::FontId::proportional(10.5),
            if hovered { TEXT } else { DIM },
        );
        painter.line_segment(
            [
                egui::pos2(rect.left(), rect.bottom()),
                egui::pos2(rect.right(), rect.bottom()),
            ],
            egui::Stroke::new(1.0f32, LINE),
        );
    }
    if response.clicked() {
        open = !open;
        ui.data_mut(|d| d.insert_temp(id, open));
    }
    if open {
        ui.add_space(8.0);
        let out = add(ui);
        ui.add_space(4.0);
        Some(out)
    } else {
        None
    }
}

/// Label and value on one line, the slider under it. Every parameter in the
/// panel uses this row, so the whole column lines up.
fn slider_row(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut f64,
    min: f64,
    max: f64,
    decimals: usize,
    suffix: &str,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.label(egui::RichText::new(label).size(12.5).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut shown = *value;
            let speed = ((max - min) / 200.0).max(0.01);
            let drag = ui.add(
                egui::DragValue::new(&mut shown)
                    .speed(speed)
                    .clamp_range(min..=max)
                    .fixed_decimals(decimals)
                    .suffix(suffix),
            );
            if drag.changed() {
                *value = shown;
                changed = true;
            }
        });
    });
    let mut shown = *value as f32;
    ui.spacing_mut().slider_width = ui.available_width();
    let slider = ui.add(egui::Slider::new(&mut shown, min as f32..=max as f32).show_value(false));
    if slider.changed() {
        *value = shown as f64;
        changed = true;
    }
    changed
}

/// A read-only row: the name in dim, the value on the right.
fn stat_row(ui: &mut egui::Ui, label: &str, value: &str, loud: bool) {
    // Painted, not laid out: a nested layout adds one item gap at the end and
    // the value then stands past the edge every other row follows.
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 20.0),
        egui::Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let value_colour = if loud { WARN } else { TEXT };
    let value_font = egui::FontId::monospace(12.0);
    // The value keeps its right edge at every column width. Only a value wider
    // than the whole row is trimmed, and then with an ellipsis, never cut.
    let mut value_galley =
        painter.layout_no_wrap(value.to_owned(), value_font.clone(), value_colour);
    if value_galley.size().x > rect.width() {
        value_galley = painter.layout_job(fit_one_line(
            value,
            value_font,
            value_colour,
            rect.width(),
        ));
    }
    let value_left = rect.right() - value_galley.size().x;
    // The name gives way first: a long file name must not push the value out.
    let room = (value_left - rect.left() - 8.0).max(0.0);
    if room >= 10.0 {
        let name = painter.layout_job(fit_one_line(
            label,
            egui::FontId::proportional(12.0),
            DIM,
            room,
        ));
        painter.galley(
            egui::pos2(rect.left(), rect.center().y - name.size().y / 2.0),
            name,
            DIM,
        );
    }
    painter.galley(
        egui::pos2(value_left, rect.center().y - value_galley.size().y / 2.0),
        value_galley,
        value_colour,
    );
}

/// One line of text that stops at `width` with an ellipsis instead of running
/// under the edge of a narrow column.
fn fit_one_line(
    text: &str,
    font: egui::FontId,
    colour: egui::Color32,
    width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
    job.wrap = egui::text::TextWrapping {
        max_width: width.max(1.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('\u{2026}'),
        ..Default::default()
    };
    job
}

/// One choice out of a few, drawn as one connected control.
fn segmented(ui: &mut egui::Ui, items: &[(&str, &str)], current: usize) -> Option<usize> {
    let mut picked = None;
    egui::Frame::none()
        .fill(CARD)
        .rounding(RADIUS)
        .inner_margin(egui::Margin::same(2.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(2.0, 2.0);
            ui.horizontal(|ui| {
                for (i, (label, hint)) in items.iter().enumerate() {
                    let on = i == current;
                    let text = egui::RichText::new(*label).size(12.0).color(if on {
                        egui::Color32::WHITE
                    } else {
                        DIM
                    });
                    let button = egui::Button::new(text)
                        .rounding(RADIUS - 2.0)
                        .fill(if on { ACCENT } else { egui::Color32::TRANSPARENT })
                        .min_size(egui::vec2(0.0, 22.0));
                    if ui.add(button).on_hover_text(*hint).clicked() && !on {
                        picked = Some(i);
                    }
                }
            });
        });
    picked
}

/// Menus read as words, not as buttons: the bar stays quiet until the pointer
/// arrives.
fn flat_menu_style(ui: &mut egui::Ui) {
    let v = ui.visuals_mut();
    v.widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    v.widgets.inactive.bg_fill = egui::Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, DIM);
    v.widgets.hovered.weak_bg_fill = CARD;
    v.widgets.hovered.bg_fill = CARD;
    v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
    v.widgets.active.weak_bg_fill = CARD;
    v.widgets.active.bg_fill = CARD;
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
}

/// One item of a menu: the label, its key on the right, a hint on hover.
fn menu_item(
    ui: &mut egui::Ui,
    label: &str,
    shortcut: &str,
    hint: &str,
    enabled: bool,
) -> bool {
    let button = egui::Button::new(
        egui::RichText::new(label)
            .size(13.0)
            .color(if enabled { TEXT } else { FAINT }),
    )
    .shortcut_text(egui::RichText::new(shortcut).size(11.0).color(FAINT))
    .fill(egui::Color32::TRANSPARENT)
    .min_size(egui::vec2(232.0, 26.0));
    let response = ui.add_enabled(enabled, button);
    if hint.is_empty() {
        response.clicked()
    } else {
        response.on_hover_text(hint).clicked()
    }
}

/// A small arrow for the history buttons: a line and a head.
fn history_button(ui: &mut egui::Ui, back: bool, enabled: bool, hint: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::click());
    let hovered = response.hovered() && enabled;
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if hovered {
            painter.rect_filled(rect, RADIUS, CARD);
        }
        let colour = if !enabled {
            FAINT.gamma_multiply(0.7)
        } else if hovered {
            TEXT
        } else {
            DIM
        };
        let y = rect.center().y;
        let (x0, x1) = (rect.left() + 8.0, rect.right() - 8.0);
        painter.line_segment([egui::pos2(x0, y), egui::pos2(x1, y)], egui::Stroke::new(1.6f32, colour));
        let head_x = if back { x0 } else { x1 };
        let dir = if back { 1.0 } else { -1.0 };
        painter.line_segment(
            [egui::pos2(head_x, y), egui::pos2(head_x + 4.0 * dir, y - 4.0)],
            egui::Stroke::new(1.6f32, colour),
        );
        painter.line_segment(
            [egui::pos2(head_x, y), egui::pos2(head_x + 4.0 * dir, y + 4.0)],
            egui::Stroke::new(1.6f32, colour),
        );
    }
    response.on_hover_text(hint).clicked() && enabled
}

fn apply_style(ctx: &egui::Context, dark: bool) {
    let mut style = (*ctx.style()).clone();
    let visuals = if dark {
        let mut v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.faint_bg_color = CARD;
        v.widgets.inactive.bg_fill = CARD;
        v.widgets.inactive.weak_bg_fill = CARD;
        v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0f32, LINE);
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
        v.widgets.hovered.bg_fill = egui::Color32::from_rgb(42, 48, 58);
        v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(42, 48, 58);
        v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0f32, ACCENT);
        v.widgets.active.bg_fill = ACCENT;
        v.selection.bg_fill = ACCENT.linear_multiply(0.45);
        v.selection.stroke = egui::Stroke::new(1.0f32, TEXT);
        v.window_stroke = egui::Stroke::new(1.0f32, LINE);
        v
    } else {
        let mut v = egui::Visuals::light();
        v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, egui::Color32::from_rgb(30, 34, 40));
        v
    };
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    style.spacing.slider_width = 160.0;
    style.spacing.indent = 14.0;
    style.spacing.interact_size.y = ROW;
    style.spacing.scroll.bar_width = 10.0;
    // A thin rail and a small handle: the default rail is a heavy bar with a
    // big knob, and seven of them in a column shout.
    style.spacing.slider_rail_height = 4.0;
    style.visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0f32, TEXT);
    style.visuals.window_rounding = egui::Rounding::same(10.0);
    style.visuals.menu_rounding = egui::Rounding::same(10.0);
    style.visuals.widgets.noninteractive.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.inactive.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.hovered.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.active.rounding = egui::Rounding::same(RADIUS);
    style.visuals.widgets.open.rounding = egui::Rounding::same(RADIUS);
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::proportional(13.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::proportional(13.0),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::proportional(11.5),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::proportional(15.0),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::monospace(12.5),
    );
    ctx.set_style(style);
}

// -------------------------------------------------------------------- run ----

/// 64 x 64 RGBA pixels, generated from assets/icon.ico. The window passes it to
/// the taskbar button; the same icon is compiled into the executable, so
/// Explorer shows it as well.
const ICON_RGBA: &[u8] = include_bytes!("../assets/icon-64.rgba");
const ICON_SIDE: usize = 64;

fn window_icon() -> egui::IconData {
    egui::IconData {
        rgba: ICON_RGBA.to_vec(),
        width: ICON_SIDE as u32,
        height: ICON_SIDE as u32,
    }
}

/// What the next start should remember about this window.
///
/// A maximised window shows the screen, not the shape the user chose, so its
/// size is kept from the last start; its corner belongs to the screen, so the
/// place is kept only while the window is not maximised.
fn window_state(
    inner: Option<egui::Rect>,
    outer: Option<egui::Rect>,
    maximized: Option<bool>,
    previous: crate::window::WindowState,
) -> crate::window::WindowState {
    let maximized = maximized.unwrap_or(false);
    let mut state = previous;
    if !maximized {
        if let Some(inner) = inner {
            if inner.width() >= crate::window::MIN_WIDTH
                && inner.height() >= crate::window::MIN_HEIGHT
            {
                state.width = inner.width();
                state.height = inner.height();
            }
        }
        if let Some(outer) = outer {
            state.x = Some(outer.min.x);
            state.y = Some(outer.min.y);
        }
    }
    state.maximized = maximized;
    state
}

pub fn run(input: Option<PathBuf>) -> Result<(), String> {
    let remembered = crate::window::load();
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([remembered.width, remembered.height])
        .with_min_inner_size([crate::window::MIN_WIDTH, crate::window::MIN_HEIGHT])
        .with_maximized(remembered.maximized)
        .with_title("png2svg")
        .with_icon(std::sync::Arc::new(window_icon()));
    if let Some((x, y)) = remembered.sane_pos() {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let panel_width = remembered.panel_width;
    eframe::run_native(
        "png2svg",
        options,
        Box::new(move |cc| Box::new(EditorApp::new(cc, input, panel_width))),
    )
    .map_err(|e| format!("cannot start the window: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::Cubic;
    use crate::preview::flatten_ring;
    use crate::svg::Ring;
    use crate::curve::Pt;
    use crate::image::Rgba;

    #[test]
    fn a_polygon_ring_is_rasterised_with_the_even_odd_rule() {
        let ring = Ring::Polygon(vec![
            crate::trace::Point::from((1.0, 1.0)),
            crate::trace::Point::from((5.0, 1.0)),
            crate::trace::Point::from((5.0, 5.0)),
            crate::trace::Point::from((1.0, 5.0)),
        ]);
        let layers = vec![Layer {
            color: Rgba::new(255, 0, 0, 255),
            gradient: None,
            rings: vec![ring],
        }];
        let buf = rasterize_layers(&layers, 8, 8, 1);
        let at = |x: usize, y: usize| buf[(y * 8 + x) * 4 + 3];
        assert_eq!(at(0, 0), 0, "outside stays transparent");
        assert_eq!(at(3, 3), 255, "inside is filled");
    }

    #[test]
    fn a_finer_raster_keeps_the_shape_and_the_edges_sharper() {
        // A 45 degree edge: at 1:1 it is one stair per pixel, at 3:1 the same
        // edge has three times as many, smaller stairs.
        let ring = Ring::Polygon(vec![
            crate::trace::Point::from((0.0, 0.0)),
            crate::trace::Point::from((8.0, 8.0)),
            crate::trace::Point::from((0.0, 8.0)),
        ]);
        let layers = vec![Layer {
            color: Rgba::new(0, 0, 255, 255),
            gradient: None,
            rings: vec![ring],
        }];
        let coarse = rasterize_layers(&layers, 8, 8, 1);
        let fine = rasterize_layers(&layers, 8, 8, 3);
        assert_eq!(coarse.len(), 8 * 8 * 4);
        assert_eq!(fine.len(), 24 * 24 * 4, "the buffer grows with the scale");
        let filled = |buf: &[u8], w: usize| {
            (0..w * w).filter(|i| buf[i * 4 + 3] == 255).count()
        };
        let c = filled(&coarse, 8) as f64;
        let f = filled(&fine, 24) as f64;
        // Same triangle, nine times the pixels.
        assert!(
            (f / c - 9.0).abs() < 1.5,
            "area should scale with the square: {c} -> {f}"
        );
    }

    #[test]
    fn a_cubic_chain_is_flattened_into_points() {
        let chain: Vec<Cubic> = vec![[
            Pt::new(0.0, 0.0),
            Pt::new(1.0, 0.0),
            Pt::new(2.0, 1.0),
            Pt::new(2.0, 2.0),
        ]];
        let points = flatten_ring(&Ring::Cubic(chain));
        assert_eq!(points.len(), 8);
        assert!((points[0].0).abs() < 1e-9);
        assert!((points[7].0 - 2.0).abs() < 1e-9);
        assert!((points[7].1 - 2.0).abs() < 1e-9);
    }

    /// The preview must show the ramp the SVG contains, not the flat colour
    /// behind it.
    #[test]
    fn the_preview_paints_a_gradient() {
        let ring = Ring::Polygon(vec![
            crate::trace::Point::from((0.0, 0.0)),
            crate::trace::Point::from((8.0, 0.0)),
            crate::trace::Point::from((8.0, 8.0)),
            crate::trace::Point::from((0.0, 8.0)),
        ]);
        let layers = vec![Layer {
            color: Rgba::new(0, 0, 0, 255),
            gradient: Some(crate::gradient::Gradient {
                shape: crate::gradient::Shape::Linear {
                    x1: 0.0,
                    y1: 0.0,
                    x2: 8.0,
                    y2: 0.0,
                },
                stops: vec![
                    (0.0, Rgba::new(0, 0, 0, 255)),
                    (1.0, Rgba::new(255, 255, 255, 255)),
                ],
            }),
            rings: vec![ring],
        }];
        let buf = rasterize_layers(&layers, 8, 8, 1);
        let at = |x: usize, y: usize| buf[(y * 8 + x) * 4];
        assert!(at(1, 4) < 80, "the left side is dark: {}", at(1, 4));
        assert!(at(6, 4) > 180, "the right side is bright: {}", at(6, 4));
        assert!(at(1, 4) < at(6, 4), "the ramp runs left to right");
    }

    /// The preview buffer must carry the alpha of a translucent layer, so the
    /// checkerboard behind the picture shows through exactly as in the file.
    #[test]
    fn the_preview_keeps_transparency() {
        let ring = Ring::Polygon(vec![
            crate::trace::Point::from((2.0, 2.0)),
            crate::trace::Point::from((6.0, 2.0)),
            crate::trace::Point::from((6.0, 6.0)),
            crate::trace::Point::from((2.0, 6.0)),
        ]);
        let layers = vec![Layer {
            color: Rgba::new(200, 30, 30, 128),
            gradient: None,
            rings: vec![ring],
        }];
        let buf = rasterize_layers(&layers, 8, 8, 1);
        let alpha = |x: usize, y: usize| buf[(y * 8 + x) * 4 + 3];
        assert_eq!(alpha(4, 4), 128, "half transparent stays half transparent");
        assert_eq!(alpha(0, 0), 0, "outside stays fully transparent");
        assert_eq!(buf[(4 * 8 + 4) * 4], 200, "the colour stays unblended");
    }

    /// Drive the real window for one frame, without a window.
    fn frame_full(
        app: &mut EditorApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        time: f64,
    ) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 840.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            time: Some(time),
            ..Default::default()
        };
        ctx.run(input, |ctx| app.frame(ctx))
    }

    fn texts_of(out: &egui::FullOutput) -> Vec<String> {
        let mut found = Vec::new();
        for clipped in &out.shapes {
            text_of(&clipped.shape, &mut found);
        }
        found
    }

    /// Drive the real window for one frame, without a window, and give back the
    /// texts it painted. This is what a window test looks at.
    fn frame_texts(
        app: &mut EditorApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<String> {
        texts_of(&frame_full(app, ctx, events, 0.0))
    }

    /// The first button of the tool rail, found by its drawn square: 38 points
    /// wide, in the narrow strip at the left edge, under the top bar.
    fn first_rail_button(out: &egui::FullOutput) -> Option<egui::Rect> {
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r) => {
                    let rect = r.rect;
                    let square = (rect.width() - 38.0).abs() < 0.5
                        && (rect.height() - 38.0).abs() < 0.5;
                    if square && rect.min.x < 60.0 && rect.min.y > 30.0 {
                        Some(rect)
                    } else {
                        None
                    }
                }
                _ => None,
            })
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
    }

    /// Shapes that are drawn inside the tool rail.
    fn rail_shapes(out: &egui::FullOutput) -> Vec<&egui::Shape> {
        out.shapes
            .iter()
            .filter(|c| c.shape.visual_bounding_rect().max.x < 60.0)
            .filter(|c| c.shape.visual_bounding_rect().min.y > 30.0)
            .map(|c| &c.shape)
            .collect()
    }

    fn text_of(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(items) => items.iter().for_each(|s| text_of(s, out)),
            _ => {}
        }
    }

    /// The first frame is the start window: it says what to do and opens
    /// nothing by itself.
    #[test]
    fn the_start_window_shows_what_to_do() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true; // a test never reads the real autosave
        let texts = frame_texts(&mut app, &ctx, Vec::new());
        let says = |want: &str| texts.iter().any(|t| t.contains(want));
        assert!(says("Start with a picture"), "{texts:?}");
        assert!(says("Open a picture"), "one button does the first step: {texts:?}");
        assert!(says("Ctrl+O"), "the ways to open are named: {texts:?}");
        assert!(says("Ctrl+S"), "the start names the useful keys: {texts:?}");
        assert!(
            says("Nothing is open yet"),
            "the panel says why it is short: {texts:?}"
        );
        assert!(app.editor.is_none(), "nothing is opened by itself");
        let again = frame_texts(&mut app, &ctx, Vec::new());
        assert!(
            again.iter().any(|t| t.contains("Start with a picture")),
            "the start stays the start: {again:?}"
        );
    }

    /// The session a close left behind is offered inside the window, not as a
    /// system box that stands in front of it.
    #[test]
    fn a_left_over_session_is_offered_inside_the_window() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.restore_offer = Some((PathBuf::from("left.pspj"), "12 minutes ago".to_string()));
        // The first frame sizes the panel; the window repaints on its own for
        // the first seconds, so the second frame is what the user sees.
        frame_texts(&mut app, &ctx, Vec::new());
        let texts = frame_texts(&mut app, &ctx, Vec::new());
        let says = |want: &str| texts.iter().any(|t| t.contains(want));
        assert!(says("12 minutes ago"), "{texts:?}");
        assert!(texts.iter().any(|t| t.trim() == "Restore"), "{texts:?}");
        assert!(texts.iter().any(|t| t.trim() == "Discard"), "{texts:?}");
        assert!(
            app.restore_offer.is_some(),
            "an offer stays until it is answered"
        );
    }

    /// A picture in the window: both panes are captioned, and the SVG exists
    /// before the first frame is drawn.
    #[test]
    fn a_loaded_picture_paints_both_halves() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        let (w, h) = (24usize, 18usize);
        let mut img = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                img.pixels[y * w + x] = if x < w / 2 {
                    Rgba::new(20, 40, 200, 255)
                } else {
                    Rgba::new(240, 240, 240, 255)
                };
            }
        }
        app.original = Some(img.clone());
        app.rebuild_from(&img);
        assert!(app.editor.is_some(), "tracing produces an editor");
        assert!(app.svg.starts_with("<?xml"), "the SVG is written");
        let texts = frame_texts(&mut app, &ctx, Vec::new());
        assert!(texts.iter().any(|t| t.contains("Original")), "{texts:?}");
        assert!(texts.iter().any(|t| t.contains("Result")), "{texts:?}");
    }

    /// The rail is drawn, not written: no tool letter stands in the frame.
    #[test]
    fn the_tool_rail_draws_shapes_instead_of_letters() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        let out = frame_full(&mut app, &ctx, Vec::new(), 0.0);
        let texts = texts_of(&out);
        for letter in ["V", "B", "E", "X", "BG"] {
            assert!(
                !texts.iter().any(|t| t.trim() == letter),
                "the rail still writes {letter}: {texts:?}"
            );
        }
        // The rail is the narrow strip at the left edge; its buttons are
        // strokes, so that strip carries line shapes.
        assert!(first_rail_button(&out).is_some(), "the rail has buttons");
        let icons = rail_shapes(&out)
            .iter()
            .filter(|s| {
                matches!(
                    s,
                    egui::Shape::LineSegment { .. } | egui::Shape::Path(_) | egui::Shape::Circle(_)
                )
            })
            .count();
        assert!(icons >= 8, "the icons are strokes: {icons}");
    }

    /// The word is what a tooltip is for: point at the first button, read it.
    #[test]
    fn hovering_a_tool_names_it() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        let out = frame_full(&mut app, &ctx, Vec::new(), 0.0);
        let at = first_rail_button(&out)
            .expect("the rail is painted")
            .center();
        let mut texts = Vec::new();
        for step in 0..4 {
            let events = if step == 0 {
                vec![egui::Event::PointerMoved(at)]
            } else {
                Vec::new()
            };
            let out = frame_full(&mut app, &ctx, events, 0.1 * step as f64);
            texts = texts_of(&out);
        }
        assert!(
            texts.iter().any(|t| t.contains("Select (V)")),
            "the first button names its tool: {texts:?}"
        );
    }

    /// The seam between original and result can be moved with the arrow keys,
    /// so it never needs a steady hand on a two-pixel line.
    #[test]
    fn the_compare_seam_moves_with_the_arrow_keys() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.compare = true;
        app.wipe = 0.5;
        let key = |k| {
            vec![egui::Event::Key {
                key: k,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }]
        };
        frame_texts(&mut app, &ctx, Vec::new());
        frame_texts(&mut app, &ctx, key(egui::Key::ArrowRight));
        assert!(
            (app.wipe - 0.52).abs() < 1e-6,
            "one step to the right: {}",
            app.wipe
        );
        frame_texts(&mut app, &ctx, key(egui::Key::ArrowLeft));
        frame_texts(&mut app, &ctx, key(egui::Key::ArrowLeft));
        assert!(
            (app.wipe - 0.48).abs() < 1e-6,
            "two steps back: {}",
            app.wipe
        );
        // Without the compare view there is no seam to move.
        app.compare = false;
        frame_texts(&mut app, &ctx, key(egui::Key::ArrowRight));
        assert!((app.wipe - 0.48).abs() < 1e-6, "no seam, no move: {}", app.wipe);
    }

    /// The batch window runs real files, one per frame, and says what happened.
    #[test]
    fn the_batch_window_converts_a_folder() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        let dir = std::env::temp_dir().join(format!("png2svg-batchwin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png");
        for name in ["a.png", "b.png"] {
            std::fs::copy(&fixture, dir.join(name)).expect("fixture");
        }
        let jobs = crate::batch::jobs_for(&[dir.join("a.png"), dir.join("b.png")]);
        assert_eq!(jobs.len(), 2, "two pictures picked");
        app.batch = Some(BatchUi {
            folder: dir.display().to_string(),
            jobs,
            next: 0,
            results: Vec::new(),
            skipped: 0,
            overwrite: true,
            started: std::time::Instant::now(),
            rx: None,
            finished: false,
        });
        // The work runs on a thread of its own; the frames only collect it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while app.batch.as_ref().map_or(false, |b| !b.finished) {
            assert!(std::time::Instant::now() < deadline, "the run hangs");
            frame_texts(&mut app, &ctx, Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(dir.join("a.svg").exists(), "the first SVG is written");
        assert!(dir.join("b.svg").exists(), "the second SVG is written");
        let texts = frame_texts(&mut app, &ctx, Vec::new());
        assert!(
            texts.iter().any(|t| t.contains("Batch finished: 2 written")),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|t| t.contains("Batch") && t.contains("failed, 0 skipped") && !t.contains("0 failed")), "nothing fails");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fixture_app(ctx: &egui::Context) -> EditorApp {
        let mut app = EditorApp::blank(ctx);
        app.restore_checked = true;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png");
        app.open_path(&path);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while app.loading.is_some() {
            assert!(std::time::Instant::now() < deadline, "the load hangs");
            frame_texts(&mut app, ctx, Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app
    }

    fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }
    }

    #[test]
    fn a_new_picture_gets_its_own_settings_until_a_slider_moves() {
        let ctx = egui::Context::default();
        let mut app = fixture_app(&ctx);
        assert_eq!(app.cfg.colors, 4, "a four-colour logo gets four colours");
        assert!(app.auto_active());
        assert!(app.recent[0].ends_with("logo.png"), "{:?}", app.recent);
        app.cfg.corner_deg = 80.0;
        assert!(!app.auto_active(), "the user's own value is not overruled");
    }

    /// The menus named these keys for a long time and nothing listened.
    #[test]
    fn the_keys_in_the_menus_work() {
        let ctx = egui::Context::default();
        let mut app = fixture_app(&ctx);
        assert!(app.view == ViewMode::Vector, "the result is shown, not its raster");
        frame_texts(&mut app, &ctx, vec![key_event(egui::Key::Num1, true)]);
        assert!(app.view == ViewMode::Raster);
        frame_texts(&mut app, &ctx, vec![key_event(egui::Key::Num2, true)]);
        assert!(app.view == ViewMode::Overlay);
        frame_texts(&mut app, &ctx, vec![key_event(egui::Key::F1, true)]);
        assert!(app.show_help);
        let compare = app.compare;
        frame_texts(&mut app, &ctx, vec![key_event(egui::Key::C, true)]);
        assert!(app.compare != compare);
    }

    #[test]
    fn actual_size_is_one_picture_pixel_per_point_and_keeps_the_middle() {
        let ctx = egui::Context::default();
        let mut app = fixture_app(&ctx);
        frame_texts(&mut app, &ctx, Vec::new());
        app.upscale = 2;
        let img = app.original.clone().unwrap();
        app.rebuild_from(&img);
        app.fit_pending = true;
        frame_texts(&mut app, &ctx, Vec::new());
        let middle = |app: &EditorApp| (app.stage / 2.0 - app.pan) / app.zoom;
        let before = middle(&app);
        app.actual_size();
        assert!((app.percent() - 100.0).abs() < 0.01, "{}", app.percent());
        assert!((app.zoom - 0.5).abs() < 1e-4, "traced at 2x: {}", app.zoom);
        assert!((middle(&app) - before).length() < 0.1, "the middle stays");
    }

    #[test]
    fn the_file_size_switch_reaches_the_document() {
        let ctx = egui::Context::default();
        let mut app = fixture_app(&ctx);
        let plain = app.svg.len();
        app.trace_cfg.optimize = 2;
        app.render();
        assert!(app.svg.len() < plain, "{} is not below {plain}", app.svg.len());
    }

    #[test]
    fn growing_the_selection_is_drawn() {
        let ctx = egui::Context::default();
        let mut app = fixture_app(&ctx);
        app.selection = vec![0];
        app.overlay_tex = None;
        frame_texts(&mut app, &ctx, Vec::new());
        let one = app.overlay_buf.clone();
        app.selection = vec![0, 1];
        app.overlay_tex = None;
        frame_texts(&mut app, &ctx, Vec::new());
        assert!(one != app.overlay_buf, "the overlay follows the selection");
    }

    #[test]
    fn a_batch_waits_for_start() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.open_batch(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png")]);
        for _ in 0..3 {
            frame_texts(&mut app, &ctx, Vec::new());
        }
        let batch = app.batch.as_ref().expect("the window is open");
        assert!(batch.rx.is_none() && batch.results.is_empty() && batch.skipped == 0);
    }

    /// A key with no modifier does what the help says it does.
    #[test]
    fn the_b_key_picks_the_circle_tool() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        frame_texts(&mut app, &ctx, Vec::new());
        assert!(matches!(app.tool, Tool::Select), "the start is the select tool");
        let press = vec![egui::Event::Key {
            key: egui::Key::B,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        }];
        frame_texts(&mut app, &ctx, press);
        assert!(matches!(app.tool, Tool::Circle), "B picks the circle tool");
    }

    /// The x of the column's left edge, read from the line the panel draws
    /// there every frame.
    fn panel_edge(out: &egui::FullOutput) -> Option<f32> {
        out.shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { points, .. } => {
                    let (a, b) = (points[0], points[1]);
                    let vertical = (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() > 100.0;
                    vertical.then_some(a.x)
                }
                _ => None,
            })
            .fold(None, |best: Option<f32>, x| Some(best.map_or(x, |b| b.max(x))))
    }

    /// A drag on the model draws small and quick, then sharp again once the hand
    /// lets go.
    #[test]
    fn a_drag_draws_the_model_small_until_the_hand_lets_go() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.apply_built(built);
        app.open_preview();
        frame_full(&mut app, &ctx, Vec::new(), 0.0);
        frame_full(&mut app, &ctx, Vec::new(), 0.1);
        let sharp = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
        // A point inside the picture of the open preview window.
        let at = egui::pos2(630.0, 400.0);
        let press = |pressed: bool, pos: egui::Pos2| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame_full(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(at), press(true, at)],
            0.2,
        );
        let moved = at + egui::vec2(30.0, 12.0);
        frame_full(&mut app, &ctx, vec![egui::Event::PointerMoved(moved)], 0.3);
        let quick = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
        assert!(
            quick[0] * 2 <= sharp[0] + 4,
            "a drag draws about half the width: {sharp:?} -> {quick:?}"
        );
        frame_full(&mut app, &ctx, vec![press(false, moved)], 0.4);
        let after = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
        assert!(
            after[0] + 4 >= sharp[0],
            "the sharp picture comes back: {after:?}"
        );
    }

    /// A folded section stays folded after a restart.
    #[test]
    fn a_folded_section_comes_back_folded() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        // Nothing is folded yet: every section starts as it is drawn.
        assert!(app.folded_now(&ctx).is_empty());
        // The user folds Quality away.
        ctx.data_mut(|d| d.insert_temp(section_id("Quality"), false));
        assert_eq!(app.folded_now(&ctx), vec!["Quality".to_string()]);
        // The next start reads that from the window file and seeds it.
        let next = egui::Context::default();
        let mut again = EditorApp::blank(&next);
        again.closed_sections = vec!["Quality".to_string()];
        again.seed_sections(&next);
        assert_eq!(
            next.data(|d| d.get_temp::<bool>(section_id("Quality"))),
            Some(false),
            "Quality opens folded"
        );
        assert_eq!(
            next.data(|d| d.get_temp::<bool>(section_id("Document"))),
            Some(true),
            "and the others open as usual"
        );
        // Opening it again takes it out of the list.
        next.data_mut(|d| d.insert_temp(section_id("Quality"), true));
        assert!(again.folded_now(&next).is_empty());
    }

    /// A double click on the edge of the properties column puts its width back.
    #[test]
    fn a_double_click_on_the_panel_edge_restores_the_start_width() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.panel_width = 240.0;
        let out = frame_full(&mut app, &ctx, Vec::new(), 0.0);
        let edge = panel_edge(&out).expect("the column draws its edge");
        let at = egui::pos2(edge, 400.0);
        let press = |pressed: bool| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame_full(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(at), press(true), press(false)],
            0.10,
        );
        // The second click inside the double-click window is the double click.
        frame_full(&mut app, &ctx, vec![press(true), press(false)], 0.20);
        assert_eq!(
            app.panel_width,
            crate::window::START_PANEL_WIDTH,
            "the width is back to the start"
        );
        let out = frame_full(&mut app, &ctx, Vec::new(), 0.30);
        let now = panel_edge(&out).expect("the column draws its edge");
        // The column is wider again, so its left edge moved further left.
        assert!(
            now < edge - 40.0,
            "the column itself is back at the start width: {edge} -> {now}"
        );
    }

    /// Split view is two panes, and a white line in the gap says so.
    #[test]
    fn split_view_draws_a_white_line_between_the_panes() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.apply_built(built);
        app.compare = true;
        app.compare_side = true;
        let out = frame_full(&mut app, &ctx, Vec::new(), 0.0);
        let lines: Vec<f32> = out
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(r) => {
                    let light = r.fill.r() >= 60
                        && r.fill.r() == r.fill.g()
                        && r.fill.g() == r.fill.b();
                    let stands = r.rect.width() <= 3.0 && r.rect.height() > 200.0;
                    (light && stands).then_some(r.rect.center().x)
                }
                _ => None,
            })
            .collect();
        // The stage sits between the tool rail and the side panel, so the line
        // is the one standing in the middle of it.
        assert!(
            lines.iter().any(|x| *x > 100.0 && *x < 960.0),
            "a white line between the two panes: {lines:?}"
        );
    }

    /// A moved point must rebuild the model, even when the number of areas
    /// stays the same: the old key counted only layers and rings, so the
    /// preview could keep an older shape.
    #[test]
    fn the_preview_key_follows_a_moved_point() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let mut app = EditorApp::blank(&egui::Context::default());
        app.apply_built(build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false));
        let before = app.preview_mesh_key();
        let areas: usize = app.layers.iter().map(|l| l.rings.len()).sum();

        // One point of the first area moves by half a pixel; nothing else does.
        let nudge = |app: &mut EditorApp, by: f64| {
            let layer = app.layers.first_mut().expect("a layer");
            match layer.rings.first_mut().expect("a ring") {
                crate::svg::Ring::Polygon(points) => points[0].0 += by,
                crate::svg::Ring::Cubic(curves) => curves[0][0].x += by,
            }
        };
        nudge(&mut app, 0.5);
        assert_eq!(
            app.layers.iter().map(|l| l.rings.len()).sum::<usize>(),
            areas,
            "the count stays the same, only the shape changed"
        );
        assert_ne!(
            app.preview_mesh_key(),
            before,
            "a moved point must give a new key"
        );

        // Moving it back gives the first key again.
        nudge(&mut app, -0.5);
        assert_eq!(app.preview_mesh_key(), before);

        // A new colour on one area changes the model too.
        app.layers[0].color = crate::image::Rgba::new(1, 2, 3, 255);
        assert_ne!(
            app.preview_mesh_key(),
            before,
            "a new colour rebuilds the model"
        );
    }

    /// The open preview follows the shape while the user works on it: one
    /// point moves, the next frame shows the new model.
    #[test]
    fn the_open_preview_rebuilds_when_a_point_moves() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.apply_built(build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false));
        app.open_preview();
        frame_full(&mut app, &ctx, Vec::new(), 0.0);

        // The amount of material changes when one point of an area moves, so a
        // rebuilt model cannot have the same volume as the old one.
        let volume = |app: &EditorApp| {
            let p = app.preview.as_ref().expect("a preview");
            crate::meshcheck::check(&p.tris).volume_mm3
        };
        let before = volume(&app);
        let areas: usize = app.layers.iter().map(|l| l.rings.len()).sum();

        // Eight pixels to the right on the outer edge: the same number of
        // areas, a visibly wider model.
        let moved = {
            let layer = app.layers.first_mut().expect("a layer");
            match layer.rings.first_mut().expect("a ring") {
                crate::svg::Ring::Polygon(points) => {
                    let widest = points
                        .iter_mut()
                        .max_by(|a, b| a.0.total_cmp(&b.0))
                        .expect("a point");
                    widest.0 += 8.0;
                    widest.0
                }
                crate::svg::Ring::Cubic(curves) => {
                    let point = curves
                        .iter_mut()
                        .flat_map(|c| c.iter_mut())
                        .max_by(|a, b| a.x.total_cmp(&b.x))
                        .expect("a point");
                    point.x += 8.0;
                    point.x
                }
            }
        };
        assert!(moved.is_finite());
        assert_eq!(
            app.layers.iter().map(|l| l.rings.len()).sum::<usize>(),
            areas,
            "only the shape changed"
        );

        frame_full(&mut app, &ctx, Vec::new(), 0.0);
        let after = volume(&app);
        assert!(
            (after - before).abs() > 0.001,
            "the preview must show the new shape: {before} -> {after} (moved point at {moved} px)"
        );
    }

    #[test]
    fn the_check_finds_a_closed_solid() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let mut app = EditorApp::blank(&egui::Context::default());
        app.apply_built(built);
        let (width_mm, height_mm) = app.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: app.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: app.stl_back,
        };
        let ed = app.editor.as_ref().expect("editor");
        let (tris, _colours, report) =
            crate::stl::build_coloured(&app.layers, ed.width, ed.height, &options)
                .expect("the traced logo must become a solid");
        let c = crate::meshcheck::check(&tris);
        assert!(c.watertight(), "the logo prints as one closed solid: {c:?}");
        assert_eq!(c.open_edges, 0);
        assert!(c.volume_mm3 > 0.0, "material inside, not outside: {c:?}");
        // The panel's 100 mm plate, 3 mm thick, plus the raised areas: 30 cm3.
        assert!(c.cm3() > 28.0 && c.cm3() < 32.0, "volume {}", c.cm3());
        assert!((c.size_mm[0] - width_mm).abs() < 0.02, "{c:?}");
        assert!((c.size_mm[2] - report.top_mm).abs() < 1e-6, "{c:?}");
        assert!(c.summary().starts_with("watertight"), "{}", c.summary());
    }

    /// The window turns its own layers into one 3MF part per colour.
    #[test]
    fn the_window_writes_one_part_per_colour() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let mut app = EditorApp::blank(&egui::Context::default());
        app.apply_built(built);
        let (width_mm, height_mm) = app.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: app.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: app.stl_back,
        };
        let ed = app.editor.as_ref().expect("editor");
        let (tris, colours, report) =
            crate::stl::build_coloured(&app.layers, ed.width, ed.height, &options)
                .expect("the traced logo must become a solid");
        let parts = crate::threemf::parts_from(&tris, &colours);
        assert_eq!(
            parts.iter().map(|p| p.tris.len()).sum::<usize>(),
            report.triangles,
            "no triangle is lost when the model is split by colour"
        );
        assert_eq!(parts[0].name, "body", "the plate is the first part");
        assert!(
            parts.len() >= 3,
            "the logo has a body and its colours: {}",
            parts.len()
        );
        let bytes = crate::threemf::encode(&parts, "logo");
        assert!(bytes.starts_with(b"PK\x03\x04"));
        assert!(
            String::from_utf8_lossy(&bytes).contains("3D/3dmodel.model"),
            "the package holds the model"
        );
    }

    /// The preview opens with the model the panel describes and draws it.
    #[test]
    fn the_preview_window_draws_the_print() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        app.restore_checked = true;
        app.apply_built(built);
        app.open_preview();
        let p = app.preview.as_ref().expect("the preview is open");
        assert!(!p.tris.is_empty(), "the solid is built: {:?}", p.error);
        assert!(p.error.is_none(), "{:?}", p.error);
        // The first frame sizes the window; the second is what the user sees.
        frame_texts(&mut app, &ctx, Vec::new());
        let texts = frame_texts(&mut app, &ctx, Vec::new());
        let says = |want: &str| texts.iter().any(|t| t.contains(want));
        assert!(says("3D preview"), "{texts:?}");
        assert!(says("drag to turn"), "{texts:?}");
        let p = app.preview.as_ref().unwrap();
        assert!(p.tex.is_some(), "the model is drawn into a texture");
        // A turn draws a new picture instead of showing the old one.
        let before = p.image_key;
        app.preview.as_mut().unwrap().view.orbit(70.0, 20.0);
        frame_texts(&mut app, &ctx, Vec::new());
        let p = app.preview.as_ref().unwrap();
        assert_ne!(p.image_key, before, "a turn redraws the model");
    }

    /// The window hands its own layers to the STL writer: no second trace, one
    /// object, and a file a slicer can open.
    #[test]
    fn a_loaded_picture_becomes_one_stl_object() {
        let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
        let img = crate::decode::decode_image(&bytes).expect("decode");
        let built = build_document(&img, tuned_cfg(), 1, 0.0, 4, Some("logo.png"), false);
        let mut app = EditorApp::blank(&egui::Context::default());
        app.apply_built(built);
        assert!(!app.layers.is_empty(), "the layers arrive with the document");

        let (width_mm, height_mm) = app.print_size();
        let options = crate::stl::Options {
            width_mm,
            height_mm,
            thickness_mm: app.stl_thickness,
            step_mm: crate::stl::DEFAULT_STEP_MM,
            back: app.stl_back,
        };
        let ed = app.editor.as_ref().expect("editor");
        let (tris, report) = crate::stl::build(&app.layers, ed.width, ed.height, &options)
            .expect("the traced logo must become a solid");
        assert_eq!(tris.len(), report.triangles);
        assert!(report.triangles > 0, "a solid needs triangles");
        assert!(
            (report.width_mm - width_mm).abs() < 1e-9,
            "the printed width is the one the panel shows"
        );

        let dir = std::env::temp_dir().join(format!("png2svg-gui-stl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("logo.stl");
        crate::stl::write(&path, &tris).unwrap();
        let len = std::fs::metadata(&path).unwrap().len() as usize;
        assert_eq!(len, 84 + tris.len() * 50, "a binary STL: header, count, faces");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The printed height follows the picture until the box is cleared.
    #[test]
    fn the_print_height_follows_the_picture_until_the_box_is_cleared() {
        let ctx = egui::Context::default();
        let mut app = EditorApp::blank(&ctx);
        // 400 x 200 px: twice as wide as tall.
        app.original = Some(Image {
            width: 400,
            height: 200,
            pixels: vec![Rgba::new(0, 0, 0, 255); 400 * 200],
        });
        app.stl_keep = true;
        app.stl_width = 80.0;
        assert_eq!(
            app.print_size(),
            (80.0, 40.0),
            "the height follows the picture, so nothing is stretched"
        );
        app.stl_keep = false;
        app.stl_height = 60.0;
        assert_eq!(
            app.print_size(),
            (80.0, 60.0),
            "with the box cleared both numbers are the user's"
        );
    }

    /// A window closed maximised must not come back 1920 wide in a 1280 screen.
    #[test]
    fn a_maximized_close_keeps_the_shape_the_user_chose() {
        let previous = crate::window::WindowState {
            width: 1000.0,
            height: 700.0,
            x: Some(10.0),
            y: Some(20.0),
            maximized: false,
            panel_width: crate::window::START_PANEL_WIDTH,
            closed_sections: vec!["Quality".to_string()],
            recent: Vec::new(),
        };
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1040.0));
        let state = window_state(Some(screen), Some(screen), Some(true), previous);
        assert!(state.maximized);
        assert_eq!(
            (state.width, state.height),
            (1000.0, 700.0),
            "the screen size is not the window size"
        );
        assert_eq!(state.sane_pos(), Some((10.0, 20.0)));
    }

    /// A normal close remembers both the size and the corner.
    #[test]
    fn a_normal_close_remembers_where_the_window_was() {
        let inner = egui::Rect::from_min_size(egui::pos2(120.0, 80.0), egui::vec2(1100.0, 720.0));
        let outer = egui::Rect::from_min_size(egui::pos2(112.0, 48.0), egui::vec2(1116.0, 752.0));
        let state = window_state(
            Some(inner),
            Some(outer),
            Some(false),
            crate::window::WindowState::default(),
        );
        assert_eq!((state.width, state.height), (1100.0, 720.0));
        assert_eq!(state.sane_pos(), Some((112.0, 48.0)));
        assert!(!state.maximized);
    }

    /// A shrink below the minimum is not a window the next start should open.
    #[test]
    fn a_window_below_the_minimum_keeps_its_old_size() {
        let previous = crate::window::WindowState {
            width: 1000.0,
            height: 700.0,
            ..crate::window::WindowState::default()
        };
        let tiny = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
        let state = window_state(Some(tiny), None, Some(false), previous);
        assert_eq!((state.width, state.height), (1000.0, 700.0));
    }

    /// A preset that only moves the curve settings must not ask for a new
    /// palette: that is what keeps the merge history alive.
    #[test]
    fn a_curve_only_preset_keeps_the_label_map() {
        let mut cfg = Config::default();
        cfg.mode = crate::quantize::Mode::Color;
        cfg.colors = 8;
        cfg.kmeans = 8;
        cfg.alpha_threshold = 4;
        let before = quantise_key(&cfg);
        cfg.apply_overlay(&PresetKind::Logo.bundle(), Source::Preset);
        assert_eq!(quantise_key(&cfg), before, "logo on 8 colours keeps the label map");
        assert_eq!(cfg.corner_deg, 80.0, "the curves still change");
    }

    /// A preset that changes the palette size does need one, and the window has
    /// to say that the history goes.
    #[test]
    fn a_palette_preset_needs_a_new_label_map() {
        let mut cfg = Config::default();
        assert_eq!(cfg.colors, 16);
        let before = quantise_key(&cfg);
        cfg.apply_overlay(&PresetKind::Photo.bundle(), Source::Preset);
        assert_ne!(quantise_key(&cfg), before);
        assert_eq!(cfg.colors, 64);
    }

    /// A fixed palette is part of the label map, so swapping it has to count.
    #[test]
    fn a_fixed_palette_is_part_of_the_key() {
        let mut cfg = Config::default();
        let before = quantise_key(&cfg);
        cfg.palette = vec![crate::image::Rgba { r: 1, g: 2, b: 3, a: 255 }];
        assert_ne!(quantise_key(&cfg), before);
    }

    /// A click on a weak spot must land that spot in the middle of the pane.
    #[test]
    fn a_spot_lands_in_the_middle_of_the_pane() {
        let pane = egui::vec2(200.0, 100.0);
        let spot = (10.0f32, 5.0f32);
        let zoom = 4.0f32;
        let pan = pan_to_centre(pane, spot, zoom);
        let on_screen = egui::vec2(spot.0, spot.1) * zoom + pan;
        assert!((on_screen.x - pane.x / 2.0).abs() < 1e-4, "{on_screen:?}");
        assert!((on_screen.y - pane.y / 2.0).abs() < 1e-4, "{on_screen:?}");
    }

    #[test]
    fn preset_names_are_sentence_case() {
        assert_eq!(title_case("logo"), "Logo");
        assert_eq!(title_case("lineart"), "Lineart");
        assert_eq!(title_case(""), "");
    }
}
