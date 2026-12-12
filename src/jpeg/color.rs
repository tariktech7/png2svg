//! Colour transforms and EXIF orientation.

use crate::image::{Image, Rgba};

#[inline]
fn clamp_channel(v: f32) -> u8 {
    if v <= 0.0 {
        0
    } else if v >= 255.0 {
        255
    } else {
        (v + 0.5) as u8
    }
}

/// BT.601 full-range YCbCr -> RGB.
#[inline]
pub fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> (u8, u8, u8) {
    let y = y as f32;
    let cb = cb as f32 - 128.0;
    let cr = cr as f32 - 128.0;
    let r = y + 1.402 * cr;
    let g = y - 0.344_136 * cb - 0.714_136 * cr;
    let b = y + 1.772 * cb;
    (clamp_channel(r), clamp_channel(g), clamp_channel(b))
}

/// Inverted CMYK (as Adobe writes it) -> RGB.
///
/// Adobe stores CMYK with every component complemented, so a stored 255 means
/// "no ink". Undo that first, then apply the usual `255 - min(255, C + K)`.
#[inline]
pub fn adobe_cmyk_to_rgb(c: u8, m: u8, y: u8, k: u8) -> (u8, u8, u8) {
    let c = 255 - c as u32;
    let m = 255 - m as u32;
    let y = 255 - y as u32;
    let k = 255 - k as u32;
    let r = 255 - (c + k).min(255);
    let g = 255 - (m + k).min(255);
    let b = 255 - (y + k).min(255);
    (r as u8, g as u8, b as u8)
}

/// Applies an EXIF orientation (1..=8) to a decoded image. Orientations 5..=8
/// transpose the image, so the returned width and height are swapped.
pub fn orient(img: Image, orientation: u8) -> Image {
    let w = img.width;
    let h = img.height;
    if orientation <= 1 || orientation > 8 || w == 0 || h == 0 {
        return img;
    }
    let (ow, oh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(ow * oh);
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let px = match img.pixels.get(sy * w + sx) {
                Some(&p) => p,
                None => Rgba::new(0, 0, 0, 255),
            };
            out.push(px);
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

    #[test]
    fn grey_stays_grey() {
        assert_eq!(ycbcr_to_rgb(128, 128, 128), (128, 128, 128));
        assert_eq!(ycbcr_to_rgb(0, 128, 128), (0, 0, 0));
        assert_eq!(ycbcr_to_rgb(255, 128, 128), (255, 255, 255));
    }

    #[test]
    fn bt601_primaries_land_on_the_expected_corners() {
        // Standard full-range YCbCr values for pure red / blue.
        assert_eq!(ycbcr_to_rgb(76, 85, 255), (254, 0, 0));
        assert_eq!(ycbcr_to_rgb(29, 255, 107), (0, 0, 254));
        assert_eq!(ycbcr_to_rgb(150, 44, 21), (0, 255, 1));
    }

    #[test]
    fn adobe_cmyk_is_stored_inverted() {
        // Stored 255 everywhere means no ink at all.
        assert_eq!(adobe_cmyk_to_rgb(255, 255, 255, 255), (255, 255, 255));
        assert_eq!(adobe_cmyk_to_rgb(0, 0, 0, 0), (0, 0, 0));
        // Full magenta ink, no K (every stored byte is complemented).
        assert_eq!(adobe_cmyk_to_rgb(255, 0, 255, 255), (255, 0, 255));
        // Full K.
        assert_eq!(adobe_cmyk_to_rgb(255, 255, 255, 0), (0, 0, 0));
    }

    fn sample_image() -> Image {
        // 2x3 with one distinct channel value per pixel: A=1, B=2, ...
        let vals = [1u8, 2, 3, 4, 5, 6];
        Image {
            width: 2,
            height: 3,
            pixels: vals.iter().map(|&v| Rgba::new(v, 0, 0, 255)).collect(),
        }
    }

    fn layout(img: &Image) -> Vec<Vec<u8>> {
        (0..img.height)
            .map(|y| (0..img.width).map(|x| img.pixels[y * img.width + x].r).collect())
            .collect()
    }

    #[test]
    fn every_exif_orientation_maps_to_the_right_pixels() {
        let cases: [(u8, u32, u32, [[u8; 3]; 2]); 8] = [
            (1, 2, 3, [[1, 2, 0], [3, 4, 0]]),
            (2, 2, 3, [[2, 1, 0], [4, 3, 0]]),
            (3, 2, 3, [[6, 5, 0], [4, 3, 0]]),
            (4, 2, 3, [[5, 6, 0], [3, 4, 0]]),
            (5, 3, 2, [[1, 3, 5], [2, 4, 6]]),
            (6, 3, 2, [[5, 3, 1], [6, 4, 2]]),
            (7, 3, 2, [[6, 4, 2], [5, 3, 1]]),
            (8, 3, 2, [[2, 4, 6], [1, 3, 5]]),
        ];
        for (orientation, w, h, rows) in cases {
            let out = orient(sample_image(), orientation);
            assert_eq!((out.width, out.height), (w as usize, h as usize), "orientation {}", orientation);
            let got = layout(&out);
            for (y, row) in rows.iter().enumerate() {
                assert_eq!(&got[y][..], &row[..(w as usize)], "orientation {} row {}", orientation, y);
            }
            assert!(out.pixels.iter().all(|p| p.a == 255));
        }
    }

    #[test]
    fn out_of_range_orientation_is_a_no_op() {
        for o in [0u8, 9, 255] {
            let out = orient(sample_image(), o);
            assert_eq!((out.width, out.height), (2, 3));
            assert_eq!(out.pixels[0].r, 1);
        }
    }
}
