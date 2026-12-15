//! Shading: areas that are filled with a gradient instead of one flat colour.
//!
//! A flat palette turns every ramp of the picture into a stack of bands. This
//! undoes that in two steps. Where the picture runs smoothly across the border
//! between two bands, they belong together, and the whole area is tried as one
//! gradient: the direction (or the centre) comes from the pixels, and so do the
//! colours along it. After that every larger area that is left gets a gradient
//! of its own, if its pixels have one: a sky made of twenty shaded areas shows
//! no steps. A gradient is only used when it describes the pixels better than
//! the flat colour, so a logo with three even greys is never touched.

use std::collections::HashMap;

use crate::image::{lab_distance, Image, Rgba};

/// Steps from one pixel to the next up to this size, on every channel, are a
/// ramp. Above it begins an edge.
const SMOOTH: i32 = 6;
/// Borders shorter than this, in pixels, say nothing.
const MIN_TOUCH: u32 = 8;
/// An area with fewer even pixels than this is not worth a gradient.
const MIN_AREA: usize = 200;
/// How far, on average, the pixels may be off the gradient (0..=255).
const MAX_ERROR: f64 = 5.0;
/// Below this error a flat colour is good enough.
const FLAT_ERROR: f64 = 0.8;
/// Places along the ramp where its colour is measured.
const BINS: usize = 64;

/// The shape of a ramp.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Around a centre; `t = 0` is the middle, `t = 1` the outer edge.
    Radial { cx: f64, cy: f64, r: f64 },
    /// From one point to another.
    Linear { x1: f64, y1: f64, x2: f64, y2: f64 },
}

/// A fill that changes colour across the shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub shape: Shape,
    /// `(offset, colour)`, ascending, first at 0 and last at 1.
    pub stops: Vec<(f64, Rgba)>,
}

impl Gradient {
    /// The colour at `t`.
    pub fn at(&self, t: f64) -> Rgba {
        let (Some(first), Some(last)) = (self.stops.first(), self.stops.last()) else {
            return Rgba::TRANSPARENT;
        };
        if t <= first.0 {
            return first.1;
        }
        for pair in self.stops.windows(2) {
            let ((o0, c0), (o1, c1)) = (pair[0], pair[1]);
            if t <= o1 {
                let k = (t - o0) / (o1 - o0).max(1e-9);
                let mix = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * k).round() as u8;
                return Rgba::new(mix(c0.r, c1.r), mix(c0.g, c1.g), mix(c0.b, c1.b), mix(c0.a, c1.a));
            }
        }
        last.1
    }
}

/// The gradients of a picture and where they go.
pub struct Shading {
    /// The label map to trace: the bands of a ramp have one label now.
    pub labels: Vec<i32>,
    /// For every pixel the number of its gradient, counted from 1. 0 is flat.
    pub patch: Vec<u32>,
    pub gradients: Vec<Gradient>,
}

/// Find the ramps. `None` when the picture has none.
pub fn shade(labels: &[i32], palette: &[Rgba], source: &Image) -> Option<Shading> {
    let (w, h) = (source.width, source.height);
    if palette.is_empty() || w < 2 || h < 2 || labels.len() != w * h {
        return None;
    }
    let usable = usable(labels, palette, source)?;
    let mut merged = labels.to_vec();
    if let Some(group) = related(labels, &usable, source) {
        let of: Vec<i32> =
            labels.iter().map(|&l| if l < 0 { -1 } else { group[l as usize] as i32 }).collect();
        let areas = areas(&of, w, h, false, MIN_AREA);
        let found = fit_all(&areas, |pixels| {
            let (error, flat, _) = fit(pixels, labels, palette, source)?;
            (error <= MAX_ERROR && error < 0.6 * flat).then_some(())
        });
        for (pixels, _) in areas.iter().zip(found).filter(|(_, f)| f.is_some()) {
            let mut count = vec![0usize; palette.len()];
            for &i in pixels {
                count[labels[i as usize] as usize] += 1;
            }
            let most = (0..count.len()).max_by_key(|&l| (count[l], std::cmp::Reverse(l))).unwrap_or(0);
            for &i in pixels {
                merged[i as usize] = most as i32;
            }
        }
    }
    // Small areas are cheaper flat, and nobody sees a ramp in them.
    let least = (w * h / 12_000).clamp(MIN_AREA, 1200);
    let of: Vec<i32> =
        merged.iter().map(|&l| if l >= 0 && usable[l as usize] { l } else { -1 }).collect();
    let areas = areas(&of, w, h, true, least);
    let found = fit_all(&areas, |pixels| {
        let (error, flat, gradient) = fit(pixels, &merged, palette, source)?;
        (flat > FLAT_ERROR && error < 0.9 * flat).then_some(gradient)
    });
    let mut patch = vec![0u32; w * h];
    let mut gradients = Vec::new();
    for (pixels, gradient) in areas.iter().zip(found) {
        if let Some(g) = gradient {
            gradients.push(g);
            for &i in pixels {
                patch[i as usize] = gradients.len() as u32;
            }
        }
    }
    (!gradients.is_empty()).then_some(Shading { labels: merged, patch, gradients })
}

