//! The connected areas of a label map.
//!
//! A map is read row by row as stretches of one label. Stretches that touch
//! belong to one area, so finding the areas costs a few steps for each stretch
//! and next to nothing for the pixels inside it.

/// No area.
pub const NONE: u32 = u32::MAX;

/// Every stretch of a map and the area it belongs to, areas numbered in the
/// order of their first pixels.
#[derive(Default)]
pub struct Found {
    /// First pixel and the one after the last.
    pub runs: Vec<(u32, u32)>,
    /// The area of each stretch.
    pub of: Vec<u32>,
    /// Pixels of each area.
    pub size: Vec<u32>,
    /// Length of the outline of each area, the edge of the picture included.
    pub rim: Vec<u32>,
}

fn root(up: &mut [u32], mut i: u32) -> u32 {
    while up[i as usize] != i {
        up[i as usize] = up[up[i as usize] as usize];
        i = up[i as usize];
    }
    i
}

/// Find the areas. With `corners`, pixels that touch at a corner are connected
/// as well. Labels below zero only count with `clear`.
pub fn find(labels: &[i32], w: usize, h: usize, corners: bool, clear: bool) -> Found {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut up: Vec<u32> = Vec::new();
    // What a stretch shares with equal ones above, counted twice.
    let mut inner: Vec<u32> = Vec::new();
    let (reach, wide) = (corners as u32, w as u32);
    let mut above = 0..0usize;
    for (y, row) in labels.chunks_exact(w.max(1)).enumerate().take(h) {
        let begin = runs.len();
        let base = y as u32 * wide;
        let mut old = above.clone();
        let mut x = 0;
        while x < w {
            let (v, start) = (row[x], x);
            while x < w && row[x] == v {
                x += 1;
            }
            if v < 0 && !clear {
                continue;
            }
            let (a, b) = (base + start as u32, base + x as u32);
            let me = runs.len() as u32;
            up.push(me);
            runs.push((a, b));
            inner.push(0);
            while old.start < old.end && runs[old.start].1 + wide + reach <= a {
                old.start += 1;
            }
            for j in old.clone() {
                let (c, d) = (runs[j].0 + wide, runs[j].1 + wide);
                if c >= b + reach {
                    break;
                }
                if labels[runs[j].0 as usize] == v {
                    inner[me as usize] += 2 * d.min(b).saturating_sub(c.max(a));
                    let (p, q) = (root(&mut up, j as u32), root(&mut up, me));
                    up[p.max(q) as usize] = p.min(q);
                }
            }
        }
        above = begin..runs.len();
    }
    // The root of an area is its first stretch, so the numbers come in order.
    let mut out = Found { runs, of: vec![0; up.len()], size: Vec::new(), rim: Vec::new() };
    for i in 0..up.len() {
        let r = root(&mut up, i as u32) as usize;
        if r == i {
            out.of[i] = out.size.len() as u32;
            out.size.push(0);
            out.rim.push(0);
        }
        let n = out.of[r];
        out.of[i] = n;
        let long = out.runs[i].1 - out.runs[i].0;
        out.size[n as usize] += long;
        out.rim[n as usize] += 2 + 2 * long - inner[i];
    }
    out
}

/// Areas, each with its stretches side by side.
#[derive(Default)]
pub struct Areas {
    runs: Vec<(u32, u32)>,
    /// Where the stretches of each area begin, and one more at the end.
    from: Vec<u32>,
    size: Vec<u32>,
}

/// One area.
#[derive(Clone, Copy)]
pub struct Area<'a> {
    pub runs: &'a [(u32, u32)],
    pub size: usize,
}

impl Areas {
    /// The connected areas of at least `least` pixels, without those below
    /// zero, in the order of their first pixels.
    pub fn connected(labels: &[i32], w: usize, h: usize, corners: bool, least: usize) -> Areas {
        let found = find(labels, w, h, corners, false);
        let mut count = 0;
        let number: Vec<u32> = found
            .size
            .iter()
            .map(|&s| {
                let big = s as usize >= least;
                count += big as u32;
                if big { count - 1 } else { NONE }
            })
            .collect();
        let of: Vec<u32> = found.of.iter().map(|&n| number[n as usize]).collect();
        Areas::sorted(&found.runs, &of, count as usize)
    }

    /// The pixels of every value below `count`, connected or not.
    pub fn of_values(values: &[u32], w: usize, count: usize) -> Areas {
        let (mut runs, mut of) = (Vec::new(), Vec::new());
        for (y, row) in values.chunks_exact(w.max(1)).enumerate() {
            let mut x = 0;
            while x < w {
                let start = x;
                while x < w && row[x] == row[start] {
                    x += 1;
                }
                if row[start] != NONE {
                    runs.push(((y * w + start) as u32, (y * w + x) as u32));
                    of.push(row[start]);
                }
            }
        }
        Areas::sorted(&runs, &of, count)
    }

    /// Sort stretches by the area each belongs to; [`NONE`] is dropped.
    fn sorted(runs: &[(u32, u32)], of: &[u32], count: usize) -> Areas {
        let mut from = vec![0u32; count + 1];
        let mut size = vec![0u32; count];
        for (r, &n) in runs.iter().zip(of).filter(|(_, &n)| n != NONE) {
            from[n as usize + 1] += 1;
            size[n as usize] += r.1 - r.0;
        }
        for n in 0..count {
            from[n + 1] += from[n];
        }
        let mut next = from.clone();
        let mut out = vec![(0, 0); from[count] as usize];
        for (r, &n) in runs.iter().zip(of).filter(|(_, &n)| n != NONE) {
            out[next[n as usize] as usize] = *r;
            next[n as usize] += 1;
        }
        Areas { runs: out, from, size }
    }

