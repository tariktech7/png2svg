//! How far the vector result strays from the picture it came from.
//!
//! Geometry statistics (`pipeline::analyse`) say whether the curves are smooth;
//! they cannot say whether a curve sits on the right edge. This compares the
//! original pixels with the raster of the traced paths, averages the difference
//! over a grid of cells, and returns the worst cells. Each cell is a place the
//! user can jump to and look at.
//!
//! Only pixels the result actually paints are counted: an area the user removed
//! on purpose is transparent in the result, and calling that a mistake would
//! bury the real ones.

use crate::image::{Image, Rgba};

/// Difference (0..=255, one channel) above which a pixel counts as off.
pub const OFF: f64 = 32.0;

/// Edge length of one grid cell, in label-map pixels. 24 is small enough that a
/// cell points at one object, and big enough that a few stray pixels cannot
/// make a cell the worst one.
pub const CELL: usize = 24;

/// One bad cell of the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    /// Centre of the cell, in label-map pixels.
    pub x: f64,
    pub y: f64,
    /// Mean channel difference in this cell, 0..=255.
    pub error: f64,
    /// Pixels of the cell that the result paints.
    pub pixels: usize,
}

/// The measured difference between the picture and the traced result.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Mean channel difference over every painted pixel, 0..=255.
    pub mean_error: f64,
    /// Share of the painted pixels that are further off than [`OFF`].
    pub off_share: f64,
    /// Painted pixels that went into the numbers.
    pub checked: usize,
    /// Worst cells, worst first.
    pub spots: Vec<Spot>,
}

/// Compare the source pixels with the raster of the result.
///
/// `result` is `(w * scale, h * scale)` pixels of RGBA, as `rasterize_layers`
/// writes it; every cell of the label map reads the middle pixel of its block,
/// so the comparison does not need a second raster.
pub fn compare(original: &[Rgba], result: &[u8], w: usize, h: usize, scale: usize) -> Report {
    let s = scale.max(1);
    let (rw, rh) = (w * s, h * s);
    if w == 0 || h == 0 || original.len() < w * h || result.len() < rw * rh * 4 {
        return Report::default();
    }

    let cols = (w + CELL - 1) / CELL;
    let rows = (h + CELL - 1) / CELL;
    let mut sum = vec![0.0f64; cols * rows];
    let mut count = vec![0usize; cols * rows];

    let mut total = 0.0f64;
    let mut checked = 0usize;
    let mut off = 0usize;
    let mid = s / 2;

    for y in 0..h {
        let sy = y * s + mid;
        for x in 0..w {
            let sx = x * s + mid;
            let o = (sy * rw + sx) * 4;
            if result[o + 3] < 128 {
                continue;
            }
            let src = original[y * w + x];
            let d = (src.r as i32 - result[o] as i32)
                .abs()
                .max((src.g as i32 - result[o + 1] as i32).abs())
                .max((src.b as i32 - result[o + 2] as i32).abs()) as f64;
            let cell = (y / CELL) * cols + x / CELL;
            sum[cell] += d;
            count[cell] += 1;
            total += d;
            checked += 1;
            if d > OFF {
                off += 1;
            }
        }
    }

    if checked == 0 {
        return Report::default();
    }

    let mut spots: Vec<Spot> = Vec::new();
    let per_cell = CELL * CELL;
    for row in 0..rows {
        for col in 0..cols {
            let i = row * cols + col;
            // A cell that is only a corner of something is not a place to look
            // at: a handful of pixels can average to any number.
            if count[i] * 4 < per_cell {
                continue;
            }
            let error = sum[i] / count[i] as f64;
            if error <= OFF {
                continue;
            }
            spots.push(Spot {
                x: (col * CELL) as f64 + CELL as f64 / 2.0,
                y: (row * CELL) as f64 + CELL as f64 / 2.0,
                error,
                pixels: count[i],
            });
        }
    }
    spots.sort_by(|a, b| {
        b.error
            .total_cmp(&a.error)
            .then(a.y.total_cmp(&b.y))
            .then(a.x.total_cmp(&b.x))
    });
    spots.truncate(6);

    Report {
        mean_error: total / checked as f64,
        off_share: off as f64 / checked as f64,
        checked,
        spots,
    }
}

