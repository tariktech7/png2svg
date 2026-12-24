//! Drawing the traced shapes back into pixels.
//!
//! The window shows this picture, the quality report measures it, and
//! `--preview` / `--compare` write it to a PNG, so a result can be judged
//! without an SVG viewer - by a person in a hurry or by an AI client that can
//! look at a PNG but not at path data.

use crate::art::{Art, Line};
use crate::curve::cubic_at;
use crate::gradient::Gradient;
use crate::image::{Image, Rgba};
use crate::svg::{Layer, Ring};

/// The part of the drawing to show, and how large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Size of the output in pixels.
    pub width: usize,
    pub height: usize,
    /// Output pixels per drawing unit.
    pub scale: f64,
    /// The drawing unit in the top left corner.
    pub x: f64,
    pub y: f64,
}

/// A straight piece of an outline, in output pixels.
struct Edge {
    from: (f32, f32),
    to: (f32, f32),
    /// What it is filled with, as a position in the list of fills.
    fill: u32,
}

/// A flat colour, or a gradient and the box it fills, in output pixels.
enum Fill<'a> {
    /// Premultiplied, 0..=255, alpha 0..=1.
    Flat([f32; 4]),
    Shaded(&'a Gradient, [f32; 4], std::ops::Range<usize>),
}

/// Draw the layers with smooth edges: straight RGBA, 4 bytes a pixel.
///
/// Every pixel gets the exact share of each area in it. The areas lie side by
/// side and share their borders, so the shares add up to one and no seam can
/// show, whatever order they are drawn in. The cost follows the length of the
/// outlines and the size of the output, not the number of colours.
pub fn draw(layers: &[Layer], view: &View) -> Vec<u8> {
    draw_all(layers, 0, &[], view)
}

/// A page with its lines, the cut line too.
pub fn draw_art(art: &Art, view: &View) -> Vec<u8> {
    let out = draw_all(&art.layers, art.ground, &art.lines, view);
    if art.paper {
        return on_ground(&out, Rgba::new(255, 255, 255, 255));
    }
    out
}

/// The whole page in strips of a few megapixels, from top to bottom, so that a
/// poster does not have to be in memory at once.
pub fn draw_strips(art: &Art, view: &View, mut out: impl FnMut(&[u8])) {
    let rows = (8_000_000 / view.width.max(1)).clamp(16, 8192);
    for top in (0..view.height).step_by(rows) {
        let height = rows.min(view.height - top);
        out(&draw_art(art, &View { height, y: view.y + top as f64 / view.scale, ..*view }));
    }
}

fn draw_all(layers: &[Layer], ground: usize, lines: &[Line], view: &View) -> Vec<u8> {
    let (w, h) = (view.width, view.height);
    let mut out = vec![0u8; w * h * 4];
    if w == 0 || h == 0 {
        return out;
    }
    let (under, layers) = layers.split_at(ground.min(layers.len()));
    let under: Vec<Stroke> = under
        .iter()
        .map(|layer| {
            let mut edges = Vec::new();
            layer.rings.iter().for_each(|ring| flatten(ring, view, 0, &mut edges));
            Stroke::new(layer.color, edges)
        })
        .collect();
    let mut edges: Vec<Edge> = Vec::new();
    let mut fills: Vec<Fill> = Vec::new();
    for layer in layers {
        let c = layer.color;
        let a = c.a as f32 / 255.0;
        let mut plain = vec![true; layer.rings.len()];
        for s in &layer.shades {
            let start = edges.len();
            let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
            for &i in &s.rings {
                plain[i] = false;
                let ring = &layer.rings[i];
                flatten(ring, view, fills.len() as u32, &mut edges);
                for (x, y) in outer_points(ring) {
                    let (x, y) = ((x - view.x) * view.scale, (y - view.y) * view.scale);
                    b = [b[0].min(x as f32), b[1].min(y as f32), b[2].max(x as f32), b[3].max(y as f32)];
                }
            }
            fills.push(Fill::Shaded(&s.gradient, b, start..edges.len()));
        }
        for (ring, _) in layer.rings.iter().zip(&plain).filter(|(_, plain)| **plain) {
            flatten(ring, view, fills.len() as u32, &mut edges);
        }
        fills.push(Fill::Flat([c.r as f32 * a, c.g as f32 * a, c.b as f32 * a, a]));
    }
    let strokes: Vec<Stroke> = lines
        .chunk_by(|a, b| a.same_look(b))
        .map(|run| {
            let mut edges = Vec::new();
            run.iter().for_each(|line| widen(line, view, &mut edges));
            Stroke::new(run[0].color, edges)
        })
        .collect();
    let threads = crate::parallel::threads().min(h.div_ceil(32)).max(1);
    let band = h.div_ceil(threads);
    std::thread::scope(|scope| {
        for (i, rows) in out.chunks_mut(band * w * 4).enumerate() {
            let (edges, fills, under, strokes) = (&edges, &fills, &under, &strokes);
            scope.spawn(move || draw_rows(fills, view, edges, under, strokes, i * band, rows));
        }
    });
    out
}

