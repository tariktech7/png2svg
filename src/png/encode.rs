//! A PNG writer.
//!
//! The picture can come in strips, so a poster of a hundred megapixels never
//! has to be in memory as a whole. Every row picks the filter that suits it.

use crate::deflate::{adler32, crc32, deflate};
use crate::image::Rgba;

/// A PNG on its way, row by row.
pub struct Writer {
    out: Vec<u8>,
    width: usize,
    /// Bytes per pixel in the file: 3 without transparency, else 4.
    channels: usize,
    /// The last row written, as it is in the file.
    above: Vec<u8>,
    adler: u32,
    first: bool,
}

impl Writer {
    /// `dpi` is what a print shop reads the size from.
    pub fn new(width: usize, height: usize, opaque: bool, dpi: Option<f64>) -> Writer {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(width as u32).to_be_bytes());
        ihdr.extend_from_slice(&(height as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, if opaque { 2 } else { 6 }, 0, 0, 0]);
        chunk(&mut out, b"IHDR", &ihdr);
        if let Some(dpi) = dpi {
            let per_metre = ((dpi / 0.0254).round() as u32).to_be_bytes();
            chunk(&mut out, b"pHYs", &[&per_metre[..], &per_metre[..], &[1]].concat());
        }
        let channels = if opaque { 3 } else { 4 };
        Writer { out, width, channels, above: vec![0; width * channels], adler: 1, first: true }
    }

    /// Whole rows of straight RGBA.
    pub fn rows(&mut self, rgba: &[u8]) {
        let (n, width) = (self.channels, self.width * self.channels);
        let height = rgba.len() / 4 / self.width.max(1);
        if height == 0 {
            return;
        }
        let plain: Vec<u8> = if n == 4 {
            rgba.to_vec()
        } else {
            let mut plain = vec![0; height * width];
            crate::parallel::rows(&mut plain, width, |first, rows| {
                let from = &rgba[first * self.width * 4..];
                for (to, px) in rows.chunks_exact_mut(3).zip(from.chunks_exact(4)) {
                    to.copy_from_slice(&px[..3]);
                }
            });
            plain
        };
        let mut raw = vec![0u8; height * (width + 1)];
        crate::parallel::rows(&mut raw, width + 1, |first, rows| {
            let mut trial = vec![0u8; width];
            for (y, to) in rows.chunks_exact_mut(width + 1).enumerate() {
                let y = first + y;
                let row = &plain[y * width..(y + 1) * width];
                let above = if y == 0 { &self.above[..] } else { &plain[(y - 1) * width..y * width] };
                filter(row, above, n, &mut trial, to);
            }
        });
        self.above.copy_from_slice(&plain[(height - 1) * width..]);
        self.adler = adler32(self.adler, &raw);
        let mut data = if std::mem::take(&mut self.first) { vec![0x78, 0x9C] } else { Vec::new() };
        data.extend(deflate(&raw, false));
        chunk(&mut self.out, b"IDAT", &data);
    }

    pub fn finish(mut self) -> Vec<u8> {
        let mut data = if self.first { vec![0x78, 0x9C] } else { Vec::new() };
        data.extend(deflate(&[], true));
        data.extend_from_slice(&self.adler.to_be_bytes());
        chunk(&mut self.out, b"IDAT", &data);
        chunk(&mut self.out, b"IEND", &[]);
        self.out
    }
}

/// A whole picture as a PNG.
pub fn encode(width: usize, height: usize, pixels: &[Rgba]) -> Vec<u8> {
    assert_eq!(width * height, pixels.len(), "pixel count must match size");
    let mut out = Writer::new(width, height, pixels.iter().all(|p| p.a == 255), None);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b, p.a]).collect();
    out.rows(&bytes);
    out.finish()
}

/// Write one row with the filter that leaves the smallest numbers.
fn filter(row: &[u8], above: &[u8], n: usize, trial: &mut [u8], out: &mut [u8]) {
    let mut best = u64::MAX;
    for kind in [2u8, 1, 4, 0] {
        let (left, corner) = (|i: usize| if i < n { 0 } else { row[i - n] }, |i: usize| if i < n { 0 } else { above[i - n] });
        match kind {
            0 => trial.copy_from_slice(row),
            1 => trial.iter_mut().enumerate().for_each(|(i, t)| *t = row[i].wrapping_sub(left(i))),
            2 => trial.iter_mut().zip(row.iter().zip(above)).for_each(|(t, (a, b))| *t = a.wrapping_sub(*b)),
            _ => trial
                .iter_mut()
                .enumerate()
                .for_each(|(i, t)| *t = row[i].wrapping_sub(paeth(left(i), above[i], corner(i)))),
        }
        let sum: u64 = trial.iter().map(|&v| (v as i8).unsigned_abs() as u64).sum();
        if sum < best {
            best = sum;
            out[0] = kind;
            out[1..].copy_from_slice(trial);
        }
        if sum == 0 {
            break;
        }
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (x, y, z) = (a as i32, b as i32, c as i32);
    let p = x + y - z;
    let (pa, pb, pc) = ((p - x).abs(), (p - y).abs(), (p - z).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&[kind, payload]).to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_small_file_decodes_to_the_same_pixels() {
        // Runs, noise and alpha; noise uses long distances and every length.
        let mut seed = 7u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as u8
        };
        for (w, h, alpha) in [(1, 1, false), (300, 40, false), (211, 97, true)] {
            let px: Vec<Rgba> = (0..w * h)
                .map(|i| match (i / 37) % 3 {
                    0 => Rgba::new(10, 200, 30, 255),
                    1 => Rgba::new(noise(), noise(), noise(), 255),
                    _ => Rgba::new(noise() & 3, 0, 0, if alpha { noise() } else { 255 }),
                })
                .collect();
            let file = encode(w, h, &px);
            let back = crate::png::decode_png(&file).expect("valid PNG");
            assert_eq!((back.width, back.height), (w, h));
            assert!(back.pixels == px, "{w}x{h}");
        }
        let flat = vec![Rgba::new(1, 2, 3, 255); 500 * 500];
        assert!(encode(500, 500, &flat).len() < 4_000);
    }

    #[test]
    fn strips_give_the_same_picture_as_one_piece() {
        let (w, h) = (90, 70);
        let bytes: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, (i / 90) as u8, 9, 255]).collect();
        let mut out = Writer::new(w, h, true, Some(300.0));
        bytes.chunks(w * 4 * 13).for_each(|strip| out.rows(strip));
        let back = crate::png::decode_png(&out.finish()).expect("valid PNG");
        assert!(back.pixels.iter().flat_map(|p| [p.r, p.g, p.b, p.a]).eq(bytes));
    }
}
