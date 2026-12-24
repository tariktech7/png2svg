//! DEFLATE (RFC 1951) and the checksums around it, for PNG, PDF and 3MF.
//!
//! The data is cut into pieces that are packed side by side. Every piece still
//! looks for repeats in the 32 KB before it, so the cuts cost a few bytes and
//! nothing else.

/// How far back a repeat may lie.
const WINDOW: usize = 32 * 1024;
/// What one thread packs at a time.
const PIECE: usize = 256 * 1024;
/// Literals and repeats in one block, before a new set of codes begins.
const BLOCK: usize = 32 * 1024;
/// The shortest repeat worth a code: four bytes, because that many are hashed.
const SHORTEST: usize = 4;
const LONGEST: usize = 258;
/// Places tried per position, and the length that ends the search.
const TRIES: usize = 24;
const GOOD: usize = 96;

/// First length and extra bits of the length codes 257..=285.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0), (4, 0), (5, 0), (6, 0), (7, 0), (8, 0), (9, 0), (10, 0), (11, 1), (13, 1), (15, 1), (17, 1),
    (19, 2), (23, 2), (27, 2), (31, 2), (35, 3), (43, 3), (51, 3), (59, 3), (67, 4), (83, 4), (99, 4),
    (115, 4), (131, 5), (163, 5), (195, 5), (227, 5), (258, 0),
];
/// The order in which the lengths of the code length codes are written.
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// Packed data in a zlib wrapper, the way PDF streams want it.
pub fn zlib(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x9C];
    out.extend(deflate(data, true));
    out.extend_from_slice(&adler32(1, data).to_be_bytes());
    out
}

/// Packed data. Without `last` more can follow: the result ends on a whole
/// byte and leaves the stream open.
pub fn deflate(data: &[u8], last: bool) -> Vec<u8> {
    let pieces = data.len().div_ceil(PIECE).max(1);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done: Vec<std::sync::OnceLock<Vec<u8>>> = (0..pieces).map(|_| Default::default()).collect();
    let work = || loop {
        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let Some(slot) = done.get(i) else { return };
        let end = ((i + 1) * PIECE).min(data.len());
        let _ = slot.set(piece(data, i * PIECE, end, last && i + 1 == pieces));
    };
    std::thread::scope(|scope| {
        for _ in 1..crate::parallel::threads().min(pieces) {
            scope.spawn(work);
        }
        work();
    });
    let mut out = Vec::with_capacity(done.iter().filter_map(|p| p.get()).map(Vec::len).sum());
    for p in &done {
        out.extend_from_slice(p.get().map_or(&[], |p| p));
    }
    out
}

/// Bits, lowest first.
struct Bits {
    out: Vec<u8>,
    held: u64,
    count: u32,
}

impl Bits {
    fn put(&mut self, value: u32, bits: u32) {
        self.held |= (value as u64) << self.count;
        self.count += bits;
        if self.count >= 32 {
            self.out.extend_from_slice(&(self.held as u32).to_le_bytes());
            self.held >>= 32;
            self.count -= 32;
        }
    }

    /// Fill the last byte with zeros.
    fn align(&mut self) {
        while self.count > 0 {
            self.out.push(self.held as u8);
            self.held >>= 8;
            self.count = self.count.saturating_sub(8);
        }
        self.held = 0;
    }
}

/// A repeat: `length` bytes from `distance` back. A literal has distance 0.
#[derive(Clone, Copy)]
struct Token {
    length: u16,
    distance: u16,
}

/// The code for a length: symbol, extra bits, how many.
fn length_code(length: u16) -> (usize, u32, u32) {
    static TABLE: std::sync::OnceLock<[u8; 259]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u8; 259];
        for (code, &(first, _)) in LENGTHS.iter().enumerate() {
            t[first as usize..].fill(code as u8);
        }
        t
    });
    let code = table[length as usize] as usize;
    let (first, extra) = LENGTHS[code];
    (257 + code, (length - first) as u32, extra as u32)
}