/// The connected areas of at least `least` pixels, without those below zero.
fn areas(of: &[i32], w: usize, h: usize, corners: bool, least: usize) -> Vec<Vec<u32>> {
    let mut out = Vec::new();
    let mut seen = vec![false; w * h];
    let near = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1i64)];
    let near = &near[..if corners { 8 } else { 4 }];
    for start in 0..w * h {
        if seen[start] || of[start] < 0 {
            continue;
        }
        seen[start] = true;
        let mut pixels = vec![start as u32];
        let mut next = 0;
        while next < pixels.len() {
            let i = pixels[next] as usize;
            next += 1;
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            for (dx, dy) in near {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                    continue;
                }
                let n = ny as usize * w + nx as usize;
                if !seen[n] && of[n] == of[start] {
                    seen[n] = true;
                    pixels.push(n as u32);
                }
            }
        }
        if pixels.len() >= least {
            out.push(pixels);
        }
    }
    out
}

/// Run `job` on every area, spread over the cores.
fn fit_all<T: Send>(areas: &[Vec<u32>], job: impl Fn(&[u32]) -> Option<T> + Sync) -> Vec<Option<T>> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<std::sync::Mutex<Option<T>>> = areas.iter().map(|_| Default::default()).collect();
    std::thread::scope(|scope| {
        for _ in 0..crate::parallel::threads().min(areas.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(area) = areas.get(i) else { break };
                *out[i].lock().unwrap_or_else(|e| e.into_inner()) = job(area);
            });
        }
    });
    out.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner())).collect()
}

fn step(a: Rgba, b: Rgba) -> i32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).abs();
    d(a.r, b.r).max(d(a.g, b.g)).max(d(a.b, b.b)).max(d(a.a, b.a))
}

/// Which palette entries still stand for the pixels they cover. A colour the
/// user has changed has nothing to do with them any more, and a half
/// transparent one cannot be shaded.
fn usable(labels: &[i32], palette: &[Rgba], source: &Image) -> Option<Vec<bool>> {
    let mut sum = vec![[0u64; 4]; palette.len()];
    for (p, &l) in source.pixels.iter().zip(labels) {
        if l >= 0 {
            let s = sum.get_mut(l as usize)?;
            for (s, v) in s.iter_mut().zip([p.r as u64, p.g as u64, p.b as u64, 1]) {
                *s += v;
            }
        }
    }
    let close = |(c, [r, g, b, count]): (&Rgba, [u64; 4])| {
        let mean = |v: u64| (v / count.max(1)) as u8;
        count > 0 && c.a == 255 && lab_distance(*c, Rgba::new(mean(r), mean(g), mean(b), 255)) < 8.0
    };
    Some(palette.iter().zip(sum).map(close).collect())
}

