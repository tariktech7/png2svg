//! `png2svg.toml`: discovery and the TOML-subset parser.
//!
//! The subset covers exactly what a project needs (docs/SETTINGS.md §3):
//! `key = value` lines, one optional `[output]` table, strings / numbers /
//! booleans and `#` comments. Everything else is rejected - silently ignoring
//! a typo would break the "versionierbares Rezept" (reproducible recipe)
//! promise the config file exists for.

use std::path::{Path, PathBuf};

use crate::cli::{FitMode, Target};
use crate::image::{parse_color, Rgba};
use crate::preset::{Overlay, PresetKind};
use crate::quantize::Mode;
use crate::svg::FillRule;

/// File name looked up in the working directory when `--config` is absent.
pub const FILE_NAME: &str = "png2svg.toml";

/// A loaded config file. The named preset stays separate from the individual
/// keys so it can be layered *before* them, exactly like `--preset` on the
/// command line.
#[derive(Debug)]
pub struct FileConfig {
    pub preset: Option<PresetKind>,
    pub overlay: Overlay,
}

/// `png2svg.toml` in `dir`, if it exists there.
pub fn discover_in(dir: &Path) -> Option<PathBuf> {
    let p = dir.join(FILE_NAME);
    p.exists().then_some(p)
}

/// `png2svg.toml` in the working directory, if it exists there.
pub fn discover() -> Option<PathBuf> {
    discover_in(&std::env::current_dir().ok()?)
}

/// Read and parse a config file. Errors mention the path and the line number.
pub fn load(path: &Path) -> Result<FileConfig, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read config file {}: {}", path.display(), e))?;
    parse_toml(&text)
        .map(|(preset, overlay)| FileConfig { preset, overlay })
        .map_err(|e| format!("{}: {}", path.display(), e))
}

/// Which table a key appears in. The only allowed table is `[output]`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Section {
    Root,
    Output,
}

/// Parse the TOML subset. Returns the named preset (if any) and the field
/// overlay.
pub fn parse_toml(text: &str) -> Result<(Option<PresetKind>, Overlay), String> {
    let mut preset = None;
    let mut ov = Overlay::default();
    let mut section = Section::Root;

    for (idx, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let name = header
                .strip_suffix(']')
                .ok_or_else(|| format!("line {}: section header must end with ']'", idx + 1))?
                .trim();
            section = match name {
                "output" => Section::Output,
                other => {
                    return Err(format!(
                        "line {}: unknown section [{}] (only [output] exists)",
                        idx + 1,
                        other
                    ))
                }
            };
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(|| {
            format!(
                "line {}: expected 'key = value', found '{}'",
                idx + 1,
                line
            )
        })?;
        let key = key.trim().to_ascii_lowercase().replace('_', "-");
        let value = value.trim();
        apply_key(
            &mut preset,
            &mut ov,
            section,
            &key,
            value,
        )
        .map_err(|e| format!("line {}: {}", idx + 1, e))?;
    }
    Ok((preset, ov))
}

/// Cut a `#` comment, but keep `#` inside a quoted string (`#rrggbb`).
fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_string = !in_string,
            '#' if !in_string => return &line[..i],
            _ => {}
        }
    }
    line
}

/// A `"quoted"` value (the subset has no escape sequences).
fn unquote(value: &str) -> Option<&str> {
    let inner = value.strip_prefix('"')?;
    let end = inner.find('"')?;
    if inner[end + 1..].trim().is_empty() {
        Some(&inner[..end])
    } else {
        None
    }
}

/// Values may be quoted or bare (`mode = color` and `mode = "color"` both work).
fn as_text(value: &str) -> String {
    unquote(value).unwrap_or(value).to_string()
}

fn as_i64(value: &str) -> Result<i64, String> {
    as_text(value)
        .parse::<i64>()
        .map_err(|_| format!("'{}' is not an integer", value))
}

fn as_f64(value: &str) -> Result<f64, String> {
    as_text(value)
        .parse::<f64>()
        .map_err(|_| format!("'{}' is not a number", value))
}

fn as_bool(value: &str) -> Result<bool, String> {
    match as_text(value).as_str() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("'{}' is not a boolean (true/false)", value)),
    }
}

