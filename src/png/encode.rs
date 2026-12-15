//! A dependency-free PNG encoder, just enough for the editor's preview.
//!
//! The preview images are served to a browser on localhost, so the priority is
//! "valid and obviously correct" over "small". DEFLATE is emitted as *stored*
//! blocks, which need no match finding at all: the bytes go through verbatim
//! and the browser's own inflater does the work. For a 512x512 preview that is
//! well under a megabyte over a loopback socket.

use crate::image::Rgba;

/// The same file, compressed: for pictures that are written to disk or sent on.
///
/// Every row stores its difference to the row above (PNG filter 2), so the flat
/// areas a trace is made of become long runs of zeros.
pub fn encode_small(width: usize, height: usize, pixels: &[Rgba]) -> Vec<u8> {
    assert_eq!(width * height, pixels.len(), "pixel count must match size");
    let opaque = pixels.iter().all(|p| p.a == 255);
    let n = if opaque { 3 } else { 4 };
    let mut raw = Vec::with_capacity(height * (1 + width * n));
    for y in 0..height {
        raw.push(2);
        for x in 0..width {
            let p = pixels[y * width + x];
            let up = if y == 0 { Rgba::TRANSPARENT } else { pixels[(y - 1) * width + x] };
            let diff = [
                p.r.wrapping_sub(up.r),
                p.g.wrapping_sub(up.g),
                p.b.wrapping_sub(up.b),
                p.a.wrapping_sub(up.a),
            ];
            raw.extend_from_slice(&diff[..n]);
        }
    }
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, if opaque { 2 } else { 6 }, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    let mut data = vec![0x78, 0x01];
    data.extend(deflate(&raw));
    data.extend_from_slice(&adler32(&raw).to_be_bytes());
    chunk(&mut out, b"IDAT", &data);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Bits, lowest first, the way DEFLATE packs them.
struct Bits {
    out: Vec<u8>,
    held: u64,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) {
        self.held |= (value as u64) << self.count;
        self.count += bits;
        while self.count >= 8 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count -= 8;
        }
    }

    /// A literal byte, the end mark (256) or a length code, in the fixed
    /// Huffman table of RFC 1951. Huffman codes go in highest bit first.
    fn symbol(&mut self, s: u32) {
        let (code, bits) = match s {
            0..=143 => (0x30 + s, 8),
            144..=255 => (0x190 + s - 144, 9),
            256..=279 => (s - 256, 7),
            _ => (0xC0 + s - 280, 8),
        };
        self.put(code.reverse_bits() >> (32 - bits), bits);
    }

    /// A length or distance: the code whose range holds `value`, then the rest.
    /// `step` codes share one number of extra bits.
    fn ranged(value: u32, first: u32, step: u32) -> (u32, u32, u32) {
        let v = value - first;
        if v < step * 2 {
            return (v, 0, 0);
        }
        let extra = 31 - v.leading_zeros() - step.trailing_zeros();
        let code = extra * step + (v >> extra);
        (code, v & ((1 << extra) - 1), extra)
    }

    fn copy(&mut self, length: u32, distance: u32) {
        if length == 258 {
            self.symbol(285);
        } else {
            let (code, rest, extra) = Bits::ranged(length, 3, 4);
            self.symbol(257 + code);
            self.put(rest, extra);
        }
        let (code, rest, extra) = Bits::ranged(distance, 1, 2);
        self.put(code.reverse_bits() >> 27, 5);
        self.put(rest, extra);
    }
}

/// DEFLATE with one block, the fixed table and the latest match per hash.
fn deflate(data: &[u8]) -> Vec<u8> {
    const WINDOW: usize = 32 * 1024;
    let hash = |i: usize| {
        let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], 0]);
        (v.wrapping_mul(0x9E37_79B1) >> 17) as usize
    };
    let mut seen = vec![usize::MAX; 1 << 15];
    let mut bits = Bits { out: Vec::with_capacity(data.len() / 4), held: 0, count: 0 };
    bits.put(0b011, 3); // the last block, fixed Huffman
    let mut i = 0;
    while i < data.len() {
        let mut length = 0;
        if i + 3 <= data.len() {
            let h = hash(i);
            let at = seen[h];
            seen[h] = i;
            if at != usize::MAX && i - at <= WINDOW {
                length = data[i..]
                    .iter()
                    .zip(&data[at..])
                    .take(258)
                    .take_while(|(a, b)| a == b)
                    .count();
                if length >= 3 {
                    bits.copy(length as u32, (i - at) as u32);
                }
            }
        }
        if length >= 3 {
            for k in i + 1..(i + length).min(data.len().saturating_sub(2)) {
                seen[hash(k)] = k;
            }
            i += length;
        } else {
            bits.symbol(data[i] as u32);
            i += 1;
        }
    }
    bits.symbol(256);
    bits.put(0, 7); // fill the last byte
    bits.out
}