/// Which colours run into each other: the first of its group per palette entry,
/// -1 for a colour that stands alone. `None` when all do.
fn related(labels: &[i32], usable: &[bool], source: &Image) -> Option<Vec<i64>> {
    let (w, h, n) = (source.width, source.height, usable.len());
    let mut touch: HashMap<(i32, i32), [u32; 2]> = HashMap::new();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let a = labels[i];
            for j in [(x + 1 < w).then(|| i + 1), (y + 1 < h).then(|| i + w)].into_iter().flatten() {
                let b = labels[j];
                if a >= 0 && b >= 0 && a != b {
                    let t = touch.entry((a.min(b), a.max(b))).or_insert([0; 2]);
                    t[0] += 1;
                    t[1] += (step(source.pixels[i], source.pixels[j]) <= SMOOTH) as u32;
                }
            }
        }
    }
    let mut group: Vec<usize> = (0..n).collect();
    fn root(group: &mut [usize], mut i: usize) -> usize {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    }
    let mut paired = vec![false; n];
    for (&(a, b), &[all, smooth]) in &touch {
        let (a, b) = (a as usize, b as usize);
        if all >= MIN_TOUCH && smooth * 10 >= all * 7 && usable[a] && usable[b] {
            let (ra, rb) = (root(&mut group, a), root(&mut group, b));
            group[ra.max(rb)] = ra.min(rb);
            paired[a] = true;
            paired[b] = true;
        }
    }
    paired.iter().any(|p| *p).then(|| {
        (0..n).map(|l| if paired[l] { root(&mut group, l) as i64 } else { -1 }).collect()
    })
}

/// A pixel to measure by: its place and its colour.
struct Sample {
    x: f64,
    y: f64,
    c: [f64; 3],
}

/// The gradient that describes these pixels best: its error, the error of the
/// flat colours, and the gradient.
fn fit(
    pixels: &[u32],
    labels: &[i32],
    palette: &[Rgba],
    source: &Image,
) -> Option<(f64, f64, Gradient)> {
    let (w, h) = (source.width, source.height);
    // Only pixels inside the ramp count, not the soft ones at its edges.
    let even = |i: usize| {
        let (x, y) = (i % w, i / w);
        let p = source.pixels[i];
        p.a >= 250
            && [(x > 0, 1, false), (x + 1 < w, 1, true), (y > 0, w, false), (y + 1 < h, w, true)]
                .into_iter()
                .filter(|s| s.0)
                .all(|(_, d, up)| step(p, source.pixels[if up { i + d } else { i - d }]) <= SMOOTH)
    };
    let stride = (pixels.len() / 30_000).max(1);
    let mut samples: Vec<Sample> = Vec::new();
    let mut banded = 0.0;
    for &i in pixels.iter().step_by(stride) {
        let i = i as usize;
        if even(i) {
            let (p, q) = (source.pixels[i], palette[labels[i] as usize]);
            let c = [p.r as f64, p.g as f64, p.b as f64];
            banded += [q.r, q.g, q.b].iter().zip(c).map(|(&q, c)| (c - q as f64).powi(2)).sum::<f64>();
            samples.push(Sample { x: (i % w) as f64 + 0.5, y: (i / w) as f64 + 0.5, c });
        }
    }
    let tried = pixels.len() / stride;
    if samples.len() * stride < MIN_AREA / 2 || samples.len() * 3 < tried {
        return None;
    }
    let banded = (banded / (3 * samples.len()) as f64).sqrt();
    let reach = |place: &dyn Fn(f64, f64) -> f64| {
        pixels.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &i| {
            let t = place((i as usize % w) as f64 + 0.5, (i as usize / w) as f64 + 0.5);
            (lo.min(t), hi.max(t))
        })
    };
    let mut best: Option<(f64, Gradient)> = None;
    if let Some((dx, dy)) = direction(&samples) {
        let place = move |x: f64, y: f64| x * dx + y * dy;
        let (lo, hi) = reach(&place);
        let (error, stops) = profile(&samples, &place, lo, hi);
        let n = samples.len() as f64;
        let (mx, my) = samples.iter().fold((0.0, 0.0), |m, s| (m.0 + s.x / n, m.1 + s.y / n));
        let at = |t: f64| (mx + (t - place(mx, my)) * dx, my + (t - place(mx, my)) * dy);
        let ((x1, y1), (x2, y2)) = (at(lo), at(hi));
        best = Some((error, Gradient { shape: Shape::Linear { x1, y1, x2, y2 }, stops }));
    }
    if let Some((cx, cy)) = centre(&samples) {
        let place = move |x: f64, y: f64| (x - cx).hypot(y - cy);
        let (_, r) = reach(&place);
        let (error, stops) = profile(&samples, &place, 0.0, r);
        // A straight ramp is also a circle of endless size; keep it simple.
        if best.as_ref().map_or(true, |b| error < 0.8 * b.0) {
            best = Some((error, Gradient { shape: Shape::Radial { cx, cy, r }, stops }));
        }
    }
    let (error, gradient) = best?;
    (gradient.stops.len() > 1).then_some((error, banded, gradient))
}

