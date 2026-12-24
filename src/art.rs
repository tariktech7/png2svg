//! What gets written: the traced picture, or something made from it.
//!
//! A sticker is the picture on a border with the line a plotter cuts along. A
//! page to paint has the borders of the areas, a number in each and the colours
//! below. Every file format and the window take the result as it is: filled
//! areas, lines on top of them, and the part of the plane that is the page.

use std::sync::Arc;

use crate::curve::{Cubic, Pt};
use crate::distance::{between, nearest, NOWHERE};
use crate::image::{Image, Rgba};
use crate::outline::{self, Fit, Graph};
use crate::preview::View;
use crate::svg::{Layer, Ring};

/// What to make of a picture.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Make {
    /// The picture itself.
    #[default]
    Picture,
    /// The picture on a border, with a line to cut along.
    Sticker,
    /// Numbered areas and the colours that go into them.
    Numbers,
    /// Only the lines, to colour in or to engrave.
    Outlines,
}

impl Make {
    pub const ALL: [Make; 4] = [Make::Picture, Make::Sticker, Make::Numbers, Make::Outlines];

    pub fn name(self) -> &'static str {
        match self {
            Make::Picture => "picture",
            Make::Sticker => "sticker",
            Make::Numbers => "numbers",
            Make::Outlines => "outlines",
        }
    }

    pub fn from_name(name: &str) -> Option<Make> {
        Make::ALL.into_iter().find(|m| m.name().eq_ignore_ascii_case(name))
    }
}

/// How it is made.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Options {
    pub make: Make,
    /// Width of the sticker border, in percent of the longer side.
    pub border: f64,
    pub border_color: Rgba,
    pub cut_line: bool,
    /// How fine the areas of a page to paint are, 1..=5.
    pub detail: u8,
    /// The most colours such a page asks for.
    pub paints: u8,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            make: Make::Picture,
            border: 3.0,
            border_color: Rgba::new(255, 255, 255, 255),
            cut_line: true,
            detail: 3,
            paints: 24,
        }
    }
}

/// The colour print shops know a cut line by.
pub const CUT: Rgba = Rgba::new(255, 0, 255, 255);

/// A stroke.
#[derive(Clone, Debug)]
pub struct Line {
    pub path: Ring,
    pub closed: bool,
    pub width: f64,
    pub color: Rgba,
    /// To cut along, not to print.
    pub cut: bool,
}

impl Line {
    pub fn same_look(&self, other: &Line) -> bool {
        (self.width, self.color, self.cut) == (other.width, other.color, other.cut)
    }
}

/// The page, in pixels of the trace.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Frame {
    pub x: i64,
    pub y: i64,
    pub width: usize,
    pub height: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Art {
    pub layers: Arc<Vec<Layer>>,
    /// How many of them, from the first on, lie under the others. The rest lie
    /// side by side and share their borders.
    pub ground: usize,
    /// On top of the layers.
    pub lines: Vec<Line>,
    /// A drawing on white paper, where the page is turned into pixels.
    pub paper: bool,
    pub frame: Frame,
}

impl Art {
    /// The picture as it was traced.
    pub fn plain(layers: Arc<Vec<Layer>>, width: usize, height: usize) -> Art {
        Art { layers, ground: 0, lines: Vec::new(), paper: false, frame: Frame { x: 0, y: 0, width, height } }
    }

    /// Without the lines that are only there to cut along.
    pub fn printed(&self) -> Art {
        let lines = self.lines.iter().filter(|l| !l.cut).cloned().collect();
        Art { layers: self.layers.clone(), lines, ..*self }
    }

    /// The whole page, `scale` output pixels per pixel of the trace.
    pub fn view(&self, scale: f64) -> View {
        let size = |n: usize| ((n as f64 * scale).round() as usize).max(1);
        View {
            width: size(self.frame.width),
            height: size(self.frame.height),
            scale,
            x: self.frame.x as f64,
            y: self.frame.y as f64,
        }
    }
}

// ----------------------------------------------------------------- sticker ----

/// The longest side the border is worked out at. It is a soft shape: more
/// pixels would not change it.
const COARSE: f64 = 1600.0;

