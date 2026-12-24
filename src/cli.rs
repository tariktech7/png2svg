//! Command line parsing (hand written: the project has no dependencies).

use std::path::PathBuf;

use crate::ci;
use crate::config;
use crate::export::Format;
use crate::image::{parse_color, Rgba};
use crate::preset::{Overlay, PresetKind};
use crate::quantize::Mode;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub enum CliError {
    Help(String),
    Version(String),
    Message(String),
}

/// Which geometry backend turns a region mask into outlines.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FitMode {
    /// Straight-edged Douglas-Peucker polygons.
    Polygon,
    /// Corner-aware least-squares cubic Béziers (the default).
    Spline,
}

/// Output medium. `Screen` is the unchanged legacy path; `ThreeD` adds
/// millimetre units, nonzero winding and geometry checks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Screen,
    ThreeD,
}

/// Default nozzle diameter (mm) for the thin-wall warning.
pub const DEFAULT_NOZZLE_MM: f64 = 0.4;

/// Everything `crate::threed` needs to prepare the 3D target. Built from the
/// parsed flags by [`Config::threed_options`] so flag validation and flag
/// consumption cannot drift apart.
#[derive(Clone, Debug)]
pub struct Target3dOptions {
    pub width_mm: Option<f64>,
    pub height_mm: Option<f64>,
    pub scale: f64,
    pub nozzle_mm: f64,
    pub flatness: f64,
    pub fill_rule: crate::svg::FillRule,
    pub precision: usize,
    pub include_size: bool,
    pub background: Option<Rgba>,
}

/// Which layer of the precedence chain last set a field. The chain is
/// `Default -> --preset -> png2svg.toml -> CLI` (docs/CLI.md), and
/// `--print-config` reports the tag per field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Source {
    #[default]
    Default,
    Preset,
    File,
    Cli,
}

impl Source {
    /// The tag used by `--print-config`.
    pub fn tag(self) -> &'static str {
        match self {
            Source::Default => "default",
            Source::Preset => "preset",
            Source::File => "file",
            Source::Cli => "cli",
        }
    }
}

/// The source of every field that can come from a layer. All-`Default` for a
/// bare `Config::default()`.
#[derive(Clone, Copy, Debug, Default)]
pub struct FieldSources {
    pub preset: Source,
    pub output: Source,
    pub mode: Source,
    pub colors: Source,
    pub kmeans: Source,
    pub bw_threshold: Source,
    pub fg: Source,
    pub alpha_threshold: Source,
    pub fit: Source,
    pub tolerance: Source,
    pub corner_deg: Source,
    pub fit_error: Source,
    pub min_area: Source,
    pub precision: Source,
    pub seam_cover: Source,
    pub gradients: Source,
    pub background: Source,
    pub include_size: Source,
    pub scale: Source,
    pub target: Source,
    pub width_mm: Source,
    pub height_mm: Source,
    pub nozzle_mm: Source,
    pub flatness: Source,
    pub fill_rule: Source,
    pub json: Source,
    pub quiet: Source,
    pub report: Source,
    pub upscale: Source,
    pub denoise: Source,
    pub despeckle: Source,
    pub optimize: Source,
    pub remove_background: Source,
    pub palette: Source,
    pub auto: Source,
    pub format: Source,
    pub make: Source,
}

/// Parsed command line. `Clone` because the editor keeps its own copy and
/// mutates it as sliders move.
#[derive(Clone, Debug)]
pub struct Config {
    pub inputs: Vec<PathBuf>,
    pub output: Option<PathBuf>,
    pub mode: Mode,
    pub colors: usize,
    pub bw_threshold: f64,
    pub fg: Option<Rgba>,
    pub alpha_threshold: u8,
    pub fit: FitMode,
    pub tolerance: f64,
    pub corner_deg: f64,
    pub fit_error: f64,
    pub min_area: f64,
    /// Absorb colour islands of up to this many pixels into their neighbours
    /// before tracing. Removes the slivers that form between two areas or along
    /// a curve, which a hand-made SVG would never contain.
    pub despeckle: usize,
    pub precision: usize,
    /// SVG compactness: 0 = absolute coordinates, 1 = relative, 2 = relative
    /// plus shorthand commands. Geometry is identical; only the text differs.
    pub optimize: u8,
    /// Width of a same-colour stroke on every path, in px (0 = none). Two
    /// neighbouring layers share an edge, and an anti-aliased renderer leaves a
    /// light hairline in that seam; the stroke covers it without moving a
    /// single coordinate.
    pub seam_cover: f64,
    /// Fill the smooth ramps of the picture with gradients (see `gradient.rs`).
    /// Off in the fixed defaults; the automatic settings turn it on for photos.
    pub gradients: bool,
    pub background: Option<Rgba>,
    pub include_size: bool,
    pub scale: f64,
    /// Integer upscale factor applied to the decoded image before quantising.
    /// `1` traces the raster as-is; `2..=4` trace a resampled copy and write the
    /// same output size, which is what removes the 1-px staircase from shallow
    /// diagonals. The pixel-based tolerances are scaled with it, so the look of
    /// the result does not change — only its smoothness.
    pub upscale: u32,
    /// Gaussian denoise radius in source pixels, applied before quantising.
    /// `0` keeps the image untouched. This is what stops a smooth gradient
    /// from becoming a jagged band edge in the SVG.
    pub denoise: f64,
    /// Make every area that reaches the image edge transparent before tracing.
    /// A logo on a plain field loses the field and keeps the white inside it,
    /// which is what "remove the background" means for a picture like that.
    pub remove_background: bool,
        pub target: Target,
    /// Physical width in mm; the height follows the image aspect ratio.
    pub width_mm: Option<f64>,
    /// Physical height in mm; the width follows the image aspect ratio.
    pub height_mm: Option<f64>,
    /// Nozzle diameter (mm) for the thin-wall warning.
    pub nozzle_mm: f64,
    /// Bezier flattening tolerance in px; 0 keeps the curve segments.
    pub flatness: f64,
    /// Explicit fill rule; `None` = evenodd on screen, nonzero in 3D.
    pub fill_rule: Option<crate::svg::FillRule>,
    /// What the result is written as.
    pub format: Format,
    /// The longer side of an exported PNG in pixels, 0 = that of the picture.
    pub png_size: usize,
    /// The picture itself, or what is made of it.
    pub art: crate::art::Options,
    /// Body thickness of the print, in millimetres.
    pub thickness_mm: f64,
    /// What the back of the print looks like.
    pub back: crate::stl::BackSide,
    /// Height difference between two neighbouring colour areas, in millimetres.
    pub step_mm: f64,
        pub kmeans: u32,
    /// Significant bits per RGB channel when forming regions (1..=8). Lower
    /// merges near-identical colours, which is what decides how many gradient
    /// layers survive. The output colour itself keeps full precision.
    pub color_precision: u8,
    /// Fixed palette to snap every pixel to. Empty = derive one from the image.
    pub palette: Vec<Rgba>,
    /// Binary mode: Bradley–Roth adaptive thresholding instead of one cutoff.
    pub bw_adaptive: bool,
    /// Adaptive window side in px; 0 = auto (1/8 of the shorter side).
    pub bw_adaptive_window: u32,
    /// Adaptive sensitivity: percent below the local mean.
    pub bw_adaptive_t: f64,
    pub json: bool,
    pub quiet: bool,
    pub report: bool,
    /// Named bundle applied before the config file (`--preset`); `None` when
    /// no preset (CLI or file) is in play.
    pub preset: Option<PresetKind>,
    /// `--check`: convert in memory, report quality violations (exit 2).
    pub check: bool,
    /// `--dry-run`: print what would be converted, write nothing.
    pub dry_run: bool,
    /// `--stats`: print one JSON object describing the image and suggested
    /// settings, convert nothing. This is what an agent calls first.
    pub stats: bool,
    /// `--auto`: look at each picture and pick the settings for it. Whatever
    /// was set by hand stays.
    pub auto: bool,
    /// `--preview`: also write the result as a PNG.
    pub preview: Option<PathBuf>,
    /// `--compare`: also write original and result next to each other as a PNG.
    pub compare: Option<PathBuf>,
    /// `--out-dir`: where the results of many inputs go.
    pub out_dir: Option<PathBuf>,
    /// `--recursive`: folders and wildcards look in subfolders too.
    pub recursive: bool,
    /// `--skip-existing`: leave a picture alone when its result is there.
    pub skip_existing: bool,
    /// `--jobs`: pictures converted at the same time, 0 = decide.
    pub jobs: usize,
    /// The folders the inputs were found under (see `files::expand`).
    pub roots: Vec<PathBuf>,
    /// The most pixels the trace works on; a larger picture is traced smaller
    /// (see `pipeline::TRACE_PIXEL_BUDGET`). The automatic settings lower it
    /// for photos, whose soft areas gain nothing from more.
    pub trace_budget: usize,
    /// `--print-config`: print the resolved configuration with per-field
    /// source tags, write nothing.
    pub print_config: bool,
    /// Which layer last set each field (for `--print-config`).
    pub sources: FieldSources,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            inputs: Vec::new(),
            output: None,
            mode: Mode::Color,
            colors: 16,
            bw_threshold: 128.0,
            fg: None,
            alpha_threshold: 8,
            fit: FitMode::Spline,
            tolerance: 1.0,
            corner_deg: 60.0,
            fit_error: 0.3,
            min_area: 2.0,
            despeckle: 2,
            precision: 2,
            optimize: 2,
            seam_cover: 0.0,
            gradients: false,
            background: None,
            include_size: true,
            scale: 1.0,
            upscale: 1,
            denoise: 0.0,
            remove_background: false,
                        target: Target::Screen,
            width_mm: None,
            height_mm: None,
            nozzle_mm: DEFAULT_NOZZLE_MM,
            flatness: 0.0,
            fill_rule: None,
            format: Format::Svg,
            png_size: 0,
            art: Default::default(),
            thickness_mm: crate::stl::DEFAULT_THICKNESS_MM,
            back: crate::stl::BackSide::Flat,
            step_mm: crate::stl::DEFAULT_STEP_MM,
                        kmeans: 4,
            color_precision: 8,
            palette: Vec::new(),
            bw_adaptive: false,
            bw_adaptive_window: 0,
            bw_adaptive_t: 15.0,
            json: false,
            quiet: false,
            report: false,
            preset: None,
            check: false,
            dry_run: false,
            stats: false,
            auto: false,
            preview: None,
            compare: None,
            out_dir: None,
            recursive: false,
            skip_existing: false,
            jobs: 0,
            roots: Vec::new(),
            trace_budget: crate::pipeline::TRACE_PIXEL_BUDGET,
            print_config: false,
            sources: FieldSources::default(),
        }
    }
}

