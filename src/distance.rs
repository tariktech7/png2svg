//! For every pixel the closest one of a set: exact distances on the grid.

/// Nothing there.
pub const NOWHERE: u32 = u32::MAX;

/// The number of the closest marked pixel, [`NOWHERE`] when none is marked.
pub fn nearest(w: usize, h: usize, marked: impl Fn(usize) -> bool) -> Vec<u32> {
    let mut out = vec![NOWHERE; w * h];
    if w == 0 || h == 0 {
        return out;
    }
    // First only up and down: the row of the closest one in the same column.
    let mut row = vec![NOWHERE; w * h];
    let mut last = vec![NOWHERE; w];
    for y in 0..h {
        for x in 0..w {
            if marked(y * w + x) {
                last[x] = y as u32;
            }
            row[y * w + x] = last[x];
        }
    }
    last.fill(NOWHERE);
    for y in (0..h).rev() {
        for x in 0..w {
            let above = row[y * w + x];
            if above == y as u32 {
                last[x] = above;
            } else if last[x] != NOWHERE && (above == NOWHERE || last[x] - (y as u32) < y as u32 - above) {
                row[y * w + x] = last[x];
            }
        }
    }
    // Then along each row: every column is a parabola, and the lowest one at a
    // place wins (Felzenszwalb and Huttenlocher).
    crate::parallel::rows(&mut out, w, |first, rows| {
        let mut on: Vec<(usize, f64, f64)> = Vec::with_capacity(w);
        for (k, to) in rows.chunks_exact_mut(w).enumerate() {
            let y = first + k;
            let row = &row[y * w..(y + 1) * w];
            on.clear();
            for (x, &r) in row.iter().enumerate() {
                if r == NOWHERE {
                    continue;
                }
                let up = (y as f64 - r as f64).powi(2);
                let mut from = f64::NEG_INFINITY;
                while let Some(&(at, height, start)) = on.last() {
                    let (a, b) = (at as f64, x as f64);
                    let meet = ((up + b * b) - (height + a * a)) / (2.0 * (b - a));
                    if meet > start {
                        from = meet;
                        break;
                    }
                    on.pop();
                }
                on.push((x, up, from));
            }
            let mut i = 0;
            for (x, to) in to.iter_mut().enumerate() {
                while i + 1 < on.len() && on[i + 1].2 <= x as f64 {
                    i += 1;
                }
                if let Some(&(at, ..)) = on.get(i) {
                    *to = row[at] * w as u32 + at as u32;
                }
            }
        }
    });
    out
}

/// How far two pixels are apart.
pub fn between(w: usize, a: usize, b: usize) -> f32 {
    let (dx, dy) = ((a % w) as f32 - (b % w) as f32, (a / w) as f32 - (b / w) as f32);
    dx.hypot(dy)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_finds_what_a_search_over_all_finds() {
        for (w, h, every) in [(1, 1, 1), (17, 23, 40), (60, 41, 7), (31, 5, 90)] {
            let marked = |i: usize| (i * 7919 + 13) % every == 0;
            let got = nearest(w, h, marked);
            for i in 0..w * h {
                let best = (0..w * h).filter(|&k| marked(k)).map(|k| between(w, i, k)).fold(f32::MAX, f32::min);
                if got[i] == NOWHERE {
                    assert_eq!(best, f32::MAX);
                } else {
                    assert!(marked(got[i] as usize) && (between(w, i, got[i] as usize) - best).abs() < 1e-3);
                }
            }
        }
        assert!(nearest(4, 4, |_| false).iter().all(|&i| i == NOWHERE));
    }
}