/// Put a border around everything that is not transparent.
pub fn sticker(layers: &[Layer], w: usize, h: usize, o: &Options) -> Art {
    let long = w.max(h).max(1) as f64;
    let width = long * o.border.clamp(0.0, 50.0) / 100.0;
    let contour = contour(layers, w, h, width);
    let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in contour.iter().flatten().flatten() {
        bounds = [bounds[0].min(p.x), bounds[1].min(p.y), bounds[2].max(p.x), bounds[3].max(p.y)];
    }
    if contour.is_empty() {
        return Art::plain(Arc::new(layers.to_vec()), w, h);
    }
    let air = (long * 0.01).ceil().max(2.0);
    let (x, y) = ((bounds[0] - air).floor(), (bounds[1] - air).floor());
    let frame = Frame {
        x: x as i64,
        y: y as i64,
        width: ((bounds[2] + air).ceil() - x) as usize,
        height: ((bounds[3] + air).ceil() - y) as usize,
    };
    let mut all = Vec::with_capacity(layers.len() + 1);
    if width > 0.0 {
        all.push(Layer {
            color: o.border_color,
            rings: contour.iter().cloned().map(Ring::Cubic).collect(),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
        });
    }
    let ground = all.len();
    all.extend_from_slice(layers);
    let line = |c| Line { path: Ring::Cubic(c), closed: true, width: long / 700.0, color: CUT, cut: true };
    let lines = if o.cut_line { contour.into_iter().map(line).collect() } else { Vec::new() };
    Art { layers: Arc::new(all), ground, lines, paper: false, frame }
}

/// The outline of the drawing, `width` pixels away from it. Holes are closed
/// and narrow bays bridged: a blade could not follow them, and the sticker
/// would tear there.
fn contour(layers: &[Layer], w: usize, h: usize, width: f64) -> Vec<Vec<Cubic>> {
    let scale = (COARSE / w.max(h).max(1) as f64).min(4.0);
    let far = (width * scale) as f32;
    let bridge = if far > 0.0 { far * 0.7 + 2.0 } else { 0.0 };
    let pad = (far + bridge).ceil() as usize + 3;
    let size = |n: usize| (n as f64 * scale).ceil() as usize + 2 * pad;
    let (rw, rh) = (size(w), size(h));
    let at = -(pad as f64) / scale;
    let view = View { width: rw, height: rh, scale, x: at, y: at };
    // How much of each pixel is covered.
    let mut inside: Vec<f32> =
        crate::preview::draw(layers, &view).chunks_exact(4).map(|p| p[3] as f32 / 255.0).collect();
    if far > 0.0 {
        grow(&mut inside, rw, rh, far + bridge);
        inside.iter_mut().for_each(|v| *v = 1.0 - *v);
        grow(&mut inside, rw, rh, bridge);
        inside.iter_mut().for_each(|v| *v = 1.0 - *v);
        // A blade likes calm curves.
        let calm = (far / 8.0).clamp(1.0, 6.0) as usize;
        for _ in 0..2 {
            inside = crate::resample::box_mean(&inside, rw, rh, calm);
        }
    }
    // What cannot be reached from the edge is a hole.
    let mut open = vec![false; rw * rh];
    let mut stack = vec![0usize];
    while let Some(i) = stack.pop() {
        if open[i] || inside[i] >= 0.5 {
            continue;
        }
        open[i] = true;
        let (x, y) = (i % rw, i / rw);
        stack.extend((x > 0).then(|| i - 1));
        stack.extend((x + 1 < rw).then(|| i + 1));
        stack.extend((y > 0).then(|| i - rw));
        stack.extend((y + 1 < rh).then(|| i + rw));
    }
    for (v, open) in inside.iter_mut().zip(&open) {
        if !open {
            *v = v.max(0.5);
        }
    }
    let labels: Vec<i32> = open.iter().map(|&open| !open as i32).collect();
    let grey = |v: u8| Rgba::new(v, v, v, 255);
    let soft = Image { width: rw, height: rh, pixels: inside.iter().map(|&v| grey((v * 255.0).round() as u8)).collect() };
    let graph = Graph::new(&labels, &[grey(0), grey(255)], rw, rh, Some(&soft));
    let arcs = graph.smooth(&Fit { corner: std::f64::consts::PI, error: 0.1 * scale.max(1.0) });
    let back = |p: Pt| Pt::new(p.x / scale + at, p.y / scale + at);
    let mut rings: Vec<Vec<Cubic>> = graph.rings(2)[1].iter().map(|r| outline::join_cubics(r, &arcs)).collect();
    rings.iter_mut().flatten().for_each(|c| *c = c.map(back));
    // Specks of a pixel or two are dirt.
    rings.retain(|r| r.len() > 1);
    rings
}

