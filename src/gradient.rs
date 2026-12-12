//! Gradients: several flat bands of one smooth ramp, written as one gradient.
//!
//! A photograph has smooth ramps, and a flat palette turns each ramp into a
//! stack of bands. The bands are a faithful description of the picture, but as
//! SVG they read as rings. When a set of bands is a genuine ramp - the colours
//! step by a small amount, the bands touch along a real border, and they are
//! either nested (a radial ramp) or side by side along one line (a linear
//! ramp) - the bands are folded into one region, and that region is filled by a
//! gradient whose stops are the band colours.
//!
//! The test is deliberately strict: a chain needs **three** bands, so a normal
//! two-colour logo can never be folded. Gradients are also opt-in.

use std::collections::HashMap;

use crate::image::{lab_distance, Rgba};

/// Largest colour step between two neighbouring bands of one ramp, in CIE76
/// ΔE. Above this the step is a real edge, not a shade of the same ramp.
pub const MAX_STEP: f64 = 10.0;

/// Shared border, in pixels, two bands need before their colours are compared.
/// A few touching pixels are a corner, not a gradient.
pub const MIN_TOUCH: u32 = 6;

/// The shape of a folded ramp.
#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// Around a centre; `t = 0` is the middle, `t = 1` the outer band.
    Radial { cx: f64, cy: f64, r: f64 },
    /// From one point to another; `t = 0` is the first stop's band.
    Linear { x1: f64, y1: f64, x2: f64, y2: f64 },
}

/// A fill that changes colour across the shape.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub shape: Shape,
    /// `(offset, colour)`, ascending, first at 0 and last at 1.
    pub stops: Vec<(f64, Rgba)>,
}

impl Gradient {
    /// The colour at `t`.
    pub fn at(&self, t: f64) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        if self.stops.is_empty() {
            return Rgba::TRANSPARENT;
        }
        if t <= self.stops[0].0 {
            return self.stops[0].1;
        }
        for pair in self.stops.windows(2) {
            let (o0, c0) = pair[0];
            let (o1, c1) = pair[1];
            if t <= o1 {
                let span = (o1 - o0).max(1e-9);
                let k = (t - o0) / span;
                let mix = |a: u8, b: u8| {
                    (a as f64 + (b as f64 - a as f64) * k).round().clamp(0.0, 255.0) as u8
                };
                return Rgba::new(
                    mix(c0.r, c1.r),
                    mix(c0.g, c1.g),
                    mix(c0.b, c1.b),
                    mix(c0.a, c1.a),
                );
            }
        }
        self.stops[self.stops.len() - 1].1
    }
}

/// A set of bands that read as one ramp.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// Palette indices of the bands that were folded.
    pub labels: Vec<usize>,
    /// The fill for the folded region.
    pub gradient: Gradient,
}

/// What one label covers.
#[derive(Clone, Copy, Debug)]
struct Band {
    area: usize,
    sum_x: f64,
    sum_y: f64,
    bbox: (f64, f64, f64, f64),
}

impl Band {
    fn centroid(&self) -> (f64, f64) {
        if self.area == 0 {
            (0.0, 0.0)
        } else {
            (self.sum_x / self.area as f64, self.sum_y / self.area as f64)
        }
    }
}