/// Lines or areas of one colour as the outlines of what they cover, in output
/// pixels.
struct Stroke {
    color: [f32; 3],
    /// 0..=1.
    alpha: f32,
    edges: Vec<Edge>,
}

impl Stroke {
    fn new(c: Rgba, edges: Vec<Edge>) -> Stroke {
        Stroke { color: [c.r as f32, c.g as f32, c.b as f32], alpha: c.a as f32 / 255.0, edges }
    }
}

/// A line as a chain of boxes, all wound the same way, with round joints when
/// it is wide enough to show them. They overlap, so what they cover is capped.
fn widen(line: &Line, view: &View, out: &mut Vec<Edge>) {
    // Thinner than this it would fade away.
    let wide = (line.width * view.scale).max(0.9);
    let half = wide / 2.0;
    let mut points: Vec<Edge> = Vec::new();
    flatten_line(line, view, &mut points);
    let (w, h) = (view.width as f32 + wide as f32, view.height as f32 + wide as f32);
    let mut side = |a: (f64, f64), b: (f64, f64)| {
        out.push(Edge { from: (a.0 as f32, a.1 as f32), to: (b.0 as f32, b.1 as f32), fill: 0 });
    };
    for e in &points {
        let low = -(wide as f32);
        if e.from.0.max(e.to.0) < low || e.from.1.max(e.to.1) < low || e.from.0.min(e.to.0) > w || e.from.1.min(e.to.1) > h {
            continue;
        }
        let (a, b) = ((e.from.0 as f64, e.from.1 as f64), (e.to.0 as f64, e.to.1 as f64));
        let long = (b.0 - a.0).hypot(b.1 - a.1);
        if long < 1e-6 {
            continue;
        }
        let (nx, ny) = ((b.1 - a.1) / long * half, -(b.0 - a.0) / long * half);
        let box_ = [(a.0 + nx, a.1 + ny), (b.0 + nx, b.1 + ny), (b.0 - nx, b.1 - ny), (a.0 - nx, a.1 - ny)];
        (0..4).for_each(|i| side(box_[i], box_[(i + 1) % 4]));
        if wide > 1.6 {
            let n = (4.0 + wide * 1.5).min(32.0).ceil();
            let at = |i: f64| {
                let t = std::f64::consts::TAU * i / n;
                (b.0 + half * t.cos(), b.1 + half * t.sin())
            };
            (0..n as usize).for_each(|i| side(at(i as f64), at(i as f64 + 1.0)));
        }
    }
}

