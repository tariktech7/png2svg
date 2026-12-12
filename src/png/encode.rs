//! A dependency-free PNG encoder, just enough for the editor's preview.
//!
//! The preview images are served to a browser on localhost, so the priority is
//! "valid and obviously correct" over "small". DEFLATE is emitted as *stored*
//! blocks, which need no match finding at all: the bytes go through verbatim
//! and the browser's own inflater does the work. For a 512x512 preview that is
//! well under a megabyte over a loopback socket.

use crate::image::Rgba;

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