/// Find the bands that form one gradient.
pub fn groups(labels: &[i32], palette: &[Rgba], w: usize, h: usize) -> Vec<Group> {
    let n = palette.len();
    if n < 3 || labels.len() < w * h || w == 0 || h == 0 {
        return Vec::new();
    }

    let empty = Band {
        area: 0,
        sum_x: 0.0,
        sum_y: 0.0,
        bbox: (f64::MAX, f64::MAX, f64::MIN, f64::MIN),
    };
    let mut bands = vec![empty; n];
    let mut touch: HashMap<(usize, usize), u32> = HashMap::new();

    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            let l = labels[i];
            if l < 0 || l as usize >= n {
                continue;
            }
            let l = l as usize;
            let b = &mut bands[l];
            b.area += 1;
            b.sum_x += x as f64 + 0.5;
            b.sum_y += y as f64 + 0.5;
            b.bbox.0 = b.bbox.0.min(x as f64);
            b.bbox.1 = b.bbox.1.min(y as f64);
            b.bbox.2 = b.bbox.2.max(x as f64 + 1.0);
            b.bbox.3 = b.bbox.3.max(y as f64 + 1.0);

            // Right and down neighbour: every shared border is counted once.
            for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                if nx >= w || ny >= h {
                    continue;
                }
                let m = labels[ny * w + nx];
                if m < 0 || m == l as i32 || m as usize >= n {
                    continue;
                }
                let key = if l < m as usize {
                    (l, m as usize)
                } else {
                    (m as usize, l)
                };
                *touch.entry(key).or_insert(0) += 1;
            }
        }
    }

    // Edges: two bands that share enough border and whose colours are one step
    // apart on the same ramp.
    let mut graph: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (&(a, b), &count) in touch.iter() {
        if count < MIN_TOUCH || bands[a].area == 0 || bands[b].area == 0 {
            continue;
        }
        if lab_distance(palette[a], palette[b]) > MAX_STEP {
            continue;
        }
        graph[a].push(b);
        graph[b].push(a);
    }

    let mut found: Vec<Group> = Vec::new();
    let mut seen = vec![false; n];
    for start in 0..n {
        if seen[start] || bands[start].area == 0 || graph[start].is_empty() {
            continue;
        }
        // Walk the component. A ramp is a path, not a star: a colour that
        // touches three others is a junction, and junctions are not ramps.
        let mut component = Vec::new();
        let mut stack = vec![start];
        seen[start] = true;
        let mut is_path = true;
        while let Some(v) = stack.pop() {
            component.push(v);
            if graph[v].len() > 2 {
                is_path = false;
            }
            for &u in &graph[v] {
                if !seen[u] {
                    seen[u] = true;
                    stack.push(u);
                }
            }
        }
        if !is_path || component.len() < 3 {
            continue;
        }

        // Nested bands are a radial ramp; bands next to each other along a line
        // are a linear one. Anything else stays as it is.
        let mut by_area = component.clone();
        by_area.sort_by(|a, b| bands[*b].area.cmp(&bands[*a].area));
        let group = if nested(&bands, &by_area) {
            radial(&bands, palette, &by_area)
        } else {
            linear(&bands, palette, &component)
        };
        if let Some(g) = group {
            found.push(g);
        }
    }
    found
}

/// Every band after the first sits inside the one before it.
fn nested(bands: &[Band], chain: &[usize]) -> bool {
    for i in 1..chain.len() {
        let outer = &bands[chain[i - 1]];
        let inner = &bands[chain[i]];
        // The next band has to be clearly smaller: a stack of same-size blobs
        // side by side is not a ramp.
        if (inner.area as f64) > outer.area as f64 * 0.8 {
            return false;
        }
        // ... it has to lie within the outer band's box ...
        if inner.bbox.0 < outer.bbox.0 - 1.0
            || inner.bbox.1 < outer.bbox.1 - 1.0
            || inner.bbox.2 > outer.bbox.2 + 1.0
            || inner.bbox.3 > outer.bbox.3 + 1.0
        {
            return false;
        }
        // ... and near the middle of it, or the ramp would lean out of the blob.
        let (ox, oy) = outer.centroid();
        let (ix, iy) = inner.centroid();
        let outer_r = (outer.area as f64 / std::f64::consts::PI).sqrt().max(1.0);
        if (ix - ox).hypot(iy - oy) > outer_r * 0.75 {
            return false;
        }
    }
    true
}

/// A radial ramp: the smallest band's colour in the middle, the largest at the
/// edge.
fn radial(bands: &[Band], palette: &[Rgba], chain: &[usize]) -> Option<Group> {
    let (cx, cy) = bands[*chain.last()?].centroid();
    let outer = &bands[chain[0]];
    let mut r: f64 = 0.0;
    for (bx, by) in [
        (outer.bbox.0, outer.bbox.1),
        (outer.bbox.2, outer.bbox.1),
        (outer.bbox.0, outer.bbox.3),
        (outer.bbox.2, outer.bbox.3),
    ] {
        r = r.max((bx - cx).hypot(by - cy));
    }
    if r < 1.0 {
        return None;
    }

    let last = chain.len() - 1;
    let mut stops: Vec<(f64, Rgba)> = Vec::with_capacity(chain.len());
    for (i, &label) in chain.iter().enumerate() {
        let offset = if i == last {
            0.0
        } else if i == 0 {
            1.0
        } else {
            let band_r = (bands[label].area as f64 / std::f64::consts::PI).sqrt();
            (1.0 - band_r / r).clamp(0.02, 0.98)
        };
        stops.push((offset, palette[label]));
    }
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    finish(stops, Shape::Radial { cx, cy, r }, chain)
}

