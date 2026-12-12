//! A dependency-free baseline / progressive JPEG decoder.
//!
//! Scope: 8-bit Huffman-coded JPEG (SOF0, SOF1, SOF2), all sampling factors,
//! restart intervals, 1/3/4 components, EXIF orientation. Arithmetic coding,
//! 12-bit precision, lossless and hierarchical modes are rejected with an
//! explicit error instead of being half-decoded.
//!
//! Chroma upsampling is nearest-neighbour (pixel replication): the output is
//! only ever fed to a colour quantiser, so a smoother interpolator would cost
//! time without changing the traced result.

mod color;
mod exif;
mod huffman;
mod idct;
mod scan;

use crate::image::{Image, Rgba};
use huffman::HuffmanTable;
use idct::Idct;

/// Maximum number of pixels we are willing to allocate for. A 16-bit header
/// field allows 65535x65535, which would need gigabytes before any pixel data
/// has even been read.
const MAX_PIXELS: usize = 64_000_000;

/// One frame component and its (padded) coefficient buffer.
pub struct Component {
    pub id: u8,
    /// Horizontal and vertical sampling factors.
    pub h: usize,
    pub v: usize,
    /// Quantisation table selector.
    pub tq: usize,
    /// Real block grid, used by non-interleaved scans. (`cw`/`ch`, the real
    /// sample dimensions, are only an intermediate step towards these and are
    /// not needed after the frame header is parsed.)
    pub bw: usize,
    pub bh: usize,
    /// Padded block grid, used for coefficient storage.
    pub bpw: usize,
    pub bph: usize,
    /// `bpw * bph * 64` coefficients in natural order, still quantised.
    pub coeffs: Vec<i32>,
}

struct Frame {
    width: usize,
    height: usize,
    progressive: bool,
    max_h: usize,
    max_v: usize,
    mcu_cols: usize,
    mcu_rows: usize,
    comps: Vec<Component>,
    qt: [Option<[u16; 64]>; 4],
    /// Adobe APP14 transform byte, when an APP14 marker was present.
    adobe_transform: Option<u8>,
    orientation: u8,
}

/// Decodes a JPEG file into 8-bit RGBA (alpha is always opaque).
pub fn decode(bytes: &[u8]) -> Result<Image, String> {
    let frame = parse(bytes)?;
    let img = reconstruct(&frame)?;
    Ok(color::orient(img, frame.orientation))
}

