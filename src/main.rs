//! png2svg - a fully local PNG/JPEG -> SVG vectorizer.
//!
//! Pipeline:  image bytes -> format sniffing -> RGBA raster -> colour reduction
//! -> per-colour binary masks -> contour tracing -> path simplification -> SVG
//! document.

#![deny(unsafe_code)]

mod auto;
mod batch;
mod bmp;
mod ci;
mod cli;
mod clipboard;
mod config;
mod curve;
mod console;
mod decode;
mod dialog;
mod editor;
mod files;
mod gradient;
mod parallel;
mod window;
mod gui;
mod image;
mod jpeg;
mod meshcheck;
mod pipeline;
mod png;
mod pick;
mod preset;
mod preview;
mod project;
mod quality;
mod quantize;
mod resample;
mod server;
mod stl;
mod svg;
mod threed;
mod threemf;
mod trace;
mod update;
mod view3d;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cli::{CliError, Command, Config, FitMode};
use quantize::Mode;
use pipeline::Geometry;

struct Report {
    input: String,
    output: String,
    width: usize,
    height: usize,
    colors: usize,
    shapes: usize,
    points: usize,
    input_bytes: u64,
    output_bytes: u64,
    millis: u128,
    /// Geometry quality, so a machine caller (the MCP autopilot) can judge a
    /// conversion without a second run and without reading the SVG.
    mean_kink: f64,
    worst_kink: f64,
    crossings: usize,
    /// How far the result is from the picture: mean difference 0..255, and the
    /// share of pixels that are clearly off.
    quality: (f64, f64),
    /// What `--auto` decided.
    plan: Option<String>,
    /// The settings that were used, as a JSON object.
    settings: String,
    /// The `--report` lines, for stdout.
    details: Vec<String>,
    /// The size of a print, for stderr.
    print: Vec<String>,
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

impl Report {
    fn to_line(&self) -> String {
        format!(
            "{} -> {}  [{}x{}, {} colours, {} paths, {} points, {} B -> {} B, {} ms]{}",
            self.input,
            self.output,
            self.width,
            self.height,
            self.colors,
            self.shapes,
            self.points,
            self.input_bytes,
            self.output_bytes,
            self.millis,
            match &self.plan {
                Some(plan) => format!("  auto: {plan}"),
                None => String::new(),
            }
        )
    }

    fn to_json(&self) -> String {
        format!(
            "{{\"input\":\"{}\",\"output\":\"{}\",\"width\":{},\"height\":{},\"colors\":{},\"paths\":{},\"points\":{},\"inputBytes\":{},\"outputBytes\":{},\"millis\":{},\"meanKink\":{:.3},\"worstKink\":{:.3},\"crossings\":{},\"meanError\":{:.3},\"offShare\":{:.4},\"auto\":{},\"settings\":{}}}",
            json_escape(&self.input),
            json_escape(&self.output),
            self.width,
            self.height,
            self.colors,
            self.shapes,
            self.points,
            self.input_bytes,
            self.output_bytes,
            self.millis,
            self.mean_kink,
            self.worst_kink,
            self.crossings,
            self.quality.0,
            self.quality.1,
            match &self.plan {
                Some(plan) => format!("\"{}\"", json_escape(plan)),
                None => "null".to_string(),
            },
            self.settings
        )
    }
}

/// The geometry quality report, line by line.
fn quality_lines(g: &Geometry, quality: (f64, f64), cfg: &Config) -> Vec<String> {
    let (fit, unit) = match cfg.fit {
        FitMode::Spline => ("spline (cubic Bezier)", "curves"),
        FitMode::Polygon => ("polygon (straight edges)", "vertices"),
    };
    let mut out = vec![
        "geometry report".to_string(),
        format!("  fit              : {fit}"),
        format!("  rings / {:<8} : {} / {}", unit, g.rings, g.segments),
        format!(
            "  kink per px      : mean {:.3} deg, worst {:.3} deg",
            g.mean_kink_deg, g.worst_kink_deg
        ),
        "                     (direction change per pixel of arc length)".to_string(),
    ];
    if g.excluded > 0 {
        out.push(format!("  excluded rings   : {} canvas border", g.excluded));
    }
    out.push(format!("  self-crossings   : {}", g.self_crossings));
    out.push(format!(
        "  off the picture  : mean {:.2} of 255, {:.2} % of the pixels clearly",
        quality.0,
        quality.1 * 100.0
    ));
    out
}

/// Write a file, and the folder it goes into when that is missing. `-` is
/// standard output.
fn write_out(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if files::is_stdio(path) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        return out
            .write_all(bytes)
            .and_then(|()| out.flush())
            .map_err(|e| format!("cannot write to standard output: {}", e));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {}", parent.display(), e))?;
        }
    }
    fs::write(path, bytes).map_err(|e| format!("cannot write {}: {}", path.display(), e))
}

