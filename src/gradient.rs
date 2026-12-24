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

use std::collections::{BTreeMap, BinaryHeap};

use crate::areas::{Area, Areas, NONE};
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
            Shape::Radial { cx, cy, r } => ((x - cx) * (x - cx) + (y - cy) * (y - cy)).sqrt() / r.max(1e-9),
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
    let areas = Areas::connected(&key, w, h, true, least);
    let found = each(&areas.list(), |area| {
        let (error, flat, gradient) = fit(area, labels, palette, source)?;
        (flat > FLAT_ERROR && error < 0.9 * flat).then_some(gradient)
    });
    let mut patch = vec![0u32; w * h];
    let mut gradients = Vec::new();
    let mut shaded = vec![NONE; w * h];
    for (area, gradient) in areas.list().iter().zip(found) {
        if let Some(g) = gradient {
            area.paint(&mut patch, gradients.len() as u32 + 1);
            area.paint(&mut shaded, gradients.len() as u32);
            gradients.push(g);
        }
    }
    // Only now is it known which areas are shaded; their names come last, so
    // two of them never run into one.
    let merged = name(labels, palette, &shaded, gradients.len(), w, h);
    timing("gradients: done", started);
    (!gradients.is_empty()).then_some(Shading { labels: merged, patch, gradients })
}

/// Run `job` on every item, spread over the cores.
fn each<I: Sync, T: Send>(items: &[I], job: impl Fn(&I) -> Option<T> + Sync) -> Vec<Option<T>> {
    if items.len() < 2 {
        return items.iter().map(job).collect();
    }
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
    samples: Samples,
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
    (error <= allowed && error < 0.9 * samples.banded() && fair(a) && fair(b)).then_some(error)
}

/// Samples of both, as many of each as its size calls for.
fn pool(a: &Region, b: &Region) -> Samples {
    let mut out = Samples::default();
    for r in [a, b] {
        let want = LOOK as f64 * r.area as f64 / (a.area + b.area) as f64;
        let stride = (r.samples.len() as f64 / want.max(24.0)).max(1.0);
        let n = (r.samples.len() as f64 / stride) as usize;
        out.take_from(&r.samples, (0..n).map(|i| (i as f64 * stride) as usize));
    }
    out
}

/// Join the bands of every ramp, and give each joined area one label that none
/// of its neighbours has.
fn join(labels: &[i32], palette: &[Rgba], source: &Image, free: &[bool], least: usize) -> Vec<u32> {
    let started = std::time::Instant::now();
    let (w, h) = (source.width, source.height);
    let of: Vec<i32> = labels.iter().map(|&l| if l >= 0 && free[l as usize] { l } else { -1 }).collect();
    let all = Areas::connected(&of, w, h, false, 1);
    let (bands, crumbs): (Vec<_>, Vec<_>) = all.list().into_iter().partition(|a| a.size >= MIN_BAND);

    // The bands, and what they have in common with each other.
    let mut place = vec![NONE; w * h];
    for (n, band) in bands.iter().enumerate() {
        band.paint(&mut place, n as u32);
    }
    let made = each(&bands, |band| {
        let mut samples = even_samples(band, labels, palette, source, LOOK);
        // A sliver along an edge has no even pixel, so all of them speak for it.
        if samples.len() * 3 < band.size.min(LOOK) {
            samples = Samples::of(&band.pick(LOOK), labels, palette, source);
        }
        let flat = samples.banded();
        let error = best(&samples, None).map_or(flat, |b| b.0.min(flat));
        Some(Region { samples, error, area: band.size, ..Region::default() })
    });
    let mut regions: Vec<Region> = made.into_iter().flatten().collect();
    let rows: Vec<usize> = (0..h).collect();
    let touches = each(&rows.chunks(64).collect::<Vec<_>>(), |rows| {
        // Two bands side by side, and whether the step between them is smooth.
        let mut found: Vec<(u32, u32, bool)> = Vec::new();
        for &y in *rows {
            for x in 0..w {
                let i = y * w + x;
                let a = place[i];
                if a == NONE {
                    continue;
                }
                for (inside, j) in [(x + 1 < w, i + 1), (y + 1 < h, i + w)] {
                    if inside && place[j] != a && place[j] != NONE {
                        let b = place[j];
                        found.push((a.min(b), a.max(b), step(source.pixels[i], source.pixels[j]) <= SMOOTH));
                    }
                }
            }
        }
        found.sort_unstable();
        Some(found)
    });
    for found in touches.into_iter().flatten() {
        for same in pairs_in(&found) {
            let (a, b, _) = same[0];
            let smooth = same.iter().filter(|t| t.2).count() as u32;
            for (a, b) in [(a, b), (b, a)] {
                let t = regions[a as usize].near.entry(b as usize).or_default();
                *t = [t[0] + same.len() as u32, t[1] + smooth];
            }
        }
    }

    // Join the pair that fits best, again and again.
    const AHEAD: usize = 16;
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
    loop {
        // One of a pair has grown since: judge it again when it comes up, not
        // every time a neighbour changes. The next few are judged with it, side
        // by side, because most of them have the same story.
        let mut stale: Vec<(usize, usize)> = Vec::new();
        let mut next = None;
        while let Some(top) = queue.pop() {
            let (_, a0, b0, va, vb) = top;
            let (a, b) = (find(&parent, a0), find(&parent, b0));
            let (a, b) = (a.min(b), a.max(b));
            if a == b || stale.contains(&(a, b)) {
                continue;
            }
            if (a, b) == (a0, b0) && regions[a].version == va && regions[b].version == vb {
                next = Some(top);
                break;
            }
            stale.push((a, b));
            if stale.len() == AHEAD {
                break;
            }
        }
        if !stale.is_empty() {
            queue.extend(next);
            let offers = each(&stale, |&(a, b)| offer(&regions[a], &regions[b]));
            for (&(a, b), e) in stale.iter().zip(offers) {
                if let Some(e) = e {
                    queue.push((key(e), a, b, regions[a].version, regions[b].version));
                }
            }
            continue;
        }
        let Some((std::cmp::Reverse(error), a, b, _, _)) = next else { break };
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
        r.error = error as f64 / 1e4;
        r.samples = samples;
        r.area += other.area;
        r.version += 1;
        // Neighbours that were b's alone have never been asked.
        fresh.retain(|n| runs_on(&regions[a].near[n]));
        let offers = each(&fresh, |&n| offer(&regions[a], &regions[n]));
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
        (error < 0.9 * regions[i].samples.banded()).then_some(g)
    });
    let mut ramp: Vec<Option<Gradient>> = vec![None; regions.len()];
    live.iter().zip(ramps).for_each(|(&i, g)| ramp[i] = g);
    if ramp.iter().all(|g| g.is_none()) {
        return vec![NONE; w * h];
    }
    timing("gradients: join", started);
    sweep(&crumbs, &mut place, &ramp, source);
    for _ in 0..2 {
        shift_borders(&mut place, &ramp, source);
        let shaded: Vec<u32> = place.iter().map(|&p| if known(&ramp, p).is_some() { p } else { NONE }).collect();
        let found = Areas::of_values(&shaded, w, ramp.len());
        let again = each(&found.list(), |area| {
            let samples = even_samples(area, labels, palette, source, 3000);
            Some(best(&samples, Some(&area.ends(w)))?.1)
        });
        for (old, new) in ramp.iter_mut().zip(again) {
            if new.is_some() {
                *old = new;
            }
        }
    }
    timing("gradients: borders", started);
    split_bad(&mut place, &mut ramp, labels, palette, source, least);
    timing("gradients: split", started);
    place.iter_mut().filter(|p| known(&ramp, **p).is_none()).for_each(|p| *p = NONE);
    place
}

