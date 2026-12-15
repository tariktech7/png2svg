//! BMP decoding: what Paint saves, and what the Windows clipboard holds.
//!
//! The clipboard hands out a "packed DIB" - a BMP without its 14-byte file
//! header - so one decoder serves both. Palettes of 1, 4 and 8 bits, 16, 24 and
//! 32 bit colour and explicit bit masks are read; the two run-length formats
//! nobody writes any more are refused with a sentence.

use crate::image::{Image, Rgba};

/// A picture this large is a broken header, not a picture.
const MAX_PIXELS: usize = 400_000_000;

fn u16_at(b: &[u8], at: usize) -> Result<usize, String> {
    b.get(at..at + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]) as usize)
        .ok_or_else(short)
}

fn u32_at(b: &[u8], at: usize) -> Result<u32, String> {
    b.get(at..at + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or_else(short)
}

fn short() -> String {
    "BMP: the file ends too early".to_string()
}

/// A BMP file, starting with `BM`.
pub fn decode(bytes: &[u8]) -> Result<Image, String> {
    let data_at = u32_at(bytes, 10)? as usize;
    let dib = bytes.get(14..).ok_or_else(short)?;
    let at = data_at
        .checked_sub(14)
        .ok_or("BMP: the pixel offset points into the header")?;
    decode_at(dib, Some(at))
}

/// A DIB as it lies on the clipboard: header, palette, pixels, no file header.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn decode_dib(dib: &[u8]) -> Result<Image, String> {
    decode_at(dib, None)
}

/// Spread the bits a mask selects over 0..=255.
fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let max = mask >> mask.trailing_zeros();
    let v = (value & mask) >> mask.trailing_zeros();
    ((v as u64 * 255 + max as u64 / 2) / max as u64) as u8
}

