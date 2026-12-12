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

use crate::image::Rgba;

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

#[cfg(test)]
mod tests {
    use super::*;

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
