//! Settings picked from the picture itself: `--auto`, the *Auto* button.
//!
//! Two kinds of picture want opposite settings. Flat art (a logo, an icon, a
//! cartoon) has a handful of real colours: the job is to find exactly that
//! many and to keep the corners. A photo has thousands of shades: the job is a
//! small palette, a little blur and a lot of cleanup, or every bit of sensor
//! noise becomes its own island.
//!
//! The number of colours is not guessed from a histogram, because the pixels
//! along an anti-aliased edge fill a histogram with colours nobody drew. Those
//! are left out, then a growing palette is tried, and the first one that
//! reproduces the rest wins.

use crate::cli::{Config, FitMode, Source};
use crate::edges::{self, Pixel};
use crate::image::Image;
use crate::palette::{self, seen, Entry, Seen};
use crate::quantize::{region_key, region_precision, Mode};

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

/// A pixel closer than this (squared) to its palette colour counts as
/// reproduced: a difference nobody sees without both colours side by side.
const HIT: f32 = 0.035 * 0.035;
/// The share of flat pixels a palette has to reproduce.
const ENOUGH: f64 = 0.9995;
/// The share of the picture a smaller palette may lose against the largest.
const LOST: f64 = 0.003;
/// The same for a picture full of compression noise, which is outside the even
/// areas and lands on no colour at all.
const LOST_NOISY: f64 = 0.03;
/// Pictures with a smaller flat share than this were photographed or shaded.
const DRAWN: f64 = 0.55;
/// The most pixels a photo is traced at.
pub const PHOTO_BUDGET: usize = 8_000_000;
const PALETTES: [usize; 13] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 20, 24];

/// The share of the flat pixels, and of all real ones, that a palette
/// reproduces.
fn covered(entries: &[Entry], palette: &[Seen]) -> (f64, f64) {
    let mut sum = [[0u64; 2]; 2];
    for e in entries {
        let hit = palette::closest(&e.seen, palette).1 < HIT;
        for (to, n) in sum.iter_mut().zip([e.flat, e.count]) {
            to[0] += if hit { n } else { 0 };
            to[1] += n;
        }
    }
    let share = |[hit, all]: [u64; 2]| if all == 0 { 1.0 } else { hit as f64 / all as f64 };
    (share(sum[0]), share(sum[1]))
}

/// Look at the picture and decide.
pub fn plan(img: &Image) -> Plan {
    let kinds = edges::classify(img, Config::default().alpha_threshold);
    let count = |f: fn(&Pixel) -> bool| kinds.iter().filter(|k| f(k)).count();
    let visible = count(|k| *k != Pixel::Clear).max(1);
    let flat_share = count(|k| *k == Pixel::Flat) as f64 / visible as f64;
    let precision = region_precision(8, img.width * img.height);
    let entries = palette::colours(img, &kinds, |p| region_key(p, precision));
    let tried = |n: usize| {
        let chosen: Vec<Seen> = palette::choose(&entries, n, 8).into_iter().map(seen).collect();
        covered(&entries, &chosen)
    };
    // A thin red line has no flat pixel at all. It still counts: a palette that
    // loses it reproduces less of the whole picture than the largest one does.
    let most = tried(PALETTES[PALETTES.len() - 1]);
    // A clean picture has a few exact colours and the steps of its edges.
    let noisy = entries.len() * 100 > visible;
    let lost = if noisy { LOST_NOISY } else { LOST };
    let colors = if flat_share < DRAWN || most.0 < 0.99 {
        None
    } else {
        PALETTES.iter().copied().find(|&n| {
            let (inside, whole) = tried(n);
            inside >= ENOUGH.min(most.0) && whole >= most.1 - lost
        })
        // Only the largest palette, and that not even fully: a soft glow or a
        // ramp, whose steps would show as rings. It wants gradients.
        .filter(|&n| n < PALETTES[PALETTES.len() - 1] || most.0 >= ENOUGH)
    };
    if std::env::var_os("PNG2SVG_TIMING").is_some() {
        eprintln!("  auto: flat {flat_share:.3}, reproduced {most:?}, {} shades", entries.len());
    }
    match colors {
        // Mostly flat and a small palette is enough: drawn, not photographed.
        // A gradient or a photo is flat almost nowhere, or needs more colours.
        Some(colors) => Plan { kind: Kind::Flat, colors, upscale: 1, denoise: 0.0 },
        None => Plan {
            kind: Kind::Photo,
            colors: 48,
            upscale: 1,
            // Grain, blocks and the steps of a shallow ramp grow with the
            // picture, and so does the reach that evens them out.
            denoise: ((img.width.max(img.height) as f64 / 90.0).round() / 10.0).clamp(0.8, 4.0),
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
    let mut plan = plan(img);
    plan.apply(&mut out);
    macro_rules! keep {
        ($($f:ident),* $(,)?) => {
            $(if matches!(cfg.sources.$f, Source::Cli | Source::File) {
                out.$f = cfg.$f;
            })*
        };
    }
    keep!(
        mode, fit, gradients, colors, upscale, denoise, seam_cover, kmeans, corner_deg, fit_error, min_area,
        despeckle
    );
    // What it says is what was used, also when the count was set by hand.
    plan.colors = out.colors;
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
        cfg.seam_cover = 1.2;
        cfg.gradients = true;
        match self.kind {
            Kind::Flat => {
                cfg.trace_budget = crate::pipeline::TRACE_PIXEL_BUDGET;
                cfg.kmeans = 8;
                cfg.corner_deg = 50.0;
                cfg.fit_error = 0.25;
                cfg.min_area = 4.0;
                cfg.despeckle = 4;
            }
            Kind::Photo => {
                // Soft areas gain nothing from 24 MP but time and file size:
                // 8 MP keeps a phone photo at a few seconds.
                cfg.trace_budget = PHOTO_BUDGET;
                cfg.kmeans = 8;
                cfg.corner_deg = 60.0;
                cfg.fit_error = 0.5;
                cfg.min_area = 6.0;
                cfg.despeckle = 6;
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
                    c.corner_deg,
                    c.fit_error,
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
        let kind = match self.kind {
            Kind::Flat => "flat artwork",
            Kind::Photo => "photo",
        };
        format!("{kind}, {} colours", self.colors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Rgba;

    #[test]
    fn a_soft_glow_over_a_ramp_is_no_flat_artwork() {
        // A sky from dark to light with a sun glow on it: only the largest
        // palette comes near it, and its steps would show as rings.
        assert_eq!(plan(&fixture("glow.jpg")).kind, Kind::Photo);
    }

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
        assert_eq!((plan.kind, plan.colors), (Kind::Photo, 48), "{plan:?}");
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
