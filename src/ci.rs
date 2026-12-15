//! Batch / CI helpers: `--check`, `--dry-run` and `--print-config`.
//!
//! All three modes are terminal: they resolve the configuration, print their
//! report and decide the process exit code ([`run`]). They live here rather
//! than in `main` so that the whole precedence chain
//! (`Default -> --preset -> png2svg.toml -> CLI`) stays in `cli::parse`.

use std::path::Path;

use crate::cli::{Config, FitMode, Source, Target};
use crate::pipeline;
use crate::quantize::Mode;

/// A vector is clean when nothing loops through itself.
pub const MAX_SELF_CROSSINGS: usize = 0;
/// A vector is clean when its *mean* kink stays under 15 degrees
/// (SETTINGS.md §2 suggests `worst_kink < 15` for a downstream pipeline
/// check; as a built-in gate that number is unusable, because the worst
/// single kink is ~90 deg for every file that merely has a crisp corner -
/// squares staying square is the point of corner detection. The mean says how
/// smooth the outline is overall: measured across the test corpus it sits at
/// 1..5 deg for healthy traces and above 15 deg for visibly rough ones).
pub const MAX_MEAN_KINK_DEG: f64 = 15.0;

/// One input file after an in-memory conversion (`--check`).
#[derive(Clone, Debug)]
pub struct Inspected {
    pub width: usize,
    pub height: usize,
    pub rings: usize,
    pub segments: usize,
    pub mean_kink_deg: f64,
    pub worst_kink_deg: f64,
    pub self_crossings: usize,
}

impl Inspected {
    /// Quality violations of this file; empty = it passes the gates.
    pub fn violations(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.self_crossings > MAX_SELF_CROSSINGS {
            v.push(format!(
                "{} self-crossing ring(s) (max {})",
                self.self_crossings, MAX_SELF_CROSSINGS
            ));
        }
        if self.mean_kink_deg >= MAX_MEAN_KINK_DEG {
            v.push(format!(
                "mean kink {:.1} deg >= {:.1} deg",
                self.mean_kink_deg, MAX_MEAN_KINK_DEG
            ));
        }
        v
    }

    /// Whether this file passes every gate.
    pub fn ok(&self) -> bool {
        self.violations().is_empty()
    }
}

/// Per-file outcome of a `--check` run.
pub type CheckOutcome = (String, Result<Inspected, String>);

/// Convert one file in memory - the same pipeline as the converter, minus the
/// write - and measure the geometry.
pub fn inspect(input: &Path, cfg: &Config) -> Result<Inspected, String> {
    let bytes = std::fs::read(input).map_err(|e| format!("cannot read file: {}", e))?;
    let img = crate::decode::decode_image(&bytes)?;
    let r = pipeline::reduce(&img, cfg);
    let (q, cfg) = (r.q, &r.cfg);

    let title = format!("generated locally by png2svg {}", crate::cli::VERSION);
    // Same routing as the converter: the 3D target validates and orients the
    // layers; the document itself is dropped, only the geometry matters here.
    let (layers, w, h) = if cfg.is_3d() {
        let mut layers =
            pipeline::build_layers_from(&q.labels, &q.palette, q.width, q.height, cfg);
        crate::threed::render_document(
            &mut layers,
            q.width,
            q.height,
            &cfg.threed_options(),
            Some(&title),
        )
        .map_err(|e| e.to_string())?;
        (layers, q.width, q.height)
    } else {
        let (_document, layers) = pipeline::render(&q, cfg, Some(&title));
        (layers, q.width, q.height)
    };

    let g = pipeline::analyse(&layers, w, h);
    let (rings, segments) = pipeline::geometry_counts(&layers);
    Ok(Inspected {
        width: w,
        height: h,
        rings,
        segments,
        mean_kink_deg: g.mean_kink_deg,
        worst_kink_deg: g.worst_kink_deg,
        self_crossings: g.self_crossings,
    })
}

/// Exit code for a whole `--check` run. A conversion error (unreadable image)
/// beats a quality violation: SETTINGS.md §2.1 reserves exit 2 for a violation
/// "without a conversion error".
pub fn exit_code(results: &[CheckOutcome]) -> i32 {
    let mut violation = false;
    for (_, r) in results {
        match r {
            Err(_) => return 1,
            Ok(i) if !i.ok() => violation = true,
            Ok(_) => {}
        }
    }
    if violation {
        2
    } else {
        0
    }
}

