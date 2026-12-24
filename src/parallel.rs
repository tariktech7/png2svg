//! Work spread over the cores.
//!
//! Every heavy step works on rows of the picture or on areas that do not depend
//! on each other. The helpers here cut such work into parts, run them side by
//! side and hand the results back in order, so the outcome never depends on
//! which thread was faster.

/// The number of cores this machine offers, at least one. The limit keeps the
/// thread count sane on a machine that reports a hundred logical cores.
pub fn threads() -> usize {
    static COUNT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *COUNT.get_or_init(|| std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 64))
}

/// Below this many pixels a second thread costs more than it saves.
const SMALL: usize = 32 * 1024;

/// Fill `out`, rows of `row` values, in bands: `job` gets the number of the
/// first row and the rows.
pub fn rows<T: Send>(out: &mut [T], row: usize, job: impl Fn(usize, &mut [T]) + Sync) {
    let row = row.max(1);
    let parts = if out.len() <= SMALL { 1 } else { threads() };
    let band = (out.len() / row).div_ceil(parts).max(1);
    if parts == 1 {
        job(0, out);
        return;
    }
    std::thread::scope(|scope| {
        for (i, part) in out.chunks_mut(band * row).enumerate() {
            let job = &job;
            scope.spawn(move || job(i * band, part));
        }
    });
}

/// Cut `0..n` into bands, run `job` on each and return the results in order.
/// `weight` is the cost of one item in pixels.
pub fn spans<T: Send>(n: usize, weight: usize, job: impl Fn(std::ops::Range<usize>) -> T + Sync) -> Vec<T> {
    let parts = if n * weight.max(1) <= SMALL { 1 } else { threads().min(n.max(1)) };
    let band = n.div_ceil(parts).max(1);
    if parts == 1 {
        return vec![job(0..n)];
    }
    std::thread::scope(|scope| {
        let job = &job;
        let running: Vec<_> =
            (0..n).step_by(band).map(|a| scope.spawn(move || job(a..(a + band).min(n)))).collect();
        running
            .into_iter()
            .map(|t| t.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_is_always_at_least_one_thread() {
        assert!(super::threads() >= 1);
        assert!(super::threads() <= 64);
    }

    #[test]
    fn every_row_is_filled_once_and_in_place() {
        for (w, h) in [(1, 1), (7, 3), (300, 401)] {
            let mut out = vec![0usize; w * h];
            super::rows(&mut out, w, |first, part| {
                part.iter_mut().enumerate().for_each(|(i, v)| *v += first * w + i + 1);
            });
            assert!(out.iter().enumerate().all(|(i, &v)| v == i + 1), "{w} x {h}");
        }
    }

    #[test]
    fn spans_cover_everything_in_order() {
        for n in [0usize, 1, 5, 1000] {
            let all: Vec<usize> = super::spans(n, 1000, |r| r.collect::<Vec<_>>()).concat();
            assert_eq!(all, (0..n).collect::<Vec<_>>());
        }
    }
}
