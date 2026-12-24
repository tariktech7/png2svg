//! Shared conversion pipeline: quantised labels -> SVG layers -> document.
//!
//! The command line, the batch window and the editor all go through here, so
//! what the editor shows can never drift from what the command line writes.

use std::sync::Arc;

use crate::art::{Art, Make};
use crate::editor::Origin;
use crate::cli::{Config, FitMode};
use crate::curve;
use crate::image::{Image, Rgba};
use crate::outline::{self, Graph};
use crate::quantize::Quantized;
use crate::svg::{self, Layer, Ring};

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

pub fn prepare(img: &Image, cfg: &Config) -> (Image, Config) {
    // Fit the budget before anything is doubled: a big picture must not turn
    // into four times the work just because the upscale says so.
    let (factor, shrink) = trace_plan(img.width, img.height, cfg.upscale, cfg.trace_budget);
    let mut out = if shrink > 1.0 {
        // Smaller first, then smooth with the reach in the smaller pixels: the
        // same blur for a fraction of the work.
        let small = crate::resample::shrink(img, shrink);
        match cfg.denoise / shrink {
            r if r > 0.0 => crate::resample::smooth(&small, r),
            _ => small,
        }
    } else if cfg.denoise > 0.0 {
        // Smooth before the upscale, so the reach does not depend on it.
        crate::resample::smooth(img, cfg.denoise)
    } else {
        img.clone()
    };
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
    /// The pixels the colours were reduced from. The borders are measured in
    /// them.
    pub source: Image,
    /// What `--auto` decided, when it was asked.
    pub plan: Option<crate::auto::Plan>,
    /// The settings in pixels of the picture that came in, for the report.
    pub chosen: Config,
}

/// Pick the settings, prepare the pixels, reduce the colours and drop the
/// background. The command line, `--check` and the batch window all come
/// through here, so they cannot disagree about what a setting does.
pub fn reduce(img: &Image, cfg: &Config) -> Reduced {
    let started = std::time::Instant::now();
    let (chosen, plan) = crate::auto::configure(img, cfg);
    timing("auto", started);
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
    Reduced { cfg, q, source, plan, chosen }
}

/// How to get from a picture size to a trace size: the upscale factor that
/// still fits the budget, and the shrink that has to come first when even the
/// un-upscaled picture is too big.
///
/// Split out so the rule can be checked without a 24 MP picture.
fn trace_plan(w: usize, h: usize, asked: u32, budget: usize) -> (u32, f64) {
    let px = (w.max(1) as f64) * (h.max(1) as f64);
    let budget = budget.clamp(10_000, TRACE_PIXEL_BUDGET) as f64;
    let shrink = if px > budget { (px / budget).sqrt() } else { 1.0 };
    // After a shrink the budget is used up, so no upscale is possible; below it
    // the asked factor is kept as long as it fits.
    let mut factor = asked.max(1) as f64;
    while factor > 1.0 && px * factor * factor > budget * shrink * shrink {
        factor -= 1.0;
    }
    (factor as u32, shrink)
}

