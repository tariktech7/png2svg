//! Named flag bundles: `--preset logo|icon|photo|scan|lineart`.
//!
//! A preset is only a *set of defaults* (docs/SETTINGS.md §1): every flag that
//! is set explicitly - on the command line or in `png2svg.toml` - still wins.
//! The layering order is `Default -> --preset -> png2svg.toml -> CLI`
//! (SETTINGS.md §3.1); the application itself lives in `Config::apply_overlay`
//! (`crate::cli`).

use crate::cli::{FitMode, Target};
use crate::image::Rgba;
use crate::quantize::Mode;
use crate::svg::FillRule;

/// A layer of flag defaults. `None` means "this layer does not touch the
/// field"; for `fg`/`background` the inner `Option` tells an intentional
/// `auto`/`none` apart from "unset".
#[derive(Clone, Debug, Default)]
pub struct Overlay {
    pub mode: Option<Mode>,
    pub colors: Option<usize>,
    pub kmeans: Option<u32>,
    pub bw_threshold: Option<f64>,
    pub fg: Option<Option<Rgba>>,
    pub alpha_threshold: Option<u8>,
    pub fit: Option<FitMode>,
    pub tolerance: Option<f64>,
    pub smooth: Option<u32>,
    pub corner_deg: Option<f64>,
    pub length_threshold: Option<f64>,
    pub splice_deg: Option<f64>,
    pub fit_error: Option<f64>,
    pub min_area: Option<f64>,
    pub precision: Option<usize>,
    pub seam_cover: Option<f64>,
    pub simplify: Option<f64>,
    pub gradients: Option<bool>,
    pub background: Option<Option<Rgba>>,
    pub include_size: Option<bool>,
    pub scale: Option<f64>,
    pub target: Option<Target>,
    pub width_mm: Option<f64>,
    pub height_mm: Option<f64>,
    pub nozzle_mm: Option<f64>,
    pub flatness: Option<f64>,
    pub fill_rule: Option<FillRule>,
    pub upscale: Option<u32>,
    pub denoise: Option<f64>,
    pub despeckle: Option<usize>,
    pub optimize: Option<u8>,
    pub remove_background: Option<bool>,
    pub palette: Option<Vec<Rgba>>,
    pub auto: Option<bool>,
    pub json: Option<bool>,
    pub quiet: Option<bool>,
    pub report: Option<bool>,
}

/// One of the five documented application bundles.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PresetKind {
    Logo,
    Icon,
    Photo,
    Scan,
    Lineart,
}

