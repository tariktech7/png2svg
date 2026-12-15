//! High-quality upscaling, used to trace a raster at higher precision.
//!
//! The tracer follows the boundary between palette entries, and that boundary
//! runs along pixel edges. On a shallow diagonal — a horizon, a cheek, the rim
//! of a lens — the boundary is therefore a 1-px staircase, and no curve fitter
//! can make it smooth: every step is a 90° turn, and a 90° turn is a corner by
//! any corner threshold worth having.
//!
//! Upscaling first turns that staircase into a smooth ramp. The quantiser then
//! puts the boundary where the ramp crosses the midpoint, which lands *between*
//! the original pixel edges, so the tracer sees a clean diagonal and the spline
//! fit has something it can actually smooth. The output keeps the original
//! pixel size (`Config::scale` is divided by the factor), so this costs
//! precision in the maths, not resolution in the result.
//!
//! Catmull-Rom rather than bilinear: bilinear leaves visible diamond-shaped
//! creases along the diagonals it is supposed to be fixing.

use crate::image::{Image, Rgba};

/// Differences up to about this many levels are noise and get evened out;
/// anything clearly above is an edge and stays.
const NOISE: f32 = 8.0;

/// Even out noise and compression blocks without touching the edges.
///
/// The border between two bands of a ramp is where the colour crosses the
/// middle between them, and on a shallow ramp a single level of noise moves
/// that place by many pixels. So the ramps have to be smooth before the bands
/// are cut. A plain blur would take the edges along with the noise; this is a
/// guided filter (He et al.): around every pixel it looks at how much the
/// colours vary, and keeps the pixel where they vary a lot.
///
/// `strength` sets the reach, 2.5 pixels each; 0 returns the image unchanged.
pub fn smooth(img: &Image, strength: f64) -> Image {
    let (w, h) = (img.width, img.height);
    if strength <= 0.0 || w == 0 || h == 0 {
        return img.clone();
    }
    let reach = (strength * 2.5).round().max(1.0) as usize;
    let plane = |of: fn(&Rgba) -> f32| -> Vec<f32> {
        img.pixels.iter().map(|p| of(p) * p.a as f32 / 255.0).collect()
    };
    let rgb = [plane(|p| p.r as f32), plane(|p| p.g as f32), plane(|p| p.b as f32)];
    // How much the colours around a pixel vary, over all three channels.
    let mut means: Vec<Vec<f32>> = Vec::new();
    let mut vary = vec![0f32; w * h];
    for parts in in_threads(rgb.iter().map(|c| move || {
        let squares: Vec<f32> = c.iter().map(|v| v * v).collect();
        (box_mean(c, w, h, reach), box_mean(&squares, w, h, reach))
    })) {
        let (mean, squares) = parts;
        for ((v, m), s) in vary.iter_mut().zip(&mean).zip(&squares) {
            *v = v.max(s - m * m);
        }
        means.push(mean);
    }
    let keep: Vec<f32> = vary.iter().map(|v| v / (v + NOISE * NOISE)).collect();
    let keep = &keep;
    let mut jobs: Vec<Box<dyn FnOnce() -> Vec<f32> + Send + '_>> =
        vec![Box::new(move || box_mean(keep, w, h, reach))];
    for m in &means {
        jobs.push(Box::new(move || {
            let rest: Vec<f32> = m.iter().zip(keep).map(|(m, k)| m * (1.0 - k)).collect();
            box_mean(&rest, w, h, reach)
        }));
    }
    let done = in_threads(jobs);
    let pixels = (0..w * h)
        .map(|i| {
            let p = img.pixels[i];
            if p.a == 0 {
                return p;
            }
            let k = done[0][i];
            let one = |c: usize| {
                let v = (k * rgb[c][i] + done[c + 1][i]) * 255.0 / p.a as f32;
                v.round().clamp(0.0, 255.0) as u8
            };
            // Beside transparency the mean is too dark to be of any use.
            if p.a < 255 { p } else { Rgba::new(one(0), one(1), one(2), p.a) }
        })
        .collect();
    Image { width: w, height: h, pixels }
}