fn read_in(path: &Path) -> Result<Vec<u8>, String> {
    if files::is_stdio(path) {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin()
            .lock()
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read standard input: {}", e))?;
        return Ok(bytes);
    }
    fs::read(path).map_err(|e| format!("cannot read file: {}", e))
}

fn convert(input: &Path, out_path: &Path, cfg: &Config) -> Result<Report, String> {
    let started = Instant::now();
    let bytes = read_in(input)?;
    // The dispatcher sniffs the magic bytes, so a batch run over a mixed folder
    // needs no per-file extension logic.
    let original = decode::decode_image(&bytes)?;
    pipeline::timing("decode", started);
    // `--upscale` traces a resampled copy and writes the original size back out.
    // The reported size stays the *source* size: that is what the user sees.
    let pipeline::Reduced { cfg, q, plan, chosen } = pipeline::reduce(&original, cfg);

    let title = format!("generated locally by png2svg {}", cli::VERSION);
    // The 3D target validates and orients the layers before writing (holes
    // reversed for nonzero, open/self-intersecting rings refused), so it needs
    // the layer vector, not just the document. stdout keeps its contract (one
    // machine-readable line per file); the 3D summary goes to stderr.
    let (payload, layers, print) = if cfg.stl || cfg.mf {
        // A printable solid: the same layers, extruded into one object.
        let layers = pipeline::build_layers_from(&q.labels, &q.palette, q.width, q.height, &cfg);
        let (width_mm, height_mm) = stl::resolve_size(q.width, q.height, cfg.width_mm, cfg.height_mm);
        let options = stl::Options {
            width_mm,
            height_mm,
            thickness_mm: cfg.thickness_mm,
            step_mm: cfg.step_mm,
            back: cfg.back,
        };
        // A picture whose background was removed prints as its own outline,
        // not as a plate the size of the canvas.
        let base = q.labels.iter().any(|&l| l < 0).then(|| {
            stl::silhouette_rings(&q.labels, q.width, q.height, &cfg.fit_params(), cfg.min_area)
        });
        let (tris, colours, report) =
            stl::build_coloured_with_base(&layers, base.as_deref(), q.width, q.height, &options)?;
        let mut summary = report.report_lines();
        let bytes = if cfg.mf {
            let parts = threemf::parts_from(&tris, &colours);
            summary.push(format!(
                "  parts           : {} (one per colour, each with its material)",
                parts.len()
            ));
            let name = input
                .file_stem()
                .filter(|_| !files::is_stdio(input))
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "png2svg".to_string());
            threemf::encode(&parts, &name)
        } else {
            stl::encode(&tris)
        };
        (bytes, layers, summary)
    } else if cfg.is_3d() {
        let mut layers =
            pipeline::build_layers_from(&q.labels, &q.palette, q.width, q.height, &cfg);
        let (document, report) = threed::render_document(
            &mut layers,
            q.width,
            q.height,
            &cfg.threed_options(),
            Some(&title),
        )
        .map_err(|e| e.to_string())?;
        (document.into_bytes(), layers, report.report_lines())
    } else {
        let (document, layers) = pipeline::render(&q, &cfg, Some(&title));
        (document.into_bytes(), layers, Vec::new())
    };
    write_out(out_path, &payload)?;

    if cfg.preview.is_some() || cfg.compare.is_some() {
        let picture = preview::picture(&layers, q.width, q.height, 2048);
        if let Some(path) = &cfg.preview {
            write_out(path, &png::encode_small(picture.width, picture.height, &picture.pixels))?;
        }
        if let Some(path) = &cfg.compare {
            let both = preview::side_by_side(&original, &picture, 640);
            write_out(path, &png::encode_small(both.width, both.height, &both.pixels))?;
        }
    }

    let (shapes, points) = pipeline::geometry_counts(&layers);
    // Only measured when someone reads it: the quality report and the JSON both
    // need the kinks, and no other output does. Measuring a photo anyway used
    // to add minutes to a conversion that had already finished.
    let analysed = Instant::now();
    let (geo, quality) = if cfg.report || cfg.json {
        let scale = preview::vector_scale(q.width, q.height);
        let drawn = preview::rasterize_layers(&layers, q.width, q.height, scale);
        (
            pipeline::analyse(&layers, q.width, q.height),
            quality::against(&original, &drawn, q.width * scale, q.height * scale),
        )
    } else {
        Default::default()
    };
    pipeline::timing("analyse", analysed);

    Ok(Report {
        input: input.display().to_string(),
        output: out_path.display().to_string(),
        width: original.width,
        height: original.height,
        colors: layers.len(),
        shapes,
        points,
        input_bytes: bytes.len() as u64,
        output_bytes: payload.len() as u64,
        millis: started.elapsed().as_millis(),
        mean_kink: geo.mean_kink_deg,
        worst_kink: geo.worst_kink_deg,
        crossings: geo.self_crossings,
        details: if cfg.report {
            quality_lines(&geo, quality, &cfg)
        } else {
            Vec::new()
        },
        quality,
        plan: plan.map(|p| p.describe()),
        settings: ci::settings_json(&chosen),
        print,
    })
}

