//! Shared conversion pipeline: quantised labels -> SVG layers -> document.
//!
//! Both the batch converter (`png2svg file.png`) and the interactive editor
//! (`png2svg serve file.png`) go through here, so the editor's live preview
//! can never drift from what the command line would write.

use crate::cli::{Config, FitMode};
use crate::curve;
use crate::image::Rgba;
use crate::quantize::Quantized;
use crate::svg::{self, Layer, Options as SvgOptions};

/// Resample the source and rescale the pixel-based tolerances to match.
///
/// `--upscale` is a pure *quality* knob: the image is traced at N× and written
/// at the original size, so the only thing that changes is how finely the
/// boundary can be followed. That only holds if every tolerance measured in
/// pixels grows with it — otherwise raising the factor would quietly change
/// the look of the result as well, and `--upscale 2` would no longer be "the
/// same conversion, done more carefully".
///
/// Batch and editor both go through here, so they cannot drift apart.
/// Print how long a stage took, when `PNG2SVG_TIMING` is set.
///
/// A slow picture can then be measured without a profiler: one line per stage.
pub fn timing(label: &str, started: std::time::Instant) {
    if std::env::var_os("PNG2SVG_TIMING").is_some() {
        eprintln!("  {label}: {} ms", started.elapsed().as_millis());
    }
}

/// The most pixels a trace may work on.
///
/// A 4000 x 6000 photo is 24 MP and takes about a minute to trace on one core.
/// With `--upscale 2` it would be 96 MP: four times the work and four times the
/// memory, which is where the window used to die. Above this budget the picture
/// is traced smaller and the SVG keeps the same shape, only with fewer
/// coordinates in it.
pub const TRACE_PIXEL_BUDGET: usize = 24_000_000;

pub fn prepare(img: &crate::image::Image, cfg: &Config) -> (crate::image::Image, Config) {
    let mut out = img.clone();

    // Denoise first: it works in source pixels, and doing it before the
    // resample means the blur radius does not depend on the upscale factor.
    if cfg.denoise > 0.0 {
        out = crate::resample::blur(&out, cfg.denoise);
    }

    // Fit the budget before anything is doubled: a big picture must not turn
    // into four times the work just because the upscale says so.
    let (factor, shrink) = trace_plan(out.width, out.height, cfg.upscale);
    if shrink > 1.0 {
        out = crate::resample::shrink(&out, shrink);
    }
    if factor > 1 {
        out = crate::resample::upscale(&out, factor);
    }
    let c = scale_cfg_by(cfg, factor as f64 / shrink);
    (out, c)
}

/// A picture on its way to being traced: what every converter needs first.
pub struct Reduced {
    /// The settings, scaled to the size the picture is traced at.
    pub cfg: Config,
    pub q: Quantized,
    /// What `--auto` decided, when it was asked.
    pub plan: Option<crate::auto::Plan>,
    /// The settings in pixels of the picture that came in, for the report.
    pub chosen: Config,
}

/// Pick the settings, prepare the pixels, reduce the colours and drop the
/// background. The command line, `--check` and the batch window all come
/// through here, so they cannot disagree about what a setting does.
pub fn reduce(img: &crate::image::Image, cfg: &Config) -> Reduced {
    let (chosen, plan) = crate::auto::configure(img, cfg);
    let started = std::time::Instant::now();
    let (source, cfg) = prepare(img, &chosen);
    timing("prepare", started);
    let started = std::time::Instant::now();
    let mut q = crate::quantize::quantize(&source, &cfg.qopts(cfg.colors));
    timing("quantise", started);
    // "Remove the background" is a rule about the label map, not a colour:
    // every area that reaches the edge goes, so the white inside a logo stays.
    if cfg.remove_background {
        crate::quantize::clear_border_components(&mut q.labels, q.width, q.height);
    }
    Reduced { cfg, q, plan, chosen }
}

/// How to get from a picture size to a trace size: the upscale factor that
/// still fits the budget, and the shrink that has to come first when even the
/// un-upscaled picture is too big.
///
/// Split out so the rule can be checked without a 24 MP picture.
fn trace_plan(w: usize, h: usize, asked: u32) -> (u32, f64) {
    let px = (w.max(1) as f64) * (h.max(1) as f64);
    let budget = TRACE_PIXEL_BUDGET as f64;
    let shrink = if px > budget { (px / budget).sqrt() } else { 1.0 };
    // After a shrink the budget is used up, so no upscale is possible; below it
    // the asked factor is kept as long as it fits.
    let mut factor = asked.max(1) as f64;
    while factor > 1.0 && px * factor * factor > budget * shrink * shrink {
        factor -= 1.0;
    }
    (factor as u32, shrink)
}

/// The same scaling that `prepare` applies to the settings, on its own.
///
/// The editor keeps the user's values in source pixels and needs the scaled
/// copy after every slider change, but it must not resample the image again for
/// that. Splitting the two keeps the rule in one place, so `prepare` and the
/// editor can never disagree about what `--upscale 2` means.
pub fn scale_cfg(cfg: &Config, factor: u32) -> Config {
    scale_cfg_by(cfg, factor.max(1) as f64)
}