/// Run the jobs side by side and return what they made, in order.
fn in_threads<T: Send, F: FnOnce() -> T + Send>(jobs: impl IntoIterator<Item = F>) -> Vec<T> {
    std::thread::scope(|scope| {
        let running: Vec<_> = jobs.into_iter().map(|job| scope.spawn(job)).collect();
        running.into_iter().map(|t| t.join().expect("a filter thread")).collect()
    })
}

/// The mean over a square of `reach` pixels to every side, cut off at the edge
/// of the picture. The cost does not depend on the reach.
fn box_mean(src: &[f32], w: usize, h: usize, reach: usize) -> Vec<f32> {
    let mut rows = vec![0f32; w * h];
    for (from, to) in src.chunks(w).zip(rows.chunks_mut(w)) {
        let mut sum: f64 = from[..reach.min(w)].iter().map(|v| *v as f64).sum();
        for x in 0..w {
            if x + reach < w {
                sum += from[x + reach] as f64;
            }
            if x > reach {
                sum -= from[x - reach - 1] as f64;
            }
            let n = (x + reach).min(w - 1) - x.saturating_sub(reach) + 1;
            to[x] = (sum / n as f64) as f32;
        }
    }
    let mut out = vec![0f32; w * h];
    let mut sums = vec![0f64; w];
    for row in rows.chunks(w).take(reach.min(h)) {
        for (s, v) in sums.iter_mut().zip(row) {
            *s += *v as f64;
        }
    }
    for y in 0..h {
        if y + reach < h {
            for (s, v) in sums.iter_mut().zip(&rows[(y + reach) * w..]) {
                *s += *v as f64;
            }
        }
        if y > reach {
            for (s, v) in sums.iter_mut().zip(&rows[(y - reach - 1) * w..]) {
                *s -= *v as f64;
            }
        }
        let n = ((y + reach).min(h - 1) - y.saturating_sub(reach) + 1) as f64;
        for (o, s) in out[y * w..(y + 1) * w].iter_mut().zip(&sums) {
            *o = (*s / n) as f32;
        }
    }
    out
}

/// Catmull-Rom kernel (a = -0.5), support ±2.
fn kernel(x: f64) -> f64 {
    let a = x.abs();
    if a < 1.0 {
        1.5 * a * a * a - 2.5 * a * a + 1.0
    } else if a < 2.0 {
        -0.5 * a * a * a + 2.5 * a * a - 4.0 * a + 2.0
    } else {
        0.0
    }
}

/// Premultiplied channels, so a transparent pixel cannot bleed its colour into
/// a neighbour and leave a dark halo around the edge.
///
/// The factor is `a / 255`, not `a`: `from_premul` divides by the accumulated
/// alpha and multiplies by 255 again, so anything else overflows and clamps
/// every opaque pixel to white.
fn to_premul(p: Rgba) -> [f64; 4] {
    let a = p.a as f64 / 255.0;
    [p.r as f64 * a, p.g as f64 * a, p.b as f64 * a, p.a as f64]
}

fn from_premul(c: [f64; 4]) -> Rgba {
    let a = c[3].clamp(0.0, 255.0);
    if a <= 0.0 {
        return Rgba::TRANSPARENT;
    }
    let inv = 255.0 / a;
    Rgba {
        r: (c[0] * inv).clamp(0.0, 255.0).round() as u8,
        g: (c[1] * inv).clamp(0.0, 255.0).round() as u8,
        b: (c[2] * inv).clamp(0.0, 255.0).round() as u8,
        a: a.round() as u8,
    }
}

/// One separable pass along a row or a column.
///
/// `src(x)` yields the premultiplied sample at an integer source coordinate;
/// `dst` is indexed by the output coordinate along the same axis.
fn pass<F>(len: usize, out_len: usize, factor: f64, src: F, dst: &mut [[f64; 4]]) 
where
    F: Fn(usize) -> [f64; 4],
{
    for o in 0..out_len {
        // Map the output pixel centre back to source space, so the image does
        // not shift by half a pixel when the factor is odd.
        let centre = (o as f64 + 0.5) / factor - 0.5;
        let base = centre.floor();
        let frac = centre - base;
        let i0 = base as isize;

        let mut acc = [0.0f64; 4];
        let mut sum = 0.0f64;
        for t in -1..=2 {
            let idx = i0 + t;
            // Clamp at the border: extending with the edge pixel keeps a flat
            // frame flat instead of fading it out towards transparent.
            let idx = idx.clamp(0, len as isize - 1) as usize;
            let w = kernel(frac - t as f64);
            if w == 0.0 {
                continue;
            }
            sum += w;
            let s = src(idx);
            for c in 0..4 {
                acc[c] += s[c] * w;
            }
        }
        if sum != 0.0 {
            for c in 0..4 {
                acc[c] /= sum;
            }
        }
        dst[o] = acc;
    }
}