/// The straight pieces of a line, none left out.
fn flatten_line(line: &Line, view: &View, out: &mut Vec<Edge>) {
    let at = |x: f64, y: f64| (((x - view.x) * view.scale) as f32, ((y - view.y) * view.scale) as f32);
    let mut last = None;
    let mut to = |p: (f32, f32)| {
        if let Some(from) = last.replace(p) {
            out.push(Edge { from, to: p, fill: 0 });
        }
    };
    match &line.path {
        Ring::Polygon(p) => {
            p.iter().chain(p.first().filter(|_| line.closed)).for_each(|p| to(at(p.0, p.1)));
        }
        Ring::Cubic(chain) => {
            chain.first().into_iter().for_each(|c| to(at(c[0].x, c[0].y)));
            for c in chain {
                let n = steps(&c.map(|p| ((p.x - view.x) * view.scale, (p.y - view.y) * view.scale)));
                for i in 1..=n {
                    let q = cubic_at(c, i as f64 / n as f64);
                    to(at(q.x, q.y));
                }
            }
        }
    }
}

fn draw_rows(
    fills: &[Fill],
    view: &View,
    edges: &[Edge],
    under: &[Stroke],
    strokes: &[Stroke],
    top: usize,
    out: &mut [u8],
) {
    let w = view.width;
    let rows = out.len() / 4 / w;
    // Premultiplied colour and alpha. What an edge adds to a pixel counts for
    // every pixel to its right as well, so one running sum fills the row.
    let stride = w + 2;
    let mut sum = vec![[0f32; 4]; stride * rows];
    for e in edges {
        if let Fill::Flat(c) = &fills[e.fill as usize] {
            add_edge(e, (0, top), (w, rows), |i, v| {
                for k in 0..4 {
                    sum[i][k] += c[k] * v;
                }
            });
        }
    }
    for row in sum.chunks_mut(stride) {
        let mut run = [0f32; 4];
        for px in row.iter_mut() {
            for k in 0..4 {
                run[k] += px[k];
                px[k] = run[k];
            }
        }
    }
    let mut cover: Vec<f32> = Vec::new();
    for fill in fills {
        let Fill::Shaded(g, [x0, y0, x1, y1], range) = fill else { continue };
        // Only the box around the area is worked on.
        let left = x0.max(0.0) as usize;
        let right = (x1.max(0.0).ceil() as usize).min(w);
        let first = (y0.max(0.0) as usize).max(top);
        let last = (y1.max(0.0).ceil() as usize).min(top + rows);
        if left >= right || first >= last {
            continue;
        }
        let (wide, high) = (right - left, last - first);
        cover.clear();
        cover.resize((wide + 2) * high, 0.0);
        for e in &edges[range.clone()] {
            add_edge(e, (left, first), (wide, high), |i, v| cover[i] += v);
        }
        let ramp = Ramp::new(g);
        for (y, row) in cover.chunks(wide + 2).enumerate() {
            let mut run = 0f32;
            let py = view.y + ((first + y) as f64 + 0.5) / view.scale;
            let to = &mut sum[(first - top + y) * stride + left..];
            for (x, (v, to)) in row.iter().zip(to).enumerate().take(wide) {
                run += v;
                if run > 0.002 {
                    let px = view.x + ((left + x) as f64 + 0.5) / view.scale;
                    let c = ramp.at(position(g, px, py));
                    for k in 0..3 {
                        to[k] += c[k] * run;
                    }
                    to[3] += run;
                }
            }
        }
    }
    let behind = under.iter().rev().map(|s| (s, true));
    for (stroke, behind) in behind.chain(strokes.iter().map(|s| (s, false))) {
        cover.clear();
        cover.resize(stride * rows, 0.0);
        for e in &stroke.edges {
            add_edge(e, (0, top), (w, rows), |i, v| cover[i] += v);
        }
        for (row, to) in cover.chunks(stride).zip(sum.chunks_mut(stride)) {
            let mut run = 0f32;
            for (v, to) in row.iter().zip(to) {
                run += v;
                let on = run.abs().min(1.0) * stroke.alpha;
                if on <= 0.002 {
                    continue;
                }
                if behind {
                    let on = on * (1.0 - to[3]).max(0.0);
                    (0..3).for_each(|k| to[k] += stroke.color[k] * on);
                    to[3] += on;
                } else {
                    (0..3).for_each(|k| to[k] = stroke.color[k] * on + to[k] * (1.0 - on));
                    to[3] = on + to[3] * (1.0 - on);
                }
            }
        }
    }
    for (row, to) in sum.chunks(stride).zip(out.chunks_mut(w * 4)) {
        for (px, to) in row.iter().zip(to.chunks_exact_mut(4)) {
            if px[3] > 0.002 {
                for k in 0..3 {
                    to[k] = (px[k] / px[3] + 0.5) as u8;
                }
                to[3] = (px[3] * 255.0 + 0.5) as u8;
            }
        }
    }
}