/// The same for a fractional factor: below 1 it is the shrink a picture too big
/// for the trace budget gets.
pub fn scale_cfg_by(cfg: &Config, factor: f64) -> Config {
    let mut c = cfg.clone();
    let ff = if factor > 0.0 { factor } else { 1.0 };
    if (ff - 1.0).abs() > 1e-9 {
        // The viewBox grows by f; dividing the output scale keeps the physical
        // size (and the `width`/`height` attributes) exactly where they were.
        c.scale /= ff;
        c.length_threshold *= ff;
        c.fit_error *= ff;
        // The merge test runs in trace pixels, like the fit itself.
        c.simplify *= ff;
        // `seam_cover` stays as it is: it is a width in the written document,
        // which keeps the source size whatever the trace factor is.
        c.tolerance *= ff;
        // 0 means "keep the curves", so it must stay 0 rather than scale to 0.
        if c.flatness > 0.0 {
            c.flatness *= ff;
        }
        // An area grows with the square of the linear factor. The speckle
        // limit is a pixel count, so it follows the same rule: `--despeckle 6`
        // means six pixels of the source at any trace resolution.
        c.min_area *= ff * ff;
        c.despeckle = (c.despeckle as f64 * ff * ff).round() as usize;
    }
    // Idempotent: a scaled configuration must not scale a second time.
    c.upscale = 1;
    c.denoise = 0.0;
    c
}

/// Geometry statistics for a rendered document. The editor shows these live so
/// a slider change can be judged by a number as well as by eye.
#[derive(Clone, Copy, Debug, Default)]
pub struct Geometry {
    pub rings: usize,
    pub segments: usize,
    pub mean_kink_deg: f64,
    pub worst_kink_deg: f64,
    pub self_crossings: usize,
    /// Rings left out of the statistics because they are just the canvas
    /// border (whose four intentional 90° corners would dominate everything).
    pub excluded: usize,
}

/// Trace one mask per palette entry into SVG layers, straight from a label map.
///
/// The editor edits the label map in place and renders through here, so it
/// never has to clone it.
pub fn build_layers_from(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    cfg: &Config,
) -> Vec<Layer> {
    let (labels, gradients) = gradient_labels(labels, palette, w, h, cfg);
    let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); palette.len()];
    for (i, &l) in labels.iter().enumerate() {
        if l >= 0 && (l as usize) < buckets.len() {
            buckets[l as usize].push(i as u32);
        }
    }

    let fit = cfg.fit_params();
    let started_trace = std::time::Instant::now();

    // Every colour is its own mask, so every colour is its own thread: a photo
    // has sixteen of them and the trace is the slowest step in the program.
    // The results keep palette order, so the document is the same as the one a
    // single thread produces.
    let mut slots: Vec<Option<Layer>> = (0..palette.len()).map(|_| None).collect();
    let threads = crate::parallel::threads().min(palette.len().max(1));
    let band = (palette.len() + threads - 1) / threads.max(1);
    std::thread::scope(|scope| {
        for (band_index, part) in slots.chunks_mut(band.max(1)).enumerate() {
            let buckets = &buckets;
            let gradients = &gradients;
            let fit = &fit;
            let cfg = cfg;
            scope.spawn(move || {
                for (k, slot) in part.iter_mut().enumerate() {
                    let pi = band_index * band + k;
                    if buckets[pi].is_empty() {
                        continue;
                    }
                    let mut mask = vec![false; w * h];
                    for &i in &buckets[pi] {
                        mask[i as usize] = true;
                    }
                    let rings: Vec<svg::Ring> = match cfg.fit {
                        FitMode::Spline => {
                            crate::trace::trace_mask_spline(&mask, w, h, fit, cfg.min_area)
                                .into_iter()
                                .map(svg::Ring::Cubic)
                                .collect()
                        }
                        FitMode::Polygon => {
                            crate::trace::trace_mask(&mask, w, h, cfg.tolerance, cfg.smooth, cfg.min_area)
                                .into_iter()
                                .map(svg::Ring::Polygon)
                                .collect()
                        }
                    };
                    if rings.is_empty() {
                        continue;
                    }
                    *slot = Some(Layer {
                        color: palette[pi],
                        gradient: gradients.get(&pi).cloned(),
                        rings,
                    });
                }
            });
        }
    });
    let mut layers: Vec<Layer> = slots.into_iter().flatten().collect();
    timing("trace", started_trace);
    let started = std::time::Instant::now();
    simplify_layers(&mut layers, cfg.simplify);
    timing("simplify", started);
    layers
}

/// The label map to trace, and the gradient for each band the ramp fold
/// created.
///
/// An unmodified map is borrowed, not copied: the fold only exists when the
/// user asked for gradients and the picture actually has ramps.
fn gradient_labels<'a>(
    labels: &'a [i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    cfg: &Config,
) -> (
    std::borrow::Cow<'a, [i32]>,
    std::collections::HashMap<usize, crate::gradient::Gradient>,
) {
    if !cfg.gradients {
        return (
            std::borrow::Cow::Borrowed(labels),
            std::collections::HashMap::new(),
        );
    }
    let (folded, gradients) = crate::gradient::fold(labels, palette, w, h);
    (std::borrow::Cow::Owned(folded), gradients)
}

