//! Colour reduction: exact palettes, median cut, k-means refinement and a
//! single-colour black & white mode.

use std::collections::HashMap;

use crate::image::{Image, Rgba};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Keep up to `colors` distinct colours (median cut + k-means).
    Color,
    /// Threshold to a single ink colour (classic "black & white" tracing).
    Bw,
}

pub struct Options {
    pub mode: Mode,
    pub colors: usize,
    pub alpha_threshold: u8,
    pub bw_threshold: f64,
    pub fg: Option<Rgba>,
    pub kmeans_iterations: u32,
    /// Significant bits per RGB channel used to *form* regions (1..=8, 8 = off).
    /// Clearing the low bits before the histogram merges colours that differ
    /// only in noise, which is what decides how many gradient layers survive.
    /// Pixel values themselves are still averaged at full precision.
    pub color_precision: u8,
    /// Fixed palette to snap to. Empty means "derive one from the image".
    /// Takes priority over `colors`, like vtracer's `--palette`.
    pub palette: Vec<Rgba>,
    /// Largest connected colour island (in pixels) that is absorbed into its
    /// most frequent neighbour before tracing. The default is the historic
    /// speckle filter; a larger value also removes the slivers that appear
    /// between two areas or along a curve, which are what make an automatic
    /// result look unprofessional. `0` keeps every island.
    pub despeckle: usize,
    /// Binary mode: Bradley–Roth adaptive thresholding instead of one cutoff.
    /// Rescues uneven scans and phone photos of paper, where a single global
    /// cutoff turns one corner solid black and the opposite corner white.
    pub bw_adaptive: bool,
    /// Adaptive window side in pixels; 0 = auto (1/8 of the shorter side).
    pub bw_adaptive_window: u32,
    /// Adaptive sensitivity: percent below the local mean.
    pub bw_adaptive_t: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: Mode::Color,
            colors: 16,
            alpha_threshold: 8,
            bw_threshold: 128.0,
            fg: None,
            kmeans_iterations: 4,
            color_precision: 8,
            palette: Vec::new(),
            despeckle: SPECKLE_MAX_AREA,
            bw_adaptive: false,
            bw_adaptive_window: 0,
            bw_adaptive_t: 15.0,
        }
    }
}

pub struct Quantized {
    /// Flat opaque colours, ordered by descending area.
    pub palette: Vec<Rgba>,
    /// Per-pixel palette index, `-1` meaning "background / transparent".
    pub labels: Vec<i32>,
    pub width: usize,
    pub height: usize,
}

struct Entry {
    r: u8,
    g: u8,
    b: u8,
    count: u64,
}

struct VBox {
    idx: Vec<usize>,
    rmin: u8,
    rmax: u8,
    gmin: u8,
    gmax: u8,
    bmin: u8,
    bmax: u8,
    count: u64,
}

/// Histogram key at reduced colour precision: the low `8 - bits` bits of every
/// channel are cleared, so colours that differ only in noise land in the same
/// bucket and become one region. `bits == 8` is the identity.
///
/// This only affects *region forming*. The bucket still averages the real pixel
/// values, so the palette keeps full precision — reducing precision must not
/// wash out the output colour, only merge near-identical ones.
fn region_key(p: &Rgba, bits: u8) -> u32 {
    let shift = 8 - bits.clamp(1, 8) as u32;
    let q = |c: u8| ((c as u32) >> shift) << shift;
    (q(p.r) << 16) | (q(p.g) << 8) | q(p.b)
}

/// Bits per channel for the histogram and the palette lookup.
///
/// A 24 MP photo has millions of distinct colours. A bucket for each of them
/// costs seconds and hundreds of megabytes before sixteen colours are chosen,
/// and the extra resolution changes nothing: the bucket still averages real
/// pixel values, so the palette keeps full precision. Only very large pictures
/// are coarsened, and only down to five bits.
fn region_precision(bits: u8, pixels: usize) -> u8 {
    let need = match pixels {
        n if n > 16_000_000 => 5,
        n if n > 4_000_000 => 6,
        n if n > 1_000_000 => 7,
        _ => 8,
    };
    bits.min(need)
}

/// Bradley–Roth adaptive thresholding.
///
/// A single global cutoff fails on any scan with uneven lighting: one side of
/// the page is darker, so one corner saturates to solid ink while the opposite
/// corner loses its lines entirely. Bradley–Roth compares each pixel with the
/// mean of its own neighbourhood instead, which cancels the lighting gradient.
///
/// `t` is how far below that local mean a pixel must sit to count as ink, in
/// percent. The window defaults to 1/8 of the shorter side.
fn adaptive_ink(pix: &[Rgba], visible: &[bool], w: usize, h: usize, opts: &Options) -> Vec<bool> {
    let mut ink = vec![false; w * h];
    if w == 0 || h == 0 {
        return ink;
    }
    let side = if opts.bw_adaptive_window > 0 {
        opts.bw_adaptive_window as usize
    } else {
        (w.min(h) / 8).max(1)
    };
    let half = side / 2;

    // Summed-area table of luma; transparent pixels are treated as paper so a
    // hole in the image cannot drag the local mean down.
    let stride = w + 1;
    let mut integral = vec![0f64; stride * (h + 1)];
    for y in 0..h {
        let mut row = 0.0f64;
        for x in 0..w {
            let i = y * w + x;
            row += if visible[i] { pix[i].luma() } else { 255.0 };
            integral[(y + 1) * stride + (x + 1)] = integral[y * stride + (x + 1)] + row;
        }
    }

    let factor = 1.0 - opts.bw_adaptive_t / 100.0;
    for y in 0..h {
        let y0 = y.saturating_sub(half);
        let y1 = (y + half + 1).min(h);
        for x in 0..w {
            let i = y * w + x;
            if !visible[i] {
                continue;
            }
            let x0 = x.saturating_sub(half);
            let x1 = (x + half + 1).min(w);
            let area = ((x1 - x0) * (y1 - y0)) as f64;
            let sum = integral[y1 * stride + x1] - integral[y0 * stride + x1]
                - integral[y1 * stride + x0]
                + integral[y0 * stride + x0];
            ink[i] = pix[i].luma() <= (sum / area) * factor;
        }
    }
    ink
}