/// How far the finished picture is from the picture that was handed in: the mean
/// difference (0..=255) and the share of pixels that are clearly off.
///
/// [`compare`] measures against the prepared pixels, which is right for finding
/// a bad spot in the editor. It says nothing about blur and resampling though: a
/// conversion that washed the picture out first would score perfectly. This one
/// averages the raster down to the original's own grid, so two conversions with
/// different settings can be held against each other.
pub fn against(original: &Image, result: &[u8], rw: usize, rh: usize) -> (f64, f64) {
    let (w, h) = (original.width, original.height);
    if w == 0 || h == 0 || rw == 0 || rh == 0 || result.len() < rw * rh * 4 {
        return (0.0, 0.0);
    }
    let span = |i: usize, n: usize, rn: usize| {
        let from = (i * rn / n).min(rn - 1);
        (from, ((i + 1) * rn / n).clamp(from + 1, rn))
    };
    let (mut total, mut off, mut checked) = (0.0f64, 0usize, 0usize);
    for y in 0..h {
        let (y0, y1) = span(y, h, rh);
        for x in 0..w {
            let (x0, x1) = span(x, w, rw);
            let mut sum = [0.0f64; 4];
            for ry in y0..y1 {
                for px in result[(ry * rw + x0) * 4..(ry * rw + x1) * 4].chunks_exact(4) {
                    let a = px[3] as f64;
                    for k in 0..3 {
                        sum[k] += px[k] as f64 * a;
                    }
                    sum[3] += a;
                }
            }
            let alpha = sum[3] / ((y1 - y0) * (x1 - x0)) as f64 / 255.0;
            // Removed on purpose, or never there: not a mistake.
            if alpha < 0.5 {
                continue;
            }
            let src = original.pixels[y * w + x];
            let sa = src.a as f64 / 255.0;
            let d = [src.r, src.g, src.b]
                .iter()
                .enumerate()
                .map(|(k, &c)| {
                    let a = c as f64 * sa + 255.0 * (1.0 - sa);
                    let b = sum[k] / sum[3] * alpha + 255.0 * (1.0 - alpha);
                    (a - b).abs()
                })
                .fold(0.0, f64::max);
            total += d;
            checked += 1;
            off += (d > OFF) as usize;
        }
    }
    let n = checked.max(1) as f64;
    (total / n, off as f64 / n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_final_score_is_taken_on_the_grid_of_the_original() {
        let mut img = Image::blank(2, 1);
        img.pixels = vec![Rgba::new(0, 0, 0, 255), Rgba::new(255, 255, 255, 255)];
        // A 2x raster: the left pixel is half black, half white - 127.5 off.
        let px = |v: u8| [v, v, v, 255];
        let row = [px(0), px(255), px(255), px(255)].concat();
        let (mean, off) = against(&img, &[row.clone(), row].concat(), 4, 2);
        assert!((mean - 63.75).abs() < 1e-9, "{mean}");
        assert_eq!(off, 0.5);
    }

    fn flat(n: usize, c: Rgba) -> Vec<Rgba> {
        vec![c; n]
    }

    fn solid_raster(w: usize, h: usize, c: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            buf.extend_from_slice(&c);
        }
        buf
    }

    #[test]
    fn identical_pictures_report_nothing() {
        let w = 48;
        let h = 48;
        let white = Rgba::new(255, 255, 255, 255);
        let report = compare(&flat(w * h, white), &solid_raster(w, h, [255, 255, 255, 255]), w, h, 1);
        assert_eq!(report.mean_error, 0.0);
        assert_eq!(report.off_share, 0.0);
        assert_eq!(report.checked, w * h);
        assert!(report.spots.is_empty(), "{:?}", report.spots);
    }

    #[test]
    fn the_worst_cell_is_the_one_that_differs() {
        let w = 96;
        let h = 48;
        let white = Rgba::new(255, 255, 255, 255);
        let mut raster = solid_raster(w, h, [255, 255, 255, 255]);
        // paint the cell at column 2, row 1 black
        for y in 24..48 {
            for x in 48..72 {
                let o = (y * w + x) * 4;
                raster[o] = 0;
                raster[o + 1] = 0;
                raster[o + 2] = 0;
            }
        }
        let report = compare(&flat(w * h, white), &raster, w, h, 1);
        assert_eq!(report.spots.len(), 1, "{:?}", report.spots);
        let spot = report.spots[0];
        assert!((spot.x - 60.0).abs() < 1e-9, "cell centre x: {}", spot.x);
        assert!((spot.y - 36.0).abs() < 1e-9, "cell centre y: {}", spot.y);
        assert!((spot.error - 255.0).abs() < 1e-9);
        assert!(report.off_share > 0.0 && report.off_share < 1.0);
    }

    #[test]
    fn a_transparent_result_is_not_measured() {
        let w = 32;
        let h = 32;
        let black = Rgba::new(0, 0, 0, 255);
        let report = compare(&flat(w * h, black), &solid_raster(w, h, [0, 0, 0, 0]), w, h, 1);
        assert_eq!(report.checked, 0, "nothing is painted, so nothing is judged");
        assert_eq!(report.mean_error, 0.0);
        assert!(report.spots.is_empty());
    }

    #[test]
    fn a_finer_raster_is_read_at_the_right_place() {
        // A 3x raster of a one-pixel-wide black stripe must land on the same
        // label-map column.
        let w = 8;
        let h = 8;
        let (s, white) = (3usize, Rgba::new(255, 255, 255, 255));
        let mut raster = solid_raster(w * s, h * s, [255, 255, 255, 255]);
        for y in 0..h * s {
            for x in 4 * s..5 * s {
                let o = (y * w * s + x) * 4;
                raster[o] = 0;
                raster[o + 1] = 0;
                raster[o + 2] = 0;
            }
        }
        let mut original = flat(w * h, white);
        for y in 0..h {
            original[y * w + 4] = Rgba::new(0, 0, 0, 255);
        }
        let report = compare(&original, &raster, w, h, s);
        assert_eq!(report.mean_error, 0.0, "the stripe sits on the right column");
    }

    #[test]
    fn mismatched_sizes_do_not_panic() {
        let report = compare(&[], &[], 10, 10, 1);
        assert_eq!(report.checked, 0);
    }
}
