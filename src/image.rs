//! Minimal raster image types shared by every stage of the pipeline.

/// A single non-premultiplied 8-bit RGBA pixel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0, g: 0, b: 0, a: 0 };

    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Rgba { r, g, b, a }
    }

    /// `#rrggbb` (alpha is intentionally dropped: SVG layers are flat colours).
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Rec. 709 relative luminance in `0..=255`.
    pub fn luma(self) -> f64 {
        0.2126 * self.r as f64 + 0.7152 * self.g as f64 + 0.0722 * self.b as f64
    }

    /// Squared distance in a lightly perceptual (luma weighted) RGB space.
    pub fn dist2(self, o: Rgba) -> f64 {
        let dr = (self.r as f64 - o.r as f64) * 0.30;
        let dg = (self.g as f64 - o.g as f64) * 0.59;
        let db = (self.b as f64 - o.b as f64) * 0.11;
        dr * dr + dg * dg + db * db
    }
}

/// One sRGB channel (0..=255) as a linear-light value in `0..=1`.
fn srgb_to_linear(c: u8) -> f64 {
    let c = c as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The D65 `(L*, a*, b*)` triple for one colour. Alpha is ignored: palette
/// colours are opaque, and the editor never asks about a transparent one.
fn to_lab(c: Rgba) -> (f64, f64, f64) {
    let r = srgb_to_linear(c.r);
    let g = srgb_to_linear(c.g);
    let b = srgb_to_linear(c.b);

    // sRGB primaries -> XYZ, D65.
    let x = 0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175_0 * b;
    let z = 0.019_333_9 * r + 0.119_192_0 * g + 0.950_304_1 * b;

    // D65 reference white.
    let (xn, yn, zn) = (0.950_47, 1.0, 1.088_83);
    let f = |t: f64| {
        if t > 0.008_856 {
            t.cbrt()
        } else {
            7.787 * t + 16.0 / 116.0
        }
    };
    let fx = f(x / xn);
    let fy = f(y / yn);
    let fz = f(z / zn);

    (116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz))
}

/// CIE76 ΔE between two colours (sRGB -> linear -> XYZ -> Lab, D65).
/// Used to answer "which palette colour is closest to this one?" — RGB
/// Euclidean distance gets this badly wrong for hues of similar lightness.
pub fn lab_distance(a: Rgba, b: Rgba) -> f64 {
    let (l1, a1, b1) = to_lab(a);
    let (l2, a2, b2) = to_lab(b);
    let dl = l1 - l2;
    let da = a1 - a2;
    let db = b1 - b2;
    (dl * dl + da * da + db * db).sqrt()
}

/// Parses `#rgb`, `#rrggbb` or `rgb(r,g,b)`.
pub fn parse_color(s: &str) -> Option<Rgba> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            3 => {
                let mut it = hex.chars();
                let r = it.next()?.to_digit(16)? as u8;
                let g = it.next()?.to_digit(16)? as u8;
                let b = it.next()?.to_digit(16)? as u8;
                Some(Rgba::new(r * 17, g * 17, b * 17, 255))
            }
            6 => {
                let v = u32::from_str_radix(hex, 16).ok()?;
                Some(Rgba::new(
                    ((v >> 16) & 0xff) as u8,
                    ((v >> 8) & 0xff) as u8,
                    (v & 0xff) as u8,
                    255,
                ))
            }
            _ => None,
        };
    }
    let lower = s.to_ascii_lowercase();
    if let Some(inner) = lower.strip_prefix("rgb(").and_then(|x| x.strip_suffix(')')) {
        let parts: Vec<&str> = inner.split(',').collect();
        if parts.len() == 3 {
            let r = parts[0].trim().parse::<u8>().ok()?;
            let g = parts[1].trim().parse::<u8>().ok()?;
            let b = parts[2].trim().parse::<u8>().ok()?;
            return Some(Rgba::new(r, g, b, 255));
        }
    }
    // A couple of convenience names.
    match lower.as_str() {
        "white" => Some(Rgba::new(255, 255, 255, 255)),
        "black" => Some(Rgba::new(0, 0, 0, 255)),
        "none" | "transparent" => None,
        _ => None,
    }
}

/// A decoded 8-bit RGBA image.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Rgba>,
}

impl Image {
    pub fn blank(width: usize, height: usize) -> Self {
        Image {
            width,
            height,
            pixels: vec![Rgba::TRANSPARENT; width * height],
        }
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, px: Rgba) {
        let w = self.width;
        self.pixels[y * w + x] = px;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(r: u8, g: u8, b: u8) -> Rgba {
        Rgba::new(r, g, b, 255)
    }

    #[test]
    fn lab_distance_is_zero_for_identical_colours() {
        let red = rgb(255, 0, 0);
        assert_eq!(lab_distance(red, red), 0.0);
    }

    #[test]
    fn lab_distance_separates_black_from_white() {
        let d = lab_distance(rgb(0, 0, 0), rgb(255, 255, 255));
        assert!(d > 90.0, "black to white should be ~100 ΔE, got {}", d);
    }

    /// The user's actual example: two oranges are "the same colour family"
    /// even though one is much lighter, and neither is near a blue.
    #[test]
    fn lab_distance_groups_hues_of_different_lightness() {
        let light_orange = rgb(0xf0, 0xa0, 0x30);
        let dark_orange = rgb(0xc0, 0x60, 0x10);
        let blue = rgb(0x20, 0x50, 0xd0);

        let oranges = lab_distance(light_orange, dark_orange);
        let to_blue = lab_distance(light_orange, blue);
        assert!(
            oranges < to_blue,
            "light orange should be closer to dark orange ({:.2}) than to blue ({:.2})",
            oranges,
            to_blue
        );
    }
}