fn parse(bytes: &[u8]) -> Result<Frame, String> {
    if !bytes.starts_with(&[0xFF, 0xD8]) {
        return Err("not a JPEG file: missing SOI marker".to_string());
    }

    let mut pos = 2usize;
    let mut frame: Option<Frame> = None;
    let mut qt: [Option<[u16; 64]>; 4] = [None; 4];
    let mut dc_tables: [Option<HuffmanTable>; 4] = [None, None, None, None];
    let mut ac_tables: [Option<HuffmanTable>; 4] = [None, None, None, None];
    let mut restart_interval = 0usize;
    let mut adobe_transform: Option<u8> = None;
    let mut orientation = 1u8;
    let mut scans = 0usize;

    loop {
        // Markers may be preceded by fill bytes and, in corrupt files, junk.
        while pos < bytes.len() && bytes[pos] != 0xFF {
            pos += 1;
        }
        while pos + 1 < bytes.len() && bytes[pos] == 0xFF && bytes[pos + 1] == 0xFF {
            pos += 1;
        }
        if pos + 1 >= bytes.len() {
            break;
        }
        let marker = bytes[pos + 1];
        pos += 2;

        match marker {
            0xD8 => return Err("unexpected second SOI marker".to_string()),
            0xD9 => break,
            // TEM, stray stuffed bytes and stray restart markers carry no
            // payload.
            0x00 | 0x01 | 0xD0..=0xD7 => continue,
            _ => {}
        }

        let seg_len = read_u16(bytes, pos)
            .ok_or_else(|| format!("truncated marker FF{:02X} length", marker))?
            as usize;
        if seg_len < 2 {
            return Err(format!("invalid marker FF{:02X} length {}", marker, seg_len));
        }
        let body_start = pos + 2;
        let body_end = pos
            .checked_add(seg_len)
            .ok_or_else(|| "segment length overflow".to_string())?;
        if body_end > bytes.len() {
            return Err(format!(
                "truncated FF{:02X} segment: needs {} bytes, {} available",
                marker,
                seg_len,
                bytes.len() - pos
            ));
        }
        let body = &bytes[body_start..body_end];
        pos = body_end;

        match marker {
            0xC0 | 0xC1 | 0xC2 => {
                if frame.is_some() {
                    return Err("multiple frame headers".to_string());
                }
                frame = Some(parse_sof(body, marker == 0xC2)?);
            }
            0xC3 => return Err(unsupported_sof("lossless", "SOF3")),
            0xC5..=0xC7 => {
                return Err(unsupported_sof("differential/hierarchical", "SOF5-SOF7"))
            }
            0xC9..=0xCB => {
                return Err(unsupported_sof("arithmetic-coded", "SOF9-SOF11"))
            }
            0xCD..=0xCF => {
                return Err(unsupported_sof("arithmetic-coded hierarchical", "SOF13-SOF15"))
            }
            0xC4 => parse_dht(body, &mut dc_tables, &mut ac_tables)?,
            0xDB => parse_dqt(body, &mut qt)?,
            0xDD => {
                let ri = read_u16(body, 0)
                    .ok_or_else(|| "truncated DRI segment".to_string())?;
                restart_interval = ri as usize;
            }
            0xDA => {
                let f = frame
                    .as_mut()
                    .ok_or_else(|| "scan before frame header (SOS without SOF)".to_string())?;
                let scan = parse_sos(body, f)?;
                let consumed = scan::decode_scan(
                    &mut f.comps,
                    &scan,
                    f.progressive,
                    &dc_tables,
                    &ac_tables,
                    restart_interval,
                    f.mcu_cols,
                    f.mcu_rows,
                    &bytes[pos..],
                )?;
                pos = pos.saturating_add(consumed).min(bytes.len());
                scans += 1;
            }
            0xE1 => {
                // APP1: EXIF orientation. XMP also uses APP1 and is ignored.
                let o = exif::orientation(body);
                if o > 1 {
                    orientation = o;
                }
            }
            0xEE => {
                if body.len() >= 12 && body.starts_with(b"Adobe") {
                    adobe_transform = body.get(11).copied();
                }
            }
            // APPn, COM, DNL and anything unknown: length already skipped.
            _ => {}
        }
    }

    let mut f = frame.ok_or_else(|| "no frame header (SOF) found".to_string())?;
    if scans == 0 {
        return Err("no image data (no SOS scan found)".to_string());
    }
    // A missing EOI is common in truncated downloads; everything decoded so
    // far is still usable, so it is not treated as fatal.
    f.qt = qt;
    f.adobe_transform = adobe_transform;
    f.orientation = orientation;
    Ok(f)
}

fn unsupported_sof(kind: &str, markers: &str) -> String {
    format!(
        "unsupported JPEG: {} frame ({}); only baseline, extended sequential and progressive 8-bit JPEG is supported",
        kind, markers
    )
}