/// Ring and segment counts for the report: `(rings, segments)` where a segment
/// is a vertex in polygon mode and a cubic curve in spline mode.
pub fn geometry_counts(layers: &[Layer]) -> (usize, usize) {
    let mut rings = 0usize;
    let mut segments = 0usize;
    for l in layers {
        for r in &l.rings {
            rings += 1;
            match r {
                svg::Ring::Polygon(p) => segments += p.len(),
                svg::Ring::Cubic(c) => segments += c.len(),
            }
        }
    }
    (rings, segments)
}

/// Bounding box of a ring, as `(minx, miny, maxx, maxy)`.
fn ring_bbox(r: &svg::Ring) -> (f64, f64, f64, f64) {
    let mut bb = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut visit = |x: f64, y: f64| {
        bb.0 = bb.0.min(x);
        bb.1 = bb.1.min(y);
        bb.2 = bb.2.max(x);
        bb.3 = bb.3.max(y);
    };
    match r {
        svg::Ring::Polygon(p) => {
            for q in p {
                visit(q.0, q.1);
            }
        }
        svg::Ring::Cubic(c) => {
            for k in c {
                for q in k {
                    visit(q.x, q.y);
                }
            }
        }
    }
    bb
}

/// True when a ring is just the canvas border. The background layer of an
/// opaque image is always a full-canvas rectangle with 90° corners; counting it
/// would drown out every other measurement with intentional corners.
pub fn is_canvas_border(r: &svg::Ring, w: usize, h: usize) -> bool {
    let (x0, y0, x1, y1) = ring_bbox(r);
    x0 <= 0.5 && y0 <= 0.5 && x1 >= w as f64 - 0.5 && y1 >= h as f64 - 0.5
}

/// Measure a rendered document.
///
/// `kink` is the direction change per pixel of arc length, sampled uniformly.
/// The mean says how smooth the outline is overall; the worst single kink is
/// what the eye sees as a facet, because a polygon turns by its whole corner
/// angle inside one pixel step. `self-crossings` counts places where a fitted
/// ring loops through itself, the artifact the handle-retraction pass exists to
/// prevent.
/// Rings with more curves than this skip the self-crossing test.
///
/// That test compares every sampled segment of a ring with every other one, so
/// its cost grows with the square of the ring size. One background ring of a
/// photo has thousands of curves and took forty seconds on its own, while the
/// artifact it looks for - a fitted loop - appears on short rings.
const MAX_CROSSING_CURVES: usize = 128;

pub fn analyse(layers: &[Layer], w: usize, h: usize) -> Geometry {
    let (rings, segments) = geometry_counts(layers);
    let mut g = Geometry {
        rings,
        segments,
        ..Default::default()
    };

    // One record per ring, measured in parallel and folded back in document
    // order, so the numbers stay exactly what a single thread would add up.
    // A photo has a hundred thousand rings and the walk over every curve took
    // minutes on one core.
    let all: Vec<&svg::Ring> = layers.iter().flat_map(|l| l.rings.iter()).collect();
    // `(mean kink, worst kink, self crossings, excluded)`
    let mut records = vec![(0.0f64, 0.0f64, 0usize, true); all.len()];
    let threads = crate::parallel::threads().min(all.len().max(1));
    let band = (all.len() + threads - 1) / threads.max(1);
    let all_ref = &all;
    std::thread::scope(|scope| {
        for (band_index, part) in records.chunks_mut(band.max(1)).enumerate() {
            scope.spawn(move || {
                for (k, rec) in part.iter_mut().enumerate() {
                    let r = all_ref[band_index * band + k];
                    if is_canvas_border(r, w, h) {
                        continue;
                    }
                    *rec = match r {
                        svg::Ring::Cubic(c) => {
                            let (mean, max) = curve::cubic_kink(c, 1.0);
                            let crossings = if c.len() <= MAX_CROSSING_CURVES {
                                curve::count_self_intersections(c, 4)
                            } else {
                                0
                            };
                            (mean, max, crossings, false)
                        }
                        svg::Ring::Polygon(p) => {
                            let pts: Vec<curve::Pt> =
                                p.iter().map(|&q| curve::Pt::from(q)).collect();
                            let (mean, max) = curve::polyline_kink(&pts, 1.0);
                            (mean, max, 0, false)
                        }
                    };
                }
            });
        }
    });

    let mut mean_sum = 0.0f64;
    let mut mean_n = 0usize;
    for (mean, worst, crossings, excluded) in records {
        if excluded {
            g.excluded += 1;
            continue;
        }
        mean_sum += mean;
        mean_n += 1;
        g.worst_kink_deg = g.worst_kink_deg.max(worst);
        g.self_crossings += crossings;
    }
    g.mean_kink_deg = if mean_n > 0 {
        mean_sum / mean_n as f64
    } else {
        0.0
    };
    g
}

/// Render the whole document and return it together with its layers.
pub fn render(q: &Quantized, cfg: &Config, title: Option<&str>) -> (String, Vec<Layer>) {
    render_from(&q.labels, &q.palette, q.width, q.height, cfg, title)
}

/// As [`render`], but straight from a label map.
pub fn render_from(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    cfg: &Config,
    title: Option<&str>,
) -> (String, Vec<Layer>) {
    let layers = build_layers_from(labels, palette, w, h, cfg);
    let started = std::time::Instant::now();
    let document = svg::render(&layers, &svg_options(cfg, w, h), title);
    timing("svg", started);
    (document, layers)
}