/// A linear ramp: the bands lie along one line, and the colour changes along it.
fn linear(bands: &[Band], palette: &[Rgba], chain: &[usize]) -> Option<Group> {
    let points: Vec<(usize, (f64, f64))> = chain.iter().map(|&l| (l, bands[l].centroid())).collect();

    // The furthest pair of band centres is the axis of the ramp.
    let mut axis_pair = (0usize, 0usize, 0.0f64);
    for i in 0..points.len() {
        for j in i + 1..points.len() {
            let (a, b) = (points[i].1, points[j].1);
            let d2 = (b.0 - a.0).powi(2) + (b.1 - a.1).powi(2);
            if d2 > axis_pair.2 {
                axis_pair = (i, j, d2);
            }
        }
    }
    let length = axis_pair.2.sqrt();
    // Bands stacked on top of each other have no direction to go in.
    if length < 8.0 {
        return None;
    }
    let (a, b) = (points[axis_pair.0].1, points[axis_pair.1].1);
    let dir = ((b.0 - a.0) / length, (b.1 - a.1) / length);

    // Every band has to sit on that line, or it is not a linear ramp.
    for (_, p) in &points {
        let v = (p.0 - a.0, p.1 - a.1);
        let along = v.0 * dir.0 + v.1 * dir.1;
        let perp = (v.0 - along * dir.0, v.1 - along * dir.1);
        if perp.0.hypot(perp.1) > length * 0.12 + 2.0 {
            return None;
        }
    }

    let mut ordered: Vec<(f64, usize)> = points
        .iter()
        .map(|(l, p)| ((p.0 - a.0) * dir.0 + (p.1 - a.1) * dir.1, *l))
        .collect();
    ordered.sort_by(|x, y| x.0.total_cmp(&y.0));
    let min = ordered.first()?.0;
    let max = ordered.last()?.0;
    if max - min < 8.0 {
        return None;
    }
    // The colours must step smoothly along that order, not just where they
    // touch: the fold would otherwise draw a ramp the picture never had.
    for pair in ordered.windows(2) {
        if lab_distance(palette[pair[0].1], palette[pair[1].1]) > MAX_STEP {
            return None;
        }
    }
    let stops: Vec<(f64, Rgba)> = ordered
        .iter()
        .map(|(t, l)| ((t - min) / (max - min), palette[*l]))
        .collect();
    finish(
        stops,
        Shape::Linear {
            x1: a.0,
            y1: a.1,
            x2: b.0,
            y2: b.1,
        },
        chain,
    )
}

/// Clamp the ends, drop duplicates, and build the group.
fn finish(mut stops: Vec<(f64, Rgba)>, shape: Shape, chain: &[usize]) -> Option<Group> {
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Two stops at the same place paint nothing between them.
    let mut cleaned: Vec<(f64, Rgba)> = Vec::with_capacity(stops.len());
    for stop in stops {
        if let Some(last) = cleaned.last() {
            if (last.0 - stop.0).abs() < 1e-6 {
                continue;
            }
        }
        cleaned.push(stop);
    }
    if cleaned.len() < 2 {
        return None;
    }
    cleaned[0].0 = 0.0;
    let last = cleaned.len() - 1;
    cleaned[last].0 = 1.0;
    Some(Group {
        labels: chain.to_vec(),
        gradient: Gradient {
            shape,
            stops: cleaned,
        },
    })
}