/// The gradient of a place, when it has one.
fn known(ramp: &[Option<Gradient>], place: u32) -> Option<&Gradient> {
    ramp.get(place as usize)?.as_ref()
}

/// The same two bands, again and again: one slice for each pair.
fn pairs_in(found: &[(u32, u32, bool)]) -> impl Iterator<Item = &[(u32, u32, bool)]> {
    let mut rest = found;
    std::iter::from_fn(move || {
        let first = rest.first()?;
        let n = rest.iter().take_while(|t| (t.0, t.1) == (first.0, first.1)).count();
        let (same, more) = rest.split_at(n);
        rest = more;
        Some(same)
    })
}

/// A joined area that its bands describe much better each on their own goes
/// back to them: a busy photo is no sky.
fn split_bad(place: &mut [u32], ramp: &mut Vec<Option<Gradient>>, labels: &[i32], palette: &[Rgba], source: &Image, least: usize) {
    let (w, h) = (source.width, source.height);
    // Every band of every joined area, by its label.
    let key: Vec<i32> = place
        .iter()
        .zip(labels)
        .map(|(&p, &l)| if known(ramp, p).is_some() { p as i32 * palette.len() as i32 + l } else { -1 })
        .collect();
    let bands = Areas::connected(&key, w, h, false, 1);
    let mut of: Vec<Vec<Area>> = vec![Vec::new(); ramp.len()];
    for band in bands.list() {
        of[place[band.runs[0].0 as usize] as usize].push(band);
    }
    let of: Vec<(usize, Vec<Area>)> = of.into_iter().enumerate().filter(|(_, parts)| parts.len() > 1).collect();
    let verdicts = each(&of, |(n, parts)| {
        let runs: Vec<(u32, u32)> = parts.iter().flat_map(|p| p.runs).copied().collect();
        let all = Area { runs: &runs, size: parts.iter().map(|p| p.size).sum() };
        let samples = even_samples(&all, labels, palette, source, 4 * LOOK);
        let joined = off(ramp[*n].as_ref()?, &samples);
        let (mut sum, mut weight) = (0.0, 0.0);
        let mut fits = Vec::new();
        for part in parts {
            let found = (part.size >= least).then(|| quick_fit(part, labels, palette, source)).flatten();
            let (error, g) = match found {
                Some((e, flat, g)) if flat > FLAT_ERROR && e < 0.9 * flat => (Some(e), Some(g)),
                Some((_, flat, _)) => (Some(flat), None),
                None => (None, None),
            };
            if let Some(e) = error {
                sum += part.size as f64 * e * e;
                weight += part.size as f64;
            }
            fits.push(g);
        }
        let apart = (sum / weight.max(1.0)).sqrt();
        (weight > 0.0 && joined > 1.2 * apart + 0.3).then_some(fits)
    });
    for ((n, parts), fits) in of.iter().zip(verdicts) {
        let Some(fits) = fits else { continue };
        ramp[*n] = None;
        for (part, g) in parts.iter().zip(fits) {
            let to = if g.is_some() { ramp.len() as u32 } else { NONE };
            if g.is_some() {
                ramp.push(g);
            }
            part.paint(place, to);
        }
    }
}

