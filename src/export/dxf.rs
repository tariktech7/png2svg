//! DXF for laser cutters, CNC routers, CAD and Silhouette Studio.
//!
//! Release 12 is the version every program reads. It knows no Bezier curves, so
//! they become steps far shorter than a machine can show. Every colour is a
//! layer of its own, in millimetres, with y up.

use std::fmt::Write;

use crate::art::Art;
use crate::curve::cubic_at;
use crate::image::Rgba;
use crate::svg::Ring;

/// How far a step may be off the curve, in millimetres.
const OFF: f64 = 0.01;

pub fn write(art: &Art, mm_per_px: f64) -> Vec<u8> {
    let (x0, y1) = (art.frame.x as f64, art.frame.y as f64 + art.frame.height as f64);
    let place = |x: f64, y: f64| ((x - x0) * mm_per_px, (y1 - y) * mm_per_px);
    let mut names: Vec<(String, u8)> = Vec::new();
    let mut body = String::new();
    // The border of a sticker lies exactly under its cut line.
    let known = if art.lines.iter().any(|l| l.cut) { art.ground } else { 0 };
    for (i, layer) in art.layers.iter().skip(known).enumerate() {
        let name = format!("{:02}_{}", i + 1, layer.color.to_hex()[1..].to_uppercase());
        let color = index_of(layer.color);
        layer.rings.iter().for_each(|r| polyline(&mut body, &name, color, &points(r, mm_per_px, place), true));
        names.push((name, color));
    }
    for line in &art.lines {
        let (name, color) = if line.cut { ("CUT", 6) } else { ("LINES", 7) };
        if !names.iter().any(|n| n.0 == name) {
            names.push((name.to_string(), color));
        }
        polyline(&mut body, name, color, &points(&line.path, mm_per_px, place), line.closed);
    }
    let (w, h) = (art.frame.width as f64 * mm_per_px, art.frame.height as f64 * mm_per_px);
    let mut out = format!(
        "999\npng2svg {}\n0\nSECTION\n2\nHEADER\n9\n$ACADVER\n1\nAC1009\n9\n$INSUNITS\n70\n4\n9\n$EXTMIN\n10\n0.0\n20\n0.0\n30\n0.0\n\
         9\n$EXTMAX\n10\n{w:.4}\n20\n{h:.4}\n30\n0.0\n0\nENDSEC\n0\nSECTION\n2\nTABLES\n\
         0\nTABLE\n2\nLTYPE\n70\n1\n0\nLTYPE\n2\nCONTINUOUS\n70\n0\n3\nSolid line\n72\n65\n73\n0\n40\n0.0\n0\nENDTAB\n\
         0\nTABLE\n2\nLAYER\n70\n{}\n",
        crate::cli::VERSION,
        names.len()
    );
    for (name, color) in &names {
        let _ = write!(out, "0\nLAYER\n2\n{name}\n70\n0\n62\n{color}\n6\nCONTINUOUS\n");
    }
    out.push_str("0\nENDTAB\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n");
    out.push_str(&body);
    out.push_str("0\nENDSEC\n0\nEOF\n");
    // A text format of DOS days: some readers want its line ends.
    out.replace('\n', "\r\n").into_bytes()
}

fn polyline(out: &mut String, layer: &str, color: u8, points: &[(f64, f64)], closed: bool) {
    // A path that ends where it began is closed, whatever its maker says.
    let same = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).hypot(a.1 - b.1) < OFF / 10.0;
    let mut points = points;
    let mut closed = closed;
    while points.len() > 1 && same(points[0], points[points.len() - 1]) {
        points = &points[..points.len() - 1];
        closed = true;
    }
    if points.len() < 2 {
        return;
    }
    let _ = write!(out, "0\nPOLYLINE\n8\n{layer}\n62\n{color}\n66\n1\n10\n0.0\n20\n0.0\n30\n0.0\n70\n{}\n", closed as u8);
    for p in points {
        let _ = write!(out, "0\nVERTEX\n8\n{layer}\n10\n{:.4}\n20\n{:.4}\n30\n0.0\n", p.0, p.1);
    }
    let _ = write!(out, "0\nSEQEND\n8\n{layer}\n");
}