fn as_mode(value: &str) -> Result<Mode, String> {
    match as_text(value).to_ascii_lowercase().as_str() {
        "color" | "colour" => Ok(Mode::Color),
        "bw" | "blackwhite" | "black-white" | "binary" | "mono" => Ok(Mode::Bw),
        _ => Err(format!(
            "'{}' is not a mode (expected 'color' or 'bw')",
            as_text(value)
        )),
    }
}

fn as_fit(value: &str) -> Result<FitMode, String> {
    match as_text(value).to_ascii_lowercase().as_str() {
        "spline" | "curve" | "bezier" | "smooth" => Ok(FitMode::Spline),
        "polygon" | "poly" | "line" | "lines" => Ok(FitMode::Polygon),
        _ => Err(format!(
            "'{}' is not a fit (expected 'spline' or 'polygon')",
            as_text(value)
        )),
    }
}

fn as_target(value: &str) -> Result<Target, String> {
    match as_text(value).to_ascii_lowercase().as_str() {
        "screen" | "2d" | "screen-mode" => Ok(Target::Screen),
        "3d" | "threed" | "three-d" | "print" | "printer" => Ok(Target::ThreeD),
        _ => Err(format!(
            "'{}' is not a target (expected 'screen' or '3d')",
            as_text(value)
        )),
    }
}

fn as_fill_rule(value: &str) -> Result<FillRule, String> {
    match as_text(value).to_ascii_lowercase().as_str() {
        "nonzero" | "non-zero" => Ok(FillRule::Nonzero),
        "evenodd" | "even-odd" => Ok(FillRule::EvenOdd),
        _ => Err(format!(
            "'{}' is not a fill rule (expected 'nonzero' or 'evenodd')",
            as_text(value)
        )),
    }
}

/// A colour value; `none`/`transparent` mean "no colour".
fn as_color(value: &str) -> Result<Option<Rgba>, String> {
    let text = as_text(value);
    if text.eq_ignore_ascii_case("none") || text.eq_ignore_ascii_case("transparent") {
        return Ok(None);
    }
    parse_color(&text)
        .map(Some)
        .ok_or_else(|| format!("'{}' is not a colour", text))
}