/// What happened to one picture of a run.
enum Outcome {
    Done(Box<Report>),
    Skipped,
    Failed(String),
}

/// Convert every input and return how many failed.
///
/// Several pictures run at the same time, but the output comes in the order of
/// the inputs, so two runs over one folder print the same lines.
fn run_all(cfg: &Config) -> usize {
    let started = Instant::now();
    let work = files::outputs(cfg);
    let threads = match cfg.jobs {
        // Each picture already spreads its colours over the cores; a few at a
        // time fill the gaps without holding a dozen photos in memory.
        0 => (parallel::threads() / 2).clamp(1, 4),
        n => n,
    }
    .min(work.len().max(1));

    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Outcome)>();
    let mut items: Vec<String> = Vec::new();
    let (mut skipped, mut failed) = (0usize, 0usize);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            let (tx, next, work) = (tx.clone(), &next, &work);
            scope.spawn(move || loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some((input, output)) = work.get(i) else {
                    return;
                };
                let outcome = if cfg.skip_existing && output.exists() {
                    Outcome::Skipped
                } else {
                    // One broken picture must not take the other ninety down.
                    let run = std::panic::AssertUnwindSafe(|| convert(input, output, cfg));
                    match std::panic::catch_unwind(run) {
                        Ok(Ok(report)) => Outcome::Done(Box::new(report)),
                        Ok(Err(e)) => Outcome::Failed(e),
                        Err(_) => Outcome::Failed("the converter stopped unexpectedly".into()),
                    }
                };
                if tx.send((i, outcome)).is_err() {
                    return;
                }
            });
        }
        drop(tx);

        let mut waiting = std::collections::BTreeMap::new();
        let mut turn = 0;
        for (i, outcome) in rx {
            waiting.insert(i, outcome);
            while let Some(outcome) = waiting.remove(&turn) {
                let (input, output) = &work[turn];
                turn += 1;
                let name = input.display().to_string();
                match outcome {
                    Outcome::Done(report) => {
                        if cfg.json {
                            items.push(report.to_json());
                            continue;
                        }
                        for line in &report.details {
                            println!("{line}");
                        }
                        if cfg.quiet {
                            continue;
                        }
                        for line in &report.print {
                            eprintln!("{line}");
                        }
                        if files::is_stdio(output) {
                            eprintln!("{}", report.to_line());
                        } else {
                            println!("{}", report.to_line());
                        }
                    }
                    Outcome::Skipped => {
                        skipped += 1;
                        if cfg.json {
                            items.push(format!(
                                "{{\"input\":\"{}\",\"output\":\"{}\",\"skipped\":true}}",
                                json_escape(&name),
                                json_escape(&output.display().to_string())
                            ));
                        }
                    }
                    Outcome::Failed(e) => {
                        failed += 1;
                        if cfg.json {
                            items.push(format!(
                                "{{\"input\":\"{}\",\"error\":\"{}\"}}",
                                json_escape(&name),
                                json_escape(&e)
                            ));
                        } else {
                            eprintln!("error: {name}: {e}");
                        }
                    }
                }
            }
        }
    });

    if cfg.json {
        println!("[{}]", items.join(","));
    } else if !cfg.quiet && work.len() > 1 {
        eprintln!(
            "{} pictures: {} converted, {} skipped, {} failed, {:.1} s",
            work.len(),
            work.len() - skipped - failed,
            skipped,
            failed,
            started.elapsed().as_secs_f64()
        );
    }
    failed
}