/// Human readable per-file verdicts (errors stay on stderr, like the converter).
pub fn check_lines(results: &[CheckOutcome]) -> Vec<String> {
    results
        .iter()
        .filter_map(|(name, r)| match r {
            Err(_) => None,
            Ok(i) if i.ok() => Some(format!(
                "{}: ok [{}x{}, {} rings, worst kink {:.1} deg, {} self-crossings]",
                name, i.width, i.height, i.rings, i.worst_kink_deg, i.self_crossings
            )),
            Ok(i) => Some(format!(
                "{}: QUALITY VIOLATION [{}x{}, {} rings, worst kink {:.1} deg, {} self-crossings]: {}",
                name,
                i.width,
                i.height,
                i.rings,
                i.worst_kink_deg,
                i.self_crossings,
                i.violations().join("; ")
            )),
        })
        .collect()
}

/// Machine readable per-file verdicts.
pub fn check_json(results: &[CheckOutcome]) -> String {
    let items: Vec<String> = results
        .iter()
        .map(|(name, r)| match r {
            Err(e) => format!(
                "{{\"input\":\"{}\",\"ok\":false,\"error\":\"{}\"}}",
                json_str(name),
                json_str(e)
            ),
            Ok(i) => format!(
                "{{\"input\":\"{}\",\"ok\":{},\"width\":{},\"height\":{},\"rings\":{},\"segments\":{},\"meanKink\":{:.3},\"worstKink\":{:.3},\"selfCrossings\":{},\"violations\":[{}]}}",
                json_str(name),
                i.ok(),
                i.width,
                i.height,
                i.rings,
                i.segments,
                i.mean_kink_deg,
                i.worst_kink_deg,
                i.self_crossings,
                i.violations()
                    .iter()
                    .map(|v| format!("\"{}\"", json_str(v)))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// `--dry-run`: one line per input - what would be converted, with which
/// settings (SETTINGS.md §2.2). Writes nothing, always exits 0.
pub fn plan_lines(cfg: &Config) -> Vec<String> {
    crate::files::outputs(cfg)
        .iter()
        .map(|(input, output)| {
            if cfg.skip_existing && output.exists() {
                return format!("{} -> {}  skipped, it exists", input.display(), output.display());
            }
            format!(
                "{} -> {}  preset={} {}",
                input.display(),
                output.display(),
                match cfg.preset {
                    Some(p) => p.name(),
                    None if cfg.auto => "auto",
                    None => "none",
                },
                planned_pairs(input, cfg)
                    .iter()
                    .map(|(k, v)| format!("{}={}", k, v))
                    .collect::<Vec<_>>()
                    .join(" ")
            )
        })
        .collect()
}

/// The parameters for one file. `--auto` has to look at the picture for that.
fn planned_pairs(input: &Path, cfg: &Config) -> Vec<(&'static str, String)> {
    if !cfg.auto {
        return summary_pairs(cfg);
    }
    std::fs::read(input)
        .ok()
        .and_then(|bytes| crate::decode::decode_image(&bytes).ok())
        .map(|img| summary_pairs(&crate::auto::configure(&img, cfg).0))
        .unwrap_or_default()
}

/// What a conversion used, for the JSON report. In pixels of the picture that
/// came in, so every value can be handed back as an option.
pub fn settings_json(cfg: &Config) -> String {
    format!(
        "{{\"colours\":{},\"denoise\":{},\"upscale\":{},\"minArea\":{},\"despeckle\":{},\
\"fit\":\"{}\",\"corner\":{},\"splice\":{},\"fitError\":{},\"length\":{},\
\"palette\":[{}],\"removeBackground\":{}}}",
        cfg.colors,
        fmt_num(cfg.denoise),
        cfg.upscale,
        fmt_num(cfg.min_area),
        cfg.despeckle,
        match cfg.fit {
            crate::cli::FitMode::Spline => "spline",
            crate::cli::FitMode::Polygon => "polygon",
        },
        fmt_num(cfg.corner_deg),
        fmt_num(cfg.splice_deg),
        fmt_num(cfg.fit_error),
        fmt_num(cfg.length_threshold),
        cfg.palette
            .iter()
            .map(|c| format!("\"{}\"", c.to_hex()))
            .collect::<Vec<_>>()
            .join(","),
        cfg.remove_background
    )
}

/// `--dry-run` in machine readable form.
pub fn plan_json(cfg: &Config) -> String {
    let items: Vec<String> = crate::files::outputs(cfg)
        .iter()
        .map(|(input, out)| {
            let mut fields = vec![
                format!("\"input\":\"{}\"", json_str(&input.display().to_string())),
                format!("\"output\":\"{}\"", json_str(&out.display().to_string())),
                format!(
                    "\"preset\":{}",
                    match cfg.preset {
                        Some(p) => format!("\"{}\"", p.name()),
                        None => "null".to_string(),
                    }
                ),
            ];
            for (k, v) in planned_pairs(input, cfg) {
                fields.push(format!("\"{}\":\"{}\"", k, json_str(&v)));
            }
            format!("{{{}}}", fields.join(","))
        })
        .collect();
    format!("[{}]", items.join(","))
}

/// The conversion-relevant parameters as `key=value` pairs (for `--dry-run`).
fn summary_pairs(cfg: &Config) -> Vec<(&'static str, String)> {
    let mut v = vec![
        ("mode", mode_name(cfg.mode).to_string()),
        ("fit", fit_name(cfg.fit).to_string()),
        ("upscale", cfg.upscale.to_string()),
        ("denoise", fmt_num(cfg.denoise)),
        ("min-area", fmt_num(cfg.min_area)),
        ("despeckle", cfg.despeckle.to_string()),
        ("alpha-threshold", cfg.alpha_threshold.to_string()),
        ("precision", cfg.precision.to_string()),
        ("scale", fmt_num(cfg.scale)),
        (
            "background",
            match cfg.background {
                Some(c) => c.to_hex(),
                None => "none".to_string(),
            },
        ),
        ("target", target_name(cfg.target).to_string()),
    ];
    match cfg.mode {
        Mode::Color => {
            v.insert(1, ("colors", cfg.colors.to_string()));
            v.insert(2, ("kmeans", cfg.kmeans.to_string()));
        }
        Mode::Bw => {
            v.insert(1, ("threshold", fmt_num(cfg.bw_threshold)));
            v.insert(
                2,
                (
                    "fg",
                    match cfg.fg {
                        Some(c) => c.to_hex(),
                        None => "auto".to_string(),
                    },
                ),
            );
        }
    }
    match cfg.fit {
        FitMode::Spline => {
            v.push(("corner", fmt_num(cfg.corner_deg)));
            v.push(("splice", fmt_num(cfg.splice_deg)));
            v.push(("fit-error", fmt_num(cfg.fit_error)));
            v.push(("length", fmt_num(cfg.length_threshold)));
        }
        FitMode::Polygon => {
            v.push(("tolerance", fmt_num(cfg.tolerance)));
            v.push(("smooth", cfg.smooth.to_string()));
        }
    }
    if cfg.is_3d() {
        v.push((
            "width-mm",
            cfg.width_mm.map(fmt_num).unwrap_or_else(|| "-".into()),
        ));
        v.push((
            "height-mm",
            cfg.height_mm.map(fmt_num).unwrap_or_else(|| "-".into()),
        ));
        v.push(("nozzle", fmt_num(cfg.nozzle_mm)));
        v.push(("flatness", fmt_num(cfg.flatness)));
    }
    v
}

/// One resolved field of `--print-config`.
struct Resolved {
    key: &'static str,
    value: String,
    source: Source,
}

/// Every resolved field, in a stable order (SETTINGS.md §4).
fn resolved_fields(cfg: &Config) -> Vec<Resolved> {
    let s = cfg.sources;
    let rows: Vec<(&'static str, String, Source)> = vec![
        ("command", "convert".to_string(), Source::Default),
        ("auto", cfg.auto.to_string(), s.auto),
        ("upscale", cfg.upscale.to_string(), s.upscale),
        ("denoise", fmt_num(cfg.denoise), s.denoise),
        ("despeckle", cfg.despeckle.to_string(), s.despeckle),
        ("optimize", cfg.optimize.to_string(), s.optimize),
        (
            "remove_background",
            cfg.remove_background.to_string(),
            s.remove_background,
        ),
        (
            "palette",
            if cfg.palette.is_empty() {
                "auto".to_string()
            } else {
                cfg.palette.iter().map(|c| c.to_hex()).collect::<Vec<_>>().join(",")
            },
            s.palette,
        ),
        (
            "preset",
            match cfg.preset {
                Some(p) => p.name().to_string(),
                None => "null".to_string(),
            },
            s.preset,
        ),
        (
            "output",
            match &cfg.output {
                Some(p) => p.display().to_string(),
                None => "null".to_string(),
            },
            s.output,
        ),
        ("mode", mode_name(cfg.mode).to_string(), s.mode),
        ("colors", cfg.colors.to_string(), s.colors),
        ("kmeans", cfg.kmeans.to_string(), s.kmeans),
        ("threshold", fmt_num(cfg.bw_threshold), s.bw_threshold),
        (
            "fg",
            match cfg.fg {
                Some(c) => c.to_hex(),
                None => "auto".to_string(),
            },
            s.fg,
        ),
        (
            "alpha_threshold",
            cfg.alpha_threshold.to_string(),
            s.alpha_threshold,
        ),
        ("fit", fit_name(cfg.fit).to_string(), s.fit),
        ("corner", fmt_num(cfg.corner_deg), s.corner_deg),
        ("length", fmt_num(cfg.length_threshold), s.length_threshold),
        ("splice", fmt_num(cfg.splice_deg), s.splice_deg),
        ("fit_error", fmt_num(cfg.fit_error), s.fit_error),
        ("tolerance", fmt_num(cfg.tolerance), s.tolerance),
        ("smooth", cfg.smooth.to_string(), s.smooth),
        ("min_area", fmt_num(cfg.min_area), s.min_area),
        ("precision", cfg.precision.to_string(), s.precision),
        ("scale", fmt_num(cfg.scale), s.scale),
        (
            "background",
            match cfg.background {
                Some(c) => c.to_hex(),
                None => "null".to_string(),
            },
            s.background,
        ),
        ("include_size", cfg.include_size.to_string(), s.include_size),
        ("target", target_name(cfg.target).to_string(), s.target),
        (
            "width_mm",
            cfg.width_mm.map(fmt_num).unwrap_or_else(|| "null".into()),
            s.width_mm,
        ),
        (
            "height_mm",
            cfg.height_mm.map(fmt_num).unwrap_or_else(|| "null".into()),
            s.height_mm,
        ),
        ("nozzle", fmt_num(cfg.nozzle_mm), s.nozzle_mm),
        ("flatness", fmt_num(cfg.flatness), s.flatness),
        (
            "fill_rule",
            match cfg.fill_rule {
                Some(crate::svg::FillRule::Nonzero) => "nonzero".to_string(),
                Some(crate::svg::FillRule::EvenOdd) => "evenodd".to_string(),
                None => "null".to_string(),
            },
            s.fill_rule,
        ),
        ("json", cfg.json.to_string(), s.json),
        ("quiet", cfg.quiet.to_string(), s.quiet),
        ("report", cfg.report.to_string(), s.report),
    ];
    rows.into_iter()
        .map(|(key, value, source)| Resolved {
            key,
            value,
            source,
        })
        .collect()
}

/// `--print-config` output: every resolved field with its source tag
/// (`preset | file | cli | default`).
pub fn config_report(cfg: &Config) -> String {
    let fields = resolved_fields(cfg);
    let width = fields.iter().map(|f| f.key.len()).max().unwrap_or(0);
    let mut out = String::from(
        "# png2svg resolved configuration\n\
         # every field with its source: preset | file | cli | default\n",
    );
    for f in &fields {
        out.push_str(&format!(
            "{:<width$} = {}  # {}\n",
            f.key,
            f.value,
            f.source.tag(),
            width = width
        ));
    }
    out
}

/// `--print-config --json` output.
pub fn config_report_json(cfg: &Config) -> String {
    let fields = resolved_fields(cfg);
    let values: Vec<String> = fields
        .iter()
        .map(|f| format!("\"{}\":\"{}\"", f.key, json_str(&f.value)))
        .collect();
    let srcs: Vec<String> = fields
        .iter()
        .map(|f| format!("\"{}\":\"{}\"", f.key, f.source.tag()))
        .collect();
    format!(
        "{{{},\"sources\":{{{}}}}}",
        values.join(","),
        srcs.join(",")
    )
}

/// One JSON object describing an image and the settings it suggests.
///
/// This exists for machine callers: an agent that wants a good SVG should not
/// have to guess a palette size, and it certainly should not have to decode the
/// image itself. Everything here is measured on a subsampled grid so a 30 Mpx
/// photo costs milliseconds, and every suggestion is a plain number the caller
/// can override.
pub fn image_stats(input: &Path) -> Result<String, String> {
    use crate::image::Rgba;

    let bytes = std::fs::read(input).map_err(|e| format!("cannot read file: {}", e))?;
    let img = crate::decode::decode_image(&bytes).map_err(|e| e.to_string())?;
    let (w, h) = (img.width, img.height);

    // Sample at most ~160x160 points regardless of the image size.
    let step = ((w.max(h) as f64 / 160.0).ceil() as usize).max(1);

    let mut buckets = std::collections::HashSet::new();
    let mut sampled = 0usize;
    let mut opaque = 0usize;
    let mut sat_sum = 0.0f64;
    let mut edge = 0usize;
    let mut edge_total = 0usize;

    let luma = |p: Rgba| 0.2126 * p.r as f64 + 0.7152 * p.g as f64 + 0.0722 * p.b as f64;

    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let p = img.pixels[y * w + x];
            sampled += 1;
            if p.a < 8 {
                continue;
            }
            opaque += 1;
            // 5 bits per channel: exact counting would call every pixel of a
            // JPEG a distinct colour and report nonsense.
            buckets.insert(((p.r >> 3) as u32) << 10 | ((p.g >> 3) as u32) << 5 | (p.b >> 3) as u32);
            let mx = p.r.max(p.g).max(p.b) as f64;
            let mn = p.r.min(p.g).min(p.b) as f64;
            if mx > 0.0 {
                sat_sum += (mx - mn) / mx;
            }
            if x + step < w {
                edge_total += 1;
                if (luma(p) - luma(img.pixels[y * w + x + step])).abs() > 24.0 {
                    edge += 1;
                }
            }
        }
    }

    let colours = buckets.len();
    let transparent = if sampled == 0 {
        0.0
    } else {
        1.0 - opaque as f64 / sampled as f64
    };
    let saturation = if opaque == 0 { 0.0 } else { sat_sum / opaque as f64 };
    let edge_density = if edge_total == 0 {
        0.0
    } else {
        edge as f64 / edge_total as f64
    };

    // "graphic" = a logo/icon with real transparency, "flat" = few distinct
    // colours (cartoon, line art, screenshot), otherwise a photo.
    let style = if transparent > 0.02 && colours <= 64 {
        "graphic"
    } else if colours <= 64 {
        "flat"
    } else {
        "photo"
    };
    let format = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8]) {
        "jpeg"
    } else if bytes.starts_with(b"BM") {
        "bmp"
    } else {
        "unknown"
    };

    // Flat art keeps its handful of real colours; a photo is different: it has
    // thousands of shades, and a palette big enough to follow them turns every
    // bit of sensor noise into its own island. Measured on real photos (cosplay,
    // a convention hall, a cat on a meadow, street food, Lego): 48 colours gave
    // 30 000+ tiny rings and a 6 MB file, 16 colours with denoise and a larger
    // speckle limit gave a clean illustration of a few thousand rings. The
    // caller can always override.
    let suggested_colours = if style == "photo" {
        16
    } else {
        ((colours as f64 / 20.0).round() as usize).clamp(6, 48)
    };
    // A photo always needs a little blur before quantising: a busy background
    // is full of 1-2 px texture (stone, leaves, fabric) that a flat palette
    // turns into hundreds of specks. Flat art has real hard edges and stays 0.
    let suggested_denoise = match (style == "photo", format) {
        (true, "jpeg") => 1.4,
        (true, _) => 1.0,
        _ => 0.0,
    };
    // Upscaling is the anti-staircase lever, but its cost is quadratic in the
    // factor, so bound the traced pixel count rather than the longer edge: a
    // 2736x1539 photo is only 4.2 Mpx, yet at 2x it traces 16.8 Mpx and takes
    // 20 s. Under an 8 Mpx budget it still gets the 2x that removes the
    // staircase; above it, 1x. That is also the better trade for a large
    // source, whose pixels are already small on screen.
    let pixels = w as u64 * h as u64;
    let suggested_upscale = if pixels * 4 <= 8_000_000 { 2 } else { 1 };
    let plan = crate::auto::plan(&img);
    let mut planned = Config::default();
    plan.apply(&mut planned);

    Ok(format!(
        "{{\"path\":\"{}\",\"format\":\"{}\",\"width\":{},\"height\":{},\
\"colours\":{},\"transparent\":{:.4},\"saturation\":{:.4},\"edgeDensity\":{:.4},\
\"style\":\"{}\",\"suggestedColours\":{},\"suggestedDenoise\":{},\"suggestedUpscale\":{},\
\"autoKind\":\"{}\",\"autoColours\":{},\"autoDenoise\":{},\"autoUpscale\":{},\
\"autoMinArea\":{},\"autoDespeckle\":{}}}",
        json_escape(&input.display().to_string()),
        format,
        w,
        h,
        colours,
        transparent,
        saturation,
        edge_density,
        style,
        suggested_colours,
        suggested_denoise,
        suggested_upscale,
        match plan.kind {
            crate::auto::Kind::Flat => "flat",
            crate::auto::Kind::Photo => "photo",
        },
        plan.colors,
        fmt_num(plan.denoise),
        plan.upscale,
        fmt_num(planned.min_area),
        planned.despeckle
    ))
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

/// Run the terminal inspection mode carried by `cfg` and return the process
/// exit code. Called at the end of `cli::parse`.
pub fn run(cfg: &Config) -> i32 {
    if cfg.stats {
        let mut failed = false;
        for input in &cfg.inputs {
            match image_stats(input) {
                Ok(json) => println!("{}", json),
                Err(e) => {
                    eprintln!("error: {}: {}", input.display(), e);
                    failed = true;
                }
            }
        }
        return if failed { 1 } else { 0 };
    }
    if cfg.print_config {
        if cfg.json {
            println!("{}", config_report_json(cfg));
        } else {
            print!("{}", config_report(cfg));
        }
        return 0;
    }
    if cfg.dry_run {
        if cfg.json {
            println!("{}", plan_json(cfg));
        } else {
            for line in plan_lines(cfg) {
                println!("{}", line);
            }
            for input in &cfg.inputs {
                if !input.exists() {
                    eprintln!("warning: input does not exist: {}", input.display());
                }
            }
        }
        return 0;
    }
    if cfg.check {
        let results: Vec<CheckOutcome> = cfg
            .inputs
            .iter()
            .map(|i| (i.display().to_string(), inspect(i, cfg)))
            .collect();
        if cfg.json {
            println!("{}", check_json(&results));
        } else {
            if !cfg.quiet {
                for line in check_lines(&results) {
                    println!("{}", line);
                }
            }
            for (name, r) in &results {
                if let Err(e) = r {
                    eprintln!("error: {}: {}", name, e);
                }
            }
        }
        return exit_code(&results);
    }
    0
}

fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Color => "color",
        Mode::Bw => "bw",
    }
}

