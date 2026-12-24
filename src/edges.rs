//! Which pixels carry a colour of the drawing, and which are only the soft edge
//! between two colours.
//!
//! Every picture that was ever drawn, scaled or photographed has a ramp of one
//! to four mixed pixels along its borders. Nobody picked those colours. Left
//! alone they take places in the palette and come back as thin slivers of a
//! third colour along every edge, so they are found first: a soft pixel lies on
//! the straight line between the colours on either side of it, and the colours
//! along the way change step by step in one direction.

use crate::image::{Image, Rgba};
use crate::palette::{far2, seen, Seen};

/// What a pixel is good for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pixel {
    /// Transparent.
    Clear,
    /// Inside an even area: its colour is surely one of the drawing.
    Flat,
    /// Texture, noise, a thin line: a colour of its own.
    Busy,
    /// A mix of the colours on either side, along one of [`DIRECTIONS`].
    Soft(u8),
    /// The soft rim of the drawing against transparency. True on the side that
    /// belongs to the drawing.
    Rim(bool),
}

impl Pixel {
    /// Does its colour count when the palette is picked?
    pub fn has_colour(self) -> bool {
        matches!(self, Pixel::Flat | Pixel::Busy)
    }
}

pub const DIRECTIONS: [(i64, i64); 4] = [(1, 0), (0, 1), (1, 1), (1, -1)];

/// Neighbours closer than this on every channel belong to one even area.
const EVEN: i32 = 7;
/// The widest ramp, in pixels to either side.
const REACH: i64 = 3;
/// Two colours closer than this are not told apart well enough to speak of an
/// edge. Squared, summed over the channels.
const CONTRAST: [i32; 3] = [40 * 40, 56 * 56, 72 * 72];
/// The smallest step from one pixel to the next, as a share of the whole way.
const STEP: f32 = 0.035;

/// Sort every pixel of the picture. A pixel below `clear` alpha is transparent.
pub fn classify(img: &Image, clear: u8) -> Vec<Pixel> {
    let (w, h) = (img.width, img.height);
    let mut out = vec![Pixel::Clear; w * h];
    let px = &img.pixels;
    let clear = clear.max(1);
    crate::parallel::rows(&mut out, w, |first, rows| {
        for (k, to) in rows.iter_mut().enumerate() {
            let (x, y) = (k % w, first + k / w);
            let i = y * w + x;
            // Most of a picture is even, and that is seen at a glance.
            let inside = x > 0 && y > 0 && x + 1 < w && y + 1 < h;
            let p = px[i];
            *to = if inside && p.a >= clear && [px[i - 1], px[i + 1], px[i - w], px[i + w]].iter().all(|q| even(p, *q)) {
                Pixel::Flat
            } else {
                look(img, clear, x as i64, y as i64)
            };
        }
    });
    out
}

fn even(p: Rgba, q: Rgba) -> bool {
    gap(p, q) <= EVEN && (p.a as i32 - q.a as i32).abs() <= EVEN
}