/// The slope of every channel over a set of pixels, summed up as a matrix of
/// directions `[xx, xy, yy]`, and the middle of the set.
fn slope<'a>(samples: impl Iterator<Item = &'a Sample> + Clone) -> Option<([f64; 3], (f64, f64))> {
    let mut m = [0.0f64; 6];
    let n = samples.clone().count() as f64;
    if n < 12.0 {
        return None;
    }
    for s in samples.clone() {
        for (m, v) in m.iter_mut().zip([s.x, s.y, 0.0, s.c[0], s.c[1], s.c[2]]) {
            *m += v / n;
        }
    }
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    let mut cov = [[0.0; 2]; 3];
    for s in samples {
        let (x, y) = (s.x - m[0], s.y - m[1]);
        xx += x * x;
        xy += x * y;
        yy += y * y;
        for k in 0..3 {
            cov[k][0] += x * (s.c[k] - m[3 + k]);
            cov[k][1] += y * (s.c[k] - m[3 + k]);
        }
    }
    let det = xx * yy - xy * xy;
    if det <= 1e-6 * (xx + yy).powi(2) {
        return None;
    }
    let mut out = [0.0; 3];
    for [cx, cy] in cov {
        let (gx, gy) = ((cx * yy - cy * xy) / det, (cy * xx - cx * xy) / det);
        out[0] += gx * gx;
        out[1] += gx * gy;
        out[2] += gy * gy;
    }
    Some((out, (m[0], m[1])))
}

/// The main direction of a slope matrix.
fn main_axis([xx, xy, yy]: [f64; 3]) -> (f64, f64) {
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    (angle.cos(), angle.sin())
}

fn direction(samples: &[Sample]) -> Option<(f64, f64)> {
    let (m, _) = slope(samples.iter())?;
    (m[0] + m[2] > 1e-9).then(|| main_axis(m))
}

/// The point that all local slopes lead to or away from.
fn centre(samples: &[Sample]) -> Option<(f64, f64)> {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for s in samples {
        x0 = x0.min(s.x);
        y0 = y0.min(s.y);
        x1 = x1.max(s.x);
        y1 = y1.max(s.y);
    }
    const CELLS: usize = 10;
    let size = ((x1 - x0).max(y1 - y0) / CELLS as f64).max(1.0);
    let mut cells: Vec<Vec<&Sample>> = (0..(CELLS + 1) * (CELLS + 1)).map(|_| Vec::new()).collect();
    for s in samples {
        let (cx, cy) = (((s.x - x0) / size) as usize, ((s.y - y0) / size) as usize);
        cells[cy.min(CELLS) * (CELLS + 1) + cx.min(CELLS)].push(s);
    }
    // Each cell says: the centre lies on this line through me.
    let (mut xx, mut xy, mut yy, mut bx, mut by) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for cell in &cells {
        let Some((m, (x, y))) = slope(cell.iter().copied()) else { continue };
        let strength = m[0] + m[2];
        let (dx, dy) = main_axis(m);
        let (nx, ny) = (-dy, dx);
        let along = nx * x + ny * y;
        xx += strength * nx * nx;
        xy += strength * nx * ny;
        yy += strength * ny * ny;
        bx += strength * nx * along;
        by += strength * ny * along;
    }
    let det = xx * yy - xy * xy;
    // All lines in parallel: a straight ramp.
    if det <= 1e-3 * (xx + yy).powi(2) {
        return None;
    }
    Some(((bx * yy - by * xy) / det, (by * xx - bx * xy) / det))
}