/// The SVG writer options for a configuration. One place, so the cached and the
/// uncached path cannot drift apart.
fn svg_options(cfg: &Config, w: usize, h: usize) -> SvgOptions {
    SvgOptions {
        width: w,
        height: h,
        precision: cfg.precision,
        include_size: cfg.include_size,
        scale: cfg.scale,
        background: cfg.background,
        optimize: cfg.optimize,
        stroke: cfg.seam_cover,
    }
}

/// Drop curves a single one can replace, within `cfg.simplify`.
///
/// Both layer builders go through here, so the cached path and the plain one
/// produce the same chain. Polygon rings are left alone: their simplification
/// is `--tolerance`, and a Douglas-Peucker pass over a closed polygon is a
/// different job.
pub fn simplify_layers(layers: &mut [Layer], tolerance: f64) {
    if tolerance <= 0.0 {
        return;
    }
    for layer in layers.iter_mut() {
        for ring in layer.rings.iter_mut() {
            if let svg::Ring::Cubic(chain) = ring {
                *chain = crate::curve::simplify_chain(chain, tolerance);
            }
        }
    }
}

/// The staircase outlines of a label map, kept between renders.
///
/// `trace_rings` walks the whole image once per colour, and that is why a drag
/// on a slider used to stutter: every frame paid colours × pixels again. The
/// outlines do not depend on the curve settings at all, so they are cached, and
/// a re-render only fits them again — a cost that follows the outline length,
/// not the picture.
#[derive(Default)]
pub struct RingCache {
    /// `(label-map version, palette length, gradients)`. The version comes from
    /// the editor and moves whenever the label map is rebuilt; the flag is
    /// there because folding a ramp changes the map the outlines come from.
    key: Option<(u64, usize, bool)>,
    rings: Vec<(usize, Vec<Vec<crate::trace::Point>>)>,
    scans: usize,
}

impl RingCache {
    /// How many full mask scans this cache has paid for. A re-render that only
    /// changes the curves must not add any; the tests read this.
    #[allow(dead_code)]
    pub fn scans(&self) -> usize {
        self.scans
    }

    /// Forget the outlines, e.g. when the picture is replaced.
    pub fn clear(&mut self) {
        self.key = None;
        self.rings.clear();
    }
}

/// As [`build_layers_from`], but the outlines are kept in `cache`.
///
/// `version` identifies the label map: pass a value that changes whenever the
/// labels change (the editor's `version`), and keep it the same while only the
/// curve settings move.
pub fn build_layers_cached(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    cfg: &Config,
    version: u64,
    cache: &mut RingCache,
) -> Vec<Layer> {
    let started = std::time::Instant::now();
    let key = (version, palette.len(), cfg.gradients);
    let (labels, gradients) = gradient_labels(labels, palette, w, h, cfg);
    if cache.key != Some(key) {
        cache.clear();
        cache.scans = 0;
        let mut buckets: Vec<Vec<u32>> = vec![Vec::new(); palette.len()];
        for (i, &l) in labels.iter().enumerate() {
            if l >= 0 && (l as usize) < buckets.len() {
                buckets[l as usize].push(i as u32);
            }
        }
        // One colour per thread, in palette order, so a photo does not walk
        // sixteen full pictures one after the other on a single core.
        let threads = crate::parallel::threads().min(buckets.len().max(1));
        let band = (buckets.len() + threads - 1) / threads.max(1);
        let mut slots: Vec<Option<(usize, Vec<Vec<crate::trace::Point>>)>> =
            (0..buckets.len()).map(|_| None).collect();
        cache.scans = buckets.iter().filter(|b| !b.is_empty()).count();
        std::thread::scope(|scope| {
            for (band_index, part) in slots.chunks_mut(band.max(1)).enumerate() {
                let buckets = &buckets;
                scope.spawn(move || {
                    for (k, slot) in part.iter_mut().enumerate() {
                        let pi = band_index * band + k;
                        let pixels = &buckets[pi];
                        if pixels.is_empty() {
                            continue;
                        }
                        let mut mask = vec![false; w * h];
                        for &i in pixels {
                            mask[i as usize] = true;
                        }
                        // No `min_area` here: it is a slider, so the filter runs
                        // on every render - over the rings, not over the picture.
                        let rings = crate::trace::trace_rings(&mask, w, h, 0.0);
                        if !rings.is_empty() {
                            *slot = Some((pi, rings));
                        }
                    }
                });
            }
        });
        cache.rings = slots.into_iter().flatten().collect();
        cache.key = Some(key);
    }

    let fit = cfg.fit_params();
    // Fitting is per colour too, so it goes out to the cores in the same way.
    let threads = crate::parallel::threads().min(cache.rings.len().max(1));
    let band = (cache.rings.len() + threads - 1) / threads.max(1);
    let mut slots: Vec<Option<Layer>> = (0..cache.rings.len()).map(|_| None).collect();
    let cached = &cache.rings;
    std::thread::scope(|scope| {
        for (band_index, part) in slots.chunks_mut(band.max(1)).enumerate() {
            let fit = &fit;
            let gradients = &gradients;
            scope.spawn(move || {
                for (k, slot) in part.iter_mut().enumerate() {
                    let (pi, rings) = &cached[band_index * band + k];
                    let kept: Vec<Vec<crate::trace::Point>> = rings
                        .iter()
                        .filter(|r| crate::trace::keep_ring(r, cfg.min_area))
                        .cloned()
                        .collect();
                    if kept.is_empty() {
                        continue;
                    }
                    let out: Vec<svg::Ring> = match cfg.fit {
                        FitMode::Spline => crate::trace::fit_rings_spline(kept, fit)
                            .into_iter()
                            .map(svg::Ring::Cubic)
                            .collect(),
                        FitMode::Polygon => {
                            crate::trace::polygonize_rings(kept, cfg.tolerance, cfg.smooth)
                                .into_iter()
                                .map(svg::Ring::Polygon)
                                .collect()
                        }
                    };
                    if out.is_empty() {
                        continue;
                    }
                    *slot = Some(Layer {
                        color: palette[*pi],
                        gradient: gradients.get(pi).cloned(),
                        rings: out,
                    });
                }
            });
        }
    });
    let mut layers: Vec<Layer> = slots.into_iter().flatten().collect();
    simplify_layers(&mut layers, cfg.simplify);
    timing("layers", started);
    layers
}

