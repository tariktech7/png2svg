//! ICO: one drawing in the seven sizes Windows and browsers ask for.

use crate::art::Art;
use crate::cli::Config;
use crate::preview::{draw_art, on_ground, View};

const SIZES: [usize; 7] = [16, 24, 32, 48, 64, 128, 256];

pub fn write(art: &Art, cfg: &Config) -> Vec<u8> {
    let art = art.printed();
    let long = art.frame.width.max(art.frame.height).max(1) as f64;
    let frames: Vec<Vec<u8>> = SIZES
        .iter()
        .map(|&n| {
            // In the middle of a square.
            let scale = n as f64 / long;
            let off = |at: i64, size: usize| at as f64 - (long - size as f64) / 2.0;
            let view = View { width: n, height: n, scale, x: off(art.frame.x, art.frame.width), y: off(art.frame.y, art.frame.height) };
            let mut rgba = draw_art(&art, &view);
            if let Some(c) = cfg.background {
                rgba = on_ground(&rgba, c);
            }
            if n < 256 { bitmap(&rgba, n) } else { png(&rgba, n) }
        })
        .collect();
    let mut out = vec![0, 0, 1, 0, SIZES.len() as u8, 0];
    let mut at = 6 + 16 * SIZES.len();
    for (&n, frame) in SIZES.iter().zip(&frames) {
        // 256 is written as 0.
        out.extend_from_slice(&[n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        out.extend_from_slice(&(at as u32).to_le_bytes());
        at += frame.len();
    }
    frames.iter().for_each(|f| out.extend_from_slice(f));
    out
}

fn png(rgba: &[u8], n: usize) -> Vec<u8> {
    let mut out = crate::png::Writer::new(n, n, false, None);
    out.rows(rgba);
    out.finish()
}

/// The older form for small sizes: rows from the bottom up, then a mask of one
/// bit per pixel.
fn bitmap(rgba: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(n as u32).to_le_bytes());
    out.extend_from_slice(&(2 * n as u32).to_le_bytes());
    out.extend_from_slice(&[1, 0, 32, 0]);
    out.extend_from_slice(&[0; 24]);
    for row in rgba.chunks_exact(n * 4).rev() {
        out.extend(row.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
    }
    let mask = n.div_ceil(32) * 4;
    for row in rgba.chunks_exact(n * 4).rev() {
        let mut bits = vec![0u8; mask];
        for (x, p) in row.chunks_exact(4).enumerate() {
            bits[x / 8] |= ((p[3] < 128) as u8) << (7 - x % 8);
        }
        out.extend(bits);
    }
    out
}