/// The colours along the ramp, and how far the pixels are off them.
fn profile(
    samples: &[Sample],
    place: &dyn Fn(f64, f64) -> f64,
    lo: f64,
    hi: f64,
) -> (f64, Vec<(f64, Rgba)>) {
    let span = (hi - lo).max(1e-9);
    let mut bins = vec![[0.0f64; 5]; BINS];
    let spot = |s: &Sample| ((place(s.x, s.y) - lo) / span).clamp(0.0, 1.0);
    for s in samples {
        let t = spot(s);
        let b = &mut bins[((t * BINS as f64) as usize).min(BINS - 1)];
        for (b, v) in b.iter_mut().zip([1.0, t, s.c[0], s.c[1], s.c[2]]) {
            *b += v;
        }
    }
    let mut points: Vec<[f64; 4]> = bins
        .iter()
        .filter(|b| b[0] > 0.0)
        .map(|b| [b[1] / b[0], b[2] / b[0], b[3] / b[0], b[4] / b[0]])
        .collect();
    if points.len() < 2 {
        return (f64::MAX, Vec::new());
    }
    // The colour goes on to the very ends at the pace of the last stretch.
    let extend = |a: [f64; 4], b: [f64; 4], t: f64| {
        let k = ((t - b[0]) / (b[0] - a[0])).clamp(0.0, 1.0);
        [t, b[1] + (b[1] - a[1]) * k, b[2] + (b[2] - a[2]) * k, b[3] + (b[3] - a[3]) * k]
    };
    let first = extend(points[1], points[0], 0.0);
    let last = extend(points[points.len() - 2], points[points.len() - 1], 1.0);
    points.insert(0, first);
    points.push(last);
    let mut keep = vec![0, points.len() - 1];
    thin_out(&points, 0, points.len() - 1, &mut keep);
    keep.sort_unstable();
    let byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    let mut stops: Vec<(f64, Rgba)> = Vec::new();
    for i in keep {
        let p = points[i];
        if stops.last().map_or(true, |s| p[0] > s.0 + 1e-4) {
            stops.push((p[0], Rgba::new(byte(p[1]), byte(p[2]), byte(p[3]), 255)));
        }
    }
    if let Some(s) = stops.last_mut() {
        s.0 = 1.0;
    }
    let ramp = Gradient { shape: Shape::Radial { cx: 0.0, cy: 0.0, r: 1.0 }, stops };
    let off: f64 = samples
        .iter()
        .map(|s| {
            let c = ramp.at(spot(s));
            [c.r, c.g, c.b].iter().zip(s.c).map(|(&a, b)| (a as f64 - b).powi(2)).sum::<f64>()
        })
        .sum();
    ((off / (3 * samples.len()) as f64).sqrt(), ramp.stops)
}