/// Scale `img` by an integer factor with a Catmull-Rom filter.
///
/// A factor of 0 or 1 returns the image unchanged, so callers can pass the
/// configured value straight through.
/// Area-average downscale by a fractional factor.
///
/// A picture bigger than the trace budget is traced smaller instead of not at
/// all: one output pixel is the average of every source pixel it covers, so a
/// 24 MP photo shrinks to a traceable size without the speckle a nearest-pixel
/// pick would leave on every edge. Colour is weighted by alpha, so a soft edge
/// against a transparent field does not turn into a dark rim.
pub fn shrink(img: &Image, factor: f64) -> Image {
    if factor <= 1.0 || img.width == 0 || img.height == 0 {
        return img.clone();
    }
    let (w, h) = (img.width, img.height);
    let ow = ((w as f64 / factor).round() as usize).max(1);
    let oh = ((h as f64 / factor).round() as usize).max(1);
    let mut out = vec![Rgba::TRANSPARENT; ow * oh];
    let sx = w as f64 / ow as f64;
    let sy = h as f64 / oh as f64;

    // Rows are independent, so the work goes out to the cores a big picture
    // deserves.
    let threads = crate::parallel::threads().min(oh).max(1);
    let band = (oh + threads - 1) / threads;
    std::thread::scope(|scope| {
        for (band_index, rows) in out.chunks_mut(band.max(1) * ow).enumerate() {
            scope.spawn(move || {
                for (k, row) in rows.chunks_mut(ow).enumerate() {
                    let y = band_index * band + k;
                    let y0 = (y as f64 * sy) as usize;
                    let y1 = (((y + 1) as f64 * sy).ceil() as usize).clamp(y0 + 1, h);
                    for x in 0..ow {
                        let x0 = (x as f64 * sx) as usize;
                        let x1 = (((x + 1) as f64 * sx).ceil() as usize).clamp(x0 + 1, w);
                        let mut acc = [0u64; 3];
                        let mut alpha = 0u64;
                        let mut n = 0u64;
                        for yy in y0..y1 {
                            for xx in x0..x1 {
                                let p = img.pixels[yy * w + xx];
                                let a = p.a as u64;
                                acc[0] += p.r as u64 * a;
                                acc[1] += p.g as u64 * a;
                                acc[2] += p.b as u64 * a;
                                alpha += a;
                                n += 1;
                            }
                        }
                        row[x] = if alpha == 0 || n == 0 {
                            Rgba::TRANSPARENT
                        } else {
                            Rgba::new(
                                (acc[0] / alpha) as u8,
                                (acc[1] / alpha) as u8,
                                (acc[2] / alpha) as u8,
                                (alpha / n) as u8,
                            )
                        };
                    }
                }
            });
        }
    });
    Image {
        width: ow,
        height: oh,
        pixels: out,
    }
}