/// Build a complete RGBA PNG file.
pub fn encode_rgba(width: usize, height: usize, pixels: &[Rgba]) -> Vec<u8> {
    assert_eq!(width * height, pixels.len(), "pixel count must match size");

    // Raw scanlines: one filter byte (0 = None) followed by RGBA samples.
    let mut raw = Vec::with_capacity(height * (1 + width * 4));
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            let p = pixels[y * width + x];
            raw.extend_from_slice(&[p.r, p.g, p.b, p.a]);
        }
    }

    let mut out = Vec::with_capacity(raw.len() + 1024);
    out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit, RGBA, deflate, no filter, no interlace
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib_stored(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

/// A zlib stream whose DEFLATE payload is a sequence of stored blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.extend_from_slice(&[0x78, 0x01]); // CMF/FLG: deflate, 32K window, no dict

    const MAX: usize = 65535;
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    } else {
        let mut offset = 0usize;
        while offset < data.len() {
            let n = (data.len() - offset).min(MAX);
            let final_block = offset + n == data.len();
            out.push(if final_block { 1 } else { 0 }); // BFINAL, BTYPE = 00
            out.extend_from_slice(&(n as u16).to_le_bytes());
            out.extend_from_slice(&(!(n as u16)).to_le_bytes());
            out.extend_from_slice(&data[offset..offset + n]);
            offset += n;
        }
    }

    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in data {
        a = (a + byte as u32) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc_input = Vec::with_capacity(4 + payload.len());
    crc_input.extend_from_slice(kind);
    crc_input.extend_from_slice(payload);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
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
            let file = encode_small(w, h, &px);
            let back = crate::png::decode_png(&file).expect("valid PNG");
            assert_eq!((back.width, back.height), (w, h));
            assert!(back.pixels == px, "{w}x{h}");
        }
        let flat = vec![Rgba::new(1, 2, 3, 255); 500 * 500];
        assert!(encode_small(500, 500, &flat).len() < 8_000);
    }


    /// Round-trip through our own decoder: the encoder must produce a file the
    /// decoder reads back byte-for-byte.
    #[test]
    fn round_trips_through_the_decoder() {
        let (w, h) = (37usize, 23usize);
        let pixels: Vec<Rgba> = (0..w * h)
            .map(|i| Rgba {
                r: (i % 251) as u8,
                g: (i / 7 % 253) as u8,
                b: (i / 13 % 247) as u8,
                a: if i % 11 == 0 { 0 } else { 255 },
            })
            .collect();

        let png = encode_rgba(w, h, &pixels);
        let decoded = crate::png::decode_png(&png).expect("decoder must accept our output");
        assert_eq!(decoded.width, w);
        assert_eq!(decoded.height, h);
        assert_eq!(decoded.pixels.len(), pixels.len());
        for (i, (got, want)) in decoded.pixels.iter().zip(pixels.iter()).enumerate() {
            assert_eq!(got, want, "pixel {i} differs");
        }
    }

    /// A payload larger than one DEFLATE block must chain blocks correctly.
    #[test]
    fn spans_multiple_stored_blocks() {
        let (w, h) = (200usize, 200usize); // 160_000 raw bytes > 65535
        let pixels = vec![
            Rgba {
                r: 1,
                g: 2,
                b: 3,
                a: 255
            };
            w * h
        ];
        let png = encode_rgba(w, h, &pixels);
        let decoded = crate::png::decode_png(&png).expect("multi-block stream must decode");
        assert_eq!(decoded.pixels[0], pixels[0]);
        assert_eq!(decoded.pixels[w * h - 1], pixels[0]);
    }
}