/// How far the samples are off a gradient.
fn off(g: &Gradient, samples: &Samples) -> f64 {
    let mut sum = 0.0;
    for ((x, y), c) in samples.x.iter().zip(&samples.y).zip(&samples.c) {
        let g = g.colour_at(*x as f64, *y as f64);
        sum += (0..3).map(|k| (g[k] - c[k] as f64).powi(2)).sum::<f64>();
    }
    (sum / (3 * samples.len().max(1)) as f64).sqrt()
}

/// Specks inside a ramp belong to it when its gradient has their colour.
fn sweep(crumbs: &[Area], place: &mut [u32], ramp: &[Option<Gradient>], source: &Image) {
    let (w, h) = (source.width, source.height);
    let mut near: Vec<(u32, [u32; 2])> = Vec::new();
    for crumb in crumbs {
        near.clear();
        for i in crumb.pixels() {
            let (x, y) = (i % w, i / w);
            for (inside, j) in [(x > 0, i.wrapping_sub(1)), (x + 1 < w, i + 1), (y > 0, i.wrapping_sub(w)), (y + 1 < h, i + w)] {
                if !inside || known(ramp, place[j]).is_none() {
                    continue;
                }
                let smooth = (step(source.pixels[i], source.pixels[j]) <= SMOOTH) as u32;
                match near.iter_mut().find(|t| t.0 == place[j]) {
                    Some((_, t)) => *t = [t[0] + 1, t[1] + smooth],
                    None => near.push((place[j], [1, smooth])),
                }
            }
        }
        let Some(&(n, t)) = near.iter().max_by_key(|(n, t)| (t[0], *n)) else { continue };
        if t[1] * 10 < t[0] * 7 {
            continue;
        }
        let Some(g) = known(ramp, n) else { continue };
        let off: f64 = crumb.pixels().map(|i| miss(g, i, w, mean_around(i, source))).sum();
        if off / crumb.size as f64 <= 3.0 * (2.0 * MAX_ERROR).powi(2) {
            crumb.paint(place, n);
        }
    }
}