/// Add the area an edge closes in to the pixels it crosses.
///
/// `at` is the top left corner of the part to draw, `size` its size. The buffer
/// behind `add` has two more pixels in every row.
fn add_edge(e: &Edge, at: (usize, usize), size: (usize, usize), mut add: impl FnMut(usize, f32)) {
    let (w, rows) = size;
    let stride = w + 2;
    // Upwards means the area begins to the right of the edge.
    let (sign, a, b) = if e.from.1 > e.to.1 { (1.0, e.to, e.from) } else { (-1.0, e.from, e.to) };
    let (off, top, limit) = (at.0 as f32, at.1 as f32, w as f32);
    let (y0, y1) = ((a.1 - top).max(0.0), (b.1 - top).min(rows as f32));
    if y1 <= y0 {
        return;
    }
    let slope = (b.0 - a.0) / (b.1 - a.1);
    let mut y = y0;
    let mut x = a.0 - off + (y0 + top - a.1) * slope;
    let mut row = y0 as usize;
    while y < y1 && row < rows {
        let next = ((row + 1) as f32).min(y1);
        let dy = next - y;
        let to = x + dy * slope;
        let d = sign * dy;
        // Left of the picture it covers the whole row, right of it nothing.
        let (l, r) = if x < to { (x, to) } else { (to, x) };
        let (l, r) = (l.clamp(0.0, limit), r.clamp(0.0, limit));
        let base = row * stride;
        let first = l as usize;
        if r <= (first + 1) as f32 {
            let mid = (l + r) * 0.5 - first as f32;
            add(base + first, d * (1.0 - mid));
            add(base + first + 1, d * mid);
        } else {
            // Spread over several pixels: how much of the edge lies left of
            // each pixel border, as an integral.
            let inv = 1.0 / (r - l);
            let last = r.ceil() as usize;
            let mut before = 0.0;
            for px in first..last {
                let (from, till) = (l.max(px as f32), r.min((px + 1) as f32));
                let part = (till - from) * inv;
                let mid = (from + till) * 0.5 - px as f32;
                let cover = part * (1.0 - mid);
                add(base + px, d * (cover + before));
                before = part * mid;
            }
            add(base + last, d * before);
        }
        x = to;
        y = next;
        row += 1;
    }
}

/// A gradient as a table: looking a colour up for every pixel has to be quick.
struct Ramp([[f32; 3]; 257]);

impl Ramp {
    fn new(g: &Gradient) -> Ramp {
        Ramp(std::array::from_fn(|i| {
            let c = g.at(i as f64 / 256.0);
            [c.r as f32, c.g as f32, c.b as f32]
        }))
    }

    fn at(&self, t: f64) -> [f32; 3] {
        self.0[(t.clamp(0.0, 1.0) * 256.0 + 0.5) as usize]
    }
}

/// How far a point lies along the gradient.
fn position(g: &Gradient, x: f64, y: f64) -> f64 {
    g.shape.position(x, y)
}

/// Points with the whole outline between them.
fn outer_points(ring: &Ring) -> Box<dyn Iterator<Item = (f64, f64)> + '_> {
    match ring {
        Ring::Polygon(p) => Box::new(p.iter().map(|p| (p.0, p.1))),
        Ring::Cubic(c) => Box::new(c.iter().flatten().map(|p| (p.x, p.y))),
    }
}