pub fn quantize(img: &Image, opts: &Options) -> Quantized {
    let n = img.width * img.height;
    let mut labels = vec![-1i32; n];
    let visible: Vec<bool> = img.pixels.iter().map(|p| p.a >= opts.alpha_threshold).collect();

    // Composite semi-transparent edge pixels (alpha in `(threshold, 255)`) onto
    // the opaque neighbourhood before colour reduction.  A renderer leaves a
    // 1-2 px soft edge at every alpha boundary; without this, that band is
    // hard-quantised into a spurious third colour and shows up as a fringe.
    // Blending it onto the opaque neighbours lets it resolve to whichever side
    // it mostly covers, so the soft edge collapses into the region instead of
    // becoming a speckled seam.  See docs/CONVERTER-ISSUES.md §5.  Fully
    // opaque (255) and already-transparent pixels are left untouched, so images
    // without a soft alpha edge pay nothing but a cheap scan.
    let has_semi = img
        .pixels
        .iter()
        .any(|p| p.a > opts.alpha_threshold as u8 && p.a < 255);
    let mut pix = img.pixels.clone();
    if has_semi {
        composite_semitransparent(&mut pix, img.width, img.height, opts.alpha_threshold);
    }

    if opts.mode == Mode::Bw {
        // Which pixels count as ink. `None` means "decide per pixel below".
        let adaptive = if opts.bw_adaptive {
            Some(adaptive_ink(&pix, &visible, img.width, img.height, opts))
        } else {
            None
        };
        let is_ink = |i: usize, p: &Rgba| -> bool {
            match &adaptive {
                Some(map) => map[i],
                None => p.luma() < opts.bw_threshold,
            }
        };

        let mut sum = [0u64; 3];
        let mut count = 0u64;
        for (i, p) in pix.iter().enumerate() {
            if !visible[i] || !is_ink(i, p) {
                continue;
            }
            sum[0] += p.r as u64;
            sum[1] += p.g as u64;
            sum[2] += p.b as u64;
            count += 1;
        }
        let fg = opts.fg.unwrap_or_else(|| {
            if count == 0 {
                Rgba::new(0, 0, 0, 255)
            } else {
                Rgba::new(
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    255,
                )
            }
        });
        let mut any = false;
        for (i, p) in pix.iter().enumerate() {
            if visible[i] && is_ink(i, p) {
                labels[i] = 0;
                any = true;
            }
        }
        let mut palette = if any { vec![fg] } else { Vec::new() };
        remove_speckles(&mut labels, img.width, img.height, opts.despeckle);
        if let Some(alphas) = median_alphas(img, &labels, palette.len()) {
            palette[0].a = alphas[0];
        }
        return Quantized {
            palette,
            labels,
            width: img.width,
            height: img.height,
        };
    }

    // --- histogram over unique visible RGB values -------------------------
    let precision = region_precision(opts.color_precision, n);
    let mut hist: HashMap<u32, (u64, u64, u64, u64)> = HashMap::new();
    for (i, p) in pix.iter().enumerate() {
        if !visible[i] {
            continue;
        }
        let e = hist.entry(region_key(p, precision)).or_insert((0, 0, 0, 0));
        e.0 += 1;
        e.1 += p.r as u64;
        e.2 += p.g as u64;
        e.3 += p.b as u64;
    }

    let mut entries: Vec<Entry> = hist
        .into_iter()
        .map(|(_, (c, r, g, b))| Entry {
            r: (r / c) as u8,
            g: (g / c) as u8,
            b: (b / c) as u8,
            count: c,
        })
        .collect();
    // Sort by frequency, breaking ties on the RGB value itself.  The
    // histogram above is a HashMap, whose iteration order is seeded randomly
    // per process; without a total order here, images with many equally
    // frequent colours (e.g. smooth gradients) would produce a different
    // palette on every run.
    entries.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then(a.r.cmp(&b.r))
            .then(a.g.cmp(&b.g))
            .then(a.b.cmp(&b.b))
    });

    if entries.is_empty() {
        return Quantized {
            palette: Vec::new(),
            labels,
            width: img.width,
            height: img.height,
        };
    }

    let target = opts.colors.max(1).min(256);
    let mut palette: Vec<Rgba> = if !opts.palette.is_empty() {
        // A caller-supplied palette is authoritative: every pixel is snapped to
        // the nearest entry, and entries that end up with no pixels are dropped
        // by the area pass below. This is the only way to guarantee an exact
        // swatch in the output, which is what brand colours need.
        opts.palette.iter().copied().take(256).collect()
    } else if entries.len() <= target {
        entries
            .iter()
            .map(|e| Rgba::new(e.r, e.g, e.b, 255))
            .collect()
    } else {
        let boxes = median_cut(&entries, target);
        let mut pal: Vec<Rgba> = boxes.iter().map(|b| average_color(&entries, b)).collect();
        if opts.kmeans_iterations > 0 {
            refine(&entries, &mut pal, opts.kmeans_iterations);
        }
        pal
    };
    dedupe(&mut palette);

    // --- assign every pixel to its nearest palette colour -----------------
    //
    // The lookup is cached per region, not per exact colour, so a photo cannot
    // grow a cache of millions of entries. Rows are independent, so the pass
    // goes out to the cores.
    let threads = crate::parallel::threads().min(img.height).max(1);
    let band = (img.height + threads - 1) / threads;
    let row_len = img.width.max(1);
    std::thread::scope(|scope| {
        for (band_index, (lab_chunk, pix_chunk)) in labels
            .chunks_mut(band * row_len)
            .zip(pix.chunks(band * row_len))
            .enumerate()
        {
            let palette = &palette;
            let visible = &visible;
            scope.spawn(move || {
                let mut cache: HashMap<u32, i32> = HashMap::new();
                let base = band_index * band * row_len;
                for (k, p) in pix_chunk.iter().enumerate() {
                    if !visible[base + k] {
                        continue;
                    }
                    let key = region_key(p, precision);
                    let label = match cache.get(&key) {
                        Some(&l) => l,
                        None => {
                            let mut best = 0i32;
                            let mut best_d = f64::MAX;
                            for (k, c) in palette.iter().enumerate() {
                                let d = p.dist2(*c);
                                if d < best_d {
                                    best_d = d;
                                    best = k as i32;
                                }
                            }
                            cache.insert(key, best);
                            best
                        }
                    };
                    lab_chunk[k] = label;
                }
            });
        }
    });

    // Remove isolated 1-px specks (salt-and-pepper noise) from the label map.
    // A speck is a pixel whose every 8-neighbour shares the *same* other label
    // (including the background label `-1`); such a pixel is flipped to that
    // label.  A genuine 1-px line survives because its along-line neighbours
    // carry its own label.  See docs/CONVERTER-ISSUES.md §7.
    despeckle_labels(&mut labels, img.width, img.height);

    // --- order layers by descending area so large shapes paint first ------
    let mut counts = vec![0u64; palette.len()];
    for &l in labels.iter() {
        if l >= 0 {
            counts[l as usize] += 1;
        }
    }
    let mut order: Vec<usize> = (0..palette.len()).filter(|&i| counts[i] > 0).collect();
    order.sort_by(|&a, &b| counts[b].cmp(&counts[a]).then(a.cmp(&b)));

    let mut remap = vec![0i32; palette.len()];
    for (new_idx, &old) in order.iter().enumerate() {
        remap[old] = new_idx as i32;
    }
    let mut new_palette: Vec<Rgba> = order.iter().map(|&o| palette[o]).collect();
    for l in labels.iter_mut() {
        if *l >= 0 {
            *l = remap[*l as usize];
        }
    }

    // Drop noise specks before tracing so a stray colour cannot survive as a
    // tiny inland island (see `remove_speckles`).
    remove_speckles(&mut labels, img.width, img.height, opts.despeckle);

    // A translucent picture keeps its translucency: the palette colour itself
    // is opaque (the semi-transparent edges were composited onto their
    // neighbours before reduction), so the alpha of the area is read back from
    // the picture. Without this a 50 % disc came out solid.
    if let Some(alphas) = median_alphas(img, &labels, new_palette.len()) {
        for (colour, a) in new_palette.iter_mut().zip(alphas) {
            colour.a = a;
        }
    }

    Quantized {
        palette: new_palette,
        labels,
        width: img.width,
        height: img.height,
    }
}

