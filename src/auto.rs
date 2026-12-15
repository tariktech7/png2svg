//! Settings picked from the picture itself: `--auto`, the *Auto* button.
//!
//! Two kinds of picture want opposite settings. Flat art (a logo, an icon, a
//! cartoon) has a handful of real colours: the job is to find exactly that
//! many and to keep the corners. A photo has thousands of shades: the job is a
//! small palette, a little blur and a lot of cleanup, or every bit of sensor
//! noise becomes its own island.
//!
//! The number of colours is not guessed from a histogram, because the pixels
//! along an anti-aliased edge fill a histogram with colours nobody drew. It is
//! tried: the real quantiser runs on a small sample with a growing palette, and
//! the first palette that reproduces the *flat* pixels wins.

use crate::cli::{Config, FitMode, Source};
use crate::image::{lab_distance, Image, Rgba};
use crate::quantize::{quantize, Mode, Options};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Few real colours with edges between them.
    Flat,
    Photo,
}

/// What the picture asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub kind: Kind,
    pub colors: usize,
    pub upscale: u32,
    pub denoise: f64,
}

/// Longest side of the sample the palette is tried on.
const SAMPLE: usize = 220;
/// Two neighbours closer than this (CIE76) belong to one flat area.
const FLAT: f64 = 4.0;
/// A pixel closer than this to its palette colour counts as reproduced.
const HIT: f64 = 5.0;
/// The share of flat pixels a palette has to reproduce.
const ENOUGH: f64 = 0.99;
/// The share of the picture a smaller palette may lose against the largest.
const LOST: f64 = 0.005;
/// Pictures with a smaller flat share than this were photographed or shaded.
const DRAWN: f64 = 0.55;
const PALETTES: [usize; 11] = [2, 3, 4, 5, 6, 8, 10, 12, 16, 20, 24];

/// Is this pixel only the soft edge between two colours? Then its colour lies
/// between those of the pixels on either side of it. A thin line does not: it
/// has the same colour on both sides.
fn blended(img: &Image, x: usize, y: usize) -> bool {
    let at = |dx: isize, dy: isize| {
        let x = (x as isize + dx).clamp(0, img.width as isize - 1) as usize;
        let y = (y as isize + dy).clamp(0, img.height as isize - 1) as usize;
        img.pixels[y * img.width + x]
    };
    let p = at(0, 0);
    [(1, 0), (0, 1), (1, 1), (1, -1)].iter().any(|&(dx, dy)| {
        (1..=3).any(|r| {
            let (a, b) = (at(-dx * r, -dy * r), at(dx * r, dy * r));
            let (to_a, to_b) = (lab_distance(p, a), lab_distance(p, b));
            // The path between two colours is not straight in Lab, hence the
            // quarter of slack.
            to_a.min(to_b) > FLAT / 2.0 && to_a + to_b < 1.25 * lab_distance(a, b)
        })
    })
}

/// Every `step`-th pixel, whether it lies inside a flat area of the full
/// picture, and whether its colour is a real one. Sampling, not averaging: an
/// average would invent edge colours.
fn sample(img: &Image) -> (Image, Vec<bool>, Vec<bool>) {
    let step = (img.width.max(img.height) / SAMPLE).max(1);
    let at = |x: usize, y: usize| img.pixels[y * img.width + x];
    let (w, h) = (img.width.div_ceil(step), img.height.div_ceil(step));
    let mut out = Image::blank(w, h);
    let mut flat = vec![false; w * h];
    let mut real = vec![false; w * h];
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (x * step, y * step);
            let p = at(sx, sy);
            out.pixels[y * w + x] = p;
            let near = [
                (sx.saturating_sub(1), sy),
                ((sx + 1).min(img.width - 1), sy),
                (sx, sy.saturating_sub(1)),
                (sx, (sy + 1).min(img.height - 1)),
            ];
            flat[y * w + x] = p.a >= 128
                && near.iter().all(|&(nx, ny)| {
                    let q = at(nx, ny);
                    q.a >= 128 && lab_distance(p, q) < FLAT
                });
            real[y * w + x] = p.a >= 128 && (flat[y * w + x] || !blended(img, sx, sy));
        }
    }
    (out, flat, real)
}

