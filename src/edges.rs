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
    if w == 0 || h == 0 {
        return out;
    }
    let band = h.div_ceil(crate::parallel::threads());
    std::thread::scope(|scope| {
        for (i, rows) in out.chunks_mut(band * w).enumerate() {
            scope.spawn(move || {
                for (k, to) in rows.iter_mut().enumerate() {
                    *to = look(img, clear, (k % w) as i64, (i * band + k / w) as i64);
                }
            });
        }
    });
    out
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
    let mut even = true;
    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        if let Some(q) = get(dx, dy) {
            even &= gap(p, q) <= EVEN && (p.a as i32 - q.a as i32).abs() <= EVEN;
        }
    }
    if even {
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
    best.1.map_or(Pixel::Busy, Pixel::Soft)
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

/// Give every soft pixel the label of one of its two sides.
///
/// `labels` holds the label of each pixel with a colour of its own. The pixels
/// in `open` have none yet either: they take the closest colour around them.
pub fn assign(labels: &mut [i32], kinds: &[Pixel], mut open: Vec<bool>, img: &Image, palette: &[Rgba]) {
    let (w, h) = (img.width, img.height);
    let (wi, hi) = (w as i64, h as i64);
    let before = &open;
    let known = |x: i64, y: i64| -> Option<i32> {
        if x < 0 || y < 0 || x >= wi || y >= hi {
            return None;
        }
        let i = (y * wi + x) as usize;
        (kinds[i].has_colour() && !before[i]).then(|| labels[i])
    };
    // Walk off the ramp on both sides and take the closer colour.
    let found: Vec<(usize, i32)> = (0..w * h)
        .filter_map(|i| {
            let Pixel::Soft(d) = kinds[i] else { return None };
            let (x, y) = ((i % w) as i64, (i / w) as i64);
            let (dx, dy) = DIRECTIONS[d as usize];
            let side = |s: i64| (1..=REACH + 1).find_map(|r| known(x + s * dx * r, y + s * dy * r));
            let (a, b) = (side(-1)?, side(1)?);
            let t = between(img.pixels[i], palette[a as usize], palette[b as usize])?;
            Some((i, if t <= 0.5 { a } else { b }))
        })
        .collect();
    for (i, o) in open.iter_mut().enumerate() {
        *o |= matches!(kinds[i], Pixel::Soft(_) | Pixel::Rim(true));
    }
    for (i, l) in found {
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
    let mut seen = vec![false; w * h];
    let mut mask: Option<Vec<bool>> = None;
    let mut area: Vec<usize> = Vec::new();
    for start in 0..w * h {
        if seen[start] {
            continue;
        }
        let label = labels[start];
        area.clear();
        area.push(start);
        seen[start] = true;
        let (mut next, mut rim, mut outer) = (0, 0, false);
        while next < area.len() {
            let (x, y) = ((area[next] % w) as i64, (area[next] / w) as i64);
            next += 1;
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
                let (nx, ny) = (x + dx, y + dy);
                let side = dx == 0 || dy == 0;
                if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                    outer = true;
                    rim += side as usize;
                    continue;
                }
                let n = ny as usize * w + nx as usize;
                if labels[n] != label {
                    rim += side as usize;
                } else if !seen[n] {
                    seen[n] = true;
                    area.push(n);
                }
            }
        }
        // An area as large as the picture has nothing to grow back from.
        if area.len() < w * h && small(label, area.len(), rim, outer) {
            let mask = mask.get_or_insert_with(|| vec![false; w * h]);
            for &i in &area {
                mask[i] = true;
            }
        }
    }
    mask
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