/// How far a gradient is off around one pixel, squared. The mean of the pixel
/// and its neighbours stands for it, or noise would fray the border.
fn miss(g: &Gradient, i: usize, w: usize, mean: [f64; 3]) -> f64 {
    let c = g.colour_at((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
    (0..3).map(|k| (mean[k] - c[k]).powi(2)).sum()
}

fn mean_around(i: usize, source: &Image) -> [f64; 3] {
    let (w, h) = (source.width, source.height);
    let (x, y) = (i % w, i / w);
    let own = source.pixels[i];
    let mut sum = [0u32; 4];
    for ny in y.saturating_sub(1)..(y + 2).min(h) {
        for p in &source.pixels[ny * w + x.saturating_sub(1)..ny * w + (x + 2).min(w)] {
            if step(*p, own) <= 3 * SMOOTH {
                sum[0] += p.r as u32;
                sum[1] += p.g as u32;
                sum[2] += p.b as u32;
                sum[3] += 1;
            }
        }
    }
    [0, 1, 2].map(|k| sum[k] as f64 / sum[3] as f64)
}

/// The pixels around one: first the four that share a side with it.
fn around(i: usize, w: usize, h: usize) -> impl Iterator<Item = usize> {
    let (x, y) = (i % w, i / w);
    let (l, r, t, b) = (x > 0, x + 1 < w, y > 0, y + 1 < h);
    let row = w;
    [
        (r, i + 1),
        (l, i.wrapping_sub(1)),
        (b, i + row),
        (t, i.wrapping_sub(row)),
        (r && b, i + row + 1),
        (r && t, (i + 1).wrapping_sub(row)),
        (l && b, (i + row).wrapping_sub(1)),
        (l && t, i.wrapping_sub(row + 1)),
    ]
    .into_iter()
    .filter(|n| n.0)
    .map(|n| n.1)
}

/// Let every pixel at the border between two ramps go to the one that has its
/// colour. The border walks until both sides agree along it. It costs something
/// to have a neighbour on the other side, which keeps it short and smooth.
fn shift_borders(place: &mut [u32], ramp: &[Option<Gradient>], source: &Image) {
    const ROUNDS: usize = 30;
    const SIDE: f64 = 5.0;
    let (w, h) = (source.width, source.height);
    let place_now = &*place;
    let found = crate::parallel::spans(h, w, |rows| {
        let mut front = Vec::new();
        for y in rows {
            for x in 0..w {
                let i = y * w + x;
                let own = place_now[i];
                // Only a border that runs along a side can walk.
                let side = (x > 0 && place_now[i - 1] != own)
                    || (x + 1 < w && place_now[i + 1] != own)
                    || (y > 0 && place_now[i - w] != own)
                    || (y + 1 < h && place_now[i + w] != own);
                if side && known(ramp, own).is_some() {
                    front.push(i);
                }
            }
        }
        front
    });
    let mut front: Vec<usize> = found.concat();
    // The round a pixel was last put on the list.
    let mut listed = vec![0u8; w * h];
    for round in 1..=ROUNDS as u8 {
        let moves = crate::parallel::spans(front.len(), 32, |part| {
            let mut moves = Vec::new();
            for &i in &front[part] {
                let own = place[i];
                let Some(g) = known(ramp, own) else { continue };
                let other = |n: u32| around(i, w, h).filter(|&j| place[j] != n).count() as f64;
                let mut now = None;
                let mut to: Option<(f64, u32)> = None;
                for j in around(i, w, h).take(4) {
                    let n = place[j];
                    // Only across a smooth border: an edge of the picture is
                    // where it is.
                    if n == own || step(source.pixels[i], source.pixels[j]) > SMOOTH {
                        continue;
                    }
                    let Some(theirs) = known(ramp, n) else { continue };
                    let (mean, now) = *now.get_or_insert_with(|| {
                        let mean = mean_around(i, source);
                        (mean, miss(g, i, w, mean) + SIDE * other(own))
                    });
                    let then = miss(theirs, i, w, mean) + SIDE * other(n);
                    if then < now && to.map_or(true, |t| then < t.0) {
                        to = Some((then, n));
                    }
                }
                moves.extend(to.map(|t| (i, t.1)));
            }
            moves
        });
        let mut next = Vec::new();
        for (i, n) in moves.into_iter().flatten() {
            place[i] = n;
            for j in around(i, w, h).chain([i]) {
                if listed[j] != round {
                    listed[j] = round;
                    next.push(j);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        front = next;
    }
}

/// Labels for the shaded areas: the colour most of it had, or the next best one
/// that no neighbour has, so that two areas side by side stay two. `shaded`
/// holds the number of every pixel's area, [`NONE`] outside.
fn name(labels: &[i32], palette: &[Rgba], shaded: &[u32], count: usize, w: usize, h: usize) -> Vec<i32> {
    let mut out = labels.to_vec();
    let mut colours = vec![vec![0u32; palette.len()]; count];
    // What touches an area: other areas, and labels. The same two meet at one
    // pixel after the other, so only a change is written down.
    let found = crate::parallel::spans(h, w, |rows| {
        let mut colours = vec![0u32; palette.len() * count];
        let mut areas: Vec<(u32, u32)> = Vec::new();
        let mut taken: Vec<(u32, i32)> = Vec::new();
        for y in rows {
            for x in 0..w {
                let i = y * w + x;
                let a = shaded[i];
                if a != NONE {
                    colours[a as usize * palette.len() + labels[i] as usize] += 1;
                }
                let (right, below) = (x + 1 < w, y + 1 < h);
                let near = [(right, 1), (below, w), (right && below, w + 1), (x > 0 && below, w.wrapping_sub(1))];
                for (inside, d) in near {
                    if !inside || shaded[i + d] == a {
                        continue;
                    }
                    let (j, b) = (i + d, shaded[i + d]);
                    for (a, b, l) in [(a, b, labels[j]), (b, a, labels[i])] {
                        if a == NONE {
                        } else if b == NONE {
                            if taken.last() != Some(&(a, l)) {
                                taken.push((a, l));
                            }
                        } else if !areas[areas.len().saturating_sub(2)..].contains(&(a, b)) {
                            areas.push((a, b));
                        }
                    }
                }
            }
        }
        areas.sort_unstable();
        areas.dedup();
        taken.sort_unstable();
        taken.dedup();
        (colours, areas, taken)
    });
    let (mut areas, mut taken) = (Vec::new(), Vec::new());
    for (some, a, t) in found {
        for (n, some) in some.chunks(palette.len()).enumerate() {
            colours[n].iter_mut().zip(some).for_each(|(c, s)| *c += s);
        }
        areas.extend(a);
        taken.extend(t);
    }
    areas.sort_unstable();
    areas.dedup();
    taken.sort_unstable();
    taken.dedup();
    let areas_of = |n: u32| &areas[areas.partition_point(|t| t.0 < n)..areas.partition_point(|t| t.0 <= n)];
    let taken_of = |n: u32| &taken[taken.partition_point(|t| t.0 < n)..taken.partition_point(|t| t.0 <= n)];
    let mut order: Vec<usize> = (0..count).collect();
    order.sort_by_key(|&n| (std::cmp::Reverse(colours[n].iter().sum::<u32>()), n));
    let mut named: Vec<Option<i32>> = vec![None; count];
    for n in order {
        let count = &colours[n];
        let mut used = vec![false; palette.len()];
        let others = areas_of(n as u32).iter().filter_map(|t| named[t.1 as usize]);
        for l in others.chain(taken_of(n as u32).iter().map(|t| t.1)) {
            if l >= 0 {
                used[l as usize] = true;
            }
        }
        let most = (0..count.len()).max_by_key(|&l| (count[l], std::cmp::Reverse(l))).unwrap_or(0);
        let rank = |l: usize| (std::cmp::Reverse(count[l]), lab_distance(palette[l], palette[most]));
        let mut choice: Vec<usize> = (0..palette.len()).collect();
        choice.sort_by(|&a, &b| rank(a).partial_cmp(&rank(b)).unwrap_or(std::cmp::Ordering::Equal));
        named[n] = Some(choice.into_iter().map(|l| l as i32).find(|&l| !used[l as usize]).unwrap_or(most as i32));
    }
    for (o, &p) in out.iter_mut().zip(shaded) {
        if let Some(Some(l)) = named.get(p as usize) {
            *o = *l;
        }
    }
    out
}

/// Pixels to measure by: their places, their colours, and how far the flat
/// colour is off, squared. One list for each value, so that a loop over them
/// works on several at once.
#[derive(Clone, Default)]
struct Samples {
    x: Vec<f32>,
    y: Vec<f32>,
    c: Vec<[f32; 3]>,
    flat: Vec<f32>,
}

impl Samples {
    fn of(pixels: &[usize], labels: &[i32], palette: &[Rgba], source: &Image) -> Samples {
        let w = source.width;
        let colour = |p: Rgba| [p.r as f32, p.g as f32, p.b as f32];
        let mut out = Samples::default();
        for &i in pixels {
            let (c, q) = (colour(source.pixels[i]), colour(palette[labels[i] as usize]));
            out.x.push((i % w) as f32 + 0.5);
            out.y.push((i / w) as f32 + 0.5);
            out.c.push(c);
            out.flat.push((0..3).map(|k| (c[k] - q[k]).powi(2)).sum());
        }
        out
    }

    fn len(&self) -> usize {
        self.x.len()
    }

    fn take_from(&mut self, from: &Samples, which: impl Iterator<Item = usize>) {
        for i in which {
            self.x.push(from.x[i]);
            self.y.push(from.y[i]);
            self.c.push(from.c[i]);
            self.flat.push(from.flat[i]);
        }
    }

    /// The error of the flat colours.
    fn banded(&self) -> f64 {
        (self.flat.iter().map(|&f| f as f64).sum::<f64>() / (3 * self.len().max(1)) as f64).sqrt()
    }
}

/// Up to `most` pixels of an area. Only those inside the ramp count, not the
/// soft ones at its edges.
fn even_samples(area: &Area, labels: &[i32], palette: &[Rgba], source: &Image, most: usize) -> Samples {
    let (w, h) = (source.width, source.height);
    let even = |&i: &usize| {
        let (x, y) = (i % w, i / w);
        let p = source.pixels[i];
        let near = |inside: bool, j: usize| !inside || step(p, source.pixels[j]) <= SMOOTH;
        p.a >= 250
            && near(x > 0, i.wrapping_sub(1))
            && near(x + 1 < w, i + 1)
            && near(y > 0, i.wrapping_sub(w))
            && near(y + 1 < h, i + w)
    };
    let mut pixels = area.pick(most);
    pixels.retain(even);
    Samples::of(&pixels, labels, palette, source)
}

/// The gradient that describes these pixels best: its error, the error of the
/// flat colours, and the gradient.
fn fit(area: &Area, labels: &[i32], palette: &[Rgba], source: &Image) -> Option<(f64, f64, Gradient)> {
    const MOST: usize = 20_000;
    let samples = even_samples(area, labels, palette, source, MOST);
    let stride = (area.size / MOST).max(1);
    if samples.len() * stride < MIN_AREA / 2 || samples.len() * 3 < area.size / stride {
        return None;
    }
    let (error, gradient) = best(&samples, Some(&area.ends(source.width)))?;
    Some((error, samples.banded(), gradient))
}

/// [`fit`] from fewer pixels, to compare with.
fn quick_fit(area: &Area, labels: &[i32], palette: &[Rgba], source: &Image) -> Option<(f64, f64, Gradient)> {
    let samples = even_samples(area, labels, palette, source, 4 * LOOK);
    if samples.len() < 24 {
        return None;
    }
    let (error, gradient) = best(&samples, None)?;
    Some((error, samples.banded(), gradient))
}

/// Straight or round, whichever describes the samples better. The ramp reaches
/// from end to end of the points of `whole`, or of the samples without them.
fn best(samples: &Samples, whole: Option<&[(f32, f32)]>) -> Option<(f64, Gradient)> {
    best_upto(samples, whole, 0.0)
}

fn distance(x: f32, y: f32) -> f32 {
    (x * x + y * y).sqrt()
}

/// [`best`], but a straight ramp that is off by no more than `enough` is taken
/// without looking for a round one.
fn best_upto(samples: &Samples, whole: Option<&[(f32, f32)]>, enough: f64) -> Option<(f64, Gradient)> {
    fn reach(samples: &Samples, whole: Option<&[(f32, f32)]>, place: impl Fn(f32, f32) -> f32) -> (f32, f32) {
        let wider = |(lo, hi): (f32, f32), t: f32| (lo.min(t), hi.max(t));
        let none = (f32::MAX, f32::MIN);
        match whole {
            Some(points) => points.iter().map(|p| place(p.0, p.1)).fold(none, wider),
            None => samples.x.iter().zip(&samples.y).map(|(&x, &y)| place(x, y)).fold(none, wider),
        }
    }
    let cloud = Cloud::new(samples);
    let mut best: Option<(f64, Gradient)> = None;
    if let Some((dx, dy)) = cloud.along {
        // Around the middle of the samples: small numbers are exact ones.
        let (mx, my) = cloud.middle;
        let (ax, ay) = (dx as f32, dy as f32);
        let place = move |x: f32, y: f32| (x - mx) * ax + (y - my) * ay;
        let (lo, hi) = reach(samples, whole, place);
        let (error, stops) = profile(samples, place, lo, hi);
        let at = |t: f32| (mx as f64 + t as f64 * dx, my as f64 + t as f64 * dy);
        let ((x1, y1), (x2, y2)) = (at(lo), at(hi));
        best = Some((error, Gradient { shape: Shape::Linear { x1, y1, x2, y2 }, stops }));
    }
    if best.as_ref().is_some_and(|b| b.0 <= enough && b.1.stops.len() > 1) {
        return best;
    }
    if let Some((cx, cy)) = cloud.better_centre() {
        let place = move |x: f32, y: f32| distance(x - cx, y - cy);
        let (_, r) = reach(samples, whole, place);
        let (error, stops) = profile(samples, place, 0.0, r);
        // A straight ramp is also a circle of endless size; keep it simple.
        if best.as_ref().map_or(true, |b| error < 0.8 * b.0) {
            let (cx, cy, r) = (cx as f64, cy as f64, r as f64);
            best = Some((error, Gradient { shape: Shape::Radial { cx, cy, r }, stops }));
        }
        // Neither fits: maybe a glow on a ramp, round near its middle and
        // straight far from it.
        if let (Some((error, _)), Some(along)) = (&best, cloud.along) {
            if *error > enough.max(FOCAL_FROM) {
                if let Some((f, d)) = cloud.focal_shape((cx, cy), (along.0 as f32, along.1 as f32)) {
                    let place = move |x: f32, y: f32| focal_place(x - f.0, y - f.1, d);
                    let (_, hi) = reach(samples, whole, place);
                    let (e, stops) = profile(samples, place, 0.0, hi);
                    if e < 0.8 * *error {
                        let [fx, fy, dx, dy, hi] = [f.0, f.1, d.0, d.1, hi].map(|v| v as f64);
                        let (cx, cy, r) = (fx + dx * hi, fy + dy * hi, hi);
                        best = Some((e, Gradient { shape: Shape::Focal { cx, cy, r, fx, fy }, stops }));
                    }
                }
            }
        }
    }
    best.filter(|b| b.1.stops.len() > 1)
}

/// [`focal_position`] for a radius of 1.
fn focal_place(qx: f32, qy: f32, (dx, dy): (f32, f32)) -> f32 {
    let a = dx * dx + dy * dy - 1.0;
    let qd = qx * dx + qy * dy;
    (qd - (qd * qd - a * (qx * qx + qy * qy)).max(0.0).sqrt()) / a
}

/// Sums over a set of samples that the slope of its colours follows from.
#[derive(Clone, Copy, Default)]
struct Sums {
    n: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
    yy: f64,
    c: [f64; 3],
    xc: [f64; 3],
    yc: [f64; 3],
}

impl Sums {
    fn add(&mut self, x: f32, y: f32, c: [f32; 4]) {
        let (x, y) = (x as f64, y as f64);
        self.n += 1.0;
        self.x += x;
        self.y += y;
        self.xx += x * x;
        self.xy += x * y;
        self.yy += y * y;
        for k in 0..3 {
            let v = c[k + 1] as f64;
            self.c[k] += v;
            self.xc[k] += x * v;
            self.yc[k] += y * v;
        }
    }

    /// The slope of every channel, summed up as a matrix of directions
    /// `[xx, xy, yy]`.
    fn slope(&self) -> Option<[f64; 3]> {
        if self.n < 12.0 {
            return None;
        }
        let (mx, my) = (self.x / self.n, self.y / self.n);
        let (xx, xy, yy) = (self.xx - mx * self.x, self.xy - mx * self.y, self.yy - my * self.y);
        let det = xx * yy - xy * xy;
        if det <= 1e-6 * (xx + yy).powi(2) {
            return None;
        }
        let mut out = [0.0; 3];
        for k in 0..3 {
            let (cx, cy) = (self.xc[k] - mx * self.c[k], self.yc[k] - my * self.c[k]);
            let (gx, gy) = ((cx * yy - cy * xy) / det, (cy * xx - cx * xy) / det);
            out[0] += gx * gx;
            out[1] += gx * gy;
            out[2] += gy * gy;
        }
        Some(out)
    }
}

/// The main direction of a slope matrix.
fn main_axis([xx, xy, yy]: [f64; 3]) -> (f64, f64) {
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    (angle.cos(), angle.sin())
}

/// Straight and round ramps that are this far off try a focal one.
const FOCAL_FROM: f64 = 1.2;
/// A centre is found as well from a part of the samples.
const SEARCH: usize = 1500;

/// Samples made ready for the search for a centre, which looks at all of them
/// a hundred times.
struct Cloud {
    x: Vec<f32>,
    y: Vec<f32>,
    /// 1, and how far the colour is off the mean colour.
    c: Vec<[f32; 4]>,
    /// The sum of the squares of those.
    all: f64,
    middle: (f32, f32),
    /// The distance from the middle to the sample furthest away.
    size: f32,
    /// The way the colours change, if they do.
    along: Option<(f64, f64)>,
}

impl Cloud {
    fn new(samples: &Samples) -> Cloud {
        let every = samples.len().div_ceil(SEARCH).max(1);
        let thin = |v: &[f32]| v.iter().step_by(every).copied().collect::<Vec<f32>>();
        let (x, y) = (thin(&samples.x), thin(&samples.y));
        let n = x.len().max(1) as f64;
        let mean = |v: &mut dyn Iterator<Item = f32>| (v.map(|v| v as f64).sum::<f64>() / n) as f32;
        let middle = (mean(&mut x.iter().copied()), mean(&mut y.iter().copied()));
        let m = [0, 1, 2].map(|k| mean(&mut samples.c.iter().step_by(every).map(|c| c[k])));
        let c: Vec<[f32; 4]> =
            samples.c.iter().step_by(every).map(|c| [1.0, c[0] - m[0], c[1] - m[1], c[2] - m[2]]).collect();
        let all = c.iter().map(|c| (c[1] * c[1] + c[2] * c[2] + c[3] * c[3]) as f64).sum();
        let size = x.iter().zip(&y).map(|(x, y)| distance(x - middle.0, y - middle.1)).fold(1.0, f32::max);
        let mut sums = Sums::default();
        for i in 0..x.len() {
            sums.add(x[i] - middle.0, y[i] - middle.1, c[i]);
        }
        let along = sums.slope().filter(|m| m[0] + m[2] > 1e-9).map(main_axis);
        Cloud { x, y, c, all, middle, size, along }
    }

    /// How far the pixels are off a ramp, quickly: what is left after every
    /// step along it has its own mean colour.
    fn spread(&self, at: &mut Vec<f32>, place: impl Fn(f32, f32) -> f32) -> f64 {
        const LANES: usize = 8;
        at.clear();
        at.extend(self.x.iter().zip(&self.y).map(|(&x, &y)| place(x, y)));
        let (mut lo, mut hi) = ([f32::MAX; LANES], [f32::MIN; LANES]);
        let parts = at.chunks_exact(LANES);
        let rest = parts.remainder();
        for part in parts {
            for k in 0..LANES {
                lo[k] = if part[k] < lo[k] { part[k] } else { lo[k] };
                hi[k] = if part[k] > hi[k] { part[k] } else { hi[k] };
            }
        }
        let lo = lo.iter().chain(rest).fold(f32::MAX, |a, &b| a.min(b));
        let hi = hi.iter().chain(rest).fold(f32::MIN, |a, &b| a.max(b));
        let count = (at.len() / 10).clamp(2, BINS);
        let scale = count as f32 / (hi - lo).max(1e-6);
        let last = count as f32 - 0.75;
        let mut rings = [[0f32; 4]; BINS];
        for (t, c) in at.iter().zip(&self.c) {
            let t = (t - lo) * scale;
            let t = if t < last { t } else { last };
            // Adding this number leaves the whole part of `t` in the low bits.
            let ring = &mut rings[(t - 0.5 + 12_582_912.0).to_bits() as usize % BINS];
            for k in 0..4 {
                ring[k] += c[k];
            }
        }
        let explained: f64 = rings
            .iter()
            .filter(|r| r[0] > 0.0)
            .map(|r| (r[1] as f64 * r[1] as f64 + r[2] as f64 * r[2] as f64 + r[3] as f64 * r[3] as f64) / r[0] as f64)
            .sum();
        ((self.all - explained).max(0.0) / (3 * at.len().max(1)) as f64).sqrt()
    }

    /// The point that all local slopes lead to or away from.
    fn centre(&self) -> Option<(f32, f32)> {
        let ends = |v: &[f32]| v.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
        let ((x0, x1), (y0, y1)) = (ends(&self.x), ends(&self.y));
        // Enough samples in each cell to see a slope.
        let across = ((self.x.len() as f64 / 24.0).sqrt() as usize).clamp(3, 10);
        let size = ((x1 - x0).max(y1 - y0) / across as f32).max(1.0);
        let mut cells = [Sums::default(); 11 * 11];
        for i in 0..self.x.len() {
            let (x, y) = (self.x[i], self.y[i]);
            let (cx, cy) = (((x - x0) / size) as usize, ((y - y0) / size) as usize);
            cells[cy.min(across) * (across + 1) + cx.min(across)].add(x - self.middle.0, y - self.middle.1, self.c[i]);
        }
        // Each cell says: the centre lies on this line through me.
        let (mut xx, mut xy, mut yy, mut bx, mut by) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for cell in &cells {
            let Some(m) = cell.slope() else { continue };
            let strength = m[0] + m[2];
            let (dx, dy) = main_axis(m);
            let (nx, ny) = (-dy, dx);
            let along = (nx * cell.x + ny * cell.y) / cell.n;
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
        Some((((bx * yy - by * xy) / det) as f32 + self.middle.0, ((by * xx - bx * xy) / det) as f32 + self.middle.1))
    }

    /// The centre, searched for: the slopes give the first guess, and points
    /// ahead of and behind the ramp are more, because the lines of a slightly
    /// bent ramp meet far outside of it.
    fn better_centre(&self) -> Option<(f32, f32)> {
        if self.x.len() < 24 {
            return self.centre();
        }
        let ((mx, my), size) = (self.middle, self.size);
        let mut guesses: Vec<(f32, f32)> = self.centre().into_iter().collect();
        if let Some((dx, dy)) = self.along {
            let ways = [0.0, 0.7, -0.7, 1.5, -1.5, 4.0, -4.0f32];
            guesses.extend(ways.map(|k| (mx + dx as f32 * size * k, my + dy as f32 * size * k)));
        }
        let mut at = Vec::with_capacity(self.x.len());
        let mut rate = |c: (f32, f32)| (self.spread(&mut at, |x, y| distance(x - c.0, y - c.1)), c);
        let better = |a: (f64, (f32, f32)), b: (f64, (f32, f32))| if b.0 < a.0 { b } else { a };
        let mut best = guesses.into_iter().map(&mut rate).reduce(better)?;
        let mut step = 0.35 * distance(best.1 .0 - mx, best.1 .1 - my).max(0.5 * size);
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

    /// The focus and the way to the centre (for a radius of 1) of the focal
    /// ramp that fits best, searched from a first guess of the focus and the
    /// direction of the slope.
    fn focal_shape(&self, focus: (f32, f32), (ux, uy): (f32, f32)) -> Option<((f32, f32), (f32, f32))> {
        if self.x.len() < 24 {
            return None;
        }
        type Rated = (f64, ((f32, f32), (f32, f32)));
        let mut at = Vec::with_capacity(self.x.len());
        let mut rate = |f: (f32, f32), d: (f32, f32)| (self.spread(&mut at, |x, y| focal_place(x - f.0, y - f.1, d)), (f, d));
        let better = |a: Rated, b: Rated| if b.0 < a.0 { b } else { a };
        let mut best: Option<Rated> = None;
        for sign in [1.0, -1.0] {
            for e in [0.3, 0.6, 0.8, 0.9, 0.95, 0.98] {
                let found = rate(focus, (ux * sign * e, uy * sign * e));
                best = Some(best.map_or(found, |b| better(b, found)));
            }
        }
        let mut best = best?;
        let mut step = 0.2 * self.size;
        for _ in 0..9 {
            let ((fx, fy), d) = best.1;
            let e = distance(d.0, d.1);
            let (ux, uy) = (d.0 / e, d.1 / e);
            let tighter = (1.0 - (1.0 - e) * 0.6).min(0.995);
            let looser = (1.0 - (1.0 - e) * 1.6).max(0.05);
            let mut next = best;
            for (a, b) in [(step, 0.0), (-step, 0.0), (0.0, step), (0.0, -step)] {
                next = better(next, rate((fx + a, fy + b), d));
            }
            for e in [tighter, looser] {
                next = better(next, rate((fx, fy), (ux * e, uy * e)));
            }
            if next.0 >= best.0 {
                step *= 0.5;
            }
            best = next;
        }
        Some(best.1)
    }
}

/// The colours along the ramp, and how far the pixels are off them.
fn profile(samples: &Samples, place: impl Fn(f32, f32) -> f32, lo: f32, hi: f32) -> (f64, Vec<(f64, Rgba)>) {
    let span = 1.0 / (hi - lo).max(1e-6);
    let spots: Vec<f32> =
        samples.x.iter().zip(&samples.y).map(|(&x, &y)| ((place(x, y) - lo) * span).clamp(0.0, 1.0)).collect();
    let mut bins = [[0.0f64; 5]; BINS];
    for (&t, c) in spots.iter().zip(&samples.c) {
        let b = &mut bins[((t * BINS as f32) as usize).min(BINS - 1)];
        for (b, v) in b.iter_mut().zip([1.0, t, c[0], c[1], c[2]]) {
            *b += v as f64;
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
    let mut off = 0.0;
    for (&t, c) in spots.iter().zip(&samples.c) {
        let g = ramp.at(t as f64);
        off += [g.r, g.g, g.b].iter().zip(c).map(|(&a, b)| (a as f64 - *b as f64).powi(2)).sum::<f64>();
    }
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