/// The share of the flat pixels, and of all real ones, that `colors` palette
/// entries reproduce.
fn covered(img: &Image, flat: &[bool], real: &[bool], colors: usize) -> (f64, f64) {
    let q = quantize(
        img,
        &Options {
            mode: Mode::Color,
            colors,
            despeckle: 0,
            ..Config::default().qopts(colors)
        },
    );
    let mut count = [[0usize; 2]; 2];
    for (i, (&p, &l)) in img.pixels.iter().zip(&q.labels).enumerate().filter(|(i, _)| real[*i]) {
        let c = q.palette.get(l.max(0) as usize).copied();
        let hit = l >= 0 && c.map_or(false, |c: Rgba| lab_distance(p, c) < HIT);
        for set in [true, flat[i]].iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i) {
            count[set][0] += hit as usize;
            count[set][1] += 1;
        }
    }
    let share = |[hit, all]: [usize; 2]| if all == 0 { 1.0 } else { hit as f64 / all as f64 };
    (share(count[1]), share(count[0]))
}

/// Look at the picture and decide.
pub fn plan(img: &Image) -> Plan {
    let (small, flat, real) = sample(img);
    let opaque = small.pixels.iter().filter(|p| p.a >= 128).count().max(1);
    let flat_share = flat.iter().filter(|f| **f).count() as f64 / opaque as f64;
    // A thin red line has no flat pixel at all. It still counts: a palette that
    // loses it reproduces less of the whole picture than the largest one does.
    let most = covered(&small, &flat, &real, PALETTES[PALETTES.len() - 1]);
    let colors = if flat_share < DRAWN || most.0 < ENOUGH {
        None
    } else {
        PALETTES.iter().copied().find(|&n| {
            let (inside, whole) = covered(&small, &flat, &real, n);
            inside >= ENOUGH && whole >= most.1 - LOST
        })
    };

    // A photo is worth a finer grid while that stays quick: 4 megapixels.
    let upscale = if img.width * img.height * 4 <= 4_000_000 { 2 } else { 1 };
    match colors {
        // Mostly flat and a small palette is enough: drawn, not photographed.
        // A gradient or a photo is flat almost nowhere, or needs more colours.
        Some(colors) => Plan {
            kind: Kind::Flat,
            colors,
            // Measured on the test pictures: resampling turns a hard edge into
            // a ramp, the ramp takes palette entries away from real colours and
            // rounds the corners. The plain pixels came closest every time.
            upscale: 1,
            denoise: 0.0,
        },
        None => Plan {
            kind: Kind::Photo,
            colors: 24,
            upscale,
            // JPEG blocks and grain are a few pixels wide whatever the size, and
            // on a big photo they turn every colour border into stairs. The
            // blur grows with the picture, so it stays invisible in the result.
            denoise: ((img.width.max(img.height) as f64 / 70.0).round() / 10.0).clamp(0.8, 4.0),
        },
    }
}

/// The settings for one picture. Without `--auto` that is the configuration as
/// it is; with it, the plan, under everything the user set by hand.
pub fn configure(img: &Image, cfg: &Config) -> (Config, Option<Plan>) {
    let mut out = cfg.clone();
    if !cfg.auto {
        return (out, None);
    }
    let plan = plan(img);
    plan.apply(&mut out);
    macro_rules! keep {
        ($($f:ident),* $(,)?) => {
            $(if matches!(cfg.sources.$f, Source::Cli | Source::File) {
                out.$f = cfg.$f;
            })*
        };
    }
    keep!(
        mode, fit, colors, upscale, denoise, seam_cover, simplify, kmeans, corner_deg, splice_deg,
        fit_error, length_threshold, min_area, despeckle
    );
    (out, Some(plan))
}

impl Plan {
    /// Put the plan into a configuration. Everything that is not about the
    /// look of the trace - the output, the print size, a fixed palette - stays.
    pub fn apply(&self, cfg: &mut Config) {
        cfg.mode = Mode::Color;
        cfg.fit = FitMode::Spline;
        cfg.colors = self.colors;
        cfg.upscale = self.upscale;
        cfg.denoise = self.denoise;
        cfg.seam_cover = 0.4;
        cfg.simplify = 0.2;
        match self.kind {
            Kind::Flat => {
                cfg.kmeans = 4;
                cfg.corner_deg = 55.0;
                cfg.splice_deg = 35.0;
                cfg.fit_error = 3.0;
                cfg.length_threshold = 2.5;
                cfg.min_area = 6.0;
                cfg.despeckle = 6;
            }
            Kind::Photo => {
                cfg.kmeans = 4;
                cfg.corner_deg = 55.0;
                cfg.splice_deg = 45.0;
                cfg.fit_error = 4.0;
                cfg.length_threshold = 3.0;
                cfg.min_area = 30.0;
                cfg.despeckle = 48;
            }
        }
    }