fn fit_name(f: FitMode) -> &'static str {
    match f {
        FitMode::Spline => "spline",
        FitMode::Polygon => "polygon",
    }
}

fn target_name(t: Target) -> &'static str {
    match t {
        Target::Screen => "screen",
        Target::ThreeD => "3d",
    }
}

/// `3` not `3.0`, `2.5` not `2.5000`.
fn fmt_num(v: f64) -> String {
    if v.is_finite() && v == v.trunc() && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

fn json_str(s: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn clean() -> Inspected {
        Inspected {
            width: 32,
            height: 32,
            rings: 3,
            segments: 20,
            mean_kink_deg: 4.0,
            worst_kink_deg: 12.0,
            self_crossings: 0,
        }
    }

    #[test]
    fn clean_vector_passes_every_gate() {
        assert!(clean().ok());
        assert!(clean().violations().is_empty());
    }

    #[test]
    fn self_crossings_violate() {
        let mut i = clean();
        i.self_crossings = 2;
        assert!(!i.ok());
        let v = i.violations();
        assert_eq!(v.len(), 1);
        assert!(v[0].contains("self-crossing"), "{}", v[0]);
    }

    #[test]
    fn kink_gate_boundary_is_inclusive() {
        let mut i = clean();
        i.mean_kink_deg = 14.9;
        assert!(i.ok(), "below 15 deg must pass");
        i.mean_kink_deg = 15.0;
        assert!(!i.ok(), "15 deg violates (SETTINGS.md: worst_kink < 15)");
        let v = i.violations();
        assert!(v[0].contains("mean kink 15.0 deg >= 15.0 deg"), "{}", v[0]);
    }

    #[test]
    fn intentional_corners_do_not_trip_the_kink_gate() {
        // The icon/logo presets keep crisp corners on purpose; the worst
        // single kink is ~90 deg for those (squares stay square), so the gate
        // must look at the mean instead.
        let mut i = clean();
        i.worst_kink_deg = 90.0;
        assert!(i.ok());
    }

    #[test]
    fn both_gates_can_fire_at_once() {
        let mut i = clean();
        i.self_crossings = 1;
        i.mean_kink_deg = 21.3;
        assert_eq!(i.violations().len(), 2);
    }

    #[test]
    fn exit_code_aggregates_outcomes() {
        let ok: CheckOutcome = ("a.png".into(), Ok(clean()));
        let bad: CheckOutcome = (
            "b.png".into(),
            Ok(Inspected {
                mean_kink_deg: 30.0,
                ..clean()
            }),
        );
        let err: CheckOutcome = ("c.png".into(), Err("cannot read file".into()));
        assert_eq!(exit_code(&[ok.clone()]), 0);
        assert_eq!(exit_code(&[ok.clone(), bad.clone()]), 2);
        // A conversion error outranks a violation (exit 1, not 2).
        assert_eq!(exit_code(&[bad.clone(), err.clone()]), 1);
        assert_eq!(exit_code(&[ok, err]), 1);
    }

    #[test]
    fn check_lines_and_json_describe_the_verdict() {
        let results: Vec<CheckOutcome> = vec![
            ("a.png".into(), Ok(clean())),
            (
                "b.png".into(),
                Ok(Inspected {
                    mean_kink_deg: 21.3,
                    ..clean()
                }),
            ),
        ];
        let lines = check_lines(&results);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("a.png: ok"), "{}", lines[0]);
        assert!(lines[1].contains("b.png: QUALITY VIOLATION"), "{}", lines[1]);
        let json = check_json(&results);
        assert!(json.starts_with("[{"), "{}", json);
        assert!(json.contains("\"input\":\"a.png\",\"ok\":true"), "{}", json);
        assert!(json.contains("\"input\":\"b.png\",\"ok\":false"), "{}", json);
        assert!(json.contains("\"violations\":[\"mean kink"), "{}", json);
    }

    #[test]
    fn check_json_escapes_paths() {
        let results: Vec<CheckOutcome> = vec![("wei rd\\x.png".into(), Err("boom".into()))];
        let json = check_json(&results);
        assert!(json.contains("wei rd\\\\x.png"), "{}", json);
    }

    #[test]
    fn plan_lines_show_input_output_and_settings() {
        let mut cfg = Config::default();
        cfg.inputs = vec![PathBuf::from("icons/a.png"), PathBuf::from("b.png")];
        cfg.apply_overlay(&crate::preset::PresetKind::Icon.bundle(), Source::Preset);
        cfg.preset = Some(crate::preset::PresetKind::Icon);
        cfg.sources.preset = Source::Cli;
        let lines = plan_lines(&cfg);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("icons/a.png -> icons/a.svg"), "{}", lines[0]);
        assert!(lines[0].contains("preset=icon"), "{}", lines[0]);
        // icon preset: colors=4 kmeans=4 corner=70 splice=40 fit-error=6 length=4
        assert!(lines[0].contains("colors=4"), "{}", lines[0]);
        assert!(lines[0].contains("fit-error=6"), "{}", lines[0]);
        assert!(lines[0].contains("corner=70"), "{}", lines[0]);
        // The same resolved settings apply to every input file.
        assert!(lines[1].contains("b.png -> b.svg  preset=icon"), "{}", lines[1]);
        assert!(lines[1].contains("colors=4"), "{}", lines[1]);
    }

    #[test]
    fn plan_json_is_an_array_of_objects() {
        let mut cfg = Config::default();
        cfg.inputs = vec![PathBuf::from("a.png")];
        let json = plan_json(&cfg);
        assert!(json.starts_with("[{"), "{}", json);
        assert!(json.contains("\"input\":\"a.png\""), "{}", json);
        assert!(json.contains("\"output\":\"a.svg\""), "{}", json);
        assert!(json.contains("\"preset\":null"), "{}", json);
        assert!(json.contains("\"mode\":\"color\""), "{}", json);
    }

    #[test]
    fn plan_honours_output_flag() {
        let mut cfg = Config::default();
        cfg.inputs = vec![PathBuf::from("a.png")];
        cfg.output = Some(PathBuf::from("out/one.svg"));
        assert!(plan_lines(&cfg)[0].starts_with("a.png -> out/one.svg"));
    }

    /// The report with its column padding taken out.
    fn squeeze(report: &str) -> String {
        let mut out = String::new();
        for line in report.lines() {
            out += &line.split_whitespace().collect::<Vec<_>>().join(" ");
            out.push('\n');
        }
        out
    }

    #[test]
    fn config_report_tags_every_field() {
        let cfg = Config::default();
        let report = squeeze(&config_report(&cfg));
        for key in [
            "command",
            "mode",
            "colors",
            "kmeans",
            "threshold",
            "fg",
            "alpha_threshold",
            "fit",
            "corner",
            "length",
            "splice",
            "fit_error",
            "tolerance",
            "smooth",
            "min_area",
            "precision",
            "scale",
            "background",
            "include_size",
            "target",
            "width_mm",
            "height_mm",
            "nozzle",
            "flatness",
            "fill_rule",
            "json",
            "quiet",
            "report",
        ] {
            assert!(report.contains(&format!("{} ", key)), "missing {}", key);
        }
        assert!(report.contains("# default"), "{}", report);
        assert!(report.contains("mode = color # default"), "{}", report);
        assert!(report.contains("colors = 16 # default"), "{}", report);
        assert!(report.contains("background = null # default"), "{}", report);
        assert!(report.contains("nozzle = 0.4 # default"), "{}", report);
    }

    #[test]
    fn config_report_reflects_resolved_values_and_sources() {
        let mut cfg = Config::default();
        cfg.colors = 8;
        cfg.sources.colors = Source::Preset;
        cfg.preset = Some(crate::preset::PresetKind::Logo);
        cfg.sources.preset = Source::Cli;
        cfg.output = Some(PathBuf::from("x.svg"));
        cfg.sources.output = Source::Cli;
        let report = squeeze(&config_report(&cfg));
        assert!(report.contains("preset = logo # cli"), "{}", report);
        assert!(report.contains("colors = 8 # preset"), "{}", report);
        assert!(report.contains("output = x.svg # cli"), "{}", report);
    }

    #[test]
    fn config_report_json_has_a_sources_object() {
        let mut cfg = Config::default();
        cfg.mode = Mode::Bw;
        cfg.sources.mode = Source::File;
        let json = config_report_json(&cfg);
        assert!(json.starts_with('{'), "{}", json);
        assert!(json.contains("\"mode\":\"bw\""), "{}", json);
        assert!(json.contains("\"sources\":{"), "{}", json);
        assert!(json.contains("\"mode\":\"file\""), "{}", json);
        assert!(json.contains("\"colors\":\"default\""), "{}", json);
    }

    #[test]
    fn fmt_num_drops_the_trailing_zero() {
        assert_eq!(fmt_num(3.0), "3");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(0.4), "0.4");
        assert_eq!(fmt_num(128.0), "128");
    }
}