/// The same for a distance.
fn distance_code(distance: u16) -> (usize, u32, u32) {
    let v = distance as u32 - 1;
    if v < 4 {
        return (v as usize, 0, 0);
    }
    let extra = 30 - v.leading_zeros();
    ((2 * extra + (v >> extra)) as usize, v & ((1 << extra) - 1), extra)
}

fn piece(data: &[u8], start: usize, end: usize, last: bool) -> Vec<u8> {
    let base = start.saturating_sub(WINDOW);
    let data = &data[base..end];
    let start = start - base;
    let hash = |i: usize| {
        let v = u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        (v.wrapping_mul(0x9E37_79B1) >> 17) as usize
    };
    // The latest place of a hash, and the one before each place. Counted from 1.
    let mut head = vec![0u32; 1 << 15];
    let mut before = vec![0u32; WINDOW];
    let hashable = data.len().saturating_sub(SHORTEST - 1);
    let insert = |head: &mut Vec<u32>, before: &mut Vec<u32>, i: usize| {
        if i < hashable {
            let h = hash(i);
            before[i % WINDOW] = head[h];
            head[h] = i as u32 + 1;
        }
    };
    for i in 0..start {
        insert(&mut head, &mut before, i);
    }
    let search = |head: &[u32], before: &[u32], i: usize, beat: usize| -> (usize, usize) {
        let limit = LONGEST.min(data.len() - i);
        let mut best = (beat, 0);
        if i >= hashable || limit <= beat {
            return best;
        }
        let mut at = head[hash(i)] as usize;
        for _ in 0..TRIES {
            if at == 0 || i - (at - 1) > WINDOW {
                break;
            }
            let from = at - 1;
            if data[from + best.0] == data[i + best.0] {
                let n = same(&data[from..], &data[i..], limit);
                if n > best.0 {
                    best = (n, i - from);
                    if n >= GOOD || n == limit {
                        break;
                    }
                }
            }
            let earlier = before[from % WINDOW] as usize;
            if earlier >= at {
                break;
            }
            at = earlier;
        }
        best
    };

    let mut bits = Bits { out: Vec::with_capacity((end - start) / 4 + 64), held: 0, count: 0 };
    let mut tokens: Vec<Token> = Vec::with_capacity(BLOCK);
    let (mut i, mut from) = (start, start);
    let mut known: Option<(usize, usize)> = None;
    while i < data.len() {
        let (length, distance) = known.take().unwrap_or_else(|| search(&head, &before, i, SHORTEST - 1));
        insert(&mut head, &mut before, i);
        if distance == 0 {
            tokens.push(Token { length: data[i] as u16, distance: 0 });
            i += 1;
        } else {
            // One byte later there may be a longer one.
            let later = if length < GOOD { search(&head, &before, i + 1, length) } else { (0, 0) };
            if later.1 > 0 {
                tokens.push(Token { length: data[i] as u16, distance: 0 });
                known = Some(later);
                i += 1;
            } else {
                tokens.push(Token { length: length as u16, distance: distance as u16 });
                // In a long run every place looks the same.
                let step = if length > GOOD { 7 } else { 1 };
                (i + 1..i + length).step_by(step).for_each(|k| insert(&mut head, &mut before, k));
                i += length;
            }
        }
        if tokens.len() >= BLOCK || i >= data.len() {
            block(&mut bits, &tokens, &data[from..i], last && i >= data.len());
            tokens.clear();
            from = i;
        }
    }
    if start == data.len() && last {
        block(&mut bits, &[], &[], true);
    }
    if last {
        bits.align();
    } else {
        // An empty stored block ends on a whole byte, so the next piece can
        // simply be put behind it.
        bits.put(0, 3);
        bits.align();
        bits.out.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    }
    bits.out
}