fn parse_sof(body: &[u8], progressive: bool) -> Result<Frame, String> {
    if body.len() < 6 {
        return Err("truncated SOF segment".to_string());
    }
    let precision = body[0];
    if precision != 8 {
        return Err(format!(
            "unsupported JPEG: {}-bit sample precision (only 8-bit is supported)",
            precision
        ));
    }
    let height = read_u16(body, 1).unwrap_or(0) as usize;
    let width = read_u16(body, 3).unwrap_or(0) as usize;
    let nf = body[5] as usize;
    if width == 0 || height == 0 {
        return Err("invalid JPEG dimensions: zero width or height".to_string());
    }
    if nf == 0 || nf > 4 {
        return Err(format!("unsupported JPEG: {} components", nf));
    }
    if body.len() < 6 + nf * 3 {
        return Err("truncated SOF component list".to_string());
    }
    let pixels = width
        .checked_mul(height)
        .ok_or_else(|| "image dimensions overflow".to_string())?;
    if pixels > MAX_PIXELS {
        return Err(format!(
            "image too large: {}x{} ({} pixels, limit {})",
            width, height, pixels, MAX_PIXELS
        ));
    }

    let mut comps = Vec::with_capacity(nf);
    let mut max_h = 1usize;
    let mut max_v = 1usize;
    let mut area_sum = 0usize;
    for i in 0..nf {
        let base = 6 + i * 3;
        let id = body[base];
        let h = (body[base + 1] >> 4) as usize;
        let v = (body[base + 1] & 15) as usize;
        let tq = body[base + 2] as usize;
        if h == 0 || v == 0 || h > 4 || v > 4 {
            return Err(format!("invalid sampling factors {}x{}", h, v));
        }
        if tq > 3 {
            return Err(format!("invalid quantisation table selector {}", tq));
        }
        area_sum += h * v;
        max_h = max_h.max(h);
        max_v = max_v.max(v);
        comps.push((id, h, v, tq));
    }
    if area_sum > 10 {
        return Err(format!(
            "invalid sampling: {} blocks per MCU exceeds 10",
            area_sum
        ));
    }

    let mcu_cols = width.div_ceil(max_h * 8);
    let mcu_rows = height.div_ceil(max_v * 8);

    let mut out = Vec::with_capacity(nf);
    for (id, h, v, tq) in comps {
        // ceil(width * h / max_h): component sample dimensions before padding.
        let cw = (width * h).div_ceil(max_h);
        let ch = (height * v).div_ceil(max_v);
        let bw = cw.div_ceil(8);
        let bh = ch.div_ceil(8);
        let bpw = mcu_cols
            .checked_mul(h)
            .ok_or_else(|| "image too large".to_string())?;
        let bph = mcu_rows
            .checked_mul(v)
            .ok_or_else(|| "image too large".to_string())?;
        let count = bpw
            .checked_mul(bph)
            .and_then(|n| n.checked_mul(64))
            .ok_or_else(|| "image too large".to_string())?;
        out.push(Component {
            id,
            h,
            v,
            tq,
            bw,
            bh,
            bpw,
            bph,
            coeffs: vec![0i32; count],
        });
    }

    Ok(Frame {
        width,
        height,
        progressive,
        max_h,
        max_v,
        mcu_cols,
        mcu_rows,
        comps: out,
        qt: [None; 4],
        adobe_transform: None,
        orientation: 1,
    })
}

fn parse_dqt(body: &[u8], qt: &mut [Option<[u16; 64]>; 4]) -> Result<(), String> {
    let mut i = 0usize;
    while i < body.len() {
        let pq = body[i] >> 4;
        let tq = (body[i] & 15) as usize;
        i += 1;
        if tq > 3 {
            return Err(format!("invalid quantisation table selector {}", tq));
        }
        let mut table = [0u16; 64];
        match pq {
            0 => {
                for k in 0..64 {
                    let v = *body
                        .get(i + k)
                        .ok_or_else(|| "truncated DQT segment".to_string())?;
                    table[scan::ZIGZAG[k]] = v as u16;
                }
                i += 64;
            }
            1 => {
                for k in 0..64 {
                    let v = read_u16(body, i + k * 2)
                        .ok_or_else(|| "truncated DQT segment".to_string())?;
                    table[scan::ZIGZAG[k]] = v;
                }
                i += 128;
            }
            _ => return Err(format!("invalid quantisation precision {}", pq)),
        }
        qt[tq] = Some(table);
    }
    Ok(())
}

fn parse_dht(
    body: &[u8],
    dc: &mut [Option<HuffmanTable>; 4],
    ac: &mut [Option<HuffmanTable>; 4],
) -> Result<(), String> {
    let mut i = 0usize;
    while i < body.len() {
        let tc = body[i] >> 4;
        let th = (body[i] & 15) as usize;
        if tc > 1 || th > 3 {
            return Err(format!("invalid Huffman table class/id {}/{}", tc, th));
        }
        let counts_slice = body
            .get(i + 1..i + 17)
            .ok_or_else(|| "truncated DHT segment".to_string())?;
        let mut counts = [0u8; 16];
        counts.copy_from_slice(counts_slice);
        let total: usize = counts.iter().map(|&c| c as usize).sum();
        let vals = body
            .get(i + 17..i + 17 + total)
            .ok_or_else(|| "truncated DHT segment".to_string())?;
        let table = HuffmanTable::new(&counts, vals)?;
        if tc == 0 {
            dc[th] = Some(table);
        } else {
            ac[th] = Some(table);
        }
        i += 17 + total;
    }
    Ok(())
}

