//! Colour reduction: every pixel gets one entry of a small palette. Plus a
//! single-colour black & white mode.

use crate::edges::{self, Pixel};
use crate::image::{Image, Rgba};
use crate::palette::{self, seen, ByColour, Seen};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Keep up to `colors` distinct colours.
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

/// Histogram key at reduced colour precision: the low `8 - bits` bits of every
/// channel are cleared, so colours that differ only in noise land in the same
/// bucket and become one region. `bits == 8` is the identity.
///
/// This only affects *region forming*. The bucket still averages the real pixel
/// values, so the palette keeps full precision — reducing precision must not
/// wash out the output colour, only merge near-identical ones.
pub fn region_key(p: &Rgba, bits: u8) -> u32 {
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
pub fn region_precision(bits: u8, pixels: usize) -> u8 {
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

    if opts.mode == Mode::Bw {
        // Which pixels count as ink. `None` means "decide per pixel below".
        let adaptive = if opts.bw_adaptive {
            Some(adaptive_ink(&img.pixels, &visible, img.width, img.height, opts))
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
        for (i, p) in img.pixels.iter().enumerate() {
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
        for (i, p) in img.pixels.iter().enumerate() {
            if visible[i] && is_ink(i, p) {
                labels[i] = 0;
                any = true;
            }
        }
        let mut palette = if any { vec![fg] } else { Vec::new() };
        remove_speckles(&mut labels, img, &palette, opts.despeckle);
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

    let precision = region_precision(opts.color_precision, n);
    let kinds = edges::classify(img, opts.alpha_threshold);
    let mut palette: Vec<Rgba> = if opts.palette.is_empty() {
        let entries = palette::colours(img, &kinds, |p| region_key(p, precision));
        palette::choose(&entries, opts.colors.clamp(1, 256), opts.kmeans_iterations)
    } else {
        // A caller-supplied palette is authoritative: every pixel is snapped to
        // the nearest entry, and entries that end up with no pixels are dropped
        // by the area pass below. This is the only way to guarantee an exact
        // swatch in the output, which is what brand colours need.
        opts.palette.iter().copied().take(256).collect()
    };
    dedupe(&mut palette);
    if palette.is_empty() {
        return Quantized { palette, labels, width: img.width, height: img.height };
    }
    label(img, &kinds, &palette, precision, &mut labels);

    // Specks go before the colours are counted, so a stray colour cannot
    // survive as a tiny island.
    remove_speckles(&mut labels, img, &palette, opts.despeckle);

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

    // A translucent picture keeps its translucency: the palette colour itself
    // is opaque, so the alpha of the area is read back from the picture.
    // Without this a 50 % disc came out solid.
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

/// Further from every palette colour than this (squared), a pixel outside the
/// even areas does not get to pick among all of them, only among its
/// neighbours'. It is compression noise or the crossing of several edges.
const STRAY: f32 = 0.06 * 0.06;

/// Give every visible pixel its palette entry.
fn label(img: &Image, kinds: &[Pixel], palette: &[Rgba], precision: u8, labels: &mut [i32]) {
    let (w, h) = (img.width, img.height);
    let colours: Vec<Seen> = palette.iter().map(|c| seen(*c)).collect();
    let mut open = vec![false; w * h];
    // With this many shades the steps of an edge are colours of the palette
    // too, and a fine line keeps its soft sides.
    let shaded = palette.len() > 32;
    let band = h.div_ceil(crate::parallel::threads()).max(1) * w;
    // The lookup is kept per group of nearly equal colours, so a photo cannot
    // grow a cache of millions of entries.
    std::thread::scope(|scope| {
        for (i, (labels, open)) in labels.chunks_mut(band).zip(open.chunks_mut(band)).enumerate() {
            let colours = &colours;
            scope.spawn(move || {
                let mut known: ByColour<(i32, bool)> = ByColour::default();
                for (k, (label, open)) in labels.iter_mut().zip(open).enumerate() {
                    let kind = kinds[i * band + k];
                    if !(kind.has_colour() || shaded && matches!(kind, Pixel::Soft(_))) {
                        continue;
                    }
                    let p = &img.pixels[i * band + k];
                    let (near, stray) = *known.entry(region_key(p, precision)).or_insert_with(|| {
                        let (near, far) = palette::closest(&seen(*p), colours);
                        (near as i32, far > STRAY)
                    });
                    *label = near;
                    *open = !shaded && stray && kind == Pixel::Busy;
                }
            });
        }
    });
    if shaded {
        let kinds: Vec<Pixel> =
            kinds.iter().map(|k| if matches!(k, Pixel::Soft(_)) { Pixel::Busy } else { *k }).collect();
        edges::assign(labels, &kinds, open, img, palette);
    } else {
        edges::fine_lines(labels, &mut open, kinds, img, palette);
        edges::assign(labels, kinds, open, img, palette);
    }
    // Nothing around it to go by: the closest colour of all.
    for (i, l) in labels.iter_mut().enumerate() {
        if *l < 0 && matches!(kinds[i], Pixel::Soft(_) | Pixel::Rim(true) | Pixel::Busy) {
            *l = palette::closest(&seen(img.pixels[i]), &colours).0 as i32;
        }
    }
}

/// The default for [`Options::despeckle`].
const SPECKLE_MAX_AREA: usize = 2;

/// Dissolve areas of at most `max_area` pixels into what surrounds them. Each
/// pixel takes the neighbouring colour that is closest to its own, so a thin
/// step of a ramp goes to the steps beside it and not to whatever is largest.
fn remove_speckles(labels: &mut [i32], img: &Image, palette: &[Rgba], max_area: usize) {
    let (w, h) = (img.width, img.height);
    if max_area == 0 {
        return;
    }
    if let Some(open) = edges::small_areas(labels, w, h, |l, size, _, _| l >= 0 && size <= max_area) {
        let colours: Vec<Seen> = palette.iter().map(|c| seen(*c)).collect();
        edges::grow(labels, open, (w, h), 1, &colours, |i| seen(img.pixels[i]));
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

/// Is this edge area a frame around the picture rather than a background?
///
/// A black outline or a border frame reaches the image edge exactly like a
/// background does, so the rule "everything at the edge goes" used to delete
/// it. But a frame only covers a small part of its own bounding box - it
/// surrounds the picture - while a background field fills its box. Both
/// background rules use this test, so a frame survives them.
///
/// A frame is also about equally wide all around. The field around a round
/// badge surrounds it too, but it is thin at the sides and deep in the corners:
/// `deepest` is how far its farthest pixel is from the image edge.
///
/// `bw` and `bh` are the size of the area's bounding box in pixels.
pub fn frame_like(area: usize, bw: usize, bh: usize, w: usize, h: usize, deepest: usize) -> bool {
    let box_area = bw.saturating_mul(bh);
    let image = w.saturating_mul(h);
    if box_area == 0 || image == 0 {
        return false;
    }
    // A frame spans a large part of the picture yet covers less than half of
    // the box it spans.
    let even = deepest as f64 <= 1.5 * area as f64 / (2 * (bw + bh)) as f64 + 2.0;
    box_area.saturating_mul(4) >= image && area.saturating_mul(2) < box_area && even
}

/// How far a pixel is from the image edge, counting the edge row as 1.
pub fn depth(x: usize, y: usize, w: usize, h: usize) -> usize {
    x.min(y).min(w - 1 - x).min(h - 1 - y) + 1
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
        let deepest = area.iter().map(|&i| depth(i % w, i / w, w, h)).max().unwrap_or(0);
        if x0 != usize::MAX && frame_like(area.len(), x1 - x0 + 1, y1 - y0 + 1, w, h, deepest) {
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

    const FIELD: [Rgba; 2] = [Rgba::new(250, 250, 250, 255), Rgba::new(200, 30, 30, 255)];

    fn drawn(labels: &[i32], w: usize) -> Image {
        let pixels = labels.iter().map(|&l| FIELD[l.max(0) as usize]).collect();
        Image { width: w, height: labels.len() / w, pixels }
    }

    #[test]
    fn an_island_goes_when_the_limit_covers_it() {
        let (w, h) = (12usize, 12usize);
        let mut labels = vec![0i32; w * h];
        for i in [5, 6, 17, 18] {
            labels[4 * w + i] = 1;
        }
        let img = drawn(&labels, w);
        let mut kept = labels.clone();
        remove_speckles(&mut kept, &img, &FIELD, 3);
        assert_eq!(kept, labels, "four pixels survive a limit of three");
        remove_speckles(&mut labels, &img, &FIELD, 4);
        assert!(labels.iter().all(|&l| l == 0), "they take the colour around them");
    }

    #[test]
    fn a_one_pixel_line_is_no_speck_even_on_the_diagonal() {
        let w = 9;
        let mut labels = vec![0i32; w * w];
        for x in 0..w {
            labels[x * w + x] = 1;
        }
        let img = drawn(&labels, w);
        let before = labels.clone();
        remove_speckles(&mut labels, &img, &FIELD, 6);
        assert_eq!(labels, before);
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