impl Config {
    /// Quantiser options for this configuration.
    ///
    /// One constructor instead of a struct literal at every call site: the
    /// editor builds these in five places, and a field added to
    /// `quantize::Options` must not be silently dropped at four of them.
    /// `colors` is a parameter because the editor overrides it live.
    pub fn qopts(&self, colors: usize) -> crate::quantize::Options {
        crate::quantize::Options {
            mode: self.mode,
            colors,
            alpha_threshold: self.alpha_threshold,
            bw_threshold: self.bw_threshold,
            fg: self.fg,
            kmeans_iterations: self.kmeans,
            color_precision: self.color_precision,
            palette: self.palette.clone(),
            despeckle: self.despeckle,
            bw_adaptive: self.bw_adaptive,
            bw_adaptive_window: self.bw_adaptive_window,
            bw_adaptive_t: self.bw_adaptive_t,
        }
    }

    /// How closely outlines are followed.
    pub fn fit_params(&self) -> crate::outline::Fit {
        crate::outline::Fit { corner: self.corner_deg.to_radians(), error: self.fit_error }
    }

    /// Layer an overlay (a preset bundle or the config file) over the current
    /// values, remembering where each touched field came from.
    pub fn apply_overlay(&mut self, o: &Overlay, src: Source) {
        macro_rules! set {
            ($($f:ident),* $(,)?) => {
                $(if let Some(v) = o.$f {
                    self.$f = v;
                    self.sources.$f = src;
                })*
            };
        }
        set!(
            mode,
            colors,
            kmeans,
            bw_threshold,
            alpha_threshold,
            fit,
            tolerance,
            corner_deg,
            fit_error,
            min_area,
            precision,
            seam_cover,
            gradients,
            include_size,
            scale,
            target,
            nozzle_mm,
            flatness,
            upscale,
            denoise,
            despeckle,
            optimize,
            remove_background,
            auto,
            json,
            quiet,
            report,
        );
        if let Some(v) = o.format {
            self.format = v;
            self.sources.format = src;
        }
        if let Some(v) = o.make {
            self.art.make = v;
            self.sources.make = src;
        }
        if let Some(v) = &o.palette {
            self.palette = v.clone();
            self.sources.palette = src;
        }
        // Config keeps these optional, so the overlay value is the *content*.
        if let Some(v) = o.width_mm {
            self.width_mm = Some(v);
            self.sources.width_mm = src;
        }
        if let Some(v) = o.height_mm {
            self.height_mm = Some(v);
            self.sources.height_mm = src;
        }
        if let Some(v) = o.fill_rule {
            self.fill_rule = Some(v);
            self.sources.fill_rule = src;
        }
        // Double options: `Some(None)` is an intentional auto/none.
        if let Some(v) = o.fg {
            self.fg = v;
            self.sources.fg = src;
        }
        if let Some(v) = o.background {
            self.background = v;
            self.sources.background = src;
        }
    }

    /// Mark the fields whose flag appeared on the command line as CLI-sourced.
    /// Called after the flag loop; the loop itself has already overwritten any
    /// file/preset values, so the stamping only records provenance.
    fn stamp_cli_sources(&mut self, seen: &[String]) {
        let has = |n: &str| seen.iter().any(|s| s == n);
        macro_rules! mark {
            ($($flag:literal => $field:ident),* $(,)?) => {
                $(if has($flag) {
                    self.sources.$field = Source::Cli;
                })*
            };
        }
        mark!(
            "--mode" => mode,
            "--colors" => colors,
            "--colours" => colors,
            "--kmeans" => kmeans,
            "--threshold" => bw_threshold,
            "--fg" => fg,
            "--alpha-threshold" => alpha_threshold,
            "--fit" => fit,
            "--geometry" => fit,
            "--corner" => corner_deg,
            "--corner-threshold" => corner_deg,
            "--fit-error" => fit_error,
            "--tolerance" => tolerance,
            "--min-area" => min_area,
            "--precision" => precision,
            "--seam-cover" => seam_cover,
            "--gradients" => gradients,
            "--background" => background,
            "--bg" => background,
            "--no-size" => include_size,
            "--scale" => scale,
            "--target" => target,
            "--width-mm" => width_mm,
            "--height-mm" => height_mm,
            "--nozzle" => nozzle_mm,
            "--flatness" => flatness,
            "--fill-rule" => fill_rule,
            "--json" => json,
            "--quiet" => quiet,
            "-q" => quiet,
            "--report" => report,
            "--preset" => preset,
            "-o" => output,
            "--output" => output,
            "--upscale" => upscale,
            "--denoise" => denoise,
            "--despeckle" => despeckle,
            "--optimize" => optimize,
            "--remove-background" => remove_background,
            "--remove-bg" => remove_background,
            "--palette" => palette,
            "--palette-file" => palette,
            "--auto" => auto,
            "--format" => format,
            "--make" => make,
            "--no-auto" => auto,
        );
    }
}

impl Config {
    /// Whether the 3D target is active.
    pub fn is_3d(&self) -> bool {
        matches!(self.target, Target::ThreeD)
    }

    /// Effective fill rule: the explicit one, else `nonzero` in 3D and the
    /// legacy `evenodd` on screen.
    pub fn effective_fill_rule(&self) -> crate::svg::FillRule {
        self.fill_rule.unwrap_or(if self.is_3d() {
            crate::svg::FillRule::Nonzero
        } else {
            crate::svg::FillRule::EvenOdd
        })
    }

    /// Options bundle for `crate::threed`, resolved from the parsed flags.
    pub fn threed_options(&self) -> Target3dOptions {
        Target3dOptions {
            width_mm: self.width_mm,
            height_mm: self.height_mm,
            scale: self.scale,
            nozzle_mm: self.nozzle_mm,
            flatness: self.flatness,
            fill_rule: self.effective_fill_rule(),
            precision: self.precision,
            include_size: self.include_size,
            background: self.background,
        }
    }
}