/// Largest connected component (4-connectivity) of a label that is still
/// removed as speckle. Mirrors VTracer's `filter_speckle`: an island of at most
/// this many pixels is noise, not a shape, so it is merged into its surroundings
/// before tracing. Set to 0 to disable.
///
/// Solid shapes are a single large component, so nothing they contain is ever
/// removed — only genuine specks (isolated or perimeter-2 pixels) go. The smooth
/// baselines (`disc`, `rings`, `rounded`) therefore keep a byte-identical mask.
const SPECKLE_MAX_AREA: usize = 2;

/// Remove small connected components from the label map.
///
/// Every 4-connected component of a foreground label (`>= 0`) whose pixel count
/// is `<= max_area` is reassigned to the most frequent neighbouring label (or to
/// background `-1` when the neighbours are background). This is a deterministic
/// BFS over a fixed neighbour order, so it does not affect reproducibility.
///
/// Runs *before* tracing, which complements `min_area`: `min_area` only drops
/// rings below a threshold, but a stray colour whose nearest palette entry
/// differs from its surroundings can form a small ring that clears `min_area`
/// and survives as a real inland island. Cleaning the label map first kills
/// those.
fn remove_speckles(labels: &mut [i32], w: usize, h: usize, max_area: usize) {
    if max_area == 0 || w == 0 || h == 0 {
        return;
    }
    let n = w * h;
    let mut visited = vec![false; n];
    let mut stack: Vec<usize> = Vec::with_capacity(64);
    let mut comp: Vec<usize> = Vec::with_capacity(max_area + 1);
    const NEIGH: [(i64, i64); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

    for start in 0..n {
        if visited[start] || labels[start] < 0 {
            continue;
        }
        let label = labels[start];
        comp.clear();
        stack.clear();
        stack.push(start);
        visited[start] = true;
        while let Some(p) = stack.pop() {
            comp.push(p);
            let x = (p % w) as i64;
            let y = (p / w) as i64;
            for &(dx, dy) in NEIGH.iter() {
                let (nx, ny) = (x + dx, y + dy);
                if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                    continue;
                }
                let ni = ny as usize * w + nx as usize;
                if visited[ni] || labels[ni] != label {
                    continue;
                }
                visited[ni] = true;
                stack.push(ni);
            }
        }
        if comp.len() <= max_area {
            // Adopt the most frequent neighbouring label (background counts).
            let mut nbrs: Vec<i32> = Vec::with_capacity(comp.len() * 4);
            for &p in comp.iter() {
                let x = (p % w) as i64;
                let y = (p / w) as i64;
                for &(dx, dy) in NEIGH.iter() {
                    let (nx, ny) = (x + dx, y + dy);
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let nl = labels[ny as usize * w + nx as usize];
                    if nl != label {
                        nbrs.push(nl);
                    }
                }
            }
            let mut best = -1i32;
            let mut best_c = 0usize;
            if !nbrs.is_empty() {
                nbrs.sort_unstable();
                let mut cur = nbrs[0];
                let mut cur_c = 0usize;
                for &v in nbrs.iter() {
                    if v == cur {
                        cur_c += 1;
                    } else {
                        cur = v;
                        cur_c = 1;
                    }
                    if cur_c > best_c {
                        best_c = cur_c;
                        best = cur;
                    }
                }
            }
            for &p in comp.iter() {
                labels[p] = best;
            }
        }
    }
}