/// Let what is covered grow by `by` pixels to every side.
fn grow(cover: &mut [f32], w: usize, h: usize, by: f32) {
    let close = nearest(w, h, |i| cover[i] > 0.02);
    let mut out = vec![0f32; w * h];
    crate::parallel::rows(&mut out, w, |first, rows| {
        for (k, to) in rows.iter_mut().enumerate() {
            let i = first * w + k;
            if close[i] != NOWHERE {
                // The edge runs through the closest pixel: the less of it is
                // covered, the farther away the edge is.
                let off = between(w, i, close[i] as usize) + 0.5 - cover[close[i] as usize];
                *to = (by - off + 0.5).clamp(0.0, 1.0);
            }
        }
    });
    cover.copy_from_slice(&out);
}

// ------------------------------------------------------------ pages to paint --

/// A page with the borders of every area, a number in each and the colours that
/// belong to the numbers below.
pub fn numbers(labels: &[i32], palette: &[Rgba], w: usize, h: usize, o: &Options) -> Art {
    let long = w.max(h).max(1) as f64;
    // Work at a size where the smallest area is a handful of pixels wide.
    let shrink = (long / COARSE).max(1.0);
    let (rw, rh) = (((w as f64 / shrink) as usize).max(1), ((h as f64 / shrink) as usize).max(1));
    let mut small: Vec<i32> = (0..rw * rh)
        .map(|i| {
            let (x, y) = (i % rw, i / rw);
            let to = |v: usize, n: usize| (((v as f64 + 0.5) * shrink) as usize).min(n - 1);
            labels[to(y, h) * w + to(x, w)]
        })
        .collect();
    let mut cover = vec![0usize; palette.len()];
    small.iter().filter(|&&l| l >= 0).for_each(|&l| cover[l as usize] += 1);
    let (into, _) = crate::editor::most_alike(palette, &cover, o.paints as usize);
    small.iter_mut().filter(|l| **l >= 0).for_each(|l| *l = into[*l as usize]);
    let share = [0.020, 0.014, 0.010, 0.007, 0.005][o.detail.clamp(1, 5) as usize - 1];
    let least = (rw.max(rh) as f64 * share).max(3.0) as f32;
    let map = simple_areas(small, rw, rh, palette.len(), least);

    let graph = Graph::new(&map, palette, rw, rh, None);
    let arcs = graph.smooth(&Fit { corner: 80f64.to_radians(), error: 0.9 });
    let back = |p: Pt| Pt::new(p.x * w as f64 / rw as f64, p.y * h as f64 / rh as f64);
    let ink = Rgba::new(120, 124, 132, 255);
    let thin = long / 1100.0;
    let line = |path: Vec<Cubic>, closed: bool| Line { path: Ring::Cubic(path), closed, width: thin, color: ink, cut: false };
    let mut lines: Vec<Line> = arcs
        .iter()
        .filter(|a| !a.is_empty())
        .map(|a| line(a.iter().map(|c| c.map(back)).collect(), false))
        .collect();

    // The colour that covers most is number one.
    let mut size = vec![0usize; palette.len()];
    map.iter().filter(|&&l| l >= 0).for_each(|&l| size[l as usize] += 1);
    let mut order: Vec<usize> = (0..palette.len()).filter(|&l| size[l] > 0).collect();
    order.sort_by_key(|&l| std::cmp::Reverse(size[l]));
    let mut number = vec![0usize; palette.len()];
    order.iter().enumerate().for_each(|(i, &l)| number[l] = i + 1);

    // A number stands where its area is widest.
    let found = crate::areas::find(&map, rw, rh, false, false);
    let rim = rim_distance(&map, rw, rh, true);
    let mut spot = vec![(0f32, 0usize); found.size.len()];
    for (&(a, b), &of) in found.runs.iter().zip(&found.of) {
        for i in a as usize..b as usize {
            if rim[i] > spot[of as usize].0 {
                spot[of as usize] = (rim[i], i);
            }
        }
    }
    let tallest = long * 0.022;
    for &(room, i) in &spot {
        let n = number[map[i].max(0) as usize];
        if room <= 0.0 || n == 0 {
            continue;
        }
        let text = n.to_string();
        let room = room as f64 * w as f64 / rw as f64;
        let height = (1.7 * room / text_width(&text).hypot(1.0)).min(tallest);
        let at = back(Pt::new((i % rw) as f64 + 0.5, (i / rw) as f64 + 0.5));
        write(&mut lines, &text, at, height, ink);
    }

    // The colours: a swatch and its number, as many side by side as fit.
    let swatch = long * 0.034;
    let cell = swatch * 2.7;
    let columns = ((w as f64 / cell) as usize).clamp(1, order.len().max(1));
    let mut layers = Vec::new();
    let top = h as f64 + swatch * 1.2;
    for (i, &l) in order.iter().enumerate() {
        let (x, y) = ((i % columns) as f64 * cell, top + (i / columns) as f64 * swatch * 1.5);
        let shape = rounded(x, y, swatch, swatch, swatch * 0.22);
        lines.push(line(shape.clone(), true));
        layers.push(Layer {
            color: palette[l],
            rings: vec![Ring::Cubic(shape)],
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
        });
        let text = (i + 1).to_string();
        let height = swatch * 0.62;
        let at = Pt::new(x + swatch * 1.25 + text_width(&text) * height / 2.0, y + swatch / 2.0);
        write(&mut lines, &text, at, height, Rgba::new(40, 44, 52, 255));
    }
    let air = (long * 0.02).ceil();
    let rows = order.len().div_ceil(columns) as f64;
    let bottom = if order.is_empty() { h as f64 } else { top + rows * swatch * 1.5 - swatch * 0.5 };
    let frame = Frame {
        x: -air as i64,
        y: -air as i64,
        width: w + 2 * air as usize,
        height: (bottom + 2.0 * air).ceil() as usize,
    };
    Art { layers: Arc::new(layers), ground: 0, lines, paper: true, frame }
}