/// The settings in pixels of the trace of a `w` x `h` picture: what `prepare`
/// returns, without touching the pixels. Sliders hold pixels of the picture.
pub fn trace_settings(cfg: &Config, w: usize, h: usize) -> Config {
    let (factor, shrink) = trace_plan(w, h, cfg.upscale, cfg.trace_budget);
    scale_cfg_by(cfg, factor as f64 / shrink)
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
        c.fit_error *= ff;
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

/// The outlines of a label map, kept between renders.
///
/// Finding and measuring the borders is the part that looks at every pixel. It
/// does not depend on the curve settings, so a drag on a slider only pays for
/// the fit.
#[derive(Default)]
pub struct Outlines {
    /// What the labels and colours were before the first edit, when there were
    /// edits: the pixels of the picture still show that.
    pub origin: Option<Arc<Origin>>,
    key: Option<(u64, bool, u64, usize)>,
    graph: Option<Graph>,
    gradients: Vec<crate::gradient::Gradient>,
    /// The outlines of every colour, as arcs of the graph.
    rings: Vec<Vec<Vec<(usize, bool)>>>,
    /// The gradient that fills each of them, counted from 1. 0 is none.
    patches: Vec<Vec<u32>>,
    /// Which of them are holes that are painted over completely.
    buried: Vec<Vec<usize>>,
    builds: usize,
}

impl Outlines {
    /// Forget everything, e.g. when the picture is replaced.
    pub fn clear(&mut self) {
        self.key = None;
        self.graph = None;
    }

    #[cfg(test)]
    fn builds(&self) -> usize {
        self.builds
    }

    #[allow(clippy::too_many_arguments)]
    fn refresh(
        &mut self,
        labels: &[i32],
        palette: &[Rgba],
        w: usize,
        h: usize,
        source: Option<&Image>,
        cfg: &Config,
        version: u64,
    ) {
        let key = (version, cfg.gradients, cfg.min_area.to_bits(), palette.len());
        if self.key == Some(key) && self.graph.is_some() {
            return;
        }
        let started = std::time::Instant::now();
        // A picture of another size cannot say anything about this map.
        let source = source.filter(|s| (s.width, s.height) == (w, h));
        let origin = self.origin.clone().filter(|o| o.labels.len() == labels.len() && o.palette.len() == palette.len());
        let painted = palette;
        let palette = origin.as_ref().map_or(palette, |o| &o.palette);
        let changed: Vec<bool> = painted.iter().zip(palette).map(|(a, b)| a != b).collect();
        let edited = origin.as_ref().zip(source).and_then(|(o, s)| edited_picture(s, labels, &o.labels, palette));
        let clean = outline::absorb_small(labels, palette, source, w, h, cfg.min_area);
        let labels = clean.as_deref().unwrap_or(labels);
        let shading = edited
            .as_ref()
            .or(source)
            .filter(|_| cfg.gradients)
            .and_then(|s| crate::gradient::shade(labels, palette, s, &changed));
        let labels = shading.as_ref().map_or(labels, |s| &s.labels);
        let graph = Graph::new(labels, palette, w, h, source);
        let rings = graph.rings(palette.len());
        let solid = |l: i32| l >= 0 && painted.get(l as usize).map_or(false, |c| c.a == 255);
        self.buried = rings
            .iter()
            .enumerate()
            .map(|(colour, rings)| {
                let hidden = |ring: &Vec<(usize, bool)>| {
                    let [(arc, reversed)] = ring[..] else { return false };
                    let (other, _) = graph.sides(arc, reversed);
                    other > colour as i32
                        && solid(other)
                        && graph.lowest_inside(arc, labels).map_or(false, |l| l > colour as i32)
                };
                (0..rings.len()).filter(|&i| solid(colour as i32) && hidden(&rings[i])).collect()
            })
            .collect();
        let patch = |ring: &Vec<(usize, bool)>| {
            let spot = ring.first().and_then(|a| graph.beside(a.0, a.1));
            shading.as_ref().zip(spot).map_or(0, |(s, i)| s.patch[i])
        };
        self.patches = rings.iter().map(|r| r.iter().map(patch).collect()).collect();
        self.rings = rings;
        self.graph = Some(graph);
        self.gradients = shading.map_or(Vec::new(), |s| s.gradients);
        self.key = Some(key);
        self.builds += 1;
        timing("outlines", started);
    }

    fn layers(&self, palette: &[Rgba], cfg: &Config) -> Vec<Layer> {
        let Some(graph) = &self.graph else { return Vec::new() };
        let started = std::time::Instant::now();
        let fit = cfg.fit_params();
        let layers = match cfg.fit {
            FitMode::Spline => {
                let arcs = graph.smooth(&fit);
                self.assemble(graph, palette, |r| Ring::Cubic(outline::join_cubics(r, &arcs)))
            }
            FitMode::Polygon => {
                let arcs = graph.polygons(cfg.tolerance, fit.corner);
                self.assemble(graph, palette, |r| Ring::Polygon(outline::join_points(r, &arcs)))
            }
        };
        timing("curves", started);
        layers
    }

    fn assemble(
        &self,
        graph: &Graph,
        palette: &[Rgba],
        join: impl Fn(&[(usize, bool)]) -> Ring,
    ) -> Vec<Layer> {
        let usable = |r: &Ring| match r {
            Ring::Cubic(c) => c.len() > 1,
            Ring::Polygon(p) => p.len() > 2,
        };
        let solid = |l: i32| l >= 0 && palette[l as usize].a == 255;
        let mut layers = Vec::new();
        for (colour, rings) in self.rings.iter().enumerate() {
            let mut layer = Layer {
                color: palette[colour],
                shades: Vec::new(),
                rings: Vec::with_capacity(rings.len()),
                seams: Vec::new(),
                buried: Vec::new(),
            };
            let mut shade_of: std::collections::HashMap<u32, usize> = Default::default();
            for (i, ring) in rings.iter().enumerate() {
                let joined = join(ring);
                if !usable(&joined) {
                    continue;
                }
                let seams = layer.seams.len();
                if self.buried[colour].binary_search(&i).is_ok() {
                    layer.buried.push(layer.rings.len());
                } else if solid(colour as i32) {
                    // Every stretch along an area that is painted later.
                    let later = |a: &(usize, bool)| {
                        let (other, _) = graph.sides(a.0, a.1);
                        other > colour as i32 && solid(other)
                    };
                    for stretch in ring.split(|a| !later(a)).filter(|s| !s.is_empty()) {
                        layer.seams.push(open_ended(stretch, &join));
                    }
                }
                let patch = self.patches[colour][i];
                if patch > 0 {
                    let shades = &mut layer.shades;
                    let at = *shade_of.entry(patch).or_insert_with(|| {
                        let gradient = &self.gradients[patch as usize - 1];
                        let gradient = match self.origin.as_ref().and_then(|o| o.palette.get(colour)) {
                            Some(&from) if from != palette[colour] => gradient.moved(from, palette[colour]),
                            _ => gradient.clone(),
                        };
                        shades.push(svg::Shade { gradient, rings: Vec::new(), seams: Vec::new() });
                        shades.len() - 1
                    });
                    layer.shades[at].rings.push(layer.rings.len());
                    layer.shades[at].seams.extend(seams..layer.seams.len());
                }
                layer.rings.push(joined);
            }
            if !layer.rings.is_empty() {
                layers.push(layer);
            }
        }
        layers
    }
}

/// The picture as it would be had it been drawn the way it was edited: what was
/// merged into another colour has that colour. The soft pixels around it go with
/// it. `None` when nothing was merged.
fn edited_picture(source: &Image, labels: &[i32], before: &[i32], palette: &[Rgba]) -> Option<Image> {
    let (w, h) = (source.width, source.height);
    let mut out: Option<Image> = None;
    for (i, (&l, &was)) in labels.iter().zip(before).enumerate() {
        if l < 0 || l == was {
            continue;
        }
        let out = out.get_or_insert_with(|| source.clone());
        let (x, y) = (i % w, i / w);
        for ny in y.saturating_sub(2)..(y + 3).min(h) {
            for nx in x.saturating_sub(2)..(x + 3).min(w) {
                if labels[ny * w + nx] == l {
                    out.pixels[ny * w + nx] = palette[l as usize];
                }
            }
        }
    }
    out
}

/// A stretch of border that is not closed.
fn open_ended(stretch: &[(usize, bool)], join: impl Fn(&[(usize, bool)]) -> Ring) -> Ring {
    match join(stretch) {
        // A polygon ring leaves its last point out, because it is its first one
        // again. The reversed stretch starts with it.
        Ring::Polygon(mut p) => {
            if let Some(&(arc, reversed)) = stretch.last() {
                if let Ring::Polygon(back) = join(&[(arc, !reversed)]) {
                    p.extend(back.first());
                }
            }
            Ring::Polygon(p)
        }
        ring => ring,
    }
}

/// The label map as SVG layers, in paint order.
///
/// `source` is the picture the labels came from, at the same size. With it the
/// borders are placed to a fraction of a pixel; without it they follow the
/// pixel grid.
pub fn build_layers_from(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    source: Option<&Image>,
    cfg: &Config,
) -> Vec<Layer> {
    build_layers_cached(labels, palette, w, h, source, cfg, 0, &mut Outlines::default())
}

/// As [`build_layers_from`], with the outlines kept in `cache`. `version`
/// identifies the label map and has to change whenever the labels do.
#[allow(clippy::too_many_arguments)]
pub fn build_layers_cached(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    source: Option<&Image>,
    cfg: &Config,
    version: u64,
    cache: &mut Outlines,
) -> Vec<Layer> {
    cache.refresh(labels, palette, w, h, source, cfg, version);
    cache.layers(palette, cfg)
}

/// The outline of everything that is not transparent. It shares its curves with
/// the colour layers, so a wall of one lies exactly on a wall of the other.
pub fn silhouette(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
    source: Option<&Image>,
    cfg: &Config,
) -> Vec<Ring> {
    let mut cache = Outlines::default();
    cache.refresh(labels, palette, w, h, source, cfg, 0);
    let Some(graph) = &cache.graph else { return Vec::new() };
    let arcs = graph.smooth(&cfg.fit_params());
    graph.silhouette().iter().map(|r| Ring::Cubic(outline::join_cubics(r, &arcs))).collect()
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

/// Trace a picture and make of it what the settings ask for. The first of the
/// two is the plain picture, for the report and the 3D print.
pub fn render(r: &Reduced) -> (Arc<Vec<Layer>>, Art) {
    let q = &r.q;
    let map = LabelMap { labels: &q.labels, palette: &q.palette, w: q.width, h: q.height, version: 0 };
    make(&map, Some(&r.source), &r.cfg, &mut Outlines::default())
}

/// A label map to trace. `version` has to change whenever the labels do.
pub struct LabelMap<'a> {
    pub labels: &'a [i32],
    pub palette: &'a [Rgba],
    pub w: usize,
    pub h: usize,
    pub version: u64,
}

/// The layers of a map, and the page made of them.
pub fn make(
    map: &LabelMap,
    source: Option<&Image>,
    cfg: &Config,
    cache: &mut Outlines,
) -> (Arc<Vec<Layer>>, Art) {
    let (w, h) = (map.w, map.h);
    let layers =
        Arc::new(build_layers_cached(map.labels, map.palette, w, h, source, cfg, map.version, cache));
    let started = std::time::Instant::now();
    let art = match cfg.art.make {
        Make::Picture => Art::plain(layers.clone(), w, h),
        Make::Sticker => crate::art::sticker(&layers, w, h, &cfg.art),
        Make::Numbers => crate::art::numbers(map.labels, map.palette, w, h, &cfg.art),
        Make::Outlines => match &cache.graph {
            Some(graph) => crate::art::outlines(graph, &cfg.fit_params(), w, h),
            None => Art::plain(Arc::default(), w, h),
        },
    };
    if cfg.art.make != Make::Picture {
        timing(cfg.art.make.name(), started);
    }
    (layers, art)
}

/// Write layers as an SVG document.
#[cfg(test)]
pub fn document(layers: &[Layer], w: usize, h: usize, cfg: &Config, title: Option<&str>) -> String {
    crate::export::svg(&Art::plain(Arc::new(layers.to_vec()), w, h), cfg, title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quantize::{self, Mode, Options as QOptions};
    use crate::curve::Point;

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

    /// The cache must not change the result, and moving a curve setting must not
    /// look at the picture again.
    #[test]
    fn kept_outlines_give_the_same_layers() {
        let (labels, palette, w, h) = cached_fixture();
        for fit in [FitMode::Spline, FitMode::Polygon] {
            let mut cfg = Config { fit, ..Config::default() };
            let mut cache = Outlines::default();
            let mut same = |cfg: &Config, version, builds| {
                let kept = build_layers_cached(&labels, &palette, w, h, None, cfg, version, &mut cache);
                let cold = build_layers_from(&labels, &palette, w, h, None, cfg);
                let text = |l: &[Layer]| document(l, w, h, cfg, None);
                assert_eq!(text(&kept), text(&cold));
                assert_eq!(cache.builds(), builds);
            };
            same(&cfg, 7, 1);
            cfg.corner_deg = 90.0;
            cfg.fit_error = 1.0;
            cfg.tolerance = 2.0;
            same(&cfg, 7, 1);
            // A setting that changes the areas, and a new map.
            cfg.min_area = 2000.0;
            same(&cfg, 7, 2);
            same(&cfg, 8, 3);
        }
    }

    /// With the seam cover a hole that is painted over is left out, and every
    /// border is still there once.
    #[test]
    fn the_seam_cover_fills_holes_that_nobody_sees() {
        let (labels, palette, w, h) = cached_fixture();
        let mut cfg = Config { optimize: 0, ..Config::default() };
        let layers = build_layers_from(&labels, &palette, w, h, None, &cfg);
        assert_eq!(layers[0].rings.len(), 2, "the canvas and its hole");
        assert_eq!(layers[0].buried, [1]);
        assert_eq!(document(&layers, w, h, &cfg, None).matches('M').count(), 5);
        cfg.seam_cover = 1.2;
        assert_eq!(document(&layers, w, h, &cfg, None).matches('M').count(), 3);

        // Transparency in the middle has to stay visible.
        let open: Vec<i32> = labels.iter().map(|&l| if l == 2 { -1 } else { l }).collect();
        let layers = build_layers_from(&open, &palette, w, h, None, &cfg);
        assert!(layers[0].buried.is_empty());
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
        let layers = build_layers_from(&q.labels, &q.palette, q.width, q.height, Some(image), cfg);
        (document(&layers, q.width, q.height, cfg, None), layers)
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
        let (svg, layers) = convert(&image, &Config { optimize: 0, ..cfg_polygon() });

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
        // The two contours are exactly coincident across the region boundary...
        assert!(
            white_layer.rings.iter().any(|r| {
                let back: Vec<Point> = poly_points(r).iter().rev().copied().collect();
                coincide(poly_points(hole), &back)
            }),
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
        cfg.fit_error = 7.0;
        let (out, c) = prepare(&image, &cfg);

        assert_eq!((out.width, out.height), (18, 12), "traced at 3x");
        // viewBox grows by 3, scale shrinks by 3: the written size is unchanged.
        assert!((c.scale - 1.0 / 3.0).abs() < 1e-12);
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