/// Resolve `serve --pick` into `serve <file>` before parsing.
///
/// The dialog is a launch-time concern, not a server one: once a file is known
/// the program is indistinguishable from `png2svg serve <file>`, which keeps the
/// server, the editor and every test exactly as they were. Doing it here also
/// means the pick cannot be requested twice by accident.
///
/// Returns the arguments to parse, or `None` when the user cancelled - a
/// cancel is a normal outcome, so it must not print an error.
/// Find the positional argument (the input image) in a serve argument list.
///
/// `serve` takes options that carry a separate value (`--port 8899`,
/// `--optimize 2`), so a token without a leading dash is not automatically an
/// input path - it may be the value of the option before it. This walks the
/// list with that knowledge and returns the first genuine positional.
fn positional_input(args: &[String]) -> Option<&String> {
    /// Serve options that consume the following argument.
    const WITH_VALUE: &[&str] = &[
        "-p",
        "--port",
        "--optimize",
        "--selected-colors",
        "--config",
        "--preset",
        "--colors",
        "--colours",
    ];

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "serve" {
            i += 1;
            continue;
        }
        if let Some((name, _)) = arg.split_once('=') {
            // `--port=8899` carries its value inline, so nothing to skip.
            if name.starts_with("--") {
                i += 1;
                continue;
            }
        }
        if arg.starts_with('-') {
            // Skip the value of an option that needs one.
            if WITH_VALUE.contains(&arg.as_str()) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        return Some(arg);
    }
    None
}

/// Does this command line belong to the window instead of the batch pipeline?
///
/// No arguments, or one picture (or project) and nothing else, means the
/// desktop window: that is what a double click and "Open with" send. An option,
/// a second file, a folder or a pattern is a job for the converter.
fn gui_mode(args: &[String]) -> bool {
    match args {
        [] => true,
        [one] => {
            !one.starts_with('-')
                && !["convert", "serve", "completions"].contains(&one.as_str())
                && !one.contains(['*', '?'])
                && !Path::new(one).is_dir()
        }
        _ => false,
    }
}

