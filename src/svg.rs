//! SVG document rendering.
//!
//! A ring is either a polygon (straight `L` segments) or a chain of cubic
//! Béziers (`C` segments). Both are emitted into a single `<path>` per colour
//! with `fill-rule="evenodd"`, so outer contours and holes nest correctly
//! without any explicit orientation bookkeeping.
//!
//! For the 3D target (`--target 3d`) the writer instead emits millimetres on
//! the root element plus an explicit `fill-rule` (usually `nonzero`, with the
//! hole orientation fixed up by `crate::threed` beforehand). Both shapes go
//! through [`render_styled`]; [`render`] is the unchanged screen path.

use crate::curve::{Cubic, Point};
use crate::image::Rgba;

/// How the subpaths of one `<path>` combine into a filled region.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FillRule {
    /// Ray crossings count with their winding sign; holes must wind opposite
    /// to their outer contour. Robust against overlapping subpaths.
    Nonzero,
    /// Ray crossings count by parity; winding direction is irrelevant.
    EvenOdd,
}

impl FillRule {
    pub fn as_str(self) -> &'static str {
        match self {
            FillRule::Nonzero => "nonzero",
            FillRule::EvenOdd => "evenodd",
        }
    }
}

/// Output shaping beyond the base [`Options`]: physical units and fill rule.
/// `style = None` in [`render_styled`] reproduces the legacy screen output.
#[derive(Clone, Debug)]
pub struct RenderStyle {
    /// Millimetres per image pixel; `None` keeps the legacy px output.
    pub mm_per_px: Option<f64>,
    pub fill_rule: FillRule,
}

/// One closed contour: either straight-edged or curve-fitted.
#[derive(Clone, Debug)]
pub enum Ring {
    Polygon(Vec<Point>),
    Cubic(Vec<Cubic>),
}

impl Ring {
    /// The area inside, positive for an outline and negative for a hole.
    fn area(&self) -> f64 {
        let cross = |a: Point, b: Point| (a.0 * b.1 - b.0 * a.1) / 2.0;
        match self {
            Ring::Polygon(p) => (0..p.len()).map(|i| cross(p[i], p[(i + 1) % p.len()])).sum(),
            Ring::Cubic(chain) => chain
                .iter()
                .map(|c| {
                    let [a, b, c, d] = c.map(|p| (p.x, p.y));
                    (cross(a, b) * 6.0 + cross(a, c) * 3.0 + cross(a, d) + cross(b, c) * 3.0
                        + cross(b, d) * 3.0 + cross(c, d) * 6.0) / 10.0
                })
                .sum(),
        }
    }

    /// The number of points or curves.
    pub fn len(&self) -> usize {
        match self {
            Ring::Polygon(p) => p.len(),
            Ring::Cubic(c) => c.len(),
        }
    }
}

/// More covered borders than this get the cheap seam cover.
const SIMPLE_COVER: usize = 6000;

