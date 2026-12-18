//! Shading: areas that are filled with a gradient instead of one flat colour.
//!
//! A flat palette turns every ramp of the picture into a stack of bands. This
//! undoes that. Every band is fitted with a gradient, straight or round, and
//! neighbours that run into each other become one area as long as one gradient
//! still describes both: a sky is one ramp, the glow around a sun another.
//! Where two such areas meet, the border moves to where their gradients have the
//! same colour, so it cannot be seen. A gradient is only used when it describes
//! the pixels better than the flat colour, so a logo with three even greys is
//! never touched.

use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

use crate::image::{lab_distance, Image, Rgba};
use crate::pipeline::timing;

/// Steps from one pixel to the next up to this size, on every channel, are a
/// ramp. Above it begins an edge.
const SMOOTH: i32 = 6;
/// Borders shorter than this, in pixels, say nothing.
const MIN_TOUCH: u32 = 8;
/// An area with fewer even pixels than this is not worth a gradient.
const MIN_AREA: usize = 200;
/// Bands from this size on look for neighbours to join.
const MIN_BAND: usize = 48;
/// How far, on average, the pixels of a joined area may be off its gradient
/// (0..=255). A noisy picture may be off as far as its bands were anyway.
const MAX_ERROR: f64 = 2.5;
/// Pixels to judge a pair of areas by.
const LOOK: usize = 400;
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
    /// Around a centre, with `t = 0` at a focal point off the centre: small
    /// circles around the focus, wide arcs far from it. A glow on a sky that
    /// runs from one colour to another looks like that.
    Focal { cx: f64, cy: f64, r: f64, fx: f64, fy: f64 },
}

impl Shape {
    /// How far a point of the picture lies along the ramp.
    pub fn position(&self, x: f64, y: f64) -> f64 {
        match *self {
            Shape::Radial { cx, cy, r } => (x - cx).hypot(y - cy) / r.max(1e-9),
            Shape::Linear { x1, y1, x2, y2 } => {
                let (dx, dy) = (x2 - x1, y2 - y1);
                ((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy).max(1e-9)
            }
            Shape::Focal { cx, cy, r, fx, fy } => focal_position((x - fx, y - fy), (cx - fx, cy - fy), r),
        }
    }
}

/// `t` of a focal gradient: the circle of centre `F + t (C - F)` and radius
/// `t r` that runs through the point `F + q`, with `d = C - F`.
fn focal_position((qx, qy): (f64, f64), (dx, dy): (f64, f64), r: f64) -> f64 {
    let a = (dx * dx + dy * dy - r * r).min(-1e-9);
    let qd = qx * dx + qy * dy;
    let qq = qx * qx + qy * qy;
    (qd - (qd * qd - a * qq).max(0.0).sqrt()) / a
}

/// A fill that changes colour across the shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub shape: Shape,
    /// `(offset, colour)`, ascending, first at 0 and last at 1.
    pub stops: Vec<(f64, Rgba)>,
}

impl Gradient {
    /// The same ramp around another colour.
    pub fn moved(&self, from: Rgba, to: Rgba) -> Gradient {
        let mut out = self.clone();
        for (_, c) in &mut out.stops {
            let shift = |c: u8, a: u8, b: u8| (c as i32 + b as i32 - a as i32).clamp(0, 255) as u8;
            *c = Rgba::new(shift(c.r, from.r, to.r), shift(c.g, from.g, to.g), shift(c.b, from.b, to.b), c.a);
        }
        out
    }