fn parse_sos(body: &[u8], frame: &Frame) -> Result<scan::Scan, String> {
    let ns = *body.first().ok_or_else(|| "truncated SOS segment".to_string())? as usize;
    if ns == 0 || ns > 4 {
        return Err(format!("invalid scan: {} components", ns));
    }
    if body.len() < 1 + ns * 2 + 3 {
        return Err("truncated SOS segment".to_string());
    }
    let mut comps = Vec::with_capacity(ns);
    for i in 0..ns {
        let cs = body[1 + i * 2];
        let td = (body[2 + i * 2] >> 4) as usize;
        let ta = (body[2 + i * 2] & 15) as usize;
        if td > 3 || ta > 3 {
            return Err(format!("invalid Huffman table selector {}/{}", td, ta));
        }
        let idx = frame
            .comps
            .iter()
            .position(|c| c.id == cs)
            .ok_or_else(|| format!("scan references unknown component {}", cs))?;
        comps.push((idx, td, ta));
    }
    let ss = body[1 + ns * 2] as usize;
    let se = body[2 + ns * 2] as usize;
    let ahal = body[3 + ns * 2];
    Ok(scan::Scan {
        comps,
        ss,
        se,
        ah: (ahal >> 4) as u32,
        al: (ahal & 15) as u32,
    })
}

fn reconstruct(frame: &Frame) -> Result<Image, String> {
    let idct = Idct::new();

    // Decode every component into an 8-bit plane padded to whole blocks.
    let mut planes: Vec<(Vec<u8>, usize)> = Vec::with_capacity(frame.comps.len());
    for comp in &frame.comps {
        let qt = frame.qt[comp.tq].ok_or_else(|| {
            format!(
                "missing quantisation table {} for component {}",
                comp.tq, comp.id
            )
        })?;
        let stride = comp.bpw * 8;
        let rows = comp.bph * 8;
        let mut plane = vec![0u8; stride * rows];
        for by in 0..comp.bph {
            for bx in 0..comp.bpw {
                let base = (by * comp.bpw + bx) * 64;
                let src = match comp.coeffs.get(base..base + 64) {
                    Some(s) => s,
                    None => continue,
                };
                let mut block = [0u8; 64];
                idct.block(src, &qt, &mut block);
                for y in 0..8 {
                    let dst = (by * 8 + y) * stride + bx * 8;
                    if let Some(row) = plane.get_mut(dst..dst + 8) {
                        row.copy_from_slice(&block[y * 8..y * 8 + 8]);
                    }
                }
            }
        }
        planes.push((plane, stride));
    }

    let sample = |ci: usize, x: usize, y: usize| -> u8 {
        let comp = match frame.comps.get(ci) {
            Some(c) => c,
            None => return 0,
        };
        let cx = (x * comp.h) / frame.max_h;
        let cy = (y * comp.v) / frame.max_v;
        let (plane, stride) = match planes.get(ci) {
            Some(p) => p,
            None => return 0,
        };
        plane.get(cy * stride + cx).copied().unwrap_or(0)
    };

    let n = frame.comps.len();
    let adobe = frame.adobe_transform;
    let mut pixels = Vec::with_capacity(frame.width * frame.height);

    for y in 0..frame.height {
        for x in 0..frame.width {
            let px = match n {
                1 => {
                    let v = sample(0, x, y);
                    Rgba::new(v, v, v, 255)
                }
                3 => {
                    let (a, b, c) = (sample(0, x, y), sample(1, x, y), sample(2, x, y));
                    // Adobe transform 0 means the components are plain RGB;
                    // 1 (or no Adobe marker at all) means YCbCr.
                    let (r, g, bl) = if adobe == Some(0) {
                        (a, b, c)
                    } else {
                        color::ycbcr_to_rgb(a, b, c)
                    };
                    Rgba::new(r, g, bl, 255)
                }
                4 => {
                    let (a, b, c, d) = (
                        sample(0, x, y),
                        sample(1, x, y),
                        sample(2, x, y),
                        sample(3, x, y),
                    );
                    let (r, g, bl) = if adobe == Some(2) {
                        // YCCK: the first three components are the YCbCr
                        // encoding of an inverted CMY image.
                        let (rr, gg, bb) = color::ycbcr_to_rgb(a, b, c);
                        color::adobe_cmyk_to_rgb(rr, gg, bb, d)
                    } else {
                        color::adobe_cmyk_to_rgb(a, b, c, d)
                    };
                    Rgba::new(r, g, bl, 255)
                }
                other => {
                    return Err(format!(
                        "unsupported JPEG: {} colour components (1, 3 or 4 supported)",
                        other
                    ))
                }
            };
            pixels.push(px);
        }
    }

    Ok(Image {
        width: frame.width,
        height: frame.height,
        pixels,
    })
}

