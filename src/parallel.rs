//! How many threads the heavy steps may use.
//!
//! The tracer works one palette colour at a time and every colour is
//! independent, so a photo with sixteen colours keeps sixteen cores busy and a
//! small logo barely starts a second thread. The limit keeps the thread count
//! sane on a machine that reports a hundred logical cores.

/// The number of cores this machine offers, at least one.
pub fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .clamp(1, 64)
}

#[cfg(test)]
mod tests {
    #[test]
    fn there_is_always_at_least_one_thread() {
        assert!(super::threads() >= 1);
        assert!(super::threads() <= 64);
    }
}
