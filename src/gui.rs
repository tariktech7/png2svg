//! The window.
//!
//! One process, no browser and no server. The window runs the same code as the
//! command line, so both write the same document for the same settings. What is
//! slow runs on threads of its own: reading a picture, tracing after an edit and
//! drawing the pictures on the stage.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;

use crate::art::Art;
use crate::cli::{Config, Source};
use crate::editor::Editor;
use crate::image::Image;
use crate::pipeline::{Geometry, LabelMap};
use crate::preset::PresetKind;
use crate::preview::rasterize_layers;
use crate::svg::Layer;

mod bars;
mod batch;
mod colours;
mod export;
mod panel;
mod print;
mod stage;
mod updates;
mod widgets;

use stage::{Lens, Side};
use widgets::*;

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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tool {
    /// A click picks a colour everywhere in the picture.
    Colour,
    /// A click picks one connected area.
    Area,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ViewMode {
    Result,
    /// Original and result over one picture, with a seam between them.
    Split,
    /// Two panes.
    Side,
    Original,
}

/// Result of the background update check, or of an install attempt.
enum UpdateEvent {
    Checked(Option<crate::update::Release>),
    Downloaded(Result<Vec<u8>, String>),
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
    cfg: Config,
    visible: bool,
    started: std::time::Instant,
    /// The picture being converted right now, on its worker thread.
    rx: Option<std::sync::mpsc::Receiver<Option<crate::batch::Done>>>,
    /// The summary was written to the status line already.
    finished: bool,
}

impl BatchUi {
    fn running(&self) -> bool {
        self.next < self.jobs.len() || self.rx.is_some()
    }
}

/// Everything one full build produces.
///
/// The build is the slow part of opening a picture - a 4000 x 6000 photo takes
/// about ten seconds - so it runs on a worker thread and arrives as this
/// package. The window stays live while it works.
struct Built {
    original: Arc<Image>,
    source: Arc<Image>,
    cfg: Config,
    trace_cfg: Config,
    editor: Editor,
    drawn: Drawn,
    /// What Auto picked, when it was asked.
    plan: Option<crate::auto::Plan>,
    ms: u128,
}

/// The SVG of one label map, and everything measured on it.
struct Drawn {
    /// In the pixel size of the editor.
    layers: Arc<Vec<Layer>>,
    /// The page made of them: what is shown and exported.
    art: Arc<Art>,
    svg: String,
    geometry: Geometry,
    quality: crate::quality::Report,
    cache: crate::pipeline::Outlines,
    ms: u128,
}

/// One picture on its way in: the worker that reads and traces it.
struct Loading {
    name: String,
    /// `None` for a pasted picture.
    path: Option<PathBuf>,
    /// The picture is open already and only traced again. Holds what the status
    /// line says when that is done; zoom and place stay.
    again: Option<String>,
    since: std::time::Instant,
    rx: std::sync::mpsc::Receiver<Result<Built, String>>,
}

pub struct EditorApp {
    input: Option<PathBuf>,
    /// A picture being read and traced on a worker thread.
    loading: Option<Loading>,
    /// Dev hook: `PNG2SVG_SHOT=<file.bmp>` saves one shot of the window and
    /// closes it. This captures the real rendered editor, not just its layout.
    shot_target: Option<PathBuf>,
    shot_frames: u32,
    shot_done: bool,
    /// Untouched source pixels; a re-trace starts from here.
    original: Option<Arc<Image>>,
    /// Prepared pixels (upscale/denoise applied), what the label map came from.
    source: Option<Arc<Image>>,
    /// The user's settings, in pixels of the source image. This is what the
    /// sliders show and what a re-trace starts from.
    cfg: Config,
    /// The same settings scaled for a trace at `upscale`x. `render` uses this.
    trace_cfg: Config,
    editor: Option<Editor>,
    /// Outline cache for the render path: dragging a curve slider only fits the
    /// outlines again instead of walking the picture per colour.
    ring_cache: crate::pipeline::Outlines,
    svg: String,
    geometry: Geometry,

    view: ViewMode,
    tool: Tool,
    /// The picked colours, in the order they were picked. Either these or
    /// `selection` is empty.
    colours: Vec<i32>,
    /// The picked areas, ascending.
    selection: Vec<u32>,
    /// What the selection was before each ring that Shift+wheel added.
    growth: Vec<Vec<u32>>,
    /// The colour a merge leads to, when the user chose one.
    into: Option<i32>,
    /// Where a Shift+click in the palette starts.
    anchor: Option<i32>,
    swatches: colours::Swatches,
    sort_by_size: bool,
    /// The colour under the pointer, in the palette and in the picture.
    hover_swatch: Option<i32>,
    hover_pixel: Option<i32>,
    drag_colour: Option<i32>,
    recolour: Option<colours::Recolour>,
    /// The colour of the last click: two quick clicks on two colours are no
    /// double click.
    last_click: Option<i32>,

    zoom: f32,
    pan: egui::Vec2,
    fit_pending: bool,
    /// The two pictures on the stage, by `Side`.
    lenses: [Lens; 2],
    veil: Option<stage::Veil>,
    board: Option<(bool, egui::TextureHandle)>,
    /// Where a box around areas started.
    marquee: Option<egui::Pos2>,

    /// The trace of the last edit, on its worker thread.
    drawing: Option<std::sync::mpsc::Receiver<Drawn>>,
    /// Something changed since that trace began.
    redraw: bool,
    /// A slider that reads the picture again was moved and is still held.
    prepare_changed: bool,

    status: String,
    warn: Option<String>,
    upscale: u32,
    denoise: f64,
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
    layers: Arc<Vec<Layer>>,
    /// The page made of it: the picture itself, a sticker, a page to paint.
    art: Arc<Art>,
    /// A file being written on a worker thread.
    writing: Option<std::sync::mpsc::Receiver<Result<(PathBuf, String), String>>>,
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
    /// The files this session wrote: writing one again needs no question.
    written: Vec<PathBuf>,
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
    print: print::Print,
    /// A mesh on its way.
    building: Option<std::sync::mpsc::Receiver<print::Built3d>>,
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
        #[cfg(windows)]
        if std::env::var_os("PNG2SVG_SHOT").is_some() {
            if let Some(state) = &cc.wgpu_render_state {
                let info = state.adapter.get_info();
                eprintln!(
                    "png2svg renderer: backend={:?}; device_type={:?}; name={}",
                    info.backend, info.device_type, info.name
                );
            }
        }
        let mut app = EditorApp::blank(&cc.egui_ctx);
        app.panel_width = panel_width;
        // The sections the last start folded away stay folded, exactly like the
        // width of the column.
        let remembered = crate::window::load();
        app.closed_sections = remembered.closed_sections;
        app.recent = remembered.recent;
        app.cfg.format = remembered.format;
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
        apply_style(ctx);
        EditorApp {
            input: None,
            original: None,
            source: None,
            cfg: tuned_cfg(),
            trace_cfg: Config::default(),
            editor: None,
            ring_cache: crate::pipeline::Outlines::default(),
            svg: String::new(),
            geometry: Geometry::default(),
            view: ViewMode::Result,
            tool: Tool::Colour,
            colours: Vec::new(),
            selection: Vec::new(),
            growth: Vec::new(),
            into: None,
            anchor: None,
            swatches: Default::default(),
            sort_by_size: false,
            hover_swatch: None,
            hover_pixel: None,
            drag_colour: None,
            recolour: None,
            last_click: None,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            fit_pending: true,
            lenses: Default::default(),
            veil: None,
            board: None,
            marquee: None,
            drawing: None,
            redraw: false,
            prepare_changed: false,
            loading: None,
            shot_target: std::env::var_os("PNG2SVG_SHOT").map(PathBuf::from),
            shot_frames: 0,
            shot_done: false,
            status: "Open a picture to begin.".to_string(),
            warn: None,
            upscale: 1,
            denoise: 0.0,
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
            batch: None,
            panel_width: crate::window::START_PANEL_WIDTH,
            closed_sections: Vec::new(),
            panel_epoch: 0,
            layers: Arc::default(),
            art: Arc::default(),
            writing: None,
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
            written: Vec::new(),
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

    /// The settings in pixels of the trace. The sliders hold pixels of the
    /// picture, and the trace may run on a larger or a smaller copy of it.
    pub(super) fn scaled_settings(&self) -> Config {
        let mut cfg = self.cfg.clone();
        cfg.upscale = self.upscale;
        match &self.original {
            Some(image) => crate::pipeline::trace_settings(&cfg, image.width, image.height),
            None => crate::pipeline::scale_cfg(&cfg, self.upscale),
        }
    }

    fn remember(&mut self, path: &Path) {
        // A path from the command line may be relative to where it was given.
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path);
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
        self.start_build(name, Some(path.to_path_buf()), None, self.cfg.preset.is_none(), None);
    }

    /// Take the picture or the files on the clipboard.
    fn paste(&mut self) {
        match crate::clipboard::read() {
            Some(crate::clipboard::Pasted::Files(paths)) => self.open_paths(&paths),
            Some(crate::clipboard::Pasted::Picture(image)) => {
                if self.confirm_replace() {
                    let auto = self.cfg.preset.is_none();
                    self.start_build("pasted picture".into(), None, Some(Arc::new(image)), auto, None);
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
        picture: Option<Arc<Image>>,
        auto: bool,
        again: Option<String>,
    ) {
        let worker_path = path.clone();
        let worker_name = name.clone();
        let cfg = self.cfg.clone();
        let (upscale, denoise) = (self.upscale, self.denoise);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let picture = match (picture, worker_path) {
                (Some(picture), _) => Ok(picture),
                (None, Some(path)) => std::fs::read(&path)
                    .map_err(|e| format!("Cannot read {}: {}", path.display(), e))
                    .and_then(|bytes| {
                        crate::decode::decode_image(&bytes)
                            .map(Arc::new)
                            .map_err(|e| format!("Cannot open this picture: {e}."))
                    }),
                (None, None) => Err("There is nothing to open.".to_string()),
            };
            let _ = tx.send(picture.map(|image| {
                build_document(image, cfg, upscale, denoise, Some(&worker_name), auto)
            }));
        });
        self.status = format!("Tracing {}\u{2026}", name);
        self.warn = None;
        self.loading = Some(Loading { name, path, again, since: std::time::Instant::now(), rx });
    }

    /// Read the open picture again with the settings of the window.
    fn rebuild(&mut self, note: String) {
        if let Some(image) = self.original.clone() {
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

    /// Are the settings still the ones that were picked for this picture?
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
                    self.written.clear();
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
        let detail = self.detail();
        let same = self.original.as_ref().map_or(false, |o| Arc::ptr_eq(o, &built.original));
        self.original = Some(built.original);
        self.source = Some(built.source);
        self.cfg = built.cfg;
        self.denoise = self.cfg.denoise;
        self.upscale = self.cfg.upscale;
        self.auto = built.plan.is_some();
        self.plan = built.plan;
        self.trace_cfg = built.trace_cfg;
        self.editor = Some(built.editor);
        // A trace of the last picture that is still running is worth nothing.
        self.drawing = None;
        self.redraw = false;
        self.apply_drawn(built.drawn);
        self.last_ms = built.ms;
        if same {
            // Traced larger or smaller, it stays where it is on the screen.
            self.zoom *= detail / self.detail();
        } else {
            self.lenses[Side::Original as usize].changed();
            // A new picture starts at its own proportions, not at the square the
            // last one may have left behind.
            if let Some(img) = &self.original {
                let (w, h) = crate::stl::resolve_size(img.width, img.height, None, None);
                self.stl_width = w;
                self.stl_height = h;
            }
        }
        self.recolour = None;
        self.clear_picks();
        // A fresh label map has no edits to lose yet, so nothing is unsaved and
        // the autosave stays quiet until the user changes something.
        self.saved_version = self.editor.as_ref().map(|e| e.version()).unwrap_or(0);
        self.kept_version = self.saved_version;
    }

    /// Trace the label map again, after an edit or a new setting. It runs on a
    /// worker thread; a quick one is there before the next frame.
    fn render(&mut self) {
        self.redraw = true;
        self.order_drawing();
        self.collect_drawing(std::time::Duration::from_millis(if cfg!(test) { 60_000 } else { 30 }));
    }

    fn order_drawing(&mut self) {
        let Some(ed) = self.editor.as_ref().filter(|_| self.redraw && self.drawing.is_none()) else { return };
        self.redraw = false;
        let mut cache = std::mem::take(&mut self.ring_cache);
        cache.origin = Some(ed.origin().clone());
        let (labels, palette, w, h, version) =
            (ed.labels.clone(), ed.palette.clone(), ed.width, ed.height, ed.version());
        let (source, cfg) = (self.source.clone(), self.trace_cfg.clone());
        let title = self.input.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let map = LabelMap { labels: &labels, palette: &palette, w, h, version };
            let _ = tx.send(draw_document(&map, source.as_deref(), &cfg, cache, title.as_deref()));
        });
        self.drawing = Some(rx);
    }

    /// Take a finished trace, and begin the next one when it is out of date.
    fn collect_drawing(&mut self, wait: std::time::Duration) {
        use std::sync::mpsc::RecvTimeoutError;
        let Some(rx) = &self.drawing else { return };
        match rx.recv_timeout(wait) {
            Ok(drawn) => {
                self.drawing = None;
                self.apply_drawn(drawn);
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.drawing = None;
                self.fail("The trace stopped unexpectedly. Ctrl+Z takes the last step back.".to_string());
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        self.order_drawing();
    }

    /// Wait until the SVG shows the last edit: a file must not be older than
    /// what the user did.
    fn finish_drawing(&mut self) {
        while self.drawing.is_some() {
            self.collect_drawing(std::time::Duration::from_millis(200));
        }
    }

    fn apply_drawn(&mut self, drawn: Drawn) {
        self.layers = drawn.layers;
        // Another page wants to be seen as a whole.
        self.fit_pending |= self.art.frame != drawn.art.frame;
        self.art = drawn.art;
        self.svg = drawn.svg;
        self.geometry = drawn.geometry;
        self.quality = drawn.quality;
        self.ring_cache = drawn.cache;
        self.last_ms = drawn.ms;
        self.lenses[Side::Result as usize].changed();
    }

    fn fail(&mut self, message: String) {
        self.warn = Some(message.clone());
        self.status = message;
    }

    fn note(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.warn = None;
    }

    // --------------------------------------------------------------- presets ----


    /// Apply one of the documented flag bundles (docs/CLI.md).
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
            self.trace_cfg = self.scaled_settings();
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
                self.clear_picks();
                self.recolour = None;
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
                self.clear_picks();
                self.recolour = None;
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
            origin: Some(ed.origin())
                .filter(|o| o.labels != ed.labels || o.palette != ed.palette)
                .map(|o| crate::editor::Origin::clone(o)),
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
            .and_then(|bytes| crate::decode::decode_image(&bytes).ok())
            .map(Arc::new);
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
            // A project from before the photo budget was traced at full size:
            // the pixels have to match its label map, or the borders are read
            // from the wrong place.
            let mut cfg = self.cfg.clone();
            let traced = project.width * project.height;
            for budget in [cfg.trace_budget, crate::pipeline::TRACE_PIXEL_BUDGET, traced] {
                cfg.trace_budget = budget;
                let (source, prepared) = crate::pipeline::prepare(&image, &cfg);
                if (source.width, source.height) == (project.width, project.height) {
                    self.cfg.trace_budget = budget;
                    self.source = Some(Arc::new(source));
                    self.trace_cfg = prepared;
                    break;
                }
                self.source = None;
                self.trace_cfg = crate::pipeline::trace_settings(&cfg, image.width, image.height);
            }
        } else {
            self.source = None;
            self.trace_cfg = self.scaled_settings();
        }
        let q = crate::quantize::Quantized {
            palette: project.palette.clone(),
            labels: project.labels.clone(),
            width: project.width,
            height: project.height,
        };
        let mut editor = Editor::new(&q);
        if let Some(origin) = project.origin.clone() {
            editor.set_origin(origin);
        }
        self.editor = Some(editor);
        self.clear_picks();
        self.recolour = None;
        self.fit_pending = true;
        self.drawing = None;
        self.ring_cache.clear();
        self.lenses[Side::Original as usize].changed();
        // The settings belong to this session; nothing is picked over them.
        self.auto = false;
        self.plan = None;
        self.written.clear();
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
        state.format = self.cfg.format;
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
        // A quick one is done before anybody could read this.
        const QUIET: std::time::Duration = std::time::Duration::from_millis(250);
        let Some(loading) = self.loading.as_ref().filter(|l| l.since.elapsed() >= QUIET) else {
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

    fn open_dialog(&mut self) {
        if let Some(path) = crate::dialog::open_image() {
            self.open_path(&path);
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
    /// Bring the window into a state worth a picture: words like `split`,
    /// `pick=3`, `areas`, `merge`, `zoom=4`, `print`.
    fn pose(&mut self, words: &str) {
        for word in words.split_whitespace() {
            let (name, value) = word.split_once('=').unwrap_or((word, "1"));
            let n: f32 = value.parse().unwrap_or(1.0);
            match name {
                "split" => self.view = ViewMode::Split,
                "side" => {
                    self.view = ViewMode::Side;
                    self.fit_pending = true;
                }
                "original" => self.view = ViewMode::Original,
                "pick" => {
                    self.swatches();
                    self.colours = self.swatches.list.iter().take(n as usize).map(|s| s.0).collect();
                }
                "areas" => {
                    self.tool = Tool::Area;
                    self.selection = (0..n as u32).collect();
                }
                "merge" => self.merge(),
                "remove" => self.remove(),
                "background" => self.remove_background(),
                "recolour" => self.start_recolour(self.colours.first().copied().unwrap_or(0)),
                "zoom" => self.zoom_to(self.zoom * n),
                "print" => self.open_preview(),
                "help" => self.show_help = true,
                "export" => self.export(),
                "copy" => self.copy_picture(),
                "copysvg" => self.copy_svg(&egui::Context::default()),
                "make" => {
                    self.cfg.art.make = crate::art::Make::from_name(value).unwrap_or_default();
                    self.trace_cfg.art = self.cfg.art;
                    self.render();
                }
                "format" => self.cfg.format = crate::export::Format::from_name(value).unwrap_or_default(),
                "fold" => SECTION_TITLES.iter().take(n as usize).for_each(|t| {
                    self.closed_sections.push(t.to_string());
                }),
                "batch" => {
                    let files: Vec<PathBuf> = self.input.iter().cloned().collect();
                    self.open_batch(&files);
                }
                _ => eprintln!("shot: what is {word}?"),
            }
        }
    }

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
        if self.loading.is_none() {
            self.shot_frames += 1;
        }
        if self.shot_frames == 2 && self.editor.is_some() {
            self.pose(&std::env::var("PNG2SVG_SHOT_POSE").unwrap_or_default());
            self.seed_sections(ctx);
        }
        if self.drawing.is_some() || self.lenses.iter().any(|l| l.busy()) {
            self.shot_frames = self.shot_frames.min(4);
        }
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
        if self.drawing.is_some() {
            self.collect_drawing(std::time::Duration::ZERO);
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        // Workers finish independently of which side is currently visible.
        self.lenses[Side::Original as usize].collect(ctx, "original");
        self.lenses[Side::Result as usize].collect(ctx, "result");
        self.shot_tick(ctx);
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
            self.finish_writing();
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
        self.poll_writing(ctx);

        // Drag and drop from Explorer.
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let dropped: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
        self.open_paths(&dropped);

        self.top_bar(ctx);
        self.status_bar(ctx);
        self.tool_rail(ctx);
        self.side_panel(ctx);
        self.canvas(ctx);
        self.recolour_window(ctx);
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

/// The settings of a window that has not seen a picture yet.
fn tuned_cfg() -> Config {
    let mut cfg = Config::default();
    crate::auto::Plan { kind: crate::auto::Kind::Flat, colors: 16, upscale: 1, denoise: 0.0 }
        .apply(&mut cfg);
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
fn build_document(
    original: Arc<Image>,
    mut cfg: Config,
    upscale: u32,
    denoise: f64,
    title: Option<&str>,
    auto: bool,
) -> Built {
    let started = std::time::Instant::now();
    cfg.upscale = upscale;
    cfg.denoise = denoise;
    let plan = auto.then(|| crate::auto::plan(&original));
    if let Some(plan) = &plan {
        plan.apply(&mut cfg);
        cfg.preset = None;
    }
    let (source, trace_cfg) = crate::pipeline::prepare(&original, &cfg);
    let q = crate::quantize::quantize(&source, &trace_cfg.qopts(cfg.colors.clamp(2, 254)));
    crate::pipeline::timing("prepare and quantise", started);
    let editor = Editor::new(&q);
    let map = LabelMap {
        labels: &editor.labels,
        palette: &editor.palette,
        w: editor.width,
        h: editor.height,
        version: editor.version(),
    };
    let drawn = draw_document(&map, Some(&source), &trace_cfg, Default::default(), title);
    Built {
        original,
        source: Arc::new(source),
        cfg,
        trace_cfg,
        editor,
        drawn,
        plan,
        ms: started.elapsed().as_millis(),
    }
}

/// Trace a label map, write the SVG and hold it next to the picture.
fn draw_document(
    map: &LabelMap,
    source: Option<&Image>,
    cfg: &Config,
    mut cache: crate::pipeline::Outlines,
    title: Option<&str>,
) -> Drawn {
    let started = std::time::Instant::now();
    let (w, h) = (map.w, map.h);
    let (layers, art) = crate::pipeline::make(map, source, cfg, &mut cache);
    let svg = crate::export::svg(&art, cfg, title);
    let geometry = crate::pipeline::analyse(&layers, w, h);
    // Only what the SVG paints counts, so a background that was removed on
    // purpose is no error, and a colour that was changed shows as a difference.
    let quality = source.map_or_else(Default::default, |s| {
        crate::quality::compare(&s.pixels, &rasterize_layers(&layers, w, h, 1), w, h, 1)
    });
    let ms = started.elapsed().as_millis();
    crate::pipeline::timing("trace and draw", started);
    Drawn { layers, art: Arc::new(art), svg, geometry, quality, cache, ms }
}

/// Every section of the column on the right. The file that keeps the window
/// keeps which of them are folded away.
const SECTION_TITLES: [&str; 7] =
    ["Colours", "Kind of picture", "Shape", "Turn it into", "Export", "3D print", "Check"];

// -------------------------------------------------------------------- run ----

/// The mark of the program, written by tools/make-icon.py. The window passes it
/// to the taskbar button; the same icon is compiled into the executable, so
/// Explorer shows it as well.
const LOGO: &[u8] = include_bytes!("../assets/icon-256.png");
/// The same without the loose pixels, for the title bar.
const LOGO_SMALL: &[u8] = include_bytes!("../assets/icon-small.png");

fn window_icon() -> egui::IconData {
    let logo = crate::decode::decode_image(LOGO).unwrap_or(Image { width: 0, height: 0, pixels: Vec::new() });
    egui::IconData {
        rgba: logo.pixels.iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect(),
        width: logo.width as u32,
        height: logo.height as u32,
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
        // Hardware by preference; the DX12 backend can also enumerate WARP
        // when there is no suitable hardware. Do not initialize GL first:
        // the system OpenGL 1.1 driver cannot draw egui.
        #[cfg(windows)]
        renderer: if std::env::var("PNG2SVG_RENDERER").as_deref() == Ok("glow") {
            eframe::Renderer::Glow
        } else {
            eframe::Renderer::Wgpu
        },
        #[cfg(windows)]
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            supported_backends: wgpu::Backends::DX12,
            ..Default::default()
        },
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
mod tests;
