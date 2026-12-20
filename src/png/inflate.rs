//! DEFLATE (RFC 1951) + zlib (RFC 1950) decompressor.
//!
//! This is a from-scratch implementation of the canonical Huffman decoder
//! described in `puff.c` (public domain), written in safe Rust.

const MAX_BITS: usize = 15;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
/// Order in which the code-length-code lengths are stored in a dynamic block.
const CODE_LENGTH_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u32,
    bit_cnt: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            bit_buf: 0,
            bit_cnt: 0,
        }
    }

    fn need(&mut self, n: u32) -> Result<(), String> {
        while self.bit_cnt < n {
            if self.pos >= self.data.len() {
                return Err("deflate: unexpected end of stream".into());
            }
            self.bit_buf |= (self.data[self.pos] as u32) << self.bit_cnt;
            self.pos += 1;
            self.bit_cnt += 8;
        }
        Ok(())
    }

    fn bits(&mut self, n: u32) -> Result<u32, String> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = self.bit_buf & ((1u32 << n) - 1);
        self.bit_buf >>= n;
        self.bit_cnt -= n;
        Ok(v)
    }

    /// Drops the partial byte and pushes whole buffered bytes back onto the
    /// input cursor so that raw byte reads line up with the stream.
    fn resync_byte(&mut self) {
        let drop_bits = self.bit_cnt % 8;
        self.bit_buf >>= drop_bits;
        self.bit_cnt -= drop_bits;
        let buffered = (self.bit_cnt / 8) as usize;
        self.pos -= buffered;
        self.bit_buf = 0;
        self.bit_cnt = 0;
    }
}

struct Huffman {
    counts: [u16; MAX_BITS + 1],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Huffman, String> {
        let mut counts = [0u16; MAX_BITS + 1];
        for &l in lengths {
            if l as usize > MAX_BITS {
                return Err("deflate: code length out of range".into());
            }
            counts[l as usize] += 1;
        }
        counts[0] = 0;

        let mut left: i32 = 1;
        for len in 1..=MAX_BITS {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return Err("deflate: over-subscribed Huffman code".into());
            }
        }

