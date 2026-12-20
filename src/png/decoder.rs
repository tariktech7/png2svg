//! PNG container decoding: chunks, scanline filters, bit depths, Adam7.

use super::inflate::zlib_decompress;
use crate::image::{Image, Rgba};

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Maximum number of pixels we are willing to allocate for (matches JPEG).
const MAX_PIXELS: usize = 64_000_000;

#[derive(Clone, Copy, Debug)]
struct Ihdr {
    width: usize,
    height: usize,
    bit_depth: u8,
    color_type: u8,
    interlace: u8,
}

#[derive(Clone, Copy, Debug)]
struct PassData {
    x0: usize,
    y0: usize,
    dx: usize,
    dy: usize,
    w: usize,
    h: usize,
}

fn read_u32(b: &[u8]) -> u32 {
    ((b[0] as u32) << 24) | ((b[1] as u32) << 16) | ((b[2] as u32) << 8) | b[3] as u32
}

fn parse_ihdr(body: &[u8]) -> Result<Ihdr, String> {
    if body.len() < 13 {
        return Err("PNG: IHDR chunk is too short".into());
    }
    let width = read_u32(&body[0..4]) as usize;
    let height = read_u32(&body[4..8]) as usize;
    let bit_depth = body[8];
    let color_type = body[9];
    let compression = body[10];
    let filter = body[11];
    let interlace = body[12];

    if width == 0 || height == 0 {
        return Err("PNG: image has a zero dimension".into());
    }
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "PNG: image dimensions overflow".to_string())?;
    if pixels > MAX_PIXELS {
        return Err(format!(
            "PNG: image too large: {}x{} ({} pixels, limit {})",
            width, height, pixels, MAX_PIXELS
        ));
    }
    if compression != 0 {
        return Err("PNG: unsupported compression method".into());
    }
    if filter != 0 {
        return Err("PNG: unsupported filter method".into());
    }
    if interlace > 1 {
        return Err("PNG: unsupported interlace method".into());
    }
    let depth_ok = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        4 | 6 => matches!(bit_depth, 8 | 16),
        _ => false,
    };
    if !depth_ok {
        return Err(format!(
            "PNG: invalid bit depth {} for colour type {}",
            bit_depth, color_type
        ));
    }
    Ok(Ihdr {
        width,
        height,
        bit_depth,
        color_type,
        interlace,
    })
}

fn channels_of(color_type: u8) -> usize {
    match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 0,
    }
}

fn pass_layout(width: usize, height: usize, pass: usize) -> Option<PassData> {
    const X0: [usize; 7] = [0, 4, 0, 2, 0, 1, 0];
    const Y0: [usize; 7] = [0, 0, 4, 0, 2, 0, 1];
    const DX: [usize; 7] = [8, 8, 4, 4, 2, 2, 1];
    const DY: [usize; 7] = [8, 8, 8, 4, 4, 2, 2];
    let (x0, y0, dx, dy) = (X0[pass], Y0[pass], DX[pass], DY[pass]);
    if width <= x0 || height <= y0 {
        return None;
    }
    let w = (width - x0 + dx - 1) / dx;
    let h = (height - y0 + dy - 1) / dy;
    if w == 0 || h == 0 {
        return None;
    }
    Some(PassData {
        x0,
        y0,
        dx,
        dy,
        w,
        h,
    })
}

fn paeth(a: u16, b: u16, c: u16) -> u16 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn unfilter(
    raw: &[u8],
    cursor: &mut usize,
    row_bytes: usize,
    bpp: usize,
    prev: &[u8],
    cur: &mut [u8],
) -> Result<(), String> {
    if *cursor >= raw.len() {
        return Err("PNG: missing scanline filter byte".into());
    }
    let ft = raw[*cursor];
    *cursor += 1;
    let end = cursor
        .checked_add(row_bytes)
        .ok_or_else(|| "PNG: truncated scanline data".to_string())?;
    if end > raw.len() {
        return Err("PNG: truncated scanline data".into());
    }
    let src = &raw[*cursor..end];
    *cursor = end;

    match ft {
        0 => cur.copy_from_slice(src),
        1 => {
            for i in 0..row_bytes {
                let a = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                cur[i] = (src[i] as u16).wrapping_add(a) as u8;
            }
        }
        2 => {
            for i in 0..row_bytes {
                let b = prev[i] as u16;
                cur[i] = (src[i] as u16).wrapping_add(b) as u8;
            }
        }
        3 => {
            for i in 0..row_bytes {
                let a = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                let b = prev[i] as u16;
                cur[i] = (src[i] as u16).wrapping_add((a + b) / 2) as u8;
            }
        }
        4 => {
            for i in 0..row_bytes {
                let a = if i >= bpp { cur[i - bpp] as u16 } else { 0 };
                let b = prev[i] as u16;
                let c = if i >= bpp { prev[i - bpp] as u16 } else { 0 };
                cur[i] = (src[i] as u16).wrapping_add(paeth(a, b, c)) as u8;
            }
        }
        other => return Err(format!("PNG: unknown scanline filter type {}", other)),
    }
    Ok(())
}