/// How many bytes are the same at the start of both.
fn same(a: &[u8], b: &[u8], limit: usize) -> usize {
    let word = |s: &[u8], i: usize| u64::from_le_bytes(s[i..i + 8].try_into().unwrap_or([0; 8]));
    let mut n = 0;
    while n + 8 <= limit {
        let differ = word(a, n) ^ word(b, n);
        if differ != 0 {
            return n + (differ.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    while n < limit && a[n] == b[n] {
        n += 1;
    }
    n
}

/// Write one block with codes made for it, or the plain bytes when those are
/// shorter.
fn block(bits: &mut Bits, tokens: &[Token], plain: &[u8], last: bool) {
    if tokens.is_empty() {
        // The codes of the standard. One made for the end mark alone would
        // leave half of its tree empty, and strict readers refuse that.
        bits.put(last as u32 | 0b010, 3);
        bits.put(0, 7);
        return;
    }
    let mut literals = [0u32; 286];
    let mut distances = [0u32; 30];
    literals[256] = 1;
    let mut extra = 0usize;
    for t in tokens {
        if t.distance == 0 {
            literals[t.length as usize] += 1;
        } else {
            let (l, d) = (length_code(t.length), distance_code(t.distance));
            literals[l.0] += 1;
            distances[d.0] += 1;
            extra += (l.2 + d.2) as usize;
        }
    }
    // Some readers want at least two distance codes.
    distances[0] = distances[0].max(1);
    distances[1] = distances[1].max(1);
    let (lit, dist) = (code_lengths(&literals, 15), code_lengths(&distances, 15));
    let used = |l: &[u8], least: usize| l.iter().rposition(|&l| l > 0).map_or(least, |i| (i + 1).max(least));
    let (nl, nd) = (used(&lit, 257), used(&dist, 1));

    // The lengths of both codes, runs folded together.
    let all: Vec<u8> = lit[..nl].iter().chain(&dist[..nd]).copied().collect();
    let mut runs: Vec<(usize, u32, u32)> = Vec::new();
    for run in all.chunk_by(|a, b| a == b) {
        let (value, mut n) = (run[0] as usize, run.len());
        if value > 0 {
            runs.push((value, 0, 0));
            n -= 1;
        }
        while n >= 3 {
            let (code, first, most, width) = match value {
                0 if n >= 11 => (18, 11, 138, 7),
                0 => (17, 3, 10, 3),
                _ => (16, 3, 6, 2),
            };
            let take = n.min(most);
            runs.push((code, (take - first) as u32, width));
            n -= take;
        }
        runs.extend((0..n).map(|_| (value, 0, 0)));
    }
    let mut counts = [0u32; 19];
    runs.iter().for_each(|r| counts[r.0] += 1);
    let meta = code_lengths(&counts, 7);
    let nm = ORDER.iter().rposition(|&i| meta[i] > 0).map_or(4, |i| (i + 1).max(4));

    let cost = |n: &[u32], l: &[u8]| n.iter().zip(l).map(|(&n, &l)| n as usize * l as usize).sum::<usize>();
    let size = 17 + nm * 3
        + cost(&counts, &meta)
        + runs.iter().map(|r| r.2 as usize).sum::<usize>()
        + cost(&literals, &lit)
        + cost(&distances, &dist)
        + extra;
    if size > (plain.len() + 5 * plain.len().div_ceil(0xFFFF)) * 8 + 7 && !plain.is_empty() {
        let parts = plain.len().div_ceil(0xFFFF);
        for (i, part) in plain.chunks(0xFFFF).enumerate() {
            bits.put((last && i + 1 == parts) as u32, 3);
            bits.align();
            bits.out.extend_from_slice(&(part.len() as u16).to_le_bytes());
            bits.out.extend_from_slice(&(!(part.len() as u16)).to_le_bytes());
            bits.out.extend_from_slice(part);
        }
        return;
    }

    bits.put(last as u32 | 0b100, 3);
    bits.put(nl as u32 - 257, 5);
    bits.put(nd as u32 - 1, 5);
    bits.put(nm as u32 - 4, 4);
    ORDER[..nm].iter().for_each(|&i| bits.put(meta[i] as u32, 3));
    let codes = assign(&meta);
    for &(symbol, rest, width) in &runs {
        bits.put(codes[symbol], meta[symbol] as u32);
        bits.put(rest, width);
    }
    let (lit_codes, dist_codes) = (assign(&lit), assign(&dist));
    for t in tokens {
        if t.distance == 0 {
            let s = t.length as usize;
            bits.put(lit_codes[s], lit[s] as u32);
        } else {
            for ((symbol, rest, width), codes, lengths) in [
                (length_code(t.length), &lit_codes, &lit),
                (distance_code(t.distance), &dist_codes, &dist),
            ] {
                bits.put(codes[symbol], lengths[symbol] as u32);
                bits.put(rest, width);
            }
        }
    }
    bits.put(lit_codes[256], lit[256] as u32);
}

/// How many bits every symbol gets: Huffman, at most `limit` deep.
fn code_lengths(counts: &[u32], limit: u8) -> Vec<u8> {
    let mut counts = counts.to_vec();
    loop {
        let mut lengths = vec![0u8; counts.len()];
        let mut leaves: Vec<usize> = (0..counts.len()).filter(|&i| counts[i] > 0).collect();
        leaves.sort_by_key(|&i| counts[i]);
        let n = leaves.len();
        if n < 2 {
            leaves.iter().for_each(|&i| lengths[i] = 1);
            return lengths;
        }
        // Leaves first, then the joints in the order they are made, which is
        // the order of their weight: two queues, no heap.
        let mut weight: Vec<u64> = leaves.iter().map(|&i| counts[i] as u64).collect();
        let mut parent = vec![0usize; 2 * n - 1];
        let (mut leaf, mut joint) = (0, n);
        for new in n..2 * n - 1 {
            let mut take = || {
                let first = leaf < n && (joint >= new || weight[leaf] <= weight[joint]);
                let at = if first { &mut leaf } else { &mut joint };
                *at += 1;
                *at - 1
            };
            let (a, b) = (take(), take());
            parent[a] = new;
            parent[b] = new;
            weight.push(weight[a] + weight[b]);
        }
        let mut depth = vec![0u8; 2 * n - 1];
        for i in (0..2 * n - 2).rev() {
            depth[i] = depth[parent[i]] + 1;
        }
        if depth.iter().all(|&d| d <= limit) {
            leaves.iter().zip(&depth).for_each(|(&i, &d)| lengths[i] = d);
            return lengths;
        }
        // Too deep: the rare ones count for more, until it fits.
        counts.iter_mut().filter(|c| **c > 0).for_each(|c| *c = (*c >> 2).max(1));
    }
}

/// The codes that belong to the lengths, already turned around for `Bits`.
fn assign(lengths: &[u8]) -> Vec<u32> {
    let mut next = [0u32; 17];
    let mut count = [0u32; 17];
    lengths.iter().filter(|&&l| l > 0).for_each(|&l| count[l as usize] += 1);
    for l in 1..16 {
        next[l + 1] = (next[l] + count[l]) << 1;
    }
    lengths
        .iter()
        .map(|&l| {
            if l == 0 {
                return 0;
            }
            let code = next[l as usize];
            next[l as usize] += 1;
            code.reverse_bits() >> (32 - l as u32)
        })
        .collect()
}

/// Go on with an Adler-32. It starts at 1.
pub fn adler32(so_far: u32, data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut a, mut b) = (so_far & 0xFFFF, so_far >> 16);
    // As many bytes as fit before `b` could run over.
    for part in data.chunks(5552) {
        for &byte in part {
            a += byte as u32;
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    (b << 16) | a
}

/// The CRC-32 of PNG and ZIP over several stretches of bytes.
pub fn crc32(parts: &[&[u8]]) -> u32 {
    const TABLES: [[u32; 256]; 8] = {
        let mut t = [[0u32; 256]; 8];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            t[0][i] = c;
            i += 1;
        }
        let mut n = 1;
        while n < 8 {
            let mut i = 0;
            while i < 256 {
                t[n][i] = (t[n - 1][i] >> 8) ^ t[0][(t[n - 1][i] & 0xFF) as usize];
                i += 1;
            }
            n += 1;
        }
        t
    };
    static T: [[u32; 256]; 8] = TABLES;
    let mut crc = !0u32;
    for part in parts {
        let mut words = part.chunks_exact(8);
        for w in &mut words {
            let low = crc ^ u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            crc = T[7][(low & 0xFF) as usize]
                ^ T[6][(low >> 8 & 0xFF) as usize]
                ^ T[5][(low >> 16 & 0xFF) as usize]
                ^ T[4][(low >> 24) as usize]
                ^ T[3][w[4] as usize]
                ^ T[2][w[5] as usize]
                ^ T[1][w[6] as usize]
                ^ T[0][w[7] as usize];
        }
        for &b in words.remainder() {
            crc = T[0][((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bytes that look random, always the same ones.
    fn noise(n: usize, seed: u32) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                (s >> 16) as u8
            })
            .collect()
    }

    #[test]
    fn everything_comes_back() {
        let text: Vec<u8> = (0..60_000u32).flat_map(|i| format!("{} {} l ", i % 977, i * 7 % 311).into_bytes()).collect();
        let mut far = noise(40_000, 3);
        far.extend_from_within(..);
        let mut steps = Vec::new();
        for i in 0..200_000u32 {
            steps.push((i.leading_zeros() * 7 + (i % 5) * (i % 3)) as u8);
        }
        for data in [Vec::new(), vec![7], vec![9; 700_000], noise(300_001, 1), text, far, steps] {
            let packed = zlib(&data);
            let back = crate::png::unpack(&packed, data.len()).expect("a valid stream");
            assert!(back == data, "{} bytes", data.len());
        }
    }

    #[test]
    fn repeats_and_rare_bytes_get_small() {
        assert!(zlib(&vec![0; 1 << 20]).len() < 2_000);
        // Nothing to gain: the plain bytes and a few more.
        let hard = noise(500_000, 5);
        assert!(zlib(&hard).len() < hard.len() + 200);
        let text: Vec<u8> = (0..20_000u32).flat_map(|i| format!("{} ", i * i % 1000).into_bytes()).collect();
        assert!(zlib(&text).len() * 2 < text.len());
    }

    #[test]
    fn a_code_is_never_too_deep() {
        // Fibonacci counts make the deepest tree there is.
        let mut counts = vec![1u32, 1];
        while counts.len() < 40 {
            let n = counts.len();
            counts.push(counts[n - 1] + counts[n - 2]);
        }
        for limit in [7, 15] {
            let l = code_lengths(&counts, limit);
            assert!(l.iter().all(|&l| l > 0 && l <= limit));
            let used: f64 = l.iter().map(|&l| 0.5f64.powi(l as i32)).sum();
            assert!((used - 1.0).abs() < 1e-9, "every code is used: {used}");
        }
    }

    #[test]
    fn nothing_is_packed_the_way_everyone_reads_it() {
        assert_eq!(deflate(&[], true), [3, 0]);
        assert_eq!(zlib(&[]), [0x78, 0x9C, 3, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn the_checksums_match_the_known_values() {
        assert_eq!(crc32(&[b"123456789"]), 0xCBF4_3926);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
        assert_eq!(adler32(1, b"Wikipedia"), 0x11E6_0398);
        assert_eq!(adler32(adler32(1, b"Wiki"), b"pedia"), 0x11E6_0398);
    }
}