/// Apply one `key = value` line. Range checks mirror the CLI flags so a config
/// file can never smuggle in a value the command line would refuse.
fn apply_key(
    preset: &mut Option<PresetKind>,
    ov: &mut Overlay,
    section: Section,
    key: &str,
    value: &str,
) -> Result<(), String> {
    // Keys that only make sense as command line arguments.
    if matches!(
        key,
        "output" | "input" | "inputs" | "serve" | "port" | "open" | "no-open" | "open-browser"
    ) {
        return Err(format!(
            "'{}' cannot be set in {} (it comes from the command line)",
            key, FILE_NAME
        ));
    }
    // Keys that live in [output] (SETTINGS.md §3.3) but are tolerated at the
    // top level as well, because the spec's own example does that for
    // `precision`.
    let in_output_section = section == Section::Output;
    match key {
        "preset" => {
            let name = as_text(value);
            *preset = Some(PresetKind::from_name(&name).ok_or_else(|| {
                format!(
                    "'{}' is not a preset (expected one of {})",
                    name,
                    PresetKind::names().join(", ")
                )
            })?);
        }
        "mode" => ov.mode = Some(as_mode(value)?),
        "colors" | "colours" => {
            let v = as_i64(value)?;
            if !(2..=256).contains(&v) {
                return Err("colors must be between 2 and 256".into());
            }
            ov.colors = Some(v as usize);
        }
        "kmeans" => {
            let v = as_i64(value)?;
            if v < 0 {
                return Err("kmeans cannot be negative".into());
            }
            ov.kmeans = Some(v as u32);
        }
        "threshold" => ov.bw_threshold = Some(as_f64(value)?),
        "fg" => {
            let text = as_text(value);
            ov.fg = Some(if text.eq_ignore_ascii_case("auto") {
                None // auto = mean ink, like the CLI spelling
            } else {
                as_color(value)?
            });
        }
        "alpha-threshold" => {
            let v = as_i64(value)?;
            if !(0..=255).contains(&v) {
                return Err("alpha-threshold must be 0..255".into());
            }
            ov.alpha_threshold = Some(v as u8);
        }
        "fit" | "geometry" => ov.fit = Some(as_fit(value)?),
        "corner" | "corner-threshold" => {
            let v = as_f64(value)?;
            if !(0.0..=180.0).contains(&v) {
                return Err("corner must be 0..180 degrees".into());
            }
            ov.corner_deg = Some(v);
        }
        "length" | "length-threshold" => {
            let v = as_f64(value)?;
            if v <= 0.0 {
                return Err("length must be positive".into());
            }
            ov.length_threshold = Some(v);
        }
        "splice" | "splice-threshold" => {
            let v = as_f64(value)?;
            if !(0.0..=180.0).contains(&v) {
                return Err("splice must be 0..180 degrees".into());
            }
            ov.splice_deg = Some(v);
        }
        "fit-error" => {
            let v = as_f64(value)?;
            if v <= 0.0 {
                return Err("fit-error must be positive".into());
            }
            ov.fit_error = Some(v);
        }
        "tolerance" => {
            let v = as_f64(value)?;
            if v < 0.0 {
                return Err("tolerance cannot be negative".into());
            }
            ov.tolerance = Some(v);
        }
        "smooth" => {
            let v = as_i64(value)?;
            if !(0..=5).contains(&v) {
                return Err("smooth must be 0..5".into());
            }
            ov.smooth = Some(v as u32);
        }
        "seam-cover" | "seam" => {
            let v = as_f64(value)?;
            if !(0.0..=2.0).contains(&v) {
                return Err("seam-cover must be 0..2 px".into());
            }
            ov.seam_cover = Some(v);
        }
        "simplify" => {
            let v = as_f64(value)?;
            if !(0.0..=4.0).contains(&v) {
                return Err("simplify must be 0..4 px".into());
            }
            ov.simplify = Some(v);
        }
        "gradients" => ov.gradients = Some(as_bool(value)?),
        "min-area" => {
            let v = as_f64(value)?;
            if v < 0.0 {
                return Err("min-area cannot be negative".into());
            }
            ov.min_area = Some(v);
        }
        "precision" => {
            let v = as_i64(value)?;
            if !(0..=6).contains(&v) {
                return Err("precision must be 0..6".into());
            }
            ov.precision = Some(v as usize);
        }
        "background" | "bg" => ov.background = Some(as_color(value)?),
        "scale" => {
            let v = as_f64(value)?;
            if !v.is_finite() || v <= 0.0 {
                return Err("scale must be positive".into());
            }
            ov.scale = Some(v);
        }
        "no-size" => ov.include_size = Some(!as_bool(value)?),
        "include-size" => ov.include_size = Some(as_bool(value)?),
        "target" => ov.target = Some(as_target(value)?),
        "width-mm" => {
            let v = as_f64(value)?;
            if !v.is_finite() || v <= 0.0 {
                return Err("width-mm must be positive".into());
            }
            ov.width_mm = Some(v);
        }
        "height-mm" => {
            let v = as_f64(value)?;
            if !v.is_finite() || v <= 0.0 {
                return Err("height-mm must be positive".into());
            }
            ov.height_mm = Some(v);
        }
        "nozzle" => {
            let v = as_f64(value)?;
            if !v.is_finite() || v <= 0.0 {
                return Err("nozzle must be positive".into());
            }
            ov.nozzle_mm = Some(v);
        }
        "flatness" => {
            let v = as_f64(value)?;
            if !v.is_finite() || v < 0.0 {
                return Err("flatness must be >= 0".into());
            }
            ov.flatness = Some(v);
        }
        "fill-rule" => ov.fill_rule = Some(as_fill_rule(value)?),
        "upscale" => {
            let v = as_i64(value)?;
            if !(1..=4).contains(&v) {
                return Err("upscale must be 1..4".into());
            }
            ov.upscale = Some(v as u32);
        }
        "denoise" => {
            let v = as_f64(value)?;
            if !(0.0..=4.0).contains(&v) {
                return Err("denoise must be 0..4".into());
            }
            ov.denoise = Some(v);
        }
        "despeckle" => {
            let v = as_i64(value)?;
            if !(0..=4000).contains(&v) {
                return Err("despeckle must be 0..4000".into());
            }
            ov.despeckle = Some(v as usize);
        }
        "optimize" => {
            let v = as_i64(value)?;
            if !(0..=2).contains(&v) {
                return Err("optimize must be 0, 1 or 2".into());
            }
            ov.optimize = Some(v as u8);
        }
        "remove-background" => ov.remove_background = Some(as_bool(value)?),
        "palette" => {
            ov.palette = Some(crate::cli::palette_from_text(&as_text(value))?);
        }
        "auto" => ov.auto = Some(as_bool(value)?),
        "json" => ov.json = Some(as_bool(value)?),
        "quiet" => ov.quiet = Some(as_bool(value)?),
        "report" => ov.report = Some(as_bool(value)?),
        other => {
            let _ = in_output_section;
            return Err(format!("unknown key '{}'", other));
        }
    }
    // Everything except the [output] keys must stay at the top level.
    if in_output_section
        && !matches!(
            key,
            "background" | "bg" | "scale" | "precision" | "no-size" | "include-size"
        )
    {
        return Err(format!(
            "'{}' is not valid in [output] (that section holds background, scale, precision and no-size)",
            key
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(toml: &str) -> (Option<PresetKind>, Overlay) {
        parse_toml(toml).expect("should parse")
    }

    fn err(toml: &str) -> String {
        match parse_toml(toml) {
            Err(e) => e,
            Ok(_) => panic!("expected an error"),
        }
    }

    #[test]
    fn parses_the_documented_example() {
        let (preset, ov) = ok(
            r#"
# png2svg.toml - project settings for an icon set
preset   = "icon"        # base bundle
mode     = "color"
colors   = 4
fit      = "spline"
corner   = 70
min_area = 6
alpha_threshold = 16
precision = 3
report   = true

[output]
background = "none"
"#,
        );
        assert_eq!(preset, Some(PresetKind::Icon));
        assert_eq!(ov.mode, Some(Mode::Color));
        assert_eq!(ov.colors, Some(4));
        assert_eq!(ov.fit, Some(FitMode::Spline));
        assert_eq!(ov.corner_deg, Some(70.0));
        assert_eq!(ov.min_area, Some(6.0));
        assert_eq!(ov.alpha_threshold, Some(16));
        assert_eq!(ov.precision, Some(3));
        assert_eq!(ov.report, Some(true));
        assert_eq!(ov.background, Some(None));
    }

    #[test]
    fn parses_bare_and_quoted_values() {
        let (_, ov) = ok("mode = bw\nthreshold = 140\nfit = \"polygon\"\n");
        assert_eq!(ov.mode, Some(Mode::Bw));
        assert_eq!(ov.bw_threshold, Some(140.0));
        assert_eq!(ov.fit, Some(FitMode::Polygon));
    }

    #[test]
    fn parses_the_3d_fields() {
        let (_, ov) = ok(
            "target = \"3d\"\nwidth_mm = 60\nnozzle = 0.6\nflatness = 0.5\nfill_rule = \"nonzero\"\n",
        );
        assert_eq!(ov.target, Some(Target::ThreeD));
        assert_eq!(ov.width_mm, Some(60.0));
        assert_eq!(ov.nozzle_mm, Some(0.6));
        assert_eq!(ov.flatness, Some(0.5));
        assert_eq!(ov.fill_rule, Some(FillRule::Nonzero));
    }

    #[test]
    fn fg_auto_and_colours() {
        let (_, ov) = ok("fg = auto\n");
        assert_eq!(ov.fg, Some(None));
        let (_, ov) = ok("fg = \"#1b1b1b\"\n");
        assert_eq!(ov.fg, Some(Some(Rgba::new(0x1b, 0x1b, 0x1b, 255))));
        // The '#' inside the quotes is part of the colour, not a comment.
        let (_, ov) = ok("background = \"#ff0000\" # trailing comment\n");
        assert_eq!(ov.background, Some(Some(Rgba::new(255, 0, 0, 255))));
    }

    #[test]
    fn output_section_keys() {
        let (_, ov) = ok("[output]\nbackground = \"none\"\nscale = 2.5\nno_size = false\n");
        assert_eq!(ov.background, Some(None));
        assert_eq!(ov.scale, Some(2.5));
        assert_eq!(ov.include_size, Some(true));
        // no-size = true drops the width/height attributes.
        let (_, ov) = ok("[output]\nno-size = true\n");
        assert_eq!(ov.include_size, Some(false));
    }

    #[test]
    fn full_file_parses_every_key() {
        let (_, ov) = ok(
            r#"
mode = "color"
colors = 32
kmeans = 8
alpha_threshold = 16
fit = "spline"
corner = 55.5
length = 3.5
splice = 40
fit_error = 5
tolerance = 0.5
smooth = 2
min_area = 3.5
json = true
quiet = false
report = true
[output]
precision = 4
scale = 1.5
"#,
        );
        assert_eq!(ov.colors, Some(32));
        assert_eq!(ov.kmeans, Some(8));
        assert_eq!(ov.alpha_threshold, Some(16));
        assert_eq!(ov.corner_deg, Some(55.5));
        assert_eq!(ov.length_threshold, Some(3.5));
        assert_eq!(ov.splice_deg, Some(40.0));
        assert_eq!(ov.fit_error, Some(5.0));
        assert_eq!(ov.tolerance, Some(0.5));
        assert_eq!(ov.smooth, Some(2));
        assert_eq!(ov.min_area, Some(3.5));
        assert_eq!(ov.json, Some(true));
        assert_eq!(ov.quiet, Some(false));
        assert_eq!(ov.report, Some(true));
        assert_eq!(ov.precision, Some(4));
        assert_eq!(ov.scale, Some(1.5));
    }

    #[test]
    fn rejects_malformed_lines() {
        assert!(err("colors 4").contains("expected 'key = value'"));
        assert!(err("mode = \"color").contains("not a mode")); // unterminated quote
        assert!(err("mode = colorful").contains("not a mode"));
        assert!(err("fit = curvy").contains("not a fit"));
        assert!(err("target = cardboard").contains("not a target"));
        assert!(err("fill_rule = donut").contains("not a fill rule"));
        assert!(err("report = yes").contains("not a boolean"));
        assert!(err("colors = \"eight\"").contains("not an integer"));
        assert!(err("corner = \"sharp\"").contains("not a number"));
        assert!(err("background = \"bluish\"").contains("not a colour"));
    }

    #[test]
    fn rejects_unknown_keys_and_sections() {
        assert!(err("colrs = 4").contains("unknown key 'colrs'"));
        assert!(err("[quantisation]\ncolors = 4").contains("unknown section"));
        assert!(err("[output\ncolors = 4").contains("must end with ']'"));
        assert!(err("[output]\nmode = \"bw\"").contains("not valid in [output]"));
    }

    #[test]
    fn rejects_command_line_only_keys() {
        for key in ["output", "inputs", "port", "open", "no-open"] {
            let e = err(&format!("{} = 1", key));
            assert!(e.contains("cannot be set in png2svg.toml"), "{}", e);
        }
    }

    #[test]
    fn rejects_out_of_range_values() {
        assert!(err("colors = 1").contains("between 2 and 256"));
        assert!(err("colors = 999").contains("between 2 and 256"));
        assert!(err("alpha_threshold = 300").contains("0..255"));
        assert!(err("corner = 200").contains("0..180"));
        assert!(err("length = 0").contains("positive"));
        assert!(err("smooth = 9").contains("0..5"));
        assert!(err("precision = 9").contains("0..6"));
        assert!(err("scale = 0").contains("positive"));
        assert!(err("width_mm = -5").contains("positive"));
        assert!(err("min_area = -1").contains("negative"));
    }

    #[test]
    fn rejects_unknown_preset() {
        let e = err("preset = \"poster\"");
        assert!(e.contains("not a preset"), "{}", e);
    }

    #[test]
    fn reports_the_offending_line() {
        let e = err("mode = \"color\"\ncolors = 1\n");
        assert!(e.starts_with("line 2:"), "{}", e);
    }

    #[test]
    fn discovers_the_file_by_name_only() {
        let dir = std::env::temp_dir().join(format!(
            "png2svg-discover-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let toml = dir.join(FILE_NAME);
        std::fs::write(&toml, "colors = 4\n").unwrap();
        assert_eq!(discover_in(&dir), Some(toml.clone()));
        let other = dir.join("sub");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(discover_in(&other), None);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn load_reads_a_real_file_and_keeps_the_path() {
        let dir = std::env::temp_dir().join(format!(
            "png2svg-load-{}-{}",
            std::process::id(),
            line!()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let toml = dir.join(FILE_NAME);
        std::fs::write(&toml, "colors = 12\n").unwrap();
        let fc = load(&toml).unwrap();
        assert_eq!(fc.overlay.colors, Some(12));
        assert_eq!(fc.preset, None);
        let e = load(&dir.join("missing.toml")).unwrap_err();
        assert!(e.contains("cannot read config file"), "{}", e);
        std::fs::remove_dir_all(&dir).ok();
    }
}