fn expand_row(row: &[u8], samples: usize, depth: u8, out: &mut Vec<u16>) {
    out.clear();
    match depth {
        8 => {
            for i in 0..samples {
                out.push(row[i] as u16);
            }
        }
        16 => {
            for i in 0..samples {
                out.push(((row[2 * i] as u16) << 8) | row[2 * i + 1] as u16);
            }
        }
        1 => {
            for i in 0..samples {
                let byte = row[i / 8];
                let shift = 7 - (i % 8);
                out.push(((byte >> shift) & 1) as u16);
            }
        }
        2 => {
            for i in 0..samples {
                let byte = row[i / 4];
                let shift = 6 - 2 * (i % 4);
                out.push(((byte >> shift) & 3) as u16);
            }
        }
        4 => {
            for i in 0..samples {
                let byte = row[i / 2];
                let shift = 4 - 4 * (i % 2);
                out.push(((byte >> shift) & 0x0f) as u16);
            }
        }
        _ => {}
    }
}

fn scale(value: u16, depth: u8) -> u8 {
    match depth {
        1 => {
            if value != 0 {
                255
            } else {
                0
            }
        }
        2 => (value as u32 * 85) as u8,
        4 => (value as u32 * 17) as u8,
        8 => value as u8,
        _ => (value >> 8) as u8,
    }
}

fn sample_to_rgba(
    s: &[u16],
    color_type: u8,
    palette: &[[u8; 3]],
    trns: &[u8],
    depth: u8,
) -> Result<Rgba, String> {
    Ok(match color_type {
        0 => {
            let g = s[0];
            let alpha = if trns.len() >= 2 {
                let t = ((trns[0] as u16) << 8) | trns[1] as u16;
                if g == t {
                    0
                } else {
                    255
                }
            } else {
                255
            };
            let v = scale(g, depth);
            Rgba::new(v, v, v, alpha)
        }
        2 => {
            let (r, g, b) = (s[0], s[1], s[2]);
            let alpha = if trns.len() >= 6 {
                let tr = ((trns[0] as u16) << 8) | trns[1] as u16;
                let tg = ((trns[2] as u16) << 8) | trns[3] as u16;
                let tb = ((trns[4] as u16) << 8) | trns[5] as u16;
                if r == tr && g == tg && b == tb {
                    0
                } else {
                    255
                }
            } else {
                255
            };
            Rgba::new(scale(r, depth), scale(g, depth), scale(b, depth), alpha)
        }
        3 => {
            let idx = s[0] as usize;
            if idx >= palette.len() {
                return Err(format!(
                    "PNG: palette index {} is out of range ({} entries)",
                    idx,
                    palette.len()
                ));
            }
            let c = palette[idx];
            let alpha = if idx < trns.len() { trns[idx] } else { 255 };
            Rgba::new(c[0], c[1], c[2], alpha)
        }
        4 => {
            let v = scale(s[0], depth);
            Rgba::new(v, v, v, scale(s[1], depth))
        }
        6 => Rgba::new(
            scale(s[0], depth),
            scale(s[1], depth),
            scale(s[2], depth),
            scale(s[3], depth),
        ),
        _ => return Err("PNG: unsupported colour type".into()),
    })
}

fn passes_for(ihdr: &Ihdr) -> Vec<PassData> {
    if ihdr.interlace == 0 {
        vec![PassData {
            x0: 0,
            y0: 0,
            dx: 1,
            dy: 1,
            w: ihdr.width,
            h: ihdr.height,
        }]
    } else {
        (0..7).filter_map(|p| pass_layout(ihdr.width, ihdr.height, p)).collect()
    }
}

fn row_byte_count(width: usize, channels: usize, depth: u8) -> Result<usize, String> {
    width
        .checked_mul(channels)
        .and_then(|n| n.checked_mul(depth as usize))
        .and_then(|n| n.checked_add(7))
        .map(|n| n / 8)
        .ok_or_else(|| "PNG: scanline size overflow".to_string())
}

fn expected_raw_len(ihdr: &Ihdr) -> Result<usize, String> {
    let channels = channels_of(ihdr.color_type);
    let mut total = 0usize;
    for pass in passes_for(ihdr) {
        let row_bytes = row_byte_count(pass.w, channels, ihdr.bit_depth)?;
        let line = row_bytes
            .checked_add(1)
            .ok_or_else(|| "PNG: scanline size overflow".to_string())?;
        let pass_bytes = line
            .checked_mul(pass.h)
            .ok_or_else(|| "PNG: decoded size overflow".to_string())?;
        total = total
            .checked_add(pass_bytes)
            .ok_or_else(|| "PNG: decoded size overflow".to_string())?;
    }
    Ok(total)
}