/// Only the borders between the areas, each of them once.
pub fn outlines(graph: &Graph, fit: &Fit, w: usize, h: usize) -> Art {
    let width = w.max(h) as f64 / 600.0;
    let lines = graph
        .smooth(fit)
        .into_iter()
        .filter(|a| !a.is_empty())
        .map(|a| Line { path: Ring::Cubic(a), closed: false, width, color: Rgba::new(24, 26, 32, 255), cut: false })
        .collect();
    // Half of the outermost line would be cut off.
    let air = width.ceil() as i64;
    let frame = Frame { x: -air, y: -air, width: w + 2 * air as usize, height: h + 2 * air as usize };
    Art { layers: Arc::default(), ground: 0, lines, paper: true, frame }
}

/// Every area at least about `least` pixels wide, with calm borders.
fn simple_areas(mut map: Vec<i32>, w: usize, h: usize, colours: usize, least: f32) -> Vec<i32> {
    for _ in 0..2 {
        map = most_common(&map, w, h, colours, (least * 0.45).round() as usize);
    }
    // The heart of an area lies at least that far from its border. What has no
    // heart is too narrow to paint, and goes to the hearts around it.
    let mut heart = least * 0.5;
    for round in 0..4 {
        let rim = rim_distance(&map, w, h, true);
        let found = crate::areas::find(&map, w, h, false, true);
        let mut widest = vec![0f32; found.size.len()];
        for (&(a, b), &of) in found.runs.iter().zip(&found.of) {
            let row = rim[a as usize..b as usize].iter().copied().fold(0f32, f32::max);
            widest[of as usize] = widest[of as usize].max(row);
        }
        // The first round takes the narrow parts of large areas as well, the
        // others only what is still too small as a whole.
        let mut keep = vec![false; w * h];
        let mut gone = false;
        for (&(a, b), &of) in found.runs.iter().zip(&found.of) {
            let fits = widest[of as usize] >= least * 0.62;
            gone |= !fits;
            for i in a as usize..b as usize {
                keep[i] = fits && rim[i] >= heart.min(widest[of as usize]);
            }
        }
        if round > 0 && !gone {
            break;
        }
        let close = nearest(w, h, |i| keep[i]);
        if close[0] == NOWHERE {
            break;
        }
        map = close.iter().map(|&i| map[i as usize]).collect();
        heart = 0.5;
    }
    map
}