/// Areas of a layer that are filled with a gradient instead of its colour.
#[derive(Clone, Debug)]
pub struct Shade {
    pub gradient: crate::gradient::Gradient,
    /// The outlines it fills, as positions in [`Layer::rings`].
    pub rings: Vec<usize>,
    /// The same for [`Layer::seams`].
    pub seams: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Layer {
    pub color: Rgba,
    pub rings: Vec<Ring>,
    /// Open borders with areas that are painted later, for the seam cover.
    pub seams: Vec<Ring>,
    /// Holes that are painted over completely: `rings` with these indices can
    /// be left out when the areas may lie on top of each other.
    pub buried: Vec<usize>,
    /// What is shaded. The colour is for everything else.
    pub shades: Vec<Shade>,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub width: usize,
    pub height: usize,
    pub precision: usize,
    pub include_size: bool,
    pub scale: f64,
    pub background: Option<Rgba>,
    /// Output compactness, 0..=2 (see [`Optimize`]). `0` is the historical
    /// byte-identical output.
    pub optimize: u8,
    /// Two neighbouring areas meet along a shared edge, and an anti-aliased
    /// renderer lets a hairline of the background through it. With a width here
    /// the lower area reaches that far under the upper one. `0` keeps the areas
    /// strictly side by side.
    pub stroke: f64,
}

/// Do the areas fill the whole canvas, without a hole or a translucent spot?
fn paints_all(layers: &[Layer], w: usize, h: usize) -> bool {
    let canvas = (w * h) as f64;
    let area: f64 = layers.iter().flat_map(|l| &l.rings).map(Ring::area).sum();
    layers.iter().all(|l| l.color.a == 255) && (area.abs() - canvas).abs() < canvas * 1e-4
}

fn fmt_num(v: f64, precision: usize) -> String {
    let mut s = format!("{:.*}", precision, v);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s.is_empty() || s == "-" || s == "-0" {
        s = "0".to_string();
    }
    s
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn push_point(d: &mut String, p: Point, precision: usize) {
    d.push_str(&fmt_num(p.0, precision));
    d.push(',');
    d.push_str(&fmt_num(p.1, precision));
}

/// How compact the path data is written.
///
/// `Absolute` is the historical output and stays the default, so existing
/// documents and tests are byte-identical. The two relative levels trade a
/// little readability for a smaller file with the same geometry.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Optimize {
    /// `M x,y L x,y …` — one coordinate pair per point, always absolute.
    Absolute,
    /// `m x,y l dx,dy …` — deltas from the previous point. Roughly 10-25 %
    /// smaller, because a delta is usually a small number.
    Relative,
    /// Relative plus shorthand commands: a purely vertical step becomes `v`,
    /// a purely horizontal one `h`, and a repeated command letter is dropped.
    /// This is what vtracer's `--optimize 2` does.
    Shorthand,
}

impl Optimize {
    pub fn from_level(level: u8) -> Self {
        match level {
            0 => Optimize::Absolute,
            1 => Optimize::Relative,
            _ => Optimize::Shorthand,
        }
    }
}

/// Where the pen stands before a ring is written. After a `z` it sits on the
/// first point of the ring that just closed, so a ring after the first needs a
/// *delta* in relative mode; writing its absolute coordinate there shifted
/// every ring but the first (the letters of a traced logo landed somewhere
/// else entirely).
type Pen = (f64, f64);

fn polygon_path(d: &mut String, poly: &[Point], precision: usize, mode: Optimize, pen: &mut Pen) {
    if poly.len() < 3 {
        return;
    }
    if mode == Optimize::Absolute {
        d.push('M');
        push_point(d, poly[0], precision);
        d.push('L');
        push_point(d, poly[1], precision);
        for p in &poly[2..] {
            d.push(' ');
            push_point(d, *p, precision);
        }
        d.push('Z');
        *pen = poly[0];
        return;
    }

    // Relative: the move is where the point lies from the pen, every later
    // point is a delta from the one before it.
    d.push('m');
    push_point(d, (poly[0].0 - pen.0, poly[0].1 - pen.1), precision);
    let mut last = poly[0];
    let mut last_cmd = ' ';
    for p in &poly[1..] {
        let dx = p.0 - last.0;
        let dy = p.1 - last.1;
        last = *p;

        let (cmd, x, y) = if mode == Optimize::Shorthand && dy == 0.0 && dx != 0.0 {
            ('h', dx, 0.0)
        } else if mode == Optimize::Shorthand && dx == 0.0 && dy != 0.0 {
            ('v', 0.0, dy)
        } else {
            ('l', dx, dy)
        };
        if cmd != last_cmd {
            d.push(cmd);
            last_cmd = cmd;
        } else {
            d.push(' ');
        }
        if cmd == 'h' {
            d.push_str(&fmt_num(x, precision));
        } else if cmd == 'v' {
            d.push_str(&fmt_num(y, precision));
        } else {
            push_point(d, (x, y), precision);
        }
    }
    d.push('z');
    *pen = poly[0];
}

fn cubic_path(d: &mut String, chain: &[Cubic], precision: usize, mode: Optimize, pen: &mut Pen, close: bool) {
    if chain.is_empty() {
        return;
    }
    let relative = mode != Optimize::Absolute;
    // Deltas are measured from the rounded position, or the rounding errors of
    // a long outline would add up.
    let grid = 10f64.powi(precision as i32);
    let round = |p: crate::curve::Pt| ((p.x * grid).round() / grid, (p.y * grid).round() / grid);
    let start = round(chain[0][0]);
    if relative {
        d.push('m');
        push_point(d, (start.0 - pen.0, start.1 - pen.1), precision);
    } else {
        d.push('M');
        push_point(d, start, precision);
    }

    let mut cursor = start;
    let mut last_cmd = ' ';
    for (i, c) in chain.iter().enumerate() {
        let straight = crate::outline::is_straight(c);
        let end = round(c[3]);
        // `Z` draws the last side by itself.
        if close && straight && i + 1 == chain.len() && end == start {
            break;
        }
        let from = if relative { cursor } else { (0.0, 0.0) };
        let mut command = |d: &mut String, cmd: char| {
            let cmd = if relative { cmd.to_ascii_lowercase() } else { cmd };
            if cmd != last_cmd {
                d.push(cmd);
                last_cmd = cmd;
            } else {
                d.push(' ');
            }
        };
        if straight {
            if end == cursor {
                continue;
            }
            if end.1 == cursor.1 {
                command(d, 'H');
                d.push_str(&fmt_num(end.0 - from.0, precision));
            } else if end.0 == cursor.0 {
                command(d, 'V');
                d.push_str(&fmt_num(end.1 - from.1, precision));
            } else {
                command(d, 'L');
                push_point(d, (end.0 - from.0, end.1 - from.1), precision);
            }
        } else {
            command(d, 'C');
            for (k, p) in [round(c[1]), round(c[2]), end].into_iter().enumerate() {
                if k > 0 {
                    d.push(' ');
                }
                push_point(d, (p.0 - from.0, p.1 - from.1), precision);
            }
        }
        cursor = end;
    }
    if close {
        d.push(if relative { 'z' } else { 'Z' });
        cursor = start;
    }
    *pen = cursor;
}

/// A border that does not close.
fn open_path(d: &mut String, border: &Ring, precision: usize, mode: Optimize, pen: &mut Pen) {
    match border {
        Ring::Cubic(chain) => cubic_path(d, chain, precision, mode, pen, false),
        Ring::Polygon(p) => {
            for (i, q) in p.iter().enumerate() {
                let relative = mode != Optimize::Absolute;
                d.push(match (i, relative) {
                    (0, false) => 'M',
                    (0, true) => 'm',
                    (_, false) => 'L',
                    (_, true) => 'l',
                });
                let from = if relative { *pen } else { (0.0, 0.0) };
                push_point(d, (q.0 - from.0, q.1 - from.1), precision);
                *pen = *q;
            }
        }
    }
}

/// Builds a complete SVG document from colour layers (screen output).
pub fn render(layers: &[Layer], opts: &Options, title: Option<&str>) -> String {
    render_styled(layers, opts, None, title)
}

/// Builds the document; `style = None` is byte-for-byte the legacy screen
/// output, `Some` selects millimetre sizes and/or an explicit fill rule.
pub fn render_styled(
    layers: &[Layer],
    opts: &Options,
    style: Option<&RenderStyle>,
    title: Option<&str>,
) -> String {
    let w = opts.width;
    let h = opts.height;
    let mut out = String::with_capacity(64 * 1024);

    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    if let Some(t) = title {
        out.push_str(&format!("<!-- {} -->\n", escape(t).replace("--", "- -")));
    }
    out.push_str(&format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\"",
        w, h
    ));
    if opts.include_size {
        match style.and_then(|s| s.mm_per_px) {
            Some(mpp) => out.push_str(&format!(
                " width=\"{}mm\" height=\"{}mm\"",
                fmt_num(w as f64 * mpp, 4),
                fmt_num(h as f64 * mpp, 4)
            )),
            None => out.push_str(&format!(
                " width=\"{}\" height=\"{}\"",
                fmt_num(w as f64 * opts.scale, opts.precision),
                fmt_num(h as f64 * opts.scale, opts.precision)
            )),
        }
    }
    out.push_str(" shape-rendering=\"geometricPrecision\">\n");