fn look(img: &Image, clear: u8, x: i64, y: i64) -> Pixel {
    let (w, h) = (img.width as i64, img.height as i64);
    let get = |dx: i64, dy: i64| -> Option<Rgba> {
        let (x, y) = (x + dx, y + dy);
        (x >= 0 && y >= 0 && x < w && y < h).then(|| img.pixels[(y * w + x) as usize])
    };
    let p = img.pixels[(y * w + x) as usize];
    if p.a < clear.max(1) {
        return Pixel::Clear;
    }
    if [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().all(|&(dx, dy)| get(dx, dy).map_or(true, |q| even(p, q))) {
        return Pixel::Flat;
    }
    if p.a < 255 {
        let (mut low, mut high) = (p.a, p.a);
        for dy in -2..=2 {
            for dx in -2..=2 {
                if let Some(q) = get(dx, dy) {
                    low = low.min(q.a);
                    high = high.max(q.a);
                }
            }
        }
        if low < clear.max(1) && high > p.a.saturating_add(20) {
            return Pixel::Rim(p.a as u32 * 2 >= high as u32);
        }
    }
    let mut best = (0, None);
    for (d, &(dx, dy)) in DIRECTIONS.iter().enumerate() {
        let mut ramp = [p; 2 * REACH as usize + 1];
        for r in 1..=REACH {
            let (Some(a), Some(b)) = (get(-dx * r, -dy * r), get(dx * r, dy * r)) else { break };
            if a.a < clear || b.a < clear {
                break;
            }
            let mid = REACH as usize;
            ramp[mid - r as usize] = a;
            ramp[mid + r as usize] = b;
            let way = distance2(a, b);
            if way >= CONTRAST[r as usize - 1]
                && way > best.0
                && is_ramp(&ramp[mid - r as usize..=mid + r as usize], way)
            {
                best = (way, Some(d as u8));
            }
        }
    }
    if best.1.is_none() {
        for (d, &(dx, dy)) in DIRECTIONS.iter().enumerate() {
            let ahead = |s: i64| {
                let at = |r: i64| get(dx * s * r, dy * s * r).filter(|c| c.a >= clear);
                // There has to be an area it belongs to, not just a thin line.
                let inside = at(-2)?;
                if gap(at(-1)?, inside) > 2 * EVEN || gap(at(-3)?, inside) > 2 * EVEN {
                    return None;
                }
                [at(2), at(3)].into_iter().flatten().any(|over| is_halo(p, inside, over)).then_some(())
            };
            if ahead(1).or_else(|| ahead(-1)).is_some() {
                return Pixel::Soft(d as u8);
            }
        }
    }
    best.1.map_or(Pixel::Busy, Pixel::Soft)
}

/// Scaling down with a sharp filter overshoots: beside an edge the colour goes
/// a little further away from the one across. Nobody picked that colour either.
/// `inside` lies two pixels back, `over` on the other side of the edge.
fn is_halo(p: Rgba, inside: Rgba, over: Rgba) -> bool {
    let way = distance2(inside, over);
    if way < CONTRAST[2] || distance2(p, inside) > 48 * 48 {
        return false;
    }
    let d = [p.r as i32 - inside.r as i32, p.g as i32 - inside.g as i32, p.b as i32 - inside.b as i32];
    let l = [over.r as i32 - inside.r as i32, over.g as i32 - inside.g as i32, over.b as i32 - inside.b as i32];
    let dot = d[0] * l[0] + d[1] * l[1] + d[2] * l[2];
    let t = dot as f32 / way as f32;
    let off = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f32 - dot as f32 * t;
    (-0.22..=-0.01).contains(&t) && off <= 10.0 * 10.0
}

/// Do these colours lead from the first to the last in one straight line, each
/// a step further than the one before?
fn is_ramp(ramp: &[Rgba], way: i32) -> bool {
    let (a, b) = (ramp[0], ramp[ramp.len() - 1]);
    let line = [b.r as i32 - a.r as i32, b.g as i32 - a.g as i32, b.b as i32 - a.b as i32];
    // Eight levels of noise, and a little more where the way is long: JPEG
    // stores the colour more coarsely than the brightness.
    let slack = 10.0 + 0.07 * (way as f32).sqrt();
    let mut last = 0.0f32;
    for (i, p) in ramp.iter().enumerate().skip(1) {
        let d = [p.r as i32 - a.r as i32, p.g as i32 - a.g as i32, p.b as i32 - a.b as i32];
        let dot = d[0] * line[0] + d[1] * line[1] + d[2] * line[2];
        let t = dot as f32 / way as f32;
        if t < last + STEP {
            return false;
        }
        last = t;
        if i + 1 < ramp.len() {
            let off = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f32 - dot as f32 * t;
            if off > slack * slack {
                return false;
            }
        }
    }
    true
}

fn gap(a: Rgba, b: Rgba) -> i32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).abs();
    d(a.r, b.r).max(d(a.g, b.g)).max(d(a.b, b.b))
}

fn distance2(a: Rgba, b: Rgba) -> i32 {
    let d = |x: u8, y: u8| (x as i32 - y as i32).pow(2);
    d(a.r, b.r) + d(a.g, b.g) + d(a.b, b.b)
}