fn resolve_pick(args: Vec<String>) -> Option<Vec<String>> {
    let wants_pick = args.iter().any(|a| a == "--pick");
    if !wants_pick {
        return Some(args);
    }
    let rest: Vec<String> = args
        .into_iter()
        .filter(|a| a != "--pick")
        .collect();

    // An explicit input file already on the command line wins; asking for a
    // dialog that would then be ignored is worse than skipping it.
    //
    // "A file" means a positional argument, not just any token without a dash:
    // `--port 8899` carries a value that looks like one, and treating it as an
    // input path would silently skip the dialog. So the option/value pairs are
    // walked and their values skipped.
    if positional_input(&rest).is_some() {
        return Some(rest);
    }

    match pick::pick_image() {
        Ok(Some(path)) => {
            // Keep the serve options (`--port`, `--no-open`, `--optimize`), drop
            // the subcommand, and append the file the user chose.
            let mut out = vec!["serve".to_string()];
            out.extend(rest.into_iter().filter(|a| a != "serve"));
            out.push(path.display().to_string());
            Some(out)
        }
        // Cancelled: nothing to open, and the editor was never shown. Exiting
        // silently is what every desktop program does when its open dialog is
        // dismissed.
        Ok(None) => None,
        Err(message) => {
            // The dialog could not be shown (no PowerShell, a policy blocking
            // script execution, no desktop session). The editor can open a file
            // itself, so fall back to it - but keep `--pick` in the arguments so
            // the parser knows a file-less start was intended.
            eprintln!("{}", message);
            eprintln!("  starting the editor instead - open the image there.");
            let mut out = vec!["serve".to_string(), "--pick".to_string()];
            out.extend(
                rest.into_iter()
                    .filter(|a| a != "serve" && a != "--blank"),
            );
            out.push("--blank".to_string());
            Some(out)
        }
    }
}

fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();

    // The freshly downloaded copy starts with this flag to replace the running
    // program. It never returns.
    if raw.first().map(String::as_str) == Some("--apply-update") {
        update::apply_update(&raw);
    }

    // A normal desktop program: double-click, or pass a picture, and the window
    // opens. `convert` and `serve` stay available for scripts and for older
    // integrations, so nothing that worked before is gone.
    if gui_mode(&raw) {
        // A leftover copy from an interrupted update would otherwise sit next
        // to the program forever.
        update::cleanup();
        // A double-click must not leave a black console window next to the
        // editor; a start from a terminal must not close that terminal.
        console::detach_if_alone();
        let input = positional_input(&raw).map(PathBuf::from);
        if let Err(e) = gui::run(input) {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    // `convert` is the explicit batch verb: it only exists to tell the window
    // apart from the pipeline (`gui_mode`), the parser itself takes the input
    // files positionally. Drop the verb before parsing so `png2svg convert a.png
    // -o a.svg` and `png2svg a.png -o a.svg` take the same path.
    let raw = match raw.first().map(|s| s.as_str()) {
        Some("convert") => raw.into_iter().skip(1).collect::<Vec<String>>(),
        Some("completions") => {
            match cli::completions(raw.get(1).map_or("powershell", |s| s.as_str())) {
                Ok(script) => print!("{script}"),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            }
            return;
        }
        _ => raw,
    };

    let args = resolve_pick(raw);
    let Some(args) = args else {
        return;
    };
    let cfg = match cli::parse(args) {
        Ok(c) => c,
        Err(CliError::Help(text)) => {
            print!("{}", text);
            return;
        }
        Err(CliError::Version(v)) => {
            println!("png2svg {}", v);
            return;
        }
        Err(CliError::Message(m)) => {
            eprintln!("error: {}", m);
            eprintln!("Try 'png2svg --help' for usage.");
            std::process::exit(2);
        }
    };

    if !cfg.quiet && !cfg.json {
        let what = match (cfg.auto, cfg.mode) {
            (true, _) => "settings picked per picture".to_string(),
            (_, Mode::Color) => format!("palette of {} colours", cfg.colors),
            (_, Mode::Bw) => format!("black & white (luma < {})", cfg.bw_threshold),
        };
        eprintln!("png2svg {} - {}, 100% offline", cli::VERSION, what);
    }

    if let Command::Serve { input, port, .. } = &cfg.command {
        // Note: the serve subcommand parser already rejects the whole 3D flag
        // family (`--target`, `--width-mm`, ...), so a Serve config can never
        // be a 3D config - no guard needed here.
        if let Err(e) = server::run(input, *port, &cfg) {
            eprintln!("error: {}", e);
            std::process::exit(1);
        }
        return;
    }

    if run_all(&cfg) > 0 {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_pick;

    #[test]
    fn a_bare_start_opens_the_window() {
        // Double-click on a portable exe: no arguments, so the window opens and
        // asks for a picture itself.
        assert!(super::gui_mode(&[]));
        assert!(super::gui_mode(&["logo.png".to_string()]));
    }

    #[test]
    fn an_option_or_a_second_file_is_a_conversion() {
        // `png2svg logo.png -o logo.svg` stood in the help for a long time and
        // opened the editor instead.
        let gui = |args: &[&str]| {
            super::gui_mode(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert!(!gui(&["logo.png", "-o", "logo.svg"]));
        assert!(!gui(&["a.png", "b.png"]));
        assert!(!gui(&["*.png"]));
        assert!(!gui(&["-"]));
        assert!(!gui(&["completions"]));
    }

    #[test]
    fn explicit_commands_stay_headless() {
        assert!(!super::gui_mode(&["convert".to_string()]));
        assert!(!super::gui_mode(&["serve".to_string()]));
        assert!(!super::gui_mode(&["--help".to_string()]));
        assert!(!super::gui_mode(&["--version".to_string()]));
    }

    #[test]
    fn an_option_value_is_not_mistaken_for_an_input_file() {
        // `--port 8899` carries a value that has no leading dash. Treating it
        // as an input path would silently skip the dialog - the bug that made
        // `png2svg serve --pick --port 8899` fail with a usage error.
        let args: Vec<String> = ["serve", "--pick", "--no-open", "--port", "8899"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            super::positional_input(&args),
            None,
            "8899 is the value of --port, not a file"
        );
    }

    #[test]
    fn a_real_positional_is_still_found_after_options() {
        let args: Vec<String> = ["serve", "--port", "8899", "logo.png"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(super::positional_input(&args), Some(&"logo.png".to_string()));
    }

    #[test]
    fn inline_option_values_are_not_positionals() {
        let args: Vec<String> = ["serve", "--port=8899", "--optimize=2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(super::positional_input(&args), None);
    }

    #[test]
    fn a_pick_with_a_file_already_given_is_dropped() {
        // `png2svg --pick logo.png` must not open a dialog and then ignore it.
        let out = resolve_pick(vec![
            "serve".to_string(),
            "--pick".to_string(),
            "logo.png".to_string(),
            "--no-open".to_string(),
        ])
        .unwrap();
        assert_eq!(out, vec!["serve", "logo.png", "--no-open"]);
    }

    #[test]
    fn a_pick_is_resolved_into_a_plain_serve_command() {
        // An explicit input keeps the dialog out of the test: it would block on
        // a modal window that no headless CI run can dismiss. What is checked
        // is the rewrite the parser sees - `--pick` consumed, file kept, the
        // serve options untouched.
        let out = resolve_pick(vec![
            "serve".to_string(),
            "--pick".to_string(),
            "--port".to_string(),
            "9000".to_string(),
            "testdata/logo.png".to_string(),
        ])
        .unwrap();
        assert_eq!(out[0], "serve");
        assert!(
            !out.iter().any(|a| a == "--pick"),
            "--pick is consumed before parsing"
        );
        assert_eq!(out.last().unwrap(), "testdata/logo.png");
        assert!(out.iter().any(|a| a == "9000"), "serve options survive");
    }

    /// The CLI pipeline must handle JPEG as well as PNG. Nothing in `convert`
    /// looks at the extension — the format is sniffed from the bytes — so a
    /// `.jpg` has to come out as a real SVG document.
    #[test]
    fn convert_accepts_a_jpeg_and_writes_svg() {
        let dir = std::env::temp_dir().join(format!("png2svg-jpeg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("photo.jpg");
        std::fs::copy(
            format!("{}/testdata/jpeg/baseline-420.jpg", env!("CARGO_MANIFEST_DIR")),
            &input,
        )
        .expect("jpeg fixture");

        let mut cfg = crate::cli::Config::default();
        cfg.colors = 8;
        cfg.json = true;
        let report = super::convert(&input, &dir.join("photo.svg"), &cfg).expect("jpeg conversion");
        assert!(report.quality.0 > 0.0, "the JSON carries the fidelity");
        assert_eq!((report.width, report.height), (280, 175));

        let svg = std::fs::read_to_string(dir.join("photo.svg")).unwrap();
        assert!(svg.contains("<svg"), "no svg element: {}", &svg[..svg.len().min(200)]);
        assert!(svg.contains("<path"), "jpeg artwork produced no paths");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