fn flatten(ring: &Ring, view: &View, fill: u32, out: &mut Vec<Edge>) {
    let (w, h) = (view.width as f64, view.height as f64);
    let at = |x: f64, y: f64| ((x - view.x) * view.scale, (y - view.y) * view.scale);
    let mut push = |a: (f64, f64), b: (f64, f64)| {
        if (a.1 != b.1) && a.1.max(b.1) > 0.0 && a.1.min(b.1) < h && a.0.min(b.0) < w {
            out.push(Edge { from: (a.0 as f32, a.1 as f32), to: (b.0 as f32, b.1 as f32), fill });
        }
    };
    match ring {
        Ring::Polygon(p) => {
            for i in 0..p.len() {
                let q = p[(i + 1) % p.len()];
                push(at(p[i].0, p[i].1), at(q.0, q.1));
            }
        }
        Ring::Cubic(chain) => {
            for c in chain {
                let p = c.map(|p| at(p.x, p.y));
                let hidden = p.iter().all(|p| p.0 < 0.0);
                let n = if hidden { 1 } else { steps(&p) };
                let mut last = p[0];
                for i in 1..=n {
                    let q = if i == n {
                        p[3]
                    } else {
                        let q = cubic_at(c, i as f64 / n as f64);
                        at(q.x, q.y)
                    };
                    push(last, q);
                    last = q;
                }
            }
        }
    }
}

/// How many straight pieces a curve needs to look round at this size.
fn steps(p: &[(f64, f64); 4]) -> usize {
    let bend = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| {
        (a.0 - 2.0 * b.0 + c.0).hypot(a.1 - 2.0 * b.1 + c.1)
    };
    let d = bend(p[0], p[1], p[2]).max(bend(p[1], p[2], p[3]));
    (d * 7.5).sqrt().ceil().clamp(1.0, 64.0) as usize
}

/// The whole drawing, `scale` output pixels per pixel of the picture.
pub fn rasterize_layers(layers: &[Layer], w: usize, h: usize, scale: usize) -> Vec<u8> {
    let s = scale.max(1);
    draw(layers, &View { width: w * s, height: h * s, scale: s as f64, x: 0.0, y: 0.0 })
}

/// A part of a picture at any size: straight RGBA. `view` counts in pixels of
/// the picture. Every output pixel is the average of what lies under it, so a
/// large photo stays clean when it is shrunk and a small one shows its pixels.
pub fn sample(img: &Image, view: &View) -> Vec<u8> {
    let (w, h) = (view.width, view.height);
    let mut out = vec![0u8; w * h * 4];
    if w == 0 || h == 0 || img.width == 0 || img.height == 0 {
        return out;
    }
    // Which pixels lie under an output pixel, and how much of each.
    let spans = |n: usize, from: f64, limit: usize| -> Vec<(usize, Vec<f32>)> {
        (0..n)
            .map(|i| {
                let a = (from + i as f64 / view.scale).clamp(0.0, limit as f64);
                let b = (from + (i + 1) as f64 / view.scale).clamp(0.0, limit as f64);
                let first = (a as usize).min(limit - 1);
                let share = |p: usize| ((b.min((p + 1) as f64) - a.max(p as f64)) * view.scale) as f32;
                (first, (first..(b.ceil() as usize).max(first)).map(share).collect())
            })
            .collect()
    };
    let (across, down) = (spans(w, view.x, img.width), spans(h, view.y, img.height));
    let band = h.div_ceil(crate::parallel::threads().min(h.div_ceil(32)).max(1));
    std::thread::scope(|scope| {
        for (rows, down) in out.chunks_mut(band * w * 4).zip(down.chunks(band)) {
            let across = &across;
            scope.spawn(move || {
                for (row, (top, parts)) in rows.chunks_mut(w * 4).zip(down) {
                    for (to, (left, shares)) in row.chunks_exact_mut(4).zip(across) {
                        let mut sum = [0f32; 4];
                        for (dy, fy) in parts.iter().enumerate() {
                            let at = (top + dy) * img.width + left;
                            for (p, fx) in img.pixels[at..].iter().zip(shares) {
                                let k = fx * fy * p.a as f32;
                                sum[0] += k * p.r as f32;
                                sum[1] += k * p.g as f32;
                                sum[2] += k * p.b as f32;
                                sum[3] += k;
                            }
                        }
                        if sum[3] > 0.5 {
                            for k in 0..3 {
                                to[k] = (sum[k] / sum[3] + 0.5) as u8;
                            }
                            to[3] = (sum[3] + 0.5) as u8;
                        }
                    }
                }
            });
        }
    });
    out
}