/// Keep the points the straight lines between the others miss.
fn thin_out(points: &[[f64; 4]], a: usize, b: usize, keep: &mut Vec<usize>) {
    if b <= a + 1 {
        return;
    }
    let (p, q) = (points[a], points[b]);
    let mut worst = (1.5, None);
    for i in a + 1..b {
        let k = (points[i][0] - p[0]) / (q[0] - p[0]).max(1e-9);
        let off = (1..4).map(|c| (points[i][c] - p[c] - (q[c] - p[c]) * k).abs()).fold(0.0, f64::max);
        if off > worst.0 {
            worst = (off, Some(i));
        }
    }
    if let Some(i) = worst.1 {
        keep.push(i);
        thin_out(points, a, i, keep);
        thin_out(points, i, b, keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture from a function, cut into `n` bands by its brightness.
    fn bands(w: usize, h: usize, n: usize, of: impl Fn(f64, f64) -> Option<f64>) -> (Image, Vec<i32>, Vec<Rgba>) {
        let colour = |t: f64| {
            let mix = |a: f64, b: f64| (a + (b - a) * t).round() as u8;
            Rgba::new(mix(250.0, 40.0), mix(90.0, 60.0), mix(60.0, 200.0), 255)
        };
        let mut img = Image::blank(w, h);
        let mut labels = vec![0; w * h];
        for i in 0..w * h {
            match of((i % w) as f64 + 0.5, (i / w) as f64 + 0.5) {
                Some(t) => {
                    img.pixels[i] = colour(t);
                    labels[i] = ((t * n as f64) as i32).min(n as i32 - 1);
                }
                None => {
                    img.pixels[i] = Rgba::new(255, 255, 255, 255);
                    labels[i] = n as i32;
                }
            }
        }
        let mut palette: Vec<Rgba> = (0..n).map(|i| colour((i as f64 + 0.5) / n as f64)).collect();
        palette.push(Rgba::new(255, 255, 255, 255));
        (img, labels, palette)
    }

    #[test]
    fn a_slanted_ramp_becomes_one_linear_gradient() {
        let (img, labels, palette) = bands(120, 90, 5, |x, y| Some((x + y) / 210.0));
        let s = shade(&labels, &palette, &img).expect("a ramp");
        assert!(s.labels.iter().all(|&l| l == s.labels[0]), "one area");
        assert!(s.gradients.len() == 1 && s.patch.iter().all(|&p| p == 1));
        let g = &s.gradients[0];
        let Shape::Linear { x1, y1, x2, y2 } = g.shape else { panic!("{g:?}") };
        let (dx, dy) = (x2 - x1, y2 - y1);
        assert!((dx / dy - 1.0).abs() < 0.02, "45 degrees: {dx} {dy}");
        let off = |a: Rgba, b: Rgba| step(a, b);
        for i in [0, 119, 5000, 120 * 90 - 1] {
            let (x, y) = ((i % 120) as f64 + 0.5, (i / 120) as f64 + 0.5);
            let t = ((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy);
            assert!(off(g.at(t), img.pixels[i]) <= 3, "{:?} {:?}", g.at(t), img.pixels[i]);
        }
    }

    #[test]
    fn a_glow_on_white_becomes_a_radial_gradient_around_its_middle() {
        let (img, labels, palette) = bands(120, 120, 4, |x, y| {
            let r = (x - 70.0).hypot(y - 55.0);
            (r < 45.0).then_some(r / 45.0)
        });
        let s = shade(&labels, &palette, &img).expect("a ramp");
        assert_eq!(s.gradients.len(), 1);
        let g = &s.gradients[0];
        let Shape::Radial { cx, cy, r } = g.shape else { panic!("{g:?}") };
        assert!((cx - 70.0).abs() < 1.0 && (cy - 55.0).abs() < 1.0 && (r - 45.0).abs() < 1.5, "{g:?}");
        assert_eq!((s.labels[0], s.patch[0]), (4, 0), "the white stays");
    }

    #[test]
    fn even_bands_stay_as_they_were_drawn() {
        let (mut img, labels, palette) = bands(120, 90, 5, |x, _| Some(x / 120.0));
        for (p, &l) in img.pixels.iter_mut().zip(&labels) {
            *p = palette[l as usize];
        }
        assert!(shade(&labels, &palette, &img).is_none());
    }

    #[test]
    fn a_changed_colour_is_not_folded_back() {
        let (img, labels, mut palette) = bands(120, 90, 2, |x, _| Some(x / 120.0));
        assert!(shade(&labels, &palette, &img).is_some());
        palette[0] = Rgba::new(0, 200, 0, 255);
        let s = shade(&labels, &palette, &img).expect("the other half is still shaded");
        assert_eq!((s.patch[0], s.patch[119]), (0, 1));
    }

    #[test]
    fn two_ramps_get_two_gradients() {
        let (img, labels, palette) = bands(200, 60, 4, |x, y| match x {
            x if x < 90.0 => Some(x / 90.0),
            x if x > 110.0 => Some(y / 60.0),
            _ => None,
        });
        let s = shade(&labels, &palette, &img).expect("ramps");
        assert_eq!(s.gradients.len(), 2);
        assert_ne!(s.patch[0], s.patch[199]);
        assert_eq!((s.labels[100], s.patch[100]), (4, 0));
    }
}
