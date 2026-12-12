//! Entropy decoding for baseline, extended sequential and progressive scans.
//!
//! Coefficients are stored in the natural (de-zigzagged) order and stay
//! quantised; the reconstruction stage dequantises while running the IDCT, so
//! progressive refinement always works on the raw values.

use crate::jpeg::huffman::{BitReader, HuffmanTable};
use crate::jpeg::Component;

/// Position of a coefficient in natural order for each zigzag index.
pub const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27,
    20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58,
    59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// One SOS header.
pub struct Scan {
    /// `(component index, DC table, AC table)` for each component in the scan.
    pub comps: Vec<(usize, usize, usize)>,
    pub ss: usize,
    pub se: usize,
    pub ah: u32,
    pub al: u32,
}

/// Per-component data the block loop needs, so the coefficient buffers can be
/// borrowed mutably one at a time.
struct CompInfo<'a> {
    idx: usize,
    h: usize,
    v: usize,
    dc: Option<&'a HuffmanTable>,
    ac: Option<&'a HuffmanTable>,
}

/// Decodes one scan and returns how many bytes of `entropy` were consumed.
pub fn decode_scan(
    comps: &mut [Component],
    scan: &Scan,
    progressive: bool,
    dc_tables: &[Option<HuffmanTable>; 4],
    ac_tables: &[Option<HuffmanTable>; 4],
    restart_interval: usize,
    mcu_cols: usize,
    mcu_rows: usize,
    entropy: &[u8],
) -> Result<usize, String> {
    if scan.comps.is_empty() || scan.comps.len() > 4 {
        return Err(format!("invalid scan: {} components", scan.comps.len()));
    }

    // Validate the spectral selection before touching any data.
    if scan.ss > 63 || scan.se > 63 || scan.ss > scan.se {
        return Err(format!(
            "invalid spectral selection Ss={} Se={}",
            scan.ss, scan.se
        ));
    }
    if !progressive && (scan.ss != 0 || scan.se != 63 || scan.ah != 0 || scan.al != 0) {
        return Err("sequential scan with unexpected spectral parameters".to_string());
    }
    if scan.ah > 13 || scan.al > 13 {
        return Err(format!(
            "invalid successive approximation Ah={} Al={}",
            scan.ah, scan.al
        ));
    }

    let need_dc = scan.ss == 0 && scan.ah == 0;
    let need_ac = scan.se > 0;

    let mut info: Vec<CompInfo<'_>> = Vec::with_capacity(scan.comps.len());
    for &(ci, td, ta) in &scan.comps {
        if comps.get(ci).is_none() {
            return Err("scan references a missing component".to_string());
        }
        let dc = if need_dc {
            Some(require_table(dc_tables, td, "DC")?)
        } else {
            None
        };
        let ac = if need_ac {
            Some(require_table(ac_tables, ta, "AC")?)
        } else {
            None
        };
        let (h, v) = match comps.get(ci) {
            Some(c) => (c.h, c.v),
            None => (1, 1),
        };
        info.push(CompInfo {
            idx: ci,
            h,
            v,
            dc,
            ac,
        });
    }

    // A single-component scan has one block per MCU and uses the component's
    // own block grid; an interleaved scan walks full MCUs.
    let (cols, rows) = if info.len() == 1 {
        let c = comps
            .get(info[0].idx)
            .ok_or_else(|| "component index out of range".to_string())?;
        (c.bw, c.bh)
    } else {
        (mcu_cols, mcu_rows)
    };
    if cols == 0 || rows == 0 {
        return Err("empty scan".to_string());
    }
    let total = cols
        .checked_mul(rows)
        .ok_or_else(|| "image too large".to_string())?;

    let mut br = BitReader::new(entropy);
    let mut preds = vec![0i32; comps.len()];
    let mut eobrun: u32 = 0;

    for m in 0..total {
        if restart_interval > 0 && m > 0 && m % restart_interval == 0 {
            br.restart()?;
            preds.iter_mut().for_each(|p| *p = 0);
            eobrun = 0;
        }

        let my = m / cols;
        let mx = m % cols;

        for ci in &info {
            let (bx, by) = if info.len() == 1 {
                (mx, my)
            } else {
                (mx * ci.h, my * ci.v)
            };
            let blocks_h = if info.len() == 1 { 1 } else { ci.h };
            let blocks_v = if info.len() == 1 { 1 } else { ci.v };

            for dv in 0..blocks_v {
                for dh in 0..blocks_h {
                    let comp = match comps.get_mut(ci.idx) {
                        Some(c) => c,
                        None => return Err("component index out of range".to_string()),
                    };
                    let pred = match preds.get_mut(ci.idx) {
                        Some(p) => p,
                        None => return Err("component index out of range".to_string()),
                    };
                    decode_block(
                        &mut br,
                        comp,
                        bx + dh,
                        by + dv,
                        ci.dc,
                        ci.ac,
                        pred,
                        scan,
                        progressive,
                        &mut eobrun,
                    )?;
                }
            }
        }
    }

    Ok(br.pos)
}