/// Give the pixels of fine lines the colour they were drawn in.
///
/// A stroke thinner than a pixel never shows its own colour, only a mix of it
/// and the ground: white letters on red are pink. By colour alone they would
/// join the ground, and small print would be gone. But the mix is strongest
/// along the middle of the stroke, and it points at the colour. How wide the
/// stroke is, the outline reads from the pixels later.
///
/// Only pixels in `open` are looked at. What is found gets its label and is
/// closed.
pub fn fine_lines(labels: &mut [i32], open: &mut [bool], kinds: &[Pixel], img: &Image, palette: &[Rgba]) {
    const NEAR: i64 = 3;
    let (w, h) = (img.width, img.height);
    let (wi, hi) = (w as i64, h as i64);
    let inside = |x: i64, y: i64| (x >= 0 && y >= 0 && x < wi && y < hi).then(|| (y * wi + x) as usize);
    let (labels_now, open_now) = (&*labels, &*open);
    let found = crate::parallel::spans(h, w, |rows| {
        let mut found: Vec<(usize, i32)> = Vec::new();
        let mut votes: Vec<(i32, u32)> = Vec::new();
        for i in rows.start * w..rows.end * w {
            if !open_now[i] {
                continue;
            }
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            // The ground: the clean colour most of the pixels around have.
            votes.clear();
            for j in (-NEAR..=NEAR).flat_map(|dy| (-NEAR..=NEAR).filter_map(move |dx| inside(x + dx, y + dy))) {
                if kinds[j].has_colour() && !open_now[j] && labels_now[j] >= 0 {
                    match votes.iter_mut().find(|v| v.0 == labels_now[j]) {
                        Some(v) => v.1 += 1,
                        None => votes.push((labels_now[j], 1)),
                    }
                }
            }
            let Some(&(ground, _)) = votes.iter().max_by_key(|v| (v.1, -v.0)) else { continue };
            let from = palette[ground as usize];
            let p = img.pixels[i];
            // The colour the mix points at, the best match first.
            let line = (0..palette.len() as i32)
                .filter(|&c| c != ground && palette[c as usize].a >= 128)
                .filter_map(|c| {
                    let (t, off) = share(p, from, palette[c as usize])?;
                    // A colour that is nowhere near needs a clearer sign.
                    let least = if votes.iter().any(|v| v.0 == c) { 0.3 } else { 0.42 };
                    ((least..=1.1).contains(&t) && off < 26.0).then_some((c, t, off))
                })
                .min_by(|a, b| a.2.total_cmp(&b.2));
            let Some((line, t, _)) = line else { continue };
            let to = palette[line as usize];
            let mix = |x: i64, y: i64| {
                inside(x, y).and_then(|j| share(img.pixels[j], from, to)).map_or(0.0, |s| s.0.clamp(0.0, 1.0))
            };
            let ridge = DIRECTIONS.iter().any(|&(dx, dy)| {
                let side = |s: i64| (mix(x + s * dx, y + s * dy), mix(x + 2 * s * dx, y + 2 * s * dy));
                let (a, b) = (side(-1), side(1));
                // Of two equal pixels side by side the first one counts.
                t > a.0 && t >= b.0 && t - a.0.min(a.1) > 0.2 && t - b.0.min(b.1) > 0.2
            });
            if ridge {
                found.push((i, line));
            }
        }
        found
    });
    for (i, l) in found.into_iter().flatten() {
        labels[i] = l;
        open[i] = false;
    }
}

/// How far `p` lies on the way from `a` to `b`, and how far off that way.
fn share(p: Rgba, a: Rgba, b: Rgba) -> Option<(f32, f32)> {
    let way = distance2(a, b);
    if way < CONTRAST[2] {
        return None;
    }
    let d = [p.r as i32 - a.r as i32, p.g as i32 - a.g as i32, p.b as i32 - a.b as i32];
    let l = [b.r as i32 - a.r as i32, b.g as i32 - a.g as i32, b.b as i32 - a.b as i32];
    let dot = d[0] * l[0] + d[1] * l[1] + d[2] * l[2];
    let t = dot as f32 / way as f32;
    let off = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f32 - dot as f32 * t;
    Some((t, off.max(0.0).sqrt()))
}

/// Give every soft pixel the label of one of its two sides.
///
/// `labels` holds the label of each pixel with a colour of its own. The pixels
/// in `open` have none yet either: they take the closest colour around them.
pub fn assign(labels: &mut [i32], kinds: &[Pixel], mut open: Vec<bool>, img: &Image, palette: &[Rgba]) {
    let (w, h) = (img.width, img.height);
    let (wi, hi) = (w as i64, h as i64);
    let before = &open;
    let labels_now = &*labels;
    let known = |x: i64, y: i64| -> Option<i32> {
        if x < 0 || y < 0 || x >= wi || y >= hi {
            return None;
        }
        let i = (y * wi + x) as usize;
        (kinds[i].has_colour() && !before[i]).then(|| labels_now[i])
    };
    // Walk off the ramp on both sides and take the closer colour.
    let found = crate::parallel::spans(h, w, |rows| {
        let mut found: Vec<(usize, i32)> = Vec::new();
        for i in rows.start * w..rows.end * w {
            let Pixel::Soft(d) = kinds[i] else { continue };
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            let (dx, dy) = DIRECTIONS[d as usize];
            let side = |s: i64| (1..=REACH + 1).find_map(|r| known(x + s * dx * r, y + s * dy * r));
            let (Some(a), Some(b)) = (side(-1), side(1)) else { continue };
            if let Some(t) = between(img.pixels[i], palette[a as usize], palette[b as usize]) {
                found.push((i, if t <= 0.5 { a } else { b }));
            }
        }
        found
    });
    for (i, o) in open.iter_mut().enumerate() {
        *o |= matches!(kinds[i], Pixel::Soft(_) | Pixel::Rim(true));
    }
    for (i, l) in found.into_iter().flatten() {
        labels[i] = l;
        open[i] = false;
    }
    let colours: Vec<Seen> = palette.iter().map(|c| seen(*c)).collect();
    grow(labels, open, (w, h), 2, &colours, |i| seen(img.pixels[i]));
}