/// How far every pixel is from the border of its area. With `edge` the edge of
/// the picture is a border as well.
fn rim_distance(map: &[i32], w: usize, h: usize, edge: bool) -> Vec<f32> {
    let close = nearest(w, h, |i| {
        let (x, y, v) = (i % w, i / w, map[i]);
        (x > 0 && map[i - 1] != v)
            || (x + 1 < w && map[i + 1] != v)
            || (y > 0 && map[i - w] != v)
            || (y + 1 < h && map[i + w] != v)
            || edge && (x == 0 || y == 0 || x + 1 == w || y + 1 == h)
    });
    let far = (w + h) as f32;
    close.iter().enumerate().map(|(i, &c)| if c == NOWHERE { far } else { between(w, i, c as usize) + 0.5 }).collect()
}

/// Give every pixel the label most pixels around it have.
fn most_common(map: &[i32], w: usize, h: usize, colours: usize, reach: usize) -> Vec<i32> {
    let mut out = map.to_vec();
    if reach == 0 {
        return out;
    }
    crate::parallel::rows(&mut out, w, |first, rows| {
        // One counter per colour, and one for nothing. The window slides along
        // the row: a column comes in on the right, one goes out on the left.
        let mut count = vec![0u32; colours + 1];
        for (k, to) in rows.chunks_exact_mut(w).enumerate() {
            let y = first + k;
            let lines = y.saturating_sub(reach)..(y + reach + 1).min(h);
            count.fill(0);
            let column = |count: &mut [u32], x: usize, add: bool| {
                for y in lines.clone() {
                    let c = &mut count[(map[y * w + x] + 1) as usize];
                    *c = if add { *c + 1 } else { *c - 1 };
                }
            };
            (0..reach.min(w)).for_each(|x| column(&mut count, x, true));
            let mut best = 0usize;
            for (x, to) in to.iter_mut().enumerate() {
                if x + reach < w {
                    column(&mut count, x + reach, true);
                }
                if x > reach {
                    column(&mut count, x - reach - 1, false);
                }
                // On a tie it stays what it is.
                let own = (map[y * w + x] + 1) as usize;
                if count[own] >= count[best] {
                    best = own;
                }
                for (c, &n) in count.iter().enumerate() {
                    if n > count[best] {
                        best = c;
                    }
                }
                *to = best as i32 - 1;
            }
        }
    });
    out
}

// ------------------------------------------------------------------ digits ----

/// How much wider than high a number is.
fn text_width(text: &str) -> f64 {
    text.len() as f64 * 0.76 - 0.16
}

/// Write a number around `at`, as strokes: they print, engrave and plot alike.
fn write(lines: &mut Vec<Line>, text: &str, at: Pt, height: f64, color: Rgba) {
    let left = at.x - text_width(text) * height / 2.0;
    for (i, c) in text.bytes().enumerate() {
        let place = |p: Pt| {
            Pt::new(left + (i as f64 * 0.76 + p.x) * height, at.y + (p.y - 0.5) * height)
        };
        for stroke in digit(c.wrapping_sub(b'0')) {
            let path = Ring::Cubic(stroke.iter().map(|c| c.map(place)).collect());
            lines.push(Line { path, closed: false, width: height * 0.09, color, cut: false });
        }
    }
}