        let mut offs = [0u16; MAX_BITS + 1];
        for len in 1..MAX_BITS {
            offs[len + 1] = offs[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                let slot = offs[l as usize] as usize;
                if slot >= symbols.len() {
                    return Err("deflate: corrupt Huffman table".into());
                }
                symbols[slot] = sym as u16;
                offs[l as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, br: &mut BitReader) -> Result<u16, String> {
        let mut code: i32 = 0;
        let mut first: i32 = 0;
        let mut index: i32 = 0;
        for len in 1..=MAX_BITS {
            code |= br.bits(1)? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let idx = (index + (code - first)) as usize;
                if idx >= self.symbols.len() {
                    return Err("deflate: invalid Huffman symbol".into());
                }
                return Ok(self.symbols[idx]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("deflate: incomplete Huffman code".into())
    }
}

fn fixed_tables() -> Result<(Huffman, Huffman), String> {
    let mut lit = vec![0u8; 288];
    for i in 0..144 {
        lit[i] = 8;
    }
    for i in 144..256 {
        lit[i] = 9;
    }
    for i in 256..280 {
        lit[i] = 7;
    }
    for i in 280..288 {
        lit[i] = 8;
    }
    let dist = vec![5u8; 30];
    Ok((Huffman::new(&lit)?, Huffman::new(&dist)?))
}

fn dynamic_tables(br: &mut BitReader) -> Result<(Huffman, Huffman), String> {
    let hlit = br.bits(5)? as usize + 257;
    let hdist = br.bits(5)? as usize + 1;
    let hclen = br.bits(4)? as usize + 4;

    let mut code_lengths = [0u8; 19];
    for i in 0..hclen {
        code_lengths[CODE_LENGTH_ORDER[i]] = br.bits(3)? as u8;
    }
    let code_huff = Huffman::new(&code_lengths)?;

    let total = hlit + hdist;
    let mut lengths = vec![0u8; total];
    let mut i = 0usize;
    while i < total {
        let sym = code_huff.decode(br)?;
        match sym {
            0..=15 => {
                lengths[i] = sym as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err("deflate: repeat with no previous length".into());
                }
                let prev = lengths[i - 1];
                let repeat = 3 + br.bits(2)? as usize;
                for _ in 0..repeat {
                    if i >= total {
                        return Err("deflate: length repeat overflow".into());
                    }
                    lengths[i] = prev;
                    i += 1;
                }
            }
            17 => {
                let repeat = 3 + br.bits(3)? as usize;
                i += repeat;
                if i > total {
                    return Err("deflate: zero repeat overflow".into());
                }
            }
            18 => {
                let repeat = 11 + br.bits(7)? as usize;
                i += repeat;
                if i > total {
                    return Err("deflate: long zero repeat overflow".into());
                }
            }
            _ => return Err("deflate: invalid code length symbol".into()),
        }
    }

    let lit = Huffman::new(&lengths[..hlit])?;
    let dist = Huffman::new(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_block(
    br: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    max_len: usize,
) -> Result<(), String> {
    loop {
        let sym = lit.decode(br)?;
        if sym < 256 {
            if out.len() >= max_len {
                return Err("deflate: decompressed data exceeds expected size".into());
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let idx = (sym - 257) as usize;
            if idx >= LENGTH_BASE.len() {
                return Err("deflate: invalid length code".into());
            }
            let len = LENGTH_BASE[idx] as usize + br.bits(LENGTH_EXTRA[idx] as u32)? as usize;
            let dsym = dist.decode(br)? as usize;
            if dsym >= DIST_BASE.len() {
                return Err("deflate: invalid distance code".into());
            }
            let back = DIST_BASE[dsym] as usize + br.bits(DIST_EXTRA[dsym] as u32)? as usize;
            if back == 0 || back > out.len() {
                return Err("deflate: distance points before start of output".into());
            }
            let next_len = out
                .len()
                .checked_add(len)
                .ok_or_else(|| "deflate: output size overflow".to_string())?;
            if next_len > max_len {
                return Err("deflate: decompressed data exceeds expected size".into());
            }
            let start = out.len() - back;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
}

fn inflate_stored(br: &mut BitReader, out: &mut Vec<u8>, max_len: usize) -> Result<(), String> {
    br.resync_byte();
    let d = br.data;
    let p = br.pos;
    let start = p
        .checked_add(4)
        .ok_or_else(|| "deflate: truncated stored block header".to_string())?;
    if start > d.len() {
        return Err("deflate: truncated stored block header".into());
    }
    let len = d[p] as usize | ((d[p + 1] as usize) << 8);
    let nlen = d[p + 2] as usize | ((d[p + 3] as usize) << 8);
    if len != (!nlen & 0xffff) {
        return Err("deflate: stored block length check failed".into());
    }
    let end = start
        .checked_add(len)
        .ok_or_else(|| "deflate: truncated stored block data".to_string())?;
    if end > d.len() {
        return Err("deflate: truncated stored block data".into());
    }
    let next_len = out
        .len()
        .checked_add(len)
        .ok_or_else(|| "deflate: output size overflow".to_string())?;
    if next_len > max_len {
        return Err("deflate: decompressed data exceeds expected size".into());
    }
    out.extend_from_slice(&d[start..end]);
    br.pos = end;
    Ok(())
}

fn inflate(br: &mut BitReader, out: &mut Vec<u8>, max_len: usize) -> Result<(), String> {
    loop {
        let last = br.bits(1)?;
        let btype = br.bits(2)?;
        match btype {
            0 => inflate_stored(br, out, max_len)?,
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_block(br, out, &lit, &dist, max_len)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(br)?;
                inflate_block(br, out, &lit, &dist, max_len)?;
            }
            _ => return Err("deflate: reserved block type".into()),
        }
        if last == 1 {
            break;
        }
    }
    Ok(())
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

/// Decompresses a zlib stream (2-byte header, DEFLATE payload, Adler-32),
/// refusing output larger than `max_len` bytes.
pub fn zlib_decompress(data: &[u8], max_len: usize) -> Result<Vec<u8>, String> {
    if data.len() < 6 {
        return Err("zlib: stream is too short".into());
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0f != 8 {
        return Err(format!("zlib: unsupported compression method {}", cmf & 0x0f));
    }
    if ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return Err("zlib: header check failed".into());
    }
    if flg & 0x20 != 0 {
        return Err("zlib: preset dictionaries are not supported".into());
    }
    let mut out = Vec::new();
    let mut br = BitReader::new(&data[2..]);
    inflate(&mut br, &mut out, max_len)?;
    br.resync_byte();
    let tail = br
        .data
        .get(br.pos..br.pos + 4)
        .ok_or_else(|| "zlib: missing Adler-32 checksum".to_string())?;
    let expected = u32::from_be_bytes([tail[0], tail[1], tail[2], tail[3]]);
    if adler32(&out) != expected {
        return Err("zlib: Adler-32 checksum mismatch".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inflates_stored_block() {
        // zlib(stored) of b"hello": header 78 01, stored block, Adler-32 062c0215.
        let stream: [u8; 16] = [
            0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o', 0x06, 0x2c, 0x02,
            0x15,
        ];
        assert_eq!(zlib_decompress(&stream, 64).unwrap(), b"hello");
    }

    #[test]
    fn inflates_fixed_huffman_block() {
        // zlib(level 9) of b"hello hello hello" (fixed Huffman block).
        let stream: [u8; 16] = [
            0x78, 0xda, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e, 0x06,
            0x7d,
        ];
        assert_eq!(zlib_decompress(&stream, 64).unwrap(), b"hello hello hello");
    }

    #[test]
    fn inflates_dynamic_huffman_block() {
        // zlib(level 9) of b"the quick brown fox " repeated 20 times.
        let stream: [u8; 33] = [
            0x78, 0xda, 0x2b, 0xc9, 0x48, 0x55, 0x28, 0x2c, 0xcd, 0x4c, 0xce, 0x56, 0x48, 0x2a, 0xca,
            0x2f, 0xcf, 0x53, 0x48, 0xcb, 0xaf, 0x50, 0x28, 0x19, 0x15, 0x1b, 0x30, 0x31, 0x00, 0xe8,
            0x5e, 0x92, 0x7d,
        ];
        let out = zlib_decompress(&stream, 1024).unwrap();
        assert_eq!(out, b"the quick brown fox ".repeat(20));
    }

    #[test]
    fn rejects_output_above_limit() {
        let stream: [u8; 16] = [
            0x78, 0xda, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e, 0x06,
            0x7d,
        ];
        let err = zlib_decompress(&stream, 10).unwrap_err();
        assert!(err.contains("exceeds expected size"), "{err}");

        let stored: [u8; 16] = [
            0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o', 0x06, 0x2c, 0x02,
            0x15,
        ];
        assert!(zlib_decompress(&stored, 4).unwrap_err().contains("exceeds expected size"));
    }

    #[test]
    fn rejects_bad_or_missing_adler32() {
        let mut bad: [u8; 16] = [
            0x78, 0x01, 0x01, 0x05, 0x00, 0xfa, 0xff, b'h', b'e', b'l', b'l', b'o', 0x06, 0x2c, 0x02,
            0x15,
        ];
        bad[15] ^= 1;
        let err = zlib_decompress(&bad, 64).unwrap_err();
        assert!(err.contains("Adler-32"), "{err}");
        assert!(zlib_decompress(&bad[..13], 64).unwrap_err().contains("Adler-32"));
    }
}