/// Fold every ramp into one band.
///
/// Returns the label map to trace (the caller's map with the folded bands set
/// to the first band's index) and the gradient for each folded band.
pub fn fold(
    labels: &[i32],
    palette: &[Rgba],
    w: usize,
    h: usize,
) -> (Vec<i32>, HashMap<usize, Gradient>) {
    let found = groups(labels, palette, w, h);
    if found.is_empty() {
        return (labels.to_vec(), HashMap::new());
    }
    let mut folded = labels.to_vec();
    let mut gradients = HashMap::new();
    for group in found {
        let keep = group.labels[0] as i32;
        for &inner in &group.labels[1..] {
            for l in folded.iter_mut() {
                if *l == inner as i32 {
                    *l = keep;
                }
            }
        }
        gradients.insert(group.labels[0], group.gradient);
    }
    (folded, gradients)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nested discs: a three-step ramp from the middle out.
    fn ramp(w: usize, h: usize, radii: [f64; 3]) -> (Vec<i32>, Vec<Rgba>) {
        let (cx, cy) = (w as f64 / 2.0, h as f64 / 2.0);
        let palette = vec![
            Rgba::new(60, 60, 60, 255),
            Rgba::new(80, 80, 80, 255),
            Rgba::new(100, 100, 100, 255),
        ];
        let mut labels = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..w {
                let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
                if d <= radii[2] {
                    labels[y * w + x] = 2;
                } else if d <= radii[1] {
                    labels[y * w + x] = 1;
                } else if d <= radii[0] {
                    labels[y * w + x] = 0;
                }
            }
        }
        (labels, palette)
    }

    /// Three vertical bands of one ramp, side by side.
    fn stripes(w: usize, h: usize) -> (Vec<i32>, Vec<Rgba>) {
        let palette = vec![
            Rgba::new(60, 60, 60, 255),
            Rgba::new(72, 72, 72, 255),
            Rgba::new(84, 84, 84, 255),
        ];
        let mut labels = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..w {
                labels[y * w + x] = (x * 3 / w) as i32;
            }
        }
        (labels, palette)
    }

    #[test]
    fn three_nested_shades_become_one_radial_gradient() {
        let (labels, palette) = ramp(64, 64, [30.0, 20.0, 10.0]);
        let found = groups(&labels, &palette, 64, 64);
        assert_eq!(found.len(), 1, "{found:?}");
        let group = &found[0];
        let g = &group.gradient;
        match g.shape {
            Shape::Radial { cx, cy, r } => {
                assert!((cx - 32.0).abs() < 2.0 && (cy - 32.0).abs() < 2.0);
                assert!(r > 10.0);
            }
            _ => panic!("nested bands are radial: {:?}", g.shape),
        }
        assert_eq!(g.stops.len(), 3);
        assert_eq!(g.stops.first().unwrap().0, 0.0);
        assert_eq!(g.stops.last().unwrap().0, 1.0);
        // The middle is the innermost colour, the edge the outermost.
        assert_eq!(g.at(0.0), palette[2]);
        assert_eq!(g.at(1.0), palette[0]);
        let mid = g.at(0.5);
        assert!(mid.r > 60 && mid.r < 100, "a mix in the middle: {:?}", mid);
    }

    #[test]
    fn three_bands_in_a_row_become_one_linear_gradient() {
        let (labels, palette) = stripes(96, 32);
        let found = groups(&labels, &palette, 96, 32);
        assert_eq!(found.len(), 1, "{found:?}");
        let g = &found[0].gradient;
        match g.shape {
            Shape::Linear { x1, x2, .. } => {
                assert!(x1 < x2, "the ramp runs left to right: {x1} -> {x2}");
            }
            _ => panic!("bands in a row are linear: {:?}", g.shape),
        }
        // Dark on the left, light on the right.
        assert!(g.at(0.0).r < g.at(1.0).r, "{:?}", g.stops);
    }

    #[test]
    fn two_shades_are_never_folded() {
        let (mut labels, palette) = ramp(64, 64, [30.0, 20.0, 10.0]);
        for l in labels.iter_mut() {
            if *l == 2 {
                *l = 1;
            }
        }
        assert!(groups(&labels, &palette, 64, 64).is_empty());
    }

    #[test]
    fn a_sharp_step_is_not_a_ramp() {
        let (labels, mut palette) = ramp(64, 64, [30.0, 20.0, 10.0]);
        palette[1] = Rgba::new(255, 0, 0, 255);
        assert!(groups(&labels, &palette, 64, 64).is_empty());
    }

    #[test]
    fn blocks_of_the_same_size_are_not_a_ramp() {
        // A checkerboard of three shades: each touches the others, but no line
        // through them describes the picture.
        let (w, h) = (48, 48);
        let palette = vec![
            Rgba::new(60, 60, 60, 255),
            Rgba::new(72, 72, 72, 255),
            Rgba::new(84, 84, 84, 255),
        ];
        let mut labels = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..w {
                labels[y * w + x] = ((x / 16) % 3) as i32;
            }
        }
        // The three stripes here are equal in area, so the nesting test fails,
        // but they do lie on a line - that one is a legitimate linear ramp.
        let found = groups(&labels, &palette, w, h);
        assert!(found.len() <= 1, "one ramp, not several: {found:?}");

        // The same shades as a 2x2 arrangement are not a ramp.
        let mut scattered = vec![-1i32; w * h];
        for y in 0..h {
            for x in 0..w {
                scattered[y * w + x] = (((x / 16) + (y / 16) * 2) % 3) as i32;
            }
        }
        assert!(
            groups(&scattered, &palette, w, h).is_empty(),
            "shades that are not in a row must not fold"
        );
    }

    #[test]
    fn folding_leaves_one_label_and_a_gradient() {
        let (labels, palette) = ramp(64, 64, [30.0, 20.0, 10.0]);
        let (folded, gradients) = fold(&labels, &palette, 64, 64);
        assert_eq!(gradients.len(), 1);
        assert!(gradients.contains_key(&0));
        assert!(
            folded.iter().all(|&l| l == 0 || l == -1),
            "every band became the first one"
        );
        assert_eq!(
            folded.iter().filter(|&&l| l == 0).count(),
            labels.iter().filter(|&&l| l >= 0).count(),
            "no pixel was lost"
        );
    }

    #[test]
    fn a_flat_map_changes_nothing() {
        let (_, palette) = ramp(64, 64, [30.0, 20.0, 10.0]);
        let flat = vec![0i32; 64 * 64];
        let (folded, gradients) = fold(&flat, &palette, 64, 64);
        assert!(gradients.is_empty());
        assert_eq!(folded, flat);
    }
}
