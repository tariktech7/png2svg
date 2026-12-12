//! Separable 2-D inverse DCT.
//!
//! A straight O(64) 1-D transform per row and per column: 1024 multiply-adds
//! per block, which is comfortably fast enough for the editor (a 1920x1200
//! 4:2:0 image is ~54k blocks) and avoids the fixed-point subtleties of the
//! AAN variants. Accuracy matters more than speed here.

/// Precomputed basis: `basis[i][x] = 0.5 * C(i) * cos((2x+1) * i * pi / 16)`.
pub struct Idct {
    basis: [[f32; 8]; 8],
}

impl Idct {
    pub fn new() -> Self {
        let mut basis = [[0.0f32; 8]; 8];
        for (i, row) in basis.iter_mut().enumerate() {
            let ci = if i == 0 {
                std::f32::consts::FRAC_1_SQRT_2
            } else {
                1.0
            };
            for (x, v) in row.iter_mut().enumerate() {
                let angle =
                    (2 * x + 1) as f32 * i as f32 * std::f32::consts::PI / 16.0;
                *v = 0.5 * ci * angle.cos();
            }
        }
        Idct { basis }
    }

    /// Dequantises and transforms one 8x8 block, writing level-shifted samples.
    pub fn block(&self, coeffs: &[i32], qt: &[u16; 64], out: &mut [u8; 64]) {
        let mut deq = [0f32; 64];
        for i in 0..64 {
            let c = match coeffs.get(i) {
                Some(&v) => v,
                None => 0,
            };
            deq[i] = c as f32 * qt[i] as f32;
        }

        // Flat blocks are common in graphics and cost nothing to special-case.
        if deq[1..].iter().all(|&v| v == 0.0) {
            let v = clamp_u8(deq[0] * 0.125 + 128.0);
            out.fill(v);
            return;
        }

        let mut tmp = [[0f32; 8]; 8];
        for u in 0..8 {
            for x in 0..8 {
                let mut s = 0.0f32;
                for i in 0..8 {
                    s += self.basis[i][x] * deq[u * 8 + i];
                }
                tmp[u][x] = s;
            }
        }

        for y in 0..8 {
            for x in 0..8 {
                let mut s = 0.0f32;
                for v in 0..8 {
                    s += self.basis[v][y] * tmp[v][x];
                }
                out[y * 8 + x] = clamp_u8(s + 128.0);
            }
        }
    }
}

#[inline]
fn clamp_u8(v: f32) -> u8 {
    // Compared rather than `f32::clamp` so a NaN (impossible with finite
    // inputs, but cheap to rule out) saturates instead of propagating.
    if v <= 0.0 {
        0
    } else if v >= 255.0 {
        255
    } else {
        (v + 0.5) as u8
    }
}