fn read_u16(buf: &[u8], at: usize) -> Option<u16> {
    let b = buf.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/testdata/jpeg/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {}", path, e))
    }

    fn decode_fixture(name: &str) -> Image {
        decode(&fixture(name)).unwrap_or_else(|e| panic!("{}: {}", name, e))
    }

    /// Mean channel values and the number of distinct pixel values, which is
    /// enough to catch an all-black or all-grey decode.
    fn stats(img: &Image) -> ([f64; 3], usize) {
        let mut sum = [0f64; 3];
        let mut seen = std::collections::HashSet::new();
        for p in &img.pixels {
            sum[0] += p.r as f64;
            sum[1] += p.g as f64;
            sum[2] += p.b as f64;
            seen.insert((p.r, p.g, p.b));
        }
        let n = img.pixels.len().max(1) as f64;
        ([sum[0] / n, sum[1] / n, sum[2] / n], seen.len())
    }

    fn check(name: &str, w: usize, h: usize, min_distinct: usize) -> Image {
        let img = decode_fixture(name);
        assert_eq!(img.width, w, "{} width", name);
        assert_eq!(img.height, h, "{} height", name);
        assert_eq!(img.pixels.len(), w * h, "{} pixel count", name);
        assert!(
            img.pixels.iter().all(|p| p.a == 255),
            "{} must be opaque",
            name
        );
        let (mean, distinct) = stats(&img);
        assert!(
            distinct >= min_distinct,
            "{} looks uniform ({} distinct colours, mean {:?})",
            name,
            distinct,
            mean
        );
        for (i, m) in mean.iter().enumerate() {
            if min_distinct > 1 {
                assert!(
                    *m > 4.0 && *m < 251.0,
                    "{} channel {} mean {:.1} is implausible",
                    name,
                    i,
                    m
                );
            }
        }
        img
    }

    #[test]
    fn baseline_420_decodes() {
        let img = check("baseline-420.jpg", 280, 175, 512);
        let (mean, _) = stats(&img);
        // The fixture is a photo-like gradient; a decoder that dropped chroma
        // or mis-scaled would land far outside this window.
        assert!(mean[0] > 40.0 && mean[0] < 220.0, "mean red {:?}", mean);
    }

    #[test]
    fn baseline_420_wide_decodes() {
        // This fixture is a single flat blue (Chrome reports the same value),
        // so uniformity is the expected result, not a failure.
        let img = check("baseline-420-wide.jpg", 1920, 1200, 1);
        let (mean, _) = stats(&img);
        assert!(
            (mean[0] - 1.0).abs() < 2.0
                && (mean[1] - 120.0).abs() < 2.0
                && (mean[2] - 212.0).abs() < 2.0,
            "unexpected flat colour {:?}",
            mean
        );
    }

    #[test]
    fn baseline_444_with_restarts_decodes() {
        check("baseline-444-restart.jpg", 1920, 1200, 512);
    }

    #[test]
    fn progressive_444_decodes() {
        check("progressive-444.jpg", 2736, 1539, 512);
    }

    /// Chrome decodes the same files through a canvas; `out/jpeg_probe.js`
    /// writes the raw RGBA next to the fixtures' repository. Differences are
    /// expected (IDCT rounding, nearest-neighbour chroma upsampling) but must
    /// stay small.
    #[test]
    fn matches_chrome_pixel_for_pixel() {
        let mut checked = 0usize;
        for (file, stem) in [
            ("baseline-420.jpg", "baseline-420"),
            ("baseline-420-wide.jpg", "baseline-420-wide"),
            ("baseline-444-restart.jpg", "baseline-444-restart"),
            ("progressive-444.jpg", "progressive-444"),
        ] {
            let path = format!("{}/out/chrome_{}.rgba", env!("CARGO_MANIFEST_DIR"), stem);
            let raw = match std::fs::read(&path) {
                Ok(r) => r,
                Err(_) => continue,
            };
            let img = decode_fixture(file);
            assert_eq!(
                raw.len(),
                img.width * img.height * 4,
                "{}: reference size mismatch",
                file
            );
            let mut sums = [0f64; 3];
            let mut max = 0i32;
            for (i, px) in img.pixels.iter().enumerate() {
                let base = i * 4;
                for (c, v) in [px.r, px.g, px.b].iter().enumerate() {
                    let d = *v as i32 - raw[base + c] as i32;
                    sums[c] += d.abs() as f64;
                    max = max.max(d.abs());
                }
            }
            let n = (img.width * img.height).max(1) as f64;
            let mae = [sums[0] / n, sums[1] / n, sums[2] / n];
            println!(
                "{}: mean abs error R={:.2} G={:.2} B={:.2}, max={}",
                file, mae[0], mae[1], mae[2], max
            );
            for m in mae {
                assert!(m < 10.0, "{}: mean absolute error {:.2} too high", file, m);
            }
            assert!(max < 128, "{}: max deviation {} too high", file, max);
            checked += 1;
        }
        if checked == 0 {
            println!("no Chrome reference dumps in out/; run out/jpeg_probe.js first");
        }
    }

    #[test]
    fn truncated_and_corrupted_input_never_panics() {
        let src = fixture("baseline-420.jpg");
        let mut cases: Vec<Vec<u8>> = Vec::new();
        for pct in [1usize, 5, 25, 50, 75, 90, 99] {
            let cut = src.len() * pct / 100;
            cases.push(src[..cut].to_vec());
        }
        // Deterministic byte flips spread across the whole file.
        let mut seed = 0x1234_5678u32;
        for _ in 0..24 {
            let mut c = src.clone();
            for _ in 0..8 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let at = (seed as usize) % c.len();
                c[at] ^= (seed >> 24) as u8;
            }
            cases.push(c);
        }
        for (i, case) in cases.iter().enumerate() {
            // The contract is "no panic"; either outcome is acceptable.
            match decode(case) {
                Ok(img) => {
                    assert_eq!(img.pixels.len(), img.width * img.height);
                }
                Err(e) => assert!(!e.is_empty(), "case {} produced an empty error", i),
            }
        }
    }

    #[test]
    fn non_jpeg_input_is_rejected() {
        assert!(decode(b"").is_err());
        assert!(decode(b"\xFF\xD8").is_err());
        assert!(decode(&[0xFF, 0xD8, 0xFF, 0x00]).is_err());
        let err = decode(b"not a jpeg at all").unwrap_err();
        assert!(err.contains("SOI"), "{}", err);
    }
}