/// The most common alpha of the pixels that carry each palette colour, or
/// `None` when the picture is fully opaque.
///
/// The median, not the mean: a soft anti-aliased edge must not drag an opaque
/// area under 255, while an area that really is half transparent keeps its
/// value even when its rim is not.
fn median_alphas(img: &Image, labels: &[i32], colours: usize) -> Option<Vec<u8>> {
    if colours == 0 || img.pixels.iter().all(|p| p.a == 255) {
        return None;
    }
    let mut hist = vec![[0u32; 256]; colours];
    let mut totals = vec![0u32; colours];
    for (i, &l) in labels.iter().enumerate() {
        if l >= 0 && (l as usize) < colours {
            let a = img.pixels.get(i).map(|p| p.a).unwrap_or(255) as usize;
            hist[l as usize][a] += 1;
            totals[l as usize] += 1;
        }
    }
    let mut out = vec![255u8; colours];
    for c in 0..colours {
        if totals[c] == 0 {
            continue;
        }
        let half = totals[c] / 2;
        let mut seen = 0u32;
        for (a, count) in hist[c].iter().enumerate() {
            seen += count;
            if seen > half {
                out[c] = a as u8;
                break;
            }
        }
    }
    Some(out)
}

fn dedupe(palette: &mut Vec<Rgba>) {
    let mut seen: Vec<Rgba> = Vec::with_capacity(palette.len());
    for c in palette.iter() {
        if !seen.contains(c) {
            seen.push(*c);
        }
    }
    *palette = seen;
}

fn make_box(entries: &[Entry], idx: Vec<usize>) -> VBox {
    let (mut rmin, mut rmax) = (255u8, 0u8);
    let (mut gmin, mut gmax) = (255u8, 0u8);
    let (mut bmin, mut bmax) = (255u8, 0u8);
    let mut count = 0u64;
    for &i in &idx {
        let e = &entries[i];
        rmin = rmin.min(e.r);
        rmax = rmax.max(e.r);
        gmin = gmin.min(e.g);
        gmax = gmax.max(e.g);
        bmin = bmin.min(e.b);
        bmax = bmax.max(e.b);
        count += e.count;
    }
    VBox {
        idx,
        rmin,
        rmax,
        gmin,
        gmax,
        bmin,
        bmax,
        count,
    }
}

fn median_cut(entries: &[Entry], target: usize) -> Vec<VBox> {
    let mut boxes = vec![make_box(entries, (0..entries.len()).collect())];
    while boxes.len() < target {
        let mut best: Option<usize> = None;
        let mut best_score = 0u64;
        for (i, b) in boxes.iter().enumerate() {
            if b.idx.len() < 2 {
                continue;
            }
            let range = (b.rmax - b.rmin)
                .max(b.gmax - b.gmin)
                .max(b.bmax - b.bmin) as u64;
            let score = range * b.count.max(1);
            if score > best_score {
                best_score = score;
                best = Some(i);
            }
        }
        let bi = match best {
            Some(i) => i,
            None => break,
        };
        let b = boxes.swap_remove(bi);

        let rr = b.rmax - b.rmin;
        let gr = b.gmax - b.gmin;
        let br = b.bmax - b.bmin;
        let channel = if rr >= gr && rr >= br {
            0
        } else if gr >= br {
            1
        } else {
            2
        };

        let mut idx = b.idx.clone();
        idx.sort_by_key(|&i| match channel {
            0 => entries[i].r,
            1 => entries[i].g,
            _ => entries[i].b,
        });

        let half = b.count / 2;
        let mut acc = 0u64;
        let mut split = 0usize;
        for (k, &i) in idx.iter().enumerate() {
            acc += entries[i].count;
            if acc > half {
                split = k + 1;
                break;
            }
        }
        if split == 0 || split >= idx.len() {
            split = idx.len() / 2;
            if split == 0 {
                split = 1;
            }
        }

        let right = idx.split_off(split);
        boxes.push(make_box(entries, idx));
        boxes.push(make_box(entries, right));
    }
    boxes
}

fn average_color(entries: &[Entry], b: &VBox) -> Rgba {
    let (mut sr, mut sg, mut sb, mut c) = (0u64, 0u64, 0u64, 0u64);
    for &i in &b.idx {
        let e = &entries[i];
        sr += e.r as u64 * e.count;
        sg += e.g as u64 * e.count;
        sb += e.b as u64 * e.count;
        c += e.count;
    }
    if c == 0 {
        return Rgba::new(0, 0, 0, 255);
    }
    Rgba::new((sr / c) as u8, (sg / c) as u8, (sb / c) as u8, 255)
}

fn refine(entries: &[Entry], palette: &mut [Rgba], iterations: u32) {
    if palette.len() < 2 {
        return;
    }
    for _ in 0..iterations {
        let mut sums = vec![[0f64; 3]; palette.len()];
        let mut weights = vec![0f64; palette.len()];
        for e in entries {
            let px = Rgba::new(e.r, e.g, e.b, 255);
            let mut best = 0usize;
            let mut best_d = f64::MAX;
            for (k, c) in palette.iter().enumerate() {
                let d = px.dist2(*c);
                if d < best_d {
                    best_d = d;
                    best = k;
                }
            }
            let w = e.count as f64;
            sums[best][0] += e.r as f64 * w;
            sums[best][1] += e.g as f64 * w;
            sums[best][2] += e.b as f64 * w;
            weights[best] += w;
        }
        for k in 0..palette.len() {
            if weights[k] > 0.0 {
                palette[k] = Rgba::new(
                    (sums[k][0] / weights[k]).round().clamp(0.0, 255.0) as u8,
                    (sums[k][1] / weights[k]).round().clamp(0.0, 255.0) as u8,
                    (sums[k][2] / weights[k]).round().clamp(0.0, 255.0) as u8,
                    255,
                );
            }
        }
    }
}