impl PresetKind {
    /// The canonical name as used by `--preset` and in `png2svg.toml`.
    pub fn name(self) -> &'static str {
        match self {
            PresetKind::Logo => "logo",
            PresetKind::Icon => "icon",
            PresetKind::Photo => "photo",
            PresetKind::Scan => "scan",
            PresetKind::Lineart => "lineart",
        }
    }

    /// Parse a preset name (case-insensitive, `-`/`_`/space tolerant).
    pub fn from_name(s: &str) -> Option<PresetKind> {
        match s.trim().to_ascii_lowercase().as_str() {
            "logo" => Some(PresetKind::Logo),
            "icon" => Some(PresetKind::Icon),
            "photo" => Some(PresetKind::Photo),
            "scan" => Some(PresetKind::Scan),
            "lineart" | "line-art" | "line_art" => Some(PresetKind::Lineart),
            _ => None,
        }
    }

    /// All preset names, in documentation order (for `--help`/error messages).
    pub fn names() -> &'static [&'static str] {
        &["logo", "icon", "photo", "scan", "lineart"]
    }

    /// The flag bundle, exactly as documented in SETTINGS.md §1.
    pub fn bundle(self) -> Overlay {
        let mut b = Overlay::default();
        match self {
            // §1.1 logo: sharp corners, small palette, almost no noise filter.
            PresetKind::Logo => {
                b.mode = Some(Mode::Color);
                b.colors = Some(8);
                b.kmeans = Some(8);
                b.fit = Some(FitMode::Spline);
                b.corner_deg = Some(80.0);
                b.splice_deg = Some(45.0);
                b.fit_error = Some(4.0);
                b.length_threshold = Some(3.0);
                b.min_area = Some(1.0);
                b.alpha_threshold = Some(4);
            }
            // §1.2 icon: tiny palette, aggressive anti-aliasing filter.
            PresetKind::Icon => {
                b.mode = Some(Mode::Color);
                b.colors = Some(4);
                b.kmeans = Some(4);
                b.fit = Some(FitMode::Spline);
                b.corner_deg = Some(70.0);
                b.splice_deg = Some(40.0);
                b.fit_error = Some(6.0);
                b.length_threshold = Some(4.0);
                b.min_area = Some(6.0);
                b.alpha_threshold = Some(16);
            }
            // §1.3 photo: many colours, highest curve fidelity.
            PresetKind::Photo => {
                b.mode = Some(Mode::Color);
                b.colors = Some(64);
                b.kmeans = Some(16);
                b.fit = Some(FitMode::Spline);
                b.corner_deg = Some(45.0);
                b.splice_deg = Some(30.0);
                b.fit_error = Some(3.0);
                b.length_threshold = Some(2.5);
                b.min_area = Some(2.0);
                b.alpha_threshold = Some(8);
            }
            // §1.4 scan: one ink, clear threshold, polygon for small files.
            PresetKind::Scan => {
                b.mode = Some(Mode::Bw);
                b.bw_threshold = Some(140.0);
                b.fg = Some(None); // auto = mean ink
                b.alpha_threshold = Some(8);
                b.fit = Some(FitMode::Polygon);
                b.tolerance = Some(1.0);
                b.smooth = Some(1);
                b.min_area = Some(4.0);
            }
            // §1.5 lineart: faithful stroke, transparent background.
            PresetKind::Lineart => {
                b.mode = Some(Mode::Bw);
                b.bw_threshold = Some(128.0);
                b.fg = Some(None); // auto = mean ink
                b.alpha_threshold = Some(8);
                b.fit = Some(FitMode::Spline);
                b.corner_deg = Some(70.0);
                b.splice_deg = Some(30.0);
                b.fit_error = Some(2.0);
                b.length_threshold = Some(2.0);
                b.min_area = Some(2.0);
                b.background = Some(None); // none = transparent
            }
        }
        b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_bundle_matches_settings_doc() {
        let b = PresetKind::Logo.bundle();
        assert_eq!(b.mode, Some(Mode::Color));
        assert_eq!(b.colors, Some(8));
        assert_eq!(b.kmeans, Some(8));
        assert_eq!(b.fit, Some(FitMode::Spline));
        assert_eq!(b.corner_deg, Some(80.0));
        assert_eq!(b.splice_deg, Some(45.0));
        assert_eq!(b.fit_error, Some(4.0));
        assert_eq!(b.length_threshold, Some(3.0));
        assert_eq!(b.min_area, Some(1.0));
        assert_eq!(b.alpha_threshold, Some(4));
        // Fields the preset deliberately does not touch.
        assert_eq!(b.target, None);
        assert_eq!(b.precision, None);
        assert_eq!(b.scale, None);
    }

    #[test]
    fn icon_bundle_matches_settings_doc() {
        let b = PresetKind::Icon.bundle();
        assert_eq!(b.colors, Some(4));
        assert_eq!(b.kmeans, Some(4));
        assert_eq!(b.corner_deg, Some(70.0));
        assert_eq!(b.splice_deg, Some(40.0));
        assert_eq!(b.fit_error, Some(6.0));
        assert_eq!(b.length_threshold, Some(4.0));
        assert_eq!(b.min_area, Some(6.0));
        assert_eq!(b.alpha_threshold, Some(16));
    }

    #[test]
    fn photo_bundle_matches_settings_doc() {
        let b = PresetKind::Photo.bundle();
        assert_eq!(b.colors, Some(64));
        assert_eq!(b.kmeans, Some(16));
        assert_eq!(b.corner_deg, Some(45.0));
        assert_eq!(b.splice_deg, Some(30.0));
        assert_eq!(b.fit_error, Some(3.0));
        assert_eq!(b.length_threshold, Some(2.5));
        assert_eq!(b.min_area, Some(2.0));
    }

    #[test]
    fn scan_bundle_matches_settings_doc() {
        let b = PresetKind::Scan.bundle();
        assert_eq!(b.mode, Some(Mode::Bw));
        assert_eq!(b.bw_threshold, Some(140.0));
        assert_eq!(b.fg, Some(None));
        assert_eq!(b.alpha_threshold, Some(8));
        assert_eq!(b.fit, Some(FitMode::Polygon));
        assert_eq!(b.tolerance, Some(1.0));
        assert_eq!(b.smooth, Some(1));
        assert_eq!(b.min_area, Some(4.0));
        // A scan keeps its (unsigned) colours usable on screen.
        assert_eq!(b.background, None);
    }

    #[test]
    fn lineart_bundle_matches_settings_doc() {
        let b = PresetKind::Lineart.bundle();
        assert_eq!(b.mode, Some(Mode::Bw));
        assert_eq!(b.bw_threshold, Some(128.0));
        assert_eq!(b.fg, Some(None));
        assert_eq!(b.fit, Some(FitMode::Spline));
        assert_eq!(b.corner_deg, Some(70.0));
        assert_eq!(b.splice_deg, Some(30.0));
        assert_eq!(b.fit_error, Some(2.0));
        assert_eq!(b.length_threshold, Some(2.0));
        assert_eq!(b.min_area, Some(2.0));
        assert_eq!(b.background, Some(None));
    }

    #[test]
    fn from_name_accepts_documented_spellings() {
        assert_eq!(PresetKind::from_name("logo"), Some(PresetKind::Logo));
        assert_eq!(PresetKind::from_name("ICON"), Some(PresetKind::Icon));
        assert_eq!(PresetKind::from_name(" photo "), Some(PresetKind::Photo));
        assert_eq!(PresetKind::from_name("scan"), Some(PresetKind::Scan));
        assert_eq!(PresetKind::from_name("lineart"), Some(PresetKind::Lineart));
        assert_eq!(PresetKind::from_name("line-art"), Some(PresetKind::Lineart));
        assert_eq!(PresetKind::from_name("poster"), None);
        assert_eq!(PresetKind::from_name(""), None);
    }

    #[test]
    fn names_round_trip() {
        for n in PresetKind::names() {
            assert_eq!(PresetKind::from_name(n).map(|p| p.name()), Some(*n));
        }
    }
}