fn require_table<'a>(
    tables: &'a [Option<HuffmanTable>; 4],
    index: usize,
    what: &str,
) -> Result<&'a HuffmanTable, String> {
    match tables.get(index) {
        Some(Some(t)) => Ok(t),
        _ => Err(format!("missing {} Huffman table {}", what, index)),
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_block(
    br: &mut BitReader<'_>,
    comp: &mut Component,
    bx: usize,
    by: usize,
    dc: Option<&HuffmanTable>,
    ac: Option<&HuffmanTable>,
    pred: &mut i32,
    scan: &Scan,
    progressive: bool,
    eobrun: &mut u32,
) -> Result<(), String> {
    let base = by
        .checked_mul(comp.bpw)
        .and_then(|v| v.checked_add(bx))
        .and_then(|v| v.checked_mul(64))
        .ok_or_else(|| "coefficient index overflow".to_string())?;
    if base + 64 > comp.coeffs.len() {
        return Err("block outside the coefficient buffer".to_string());
    }

    if !progressive {
        let dc_t = dc.ok_or_else(|| "missing DC Huffman table".to_string())?;
        let ac_t = ac.ok_or_else(|| "missing AC Huffman table".to_string())?;

        let s = dc_t.decode(br)? as u32;
        if s > 11 {
            return Err(format!("invalid DC magnitude category {}", s));
        }
        *pred = pred.wrapping_add(BitReader::extend(br.get_bits(s), s));
        comp.coeffs[base] = *pred;

        let mut k = 1usize;
        while k < 64 {
            let rs = ac_t.decode(br)?;
            let s = (rs & 15) as u32;
            let r = (rs >> 4) as usize;
            if s == 0 {
                if r == 15 {
                    k += 16;
                    continue;
                }
                break;
            }
            k += r;
            if k > 63 {
                return Err("AC coefficient index out of range".to_string());
            }
            let v = BitReader::extend(br.get_bits(s), s);
            comp.coeffs[base + ZIGZAG[k]] = v;
            k += 1;
        }
        return Ok(());
    }

    // Progressive.
    if scan.ss == 0 {
        if scan.ah == 0 {
            // DC first pass.
            let dc_t = dc.ok_or_else(|| "missing DC Huffman table".to_string())?;
            let s = dc_t.decode(br)? as u32;
            if s > 11 {
                return Err(format!("invalid DC magnitude category {}", s));
            }
            *pred = pred.wrapping_add(BitReader::extend(br.get_bits(s), s));
            comp.coeffs[base] = pred.wrapping_shl(scan.al);
        } else if br.get_bit() != 0 {
            // DC refinement: one bit, OR-ed into the coefficient.
            comp.coeffs[base] |= 1i32 << scan.al;
        }
        return Ok(());
    }

    let ac_t = ac.ok_or_else(|| "missing AC Huffman table".to_string())?;
    let ss = scan.ss;
    let se = scan.se.min(63);

    if scan.ah == 0 {
        // AC first pass.
        if *eobrun > 0 {
            *eobrun -= 1;
            return Ok(());
        }
        let mut k = ss;
        while k <= se {
            let rs = ac_t.decode(br)?;
            let s = (rs & 15) as u32;
            let r = (rs >> 4) as usize;
            if s == 0 {
                if r < 15 {
                    // EOB run: `r` extra bits extend 2^r. The current block
                    // already ended, so the run covers the following blocks.
                    *eobrun = (1u32 << r) - 1;
                    if r > 0 {
                        *eobrun = eobrun.wrapping_add(br.get_bits(r as u32));
                    }
                    break;
                }
                k += 16;
                continue;
            }
            k += r;
            if k > se {
                return Err("AC coefficient outside the spectral band".to_string());
            }
            let v = BitReader::extend(br.get_bits(s), s);
            comp.coeffs[base + ZIGZAG[k]] = v.wrapping_shl(scan.al);
            k += 1;
        }
        return Ok(());
    }

    // AC refinement. Mirrors the reference decoder: already non-zero
    // coefficients consume a correction bit, the new coefficient lands on the
    // first still-zero position, and an EOB run only carries correction bits
    // for the rest of the band.
    let mut k = ss;
    if *eobrun == 0 {
        while k <= se {
            let rs = ac_t.decode(br)?;
            let s = (rs & 15) as u32;
            let mut r = (rs >> 4) as usize;

            if s != 0 {
                // The magnitude of a newly non-zero coefficient is always 1
                // in a refinement scan; a different value is tolerated and
                // treated as 1, like the reference decoder does.
                let newval = if br.get_bit() != 0 {
                    1i32 << scan.al
                } else {
                    -(1i32 << scan.al)
                };

                loop {
                    if k > se {
                        break;
                    }
                    let pos = base + ZIGZAG[k];
                    if comp.coeffs[pos] != 0 {
                        refine_coefficient(br, &mut comp.coeffs[pos], scan.al);
                    } else if r == 0 {
                        break;
                    } else {
                        r -= 1;
                    }
                    k += 1;
                }

                if k <= se {
                    comp.coeffs[base + ZIGZAG[k]] = newval;
                    k += 1;
                }
            } else if r == 15 {
                // ZRL: skip sixteen zero coefficients, refining non-zeros.
                let mut zeros = 16usize;
                while k <= se && zeros > 0 {
                    let pos = base + ZIGZAG[k];
                    if comp.coeffs[pos] != 0 {
                        refine_coefficient(br, &mut comp.coeffs[pos], scan.al);
                    } else {
                        zeros -= 1;
                    }
                    k += 1;
                }
            } else {
                // End of band: `r` extra bits extend a 2^r block run.
                *eobrun = 1u32 << r;
                if r > 0 {
                    *eobrun = eobrun.wrapping_add(br.get_bits(r as u32));
                }
                break;
            }
        }
    }

    if *eobrun > 0 {
        while k <= se {
            let pos = base + ZIGZAG[k];
            if comp.coeffs[pos] != 0 {
                refine_coefficient(br, &mut comp.coeffs[pos], scan.al);
            }
            k += 1;
        }
        *eobrun -= 1;
    }

    Ok(())
}

/// Applies one successive-approximation correction bit to a non-zero
/// coefficient. A set bit bumps the magnitude unless that bit is already set.
#[inline]
fn refine_coefficient(br: &mut BitReader<'_>, coeff: &mut i32, al: u32) {
    if br.get_bit() == 0 {
        return;
    }
    let bit = 1i32 << al;
    if (*coeff & bit) != 0 {
        return;
    }
    if *coeff >= 0 {
        *coeff += bit;
    } else {
        *coeff -= bit;
    }
}