fn decode_at(b: &[u8], data_at: Option<usize>) -> Result<Image, String> {
    let header = u32_at(b, 0)? as usize;
    if header < 40 {
        return Err("BMP: this OS/2 variant is not supported".into());
    }
    let w = u32_at(b, 4)? as i32;
    let h = u32_at(b, 8)? as i32;
    let bits = u16_at(b, 14)?;
    let compression = u32_at(b, 16)?;
    let used = u32_at(b, 32)? as usize;
    // A negative height means the rows run top down.
    let (width, height) = (w.max(0) as usize, h.unsigned_abs() as usize);
    if width == 0 || height == 0 || width.saturating_mul(height) > MAX_PIXELS {
        return Err(format!("BMP: impossible size {w} x {h}"));
    }
    // 0 = plain, 3 = bit masks, 6 = bit masks with alpha.
    if !matches!(compression, 0 | 3 | 6) {
        return Err("BMP: compressed BMP files are not supported".into());
    }

    // The masks follow a 40-byte header, or sit inside a longer one at the
    // same place. Only the longer header always has room for an alpha mask.
    let masked = compression != 0 && (bits == 16 || bits == 32);
    let masks = if masked {
        let alpha = if header >= 56 || compression == 6 {
            u32_at(b, 52)?
        } else {
            0
        };
        [u32_at(b, 40)?, u32_at(b, 44)?, u32_at(b, 48)?, alpha]
    } else if bits == 16 {
        [0x7C00, 0x03E0, 0x001F, 0]
    } else {
        [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]
    };
    let after_header = header
        + match (masked && header == 40, compression) {
            (true, 6) => 16,
            (true, _) => 12,
            _ => 0,
        };

    let entries = match bits {
        1 | 4 | 8 => {
            let full = 1usize << bits;
            if used == 0 { full } else { used.min(full) }
        }
        16 | 24 | 32 => used.min(256),
        _ => return Err(format!("BMP: {bits} bits per pixel is not supported")),
    };
    let palette: Vec<Rgba> = if bits <= 8 {
        (0..entries)
            .map(|i| {
                u32_at(b, after_header + i * 4)
                    .map(|v| Rgba::new((v >> 16) as u8, (v >> 8) as u8, v as u8, 255))
            })
            .collect::<Result<_, _>>()?
    } else {
        Vec::new()
    };

    let start = data_at.unwrap_or(after_header + entries * 4);
    let stride = (width * bits + 31) / 32 * 4;
    let need = stride.checked_mul(height).ok_or_else(short)?;
    let end = start.checked_add(need).ok_or_else(short)?;
    let data = b.get(start..end).ok_or_else(short)?;

    let mut img = Image::blank(width, height);
    let mut any_alpha = false;
    for (row, line) in data.chunks_exact(stride).enumerate() {
        let y = if h < 0 { row } else { height - 1 - row };
        for x in 0..width {
            let px = match bits {
                1 | 4 | 8 => {
                    let per = 8 / bits;
                    let shift = 8 - bits * (x % per + 1);
                    let index = (line[x / per] >> shift) as usize & ((1 << bits) - 1);
                    *palette.get(index).unwrap_or(&Rgba::new(0, 0, 0, 255))
                }
                24 => Rgba::new(line[x * 3 + 2], line[x * 3 + 1], line[x * 3], 255),
                _ => {
                    let v = if bits == 16 {
                        u16::from_le_bytes([line[x * 2], line[x * 2 + 1]]) as u32
                    } else {
                        u32::from_le_bytes([
                            line[x * 4],
                            line[x * 4 + 1],
                            line[x * 4 + 2],
                            line[x * 4 + 3],
                        ])
                    };
                    let a = channel(v, masks[3]);
                    any_alpha |= a != 0;
                    Rgba::new(channel(v, masks[0]), channel(v, masks[1]), channel(v, masks[2]), a)
                }
            };
            img.pixels[y * width + x] = px;
        }
    }
    // Most programs leave the fourth byte at zero and mean "opaque". A picture
    // that is invisible everywhere is never what was meant.
    if bits >= 16 && !any_alpha {
        for px in &mut img.pixels {
            px.a = 255;
        }
    }
    Ok(img)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A 24-bit BMP file of the given pixels, bottom-up like Paint writes it.
    pub(crate) fn encode24(w: usize, h: usize, px: &[(u8, u8, u8)]) -> Vec<u8> {
        let stride = (w * 3 + 3) / 4 * 4;
        let mut out = b"BM".to_vec();
        out.extend(((54 + stride * h) as u32).to_le_bytes());
        out.extend([0; 4]);
        out.extend(54u32.to_le_bytes());
        out.extend(header(w as i32, h as i32, 24, 0));
        for y in (0..h).rev() {
            let mut line: Vec<u8> = (0..w)
                .flat_map(|x| {
                    let (r, g, b) = px[y * w + x];
                    [b, g, r]
                })
                .collect();
            line.resize(stride, 0);
            out.extend(line);
        }
        out
    }

    fn header(w: i32, h: i32, bits: u16, compression: u32) -> Vec<u8> {
        let mut out = 40u32.to_le_bytes().to_vec();
        out.extend(w.to_le_bytes());
        out.extend(h.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend(compression.to_le_bytes());
        out.extend([0; 20]);
        out
    }

    const RED: Rgba = Rgba::new(255, 0, 0, 255);
    const BLUE: Rgba = Rgba::new(0, 0, 255, 255);

    #[test]
    fn a_24_bit_file_keeps_its_rows_and_colours() {
        let file = encode24(3, 2, &[(255, 0, 0), (1, 2, 3), (4, 5, 6), (0, 0, 255), (7, 8, 9), (0, 0, 0)]);
        let img = decode(&file).unwrap();
        assert_eq!((img.width, img.height), (3, 2));
        assert_eq!(img.pixels[0], RED, "top left stays top left");
        assert_eq!(img.pixels[3], BLUE);
        assert_eq!(img.pixels[4], Rgba::new(7, 8, 9, 255));
    }

    #[test]
    fn a_clipboard_dib_without_alpha_is_opaque() {
        let mut dib = header(2, -1, 32, 0);
        dib.extend([0, 0, 255, 0, 255, 0, 0, 0]);
        assert_eq!(decode_dib(&dib).unwrap().pixels, vec![RED, BLUE]);
    }

    #[test]
    fn a_clipboard_dib_with_masks_and_alpha_keeps_both() {
        // BI_BITFIELDS with a 40-byte header: three masks follow it.
        let mut dib = header(1, 1, 16, 3);
        for mask in [0xF800u32, 0x07E0, 0x001F] {
            dib.extend(mask.to_le_bytes());
        }
        dib.extend([0x00, 0xF8, 0, 0]);
        assert_eq!(decode_dib(&dib).unwrap().pixels, vec![RED]);

        let mut dib = header(2, 1, 32, 0);
        dib.extend([0, 0, 255, 128, 255, 0, 0, 0]);
        let img = decode_dib(&dib).unwrap();
        assert_eq!(img.pixels[0].a, 128);
        assert_eq!(img.pixels[1].a, 0);
    }

    #[test]
    fn palettes_of_one_and_four_bits_are_read() {
        let mut dib = header(3, 1, 1, 0);
        dib.extend([0, 0, 255, 0, 255, 0, 0, 0]);
        dib.extend([0b0100_0000, 0, 0, 0]);
        assert_eq!(decode_dib(&dib).unwrap().pixels, vec![RED, BLUE, RED]);
    }

    #[test]
    fn broken_files_are_sentences_and_not_panics() {
        let file = encode24(3, 2, &[(1, 1, 1); 6]);
        for cut in 0..file.len() {
            assert!(decode(&file[..cut]).is_err(), "cut at {cut}");
        }
        let mut huge = header(i32::MAX, i32::MIN, 32, 0);
        huge.extend([0; 16]);
        assert!(decode_dib(&huge).is_err());
        assert!(decode_dib(&header(4, 4, 8, 1)).is_err(), "run-length");
    }
}