/// The corners of an outline, curves cut into steps.
fn points(ring: &Ring, mm_per_px: f64, place: impl Fn(f64, f64) -> (f64, f64)) -> Vec<(f64, f64)> {
    match ring {
        Ring::Polygon(p) => p.iter().map(|p| place(p.0, p.1)).collect(),
        Ring::Cubic(chain) => {
            let mut out: Vec<(f64, f64)> = chain.first().map(|c| place(c[0].x, c[0].y)).into_iter().collect();
            for c in chain {
                if crate::outline::is_straight(c) {
                    out.push(place(c[3].x, c[3].y));
                    continue;
                }
                // A curve strays from its steps by an eighth of its bend, over
                // the square of their number.
                let bend = |i: usize| (c[i].x - 2.0 * c[i + 1].x + c[i + 2].x).hypot(c[i].y - 2.0 * c[i + 1].y + c[i + 2].y);
                let bend = bend(0).max(bend(1)) * 6.0 * mm_per_px;
                let n = (bend / (8.0 * OFF)).sqrt().ceil().clamp(1.0, 200.0) as usize;
                out.extend((1..=n).map(|i| {
                    let p = cubic_at(c, i as f64 / n as f64);
                    place(p.x, p.y)
                }));
            }
            out
        }
    }
}

/// The closest of the 255 colours a drawing can have.
fn index_of(c: Rgba) -> u8 {
    (1..=255).min_by_key(|&i| {
        let k = colour(i);
        let d = |a: u8, b: u8| (a as i32 - b as i32).pow(2);
        d(c.r, k.r) * 3 + d(c.g, k.g) * 4 + d(c.b, k.b) * 2
    })
    .unwrap_or(7)
}

/// The colour with this number.
fn colour(i: u8) -> Rgba {
    const FIRST: [[u8; 3]; 9] = [
        [255, 0, 0], [255, 255, 0], [0, 255, 0], [0, 255, 255], [0, 0, 255], [255, 0, 255], [255, 255, 255],
        [128, 128, 128], [192, 192, 192],
    ];
    const GREY: [u8; 6] = [51, 80, 105, 130, 190, 255];
    // Ten shades for each of 24 hues: five steps down, each full and pale.
    const VALUE: [f64; 5] = [255.0, 189.0, 129.0, 104.0, 79.0];
    match i {
        0 => Rgba::new(0, 0, 0, 255),
        1..=9 => {
            let [r, g, b] = FIRST[i as usize - 1];
            Rgba::new(r, g, b, 255)
        }
        250..=255 => {
            let v = GREY[i as usize - 250];
            Rgba::new(v, v, v, 255)
        }
        _ => {
            let hue = (i / 10 - 1) as f64 / 4.0;
            let value = VALUE[(i % 10 / 2) as usize];
            let low = if i % 2 == 1 { value * 2.0 / 3.0 } else { 0.0 };
            let channel = |shift: f64| {
                let h = (hue + shift).rem_euclid(6.0);
                let k = (2.0 - (h - 3.0).abs()).clamp(0.0, 1.0);
                (low + (value - low) * k).round() as u8
            };
            Rgba::new(channel(3.0), channel(1.0), channel(5.0), 255)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_have_their_known_numbers() {
        for (i, hex) in [(10, "#ff0000"), (50, "#ffff00"), (90, "#00ff00"), (130, "#00ffff"), (170, "#0000ff"), (210, "#ff00ff"), (30, "#ff8000"), (11, "#ffaaaa"), (12, "#bd0000"), (18, "#4f0000")] {
            assert_eq!(colour(i).to_hex(), hex, "{i}");
        }
        assert_eq!(index_of(Rgba::new(255, 0, 0, 255)), 1);
        assert_eq!(index_of(Rgba::new(250, 252, 255, 255)), 7);
    }
}