/// Straight RGBA put onto a colour.
pub fn on_ground(rgba: &[u8], ground: Rgba) -> Vec<u8> {
    let mut out = rgba.to_vec();
    crate::parallel::rows(&mut out, 4, |_, part| {
        for p in part.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for (c, g) in p.iter_mut().zip([ground.r, ground.g, ground.b]) {
                *c = ((*c as u32 * a + g as u32 * (255 - a) + 127) / 255) as u8;
            }
            p[3] = 255;
        }
    });
    out
}

/// Shrink to at most `max` pixels on the longer side; never enlarges.
pub fn fit(img: Image, max: usize) -> Image {
    let side = img.width.max(img.height);
    if side <= max {
        return img;
    }
    crate::resample::shrink(&img, side as f64 / max as f64)
}

/// The page as a picture, at most `max` pixels on the longer side. A small
/// drawing is drawn larger, because it can be.
pub fn picture(art: &Art, max: usize) -> Image {
    let view = art.view((max as f64 / art.frame.width.max(art.frame.height).max(1) as f64).min(3.0));
    Image {
        width: view.width,
        height: view.height,
        pixels: draw_art(art, &view).chunks_exact(4).map(|p| Rgba::new(p[0], p[1], p[2], p[3])).collect(),
    }
}

/// Blow a small picture up by whole pixels, so it can be held next to a result
/// that was drawn finer.
fn enlarge(img: Image, side: usize) -> Image {
    let n = side / img.width.max(img.height).max(1);
    if n < 2 {
        return img;
    }
    let mut out = Image::blank(img.width * n, img.height * n);
    for (i, px) in out.pixels.iter_mut().enumerate() {
        *px = img.pixels[i / (img.width * n) / n * img.width + i % (img.width * n) / n];
    }
    out
}