fn reconstruct(
    ihdr: &Ihdr,
    palette: &[[u8; 3]],
    trns: &[u8],
    raw: &[u8],
) -> Result<Image, String> {
    let channels = channels_of(ihdr.color_type);
    let depth = ihdr.bit_depth;
    let bpp = ((channels * depth as usize) + 7) / 8;
    let bpp = bpp.max(1);

    let mut img = Image::blank(ihdr.width, ihdr.height);
    let mut cursor = 0usize;

    let passes = passes_for(ihdr);

    for pass in &passes {
        let row_bytes = row_byte_count(pass.w, channels, depth)?;
        let mut prev = vec![0u8; row_bytes];
        let mut cur = vec![0u8; row_bytes];
        let mut samples: Vec<u16> = Vec::with_capacity(pass.w * channels);

        for j in 0..pass.h {
            unfilter(raw, &mut cursor, row_bytes, bpp, &prev, &mut cur)?;
            expand_row(&cur, pass.w * channels, depth, &mut samples);
            for i in 0..pass.w {
                let base = i * channels;
                let px = sample_to_rgba(
                    &samples[base..base + channels],
                    ihdr.color_type,
                    palette,
                    trns,
                    depth,
                )?;
                let x = pass.x0 + i * pass.dx;
                let y = pass.y0 + j * pass.dy;
                img.set(x, y, px);
            }
            std::mem::swap(&mut prev, &mut cur);
        }
    }

    Ok(img)
}

/// Decodes a PNG file into an 8-bit RGBA image.
pub fn decode_png(data: &[u8]) -> Result<Image, String> {
    if data.len() < 8 || data[..8] != SIGNATURE {
        return Err("not a PNG file (bad signature)".into());
    }

    let mut pos = 8usize;
    let mut ihdr: Option<Ihdr> = None;
    let mut palette: Vec<[u8; 3]> = Vec::new();
    let mut trns: Vec<u8> = Vec::new();
    let mut idat: Vec<u8> = Vec::new();
    let mut seen_iend = false;

    while pos + 8 <= data.len() {
        let len = read_u32(&data[pos..pos + 4]) as usize;
        let ctype = &data[pos + 4..pos + 8];
        pos += 8;
        let next = pos
            .checked_add(len)
            .and_then(|p| p.checked_add(4))
            .ok_or_else(|| "PNG: truncated chunk".to_string())?;
        if next > data.len() {
            return Err("PNG: truncated chunk".into());
        }
        let body = &data[pos..pos + len];
        match ctype {
            b"IHDR" => {
                if ihdr.is_some() {
                    return Err("PNG: duplicate IHDR chunk".into());
                }
                ihdr = Some(parse_ihdr(body)?);
            }
            b"PLTE" => {
                if len % 3 != 0 {
                    return Err("PNG: PLTE chunk length is not a multiple of 3".into());
                }
                palette = body.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            }
            b"tRNS" => trns = body.to_vec(),
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => {
                seen_iend = true;
                break;
            }
            _ => {}
        }
        pos = next; // skip payload remainder + CRC
    }

    let ihdr = ihdr.ok_or_else(|| "PNG: missing IHDR chunk".to_string())?;
    if !seen_iend && idat.is_empty() {
        return Err("PNG: no image data found".into());
    }
    if ihdr.color_type == 3 && palette.is_empty() {
        return Err("PNG: indexed image without a PLTE chunk".into());
    }

    let expected = expected_raw_len(&ihdr)?;
    let raw = zlib_decompress(&idat, expected)?;
    reconstruct(&ihdr, &palette, &trns, &raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_png_exceeding_pixel_limit() {
        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&10_000u32.to_be_bytes());
        ihdr[4..8].copy_from_slice(&10_000u32.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = 6;
        let err = parse_ihdr(&ihdr).unwrap_err();
        assert!(err.contains("too large"), "{err}");

        ihdr[0..4].copy_from_slice(&u32::MAX.to_be_bytes());
        ihdr[4..8].copy_from_slice(&u32::MAX.to_be_bytes());
        let err = parse_ihdr(&ihdr).unwrap_err();
        assert!(err.contains("overflow") || err.contains("too large"), "{err}");
    }

    #[test]
    fn rejects_duplicate_ihdr() {
        let px = [Rgba::new(1, 2, 3, 255)];
        let mut bytes = super::super::encode::encode(1, 1, &px);
        let ihdr_chunk = bytes[8..33].to_vec();
        bytes.splice(33..33, ihdr_chunk);
        let err = decode_png(&bytes).unwrap_err();
        assert!(err.contains("duplicate IHDR"), "{err}");
    }

    #[test]
    fn rejects_oversized_idat_payload() {
        // Build a 1x1 RGB PNG whose IDAT inflates to 17 bytes instead of 4.
        let mut png = SIGNATURE.to_vec();
        let push_chunk = |out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]| {
            out.extend_from_slice(&(body.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(body);
            out.extend_from_slice(&0u32.to_be_bytes());
        };
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&1u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        push_chunk(&mut png, b"IHDR", &ihdr);
        let big_zlib: [u8; 16] = [
            0x78, 0xda, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e,
            0x06, 0x7d,
        ];
        push_chunk(&mut png, b"IDAT", &big_zlib);
        push_chunk(&mut png, b"IEND", &[]);
        let err = decode_png(&png).unwrap_err();
        assert!(err.contains("exceeds expected size"), "{err}");
    }
}