/// Collapses the soft alpha edge of an image onto the opaque neighbourhood.
///
/// Every pixel with `threshold < a < 255` is blended (by its own coverage `a`)
/// over the average of its fully-opaque 4/8-neighbours and then made fully
/// opaque.  A pixel that has no opaque neighbour is left alone.  The result is
/// that a 1-2 px anti-aliased alpha boundary resolves to whichever side it
/// mostly covers instead of being quantised into a third colour.  Pixels that
/// are already fully opaque or already transparent are never touched, so images
/// without a soft edge are unchanged.
fn composite_semitransparent(pixels: &mut [Rgba], w: usize, h: usize, threshold: u8) {
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let p = pixels[i];
            if p.a <= threshold || p.a >= 255 {
                continue;
            }
            let mut r = 0u32;
            let mut g = 0u32;
            let mut b = 0u32;
            let mut n = 0u32;
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i64 + dx;
                    let ny = y as i64 + dy;
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let q = pixels[ny as usize * w + nx as usize];
                    if q.a >= 255 {
                        r += q.r as u32;
                        g += q.g as u32;
                        b += q.b as u32;
                        n += 1;
                    }
                }
            }
            if n == 0 {
                continue;
            }
            let ar = p.a as f64 / 255.0;
            let inv = 1.0 - ar;
            pixels[i] = Rgba::new(
                (p.r as f64 * ar + (r / n) as f64 * inv).round().clamp(0.0, 255.0) as u8,
                (p.g as f64 * ar + (g / n) as f64 * inv).round().clamp(0.0, 255.0) as u8,
                (p.b as f64 * ar + (b / n) as f64 * inv).round().clamp(0.0, 255.0) as u8,
                255,
            );
        }
    }
}

/// Removes isolated 1-px specks from a label map.
///
/// A pixel is a speck when *every* one of its 8-neighbours that exists carries
/// the *same* label and that label differs from the pixel's own.  Such a pixel
/// is snapped to the neighbour label (the background label `-1` counts as a
/// valid target).  A genuine 1-px line survives because at least one neighbour
/// along the line shares its own label, so the "all neighbours identical and
/// different" test fails.
fn despeckle_labels(labels: &mut [i32], w: usize, h: usize) {
    let src = labels.to_vec();
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let self_l = src[idx];
            let mut neighbour: Option<i32> = None;
            let mut isolated = true;
            'outer: for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i64 + dx;
                    let ny = y as i64 + dy;
                    if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                        continue;
                    }
                    let nl = src[ny as usize * w + nx as usize];
                    if nl == self_l {
                        isolated = false;
                        break 'outer;
                    }
                    match neighbour {
                        None => neighbour = Some(nl),
                        Some(v) => {
                            if v != nl {
                                isolated = false;
                                break 'outer;
                            }
                        }
                    }
                }
            }
            if isolated && neighbour.is_some() {
                labels[idx] = neighbour.unwrap();
            }
        }
    }
}

/// Is this edge area a frame around the picture rather than a background?
///
/// A black outline or a border frame reaches the image edge exactly like a
/// background does, so the rule "everything at the edge goes" used to delete
/// it. But a frame only covers a small part of its own bounding box - it
/// surrounds the picture - while a background field fills its box. Both
/// background rules use this test, so a frame survives them.
///
/// `bw` and `bh` are the size of the area's bounding box in pixels.
pub fn frame_like(area: usize, bw: usize, bh: usize, w: usize, h: usize) -> bool {
    let box_area = bw.saturating_mul(bh);
    let image = w.saturating_mul(h);
    if box_area == 0 || image == 0 {
        return false;
    }
    // A frame spans a large part of the picture yet covers less than half of
    // the box it spans.
    box_area.saturating_mul(4) >= image && area.saturating_mul(2) < box_area
}