/// As [`render_from`], with the outlines kept in `cache`.
pub fn render_from_cached(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    cfg: &Config,
    title: Option<&str>,
    version: u64,
    cache: &mut RingCache,
) -> (String, Vec<Layer>) {
    let layers = build_layers_cached(labels, palette, w, h, cfg, version, cache);
    (svg::render(&layers, &svg_options(cfg, w, h), title), layers)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{Image, Rgba};
    use crate::quantize::{self, Mode, Options as QOptions};
    use crate::trace::Point;

    /// Not a test: a measurement, so the speed claim can be checked.
    ///
    /// `cargo test --release -- --ignored drag_speed --nocapture`
    #[test]
    #[ignore]
    fn drag_speed() {
        let (w, h) = (900usize, 900usize);
        let mut labels = vec![0i32; w * h];
        for y in 0..h {
            for x in 0..w {
                labels[y * w + x] = (((x / 30) * 7 + (y / 30) * 3) % 24) as i32;
            }
        }
        let palette: Vec<Rgba> = (0..24)
            .map(|i| Rgba {
                r: (i * 10) as u8,
                g: (255 - i * 9) as u8,
                b: (i * 5) as u8,
                a: 255,
            })
            .collect();
        let cfg = Config::default();
        let mut cache = RingCache::default();

        let t = std::time::Instant::now();
        let _ = render_from(&labels, &palette, w, h, &cfg, None);
        let cold = t.elapsed();

        let t = std::time::Instant::now();
        let _ = render_from_cached(&labels, &palette, w, h, &cfg, None, 3, &mut cache);
        let first = t.elapsed();

        let mut cfg2 = cfg.clone();
        cfg2.corner_deg = 75.0;
        let t = std::time::Instant::now();
        let _ = render_from_cached(&labels, &palette, w, h, &cfg2, None, 3, &mut cache);
        let warm = t.elapsed();

        eprintln!(
            "900x900, 24 colours: cold {} ms, first cached render {} ms, slider drag {} ms",
            cold.as_millis(),
            first.as_millis(),
            warm.as_millis()
        );
    }

    /// A small picture with three flat areas, for the cache tests.
    fn cached_fixture() -> (Vec<i32>, Vec<Rgba>, usize, usize) {
        let (w, h) = (120usize, 120usize);
        let mut labels = vec![0i32; w * h];
        for y in 20..100 {
            for x in 20..100 {
                labels[y * w + x] = 1;
            }
        }
        for y in 40..80 {
            for x in 40..80 {
                labels[y * w + x] = 2;
            }
        }
        let palette = vec![
            Rgba { r: 255, g: 255, b: 255, a: 255 },
            Rgba { r: 0, g: 0, b: 0, a: 255 },
            Rgba { r: 255, g: 0, b: 0, a: 255 },
        ];
        (labels, palette, w, h)
    }

    /// The cache must not change a byte of the output, and moving a curve
    /// setting must not walk the picture again.
    #[test]
    fn the_ring_cache_matches_a_cold_render_and_skips_the_scan() {
        let (labels, palette, w, h) = cached_fixture();
        let mut cfg = Config::default();

        let cold = render_from(&labels, &palette, w, h, &cfg, None);
        let mut cache = RingCache::default();
        let warm = render_from_cached(&labels, &palette, w, h, &cfg, None, 7, &mut cache);
        assert_eq!(cold.0, warm.0, "the cache must not change the SVG");
        assert_eq!(cache.scans(), 3, "one scan per colour");

        cfg.corner_deg = 90.0;
        cfg.fit_error = 5.0;
        let again = render_from_cached(&labels, &palette, w, h, &cfg, None, 7, &mut cache);
        assert_eq!(cache.scans(), 3, "a curve change must not rescan the picture");
        let cold2 = render_from(&labels, &palette, w, h, &cfg, None);
        assert_eq!(cold2.0, again.0, "and it must still equal a cold render");

        // A new label map has to rescan; the counter starts over.
        let replaced = render_from_cached(&labels, &palette, w, h, &cfg, None, 8, &mut cache);
        assert_eq!(cache.scans(), 3);
        assert_eq!(replaced.0, again.0);
    }

    /// Polygon mode and the minimum-area filter go through the same cache, and
    /// must still produce exactly what a cold render produces.
    #[test]
    fn the_ring_cache_matches_a_cold_polygon_render() {
        let (labels, palette, w, h) = cached_fixture();
        let mut cfg = Config::default();
        cfg.fit = FitMode::Polygon;
        cfg.tolerance = 1.5;
        cfg.smooth = 1;
        cfg.min_area = 4.0;

        let mut cache = RingCache::default();
        let warm = render_from_cached(&labels, &palette, w, h, &cfg, None, 11, &mut cache);
        assert_eq!(render_from(&labels, &palette, w, h, &cfg, None).0, warm.0);

        // A bigger minimum area drops rings; that filter runs per render.
        cfg.min_area = 40.0;
        let filtered = render_from_cached(&labels, &palette, w, h, &cfg, None, 11, &mut cache);
        assert_eq!(render_from(&labels, &palette, w, h, &cfg, None).0, filtered.0);
        assert_eq!(cache.scans(), 3, "the filter is not a rescan");
    }

    /// `--simplify` must spend fewer curves on the same outline, and a value of
    /// 0 must change nothing at all.
    #[test]
    fn simplify_needs_fewer_curves_for_the_same_blob() {
        let (w, h) = (90usize, 90usize);
        let mut labels = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 - 45.0;
                let dy = y as f64 - 45.0;
                if dx * dx + dy * dy <= 35.0 * 35.0 {
                    labels[y * w + x] = 0;
                }
            }
        }
        let palette = vec![Rgba::new(10, 20, 30, 255)];
        let mut cfg = Config::default();
        cfg.fit_error = 0.6; // tight: a disc becomes many short curves
        let plain = build_layers_from(&labels, &palette, w, h, &cfg);
        let (_, before) = geometry_counts(&plain);
        assert!(before > 4, "the fixture needs several curves: {before}");

        cfg.simplify = 0.5;
        let merged = build_layers_from(&labels, &palette, w, h, &cfg);
        let (rings, after) = geometry_counts(&merged);
        assert_eq!(rings, 1, "the disc is still one ring with no hole");
        assert!(after < before, "{before} curves stayed {after}");

        // A zero tolerance is the old behaviour, byte for byte.
        cfg.simplify = 0.0;
        let again = build_layers_from(&labels, &palette, w, h, &cfg);
        assert_eq!(geometry_counts(&again), (1, before));
    }

    /// Colour reduction that keeps exact colours (small palettes, no k-means
    /// drift), so a synthetic image's regions survive conversion untouched.
    fn qopts() -> QOptions {
        QOptions {
            mode: Mode::Color,
            colors: 8,
            alpha_threshold: 8,
            bw_threshold: 128.0,
            fg: None,
            kmeans_iterations: 0,
            ..QOptions::default()
        }
    }

    /// Polygon backend with tolerance 0: the traced rings stay the exact
    /// pixel-lattice outlines, so geometry assertions are exact.
    fn cfg_polygon() -> Config {
        Config {
            fit: FitMode::Polygon,
            tolerance: 0.0,
            smooth: 0,
            ..Config::default()
        }
    }

    #[test]
    fn scaling_the_settings_matches_what_prepare_does() {
        let cfg = Config {
            upscale: 2,
            denoise: 0.5,
            min_area: 4.0,
            despeckle: 3,
            fit_error: 2.0,
            ..Config::default()
        };
        let scaled = scale_cfg(&cfg, 2);
        assert_eq!(scaled.upscale, 1, "a scaled copy must not scale again");
        assert_eq!(scaled.denoise, 0.0);
        assert_eq!(scaled.min_area, 16.0, "an area grows with the square");
        assert_eq!(scaled.despeckle, 12, "a pixel count grows with the square");
        assert_eq!(scaled.fit_error, 4.0);
        // The user's own settings stay untouched, so the next slider change
        // starts from them and not from an already scaled copy.
        assert_eq!(cfg.min_area, 4.0);
        assert_eq!(cfg.upscale, 2);

        let image = img(4, 4, |_, _| Rgba::new(0, 0, 0, 255));
        let (_, from_prepare) = prepare(&image, &cfg);
        assert_eq!(from_prepare.min_area, scaled.min_area);
        assert_eq!(from_prepare.despeckle, scaled.despeckle);
        assert_eq!(from_prepare.fit_error, scaled.fit_error);
    }

    fn img(w: usize, h: usize, paint: impl Fn(usize, usize) -> Rgba) -> Image {
        let mut image = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                image.set(x, y, paint(x, y));
            }
        }
        image
    }

    /// Image -> labels -> SVG, the whole conversion path.
    fn convert(image: &Image, cfg: &Config) -> (String, Vec<Layer>) {
        let q = quantize::quantize(image, &qopts());
        render(&q, cfg, None)
    }

    fn layer_of<'a>(layers: &'a [Layer], color: Rgba) -> Option<&'a Layer> {
        layers.iter().find(|l| l.color == color)
    }

    fn fill_count(svg: &str) -> usize {
        svg.matches("fill=\"").count()
    }

    fn poly_points(ring: &svg::Ring) -> &[Point] {
        match ring {
            svg::Ring::Polygon(p) => p,
            svg::Ring::Cubic(_) => panic!("expected a polygon ring"),
        }
    }

    /// The tracer's own duplicate rule (same length, every point of a rotation
    /// within 0.5 px): end behaviour proof that no contour is emitted twice.
    fn coincide(a: &[Point], b: &[Point]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        (0..b.len()).any(|start| {
            a.iter().enumerate().all(|(i, &(x1, y1))| {
                let (x2, y2) = b[(start + i) % b.len()];
                (x1 - x2).abs() <= 0.5 && (y1 - y2).abs() <= 0.5
            })
        })
    }

    fn assert_unique_rings(layer: &Layer) {
        for (i, r1) in layer.rings.iter().enumerate() {
            for (j, r2) in layer.rings.iter().enumerate().skip(i + 1) {
                assert!(
                    !coincide(poly_points(r1), poly_points(r2)),
                    "rings {} and {} of layer {} are duplicates",
                    i,
                    j,
                    layer.color.to_hex()
                );
            }
        }
    }

    /// §7 end behaviour: salt-and-pepper specks must not survive as islands.
    /// The rendered document must contain exactly one fill — the solid field —
    /// no matter how many stray pixels the source has.
    #[test]
    fn end_to_end_specks_do_not_survive_as_islands() {
        let (w, h) = (40usize, 40usize);
        let speck = Rgba::new(240, 10, 10, 255);
        let image = img(w, h, |x, y| {
            if [(5, 5), (20, 12), (33, 30), (10, 35), (37, 7)].contains(&(x, y)) {
                speck
            } else {
                Rgba::new(50, 100, 150, 255)
            }
        });
        // Default settings, default (spline) backend: the real end-to-end path.
        let (svg, layers) = convert(&image, &Config::default());
        assert_eq!(
            layers.len(),
            1,
            "isolated specks must not survive as islands: {:?}",
            layers.iter().map(|l| l.color.to_hex()).collect::<Vec<_>>()
        );
        assert_eq!(fill_count(&svg), 1, "exactly one fill expected:\n{}", svg);
        assert!(svg.contains("#326496"), "the field colour must survive:\n{}", svg);
    }

    /// §5 end behaviour: an isolated soft-alpha pixel must collapse into the
    /// surrounding region instead of becoming its own colour and path.
    #[test]
    fn end_to_end_soft_alpha_pixel_collapses_into_its_region() {
        let image = img(20, 20, |x, y| {
            if (x, y) == (10, 10) {
                Rgba::new(0, 0, 0, 128) // half-transparent speck inside the field
            } else {
                Rgba::new(200, 30, 30, 255)
            }
        });
        let (svg, layers) = convert(&image, &Config::default());
        assert_eq!(layers.len(), 1, "soft pixel must join the field: {:?}", layers.len());
        assert_eq!(fill_count(&svg), 1);
    }

    /// §3 end behaviour: a 1-px line survives a `min_area` far above its own
    /// area, and survives it with its raster geometry intact (1 px wide, full
    /// length) — the elongated rescue in `keep_ring`, end to end.
    #[test]
    fn end_to_end_one_pixel_line_survives_above_min_area() {
        let line = Rgba::new(10, 10, 10, 255);
        let (w, h) = (34usize, 7usize);
        let mut cfg = cfg_polygon();
        cfg.min_area = 40.0; // the line's area is 30, its perimeter 62

        let image = img(w, h, |x, y| if y == 3 && (2..32).contains(&x) { line } else { Rgba::new(240, 240, 240, 255) });
        let (_svg, layers) = convert(&image, &cfg);

        let black = layer_of(&layers, line).expect("1-px line must survive min_area 40");
        assert_eq!(black.rings.len(), 1, "one staircase contour");
        assert_unique_rings(black);
        let bb = ring_bbox(&black.rings[0]);
        assert!((bb.0 - 2.0).abs() < 1e-9 && (bb.2 - 32.0).abs() < 1e-9, "x span {:?}", bb);
        assert!((bb.1 - 3.0).abs() < 1e-9 && (bb.3 - 4.0).abs() < 1e-9, "1 px tall: {:?}", bb);

        // Control: a 2x2 blob has the same failure mode as a speck (its
        // perimeter cannot clear min_area) and must not produce a layer.
        let blob = img(w, h, |x, y| {
            if (20..22).contains(&x) && (4..6).contains(&y) {
                line
            } else {
                Rgba::new(240, 240, 240, 255)
            }
        });
        let (_svg, layers) = convert(&blob, &cfg);
        assert!(
            layer_of(&layers, line).is_none(),
            "2x2 blob must be dropped under min_area 40"
        );
    }

    /// §9 end behaviour: several shapes of one colour — including one with a
    /// hole — must render as exactly one ring per contour.  No contour may be
    /// emitted twice, on any layer.
    #[test]
    fn end_to_end_shapes_keep_holes_without_doubling_rings() {
        let blue = Rgba::new(20, 60, 200, 255);
        let (w, h) = (60usize, 60usize);
        let image = img(w, h, |x, y| {
            let square_a = (4..12).contains(&x) && (4..12).contains(&y);
            let square_b = (20..28).contains(&x) && (4..12).contains(&y);
            let ring_outer = (4..20).contains(&x) && (20..36).contains(&y);
            let ring_hole = (8..16).contains(&x) && (24..32).contains(&y);
            if square_a || square_b || (ring_outer && !ring_hole) {
                blue
            } else {
                Rgba::new(240, 240, 240, 255)
            }
        });
        let (svg, layers) = convert(&image, &cfg_polygon());

        let blue_layer = layer_of(&layers, blue).expect("blue layer must exist");
        // two squares + annulus outer + annulus hole = exactly four contours.
        assert_eq!(blue_layer.rings.len(), 4, "blue contours: {}", blue_layer.rings.len());
        assert_unique_rings(blue_layer);

        // The background keeps its own canvas border plus one hole per blue
        // footprint, plus the island inside the annulus hole (a separate
        // connected component of the background mask) — and none of them
        // doubled either.
        let bg = layer_of(&layers, Rgba::new(240, 240, 240, 255)).expect("background layer");
        assert_eq!(bg.rings.len(), 5, "background contours: {}", bg.rings.len());
        assert_unique_rings(bg);

        // The document itself carries both colours and nothing else.
        assert_eq!(fill_count(&svg), 2);
        assert!(svg.contains("#143cc8") && svg.contains("#f0f0f0"));
    }

    /// §9 cross-region measurement, pinned: exact coincidences between
    /// different-coloured regions *do* occur — 27 pairs across the fixture
    /// set, every one of them the hole boundary of one colour exactly
    /// matching the island boundary of the colour inside that hole.  Both
    /// rings are semantically required: drop the hole ring and the ring shape
    /// fills its hole; drop the island ring and the island disappears.  That
    /// is why `dedupe_rings` deliberately stays intra-region.
    #[test]
    fn cross_region_coincidences_are_required_not_redundant() {
        let blue = Rgba::new(20, 60, 200, 255);
        let white = Rgba::new(240, 240, 240, 255);
        let (w, h) = (24usize, 24usize);
        let image = img(w, h, |x, y| {
            let in_ring = (2..22).contains(&x) && (2..22).contains(&y)
                && !((5..19).contains(&x) && (5..19).contains(&y));
            if in_ring {
                blue
            } else {
                white
            }
        });
        let (svg, layers) = convert(&image, &cfg_polygon());

        let blue_layer = layer_of(&layers, blue).expect("blue layer");
        let white_layer = layer_of(&layers, white).expect("background layer");
        assert_eq!(blue_layer.rings.len(), 2, "donut: outer + hole contour");
        assert_eq!(
            white_layer.rings.len(),
            3,
            "background: canvas + annulus footprint + island"
        );

        let hole = blue_layer
            .rings
            .iter()
            .find(|r| !is_canvas_border(r, w, h))
            .expect("hole ring");
        let island = white_layer
            .rings
            .iter()
            .find(|r| !is_canvas_border(r, w, h))
            .expect("island ring");
        // The two contours are exactly coincident across the region boundary...
        assert!(
            coincide(poly_points(hole), poly_points(island)),
            "expected an exact cross-region coincidence (hole vs island)"
        );
        // ...and each colour still carries its own closed boundary, because
        // evenodd needs every hole/island obligation on its own path.
        assert!(svg.contains("#143cc8"), "blue keeps its path");
        assert!(svg.contains("#f0f0f0"), "background keeps its path");
        assert_eq!(svg.matches('M').count(), 5, "five subpaths in total");
    }

    #[test]
    fn prepare_without_quality_flags_changes_nothing() {
        let image = img(6, 4, |x, _| Rgba::new(x as u8 * 10, 0, 0, 255));
        let cfg = Config::default();
        let (out, c) = prepare(&image, &cfg);
        assert_eq!((out.width, out.height), (6, 4));
        assert_eq!(out.pixels, image.pixels);
        assert_eq!(c.scale, cfg.scale);
        assert_eq!(c.min_area, cfg.min_area);
    }

    #[test]
    fn prepare_upscales_the_trace_but_keeps_the_output_size() {
        let image = img(6, 4, |x, _| Rgba::new(x as u8 * 10, 0, 0, 255));
        let mut cfg = Config::default();
        cfg.upscale = 3;
        cfg.min_area = 4.0;
        cfg.length_threshold = 5.0;
        cfg.fit_error = 7.0;
        let (out, c) = prepare(&image, &cfg);

        assert_eq!((out.width, out.height), (18, 12), "traced at 3x");
        // viewBox grows by 3, scale shrinks by 3: the written size is unchanged.
        assert!((c.scale - 1.0 / 3.0).abs() < 1e-12);
        assert_eq!(c.length_threshold, 15.0);
        assert_eq!(c.fit_error, 21.0);
        assert_eq!(c.min_area, 36.0, "area grows with the square");
        assert_eq!(c.upscale, 1, "prepare must be idempotent");
    }

    #[test]
    fn prepare_denoise_does_not_blur_twice() {
        let image = img(8, 8, |x, y| Rgba::new((x * 20) as u8, (y * 20) as u8, 0, 255));
        let mut cfg = Config::default();
        cfg.denoise = 2.0;
        let (once, c) = prepare(&image, &cfg);
        let (twice, _) = prepare(&once, &c);
        assert_eq!(once.pixels, twice.pixels, "second prepare must be a no-op");
    }
}