pub fn help_text() -> String {
    format!(
        "png2svg {version} - fully local picture to vector converter

Turns a picture into scalable, editable SVG paths, or into PDF, EPS, DXF, a PNG
of any size, an icon or a solid for the 3D printer. Everything happens on this
machine: no upload, no account, no credits, no rate limits.

USAGE:
    png2svg                                  open the editor
    png2svg <PICTURE>                        open the editor with a picture
    png2svg convert [OPTIONS] <INPUT> [...]  convert and exit
    png2svg completions <powershell|bash>    print a tab completion script

    Any option makes it a conversion, with or without the word 'convert'.

INPUT:
    PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP and ICO. The format is
    detected from the file's first bytes, not from its name.
    An input is a file, a folder, a pattern like '*.png', or - for standard
    input (the result then goes to standard output).
        -r, --recursive      look in subfolders of a folder or pattern too

SETTINGS:
    Every picture gets the settings that suit it: flat artwork exactly the
    colours it has and sharp corners, a photo enough colours and gradients to
    look like one. Every option set by hand still wins.
        --no-auto            use the fixed defaults listed below instead
        --preset <NAME>      use a named bundle instead (see PRESETS)

OUTPUT:
    -o, --output <FILE>      output path (default: input with a .svg extension)
                             only valid for a single input file; - writes to
                             standard output, and a folder works like --out-dir.
                             The extension picks the format: -o logo.pdf
        --format <NAME>      svg (default), pdf, eps, dxf, png, ico, stl or 3mf
                             pdf and eps keep curves and gradients; dxf is for
                             laser cutters, CNC and Silhouette Studio, with one
                             layer per colour; ico holds seven sizes, 16 to 256
        --png-size <PX>      write a PNG with this longer side, up to 30000. It
                             is drawn from the curves, so it stays sharp
        --width-mm <F>       the size of the page in millimetres, for svg, pdf,
                             eps, dxf and png as well as for 3D prints
        --out-dir <DIR>      write the results there, keeping the subfolders of
                             a --recursive run. Two pictures that would get one
                             name (logo.png, logo.jpg) do not overwrite each
                             other: the second becomes logo-jpg.svg
        --skip-existing      leave a picture alone when its result is there
    -j, --jobs <N>           pictures converted at the same time (default: up
                             to 4, depending on the machine)
        --preview <FILE>     also write the result as a PNG, at most 2048 px
        --compare <FILE>     also write original and result side by side as a
                             PNG, to judge the result without an SVG viewer
        --no-size            emit only viewBox, no width/height attributes
        --scale <F>          width/height scale factor (default 1.0)
        --background <COLOR> paint a background rect ('none' to omit)
        --precision <N>      decimal places in path data (default 2)
        --optimize <N>       SVG compactness, 0..=2 (default 2, the smallest)
                             0 = absolute coordinates, 'M x,y L x,y ...'
                             1 = relative coordinates, 'm x,y l dx,dy ...'
                             2 = 1 plus shorthand commands (h, v, and a
                                 repeated command letter is written once)
                             Geometry is identical at all three levels; only
                             the text differs. 2 is typically 20-40 % smaller.
        --seam-cover <PX>    0..=2 (default 0, --auto uses 1.2). Where two areas
                             meet, a renderer that smooths edges lets a hairline
                             of the background through. This puts a little of
                             the lower colour under the upper one, so nothing
                             shines through and no outline moves. 0 keeps the
                             areas strictly side by side, for cutting machines.
        --gradients          fill smooth ramps of the picture with gradients
                             instead of flat bands (on for photos with the
                             automatic settings). Bands of one ramp become one
                             area with one straight or round gradient; even
                             colours are never touched.

WHAT TO MAKE OF THE PICTURE:
        --make <picture|sticker|numbers|outlines>
                             picture  = the picture itself (default)
                             sticker  = the picture on a border, with a line to
                                        cut along (a spot colour named
                                        CutContour in PDF, a layer named CUT in
                                        DXF, never in a PNG)
                             numbers  = a page to paint by numbers, with the
                                        colours below
                             outlines = only the lines, to colour in or engrave
        --border <PERCENT>   sticker border in percent of the longer side
                             (default 3; 0 = cut right at the edge)
        --border-color <COLOR>  its colour (default white)
        --no-cut-line        only the border, no line to cut along
        --detail <1..5>      how fine the areas to paint are (default 3)
        --paints <N>         the most colours to paint with, 2..64 (default 24)

COLOUR REDUCTION:
        --mode <color|bw>    'color' = palette tracing, 'bw' = single ink colour
                             (default: color)
        --colors <N>         palette size, 2..=256 (default 16)
        --kmeans <N>         k-means refinement passes, 0 disables (default 4)
        --threshold <F>      luminance cut for --mode bw, 0..255 (default 128)
        --adaptive           --mode bw: Bradley-Roth local thresholding instead
                             of one global cutoff. A single cutoff fails on any
                             unevenly lit scan - one corner goes solid black
                             while the opposite loses its lines. Comparing each
                             pixel with its own neighbourhood cancels the
                             lighting gradient.
        --adaptive-window <N> neighbourhood side in px, 0 = auto (default 0,
                             which uses 1/8 of the shorter side)
        --adaptive-t <F>     how far below the local mean counts as ink, in
                             percent (default 15)
        --fg <COLOR|auto>    ink colour for --mode bw (default auto = mean ink)
        --alpha-threshold <N> alpha below this counts as transparent (default 8)
        --color-precision <N> significant bits per channel when forming regions,
                             1..=8 (default 8 = off). Lower merges colours that
                             differ only in noise, which is what decides how
                             many gradient layers survive. The output colour
                             keeps full precision; only region forming coarsens.
        --palette <LIST>     snap every pixel to these colours, e.g.
                             '#112233,#445566'. Overrides --colors. This is the
                             only way to guarantee an exact swatch in the
                             output, which is what brand colours need.
        --palette-file <F>   same, one colour per line (or comma separated)

BEFORE TRACING:
        --denoise <F>        blur radius in source pixels, 0..=4 (default 0).
                             For grainy photos; flat artwork does not need it.
        --upscale <N>        trace at N times the resolution, 1..=4 (default 1).
                             Rarely useful: borders are measured to a fraction
                             of a pixel anyway, from the soft edge pixels.

GEOMETRY:
        --fit <spline|polygon>
                             spline = smooth least-squares cubic Beziers, with
                             corner detection so squares stay square (default)
                             polygon = straight edges, smaller files
        --corner <DEG>       turn angle at which a vertex counts as a corner and
                             is never smoothed across (default 60)
        --fit-error <F>      how far a curve may stray from the measured border,
                             in pixels (default 0.3). Larger = fewer points.
        --tolerance <F>      the same for --fit polygon (default 1.0); 0 writes
                             the exact outline of the pixels

3D TARGET (output meant for a slicer, not a screen):
        --target <screen|3d>
                             screen = the classic SVG for browsers (default)
                             3d = physical size in mm, fill-rule=nonzero with
                             holes wound the other way, plus geometry checks
                             that refuse open or self-crossing loops
        --width-mm <F>       physical width in millimetres; the height follows
                             from the image aspect (pass only one of the two)
        --height-mm <F>      physical height in millimetres
        --nozzle <F>         nozzle diameter in mm for the thin-wall warning
                             (default 0.4; a warning only, the file is written)
        --flatness <F>       flatten Bezier segments to polylines within F px
                             (0 keeps the curves; default 0)
        --fill-rule <nonzero|evenodd>
                             hole winding; 3d defaults to nonzero, screen
                             stays evenodd (default per target)
        --stl                write a printable STL instead of an SVG: one
                             object, a body of --thickness-mm, and every
                             colour area raised by its own step so each one
                             is its own surface in the slicer
        --3mf                write a 3MF instead: the same solid, but with one
                             part per colour and the colour written down, so
                             the slicer colours the areas by itself
        --thickness-mm <F>   body thickness under the areas (default 3)
        --step-mm <F>        height difference between two neighbouring
                             areas (default 0.02)
        --back <flat|mirror|through>
                             the back of the print: flat = one colour,
                             mirror = the picture again, readable from
                             behind, through = the picture straight
                             through, so it reads the wrong way round
                             (default flat)

PRESETS (named bundles of the flags above; every flag set explicitly wins):
        --preset <logo|icon|photo|scan|lineart>
                             logo    sharp corners, small palette:
                                     --mode color --colors 8 --kmeans 8 --fit spline
                                     --corner 50 --fit-error 0.25 --min-area 1
                                     --alpha-threshold 4 --seam-cover 1.2
                             icon    tiny palette, noise filter high:
                                     --mode color --colors 4 --kmeans 4 --fit spline
                                     --corner 55 --fit-error 0.4 --min-area 6
                                     --alpha-threshold 16 --seam-cover 1.2
                             photo   many colours, highest fidelity:
                                     --mode color --colors 64 --kmeans 16 --fit spline
                                     --corner 60 --fit-error 0.5 --min-area 4
                                     --alpha-threshold 8 --seam-cover 1.2
                             scan    one ink, clear threshold, polygon:
                                     --mode bw --threshold 140 --fg auto
                                     --alpha-threshold 8 --fit polygon --tolerance 0.6
                                     --min-area 4
                             lineart faithful stroke, transparent:
                                     --mode bw --threshold 128 --fg auto
                                     --alpha-threshold 8 --fit spline --corner 60
                                     --fit-error 0.3 --min-area 2
                                     --background none

PROJECT CONFIG (png2svg.toml in the working directory, or --config <FILE>):
    Keys are the long flags without '--' (underscores instead of dashes are
    also accepted), plus [output] for background/scale/precision/no-size:
        mode          = \"color\"
        colors        = 8
        min_area      = 6
        report        = true
        [output]
        background    = \"none\"
    Precedence, weakest first: built-in default -> --preset -> png2svg.toml
    -> command line flags. Path flags are not accepted there.

INSPECTION (nothing is written, the exit code is the signal):
        --check              convert in memory and check the geometry quality;
                             exit 0 = clean, exit 2 = quality violation
                             (self-crossing ring or mean kink >= 15 deg),
                             exit 1 = unreadable image
        --dry-run            print input -> output, the resolved preset and
                             the effective parameters per file, without
                             converting anything
        --print-config       print the fully resolved configuration with the
                             source of every field (preset | file | cli |
                             default); needs no input file
        --stats              describe the image and suggest palette size,
                             denoise and upscale for it; writes nothing

COMMON:
        --min-area <F>       drop shapes smaller than N square pixels
                             (default 2; use 0 to keep everything)
        --despeckle <N>      absorb colour islands of up to N pixels into their
                             neighbours before tracing, which removes the slivers
                             that form between two areas or along a curve
                             (default 2; 8..24 is what a clean, hand-made SVG
                             looks like; 0 keeps every island)
        --remove-background  make every area that touches the image edge
                             transparent. A logo on a plain field loses the
                             field and keeps the white inside it, so the SVG
                             sits on whatever it is placed on

MISC:
        --report             print a geometry quality report (ring and curve
                             counts, jaggedness in degrees, self-intersections);
                             in --target 3d the physical size/winding summary
                             always goes to stderr
        --json               machine readable summary on stdout, with the
                             quality numbers: kinks, crossings, and how far the
                             result is from the picture (meanError 0..255,
                             offShare 0..1)
    -q, --quiet              suppress per-file output
    -h                       the short help
        --help               this help
    -V, --version            show the version

EXIT CODE:
    0 everything was converted, 1 at least one picture failed, 2 a wrong
    option (or a quality violation with --check)

COLOUR FORMAT:
    #rgb, #rrggbb, rgb(r,g,b), black, white, none

EXAMPLES:
    png2svg convert logo.png
    png2svg convert *.png --out-dir svg
    png2svg convert pictures -r --out-dir svg --skip-existing
    png2svg convert - < logo.png > logo.svg
    png2svg logo.png -o logo.svg --colors 8 --fit spline --corner 70
    png2svg circle.png --colors 4 --fit-error 0.2
    png2svg scan.png --mode bw --threshold 140 --fg '#1b1b1b'
    png2svg icons/*.png --colors 4 --min-area 6 --json
    png2svg logo.png --target 3d --width-mm 60 -o logo-3d.svg
    png2svg logo.png -o logo.pdf --width-mm 100
    png2svg logo.png --png-size 4096 -o poster.png
    png2svg logo.png --remove-background --make sticker -o sticker.pdf
    png2svg photo.jpg --make numbers --colors 16 -o page.pdf
    png2svg logo.png --stl --width-mm 80 --thickness-mm 3 -o logo.stl
    png2svg logo.png --3mf --width-mm 80 -o logo.3mf
",
        version = VERSION
    )
}

/// The short help: what most runs need, on one screen.
pub fn short_help() -> String {
    format!(
        "png2svg {VERSION} - pictures to SVG, PDF, DXF, STL and 3MF, on this machine

    png2svg                             open the editor
    png2svg convert logo.png            logo.svg next to the picture
    png2svg convert *.png --out-dir svg
    png2svg convert logo.png -o logo.pdf
    png2svg convert logo.png --3mf --width-mm 80

    (settings are picked per picture; --no-auto uses fixed defaults)
    --colors <N>          palette size, 2..256
    --palette <LIST>      exactly these colours: '#112233,#ffffff'
    --remove-background   make what touches the image edge transparent
    --preset <NAME>       {}
    --fit-error <PX>      how closely curves follow the picture
    --despeckle <N>       swallow colour islands of up to N pixels
    -o, --output <FILE>   one result            --out-dir <DIR>  many results
    -r, --recursive       subfolders too        --skip-existing  only new ones
    -o logo.pdf           or .eps .dxf .png .ico .stl .3mf
    --make <WHAT>         sticker | numbers | outlines
    --width-mm <F>        the size of the page or of the printed model
    --compare <FILE>      a PNG with original and result side by side
    --json                machine readable report

png2svg --help lists every option.
",
        PresetKind::names().join(", ")
    )
}

/// Every option of `convert`, with the values it can take (empty = a switch,
/// `FILE`/`N`/... = free text). Feeds the tab completion and the "did you mean"
/// hint; a test keeps it in step with the parser.
pub const OPTIONS: &[(&str, &str)] = &[
    ("--auto", ""),
    ("--no-auto", ""),
    ("--output", "FILE"),
    ("--out-dir", "DIR"),
    ("--recursive", ""),
    ("--skip-existing", ""),
    ("--jobs", "N"),
    ("--preview", "FILE"),
    ("--compare", "FILE"),
    ("--preset", "logo icon photo scan lineart"),
    ("--config", "FILE"),
    ("--mode", "color bw"),
    ("--colors", "N"),
    ("--kmeans", "N"),
    ("--color-precision", "N"),
    ("--palette", "LIST"),
    ("--palette-file", "FILE"),
    ("--remove-background", ""),
    ("--adaptive", ""),
    ("--adaptive-window", "N"),
    ("--adaptive-t", "N"),
    ("--threshold", "N"),
    ("--fg", "COLOR"),
    ("--alpha-threshold", "N"),
    ("--fit", "spline polygon"),
    ("--corner", "N"),
    ("--fit-error", "N"),
    ("--tolerance", "N"),
    ("--min-area", "N"),
    ("--despeckle", "N"),
    ("--precision", "N"),
    ("--optimize", "0 1 2"),
    ("--seam-cover", "N"),
    ("--gradients", ""),
    ("--background", "COLOR"),
    ("--scale", "N"),
    ("--denoise", "N"),
    ("--upscale", "1 2 3 4"),
    ("--target", "screen 3d"),
    ("--width-mm", "N"),
    ("--height-mm", "N"),
    ("--nozzle", "N"),
    ("--flatness", "N"),
    ("--fill-rule", "nonzero evenodd"),
    ("--format", "svg pdf eps dxf png ico stl 3mf"),
    ("--png-size", "N"),
    ("--make", "picture sticker numbers outlines"),
    ("--border", "N"),
    ("--border-color", "COLOR"),
    ("--no-cut-line", ""),
    ("--detail", "1 2 3 4 5"),
    ("--paints", "N"),
    ("--stl", ""),
    ("--3mf", ""),
    ("--thickness-mm", "N"),
    ("--step-mm", "N"),
    ("--back", "flat mirror through"),
    ("--check", ""),
    ("--stats", ""),
    ("--dry-run", ""),
    ("--print-config", ""),
    ("--no-size", ""),
    ("--json", ""),
    ("--report", ""),
    ("--quiet", ""),
    ("--help", ""),
    ("--version", ""),
];

/// How many single-letter edits turn `a` into `b`.
fn edits(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut corner = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (corner + (ca != *cb) as usize).min(row[j] + 1).min(row[j + 1] + 1);
            corner = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// The option that was probably meant, when one is close enough.
fn suggestion(typed: &str) -> Option<&'static str> {
    OPTIONS
        .iter()
        .map(|(name, _)| (edits(&typed.to_lowercase(), name), *name))
        .min()
        .filter(|(distance, name)| *distance <= (name.len() / 4).clamp(1, 3))
        .map(|(_, name)| name)
}

fn unknown_option(typed: &str) -> CliError {
    CliError::Message(match suggestion(typed) {
        Some(name) => format!("unknown option '{typed}' - did you mean {name}?"),
        None => format!("unknown option '{typed}'"),
    })
}

/// The tab completion script for a shell.
pub fn completions(shell: &str) -> Result<String, String> {
    let values = |v: &str| {
        if v.chars().any(|c| c.is_ascii_lowercase() || c.is_ascii_digit()) {
            v.split(' ').map(str::to_string).collect::<Vec<_>>()
        } else {
            Vec::new()
        }
    };
    match shell {
        "powershell" | "pwsh" => {
            let table: String = OPTIONS
                .iter()
                .map(|(name, v)| {
                    let list: Vec<String> = values(v).iter().map(|x| format!("'{x}'")).collect();
                    format!("    '{name}' = @({})\n", list.join(", "))
                })
                .collect();
            Ok(format!(
                "# png2svg tab completion. Add this line to your $PROFILE:\n\
                 #   png2svg completions powershell | Out-String | Invoke-Expression\n\
                 $png2svgOptions = [ordered]@{{\n{table}}}\n\
                 Register-ArgumentCompleter -Native -CommandName png2svg, png2svg.exe -ScriptBlock {{\n    \
                 param($word, $ast, $cursor)\n    \
                 $before = @($ast.CommandElements | Where-Object {{ $_.Extent.EndOffset -lt $cursor }} | ForEach-Object {{ $_.ToString() }})\n    \
                 $last = if ($before.Count) {{ $before[-1] }} else {{ '' }}\n    \
                 $offer = if ($png2svgOptions.Contains($last) -and $png2svgOptions[$last].Count) {{ $png2svgOptions[$last] }}\n        \
                 elseif ($word.StartsWith('-')) {{ $png2svgOptions.Keys }}\n        \
                 elseif ($before.Count -le 1) {{ 'convert', 'completions' }}\n    \
                 $offer | Where-Object {{ $_ -like \"$word*\" }} | ForEach-Object {{\n        \
                 [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_)\n    }}\n}}\n"
            ))
        }
        "bash" => {
            let cases: String = OPTIONS
                .iter()
                .filter(|(_, v)| !values(v).is_empty())
                .map(|(name, v)| {
                    format!("    {name}) COMPREPLY=($(compgen -W '{v}' -- \"$word\")); return;;\n")
                })
                .collect();
            let names: Vec<&str> = OPTIONS.iter().map(|(n, _)| *n).collect();
            Ok(format!(
                "# png2svg tab completion:  source <(png2svg completions bash)\n\
                 _png2svg() {{\n  \
                 local word=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  \
                 case \"${{COMP_WORDS[COMP_CWORD-1]}}\" in\n{cases}  esac\n  \
                 if [[ \"$word\" == -* ]]; then\n    \
                 COMPREPLY=($(compgen -W '{}' -- \"$word\"))\n  \
                 elif [[ $COMP_CWORD -eq 1 ]]; then\n    \
                 COMPREPLY=($(compgen -W 'convert completions' -- \"$word\") $(compgen -f -- \"$word\"))\n  fi\n}}\n\
                 complete -o default -F _png2svg png2svg png2svg.exe\n",
                names.join(" ")
            ))
        }
        _ => Err(format!("no completion for '{shell}' (expected 'powershell' or 'bash')")),
    }
}

/// A colour list from a config file: the same spelling as `--palette`.
pub fn palette_from_text(text: &str) -> Result<Vec<Rgba>, String> {
    parse_palette_list(text).map_err(|e| match e {
        CliError::Message(m) => m,
        _ => "not a list of colours".to_string(),
    })
}

/// Parse a comma/whitespace/newline separated colour list for `--palette`.
///
/// Accepts everything `--fg` accepts (`#rgb`, `#rrggbb`, `rgb(r,g,b)`, names),
/// so a palette file can be written as one hex per line.
fn parse_palette_list(text: &str) -> Result<Vec<Rgba>, CliError> {
    let mut out = Vec::new();
    for token in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let colour = parse_color(token).ok_or_else(|| {
            CliError::Message(format!("cannot parse palette colour '{}'", token))
        })?;
        out.push(colour);
    }
    if out.is_empty() {
        return Err(CliError::Message(
            "--palette needs at least one colour".into(),
        ));
    }
    if out.len() > 256 {
        return Err(CliError::Message(
            "--palette accepts at most 256 colours".into(),
        ));
    }
    Ok(out)
}

pub fn parse_format(name: &str) -> Result<Format, String> {
    Format::from_name(name).ok_or_else(|| {
        let all: Vec<&str> = Format::ALL.iter().map(|f| f.extension()).collect();
        format!("unknown format '{name}' (expected one of {})", all.join(", "))
    })
}

pub fn parse_make(name: &str) -> Result<crate::art::Make, String> {
    crate::art::Make::from_name(name).ok_or_else(|| {
        let all: Vec<&str> = crate::art::Make::ALL.iter().map(|m| m.name()).collect();
        format!("cannot make '{name}' (expected one of {})", all.join(", "))
    })
}

/// Read a palette file for the window's "From file\u{2026}" button.
///
/// Same format as `--palette-file`: one colour per line or a comma-separated
/// list, with `#rgb`, `#rrggbb`, `#rrggbbaa` and `rgb(r,g,b)` all accepted. The
/// error is a plain sentence, because it goes straight into the status line.
pub fn read_palette_file(path: &std::path::Path) -> Result<Vec<Rgba>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    match parse_palette_list(&text) {
        Ok(list) => Ok(list),
        Err(CliError::Message(m)) => Err(m),
        Err(_) => Err("That file holds no colours.".to_string()),
    }
}

/// First pass over the argument vector: everything that must be known before
/// the flags are applied, because it decides the *lower* layers (preset,
/// config file) that the flags themselves then override. Also records which
/// flags appeared at all, so `--print-config` can tag their fields `cli`.
struct PreScan {
    preset: Option<String>,
    config: Option<String>,
    /// Flag names as written (for provenance stamping).
    seen: Vec<String>,
}

fn prescan(args: &[String]) -> Result<PreScan, CliError> {
    let mut pre = PreScan {
        preset: None,
        config: None,
        seen: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--" {
            break; // everything after is an input path
        }
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v.to_string())),
            _ => (arg, None),
        };

        macro_rules! take {
            () => {
                match inline.clone() {
                    Some(v) => v,
                    None => {
                        i += 1;
                        args.get(i)
                            .cloned()
                            .ok_or_else(|| {
                                CliError::Message(format!("option {} requires a value", name))
                            })?
                    }
                }
            };
        }

        match name {
            "--preset" => pre.preset = Some(take!()),
            "--config" => pre.config = Some(take!()),
            _ if inline.is_none() && (OPTIONS.iter().any(|&(option, value)| option == name && !value.is_empty())
                || matches!(name, "-o" | "-j" | "--colours" | "--colour-precision" | "--geometry"
                    | "--corner-threshold" | "--length" | "--length-threshold" | "--splice"
                    | "--splice-threshold" | "--simplify" | "--smooth" | "--seam" | "--bg")) => {
                i += 1;
            }
            _ => {}
        }
        if name.starts_with('-') && name.len() > 1 {
            pre.seen.push(name.to_string());
        }
        i += 1;
    }
    Ok(pre)
}

/// Load the config file layer: an explicit `--config <FILE>`, else a
/// discovered `png2svg.toml` in the working directory (absent = no layer,
/// present-but-broken = a hard error).
fn load_config_layer(path: Option<&str>) -> Result<Option<config::FileConfig>, CliError> {
    let path = match path {
        Some(p) => PathBuf::from(p),
        None => match config::discover() {
            Some(p) => p,
            None => return Ok(None),
        },
    };
    config::load(&path)
        .map(Some)
        .map_err(CliError::Message)
}

pub fn parse(args: Vec<String>) -> Result<Config, CliError> {
    let pre = prescan(&args)?;
    let file = load_config_layer(pre.config.as_deref())?;

    // Layer 1: the preset. A preset named on the command line outranks one
    // named in the file; both outrank the built-in defaults.
    let cli_preset = match &pre.preset {
        Some(name) => Some(PresetKind::from_name(name).ok_or_else(|| {
            CliError::Message(format!(
                "unknown --preset '{}' (expected one of {})",
                name,
                PresetKind::names().join(", ")
            ))
        })?),
        None => None,
    };
    let mut cfg = Config::default();
    if let Some(kind) = cli_preset.or_else(|| file.as_ref().and_then(|f| f.preset)) {
        let from_cli = cli_preset.is_some();
        cfg.apply_overlay(
            &kind.bundle(),
            if from_cli {
                Source::Preset
            } else {
                Source::File
            },
        );
        cfg.sources.preset = if from_cli { Source::Cli } else { Source::File };
        cfg.preset = Some(kind);
    }
    // Layer 2: the file's individual keys.
    if let Some(f) = &file {
        cfg.apply_overlay(&f.overlay, Source::File);
    }
    // Layer 3: the flags themselves (the loop below), which always win.

    let mut it = args.into_iter();

    while let Some(arg) = it.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };

        macro_rules! value {
            () => {
                match inline.clone() {
                    Some(v) => v,
                    None => match it.next() {
                        Some(v) => v,
                        None => {
                            return Err(CliError::Message(format!(
                                "option {} requires a value",
                                name
                            )))
                        }
                    },
                }
            };
        }

        macro_rules! number {
            (f64) => {{
                let v = number!(float f64);
                if !v.is_finite() {
                    return Err(CliError::Message(format!("option {} expects a finite number", name)));
                }
                v
            }};
            ($t:ty) => {
                number!(float $t)
            };
            (float $t:ty) => {
                match value!().parse::<$t>() {
                    Ok(v) => v,
                    Err(_) => {
                        return Err(CliError::Message(format!(
                            "option {} expects a number",
                            name
                        )))
                    }
                }
            };
        }

        match name.as_str() {
            "-h" => return Err(CliError::Help(short_help())),
            "--help" => return Err(CliError::Help(help_text())),
            "-V" | "--version" => return Err(CliError::Version(VERSION.to_string())),
            "-o" | "--output" => {
                let v = value!();
                let path = PathBuf::from(&v);
                if v.ends_with(['/', '\\']) || path.is_dir() {
                    cfg.out_dir = Some(path);
                } else {
                    cfg.output = Some(path);
                }
            }
            "--out-dir" => cfg.out_dir = Some(PathBuf::from(value!())),
            "-r" | "--recursive" => cfg.recursive = true,
            "--skip-existing" => cfg.skip_existing = true,
            "-j" | "--jobs" => {
                let v: usize = number!(usize);
                if !(1..=64).contains(&v) {
                    return Err(CliError::Message("--jobs must be 1..64".into()));
                }
                cfg.jobs = v;
            }
            "--auto" => cfg.auto = true,
            "--no-auto" => cfg.auto = false,
            "--preview" => cfg.preview = Some(PathBuf::from(value!())),
            "--compare" => cfg.compare = Some(PathBuf::from(value!())),
            "--mode" => {
                let v = value!().to_ascii_lowercase();
                cfg.mode = match v.as_str() {
                    "color" | "colour" => Mode::Color,
                    "bw" | "blackwhite" | "black-white" | "binary" | "mono" => Mode::Bw,
                    _ => {
                        return Err(CliError::Message(format!(
                            "unknown --mode '{}' (expected 'color' or 'bw')",
                            v
                        )))
                    }
                };
            }
            "--colors" | "--colours" => {
                let v: i64 = number!(i64);
                if !(2..=256).contains(&v) {
                    return Err(CliError::Message("--colors must be between 2 and 256".into()));
                }
                cfg.colors = v as usize;
            }
            "--kmeans" => cfg.kmeans = number!(u32),
            "--color-precision" | "--colour-precision" => {
                let v: i64 = number!(i64);
                if !(1..=8).contains(&v) {
                    return Err(CliError::Message(
                        "--color-precision must be between 1 and 8".into(),
                    ));
                }
                cfg.color_precision = v as u8;
            }
            "--palette" => {
                cfg.palette = parse_palette_list(&value!())?;
            }
            "--palette-file" => {
                let path = value!();
                let text = std::fs::read_to_string(&path).map_err(|e| {
                    CliError::Message(format!("cannot read palette file {}: {}", path, e))
                })?;
                cfg.palette = parse_palette_list(&text)?;
            }
            "--remove-background" | "--remove-bg" => cfg.remove_background = true,
            "--adaptive" => cfg.bw_adaptive = true,
            "--adaptive-window" => {
                cfg.bw_adaptive_window = number!(u32);
                cfg.bw_adaptive = true;
            }
            "--adaptive-t" => {
                let v = number!(f64);
                if !(0.0..=100.0).contains(&v) {
                    return Err(CliError::Message("--adaptive-t must be 0..100 percent".into()));
                }
                cfg.bw_adaptive_t = v;
                cfg.bw_adaptive = true;
            }
            "--threshold" => {
                let v = number!(f64);
                if !(0.0..=255.0).contains(&v) {
                    return Err(CliError::Message("--threshold must be 0..255".into()));
                }
                cfg.bw_threshold = v;
            }
            "--fg" => {
                let v = value!();
                if v.eq_ignore_ascii_case("auto") {
                    cfg.fg = None;
                } else {
                    cfg.fg = Some(parse_color(&v).ok_or_else(|| {
                        CliError::Message(format!("cannot parse --fg colour '{}'", v))
                    })?);
                }
            }
            "--alpha-threshold" => {
                let v: i64 = number!(i64);
                if !(0..=255).contains(&v) {
                    return Err(CliError::Message("--alpha-threshold must be 0..255".into()));
                }
                cfg.alpha_threshold = v as u8;
            }
            "--fit" | "--geometry" => {
                let v = value!().to_ascii_lowercase();
                cfg.fit = match v.as_str() {
                    "spline" | "curve" | "bezier" | "smooth" => FitMode::Spline,
                    "polygon" | "poly" | "line" | "lines" => FitMode::Polygon,
                    _ => {
                        return Err(CliError::Message(format!(
                            "unknown --fit '{}' (expected 'spline' or 'polygon')",
                            v
                        )))
                    }
                };
            }
            "--corner" | "--corner-threshold" => {
                let v: f64 = number!(f64);
                if !(0.0..=180.0).contains(&v) {
                    return Err(CliError::Message("--corner must be 0..180 degrees".into()));
                }
                cfg.corner_deg = v;
            }
            // Options of the old tracer. A script that still passes them gets a
            // better result than before and not an error.
            "--length" | "--length-threshold" | "--splice" | "--splice-threshold"
            | "--simplify" | "--smooth" => {
                let _ = value!();
                eprintln!("note: {name} has no effect any more, outlines are measured now");
            }
            "--fit-error" => {
                let v: f64 = number!(f64);
                if v <= 0.0 {
                    return Err(CliError::Message("--fit-error must be positive".into()));
                }
                cfg.fit_error = v;
            }
            "--tolerance" => {
                let v: f64 = number!(f64);
                if v < 0.0 {
                    return Err(CliError::Message("--tolerance cannot be negative".into()));
                }
                cfg.tolerance = v;
            }
            "--min-area" => {
                let v: f64 = number!(f64);
                if v < 0.0 {
                    return Err(CliError::Message("--min-area cannot be negative".into()));
                }
                cfg.min_area = v;
            }
            "--despeckle" => {
                let v: usize = number!(usize);
                if v > 4000 {
                    return Err(CliError::Message("--despeckle must be 0..4000".into()));
                }
                cfg.despeckle = v;
            }
            "--precision" => {
                let v: u32 = number!(u32);
                if v > 6 {
                    return Err(CliError::Message("--precision must be 0..6".into()));
                }
                cfg.precision = v as usize;
            }
            "--optimize" => {
                let v: u8 = number!(u8);
                if v > 2 {
                    return Err(CliError::Message("--optimize must be 0, 1 or 2".into()));
                }
                cfg.optimize = v;
            }
            "--seam-cover" | "--seam" => {
                let v: f64 = number!(f64);
                if !(0.0..=2.0).contains(&v) {
                    return Err(CliError::Message("--seam-cover must be 0..2 px".into()));
                }
                cfg.seam_cover = v;
            }
            "--gradients" => cfg.gradients = true,
            "--background" | "--bg" => {
                let v = value!();
                let lower = v.trim().to_ascii_lowercase();
                cfg.background = if lower == "none" || lower == "transparent" {
                    None
                } else {
                    Some(parse_color(&v).ok_or_else(|| {
                        CliError::Message(format!("cannot parse --background colour '{}'", v))
                    })?)
                };
            }
            "--scale" => {
                let v: f64 = number!(f64);
                if !(v.is_finite()) || v <= 0.0 {
                    return Err(CliError::Message("--scale must be positive".into()));
                }
                cfg.scale = v;
            }
            "--denoise" => {
                let v: f64 = number!(f64);
                if !(v.is_finite()) || !(0.0..=4.0).contains(&v) {
                    return Err(CliError::Message(
                        "--denoise must be a number from 0 to 4".into(),
                    ));
                }
                cfg.denoise = v;
            }
            "--upscale" => {
                let v: f64 = number!(f64);
                if !(v.is_finite()) || v.fract() != 0.0 || !(1.0..=4.0).contains(&v) {
                    return Err(CliError::Message(
                        "--upscale must be a whole number from 1 to 4".into(),
                    ));
                }
                cfg.upscale = v as u32;
            }
                        "--target" => {
                let v = value!().to_ascii_lowercase();
                cfg.target = match v.as_str() {
                    "screen" | "2d" | "screen-mode" => Target::Screen,
                    "3d" | "threed" | "three-d" | "print" | "printer" => Target::ThreeD,
                    _ => {
                        return Err(CliError::Message(format!(
                            "unknown --target '{}' (expected 'screen' or '3d')",
                            v
                        )))
                    }
                };
            }
            "--width-mm" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v <= 0.0 {
                    return Err(CliError::Message(
                        "--width-mm must be a positive number of millimetres".into(),
                    ));
                }
                cfg.width_mm = Some(v);
            }
            "--height-mm" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v <= 0.0 {
                    return Err(CliError::Message(
                        "--height-mm must be a positive number of millimetres".into(),
                    ));
                }
                cfg.height_mm = Some(v);
            }
            "--nozzle" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v <= 0.0 {
                    return Err(CliError::Message(
                        "--nozzle must be positive (millimetres)".into(),
                    ));
                }
                cfg.nozzle_mm = v;
            }
            "--flatness" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v < 0.0 {
                    return Err(CliError::Message(
                        "--flatness must be >= 0 (px; 0 keeps the Bezier segments)".into(),
                    ));
                }
                cfg.flatness = v;
            }
            "--fill-rule" => {
                let v = value!().to_ascii_lowercase();
                cfg.fill_rule = Some(match v.as_str() {
                    "nonzero" | "non-zero" => crate::svg::FillRule::Nonzero,
                    "evenodd" | "even-odd" => crate::svg::FillRule::EvenOdd,
                    _ => {
                        return Err(CliError::Message(format!(
                            "unknown --fill-rule '{}' (expected 'nonzero' or 'evenodd')",
                            v
                        )))
                    }
                });
            }
            "--stl" | "--3mf" | "--mf" => {
                let solid = if name == "--stl" { Format::Stl } else { Format::Mf3 };
                if cfg.sources.format == Source::Cli && cfg.format != solid {
                    return Err(CliError::Message("only one output format at a time".into()));
                }
                cfg.format = solid;
                cfg.sources.format = Source::Cli;
            }
            "--format" => {
                cfg.format = parse_format(&value!()).map_err(CliError::Message)?;
                cfg.sources.format = Source::Cli;
            }
            "--png-size" => {
                let v: usize = number!(usize);
                if !(16..=crate::export::MAX_SIDE).contains(&v) {
                    return Err(CliError::Message(format!(
                        "--png-size must be 16..{} pixels",
                        crate::export::MAX_SIDE
                    )));
                }
                cfg.png_size = v;
                if cfg.sources.format != Source::Cli {
                    cfg.format = Format::Png;
                    cfg.sources.format = Source::Cli;
                }
            }
            "--make" => cfg.art.make = parse_make(&value!()).map_err(CliError::Message)?,
            "--border" => {
                let v = number!(f64);
                if !(0.0..=50.0).contains(&v) {
                    return Err(CliError::Message("--border must be 0..50 percent".into()));
                }
                cfg.art.border = v;
            }
            "--border-color" | "--border-colour" => {
                let v = value!();
                cfg.art.border_color = parse_color(&v)
                    .ok_or_else(|| CliError::Message(format!("cannot parse --border-color '{v}'")))?;
            }
            "--no-cut-line" => cfg.art.cut_line = false,
            "--detail" => {
                let v: u8 = number!(u8);
                if !(1..=5).contains(&v) {
                    return Err(CliError::Message("--detail must be 1..5".into()));
                }
                cfg.art.detail = v;
            }
            "--paints" => {
                let v: u8 = number!(u8);
                if !(2..=64).contains(&v) {
                    return Err(CliError::Message("--paints must be 2..64".into()));
                }
                cfg.art.paints = v;
            }
            "--thickness-mm" | "--thickness" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v <= 0.0 {
                    return Err(CliError::Message(
                        "--thickness-mm must be a positive number of millimetres".into(),
                    ));
                }
                cfg.thickness_mm = v;
            }
            "--step-mm" => {
                let v: f64 = number!(f64);
                if !v.is_finite() || v <= 0.0 {
                    return Err(CliError::Message(
                        "--step-mm must be a positive number of millimetres".into(),
                    ));
                }
                cfg.step_mm = v;
            }
            "--back" => {
                let v = value!().to_ascii_lowercase();
                cfg.back = match crate::stl::BackSide::from_name(&v) {
                    Some(b) => b,
                    None => {
                        return Err(CliError::Message(format!(
                            "unknown --back '{}' (expected 'flat', 'mirror' or 'through')",
                            v
                        )))
                    }
                };
            }
                        // Settings layer (A4, Phase B): resolved in the pre-scan above,
            // before the file layer, because every flag set here must win.
            "--preset" => {
                value!(); // consumed; the bundle is already layered in
            }
            "--config" => {
                value!(); // consumed; the file is already layered in
            }
            "--check" => cfg.check = true,
            "--stats" => cfg.stats = true,
            "--dry-run" => cfg.dry_run = true,
            "--print-config" => cfg.print_config = true,
            "--no-size" => cfg.include_size = false,
            "--json" => cfg.json = true,
            "--report" => cfg.report = true,
            "--quiet" | "-q" => cfg.quiet = true,
            "--" => {
                for rest in it.by_ref() {
                    cfg.inputs.push(PathBuf::from(rest));
                }
            }
            other => {
                if other.starts_with('-') && other.len() > 1 {
                    return Err(unknown_option(other));
                }
                cfg.inputs.push(PathBuf::from(arg));
            }
        }
    }

    // Layer 3 finished: stamp which fields the command line touched, then
    // decide the terminal inspection modes (`--check`/`--dry-run`/
    // `--print-config`). They run here, at the end of the precedence chain,
    // and decide the process exit code themselves - that keeps the whole
    // Default -> --preset -> toml -> CLI chain in one place.
    cfg.stamp_cli_sources(&pre.seen);

    // `--print-config` is pure inspection and needs no input file; the other
    // modes iterate the inputs, so they still require at least one.
    if cfg.inputs.is_empty() && !cfg.print_config {
        return Err(CliError::Message("no input file given".into()));
    }
    // Without a preset, the settings come from the picture unless asked
    // otherwise: the fixed defaults suit no picture as well.
    if cfg.preset.is_none() && cfg.sources.auto == Source::Default {
        cfg.auto = true;
    }
    if cfg.auto && cfg.preset.is_some() {
        return Err(CliError::Message(
            "--auto and --preset both choose the settings; use one of them".into(),
        ));
    }
    // `-o logo.pdf` says it all.
    if let Some(format) = cfg.output.as_deref().and_then(Format::of_path) {
        if cfg.sources.format != Source::Cli {
            cfg.format = format;
        }
    }
    (cfg.inputs, cfg.roots) =
        crate::files::expand(&cfg.inputs, cfg.recursive).map_err(CliError::Message)?;
    let many = cfg.inputs.len() > 1;
    for (given, flag) in [
        (cfg.output.is_some(), "--output"),
        (cfg.preview.is_some(), "--preview"),
        (cfg.compare.is_some(), "--compare"),
    ] {
        if given && many {
            return Err(CliError::Message(format!(
                "{flag} can only be used with a single input file{}",
                if flag == "--output" { "; --out-dir takes many" } else { "" }
            )));
        }
    }
    let from_stdin = cfg.inputs.iter().any(|i| crate::files::is_stdio(i));
    if from_stdin && many {
        return Err(CliError::Message("- (standard input) must be the only input".into()));
    }
    if cfg.check || cfg.dry_run || cfg.print_config || cfg.stats {
        std::process::exit(ci::run(&cfg));
    }
    crate::files::validate_outputs(&cfg, &crate::files::outputs(&cfg)).map_err(CliError::Message)?;
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The list behind completion and hints must not drift from the parser.
    #[test]
    fn every_listed_option_is_known_to_the_parser() {
        for (name, values) in OPTIONS {
            // These end the process or the parse before any error could show.
            if ["--check", "--stats", "--dry-run", "--print-config", "--config"].contains(name) {
                continue;
            }
            let mut args = vec![name.to_string()];
            if !values.is_empty() {
                args.push(values.split(' ').next().unwrap().to_string());
            }
            args.push("a.png".into());
            if let Err(CliError::Message(m)) = parse(args) {
                assert!(!m.contains("unknown option"), "{name}: {m}");
                assert!(!m.contains("no input file"), "{name} swallowed the input");
            }
        }
    }

    #[test]
    fn a_typo_gets_a_hint() {
        assert!(err_of(&["--colour", "4", "a.png"]).contains("did you mean --colors?"));
        assert!(err_of(&["--remove-backgroud", "a.png"]).contains("--remove-background"));
        assert!(!err_of(&["--banana", "a.png"]).contains("did you mean"));
    }

    #[test]
    fn auto_keeps_what_was_set_by_hand() {
        let cfg = cfg_of(&["--auto", "--colors", "7", "a.png"]);
        let img = crate::image::Image::blank(64, 64);
        let (out, plan) = crate::auto::configure(&img, &cfg);
        assert!(plan.is_some());
        assert_eq!(out.colors, 7, "typed on the command line");
        assert_eq!(out.kmeans, 8, "picked");
        assert!(err_of(&["--auto", "--preset", "logo", "a.png"]).contains("use one"));
        assert!(cfg_of(&["a.png"]).auto, "on by default");
        assert!(!cfg_of(&["--no-auto", "a.png"]).auto);
        assert!(!cfg_of(&["--preset", "logo", "a.png"]).auto, "a preset decides alone");
    }

    #[test]
    fn the_quality_options_can_live_in_the_config_file() {
        let toml = toml_file(
            "auto = true\nupscale = 3\ndenoise = 1.5\ndespeckle = 20\noptimize = 2\n\
             remove-background = true\npalette = \"#000000,#ffffff\"\n",
        );
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "--upscale", "1", "a.png"]);
        assert!(cfg.auto && cfg.remove_background);
        assert_eq!((cfg.upscale, cfg.despeckle, cfg.optimize), (1, 20, 2));
        assert_eq!(cfg.palette.len(), 2);
    }

    #[test]
    fn standard_streams_are_checked_before_the_work_starts() {
        assert!(err_of(&["-", "a.png"]).contains("only input"));
        assert!(err_of(&["-", "--json"]).contains("standard output"));
        assert!(err_of(&["a.png", "--preview", "-", "--json"]).contains("standard output"));
        assert!(err_of(&["-", "--compare", "-"]).contains("only one result"));
        assert_eq!(cfg_of(&["-", "-o", "x.svg", "--json"]).inputs.len(), 1);
    }

    #[test]
    fn misleading_path_values_and_invalid_numbers_are_handled() {
        let cfg = cfg_of(&["a.png", "-o", "--preset", "--colors", "4"]);
        assert_eq!(cfg.output, Some(PathBuf::from("--preset")));
        assert_eq!(cfg.colors, 4);
        assert!(err_of(&["a.png", "--fit-error", "NaN"]).contains("finite"));
        assert!(err_of(&["a.png", "--threshold", "256"]).contains("0..255"));
        assert!(err_of(&["a.png", "--adaptive-t", "-1"]).contains("0..100"));
    }

    #[test]
    fn completion_scripts_list_the_options() {
        for shell in ["powershell", "bash"] {
            let script = completions(shell).unwrap();
            assert!(script.contains("--remove-background") && script.contains("lineart"));
        }
        assert!(completions("fish").is_err());
    }

    fn cfg_of(args: &[&str]) -> Config {
        match parse(args.iter().map(|s| s.to_string()).collect()) {
            Ok(cfg) => cfg,
            Err(CliError::Help(_)) => panic!("parse should succeed (got help)"),
            Err(CliError::Version(_)) => panic!("parse should succeed (got version)"),
            Err(CliError::Message(m)) => panic!("parse should succeed, got error: {}", m),
        }
    }

    fn err_of(args: &[&str]) -> String {
        match parse(args.iter().map(|s| s.to_string()).collect()) {
            Err(CliError::Message(m)) => m,
            _ => panic!("expected a CliError::Message"),
        }
    }

    #[test]
    fn options_of_the_old_tracer_are_accepted_and_ignored() {
        let cfg = cfg_of(&["--splice", "30", "--length=2", "--simplify", "0.5", "--smooth", "1", "a.png"]);
        assert_eq!(cfg.inputs.len(), 1);
        assert_eq!(cfg.fit_error, Config::default().fit_error);
    }

    /// A unique temp file per call (tests run in parallel threads).
    ///
    /// Hundreds of these folders piled up in the temp directory because nothing
    /// ever removed them, so each run sweeps the ones an hour or older first.
    fn toml_file(content: &str) -> PathBuf {
        static SWEPT: std::sync::Once = std::sync::Once::new();
        SWEPT.call_once(sweep_old_test_dirs);
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "png2svg-cli-test-{}-{}",
            std::process::id(),
            n
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("png2svg.toml");
        fs::write(&path, content).unwrap();
        path
    }

    /// Remove the leftovers of earlier runs: our own folders in the temp
    /// directory. A folder of this very process is never touched, and a folder
    /// of another process only when it is minutes old, so a run that is still
    /// going keeps its files.
    fn sweep_old_test_dirs() {
        let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
            return;
        };
        let me = std::process::id();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(rest) = name.strip_prefix("png2svg-cli-test-") else {
                continue;
            };
            let pid: u32 = rest
                .split('-')
                .next()
                .and_then(|p| p.parse().ok())
                .unwrap_or(me);
            if pid == me {
                continue;
            }
            let age = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if age > 120 {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    #[test]
    fn file_values_reach_the_config() {
        let toml = toml_file("mode = \"bw\"\nthreshold = 140\ncolors = 4\ncorner = 70\n");
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "a.png"]);
        assert_eq!(cfg.mode, Mode::Bw);
        assert_eq!(cfg.bw_threshold, 140.0);
        assert_eq!(cfg.colors, 4);
        assert_eq!(cfg.corner_deg, 70.0);
        assert_eq!(cfg.sources.mode, Source::File);
        assert_eq!(cfg.sources.colors, Source::File);
        assert_eq!(cfg.sources.corner_deg, Source::File);
    }

    #[test]
    fn cli_flag_beats_file() {
        let toml = toml_file("colors = 4\ncorner = 70\n");
        let cfg = cfg_of(&[
            "--config",
            toml.to_str().unwrap(),
            "--colors",
            "6",
            "--corner",
            "90",
            "a.png",
        ]);
        assert_eq!(cfg.colors, 6);
        assert_eq!(cfg.corner_deg, 90.0);
        assert_eq!(cfg.sources.colors, Source::Cli);
        assert_eq!(cfg.sources.corner_deg, Source::Cli);
    }

    #[test]
    fn cli_flag_beats_file_with_equals_syntax() {
        let toml = toml_file("colors = 4\n");
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "--colors=6", "a.png"]);
        assert_eq!(cfg.colors, 6);
        assert_eq!(cfg.sources.colors, Source::Cli);
    }

    #[test]
    fn file_beats_preset_and_cli_beats_both() {
        // docs/CLI.md layering: Default -> --preset -> toml -> CLI.
        let toml = toml_file("colors = 4\ncorner = 70\n");
        let file_wins = cfg_of(&["--config", toml.to_str().unwrap(), "--preset", "logo", "a.png"]);
        // The preset bundles colors=8/corner=80, but the file is layered after.
        assert_eq!(file_wins.colors, 4);
        assert_eq!(file_wins.corner_deg, 70.0);
        assert_eq!(file_wins.sources.colors, Source::File);
        // An explicit flag beats both layers.
        let cli_wins = cfg_of(&[
            "--config",
            toml.to_str().unwrap(),
            "--preset",
            "logo",
            "--corner",
            "90",
            "a.png",
        ]);
        assert_eq!(cli_wins.corner_deg, 90.0);
        assert_eq!(cli_wins.sources.corner_deg, Source::Cli);
        assert_eq!(cli_wins.colors, 4, "file still owns colors");
    }

    #[test]
    fn preset_beats_default_without_a_file() {
        let cfg = cfg_of(&["--preset", "logo", "a.png"]);
        assert_eq!(cfg.colors, 8);
        assert_eq!(cfg.corner_deg, 50.0);
        assert_eq!(cfg.sources.colors, Source::Preset);
        assert_eq!(cfg.sources.preset, Source::Cli);
        assert_eq!(cfg.preset, Some(PresetKind::Logo));
        // Untouched fields keep their default *and* their default source.
        assert_eq!(cfg.tolerance, 1.0);
        assert_eq!(cfg.sources.tolerance, Source::Default);
    }

    #[test]
    fn file_named_preset_is_applied_below_the_file_keys() {
        let toml = toml_file("preset = \"icon\"\ncolors = 6\n");
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "a.png"]);
        // The file's preset brings the icon bundle ...
        assert_eq!(cfg.corner_deg, 55.0);
        // ... the file's own key overrides the preset it names ...
        assert_eq!(cfg.colors, 6);
        assert_eq!(cfg.sources.colors, Source::File);
        assert_eq!(cfg.sources.preset, Source::File);
        assert_eq!(cfg.preset, Some(PresetKind::Icon));
    }

    #[test]
    fn cli_preset_beats_file_preset() {
        let toml = toml_file("preset = \"icon\"\n");
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "--preset", "logo", "a.png"]);
        assert_eq!(cfg.colors, 8, "logo colors, not icon colors");
        assert_eq!(cfg.preset, Some(PresetKind::Logo));
        assert_eq!(cfg.sources.preset, Source::Cli);
    }

    #[test]
    fn three_d_fields_flow_through_the_same_chain() {
        let toml = toml_file("target = \"3d\"\nwidth_mm = 60\nnozzle = 0.6\n");
        let cfg = cfg_of(&["--config", toml.to_str().unwrap(), "--width-mm", "80", "a.png"]);
        assert!(cfg.is_3d());
        assert_eq!(cfg.width_mm, Some(80.0));
        assert_eq!(cfg.sources.width_mm, Source::Cli);
        assert_eq!(cfg.nozzle_mm, 0.6);
        assert_eq!(cfg.sources.nozzle_mm, Source::File);
        assert_eq!(cfg.sources.target, Source::File);
    }

    #[test]
    fn unknown_preset_is_rejected() {
        let e = err_of(&["--preset", "poster", "a.png"]);
        assert!(e.contains("unknown --preset 'poster'"), "{}", e);
        assert!(e.contains("logo, icon, photo, scan, lineart"), "{}", e);
    }

    #[test]
    fn missing_config_file_is_rejected() {
        let e = err_of(&["--config", "does-not-exist.toml", "a.png"]);
        assert!(e.contains("cannot read config file"), "{}", e);
    }

    #[test]
    fn malformed_config_file_is_rejected_through_parse() {
        let toml = toml_file("colors =\n");
        let e = err_of(&["--config", toml.to_str().unwrap(), "a.png"]);
        assert!(e.contains("png2svg.toml"), "{}", e);
        let toml = toml_file("mode = \"color\"\ncolrs = 4\n");
        let e = err_of(&["--config", toml.to_str().unwrap(), "a.png"]);
        assert!(e.contains("unknown key 'colrs'"), "{}", e);
    }

    #[test]
    fn a_flag_looking_value_is_not_mistaken_for_a_layer() {
        // The pre-scan must not stamp `--colors` when it is another flag's
        // value; the point is that parsing stays consistent, and here the
        // colour name happens to be a valid value.
        let toml = toml_file("colors = 4\n");
        let cfg = cfg_of(&[
            "--config",
            toml.to_str().unwrap(),
            "--fg",
            "#ff0000",
            "a.png",
        ]);
        assert_eq!(cfg.fg, Some(Rgba::new(255, 0, 0, 255)));
        assert_eq!(cfg.colors, 4);
        assert_eq!(cfg.sources.fg, Source::Cli);
        assert_eq!(cfg.sources.colors, Source::File);
    }

    #[test]
    fn existing_flags_still_validate_as_before() {
        assert!(err_of(&["--colors", "1", "a.png"]).contains("between 2 and 256"));
        assert!(err_of(&["--mode", "rainbow", "a.png"]).contains("unknown --mode"));
        assert!(err_of(&["--preset", "logo"]).contains("no input file given"));
        assert!(err_of(&[]).contains("no input file given"));
        assert!(err_of(&["a.png", "b.png", "-o", "x.svg"]).contains("single input"));
    }

    #[test]
    fn help_documents_the_new_flags() {
        let help = help_text();
        for flag in [
            "--preset",
            "--config",
            "--check",
            "--stats",
            "--dry-run",
            "--print-config",
        ] {
            assert!(help.contains(flag), "help is missing {}", flag);
        }
        for word in ["logo", "icon", "photo", "scan", "lineart", "png2svg.toml"] {
            assert!(help.contains(word), "help is missing {}", word);
        }
        // The pre-existing sections stay intact.
        assert!(help.contains("3D TARGET"), "the 3D section must stay");
        assert!(help.contains("GEOMETRY:"));
    }

    #[test]
    fn config_flags_do_not_leak_into_inputs() {
        let toml = toml_file("colors = 4\n");
        let cfg = cfg_of(&[
            "--config",
            toml.to_str().unwrap(),
            "--preset",
            "icon",
            "a.png",
            "b.png",
        ]);
        assert_eq!(cfg.inputs.len(), 2);
        assert_eq!(cfg.inputs[0], PathBuf::from("a.png"));
        assert_eq!(cfg.inputs[1], PathBuf::from("b.png"));
    }

    /// The window's "From file…" button reads the same format as
    /// `--palette-file`: one colour per line, or comma separated.
    #[test]
    fn a_palette_file_gives_the_colours_it_lists() {
        let path = std::env::temp_dir().join("png2svg-palette-test.txt");
        std::fs::write(&path, "#000000\n#ffffff, #e3001b\n").unwrap();
        let list = read_palette_file(&path).unwrap();
        assert_eq!(list.len(), 3);
        assert_eq!(
            (list[2].r, list[2].g, list[2].b, list[2].a),
            (0xe3, 0x00, 0x1b, 255)
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_bad_palette_file_is_a_sentence_not_a_panic() {
        let path = std::env::temp_dir().join("png2svg-palette-bad.txt");
        std::fs::write(&path, "not-a-colour\n").unwrap();
        let err = read_palette_file(&path).unwrap_err();
        assert!(err.contains("not-a-colour"), "got {err}");
        let _ = std::fs::remove_file(&path);
        assert!(read_palette_file(&std::env::temp_dir().join("no-such-palette.toml")).is_err());
    }
}