    if let Some(bg) = opts.background {
        out.push_str(&format!(
            "  <rect width=\"{}\" height=\"{}\" fill=\"{}\"/>\n",
            w,
            h,
            bg.to_hex()
        ));
    }

    let fill_rule = style.map(|s| s.fill_rule).unwrap_or(FillRule::EvenOdd);
    let mode = Optimize::from_level(opts.optimize);

    // Gradients are defined once, before the paths that use them.
    let shades: Vec<&Shade> = layers.iter().flat_map(|l| &l.shades).collect();
    if !shades.is_empty() {
        out.push_str("  <defs>\n");
        for (i, shade) in shades.iter().enumerate() {
            define(&mut out, i, &shade.gradient, opts.precision);
        }
        out.push_str("  </defs>\n");
    }
    let mut number = 0;

    // Writing the covered borders a second time is worth it for artwork. In a
    // photo every area borders on dozens of similar ones: there a thin outline
    // of its own colour does the job at no cost.
    let cover = opts.stroke > 0.0;
    let borders: usize = layers.iter().flat_map(|l| &l.seams).map(Ring::len).sum();
    let simple = cover && borders > SIMPLE_COVER;
    let covered = simple && paints_all(layers, opts.width, opts.height);

    for (index, layer) in layers.iter().enumerate() {
        // A palette colour can be translucent when the picture is; `#rrggbb`
        // has no alpha channel, so it travels as `fill-opacity`.
        let alpha = if layer.color.a < 255 {
            format!(" fill-opacity=\"{}\"", fmt_num(layer.color.a as f64 / 255.0, 3))
        } else {
            String::new()
        };
        // The plain part first, then one path for each gradient.
        let mut shaded = [vec![false; layer.rings.len()], vec![false; layer.seams.len()]];
        for s in &layer.shades {
            s.rings.iter().for_each(|&i| shaded[0][i] = true);
            s.seams.iter().for_each(|&i| shaded[1][i] = true);
        }
        let rest = |of: &[bool]| (0..of.len()).filter(|&i| !of[i]).collect::<Vec<_>>();
        let mut parts = vec![(layer.color.to_hex(), rest(&shaded[0]), rest(&shaded[1]))];
        for s in &layer.shades {
            parts.push((format!("url(#g{number})"), s.rings.clone(), s.seams.clone()));
            number += 1;
        }
        for (part, (fill, rings, seams)) in parts.into_iter().enumerate() {
            let mut d = String::new();
            let mut pen: Pen = (0.0, 0.0);
            // The thin outline still lets a trace of the ground through. So
            // when the whole canvas is painted, the first colour becomes the
            // ground.
            let ground = part == 0 && index == 0 && covered;
            if ground {
                let (w, h) = (opts.width as f64, opts.height as f64);
                let canvas = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];
                polygon_path(&mut d, &canvas, opts.precision, mode, &mut pen);
            }
            for i in rings {
                if ground || cover && layer.buried.contains(&i) {
                    continue;
                }
                match &layer.rings[i] {
                    Ring::Polygon(p) => polygon_path(&mut d, p, opts.precision, mode, &mut pen),
                    Ring::Cubic(c) => cubic_path(&mut d, c, opts.precision, mode, &mut pen, true),
                }
            }
            if d.is_empty() {
                continue;
            }
            let outline = if simple {
                format!(" stroke=\"{fill}\" stroke-width=\"{}\" stroke-linejoin=\"round\"", fmt_num(opts.stroke.min(0.6), 2))
            } else {
                String::new()
            };
            out.push_str(&format!(
                "  <path fill=\"{fill}\"{alpha}{outline} fill-rule=\"{}\" d=\"{d}\"/>\n",
                fill_rule.as_str(),
            ));
            if cover && !simple && !seams.is_empty() {
                let mut d = String::new();
                let mut pen: Pen = (0.0, 0.0);
                for i in seams {
                    open_path(&mut d, &layer.seams[i], opts.precision, mode, &mut pen);
                }
                out.push_str(&format!(
                    "  <path fill=\"none\" stroke=\"{fill}\" stroke-width=\"{}\" stroke-linejoin=\"round\" vector-effect=\"non-scaling-stroke\" d=\"{d}\"/>\n",
                    fmt_num(opts.stroke, 2),
                ));
            }
        }
    }

    out.push_str("</svg>\n");
    out
}