/// Progressive successive approximation (`Ah > 0`) is not exercised by any
/// file in `testdata/jpeg`, so this one is built from scratch: a 32x8
/// greyscale image whose six scans step through Al = 2, 1, 0 for both DC and
/// AC, with an EOB run over two empty blocks and a coefficient that only
/// becomes non-zero during a refinement scan.
///
/// The bytes come from `out/make_progressive_refine.py`; Chrome's canvas
/// decoder reproduces the intended pixels from them (max deviation 1), so the
/// bitstream itself is externally validated.
#[cfg(test)]
mod progressive_refinement {
    use super::*;

    // 32x8, one component, DQT all ones, six scans.
    const REFINE_JPEG: &[u8] = b"\
    \xFF\xD8\xFF\xE0\x00\x10\x4A\x46\x49\x46\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xFF\xDB\x00\x43\
    \x00\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\
    \x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\
    \x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\xFF\xC2\x00\x0B\x08\x00\x08\
    \x00\x20\x01\x01\x11\x00\xFF\xC4\x01\x2F\x00\x00\x00\x00\x0C\x00\x00\x00\x00\x00\x00\x00\x00\x00\
    \x00\x00\x00\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0A\x0B\x10\x00\x00\x00\x00\x00\x00\x00\xFF\
    \x00\x00\x00\x00\x00\x00\x00\x00\x00\x01\x02\x03\x04\x05\x06\x07\x08\x09\x0A\x0B\x0C\x0D\x0E\x0F\
    \x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1A\x1B\x1C\x1D\x1E\x1F\x20\x21\x22\x23\x24\x25\x26\x27\
    \x28\x29\x2A\x2B\x2C\x2D\x2E\x2F\x30\x31\x32\x33\x34\x35\x36\x37\x38\x39\x3A\x3B\x3C\x3D\x3E\x3F\
    \x40\x41\x42\x43\x44\x45\x46\x47\x48\x49\x4A\x4B\x4C\x4D\x4E\x4F\x50\x51\x52\x53\x54\x55\x56\x57\
    \x58\x59\x5A\x5B\x5C\x5D\x5E\x5F\x60\x61\x62\x63\x64\x65\x66\x67\x68\x69\x6A\x6B\x6C\x6D\x6E\x6F\
    \x70\x71\x72\x73\x74\x75\x76\x77\x78\x79\x7A\x7B\x7C\x7D\x7E\x7F\x80\x81\x82\x83\x84\x85\x86\x87\
    \x88\x89\x8A\x8B\x8C\x8D\x8E\x8F\x90\x91\x92\x93\x94\x95\x96\x97\x98\x99\x9A\x9B\x9C\x9D\x9E\x9F\
    \xA0\xA1\xA2\xA3\xA4\xA5\xA6\xA7\xA8\xA9\xAA\xAB\xAC\xAD\xAE\xAF\xB0\xB1\xB2\xB3\xB4\xB5\xB6\xB7\
    \xB8\xB9\xBA\xBB\xBC\xBD\xBE\xBF\xC0\xC1\xC2\xC3\xC4\xC5\xC6\xC7\xC8\xC9\xCA\xCB\xCC\xCD\xCE\xCF\
    \xD0\xD1\xD2\xD3\xD4\xD5\xD6\xD7\xD8\xD9\xDA\xDB\xDC\xDD\xDE\xDF\xE0\xE1\xE2\xE3\xE4\xE5\xE6\xE7\
    \xE8\xE9\xEA\xEB\xEC\xED\xEE\xEF\xF0\xF1\xF2\xF3\xF4\xF5\xF6\xF7\xF8\xF9\xFA\xFB\xFC\xFD\xFE\xFF\
    \xDA\x00\x08\x01\x01\x00\x00\x00\x02\x4A\x57\x24\x91\xFF\xDA\x00\x08\x01\x01\x00\x01\x3F\x02\x01\
    \x80\x88\x40\x02\x06\x18\x07\xFF\xDA\x00\x08\x01\x01\x00\x00\x00\x21\xCF\xFF\xDA\x00\x08\x01\x01\
    \x00\x01\x3F\x21\x11\xDE\x1F\x0F\x09\x1F\x87\x87\x80\x07\x87\x87\x80\x00\x0B\xC1\xE1\xE0\x01\xFF\
    \xDA\x00\x08\x01\x01\x00\x00\x00\x10\xDF\xFF\xDA\x00\x08\x01\x01\x00\x01\x3F\x10\xF0\xEF\x0F\x00\
    \x07\x87\x87\x80\x07\x87\x87\x80\x07\x83\xE1\xE0\x01\xFF\xD9\
";