/// Give every `open` pixel the closest colour among its labelled neighbours,
/// one ring after the other from the outside in. `colour` is what the pixel
/// looks like. Transparency is only taken where there is nothing else.
pub fn grow(
    labels: &mut [i32],
    mut open: Vec<bool>,
    (w, h): (usize, usize),
    reach: usize,
    colours: &[Seen],
    colour: impl Fn(usize) -> Seen,
) {
    let mut todo: Vec<usize> = (0..w * h).filter(|&i| open[i]).collect();
    while !todo.is_empty() {
        let mut done = Vec::new();
        let mut left = Vec::new();
        for &i in &todo {
            let (x, y) = (i % w, i / w);
            let own = colour(i);
            let mut best: Option<(f32, i32)> = None;
            for ny in y.saturating_sub(reach)..=(y + reach).min(h - 1) {
                for nx in x.saturating_sub(reach)..=(x + reach).min(w - 1) {
                    let n = ny * w + nx;
                    let label = labels[n];
                    if open[n] || best.map_or(false, |b| b.1 == label) {
                        continue;
                    }
                    let d = if label < 0 { f32::MAX } else { far2(&own, &colours[label as usize]) };
                    if best.map_or(true, |b| d < b.0) {
                        best = Some((d, label));
                    }
                }
            }
            match best {
                Some((_, l)) => done.push((i, l)),
                None => left.push(i),
            }
        }
        if done.is_empty() {
            break;
        }
        for (i, l) in done {
            labels[i] = l;
            open[i] = false;
        }
        todo = left;
    }
}

/// The connected areas that `small` calls too small, as a mask. It gets the
/// label, the number of pixels, the length of the rim, and whether the area
/// touches the edge of the picture. Pixels that touch at a corner belong
/// together, or a fine diagonal line would be a row of specks.
pub fn small_areas(
    labels: &[i32],
    w: usize,
    h: usize,
    small: impl Fn(i32, usize, usize, bool) -> bool,
) -> Option<Vec<bool>> {
    let found = crate::areas::find(labels, w, h, true, true);
    let mut outer = vec![false; found.size.len()];
    for (&(a, b), &n) in found.runs.iter().zip(&found.of) {
        let (a, b) = (a as usize, b as usize);
        outer[n as usize] |= a < w || a >= (h - 1) * w || a % w == 0 || b % w == 0;
    }
    let mut first = vec![0; found.size.len()];
    for (r, &n) in found.runs.iter().zip(&found.of).rev() {
        first[n as usize] = r.0 as usize;
    }
    // An area as large as the picture has nothing to grow back from.
    let small: Vec<bool> = (0..found.size.len())
        .map(|n| {
            let size = found.size[n] as usize;
            size < w * h && small(labels[first[n]], size, found.rim[n] as usize, outer[n])
        })
        .collect();
    if !small.contains(&true) {
        return None;
    }
    let mut mask = vec![false; w * h];
    for (&(a, b), &n) in found.runs.iter().zip(&found.of) {
        if small[n as usize] {
            mask[a as usize..b as usize].fill(true);
        }
    }
    Some(mask)
}

