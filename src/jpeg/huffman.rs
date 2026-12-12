//! Canonical Huffman tables and the entropy-coded bit reader.
//!
//! Everything here is written for untrusted input: no indexing without a
//! bounds check, no arithmetic that can overflow, and every failure path
//! returns `Err` instead of panicking (the crate builds with `panic = "abort"`,
//! so a panic in a parser would take the whole editor down).

/// A canonical JPEG Huffman table built from a DHT segment.
pub struct HuffmanTable {
    /// Largest code of each length, `-1` when no code has that length.
    maxcode: [i32; 17],
    /// First code of each length.
    mincode: [i32; 17],
    /// Index into `vals` of the first symbol of each length.
    valptr: [i32; 17],
    /// Symbols in canonical order.
    vals: Vec<u8>,
    /// 8-bit lookahead: `(length << 8) | symbol`, zero when the code is longer
    /// than 8 bits (a real code never has length 0, so zero is unambiguous).
    fast: [u16; 256],
}

impl HuffmanTable {
    /// Builds a table from the 16 code-length counts and the symbol list.
    pub fn new(counts: &[u8; 16], vals: &[u8]) -> Result<Self, String> {
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        if total != vals.len() {
            return Err(format!(
                "malformed Huffman table: counts say {} symbols, {} present",
                total,
                vals.len()
            ));
        }
        if total > 256 {
            return Err("malformed Huffman table: more than 256 symbols".to_string());
        }

        let mut table = HuffmanTable {
            maxcode: [-1; 17],
            mincode: [0; 17],
            valptr: [0; 17],
            vals: vals.to_vec(),
            fast: [0; 256],
        };

        let mut code: i32 = 0;
        let mut k: usize = 0;
        for len in 1..=16usize {
            let n = counts[len - 1] as i32;
            table.mincode[len] = code;
            table.valptr[len] = k as i32;
            code = code
                .checked_add(n)
                .ok_or_else(|| "malformed Huffman table".to_string())?;
            k += n as usize;
            if n > 0 {
                table.maxcode[len] = code - 1;
            }
            // The largest code assigned at this length is `code - 1`; it must
            // still fit in `len` bits, otherwise the table is over-subscribed.
            if code > (1i32 << len) {
                return Err("malformed Huffman table: over-subscribed code space".to_string());
            }
            if len < 16 {
                code <<= 1;
            }
        }

        // Fill the 8-bit lookahead for every code that fits in 8 bits.
        let mut idx = 0usize;
        let mut c: i32 = 0;
        for len in 1..=8usize {
            let n = counts[len - 1] as usize;
            for _ in 0..n {
                let sym = match table.vals.get(idx) {
                    Some(&s) => s,
                    None => break,
                };
                let shift = 8 - len;
                let base = (c as usize) << shift;
                let span = 1usize << shift;
                for off in 0..span {
                    if let Some(slot) = table.fast.get_mut(base + off) {
                        *slot = ((len as u16) << 8) | sym as u16;
                    }
                }
                c += 1;
                idx += 1;
            }
            if len < 8 {
                c <<= 1;
            }
        }

        Ok(table)
    }

    /// Decodes one symbol. A marker or the end of the data ends the stream and
    /// yields zero bits, so a truncated file decodes to something harmless and
    /// the caller's bounds checks decide whether it is an error.
    #[inline]
    pub fn decode(&self, br: &mut BitReader<'_>) -> Result<u8, String> {
        br.fill();
        if br.nbits >= 8 {
            let idx = ((br.buf >> (br.nbits - 8)) & 0xFF) as usize;
            if let Some(&e) = self.fast.get(idx) {
                if e != 0 {
                    let len = (e >> 8) as u32;
                    br.nbits -= len;
                    return Ok((e & 0xFF) as u8);
                }
            }
        }

        let mut code: i32 = 0;
        for len in 1..=16usize {
            code = (code << 1) | br.get_bit() as i32;
            let max = self.maxcode[len];
            if max >= 0 && code <= max {
                let pos = self.valptr[len] + (code - self.mincode[len]);
                return match self.vals.get(pos.max(0) as usize) {
                    Some(&v) => Ok(v),
                    None => Err("malformed Huffman table: symbol index out of range".to_string()),
                };
            }
        }
        Err("invalid Huffman code (no symbol within 16 bits)".to_string())
    }
}

/// Reads the entropy-coded segment as a big-endian bit stream.
///
/// JPEG stuffs a zero byte after every `0xFF` inside entropy data; a `0xFF`
/// followed by anything else is a marker and terminates the stream. The reader
/// stops in front of such a marker (never consuming it) so the segment parser
/// can resume from `pos`.
pub struct BitReader<'a> {
    data: &'a [u8],
    pub pos: usize,
    buf: u32,
    nbits: u32,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            buf: 0,
            nbits: 0,
        }
    }

    /// Tops the buffer up to more than 24 bits unless a marker or the end of
    /// the data is reached first.
    #[inline]
    pub fn fill(&mut self) {
        while self.nbits <= 24 {
            match self.next_byte() {
                Some(b) => {
                    self.buf = (self.buf << 8) | b as u32;
                    self.nbits += 8;
                }
                None => break,
            }
        }
    }

    #[inline]
    fn next_byte(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        if b != 0xFF {
            self.pos += 1;
            return Some(b);
        }
        match self.data.get(self.pos + 1) {
            Some(&0x00) => {
                self.pos += 2;
                Some(0xFF)
            }
            // A marker: do not consume it, the caller handles it.
            _ => None,
        }
    }

    /// One bit; zero past the end of the entropy data.
    #[inline]
    pub fn get_bit(&mut self) -> u32 {
        if self.nbits == 0 {
            self.fill();
            if self.nbits == 0 {
                return 0;
            }
        }
        self.nbits -= 1;
        (self.buf >> self.nbits) & 1
    }

    /// `n` bits (`n <= 24`); missing bits read as zero.
    #[inline]
    pub fn get_bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.nbits < n {
            self.fill();
        }
        if self.nbits >= n {
            self.nbits -= n;
            (self.buf >> self.nbits) & ((1u32 << n) - 1)
        } else {
            // Truncated stream: take what is there and shift it into place.
            let have = self.nbits;
            let v = self.buf & if have >= 32 { u32::MAX } else { (1u32 << have) - 1 };
            self.nbits = 0;
            v << (n - have)
        }
    }

    /// Byte-aligns and consumes the next `RSTn` marker.
    pub fn restart(&mut self) -> Result<(), String> {
        self.buf = 0;
        self.nbits = 0;
        // Fill bytes (`FF FF ...`) may precede a marker.
        while self.data.get(self.pos) == Some(&0xFF)
            && self.data.get(self.pos + 1) == Some(&0xFF)
        {
            self.pos += 1;
        }
        if self.data.get(self.pos) != Some(&0xFF) {
            return Err(format!(
                "restart marker expected at offset {}, found data",
                self.pos
            ));
        }
        let m = match self.data.get(self.pos + 1) {
            Some(&m) => m,
            None => return Err("truncated restart marker".to_string()),
        };
        if !(0xD0..=0xD7).contains(&m) {
            return Err(format!(
                "restart marker expected at offset {}, found FF{:02X}",
                self.pos, m
            ));
        }
        self.pos += 2;
        Ok(())
    }

    /// Converts a `s`-bit magnitude difference into a signed value.
    #[inline]
    pub fn extend(v: u32, s: u32) -> i32 {
        if s == 0 {
            return 0;
        }
        let vt = 1i32 << (s - 1);
        let v = v as i32;
        if v < vt {
            v - (1i32 << s) + 1
        } else {
            v
        }
    }
}