    /// The colour at a place of the picture.
    fn colour_at(&self, x: f64, y: f64) -> [f64; 3] {
        let c = self.at(self.shape.position(x, y));
        [c.r as f64, c.g as f64, c.b as f64]
    }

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

/// Find the ramps. `None` when the picture has none. A colour flagged in `alone`
/// keeps its areas to itself.
pub fn shade(labels: &[i32], palette: &[Rgba], source: &Image, alone: &[bool]) -> Option<Shading> {
    let (w, h) = (source.width, source.height);
    if palette.is_empty() || w < 2 || h < 2 || labels.len() != w * h {
        return None;
    }
    let started = std::time::Instant::now();
    let usable = usable(labels, palette, source)?;
    let free: Vec<bool> = (0..palette.len()).map(|l| usable[l] && !alone.get(l).copied().unwrap_or(false)).collect();
    // Small areas are cheaper flat, and nobody sees a ramp in them.
    let least = (w * h / 12_000).clamp(MIN_AREA, 1200);
    let place = join(labels, palette, source, &free, least);
    // The joined areas, and every other colour on its own.
    let first = place.iter().filter(|&&p| p != NONE).max().map_or(0, |&p| p as i32 + 1);
    let key: Vec<i32> = place
        .iter()
        .zip(labels)
        .map(|(&p, &l)| match p {
            NONE if l >= 0 && usable[l as usize] => first + l,
            NONE => -1,
            p => p as i32,
        })
        .collect();
    let areas = areas(&key, w, h, true, least);
    let found = each(&areas, |pixels| {
        let (error, flat, gradient) = fit(pixels, labels, palette, source)?;
        (flat > FLAT_ERROR && error < 0.9 * flat).then_some(gradient)
    });
    let mut patch = vec![0u32; w * h];
    let mut gradients = Vec::new();
    let mut shaded = vec![NONE; w * h];
    for (pixels, gradient) in areas.iter().zip(found) {
        if let Some(g) = gradient {
            for &i in pixels {
                patch[i as usize] = gradients.len() as u32 + 1;
                shaded[i as usize] = gradients.len() as u32;
            }
            gradients.push(g);
        }
    }
    // Only now is it known which areas are shaded; their names come last, so
    // two of them never run into one.
    let merged = name(labels, palette, &shaded, gradients.len(), w, h);
    timing("gradients: done", started);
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

/// Run `job` on every item, spread over the cores.
fn each<I: Sync, T: Send>(items: &[I], job: impl Fn(&I) -> Option<T> + Sync) -> Vec<Option<T>> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out: Vec<std::sync::Mutex<Option<T>>> = items.iter().map(|_| Default::default()).collect();
    std::thread::scope(|scope| {
        for _ in 0..crate::parallel::threads().min(items.len()) {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                *out[i].lock().unwrap_or_else(|e| e.into_inner()) = job(item);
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

/// Bands that one gradient describes.
#[derive(Clone, Default)]
struct Region {
    samples: Vec<Sample>,
    /// How far the pixels are off the best that is known for them.
    error: f64,
    area: usize,
    /// Per neighbour: the length of the border and how much of it is smooth.
    near: BTreeMap<usize, [u32; 2]>,
    /// Counts the changes, so an old offer can be told from a new one.
    version: u32,
    gone: bool,
}

/// Two regions as one: the error of their common gradient, when it is good
/// enough to join them.
fn offer(a: &Region, b: &Region) -> Option<f64> {
    let samples = pool(a, b);
    let allowed = MAX_ERROR.max(1.15 * a.error.max(b.error));
    let (error, gradient) = best_upto(&samples, None, 0.5 * allowed)?;
    // Good on the whole is not enough: a small area has to fit as well.
    let fair = |r: &Region| off(&gradient, &r.samples) <= MAX_ERROR.max(1.15 * r.error) * 1.3;
    (error <= allowed && error < 0.9 * banded(&samples) && fair(a) && fair(b)).then_some(error)
}

/// Samples of both, as many of each as its size calls for.
fn pool(a: &Region, b: &Region) -> Vec<Sample> {
    let share = |r: &Region| {
        let want = LOOK as f64 * r.area as f64 / (a.area + b.area) as f64;
        let stride = (r.samples.len() as f64 / want.max(24.0)).max(1.0);
        let n = (r.samples.len() as f64 / stride) as usize;
        (0..n).map(|i| r.samples[(i as f64 * stride) as usize]).collect::<Vec<_>>()
    };
    let mut out = share(a);
    out.extend(share(b));
    out
}

/// Join the bands of every ramp, and give each joined area one label that none
/// of its neighbours has.
fn join(labels: &[i32], palette: &[Rgba], source: &Image, free: &[bool], least: usize) -> Vec<u32> {
    let started = std::time::Instant::now();
    let (w, h) = (source.width, source.height);
    let of: Vec<i32> = labels.iter().map(|&l| if l >= 0 && free[l as usize] { l } else { -1 }).collect();
    let all = areas(&of, w, h, false, 1);
    let (bands, crumbs): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| a.len() >= MIN_BAND);

    // The bands, and what they have in common with each other.
    let mut place = vec![NONE; w * h];
    for (n, band) in bands.iter().enumerate() {
        band.iter().for_each(|&i| place[i as usize] = n as u32);
    }
    let made = each(&bands, |band| {
        let mut samples = even_samples(band, labels, palette, source, LOOK);
        // A sliver along an edge has no even pixel, so all of them speak for it.
        if samples.len() * 3 < band.len().min(LOOK) {
            samples = band_samples(band, labels, palette, source, LOOK, |_| true);
        }
        let flat = banded(&samples);
        let error = best(&samples, None).map_or(flat, |b| b.0.min(flat));
        Some(Region { samples, error, area: band.len(), ..Region::default() })
    });
    let mut regions: Vec<Region> = made.into_iter().flatten().collect();
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            for j in [(x + 1 < w).then(|| i + 1), (y + 1 < h).then(|| i + w)].into_iter().flatten() {
                let (a, b) = (place[i], place[j]);
                if a != b && a != NONE && b != NONE {
                    let smooth = (step(source.pixels[i], source.pixels[j]) <= SMOOTH) as u32;
                    for (a, b) in [(a, b), (b, a)] {
                        let t = regions[a as usize].near.entry(b as usize).or_default();
                        *t = [t[0] + 1, t[1] + smooth];
                    }
                }
            }
        }
    }

    // Join the pair that fits best, again and again.
    let runs_on = |t: &[u32; 2]| t[0] >= MIN_TOUCH && t[1] * 10 >= t[0] * 7;
    let key = |error: f64| std::cmp::Reverse((error * 1e4) as u64);
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (a, r) in regions.iter().enumerate() {
        pairs.extend(r.near.iter().filter(|(&b, t)| b > a && runs_on(t)).map(|(&b, _)| (a, b)));
    }
    timing("gradients: bands", started);
    let offers = each(&pairs, |&(a, b)| offer(&regions[a], &regions[b]));
    let mut queue: BinaryHeap<_> =
        pairs.iter().zip(offers).filter_map(|(&(a, b), e)| Some((key(e?), a, b, 0, 0))).collect();
    let mut parent: Vec<usize> = (0..regions.len()).collect();
    let find = |parent: &[usize], mut i: usize| {
        while parent[i] != i {
            i = parent[i];
        }
        i
    };
    while let Some((_, a0, b0, va, vb)) = queue.pop() {
        let (a, b) = (find(&parent, a0), find(&parent, b0));
        if a == b {
            continue;
        }
        let (a, b) = (a.min(b), a.max(b));
        // One of them has grown since: judge the pair again when it comes up,
        // not every time a neighbour changes.
        if (a, b) != (a0, b0) || regions[a].version != va || regions[b].version != vb {
            if let Some(e) = offer(&regions[a], &regions[b]) {
                queue.push((key(e), a, b, regions[a].version, regions[b].version));
            }
            continue;
        }
        let other = std::mem::take(&mut regions[b]);
        let samples = pool(&regions[a], &other);
        regions[b].gone = true;
        parent[b] = a;
        let mut fresh = Vec::new();
        for (&n, t) in &other.near {
            regions[n].near.remove(&b);
            if n != a {
                if !regions[a].near.contains_key(&n) {
                    fresh.push(n);
                }
                let sum = regions[a].near.entry(n).or_default();
                *sum = [sum[0] + t[0], sum[1] + t[1]];
                let sum = *sum;
                regions[n].near.insert(a, sum);
            }
        }
        let r = &mut regions[a];
        r.error = best_upto(&samples, None, 0.5 * MAX_ERROR).map_or(f64::MAX, |b| b.0);
        r.samples = samples;
        r.area += other.area;
        r.version += 1;
        // Neighbours that were b's alone have never been asked.
        fresh.retain(|n| runs_on(&regions[a].near[n]));
        let offers: Vec<Option<f64>> = fresh.iter().map(|&n| offer(&regions[a], &regions[n])).collect();
        for (n, e) in fresh.into_iter().zip(offers) {
            if let Some(e) = e {
                let (a, b) = (a.min(n), a.max(n));
                queue.push((key(e), a, b, regions[a].version, regions[b].version));
            }
        }
    }
    let root: Vec<usize> = (0..parent.len())
        .map(|mut i| {
            while parent[i] != i {
                i = parent[i];
            }
            i
        })
        .collect();
    place.iter_mut().filter(|p| **p != NONE).for_each(|p| *p = root[*p as usize] as u32);

    // What each region looks like now. Without a gradient it stays as it was.
    let live: Vec<usize> = (0..regions.len()).filter(|&i| !regions[i].gone && regions[i].area >= least).collect();
    let ramps = each(&live, |&i| {
        let (error, g) = best(&regions[i].samples, None)?;
        (error < 0.9 * banded(&regions[i].samples)).then_some(g)
    });
    let mut ramp: HashMap<u32, Gradient> =
        live.iter().zip(ramps).filter_map(|(&i, g)| Some((i as u32, g?))).collect();
    if ramp.is_empty() {
        return vec![NONE; w * h];
    }
    timing("gradients: join", started);
    let rows: Vec<usize> = (0..h).collect();
    let means: Vec<[f32; 3]> =
        each(&rows, |&y| Some((y * w..(y + 1) * w).map(|i| mean_around(i, source)).collect::<Vec<_>>()))
            .into_iter()
            .flatten()
            .flatten()
            .collect();
    sweep(&crumbs, &mut place, &ramp, source, &means);
    for _ in 0..2 {
        shift_borders(&mut place, &ramp, source, &means);
        let mut pixels: HashMap<u32, Vec<u32>> = HashMap::new();
        for (i, p) in place.iter().enumerate().filter(|(_, p)| ramp.contains_key(p)) {
            pixels.entry(*p).or_default().push(i as u32);
        }
        let pixels: Vec<(u32, Vec<u32>)> = pixels.into_iter().collect();
        let again = each(&pixels, |(_, p)| {
            let samples = even_samples(p, labels, palette, source, 3000);
            Some(best(&samples, Some((p, w)))?.1)
        });
        for ((n, _), g) in pixels.iter().zip(again) {
            if let Some(g) = g {
                ramp.insert(*n, g);
            }
        }
    }
    timing("gradients: borders", started);
    split_bad(&mut place, &mut ramp, labels, palette, source, least);
    timing("gradients: split", started);
    place.iter_mut().filter(|p| !ramp.contains_key(p)).for_each(|p| *p = NONE);
    place
}

/// Not part of any band.
const NONE: u32 = u32::MAX;

/// A joined area that its bands describe much better each on their own goes
/// back to them: a busy photo is no sky.
fn split_bad(place: &mut [u32], ramp: &mut HashMap<u32, Gradient>, labels: &[i32], palette: &[Rgba], source: &Image, least: usize) {
    let (w, h) = (source.width, source.height);
    // Every band of every joined area, by its label.
    let mut pair: HashMap<(u32, i32), i32> = HashMap::new();
    let key: Vec<i32> = (0..w * h)
        .map(|i| match ramp.contains_key(&place[i]) {
            true => {
                let next = pair.len() as i32;
                *pair.entry((place[i], labels[i])).or_insert(next)
            }
            false => -1,
        })
        .collect();
    let mut of: HashMap<u32, Vec<Vec<u32>>> = HashMap::new();
    for part in areas(&key, w, h, false, 1) {
        of.entry(place[part[0] as usize]).or_default().push(part);
    }
    let of: Vec<(u32, Vec<Vec<u32>>)> = of.into_iter().filter(|(_, parts)| parts.len() > 1).collect();
    let verdicts = each(&of, |(n, parts)| {
        let all: Vec<u32> = parts.iter().flatten().copied().collect();
        let samples = even_samples(&all, labels, palette, source, 4 * LOOK);
        let joined = off(&ramp[n], &samples);
        let (mut sum, mut weight) = (0.0, 0.0);
        let mut fits = Vec::new();
        for part in parts {
            let found = (part.len() >= least).then(|| quick_fit(part, labels, palette, source)).flatten();
            let (error, g) = match found {
                Some((e, flat, g)) if flat > FLAT_ERROR && e < 0.9 * flat => (Some(e), Some(g)),
                Some((_, flat, _)) => (Some(flat), None),
                None => (None, None),
            };
            if let Some(e) = error {
                sum += part.len() as f64 * e * e;
                weight += part.len() as f64;
            }
            fits.push(g);
        }
        let apart = (sum / weight.max(1.0)).sqrt();
        (weight > 0.0 && joined > 1.2 * apart + 0.3).then_some(fits)
    });
    let mut next = ramp.keys().max().map_or(0, |k| k + 1);
    for ((n, parts), fits) in of.iter().zip(verdicts) {
        let Some(fits) = fits else { continue };
        ramp.remove(n);
        for (part, g) in parts.iter().zip(fits) {
            let to = match g {
                Some(g) => {
                    ramp.insert(next, g);
                    next += 1;
                    next - 1
                }
                None => NONE,
            };
            part.iter().for_each(|&i| place[i as usize] = to);
        }
    }
}

/// How far the samples are off a gradient.
fn off(g: &Gradient, samples: &[Sample]) -> f64 {
    let far = |s: &Sample| g.colour_at(s.x, s.y).iter().zip(s.c).map(|(g, c)| (g - c).powi(2)).sum::<f64>();
    (samples.iter().map(far).sum::<f64>() / (3 * samples.len().max(1)) as f64).sqrt()
}

/// Specks inside a ramp belong to it when its gradient has their colour.
fn sweep(crumbs: &[Vec<u32>], place: &mut [u32], ramp: &HashMap<u32, Gradient>, source: &Image, means: &[[f32; 3]]) {
    let (w, h) = (source.width, source.height);
    for crumb in crumbs {
        let mut near: BTreeMap<u32, [u32; 2]> = BTreeMap::new();
        for &i in crumb {
            let i = i as usize;
            let (x, y) = (i % w, i / w);
            let around = [(x > 0).then(|| i - 1), (x + 1 < w).then(|| i + 1), (y > 0).then(|| i - w), (y + 1 < h).then(|| i + w)];
            for j in around.into_iter().flatten().filter(|&j| ramp.contains_key(&place[j])) {
                let t = near.entry(place[j]).or_default();
                *t = [t[0] + 1, t[1] + (step(source.pixels[i], source.pixels[j]) <= SMOOTH) as u32];
            }
        }
        let Some((&n, t)) = near.iter().max_by_key(|(_, t)| t[0]) else { continue };
        if t[1] * 10 < t[0] * 7 {
            continue;
        }
        let g = &ramp[&n];
        let off: f64 = crumb.iter().map(|&i| miss(g, i as usize, w, means)).sum();
        if off / crumb.len() as f64 <= 3.0 * (2.0 * MAX_ERROR).powi(2) {
            crumb.iter().for_each(|&i| place[i as usize] = n);
        }
    }
}

/// How far a gradient is off around one pixel, squared. The mean of the pixel
/// and its neighbours stands for it, or noise would fray the border.
fn miss(g: &Gradient, i: usize, w: usize, means: &[[f32; 3]]) -> f64 {
    let c = g.colour_at((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
    (0..3).map(|k| (means[i][k] as f64 - c[k]).powi(2)).sum()
}

fn mean_around(i: usize, source: &Image) -> [f32; 3] {
    let (w, h) = (source.width, source.height);
    let (x, y) = (i % w, i / w);
    let mut sum = [0.0f64; 4];
    for ny in y.saturating_sub(1)..(y + 2).min(h) {
        for nx in x.saturating_sub(1)..(x + 2).min(w) {
            let p = source.pixels[ny * w + nx];
            if step(p, source.pixels[i]) <= 3 * SMOOTH {
                for (s, v) in sum.iter_mut().zip([p.r as f64, p.g as f64, p.b as f64, 1.0]) {
                    *s += v;
                }
            }
        }
    }
    [0, 1, 2].map(|k| (sum[k] / sum[3]) as f32)
}

/// Let every pixel at the border between two ramps go to the one that has its
/// colour. The border walks until both sides agree along it. It costs something
/// to have a neighbour on the other side, which keeps it short and smooth.
fn shift_borders(place: &mut [u32], ramp: &HashMap<u32, Gradient>, source: &Image, means: &[[f32; 3]]) {
    const ROUNDS: usize = 30;
    const SIDE: f64 = 5.0;
    let (w, h) = (source.width, source.height);
    // By number, faster than by key.
    let size = ramp.keys().max().map_or(0, |&k| k as usize + 1);
    let mut dense: Vec<Option<&Gradient>> = vec![None; size];
    ramp.iter().for_each(|(&k, g)| dense[k as usize] = Some(g));
    let ramp = |n: u32| dense.get(n as usize).copied().flatten();
    let around = |i: usize| {
        let (x, y) = ((i % w) as i64, (i / w) as i64);
        [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1i64)]
            .into_iter()
            .map(move |(dx, dy)| (x + dx, y + dy))
            .filter(move |&(x, y)| x >= 0 && y >= 0 && x < w as i64 && y < h as i64)
            .map(move |(x, y)| y as usize * w + x as usize)
    };
    let rows: Vec<usize> = (0..h).collect();
    let place_now = &*place;
    let found = each(&rows, |&y| {
        let row = (y * w..(y + 1) * w).filter(|&i| ramp(place_now[i]).is_some() && around(i).any(|j| place_now[j] != place_now[i]));
        Some(row.collect::<Vec<usize>>())
    });
    let mut front: Vec<usize> = found.into_iter().flatten().flatten().collect();
    for _ in 0..ROUNDS {
        let moves = each(&front.chunks(4096).collect::<Vec<_>>(), |part| {
            let mut moves = Vec::new();
            for &i in *part {
                let own = place[i];
                let Some(g) = ramp(own) else { continue };
                let other = |n: u32| around(i).filter(|&j| place[j] != n).count() as f64;
                let mut now = None;
                let mut to: Option<(f64, u32)> = None;
                for j in around(i).take(4) {
                    let n = place[j];
                    // Only across a smooth border: an edge of the picture is
                    // where it is.
                    if n == own || step(source.pixels[i], source.pixels[j]) > SMOOTH {
                        continue;
                    }
                    let Some(theirs) = ramp(n) else { continue };
                    let now = *now.get_or_insert_with(|| miss(g, i, w, means) + SIDE * other(own));
                    let then = miss(theirs, i, w, means) + SIDE * other(n);
                    if then < now && to.map_or(true, |t| then < t.0) {
                        to = Some((then, n));
                    }
                }
                moves.extend(to.map(|t| (i, t.1)));
            }
            Some(moves)
        });
        let mut next = Vec::new();
        for (i, n) in moves.into_iter().flatten().flatten() {
            place[i] = n;
            next.push(i);
            next.extend(around(i));
        }
        if next.is_empty() {
            break;
        }
        next.sort_unstable();
        next.dedup();
        front = next;
    }
}

/// Labels for the shaded areas: the colour most of it had, or the next best one
/// that no neighbour has, so that two areas side by side stay two. `shaded`
/// holds the number of every pixel's area, [`NONE`] outside.
fn name(labels: &[i32], palette: &[Rgba], shaded: &[u32], count: usize, w: usize, h: usize) -> Vec<i32> {
    let mut out = labels.to_vec();
    let mut colours = vec![vec![0u32; palette.len()]; count];
    // What touches an area: other areas, and labels.
    let mut near: Vec<(HashSet<u32>, HashSet<i32>)> = vec![Default::default(); count];
    for i in 0..w * h {
        let (x, y) = (i % w, i / w);
        let a = shaded[i];
        if a != NONE {
            colours[a as usize][labels[i] as usize] += 1;
        }
        let next = [(x + 1 < w, 1), (y + 1 < h, w), (x + 1 < w && y + 1 < h, w + 1), (x > 0 && y + 1 < h, w - 1)];
        for j in next.into_iter().filter(|n| n.0).map(|n| i + n.1) {
            let b = shaded[j];
            if a == b {
                continue;
            }
            for (a, b, l) in [(a, b, labels[j]), (b, a, labels[i])] {
                match (a, b) {
                    (NONE, _) => {}
                    (a, NONE) => drop(near[a as usize].1.insert(l)),
                    (a, b) => drop(near[a as usize].0.insert(b)),
                }
            }
        }
    }
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|&n| (std::cmp::Reverse(colours[n].iter().sum::<u32>()), n));
    let mut named: Vec<Option<i32>> = vec![None; count];
    for n in order {
        let count = &colours[n];
        let (areas, taken) = &near[n];
        let used: HashSet<i32> = areas.iter().filter_map(|&r| named[r as usize]).chain(taken.iter().copied()).collect();
        let most = (0..count.len()).max_by_key(|&l| (count[l], std::cmp::Reverse(l))).unwrap_or(0);
        let rank = |l: usize| (std::cmp::Reverse(count[l]), lab_distance(palette[l], palette[most]));
        let mut choice: Vec<usize> = (0..palette.len()).collect();
        choice.sort_by(|&a, &b| rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal));
        named[n] = Some(choice.into_iter().map(|l| l as i32).find(|l| !used.contains(l)).unwrap_or(most as i32));
    }
    for (o, &p) in out.iter_mut().zip(shaded) {
        if let Some(Some(l)) = named.get(p as usize) {
            *o = *l;
        }
    }
    out
}

/// A pixel to measure by: its place, its colour, and how far the flat colour is
/// off, squared.
#[derive(Clone, Copy)]
struct Sample {
    x: f64,
    y: f64,
    c: [f64; 3],
    flat: f64,
}

/// The error of the flat colours.
fn banded(samples: &[Sample]) -> f64 {
    (samples.iter().map(|s| s.flat).sum::<f64>() / (3 * samples.len().max(1)) as f64).sqrt()
}

/// Up to `most` pixels of an area. Only those inside the ramp count, not the
/// soft ones at its edges.
fn even_samples(pixels: &[u32], labels: &[i32], palette: &[Rgba], source: &Image, most: usize) -> Vec<Sample> {
    let (w, h) = (source.width, source.height);
    let even = |i: usize| {
        let (x, y) = (i % w, i / w);
        let p = source.pixels[i];
        p.a >= 250
            && [(x > 0, 1, false), (x + 1 < w, 1, true), (y > 0, w, false), (y + 1 < h, w, true)]
                .into_iter()
                .filter(|s| s.0)
                .all(|(_, d, up)| step(p, source.pixels[if up { i + d } else { i - d }]) <= SMOOTH)
    };
    band_samples(pixels, labels, palette, source, most, even)
}

fn band_samples(
    pixels: &[u32],
    labels: &[i32],
    palette: &[Rgba],
    source: &Image,
    most: usize,
    good: impl Fn(usize) -> bool,
) -> Vec<Sample> {
    let w = source.width;
    let pick = pixels.iter().step_by((pixels.len() / most).max(1)).map(|&i| i as usize).filter(|&i| good(i));
    pick.map(|i| {
        let (p, q) = (source.pixels[i], palette[labels[i] as usize]);
        let c = [p.r as f64, p.g as f64, p.b as f64];
        let flat = [q.r, q.g, q.b].iter().zip(c).map(|(&q, c)| (c - q as f64).powi(2)).sum();
        Sample { x: (i % w) as f64 + 0.5, y: (i / w) as f64 + 0.5, c, flat }
    })
    .collect()
}

/// The gradient that describes these pixels best: its error, the error of the
/// flat colours, and the gradient.
fn fit(pixels: &[u32], labels: &[i32], palette: &[Rgba], source: &Image) -> Option<(f64, f64, Gradient)> {
    const MOST: usize = 30_000;
    let samples = even_samples(pixels, labels, palette, source, MOST);
    let stride = (pixels.len() / MOST).max(1);
    if samples.len() * stride < MIN_AREA / 2 || samples.len() * 3 < pixels.len() / stride {
        return None;
    }
    let (error, gradient) = best(&samples, Some((pixels, source.width)))?;
    Some((error, banded(&samples), gradient))
}

/// [`fit`] from fewer pixels, to compare with.
fn quick_fit(pixels: &[u32], labels: &[i32], palette: &[Rgba], source: &Image) -> Option<(f64, f64, Gradient)> {
    let samples = even_samples(pixels, labels, palette, source, 4 * LOOK);
    if samples.len() < 24 {
        return None;
    }
    let (error, gradient) = best(&samples, None)?;
    Some((error, banded(&samples), gradient))
}

/// Straight or round, whichever describes the samples better. The ramp reaches
/// from end to end of the pixels of `whole`, or of the samples without them.
fn best(samples: &[Sample], whole: Option<(&[u32], usize)>) -> Option<(f64, Gradient)> {
    best_upto(samples, whole, 0.0)
}

/// [`best`], but a straight ramp that is off by no more than `enough` is taken
/// without looking for a round one.
fn best_upto(samples: &[Sample], whole: Option<(&[u32], usize)>, enough: f64) -> Option<(f64, Gradient)> {
    let reach = |place: &dyn Fn(f64, f64) -> f64| {
        let wider = |(lo, hi): (f64, f64), t: f64| (lo.min(t), hi.max(t));
        let none = (f64::MAX, f64::MIN);
        match whole {
            Some((pixels, w)) => pixels
                .iter()
                .map(|&i| place((i as usize % w) as f64 + 0.5, (i as usize / w) as f64 + 0.5))
                .fold(none, wider),
            None => samples.iter().map(|s| place(s.x, s.y)).fold(none, wider),
        }
    };
    let mut best: Option<(f64, Gradient)> = None;
    if let Some((dx, dy)) = direction(samples) {
        let place = move |x: f64, y: f64| x * dx + y * dy;
        let (lo, hi) = reach(&place);
        let (error, stops) = profile(samples, &place, lo, hi);
        let n = samples.len() as f64;
        let (mx, my) = samples.iter().fold((0.0, 0.0), |m, s| (m.0 + s.x / n, m.1 + s.y / n));
        let at = |t: f64| (mx + (t - place(mx, my)) * dx, my + (t - place(mx, my)) * dy);
        let ((x1, y1), (x2, y2)) = (at(lo), at(hi));
        best = Some((error, Gradient { shape: Shape::Linear { x1, y1, x2, y2 }, stops }));
    }
    if best.as_ref().is_some_and(|b| b.0 <= enough && b.1.stops.len() > 1) {
        return best;
    }
    // The centre is found as well from a part of the samples.
    let few: Vec<Sample> = samples.iter().step_by(samples.len().div_ceil(2500).max(1)).copied().collect();
    if let Some((cx, cy)) = better_centre(&few, direction(&few)) {
        let place = move |x: f64, y: f64| (x - cx).hypot(y - cy);
        let (_, r) = reach(&place);
        let (error, stops) = profile(samples, &place, 0.0, r);
        // A straight ramp is also a circle of endless size; keep it simple.
        if best.as_ref().map_or(true, |b| error < 0.8 * b.0) {
            best = Some((error, Gradient { shape: Shape::Radial { cx, cy, r }, stops }));
        }
        // Neither fits: maybe a glow on a ramp, round near its middle and
        // straight far from it.
        let along = direction(&few);
        if let (Some((error, _)), Some(along)) = (&best, along) {
            if *error > enough.max(FOCAL_FROM) {
                if let Some((f, d)) = focal_shape(&few, (cx, cy), along) {
                    let place = move |x: f64, y: f64| focal_position((x - f.0, y - f.1), d, 1.0);
                    let (_, hi) = reach(&place);
                    let (e, stops) = profile(samples, &place, 0.0, hi);
                    if e < 0.8 * *error {
                        let (cx, cy, r) = (f.0 + d.0 * hi, f.1 + d.1 * hi, hi);
                        best = Some((e, Gradient { shape: Shape::Focal { cx, cy, r, fx: f.0, fy: f.1 }, stops }));
                    }
                }
            }
        }
    }
    best.filter(|b| b.1.stops.len() > 1)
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
    // Enough samples in each cell to see a slope.
    let across = ((samples.len() as f64 / 24.0).sqrt() as usize).clamp(3, 10);
    let size = ((x1 - x0).max(y1 - y0) / across as f64).max(1.0);
    let mut cells: Vec<Vec<&Sample>> = (0..(across + 1) * (across + 1)).map(|_| Vec::new()).collect();
    for s in samples {
        let (cx, cy) = (((s.x - x0) / size) as usize, ((s.y - y0) / size) as usize);
        cells[cy.min(across) * (across + 1) + cx.min(across)].push(s);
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

/// Straight and round ramps that are this far off try a focal one.
const FOCAL_FROM: f64 = 1.2;

/// The focus and the way to the centre (for a radius of 1) of the focal ramp
/// that fits best, searched from a first guess of the focus and the direction
/// of the slope.
fn focal_shape(samples: &[Sample], focus: (f64, f64), (ux, uy): (f64, f64)) -> Option<((f64, f64), (f64, f64))> {
    if samples.len() < 24 {
        return None;
    }
    let rate = |f: (f64, f64), d: (f64, f64)| {
        let place = |s: &Sample| focal_position((s.x - f.0, s.y - f.1), d, 1.0);
        (spread(samples, place), (f, d))
    };
    type Rated = (f64, ((f64, f64), (f64, f64)));
    let better = |a: Rated, b: Rated| if b.0 < a.0 { b } else { a };
    let mut best: Option<Rated> = None;
    for sign in [1.0, -1.0] {
        for e in [0.3, 0.6, 0.8, 0.9, 0.95, 0.98] {
            let found = rate(focus, (ux * sign * e, uy * sign * e));
            best = Some(best.map_or(found, |b| better(b, found)));
        }
    }
    let mut best = best?;
    let n = samples.len() as f64;
    let (mx, my) = samples.iter().fold((0.0, 0.0), |m, s| (m.0 + s.x / n, m.1 + s.y / n));
    let size = samples.iter().map(|s| (s.x - mx).hypot(s.y - my)).fold(1.0, f64::max);
    let mut step = 0.2 * size;
    for _ in 0..9 {
        let ((fx, fy), d) = best.1;
        let e = d.0.hypot(d.1);
        let (ux, uy) = (d.0 / e, d.1 / e);
        let tighter = (1.0 - (1.0 - e) * 0.6).min(0.995);
        let looser = (1.0 - (1.0 - e) * 1.6).max(0.05);
        let next = [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)]
            .into_iter()
            .map(|(a, b)| rate((fx + a, fy + b), d))
            .chain([tighter, looser].map(|e| rate((fx, fy), (ux * e, uy * e))))
            .fold(best, better);
        if next.0 >= best.0 {
            step *= 0.5;
        }
        best = next;
    }
    Some(best.1)
}

/// How far the pixels are off a ramp, quickly: what is left after every step
/// along it has its own mean colour.
fn spread(samples: &[Sample], place: impl Fn(&Sample) -> f64) -> f64 {
    let far = &place;
    let (lo, hi) = samples.iter().fold((f64::MAX, f64::MIN), |(lo, hi), s| (lo.min(far(s)), hi.max(far(s))));
    let count = (samples.len() / 10).clamp(2, BINS);
    let scale = count as f64 / (hi - lo).max(1e-9);
    let mut rings = [[0.0f64; 4]; BINS];
    let mut all = 0.0;
    for s in samples {
        let ring = &mut rings[(((far(s) - lo) * scale) as usize).min(count - 1)];
        ring[0] += 1.0;
        for k in 0..3 {
            ring[k + 1] += s.c[k];
            all += s.c[k] * s.c[k];
        }
    }
    let explained: f64 = rings.iter().filter(|r| r[0] > 0.0).map(|r| (r[1] * r[1] + r[2] * r[2] + r[3] * r[3]) / r[0]).sum();
    ((all - explained).max(0.0) / (3 * samples.len()) as f64).sqrt()
}

/// How far the pixels are off a ramp around a centre, quickly: what is left
/// after every ring has its own mean colour.
fn ring_error(samples: &[Sample], (cx, cy): (f64, f64)) -> f64 {
    spread(samples, |s| (s.x - cx).hypot(s.y - cy))
}

/// The centre, searched for: the slopes give the first guess, and points ahead
/// of and behind the ramp are more, because the lines of a slightly bent ramp
/// meet far outside of it.
fn better_centre(samples: &[Sample], along: Option<(f64, f64)>) -> Option<(f64, f64)> {
    let n = samples.len() as f64;
    if n < 24.0 {
        return centre(samples);
    }
    let (mx, my) = samples.iter().fold((0.0, 0.0), |m, s| (m.0 + s.x / n, m.1 + s.y / n));
    let size = samples.iter().map(|s| (s.x - mx).hypot(s.y - my)).fold(1.0, f64::max);
    let mut guesses: Vec<(f64, f64)> = centre(samples).into_iter().collect();
    if let Some((dx, dy)) = along {
        let ways = [0.0, 0.7, -0.7, 1.5, -1.5, 4.0, -4.0];
        guesses.extend(ways.map(|k| (mx + dx * size * k, my + dy * size * k)));
    }
    let rate = |c: (f64, f64)| (ring_error(samples, c), c);
    let better = |a: (f64, (f64, f64)), b: (f64, (f64, f64))| if b.0 < a.0 { b } else { a };
    let mut best = guesses.into_iter().map(rate).reduce(better)?;
    let mut step = 0.35 * (best.1 .0 - mx).hypot(best.1 .1 - my).max(0.5 * size);
    for _ in 0..9 {
        let (x, y) = best.1;
        let next = [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)]
            .into_iter()
            .map(|(a, b)| rate((x + a, y + b)))
            .fold(best, better);
        if next.0 >= best.0 {
            step *= 0.5;
        }
        best = next;
    }
    Some(best.1)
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

    /// The focal ramp is what an SVG viewer draws for `fx`/`fy`: 0 at the
    /// focus, 1 on the circle, and the same `t` all along each circle between.
    #[test]
    fn a_focal_ramp_runs_from_the_focus_to_the_circle() {
        let shape = Shape::Focal { cx: 120.0, cy: 140.0, r: 110.0, fx: 95.0, fy: 60.0 };
        assert!(shape.position(95.0, 60.0).abs() < 1e-9);
        for k in 0..12 {
            let a = k as f64 * std::f64::consts::TAU / 12.0;
            let (x, y) = (120.0 + 110.0 * a.cos(), 140.0 + 110.0 * a.sin());
            assert!((shape.position(x, y) - 1.0).abs() < 1e-9, "{k}");
            // Half way: the circle of half the radius around the middle.
            let (x, y) = (107.5 + 55.0 * a.cos(), 100.0 + 55.0 * a.sin());
            assert!((shape.position(x, y) - 0.5).abs() < 1e-9, "{k}");
        }
    }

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
        let s = shade(&labels, &palette, &img, &[false; 64]).expect("a ramp");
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
        let s = shade(&labels, &palette, &img, &[false; 64]).expect("a ramp");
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
        assert!(shade(&labels, &palette, &img, &[false; 64]).is_none());
    }

    #[test]
    fn a_changed_colour_is_not_folded_back() {
        let (img, labels, mut palette) = bands(120, 90, 2, |x, _| Some(x / 120.0));
        assert!(shade(&labels, &palette, &img, &[false; 64]).is_some());
        palette[0] = Rgba::new(0, 200, 0, 255);
        let s = shade(&labels, &palette, &img, &[false; 64]).expect("the other half is still shaded");
        assert_eq!((s.patch[0], s.patch[119]), (0, 1));
    }

    #[test]
    fn two_ramps_get_two_gradients() {
        let (img, labels, palette) = bands(200, 60, 4, |x, y| match x {
            x if x < 90.0 => Some(x / 90.0),
            x if x > 110.0 => Some(y / 60.0),
            _ => None,
        });
        let s = shade(&labels, &palette, &img, &[false; 64]).expect("ramps");
        assert_eq!(s.gradients.len(), 2);
        assert_ne!(s.patch[0], s.patch[199]);
        assert_eq!((s.labels[100], s.patch[100]), (4, 0));
    }
}