/// How far `p` lies on the way from `a` to `b`, or `None` when it lies
/// somewhere else. A walk over a thin line ends in the area behind it, and that
/// one has nothing to do with the pixel.
fn between(p: Rgba, a: Rgba, b: Rgba) -> Option<f32> {
    if a == b {
        return (distance2(p, a) < CONTRAST[0]).then_some(0.0);
    }
    let way = distance2(a, b);
    let d = [p.r as i32 - a.r as i32, p.g as i32 - a.g as i32, p.b as i32 - a.b as i32];
    let l = [b.r as i32 - a.r as i32, b.g as i32 - a.g as i32, b.b as i32 - a.b as i32];
    let dot = d[0] * l[0] + d[1] * l[1] + d[2] * l[2];
    let t = dot as f32 / way as f32;
    let off = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) as f32 - dot as f32 * t;
    let slack = 14.0 + 0.1 * (way as f32).sqrt();
    (off <= slack * slack && (-0.2..=1.2).contains(&t)).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: &[[u8; 3]]) -> Image {
        Image {
            width: values.len(),
            height: 1,
            pixels: values.iter().map(|c| Rgba::new(c[0], c[1], c[2], 255)).collect(),
        }
    }

    #[test]
    fn a_ramp_is_soft_and_the_areas_beside_it_are_not() {
        let (a, b) = ([250, 250, 250], [200, 20, 40]);
        let mix = |t: f32| [0, 1, 2].map(|k| (a[k] as f32 + (b[k] as f32 - a[k] as f32) * t) as u8);
        let img = row(&[a, a, a, mix(0.3), mix(0.7), b, b, b]);
        let kinds = classify(&img, 8);
        let soft: Vec<bool> = kinds.iter().map(|k| matches!(k, Pixel::Soft(_))).collect();
        assert_eq!(soft, [false, false, false, true, true, false, false, false], "{kinds:?}");
    }

    #[test]
    fn the_overshoot_of_a_sharp_filter_is_no_colour() {
        let (ink, paper) = ([29, 53, 87], [240, 240, 240]);
        let img = row(&[ink, ink, ink, [16, 42, 78], [60, 80, 110], [252, 252, 251], paper, paper, paper]);
        let kinds = classify(&img, 128);
        assert!(matches!(kinds[3], Pixel::Soft(_)), "{kinds:?}");
        assert!(matches!(kinds[5], Pixel::Soft(_)), "{kinds:?}");
        assert_eq!(kinds[1], Pixel::Flat);
        // A dark line of its own around a light area is one.
        let img = row(&[[200, 200, 200], [200, 200, 200], [200, 200, 200], [90, 90, 90], [240, 240, 240], [240, 240, 240]]);
        assert_eq!(classify(&img, 128)[3], Pixel::Busy);
    }

    #[test]
    fn a_stroke_thinner_than_a_pixel_keeps_its_colour() {
        // White on red, covering 60 percent of a column, and a pale one that
        // is only noise.
        let (red, white) = (Rgba::new(200, 24, 40, 255), Rgba::new(255, 255, 255, 255));
        let mix = |t: f32| {
            let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
            Rgba::new(m(red.r, white.r), m(red.g, white.g), m(red.b, white.b), 255)
        };
        let (w, h) = (15, 9);
        let pixels = (0..w * h).map(|i| match i % w { 4 => mix(0.6), 10 => mix(0.2), _ => red }).collect();
        let img = Image { width: w, height: h, pixels };
        let kinds = classify(&img, 128);
        let mut labels = vec![0; w * h];
        let mut open: Vec<bool> = (0..w * h).map(|i| i % w == 4 || i % w == 10).collect();
        fine_lines(&mut labels, &mut open, &kinds, &img, &[red, white]);
        for i in 0..w * h {
            assert_eq!(labels[i], (i % w == 4) as i32, "column {}", i % w);
            assert_eq!(open[i], i % w == 10);
        }
    }

    #[test]
    fn a_line_between_two_areas_keeps_its_colour() {
        // Two pixels of grey between white and black are a line, not a ramp.
        let (w, g, b) = ([255; 3], [128; 3], [0; 3]);
        let kinds = classify(&row(&[w, w, w, g, g, b, b, b]), 8);
        assert!(kinds.iter().all(|k| k.has_colour()), "{kinds:?}");
        // And so is a line with the same colour on both sides.
        let kinds = classify(&row(&[w, w, g, w, w]), 8);
        assert!(kinds[2].has_colour(), "{kinds:?}");
    }

    #[test]
    fn the_rim_belongs_to_the_side_it_covers_more() {
        let mut img = row(&[[9; 3]; 6]);
        for (p, a) in img.pixels.iter_mut().zip([255, 255, 200, 60, 0, 0]) {
            p.a = a;
        }
        let kinds = classify(&img, 8);
        assert_eq!(kinds[2..], [Pixel::Rim(true), Pixel::Rim(false), Pixel::Clear, Pixel::Clear]);
    }

    #[test]
    fn soft_pixels_join_one_of_their_two_sides() {
        let img = row(&[[0; 3], [90; 3], [170; 3], [255; 3]]);
        let palette = [Rgba::new(0, 0, 0, 255), Rgba::new(255, 255, 255, 255)];
        let kinds = [Pixel::Flat, Pixel::Soft(0), Pixel::Soft(0), Pixel::Flat];
        let mut labels = [0, -1, -1, 1];
        assign(&mut labels, &kinds, vec![false; 4], &img, &palette);
        assert_eq!(labels, [0, 0, 1, 1]);
    }
}