/// The strokes of a digit in a box 0.6 wide and 1 high.
fn digit(n: u8) -> Vec<Vec<Cubic>> {
    let bow = |c: (f64, f64), r: (f64, f64), from: f64, to: f64| arc(Pt::new(c.0, c.1), r, from, to);
    match n {
        0 => vec![bow((0.3, 0.5), (0.26, 0.47), -90.0, 270.0)],
        1 => vec![corners(&[(0.1, 0.24), (0.34, 0.03), (0.34, 0.97)])],
        2 => {
            let mut s = bow((0.3, 0.29), (0.25, 0.26), 195.0, 395.0);
            let end = s[s.len() - 1][3];
            s.extend(corners(&[(end.x, end.y), (0.05, 0.97), (0.56, 0.97)]));
            vec![s]
        }
        3 => {
            let mut s = bow((0.27, 0.265), (0.23, 0.235), 205.0, 450.0);
            s.extend(bow((0.27, 0.735), (0.27, 0.235), 270.0, 515.0));
            vec![s]
        }
        4 => vec![corners(&[(0.43, 0.97), (0.43, 0.03), (0.03, 0.68), (0.58, 0.68)])],
        5 => {
            let bowl = bow((0.28, 0.66), (0.27, 0.31), 222.0, 505.0);
            let mut s = corners(&[(0.52, 0.03), (0.13, 0.03), (bowl[0][0].x, bowl[0][0].y)]);
            s.extend(bowl);
            vec![s]
        }
        6 | 9 => {
            let p = |x, y| Pt::new(x, y);
            let mut s = vec![[p(0.47, 0.03), p(0.22, 0.12), p(0.04, 0.42), p(0.04, 0.68)]];
            s.extend(bow((0.3, 0.68), (0.26, 0.29), 180.0, 540.0));
            if n == 9 {
                s.iter_mut().for_each(|c| *c = c.map(|p| Pt::new(0.6 - p.x, 1.0 - p.y)));
            }
            vec![s]
        }
        7 => vec![corners(&[(0.05, 0.03), (0.56, 0.03), (0.2, 0.97)])],
        8 => {
            let mut s = bow((0.3, 0.26), (0.21, 0.23), 90.0, 450.0);
            s.extend(bow((0.3, 0.73), (0.26, 0.24), 270.0, 630.0));
            vec![s]
        }
        _ => Vec::new(),
    }
}

/// Straight sides through these points.
fn corners(points: &[(f64, f64)]) -> Vec<Cubic> {
    points
        .windows(2)
        .map(|s| {
            let at = |t: f64| Pt::new(s[0].0 + (s[1].0 - s[0].0) * t, s[0].1 + (s[1].1 - s[0].1) * t);
            [at(0.0), at(1.0 / 3.0), at(2.0 / 3.0), at(1.0)]
        })
        .collect()
}

/// A part of an ellipse, clockwise, angles in degrees and 0 on the right.
fn arc(c: Pt, r: (f64, f64), from: f64, to: f64) -> Vec<Cubic> {
    let n = ((to - from) / 90.0).ceil().max(1.0);
    let step = ((to - from) / n).to_radians();
    let handle = 4.0 / 3.0 * (step / 4.0).tan();
    (0..n as usize)
        .map(|i| {
            let (a, b) = (from.to_radians() + i as f64 * step, from.to_radians() + (i + 1) as f64 * step);
            let on = |t: f64, pull: f64| {
                Pt::new(c.x + r.0 * (t.cos() - pull * t.sin()), c.y + r.1 * (t.sin() + pull * t.cos()))
            };
            [on(a, 0.0), on(a, handle), on(b, -handle), on(b, 0.0)]
        })
        .collect()
}

