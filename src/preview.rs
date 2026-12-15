//! Drawing the traced shapes back into pixels.
//!
//! The window shows this picture, the quality report measures it, and
//! `--preview` / `--compare` write it to a PNG, so a result can be judged
//! without an SVG viewer - by a person in a hurry or by an AI client that can
//! look at a PNG but not at path data.

use crate::curve::Cubic;
use crate::image::{Image, Rgba};
use crate::svg::{Layer, Ring};

/// How much finer than the label map the vector preview is rasterised.
///
/// The preview is a raster of the traced paths, so at 1:1 a zoomed view shows
/// the grid of that raster and the curves look like stairs even when the SVG is
/// smooth. Three times the pixels keep the preview honest up to about 300 %,
/// and the cap stops a large picture from eating memory.
pub fn vector_scale(w: usize, h: usize) -> usize {
    let px = (w * h).max(1);
    if px * 9 <= 9_000_000 {
        3
    } else if px * 4 <= 9_000_000 {
        2
    } else {
        1
    }
}

/// Rasterise the traced layers with the SVG's even-odd rule, `scale` times
/// finer than the label map.
pub fn rasterize_layers(layers: &[Layer], w: usize, h: usize, scale: usize) -> Vec<u8> {
    let s = scale.max(1);
    let (tw, th) = (w * s, h * s);
    let mut buf = vec![0u8; tw * th * 4];
    for layer in layers {
        let mut edges: Vec<(f64, f64, f64, f64)> = Vec::new();
        for ring in &layer.rings {
            let points = flatten_ring(ring);
            if points.len() < 2 {
                continue;
            }
            for i in 0..points.len() {
                let a = points[i];
                let b = points[(i + 1) % points.len()];
                if (a.1 - b.1).abs() > f64::EPSILON {
                    edges.push((a.0, a.1, b.0, b.1));
                }
            }
        }
        if edges.is_empty() {
            continue;
        }
        // An edge is bucketed by the first row it touches and dropped after its
        // last one, so a row only looks at the edges that reach it. The old
        // sweep tested every edge of the layer on every row; a photo with
        // 150 000 shapes made that billions of tests and froze the window.
        let mut entering: Vec<Vec<u32>> = vec![Vec::new(); th];
        for (i, &(_, y0, _, y1)) in edges.iter().enumerate() {
            let first = (y0.min(y1) * s as f64 - 0.5).ceil().max(0.0) as usize;
            if first < th {
                entering[first].push(i as u32);
            }
        }
        let mut active: Vec<u32> = Vec::with_capacity(64);
        let mut xs: Vec<f64> = Vec::with_capacity(64);
        for (y, starts) in entering.iter().enumerate() {
            active.extend_from_slice(starts);
            let sy = (y as f64 + 0.5) / s as f64;
            xs.clear();
            active.retain(|&i| {
                let (x0, y0, x1, y1) = edges[i as usize];
                if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                    let t = (sy - y0) / (y1 - y0);
                    xs.push(x0 + t * (x1 - x0));
                }
                // Still needed on a later row?
                y0.max(y1) > sy
            });
            if xs.len() < 2 {
                continue;
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for pair in xs.chunks(2) {
                if pair.len() < 2 {
                    break;
                }
                let x_from = (pair[0] * s as f64).ceil().max(0.0) as usize;
                let x_to = ((pair[1] * s as f64).floor() as isize).min(tw as isize - 1);
                if x_to < 0 {
                    continue;
                }
                for x in x_from..=(x_to as usize).min(tw - 1) {
                    let o = (y * tw + x) * 4;
                    // A gradient layer is the one place a fill is not one flat
                    // colour, so the colour is read per pixel here. The preview
                    // must show the ramp the file contains, not the band colour
                    // behind it.
                    let colour = match &layer.gradient {
                        Some(g) => {
                            let px = (x as f64 + 0.5) / s as f64;
                            let py = (y as f64 + 0.5) / s as f64;
                            let t = match &g.shape {
                                crate::gradient::Shape::Radial { cx, cy, r } => {
                                    ((px - cx).powi(2) + (py - cy).powi(2)).sqrt() / r.max(1e-9)
                                }
                                crate::gradient::Shape::Linear { x1, y1, x2, y2 } => {
                                    let (dx, dy) = (x2 - x1, y2 - y1);
                                    let len2 = dx * dx + dy * dy;
                                    if len2 <= 1e-12 {
                                        0.0
                                    } else {
                                        ((px - x1) * dx + (py - y1) * dy) / len2
                                    }
                                }
                            };
                            g.at(t)
                        }
                        None => layer.color,
                    };
                    if colour.a >= 255 {
                        buf[o] = colour.r;
                        buf[o + 1] = colour.g;
                        buf[o + 2] = colour.b;
                        buf[o + 3] = 255;
                    } else {
                        // Source-over on straight alpha, so a translucent layer
                        // keeps its alpha and the checkerboard behind the pane
                        // shows through, exactly as in the file. Painting it
                        // opaque would show a solid picture that is not what
                        // the SVG says.
                        let a = colour.a as f64 / 255.0;
                        let da = buf[o + 3] as f64 / 255.0;
                        let out = a + da * (1.0 - a);
                        if out > 0.0 {
                            let src = [colour.r, colour.g, colour.b];
                            for (k, s) in src.iter().enumerate() {
                                let dst = buf[o + k] as f64;
                                let v = (*s as f64 * a + dst * da * (1.0 - a)) / out;
                                buf[o + k] = v.round().clamp(0.0, 255.0) as u8;
                            }
                            buf[o + 3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
        }
    }
    buf
}

pub fn flatten_ring(ring: &Ring) -> Vec<(f64, f64)> {
    match ring {
        Ring::Polygon(points) => points.iter().map(|p| (p.0, p.1)).collect(),
        Ring::Cubic(chain) => {
            let mut out: Vec<(f64, f64)> = Vec::with_capacity(chain.len() * 8);
            for cubic in chain {
                let pts = flatten_cubic(cubic);
                for p in pts.iter().take(8) {
                    out.push(*p);
                }
            }
            out
        }
    }
}

pub fn flatten_cubic(c: &Cubic) -> [(f64, f64); 8] {
    let [p0, p1, p2, p3] = *c;
    let mut out = [(0.0, 0.0); 8];
    // Seven steps plus both ends: the last sample must land on the end point,
    // otherwise every curve stops one step short at each join.
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f64 / 7.0;
        let u = 1.0 - t;
        let x = u * u * u * p0.x + 3.0 * u * u * t * p1.x + 3.0 * u * t * t * p2.x + t * t * t * p3.x;
        let y = u * u * u * p0.y + 3.0 * u * u * t * p1.y + 3.0 * u * t * t * p2.y + t * t * t * p3.y;
        *slot = (x, y);
    }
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

/// The layers as a picture with smooth edges and real transparency.
pub fn picture(layers: &[Layer], w: usize, h: usize, max: usize) -> Image {
    let s = vector_scale(w, h);
    let buf = rasterize_layers(layers, w, h, s);
    let img = Image {
        width: w * s,
        height: h * s,
        pixels: buf
            .chunks_exact(4)
            .map(|p| Rgba::new(p[0], p[1], p[2], p[3]))
            .collect(),
    };
    fit(img, max)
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
}