pub fn upscale(img: &Image, factor: u32) -> Image {
    let f = factor as usize;
    if f <= 1 || img.width == 0 || img.height == 0 {
        return img.clone();
    }
    let (w, h) = (img.width, img.height);
    let (ow, oh) = (w * f, h * f);
    let factor_f = f as f64;

    // Horizontal pass: w -> ow, keeping h rows.
    let mut rows: Vec<[f64; 4]> = Vec::with_capacity(ow * h);
    let mut line = vec![[0.0f64; 4]; ow];
    for y in 0..h {
        let row = &img.pixels[y * w..(y + 1) * w];
        pass(w, ow, factor_f, |x| to_premul(row[x]), &mut line);
        rows.extend_from_slice(&line);
    }

    // Vertical pass: h -> oh, per output column.
    let mut out = vec![Rgba::TRANSPARENT; ow * oh];
    let mut col = vec![[0.0f64; 4]; oh];
    for x in 0..ow {
        pass(h, oh, factor_f, |y| rows[y * ow + x], &mut col);
        for y in 0..oh {
            out[y * ow + x] = from_premul(col[y]);
        }
    }

    Image {
        width: ow,
        height: oh,
        pixels: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, c: Rgba) -> Image {
        Image {
            width: w,
            height: h,
            pixels: vec![c; w * h],
        }
    }

    #[test]
    fn noise_goes_and_edges_stay() {
        let (w, h) = (40, 30);
        let mut img = solid(w, h, Rgba::new(100, 100, 100, 255));
        for (i, p) in img.pixels.iter_mut().enumerate() {
            let noise = [0, 3, 1, 4, 2][(i * 7 + i / w * 3) % 5];
            let v = if i % w < 20 { 60 } else { 200 } + noise;
            *p = Rgba::new(v, v, v, 255);
        }
        let out = smooth(&img, 1.2);
        let at = |x: usize| out.pixels[15 * w + x].r as i32;
        assert!((at(8) - 62).abs() <= 1 && (at(32) - 202).abs() <= 1, "{} {}", at(8), at(32));
        assert!((at(19) - 62).abs() <= 8 && (at(20) - 202).abs() <= 8, "the edge is soft now");
        assert_eq!(smooth(&img, 0.0).pixels, img.pixels);
    }

    #[test]
    fn a_smoothed_flat_picture_is_the_same() {
        let img = solid(7, 5, Rgba::new(10, 200, 30, 255));
        assert_eq!(smooth(&img, 3.0).pixels, img.pixels);
    }

    #[test]
    fn factor_one_is_a_no_op() {
        let img = solid(3, 2, Rgba::new(10, 20, 30, 255));
        let out = upscale(&img, 1);
        assert_eq!((out.width, out.height), (3, 2));
        assert_eq!(out.pixels, img.pixels);
    }

    #[test]
    fn a_flat_colour_stays_exactly_flat() {
        // Any ringing at the border would show up as a darker frame around
        // every traced image, so this has to be exact, not approximate.
        let c = Rgba::new(200, 100, 50, 255);
        let out = upscale(&solid(4, 4, c), 3);
        assert_eq!((out.width, out.height), (12, 12));
        assert!(out.pixels.iter().all(|p| *p == c), "flat image gained texture");
    }

    #[test]
    fn the_size_multiplies_and_the_aspect_is_kept() {
        let img = solid(7, 3, Rgba::new(0, 0, 0, 255));
        let out = upscale(&img, 4);
        assert_eq!((out.width, out.height), (28, 12));
    }

    #[test]
    fn a_hard_edge_becomes_a_ramp_without_overshoot() {
        // Left half black, right half white: the upscaled version must contain
        // intermediate values (that is the whole point) and must not ring past
        // the endpoints.
        let (w, h) = (4usize, 1usize);
        let mut pixels = Vec::new();
        for x in 0..w {
            let v = if x < 2 { 0 } else { 255 };
            pixels.push(Rgba::new(v, v, v, 255));
        }
        let img = Image { width: w, height: h, pixels };
        let out = upscale(&img, 4);
        assert_eq!(out.width, 16);
        let greys: Vec<u8> = out.pixels.iter().map(|p| p.r).collect();
        assert!(greys.iter().any(|&v| v > 10 && v < 245), "no ramp: {:?}", greys);
        assert_eq!(greys.iter().copied().max().unwrap(), 255);
        assert_eq!(greys.iter().copied().min().unwrap(), 0);
    }

    #[test]
    fn transparency_does_not_bleed_colour() {
        // A red pixel next to a fully transparent one. With straight (not
        // premultiplied) filtering the transparent neighbour would contribute
        // black and the edge would darken.
        let mut img = solid(2, 1, Rgba::TRANSPARENT);
        img.pixels[0] = Rgba::new(255, 0, 0, 255);
        let out = upscale(&img, 2);
        for p in &out.pixels {
            if p.a > 0 {
                assert_eq!((p.r, p.g, p.b), (255, 0, 0), "edge colour was polluted: {:?}", p);
            }
        }
    }
}