/// A box with round corners.
fn rounded(x: f64, y: f64, w: f64, h: f64, r: f64) -> Vec<Cubic> {
    let mut out: Vec<Cubic> = Vec::new();
    for (cx, cy, from) in [(x + w - r, y + r, -90.0), (x + w - r, y + h - r, 0.0), (x + r, y + h - r, 90.0), (x + r, y + r, 180.0)] {
        let corner = arc(Pt::new(cx, cy), (r, r), from, from + 90.0);
        if let Some(last) = out.last().map(|c| c[3]) {
            out.extend(corners(&[(last.x, last.y), (corner[0][0].x, corner[0][0].y)]));
        }
        out.extend(corner);
    }
    let (last, first) = (out[out.len() - 1][3], out[0][0]);
    out.extend(corners(&[(last.x, last.y), (first.x, first.y)]));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = Rgba::new(220, 30, 30, 255);
    const BLUE: Rgba = Rgba::new(30, 30, 220, 255);

    /// A square from 20 to 60 in a picture of 100.
    fn square() -> Vec<Layer> {
        let ring = Ring::Polygon(vec![(20.0, 20.0), (60.0, 20.0), (60.0, 60.0), (20.0, 60.0)]);
        vec![Layer { color: RED, rings: vec![ring], seams: Vec::new(), buried: Vec::new(), shades: Vec::new() }]
    }

    fn bounds(ring: &Ring) -> [f64; 4] {
        let Ring::Cubic(curves) = ring else { panic!("a contour is made of curves") };
        curves.iter().flatten().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |b, p| {
            [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)]
        })
    }

    #[test]
    fn a_sticker_has_its_border_all_around() {
        let o = Options { make: Make::Sticker, border: 5.0, ..Options::default() };
        let art = sticker(&square(), 100, 100, &o);
        assert_eq!((art.ground, art.layers.len(), art.lines.len()), (1, 2, 1));
        assert!(art.lines[0].cut && art.lines[0].closed);
        let b = bounds(&art.lines[0].path);
        for (got, want) in b.into_iter().zip([15.0, 15.0, 65.0, 65.0]) {
            assert!((got - want).abs() < 0.6, "five pixels away on every side: {b:?}");
        }
        let f = art.frame;
        assert!(f.x < 15 && f.y < 15 && f.x + f.width as i64 > 65, "the page holds all of it: {f:?}");
        assert!(art.printed().lines.is_empty(), "nobody prints the cut line");

        let bare = sticker(&square(), 100, 100, &Options { cut_line: false, ..o });
        assert!(bare.lines.is_empty() && bare.ground == 1);
    }

    #[test]
    fn a_sticker_of_nothing_is_the_picture() {
        let art = sticker(&[], 40, 30, &Options { make: Make::Sticker, ..Options::default() });
        assert_eq!((art.frame, art.lines.len()), (Frame { x: 0, y: 0, width: 40, height: 30 }, 0));
    }

    /// Half red, half blue, with a speck nobody could paint.
    fn halves() -> Vec<i32> {
        let mut labels: Vec<i32> = (0..200 * 100).map(|i| (i % 200 >= 100) as i32).collect();
        labels[50 * 200 + 30] = 1;
        labels
    }

    #[test]
    fn a_page_to_paint_names_every_colour_once() {
        let o = Options { make: Make::Numbers, ..Options::default() };
        let art = numbers(&halves(), &[RED, BLUE], 200, 100, &o);
        let swatches: Vec<Rgba> = art.layers.iter().map(|l| l.color).collect();
        assert_eq!(swatches.len(), 2, "{swatches:?}");
        assert!(art.paper && art.frame.height > 100, "the colours stand below the picture");
        // Two areas, two swatches: a 1 and a 2 for each, and no third number.
        let small = art.lines.iter().filter(|l| {
            let b = bounds(&l.path);
            b[2] - b[0] < 8.0 && b[3] < 100.0
        });
        assert_eq!(small.count(), 2, "one number in each area, none for the speck");
    }

    #[test]
    fn colours_that_look_alike_share_a_pot() {
        let near = Rgba::new(214, 34, 32, 255);
        let labels: Vec<i32> = (0..300 * 100).map(|i| (i % 300 / 100) as i32).collect();
        let o = Options { make: Make::Numbers, paints: 2, ..Options::default() };
        let art = numbers(&labels, &[RED, near, BLUE], 300, 100, &o);
        assert_eq!(art.layers.len(), 2);
        assert!(art.layers.iter().any(|l| l.color == BLUE), "the one that differs stays");
    }

    #[test]
    fn outlines_are_drawn_once() {
        let labels: Vec<i32> = (0..60 * 60).map(|i| (i % 60 >= 30) as i32).collect();
        let graph = Graph::new(&labels, &[RED, BLUE], 60, 60, None);
        let art = outlines(&graph, &Fit { corner: 1.4, error: 0.2 }, 60, 60);
        // The border in the middle and one around each half.
        let middle = art.lines.iter().filter(|l| {
            let b = bounds(&l.path);
            (b[0] - 30.0).abs() < 0.1 && (b[2] - 30.0).abs() < 0.1
        });
        assert_eq!(middle.count(), 1);
        assert!(art.layers.is_empty() && art.paper);
    }
}