fn define(out: &mut String, number: usize, g: &crate::gradient::Gradient, precision: usize) {
    use crate::gradient::Shape;
    let n = |v: f64| fmt_num(v, precision);
    let (kind, place) = match &g.shape {
        Shape::Radial { cx, cy, r } => {
            ("radial", format!("cx=\"{}\" cy=\"{}\" r=\"{}\"", n(*cx), n(*cy), n(*r)))
        }
        Shape::Linear { x1, y1, x2, y2 } => {
            ("linear", format!("x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"", n(*x1), n(*y1), n(*x2), n(*y2)))
        }
        Shape::Focal { cx, cy, r, fx, fy } => (
            "radial",
            format!("cx=\"{}\" cy=\"{}\" r=\"{}\" fx=\"{}\" fy=\"{}\"", n(*cx), n(*cy), n(*r), n(*fx), n(*fy)),
        ),
    };
    out.push_str(&format!("    <{kind}Gradient id=\"g{number}\" gradientUnits=\"userSpaceOnUse\" {place}>"));
    for (offset, stop) in &g.stops {
        out.push_str(&format!("<stop offset=\"{}\" stop-color=\"{}\"/>", fmt_num(*offset, 3), stop.to_hex()));
    }
    out.push_str(&format!("</{kind}Gradient>\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::Pt;

    fn sample() -> (Vec<Layer>, Options) {
        let layers = vec![Layer {
            color: Rgba::new(255, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings: vec![Ring::Polygon(vec![
                (0.0, 0.0),
                (10.0, 0.0),
                (10.0, 10.0),
                (0.0, 10.0),
            ])],
        }];
        let opts = Options {
            width: 100,
            height: 50,
            precision: 2,
            include_size: true,
            scale: 1.0,
            background: None,
            optimize: 0,
            stroke: 0.0,
        };
        (layers, opts)
    }

    #[test]
    fn a_translucent_layer_carries_its_alpha() {
        let (mut layers, opts) = sample();
        layers[0].color = Rgba::new(255, 0, 0, 128);
        let doc = render(&layers, &opts, None);
        assert!(doc.contains("fill-opacity=\"0.502\""), "{doc}");

        layers[0].color = Rgba::new(255, 0, 0, 255);
        let solid = render(&layers, &opts, None);
        assert!(!solid.contains("fill-opacity"), "opaque stays as it was");
    }

    #[test]
    fn a_gradient_layer_is_written_as_a_radial_gradient() {
        let (mut layers, opts) = sample();
        layers[0].shades = vec![Shade {
            rings: (0..layers[0].rings.len()).collect(),
            seams: Vec::new(),
            gradient: crate::gradient::Gradient {
            shape: crate::gradient::Shape::Radial {
                cx: 5.0,
                cy: 5.0,
                r: 10.0,
            },
            stops: vec![
                (0.0, Rgba::new(255, 0, 0, 255)),
                (1.0, Rgba::new(0, 0, 255, 255)),
            ],
        },
        }];
        let doc = render(&layers, &opts, None);
        assert!(doc.contains("<defs>"), "{doc}");
        assert!(doc.contains("<radialGradient id=\"g0\""), "{doc}");
        assert!(doc.contains("cx=\"5\" cy=\"5\" r=\"10\""), "{doc}");
        assert!(doc.contains("<stop offset=\"0\" stop-color=\"#ff0000\"/>"), "{doc}");
        assert!(doc.contains("<stop offset=\"1\" stop-color=\"#0000ff\"/>"), "{doc}");
        assert!(doc.contains("fill=\"url(#g0)\""), "{doc}");
        assert_eq!(d_of(&doc), d_of(&render(&sample().0, &opts, None)));

        // A linear ramp is written as a line between two points.
        layers[0].shades = vec![Shade {
            rings: (0..layers[0].rings.len()).collect(),
            seams: Vec::new(),
            gradient: crate::gradient::Gradient {
            shape: crate::gradient::Shape::Linear {
                x1: 0.0,
                y1: 2.0,
                x2: 8.0,
                y2: 2.0,
            },
            stops: vec![
                (0.0, Rgba::new(0, 0, 0, 255)),
                (1.0, Rgba::new(255, 255, 255, 255)),
            ],
        },
        }];
        let line = render(&layers, &opts, None);
        assert!(line.contains("<linearGradient id=\"g0\""), "{line}");
        assert!(line.contains("x1=\"0\" y1=\"2\" x2=\"8\" y2=\"2\""), "{line}");
        assert!(line.contains("</linearGradient>"), "{line}");
    }

    #[test]
    fn the_seam_cover_runs_along_the_shared_borders_only() {
        let (mut layers, mut opts) = sample();
        layers[0].seams = vec![Ring::Polygon(vec![(10.0, 0.0), (10.0, 10.0)])];
        let plain = render(&layers, &opts, None);
        assert!(!plain.contains("stroke"), "no stroke by default");
        opts.stroke = 0.4;
        let covered = render(&layers, &opts, None);
        assert!(covered.contains("fill=\"none\" stroke=\"#ff0000\" stroke-width=\"0.4\" stroke-linejoin=\"round\""), "{covered}");
        assert!(covered.starts_with(plain.trim_end().trim_end_matches("</svg>")), "the areas are untouched");
    }

    #[test]
    fn legacy_render_is_unchanged() {
        let (layers, opts) = sample();
        let a = render(&layers, &opts, None);
        let b = render_styled(&layers, &opts, None, None);
        assert_eq!(a, b, "style = None must be byte-identical to the legacy writer");
        assert!(a.contains("viewBox=\"0 0 100 50\""));
        assert!(a.contains("width=\"100\" height=\"50\""), "no unit suffix on screen");
        assert!(a.contains("fill-rule=\"evenodd\""));
        assert!(!a.contains("mm"), "screen output stays unitless px");
    }

    #[test]
    fn mm_style_changes_only_size_and_rule() {
        let (layers, opts) = sample();
        let style = RenderStyle {
            mm_per_px: Some(25.4 / 96.0), // 1 px = 0.264583 mm
            fill_rule: FillRule::Nonzero,
        };
        let doc = render_styled(&layers, &opts, Some(&style), None);
        assert!(doc.contains("viewBox=\"0 0 100 50\""), "viewBox stays in px");
        assert!(doc.contains("width=\"26.4583mm\" height=\"13.2292mm\""), "{doc}");
        assert!(doc.contains("fill-rule=\"nonzero\""));
    }

    // ------------------------------------------------------------------
    // --optimize: three encodings, one geometry
    // ------------------------------------------------------------------

    /// Every number in a path's `d` attribute, in order.
    fn numbers(d: &str) -> Vec<f64> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut push = |s: &str| {
            if let Ok(v) = s.parse::<f64>() {
                out.push(v);
            }
        };
        for ch in d.chars() {
            if ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+' {
                cur.push(ch);
            } else {
                push(&cur);
                cur.clear();
            }
        }
        push(&cur);
        out
    }

    /// Absolute point list of a polygon-only path, ignoring the encoding.
    /// Handles M/m L/l H/h V/v Z/z, which is all `--fit polygon` emits.
    fn polygon_points(d: &str) -> Vec<(f64, f64)> {
        let mut pts = Vec::new();
        let (mut cx, mut cy) = (0.0f64, 0.0f64);
        let (mut sx, mut sy) = (0.0f64, 0.0f64);
        let mut cmd = ' ';
        let mut buf = String::new();
        let mut args: Vec<f64> = Vec::new();

        let flush = |cmd: char, args: &mut Vec<f64>, cx: &mut f64, cy: &mut f64,
                     sx: &mut f64, sy: &mut f64, pts: &mut Vec<(f64, f64)>| {
            let rel = cmd.is_ascii_lowercase();
            match cmd.to_ascii_uppercase() {
                'M' => {
                    for (i, ch) in args.chunks(2).enumerate() {
                        if ch.len() < 2 {
                            break;
                        }
                        // the first pair is a move; further pairs are linetos.
                        // After a lowercase `m` both are relative to the
                        // current point, which is exactly what we track.
                        let (x, y) = if rel {
                            (*cx + ch[0], *cy + ch[1])
                        } else {
                            (ch[0], ch[1])
                        };
                        *cx = x;
                        *cy = y;
                        if i == 0 {
                            *sx = x;
                            *sy = y;
                        }
                        pts.push((x, y));
                    }
                }
                'L' => {
                    for ch in args.chunks(2) {
                        if ch.len() < 2 {
                            break;
                        }
                        // every pair is relative to the *previous* point, not to
                        // the point at the start of the command
                        if rel {
                            *cx += ch[0];
                            *cy += ch[1];
                        } else {
                            *cx = ch[0];
                            *cy = ch[1];
                        }
                        pts.push((*cx, *cy));
                    }
                }
                'H' => {
                    for &v in args.iter() {
                        if rel {
                            *cx += v;
                        } else {
                            *cx = v;
                        }
                        pts.push((*cx, *cy));
                    }
                }
                'V' => {
                    for &v in args.iter() {
                        if rel {
                            *cy += v;
                        } else {
                            *cy = v;
                        }
                        pts.push((*cx, *cy));
                    }
                }
                'Z' => {
                    *cx = *sx;
                    *cy = *sy;
                }
                _ => {}
            }
            args.clear();
        };

        for ch in d.chars() {
            if ch.is_ascii_alphabetic() {
                // a number may be glued straight to the next command letter
                // ("M0,0L20,0") — it must not be dropped
                if !buf.is_empty() {
                    if let Ok(v) = buf.parse::<f64>() {
                        args.push(v);
                    }
                    buf.clear();
                }
                flush(cmd, &mut args, &mut cx, &mut cy, &mut sx, &mut sy, &mut pts);
                cmd = ch;
            } else if ch.is_ascii_digit() || ch == '.' || ch == '-' || ch == '+' {
                buf.push(ch);
            } else {
                // separator: ends a number, or stands alone as a minus sign
                if !buf.is_empty() {
                    if let Ok(v) = buf.parse::<f64>() {
                        args.push(v);
                    }
                    buf.clear();
                }
            }
        }
        flush(cmd, &mut args, &mut cx, &mut cy, &mut sx, &mut sy, &mut pts);
        pts
    }

    fn polygon_layers() -> Vec<Layer> {
        // a staircase of axis-aligned edges, plus a diagonal so that neither
        // `h`/`v` nor plain relative `l` alone can encode everything
        vec![Layer {
            color: Rgba::new(0, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings: vec![
                Ring::Polygon(vec![
                    (0.0, 0.0),
                    (20.0, 0.0),
                    (20.0, 10.0),
                    (40.0, 10.0),
                    (40.0, 30.0),
                    (0.0, 30.0),
                ]),
                Ring::Polygon(vec![(50.0, 50.0), (60.0, 70.0), (70.0, 50.0)]),
            ],
        }]
    }

    fn d_of(doc: &str) -> String {
        // ` d="` with the space: a gradient's `id="g0"` also contains `d="`.
        let start = doc.find(" d=\"").expect("path") + 4;
        let rest = &doc[start..];
        let end = rest.find('"').expect("closing quote");
        rest[..end].to_string()
    }

    #[test]
    fn optimize_levels_agree_on_geometry() {
        let layers = polygon_layers();
        let mut docs = Vec::new();
        for level in 0..=2u8 {
            let opts = Options {
                optimize: level,
                ..sample().1
            };
            docs.push(render(&layers, &opts, None));
        }
        let ref_pts = polygon_points(&d_of(&docs[0]));
        assert!(ref_pts.len() >= 8, "sanity: {ref_pts:?}");
        for (level, doc) in docs.iter().enumerate().skip(1) {
            let pts = polygon_points(&d_of(doc));
            assert_eq!(
                pts, ref_pts,
                "optimize {level} must describe the same polygon as optimize 0"
            );
        }
    }

    /// Absolute start of every closed subpath in a path's `d`.
    fn subpath_starts(d: &str) -> Vec<(f64, f64)> {
        let mut out: Vec<(f64, f64)> = Vec::new();
        let (mut pen_x, mut pen_y) = (0.0f64, 0.0f64);
        for seg in d.split(['z', 'Z']) {
            let mut chars = seg.trim_start().chars();
            let cmd = match chars.next() {
                Some(c) => c,
                None => continue,
            };
            let head: String = chars
                .take_while(|c| {
                    c.is_ascii_digit()
                        || *c == '.'
                        || *c == '-'
                        || c.is_ascii_whitespace()
                        || *c == ','
                })
                .collect();
            let n: Vec<f64> = head
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse().ok())
                .collect();
            if n.len() < 2 {
                continue;
            }
            let (x, y) = if cmd.is_ascii_lowercase() {
                (pen_x + n[0], pen_y + n[1])
            } else {
                (n[0], n[1])
            };
            out.push((x, y));
            pen_x = x;
            pen_y = y;
        }
        out
    }

    #[test]
    fn every_ring_starts_where_it_belongs() {
        // The first ring deliberately starts away from the origin: after its
        // `z` the pen sits on (100,50), so the second ring's `m` has to be a
        // delta from there. Writing the absolute coordinate put every later
        // ring somewhere else - a traced logo kept only its first shape.
        let poly_layer = Layer {
            color: Rgba::new(0, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings: vec![
                Ring::Polygon(vec![
                    (100.0, 50.0),
                    (160.0, 50.0),
                    (160.0, 90.0),
                    (100.0, 90.0),
                ]),
                Ring::Polygon(vec![(300.0, 200.0), (340.0, 200.0), (340.0, 260.0)]),
            ],
        };
        let chain = |x: f64, y: f64| {
            Ring::Cubic(vec![[
                Pt::new(x, y),
                Pt::new(x + 20.0, y + 10.0),
                Pt::new(x + 40.0, y + 10.0),
                Pt::new(x + 60.0, y),
            ]])
        };
        let cubic_layer = Layer {
            color: Rgba::new(255, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings: vec![chain(120.0, 80.0), chain(400.0, 300.0)],
        };
        for layer in [poly_layer, cubic_layer] {
            let want = subpath_starts(&{
                let opts = Options {
                    optimize: 0,
                    ..sample().1
                };
                d_of(&render(&[layer.clone()], &opts, None))
            });
            assert_eq!(want.len(), 2, "one start per ring: {want:?}");
            for level in 1..=2u8 {
                let opts = Options {
                    optimize: level,
                    ..sample().1
                };
                let got = subpath_starts(&d_of(&render(&[layer.clone()], &opts, None)));
                assert_eq!(
                    got, want,
                    "optimize {level} must start every ring where level 0 does"
                );
            }
        }
    }

    #[test]
    fn optimize_shrinks_the_document() {
        let layers = polygon_layers();
        let bytes = |level: u8| {
            let opts = Options {
                optimize: level,
                ..sample().1
            };
            render(&layers, &opts, None).len()
        };
        let (b0, b1, b2) = (bytes(0), bytes(1), bytes(2));
        assert!(b1 < b0, "relative encoding must be smaller: {b1} vs {b0}");
        assert!(b2 <= b1, "shorthand must not be larger than relative: {b2} vs {b1}");
    }

    #[test]
    fn shorthand_emits_h_and_v_for_axis_aligned_steps() {
        let layers = polygon_layers();
        let opts = Options {
            optimize: 2,
            ..sample().1
        };
        let d = d_of(&render(&layers, &opts, None));
        assert!(d.starts_with('m'), "level 2 starts relative: {d}");
        assert!(d.contains('h'), "horizontal run must use h: {d}");
        assert!(d.contains('v'), "vertical run must use v: {d}");
        assert!(!d.contains('L'), "no absolute lineto in level 2: {d}");
        // The first ring is purely axis-aligned, so it must contain no lineto at
        // all.  (The triangle in the second ring has a diagonal and legitimately
        // keeps `l`.)
        let first_ring = d.split('z').next().unwrap_or("");
        assert!(
            !first_ring.contains('l'),
            "axis-aligned ring must not need l: {first_ring}"
        );
    }

    #[test]
    fn optimize_zero_is_absolute() {
        let layers = polygon_layers();
        let opts = Options {
            optimize: 0,
            ..sample().1
        };
        let d = d_of(&render(&layers, &opts, None));
        assert!(d.starts_with('M'), "level 0 keeps absolute M: {d}");
        assert!(d.contains('L'), "level 0 keeps absolute L: {d}");
        assert!(!d.contains('h') && !d.contains('v'), "no shorthand: {d}");
    }

    #[test]
    fn cubic_paths_use_relative_c() {
        // Spline output must also compact; `h`/`v` never apply to a cubic, so
        // level 2 and level 1 coincide there by design.
        //
        // The chain is deliberately long: a two-segment toy actually grows under
        // relative encoding, because every delta still needs its own sign and
        // digits while the absolute coordinates are still small.
        let mut chain = Vec::new();
        let mut x = 0.0f64;
        let mut y = 0.0f64;
        for i in 0..8 {
            let lift = if i % 2 == 0 { 3.0 } else { -3.0 };
            chain.push([
                Pt::new(x, y),
                Pt::new(x + 10.0, y + lift),
                Pt::new(x + 20.0, y + lift),
                Pt::new(x + 30.0, y),
            ]);
            x += 30.0;
            y += 0.0;
        }
        let layers = vec![Layer {
            color: Rgba::new(0, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings: vec![Ring::Cubic(chain)],
        }];
        let mut sizes = Vec::new();
        for level in 0..=2u8 {
            let opts = Options {
                optimize: level,
                ..sample().1
            };
            let d = d_of(&render(&layers, &opts, None));
            sizes.push(d.len());
            if level == 0 {
                assert!(d.starts_with('M') && d.contains('C'), "absolute cubics: {d}");
            } else {
                assert!(d.starts_with('m') && d.contains('c'), "relative cubics: {d}");
                assert!(!d.contains('C'), "no absolute cubic left: {d}");
            }
        }
        assert!(
            sizes[1] <= sizes[0],
            "relative cubics must not be larger: {sizes:?}"
        );
        assert_eq!(sizes[1], sizes[2], "h/v never apply to a cubic: {sizes:?}");
    }

    #[test]
    fn optimize_does_not_change_point_count() {
        // A dropped coordinate would show up as a different number of numbers.
        let layers = polygon_layers();
        let n = |level: u8| {
            let opts = Options {
                optimize: level,
                ..sample().1
            };
            numbers(&d_of(&render(&layers, &opts, None))).len()
        };
        assert_eq!(n(0), n(1), "relative encoding keeps every coordinate");
        assert!(n(2) <= n(0), "shorthand only ever removes numbers");
    }
}