    pub fn list(&self) -> Vec<Area<'_>> {
        let part = |n: usize| &self.runs[self.from[n] as usize..self.from[n + 1] as usize];
        self.size.iter().enumerate().map(|(n, &size)| Area { runs: part(n), size: size as usize }).collect()
    }
}

impl Area<'_> {
    pub fn pixels(&self) -> impl Iterator<Item = usize> + '_ {
        self.runs.iter().flat_map(|&(a, b)| a as usize..b as usize)
    }

    /// Give all its pixels one value.
    pub fn paint<T: Copy>(&self, out: &mut [T], value: T) {
        self.runs.iter().for_each(|&(a, b)| out[a as usize..b as usize].fill(value));
    }

    /// About `most` pixels, spread evenly but not in step with the rows, or
    /// they would all stand in a few columns.
    pub fn pick(&self, most: usize) -> Vec<usize> {
        let stride = (self.size / most.max(1)).max(1);
        let mut out = Vec::with_capacity(self.size / stride);
        let (mut run, mut before) = (0, 0);
        for k in 0..self.size / stride {
            let at = k * stride + ((k as u32).wrapping_mul(2_654_435_761) >> 12) as usize % stride;
            while before + (self.runs[run].1 - self.runs[run].0) as usize <= at {
                before += (self.runs[run].1 - self.runs[run].0) as usize;
                run += 1;
            }
            out.push(self.runs[run].0 as usize + at - before);
        }
        out
    }

    /// The middles of the two end pixels of every stretch. No pixel of the area
    /// lies further out in any direction.
    pub fn ends(&self, w: usize) -> Vec<(f32, f32)> {
        let point = |i: u32| ((i as usize % w) as f32 + 0.5, (i as usize / w) as f32 + 0.5);
        self.runs.iter().flat_map(|&(a, b)| [point(a), point(b - 1)]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(rows: &[&str]) -> (Vec<i32>, usize, usize) {
        let labels = rows.concat().bytes().map(|b| if b == b'.' { -1 } else { (b - b'a') as i32 }).collect();
        (labels, rows[0].len(), rows.len())
    }

    #[test]
    fn a_ring_is_one_area_and_its_inside_another() {
        let (l, w, h) = map(&["aaaa", "abba", "abba", "aaaa"]);
        let f = find(&l, w, h, false, false);
        assert_eq!(f.size, [12, 4]);
        // The outer edge and the one around the inside.
        assert_eq!(f.rim, [16 + 8, 8]);
    }

    #[test]
    fn corners_connect_only_when_asked() {
        let (l, w, h) = map(&["ab", "ba"]);
        assert_eq!(find(&l, w, h, false, false).size, [1, 1, 1, 1]);
        assert_eq!(find(&l, w, h, true, false).size, [2, 2]);
        let (l, w, h) = map(&["a..", ".a.", "..a"]);
        assert_eq!(find(&l, w, h, true, false).size, [3]);
        assert_eq!(find(&l, w, h, true, true).size, [3, 6]);
        assert_eq!(find(&l, w, h, false, true).size.len(), 5);
    }

    /// The same as a flood fill that looks at every pixel, on noise.
    #[test]
    fn it_agrees_with_a_flood_fill() {
        let (w, h) = (37usize, 29usize);
        let mut seed = 7u32;
        let labels: Vec<i32> = (0..w * h)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as i32 % 4 - 1
            })
            .collect();
        for corners in [false, true] {
            let found = find(&labels, w, h, corners, true);
            let mut of = vec![NONE; w * h];
            for (r, &n) in found.runs.iter().zip(&found.of) {
                of[r.0 as usize..r.1 as usize].fill(n);
            }
            let mut seen = vec![false; w * h];
            let mut next = 0;
            for start in 0..w * h {
                if seen[start] {
                    continue;
                }
                let (mut todo, mut size, mut rim) = (vec![start], 0, 0);
                seen[start] = true;
                while let Some(i) = todo.pop() {
                    size += 1;
                    assert_eq!(of[i], next);
                    let (x, y) = ((i % w) as i64, (i / w) as i64);
                    for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1i64)] {
                        let (nx, ny) = (x + dx, y + dy);
                        let side = dx == 0 || dy == 0;
                        let inside = nx >= 0 && ny >= 0 && nx < w as i64 && ny < h as i64;
                        let n = (ny * w as i64 + nx) as usize;
                        if !inside || labels[n] != labels[i] {
                            rim += side as u32;
                        } else if !seen[n] && (side || corners) {
                            seen[n] = true;
                            todo.push(n);
                        }
                    }
                }
                assert_eq!((found.size[next as usize], found.rim[next as usize]), (size, rim));
                next += 1;
            }
            assert_eq!(found.size.len(), next as usize);
        }
    }

    #[test]
    fn picked_pixels_belong_to_the_area_and_stand_everywhere() {
        let labels = vec![0; 400 * 300];
        let areas = Areas::connected(&labels, 400, 300, false, 1);
        let picked = areas.list()[0].pick(300);
        assert!(picked.len() >= 300 && picked.windows(2).all(|p| p[0] < p[1]));
        let columns: std::collections::HashSet<usize> = picked.iter().map(|i| i % 400 / 40).collect();
        assert_eq!(columns.len(), 10, "not all in a few columns");
    }
}