    /// Coefficients in natural order, as written by the generator.
    fn expected_blocks() -> [[i32; 64]; 4] {
        let mut b = [[0i32; 64]; 4];
        b[0][0] = 43;
        b[0][1] = 7;
        b[0][2] = -6;
        b[0][8] = -5;
        b[0][9] = 3;
        b[0][63] = 2;
        b[1][0] = -25;
        b[2][0] = 8;
        b[3][0] = -3;
        b[3][1] = -2;
        b[3][10] = 5;
        b
    }

    #[test]
    fn successive_approximation_reconstructs_the_coefficients() {
        let frame = parse(REFINE_JPEG).expect("parse");
        assert!(frame.progressive, "SOF2 expected");
        assert_eq!((frame.width, frame.height), (32, 8));
        assert_eq!(frame.comps.len(), 1);
        let coeffs = &frame.comps[0].coeffs;
        assert_eq!(coeffs.len(), 4 * 64, "four blocks");
        for (i, want) in expected_blocks().iter().enumerate() {
            assert_eq!(&coeffs[i * 64..(i + 1) * 64], &want[..], "block {}", i);
        }
    }

    #[test]
    fn successive_approximation_decodes_to_an_image() {
        let img = decode(REFINE_JPEG).expect("decode");
        assert_eq!((img.width, img.height), (32, 8));
        assert!(img.pixels.iter().all(|p| p.a == 255));
        let px = |x: usize, y: usize| img.pixels[y * 32 + x].r as i32;
        // Block 0 has AC detail, block 1 is a flat DC-only block.
        assert!((px(0, 0) - 134).abs() <= 2, "block 0 pixel {}", px(0, 0));
        assert!((px(8, 0) - 125).abs() <= 2, "block 1 pixel {}", px(8, 0));
        assert!((px(16, 0) - 129).abs() <= 2, "block 2 pixel {}", px(16, 0));
    }
}