/// Make every area that reaches the image edge transparent, and return how many
/// pixels changed.
///
/// This is the rule the editor's "Remove background" button uses: the field
/// around a subject touches the edge, the subject itself does not. It works on
/// the label map, so it keeps the white *inside* a logo (letters, inner frame)
/// and only drops the white around it. A pixel that is already transparent is
/// left alone, and so is any area that does not reach the edge.
pub fn clear_border_components(labels: &mut [i32], w: usize, h: usize) -> usize {
    if w == 0 || h == 0 || labels.len() < w * h {
        return 0;
    }
    let mut seen = vec![false; w * h];
    let mut stack: Vec<usize> = Vec::new();
    for x in 0..w {
        stack.push(x);
        stack.push((h - 1) * w + x);
    }
    for y in 0..h {
        stack.push(y * w);
        stack.push(y * w + w - 1);
    }
    let mut changed = 0;
    while let Some(start) = stack.pop() {
        if seen[start] {
            continue;
        }
        let label = labels[start];
        if label < 0 {
            seen[start] = true;
            continue;
        }
        // Flood the whole area of this label that is connected to the edge.
        let mut area: Vec<usize> = Vec::new();
        let mut todo = vec![start];
        seen[start] = true;
        while let Some(i) = todo.pop() {
            area.push(i);
            let (x, y) = (i % w, i / w);
            let push = |nx: usize, ny: usize, todo: &mut Vec<usize>, seen: &mut Vec<bool>| {
                let n = ny * w + nx;
                if !seen[n] && labels[n] == label {
                    seen[n] = true;
                    todo.push(n);
                }
            };
            if x > 0 {
                push(x - 1, y, &mut todo, &mut seen);
            }
            if x + 1 < w {
                push(x + 1, y, &mut todo, &mut seen);
            }
            if y > 0 {
                push(x, y - 1, &mut todo, &mut seen);
            }
            if y + 1 < h {
                push(x, y + 1, &mut todo, &mut seen);
            }
        }
        // A frame around the picture touches the edge too, but it is part of
        // the drawing, not the background.
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for &i in &area {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x);
            y1 = y1.max(y);
        }
        if x0 != usize::MAX && frame_like(area.len(), x1 - x0 + 1, y1 - y0 + 1, w, h) {
            continue;
        }
        for i in area {
            labels[i] = -1;
            changed += 1;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Image;

    fn opts() -> Options {
        Options {
            mode: Mode::Color,
            colors: 4,
            alpha_threshold: 8,
            bw_threshold: 128.0,
            fg: None,
            kmeans_iterations: 0,
            ..Options::default()
        }
    }

    /// A half-transparent area must not come back opaque: the palette colour
    /// carries the alpha of the pixels it covers.
    #[test]
    fn a_translucent_area_keeps_its_alpha() {
        let (w, h) = (20usize, 20usize);
        let mut img = Image::blank(w, h);
        for y in 5..15 {
            for x in 5..15 {
                img.pixels[y * w + x] = Rgba::new(200, 30, 30, 128);
            }
        }
        let q = quantize(&img, &opts());
        assert_eq!(q.palette.len(), 1, "one colour: {:?}", q.palette);
        assert_eq!(q.palette[0].a, 128, "the alpha survives: {:?}", q.palette);
    }

    /// Soft anti-aliased edges must not drag an opaque area below 255.
    #[test]
    fn an_opaque_area_with_a_soft_rim_stays_opaque() {
        let (w, h) = (20usize, 20usize);
        let mut img = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                let edge = x == 0 || y == 0 || x == w - 1 || y == h - 1;
                img.pixels[y * w + x] = Rgba::new(200, 30, 30, if edge { 60 } else { 255 });
            }
        }
        let q = quantize(&img, &opts());
        assert!(
            q.palette.iter().all(|c| c.a == 255),
            "the rim is a few pixels, the area is the picture: {:?}",
            q.palette
        );
    }

    fn solid(w: usize, h: usize, c: Rgba) -> Image {
        let mut img = Image::blank(w, h);
        for p in img.pixels.iter_mut() {
            *p = c;
        }
        img
    }

    /// A black outline or a border frame touches the edge, but it is part of
    /// the drawing. It has to survive, or the export loses its outline.
    #[test]
    fn a_frame_around_the_picture_stays() {
        let (w, h) = (9usize, 7usize);
        let mut labels = vec![0i32; w * h];
        for x in 0..w {
            labels[x] = 1;
            labels[(h - 1) * w + x] = 1;
        }
        for y in 0..h {
            labels[y * w] = 1;
            labels[y * w + w - 1] = 1;
        }
        for y in 2..5 {
            for x in 2..7 {
                labels[y * w + x] = 2;
            }
        }
        let changed = clear_border_components(&mut labels, w, h);
        assert_eq!(changed, 0, "the frame is the only area at the edge");
        assert_eq!(labels[0], 1, "the frame is still there");
        assert_eq!(labels[3 * w + 4], 2, "the inside is untouched");
    }

    #[test]
    fn the_border_area_goes_and_the_inside_stays() {
        // 7x5: a white field (0) with a black frame (1) and a white hole (0)
        // inside it. Only the field touches the edge.
        let (w, h) = (7usize, 5usize);
        let mut labels = vec![0i32; w * h];
        for y in 1..4 {
            for x in 1..6 {
                labels[y * w + x] = 1;
            }
        }
        for y in 2..3 {
            for x in 2..5 {
                labels[y * w + x] = 0;
            }
        }
        let changed = clear_border_components(&mut labels, w, h);
        assert_eq!(changed, 7 * 5 - 5 * 3, "the field is 35 - 15 pixels");
        assert_eq!(labels[0], -1, "the corner is background");
        assert_eq!(labels[2 * w + 3], 0, "the white inside the frame stays");
        assert_eq!(labels[1 * w + 1], 1, "the frame stays");
        // A second pass finds nothing left to remove.
        assert_eq!(clear_border_components(&mut labels, w, h), 0);
    }

    #[test]
    fn despeckle_removes_isolated_specks() {
        // 5x5 field of label 0 (red) with a single green speck in the middle
        // and a single speck of background (-1) in a far corner.  The two specks
        // must not be neighbours of each other (that would make their own
        // neighbourhoods non-uniform and they would correctly survive).
        let w = 5;
        let h = 5;
        let mut labels = vec![0i32; w * h];
        labels[12] = 3; // isolated green speck at (2,2), all neighbours are 0
        labels[24] = -1; // isolated background speck at (4,4), all neighbours are 0
        despeckle_labels(&mut labels, w, h);
        assert_eq!(labels[12], 0, "green speck should be absorbed");
        assert_eq!(labels[24], 0, "background speck should be absorbed");
        assert!(labels.iter().all(|&l| l == 0));
    }

    #[test]
    fn a_sliver_goes_when_the_speckle_limit_covers_it() {
        // A 2x2 island of its own colour inside a solid field. This is the
        // microscopic area that forms between two regions or on a curve; the
        // old limit of 2 keeps it, the cleanup the MCP asks for removes it.
        let (w, h) = (12usize, 12usize);
        let mut labels = vec![0i32; w * h];
        for y in 5..7 {
            for x in 5..7 {
                labels[y * w + x] = 1;
            }
        }
        let mut untouched = labels.clone();
        remove_speckles(&mut untouched, w, h, 2);
        assert!(untouched.contains(&1), "a 4 px island survives a limit of 2");

        let mut cleaned = labels.clone();
        remove_speckles(&mut cleaned, w, h, 6);
        assert!(!cleaned.contains(&1), "a 4 px island is absorbed at a limit of 6");
        assert!(cleaned.iter().all(|&l| l == 0), "it takes the colour around it");
    }

    #[test]
    fn despeckle_keeps_a_one_pixel_line() {
        // A horizontal 1-px line of label 1 across a label-0 field.  Every line
        // pixel has a same-label neighbour along the line, so it must survive.
        let w = 7;
        let h = 3;
        let mut labels = vec![0i32; w * h];
        for x in 0..w {
            labels[1 * w + x] = 1;
        }
        despeckle_labels(&mut labels, w, h);
        for x in 0..w {
            assert_eq!(labels[1 * w + x], 1, "line pixel {x} must survive");
        }
    }

    #[test]
    fn despeckle_is_a_noop_on_clean_images() {
        // A solid field has no isolated pixel; despeckle must change nothing.
        let img = solid(20, 20, Rgba::new(10, 20, 30, 255));
        let q = quantize(&img, &opts());
        let before = q.labels.clone();
        let mut after = before.clone();
        despeckle_labels(&mut after, q.width, q.height);
        assert_eq!(before, after, "clean image must be untouched");
    }

    #[test]
    fn composite_snaps_semitransparent_edge_into_region() {
        // 3x3 red field with a 50%-alpha centre pixel.  Without compositing the
        // centre keeps its own colour and could become a separate region; with
        // compositing it resolves toward red and is labelled identically.
        let w = 3;
        let h = 3;
        let mut img = solid(w, h, Rgba::new(200, 30, 30, 255));
        img.pixels[4] = Rgba::new(0, 0, 0, 128); // grey, half transparent
        let q = quantize(&img, &opts());
        // All nine pixels should collapse to a single label (the red region);
        // the soft centre must not spawn its own colour.
        let first = q.labels[0];
        assert!(q.labels.iter().all(|&l| l == first), "soft edge must not create a separate region: {:?}", q.labels);
    }

    #[test]
    fn composite_is_a_noop_without_soft_alpha() {
        // Fully opaque and fully transparent pixels must be left byte-identical.
        let mut img = solid(8, 8, Rgba::new(200, 30, 30, 255));
        // a transparent hole (alpha 0) stays transparent
        for x in 2..5 {
            img.pixels[3 * 8 + x] = Rgba::new(0, 0, 0, 0);
        }
        let q = quantize(&img, &opts());
        // background hole pixels should remain unlabelled
        for x in 2..5 {
            assert_eq!(q.labels[3 * 8 + x], -1, "transparent pixel must stay background");
        }
    }

    #[test]
    fn quantize_is_deterministic() {
        // Regression for the HashMap iteration-order bug (README §7.4): two runs
        // on the same image must yield byte-identical labels.
        let mut img = Image::blank(64, 64);
        for (i, p) in img.pixels.iter_mut().enumerate() {
            let x = i % 64;
            let y = i / 64;
            // a smooth ramp so many colours tie on frequency
            *p = Rgba::new((x * 4) as u8, (y * 4) as u8, ((x + y) * 2) as u8, 255);
        }
        let a = quantize(&img, &opts());
        let b = quantize(&img, &opts());
        assert_eq!(a.labels, b.labels, "quantize must be deterministic");
        assert_eq!(a.palette, b.palette, "palette must be deterministic");
    }

    #[test]
    fn speckle_is_removed_by_quantize() {
        // End-to-end: a salt-and-pepper field must not produce extra palette
        // entries beyond the underlying solid colour.
        let w = 40;
        let h = 40;
        let mut img = solid(w, h, Rgba::new(50, 100, 150, 255));
        // sprinkle isolated specks of a different colour
        let speck = Rgba::new(240, 10, 10, 255);
        let mut n = 0;
        for &(x, y) in &[(5, 5), (20, 12), (33, 30), (10, 35), (37, 7)] {
            img.pixels[y * w + x] = speck;
            n += 1;
        }
        let q = quantize(&img, &opts());
        // The 5 specks are isolated -> despeckled away -> only one colour left.
        assert_eq!(
            q.palette.len(),
            1,
            "isolated specks must be removed, leaving a single palette entry (count={n})"
        );
    }

    // ------------------------------------------------------------------
    // vtracer parity: fixed palette, colour precision, adaptive threshold
    // ------------------------------------------------------------------

    #[test]
    fn fixed_palette_is_used_verbatim() {
        // A 4-colour image quantised against a 2-colour palette must snap every
        // pixel onto exactly those two colours — and must not invent a third.
        let w = 8;
        let h = 8;
        let mut img = Image::blank(w, h);
        let quads = [
            Rgba::new(230, 20, 20, 255),  // clearly red
            Rgba::new(20, 20, 230, 255),  // clearly blue
            Rgba::new(200, 40, 40, 255),  // still red
            Rgba::new(40, 40, 200, 255),  // still blue
        ];
        for (i, p) in img.pixels.iter_mut().enumerate() {
            let q = (i % w >= w / 2) as usize + 2 * ((i / w) >= h / 2) as usize;
            *p = quads[q];
        }
        let want = vec![Rgba::new(255, 0, 0, 255), Rgba::new(0, 0, 255, 255)];
        let mut o = opts();
        o.colors = 8; // deliberately larger than the palette: the palette wins
        o.palette = want.clone();
        let q = quantize(&img, &o);
        assert_eq!(q.palette, want, "the supplied palette must be kept as-is");
        for (i, &l) in q.labels.iter().enumerate() {
            assert!(
                l == 0 || l == 1,
                "pixel {i} got label {l}, outside the fixed palette"
            );
        }
        // red-ish pixels must land on red, blue-ish on blue
        assert_eq!(q.labels[0], 0, "top-left red must map to palette[0]");
        assert_eq!(q.labels[7], 1, "top-right blue must map to palette[1]");
        assert_eq!(q.labels[8], 0, "bottom-left red must map to palette[0]");
        assert_eq!(q.labels[15], 1, "bottom-right blue must map to palette[1]");
    }

    #[test]
    fn fixed_palette_overrides_color_count() {
        // --palette with 3 entries and --colors 16 must still produce 3 paths,
        // not 16.  This is the behaviour a brand palette depends on.
        let mut img = Image::blank(12, 12);
        for (i, p) in img.pixels.iter_mut().enumerate() {
            let x = i % 12;
            *p = if x < 4 {
                Rgba::new(250, 10, 10, 255)
            } else if x < 8 {
                Rgba::new(10, 250, 10, 255)
            } else {
                Rgba::new(10, 10, 250, 255)
            };
        }
        let mut o = opts();
        o.colors = 16;
        o.palette = vec![
            Rgba::new(255, 0, 0, 255),
            Rgba::new(0, 255, 0, 255),
            Rgba::new(0, 0, 255, 255),
        ];
        let q = quantize(&img, &o);
        assert_eq!(q.palette.len(), 3, "palette must not be padded to --colors");
    }

    #[test]
    fn region_key_buckets_only_the_low_bits() {
        // Two colours that differ below the requested precision must share a
        // bucket; two that differ above it must not.
        let a = Rgba::new(0x80, 0x80, 0x80, 255);
        let b = Rgba::new(0x83, 0x83, 0x83, 255); // +3, inside a 5-bit bucket
        let c = Rgba::new(0x9F, 0x80, 0x80, 255); // +31, outside it
        assert_eq!(
            region_key(&a, 5),
            region_key(&b, 5),
            "sub-precision difference must collapse"
        );
        assert_ne!(
            region_key(&a, 5),
            region_key(&c, 5),
            "super-precision difference must stay distinct"
        );
        // full precision keeps everything apart
        assert_ne!(region_key(&a, 8), region_key(&b, 8));
    }

    #[test]
    fn color_precision_merges_near_identical_regions() {
        // A ramp of colours that differ by 1 LSB per step: at 8 bits each step is
        // its own region; at 4 bits they collapse into a handful.
        let w = 64;
        let h = 8;
        let mut img = Image::blank(w, h);
        for (i, p) in img.pixels.iter_mut().enumerate() {
            let x = (i % w) as u8;
            *p = Rgba::new(100u8.saturating_add(x / 8), 100, 100, 255);
        }
        let mut fine = opts();
        fine.colors = 16;
        fine.color_precision = 8;
        let mut coarse = opts();
        coarse.colors = 16;
        coarse.color_precision = 3;
        let qf = quantize(&img, &fine);
        let qc = quantize(&img, &coarse);
        assert!(
            qc.palette.len() <= qf.palette.len(),
            "coarser precision must not produce more palette entries ({} vs {})",
            qc.palette.len(),
            qf.palette.len()
        );
    }

    /// Build the fixture from `tools/make_uneven.py`: a left-to-right lighting
    /// gradient (250 -> 100) with a black ring in the middle.
    fn uneven_lit() -> Image {
        let w = 320;
        let h = 320;
        let mut img = Image::blank(w, h);
        for y in 0..h {
            for x in 0..w {
                let v = 250.0 - (x as f64 / (w - 1) as f64) * 150.0;
                img.pixels[y * w + x] = Rgba::new(v as u8, v as u8, v as u8, 255);
            }
        }
        // ring: outer radius 70, thickness 14, centred at (160,160)
        let (cx, cy) = (160.0f64, 160.0f64);
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f64 - cx).powi(2) + (y as f64 - cy).powi(2)).sqrt();
                if (56.0..=70.0).contains(&d) {
                    img.pixels[y * w + x] = Rgba::new(20, 20, 20, 255);
                }
            }
        }
        img
    }

    #[test]
    fn adaptive_threshold_beats_a_global_cutoff_on_uneven_light() {
        // Global 128 floods the dark right-hand half of the background with ink.
        // Bradley–Roth compares each pixel with its own neighbourhood, so only
        // the ring survives.
        let img = uneven_lit();
        let w = img.width;
        let h = img.height;
        let visible = vec![true; w * h];

        let mut global = opts();
        global.mode = Mode::Bw;
        global.bw_threshold = 128.0;
        let mut adaptive = opts();
        adaptive.mode = Mode::Bw;
        adaptive.bw_adaptive = true;

        let ink_of = |o: &Options| -> Vec<bool> {
            let q = quantize(&img, o);
            q.labels.iter().map(|&l| l >= 0).collect()
        };
        let g = ink_of(&global);
        let a = ink_of(&adaptive);
        let _ = visible;

        let count = |m: &[bool]| m.iter().filter(|&&v| v).count();
        let (cg, ca) = (count(&g), count(&a));

        // The ring itself covers roughly pi*(70^2-56^2) ~ 5_540 px.
        let ring = std::f64::consts::PI * (70.0f64.powi(2) - 56.0f64.powi(2));
        assert!(
            (ca as f64 - ring).abs() < ring * 0.25,
            "adaptive ink ({ca}) should be near the ring area ({ring:.0})"
        );
        assert!(
            cg > ca * 2,
            "global threshold should flood the dark side: {cg} vs adaptive {ca}"
        );

        // and the global version must have marked the far-right column as ink
        let far_right = |m: &[bool]| (0..h).filter(|&y| m[y * w + (w - 1)]).count();
        assert_eq!(far_right(&g), h, "global cutoff floods the right edge");
        assert_eq!(far_right(&a), 0, "adaptive threshold leaves it as paper");
    }

    #[test]
    fn adaptive_is_off_by_default() {
        assert!(!Options::default().bw_adaptive);
        assert_eq!(Options::default().color_precision, 8);
        assert!(Options::default().palette.is_empty());
    }
}