    /// Are these still the planned settings, or did somebody move a slider?
    pub fn fits(&self, cfg: &Config) -> bool {
        let look = |c: &Config| {
            (
                (c.mode, c.fit, c.colors, c.upscale, c.kmeans, c.despeckle),
                [
                    c.denoise,
                    c.seam_cover,
                    c.simplify,
                    c.corner_deg,
                    c.splice_deg,
                    c.fit_error,
                    c.length_threshold,
                    c.min_area,
                ],
            )
        };
        let mut planned = cfg.clone();
        self.apply(&mut planned);
        look(&planned) == look(cfg)
    }

    /// One line for the status bar and the terminal.
    pub fn describe(&self) -> String {
        format!(
            "{}: {} colours, traced at {}x",
            match self.kind {
                Kind::Flat => "flat artwork",
                Kind::Photo => "photo",
            },
            self.colors,
            self.upscale
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Image {
        let path = format!("{}/testdata/{}", env!("CARGO_MANIFEST_DIR"), name);
        crate::decode::decode_image(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn a_logo_gets_its_own_colours() {
        let plan = plan(&fixture("logo.png"));
        assert_eq!((plan.kind, plan.colors), (Kind::Flat, 4), "{plan:?}");
    }

    #[test]
    fn a_photo_gets_the_small_palette_and_the_blur() {
        let plan = plan(&fixture("jpeg/progressive-444.jpg"));
        assert_eq!((plan.kind, plan.colors), (Kind::Photo, 24), "{plan:?}");
        assert!(plan.denoise > 0.5);
    }

    /// Soft edges fill a histogram, but they are not colours anybody drew.
    #[test]
    fn soft_edges_do_not_count_as_colours() {
        let (w, h) = (200usize, 200usize);
        let mut img = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f64 - 100.0).powi(2) + (y as f64 - 100.0).powi(2)).sqrt();
                let t = ((62.0 - d) / 4.0).clamp(0.0, 1.0);
                let mix = |a: f64, b: f64| (a + (b - a) * t).round() as u8;
                img.pixels[y * w + x] = Rgba::new(mix(255.0, 200.0), mix(255.0, 20.0), mix(255.0, 40.0), 255);
            }
        }
        let plan = plan(&img);
        assert_eq!(plan.kind, Kind::Flat);
        assert!(plan.colors <= 3, "{plan:?}");
    }

    #[test]
    fn a_thin_line_keeps_its_colour() {
        let mut img = Image::blank(200, 200);
        img.pixels.fill(Rgba::new(255, 255, 255, 255));
        for y in 20..90 {
            for x in 20..180 {
                img.pixels[y * 200 + x] = Rgba::new(0, 0, 0, 255);
            }
        }
        for x in 0..400 {
            img.pixels[(130 + x / 200) * 200 + x % 200] = Rgba::new(220, 20, 30, 255);
        }
        let plan = plan(&img);
        assert_eq!(plan.kind, Kind::Flat);
        assert!(plan.colors >= 3, "the red line is gone: {plan:?}");
    }

    #[test]
    fn tiny_and_empty_pictures_do_not_panic() {
        for (w, h) in [(1, 1), (1, 7), (3, 2)] {
            let p = plan(&Image::blank(w, h));
            assert!((2..=256).contains(&p.colors));
        }
    }

    #[test]
    fn the_plan_leaves_the_output_alone() {
        let mut cfg = Config::default();
        cfg.palette = vec![Rgba::new(1, 2, 3, 255)];
        cfg.width_mm = Some(80.0);
        plan(&fixture("logo.png")).apply(&mut cfg);
        assert_eq!(cfg.palette.len(), 1);
        assert_eq!(cfg.width_mm, Some(80.0));
        assert_eq!(cfg.colors, 4);
    }
}