/// Original left, result right, on a light checkerboard, so what is
/// transparent can be told from what is white.
pub fn side_by_side(original: &Image, result: &Image, max: usize) -> Image {
    const GAP: usize = 8;
    let b = fit(result.clone(), max);
    let a = enlarge(fit(original.clone(), max), b.width.max(b.height));
    let mut out = Image::blank(a.width + GAP + b.width, a.height.max(b.height));
    for px in &mut out.pixels {
        *px = Rgba::new(40, 44, 52, 255);
    }
    let width = out.width;
    for (img, left) in [(&a, 0), (&b, a.width + GAP)] {
        for y in 0..img.height {
            for x in 0..img.width {
                let p = img.pixels[y * img.width + x];
                let back = if (x / 8 + y / 8) % 2 == 0 { 255u32 } else { 226 };
                let alpha = p.a as u32;
                let over = |c: u8| ((c as u32 * alpha + back * (255 - alpha) + 127) / 255) as u8;
                out.pixels[y * width + left + x] = Rgba::new(over(p.r), over(p.g), over(p.b), 255);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64, hole: bool) -> Ring {
        let mut p = vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        if hole {
            p.reverse();
        }
        Ring::Polygon(p)
    }

    fn layer(color: Rgba, rings: Vec<Ring>) -> Layer {
        Layer { color, rings, seams: Vec::new(), buried: Vec::new(), shades: Vec::new() }
    }

    #[test]
    fn a_pixel_gets_the_share_of_the_area_in_it() {
        let black = layer(Rgba::new(0, 0, 0, 255), vec![square(1.25, 1.0, 3.5, 2.5, false)]);
        let buf = rasterize_layers(&[black], 5, 4, 1);
        let alpha = |x: usize, y: usize| buf[(y * 5 + x) * 4 + 3];
        assert_eq!([alpha(0, 1), alpha(1, 1), alpha(2, 1), alpha(3, 1), alpha(4, 1)], [0, 191, 255, 128, 0]);
        assert_eq!([alpha(1, 2), alpha(2, 2), alpha(3, 2)], [96, 128, 64]);
        assert_eq!([alpha(2, 0), alpha(2, 3)], [0, 0]);
    }

    /// Two areas that share a slanted border cover it completely, and the part
    /// of the drawing outside the view still counts.
    #[test]
    fn no_seam_shows_between_neighbours_at_any_zoom() {
        let red = Rgba::new(200, 0, 0, 255);
        let layers = [
            layer(red, vec![Ring::Polygon(vec![(0.0, 0.0), (7.3, 0.0), (2.1, 10.0), (0.0, 10.0)])]),
            layer(red, vec![Ring::Polygon(vec![(7.3, 0.0), (10.0, 0.0), (10.0, 10.0), (2.1, 10.0)])]),
        ];
        for (scale, x, y) in [(1.0, 0.0, 0.0), (7.7, 2.2, 3.1), (40.0, 4.0, 5.0)] {
            let view = View { width: 37.min((10.0 * scale) as usize), height: 37.min((10.0 * scale) as usize), scale, x, y };
            let buf = draw(&layers, &view);
            assert!(buf.chunks(4).all(|p| p == [200, 0, 0, 255]), "a seam at {scale}x");
        }
    }

    #[test]
    fn holes_stay_open() {
        let l = layer(Rgba::new(9, 9, 9, 255), vec![square(0.0, 0.0, 6.0, 6.0, false), square(2.0, 2.0, 4.0, 4.0, true)]);
        let buf = rasterize_layers(&[l], 6, 6, 2);
        assert_eq!(buf[(6 * 12 + 6) * 4 + 3], 0);
        assert_eq!(buf[(12 + 1) * 4 + 3], 255);
    }

    #[test]
    fn the_comparison_holds_both_pictures_on_a_visible_background() {
        let mut a = Image::blank(20, 10);
        a.pixels.fill(Rgba::new(200, 0, 0, 255));
        let clear = Image::blank(20, 10);
        let out = side_by_side(&a, &clear, 64);
        assert_eq!((out.width, out.height), (48, 10));
        assert_eq!(out.pixels[0], Rgba::new(200, 0, 0, 255));
        assert_eq!(out.pixels[28], Rgba::new(255, 255, 255, 255), "clear shows the board");
        assert_eq!(out.pixels[36], Rgba::new(226, 226, 226, 255));
    }

    #[test]
    fn a_large_picture_is_shrunk_and_a_small_one_is_not_blown_up() {
        assert_eq!(fit(Image::blank(400, 100), 200).width, 200);
        assert_eq!(fit(Image::blank(40, 10), 200).width, 40);
        let big = enlarge(Image::blank(40, 10), 130);
        assert_eq!((big.width, big.height), (120, 30));
    }

    #[test]
    fn a_sampled_picture_is_exact_at_every_size() {
        let mut img = Image::blank(4, 2);
        for (i, p) in img.pixels.iter_mut().enumerate() {
            *p = if i % 4 < 2 { Rgba::new(200, 0, 0, 255) } else { Rgba::new(0, 100, 0, 255) };
        }
        let view = |width, height, scale, x| View { width, height, scale, x, y: 0.0 };
        let same = sample(&img, &view(4, 2, 1.0, 0.0));
        assert_eq!(&same[..4], [200, 0, 0, 255]);
        assert_eq!(&same[8..12], [0, 100, 0, 255]);
        // Half the size, half a pixel moved: the middle one sees both colours.
        assert_eq!(sample(&img, &view(1, 1, 0.5, 1.0)), [100, 50, 0, 255]);
        // Three times the size: hard pixels, no blur.
        let large = sample(&img, &view(12, 6, 3.0, 0.0));
        assert_eq!(&large[5 * 4..6 * 4], [200, 0, 0, 255]);
        assert_eq!(&large[6 * 4..7 * 4], [0, 100, 0, 255]);
        // Outside the picture there is nothing.
        assert_eq!(sample(&img, &view(1, 1, 1.0, 9.0)), [0, 0, 0, 0]);
    }
}
