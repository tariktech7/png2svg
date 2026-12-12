//! Raster -> vector conversion.
//!
//! The tracer walks the "cracks" between inside and outside pixels, which
//! yields every closed boundary loop of a binary mask (outer contours *and*
//! holes) in a single pass. Loops are then simplified with Douglas-Peucker and
//! emitted with `fill-rule="evenodd"`, so nesting is handled automatically.

pub type Point = (f64, f64);

/// Directions on the pixel lattice (screen coordinates, y grows downwards).
const N: u8 = 0;
const E: u8 = 1;
const S: u8 = 2;
const W: u8 = 3;

struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    fn new(bits: usize) -> Self {
        BitSet {
            words: vec![0u64; (bits + 63) / 64],
        }
    }
    #[inline]
    fn get(&self, i: usize) -> bool {
        (self.words[i >> 6] >> (i & 63)) & 1 == 1
    }
    #[inline]
    fn set(&mut self, i: usize) {
        self.words[i >> 6] |= 1u64 << (i & 63);
    }
}

#[inline]
fn inside(mask: &[bool], w: usize, h: usize, x: i64, y: i64) -> bool {
    if x < 0 || y < 0 || x >= w as i64 || y >= h as i64 {
        return false;
    }
    mask[y as usize * w + x as usize]
}

/// Whether the lattice edge leaving `(x, y)` in direction `d` separates an
/// inside pixel from an outside pixel.
fn is_boundary_edge(mask: &[bool], w: usize, h: usize, x: usize, y: usize, d: u8) -> bool {
    let (xi, yi) = (x as i64, y as i64);
    match d {
        N => inside(mask, w, h, xi - 1, yi - 1) != inside(mask, w, h, xi, yi - 1),
        E => inside(mask, w, h, xi, yi - 1) != inside(mask, w, h, xi, yi),
        S => inside(mask, w, h, xi - 1, yi) != inside(mask, w, h, xi, yi),
        W => inside(mask, w, h, xi - 1, yi - 1) != inside(mask, w, h, xi - 1, yi),
        _ => false,
    }
}

#[inline]
fn step(x: usize, y: usize, d: u8) -> (usize, usize) {
    match d {
        N => (x, y - 1),
        E => (x + 1, y),
        S => (x, y + 1),
        _ => (x - 1, y),
    }
}

/// Traces every closed boundary loop of one binary mask, **without** any
/// simplification. This is the raw pixel-lattice outline that both the polygon
/// and the spline backends build on.
pub fn trace_rings(mask: &[bool], w: usize, h: usize, min_area: f64) -> Vec<Vec<Point>> {
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let vw = w + 1;
    let mut used = BitSet::new(vw * (h + 1) * 4);
    let mut rings: Vec<Vec<Point>> = Vec::new();

    let edge_index = |x: usize, y: usize, d: u8| ((y * vw + x) * 4) + d as usize;

    for y in 0..h {
        for x in 0..w {
            if !mask[y * w + x] {
                continue;
            }
            let (xi, yi) = (x as i64, y as i64);
            let mut starts: [Option<(usize, usize, u8)>; 4] = [None; 4];
            let mut ns = 0usize;
            if !inside(mask, w, h, xi, yi - 1) {
                starts[ns] = Some((x, y, E));
                ns += 1;
            }
            if !inside(mask, w, h, xi + 1, yi) {
                starts[ns] = Some((x + 1, y, S));
                ns += 1;
            }
            if !inside(mask, w, h, xi, yi + 1) {
                starts[ns] = Some((x, y + 1, E));
                ns += 1;
            }
            if !inside(mask, w, h, xi - 1, yi) {
                starts[ns] = Some((x, y, S));
                ns += 1;
            }

            for k in 0..ns {
                let (sx, sy, sd) = match starts[k] {
                    Some(v) => v,
                    None => continue,
                };
                if used.get(edge_index(sx, sy, sd)) {
                    continue;
                }
                let ring = walk_loop(mask, w, h, sx, sy, sd, &mut used, &edge_index);
                if keep_ring(&ring, min_area) {
                    rings.push(ring);
                }
            }
        }
    }
    dedupe_rings(rings)
}

/// Whether a closed ring should be kept.
///
/// The primary rule is the usual minimum-area filter (`min_area` drops specks
/// and noise).  But a *long, thin* feature — a 1-px line, a hairline stroke, a
/// letter stem — can have an enclosed area well below `min_area` while being a
/// genuine shape, not noise.  Such a ring is rescued when it is clearly
/// elongated: its perimeter dominates its area (aspect ratio
/// `perimeter >= 6·√area`).  A 1-px speck fails this test (its perimeter is only
/// a few times its tiny area) and is still dropped.  See
/// docs/CONVERTER-ISSUES.md §3/§4.
pub fn keep_ring(ring: &[Point], min_area: f64) -> bool {
    if ring.len() < 4 {
        return false;
    }
    let area = polygon_area(ring).abs();
    if area >= min_area {
        return true;
    }
    let perim = perimeter(ring);
    perim >= min_area && perim >= 6.0 * area.sqrt()
}

/// Polygon perimeter in lattice units.
fn perimeter(pts: &[Point]) -> f64 {
    let n = pts.len();
    if n < 2 {
        return 0.0;
    }
    let mut p = 0.0;
    for i in 0..n {
        let (x1, y1) = pts[i];
        let (x2, y2) = pts[(i + 1) % n];
        p += ((x2 - x1).powi(2) + (y2 - y1).powi(2)).sqrt();
    }
    p
}

/// Removes rings that are exact duplicates of an earlier one (same vertex set
/// within 0.5 px).  True duplicates can only arise from numerical redundancy in
/// the walk; rings belonging to *adjacent* regions differ by ~1 px and are
/// deliberately kept, because they are legitimate shared edges, not noise.
fn dedupe_rings(rings: Vec<Vec<Point>>) -> Vec<Vec<Point>> {
    let mut out: Vec<Vec<Point>> = Vec::with_capacity(rings.len());
    'next: for r in rings {
        for existing in &out {
            if rings_coincident(&r, existing) {
                continue 'next;
            }
        }
        out.push(r);
    }
    out
}

fn rings_coincident(a: &[Point], b: &[Point]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    // Try every rotation of `b`; a duplicate ring may start at a different
    // vertex but must otherwise list the same points in the same cyclic order.
    for start in 0..b.len() {
        let mut ok = true;
        for i in 0..a.len() {
            let (x1, y1) = a[i];
            let (x2, y2) = b[(start + i) % b.len()];
            if (x1 - x2).abs() > 0.5 || (y1 - y2).abs() > 0.5 {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// Traces every closed boundary loop of one binary mask.
pub fn trace_mask(
    mask: &[bool],
    w: usize,
    h: usize,
    tolerance: f64,
    smooth: u32,
    min_area: f64,
) -> Vec<Vec<Point>> {
    polygonize_rings(trace_rings(mask, w, h, min_area), tolerance, smooth)
}

/// Simplify already-traced staircase rings into polygons, with the same
/// tolerance, smoothing and minimum length [`trace_mask`] uses.
pub fn polygonize_rings(
    rings: Vec<Vec<Point>>,
    tolerance: f64,
    smooth: u32,
) -> Vec<Vec<Point>> {
    let mut polygons = Vec::new();
    for ring in rings {
        let simplified = simplify_closed(&ring, tolerance);
        if simplified.len() < 3 {
            continue;
        }
        let final_ring = if smooth > 0 {
            chaikin(&simplified, smooth)
        } else {
            simplified
        };
        if final_ring.len() >= 3 {
            polygons.push(final_ring);
        }
    }
    polygons
}

/// Traces every boundary loop of a mask and fits each to a smooth chain of
/// cubic Béziers. `min_area` drops specks before fitting.
pub fn trace_mask_spline(
    mask: &[bool],
    w: usize,
    h: usize,
    params: &crate::curve::FitParams,
    min_area: f64,
) -> Vec<Vec<crate::curve::Cubic>> {
    fit_rings_spline(trace_rings(mask, w, h, min_area), params)
}

/// Fit already-traced staircase rings to splines.
///
/// Split out of [`trace_mask_spline`] so a caller can keep the rings between
/// renders: the rings do not depend on the curve settings, the fitting does,
/// and dragging a slider then costs the outline length instead of the picture.
pub fn fit_rings_spline(
    rings: Vec<Vec<Point>>,
    params: &crate::curve::FitParams,
) -> Vec<Vec<crate::curve::Cubic>> {
    let mut chains = Vec::new();
    for ring in rings {
        // `clockwise` tells the staircase filter which side of the traversal
        // is *out of the material*, so that dropping a 1-px step biases the
        // outline outward instead of denting it.
        //
        // `walk_loop` prefers right turns, so it winds every loop the same way
        // — outer boundary and hole alike — and the shoelace area is therefore
        // always positive.  That is deliberately unlike visioncortex, whose
        // walker takes a direction flag and so walks holes counter-clockwise
        // (which is why its `image_to_splines` passes `i == 0` and gets
        // `false` for holes).  Deriving the flag from the ring we actually
        // built keeps the two consistent.
        let clockwise = polygon_area(&ring) > 0.0;
        let pts: Vec<crate::curve::Pt> = ring.iter().map(|&p| crate::curve::Pt::from(p)).collect();
        let chain = crate::curve::fit_ring(&pts, clockwise, params);
        if !chain.is_empty() {
            chains.push(chain);
        }
    }
    chains
}

fn walk_loop(
    mask: &[bool],
    w: usize,
    h: usize,
    sx: usize,
    sy: usize,
    sd: u8,
    used: &mut BitSet,
    edge_index: &impl Fn(usize, usize, u8) -> usize,
) -> Vec<Point> {
    let mut poly: Vec<Point> = Vec::new();
    let mut cx = sx;
    let mut cy = sy;
    let mut din: Option<u8> = None;
    poly.push((sx as f64, sy as f64));

    let max_steps = 8 * (w + 1) * (h + 1) + 16;
    let mut steps = 0usize;

    loop {
        // Prefer turning right, then going straight, then turning left. The
        // reverse edge is always the one we arrived on and is already marked.
        let candidates: [u8; 4] = match din {
            Some(d) => [(d + 1) % 4, d, (d + 3) % 4, (d + 2) % 4],
            None => [sd, (sd + 1) % 4, (sd + 3) % 4, (sd + 2) % 4],
        };

        let mut chosen: Option<u8> = None;
        for &nd in candidates.iter() {
            if used.get(edge_index(cx, cy, nd)) {
                continue;
            }
            if !is_boundary_edge(mask, w, h, cx, cy, nd) {
                continue;
            }
            chosen = Some(nd);
            break;
        }
        let nd = match chosen {
            Some(d) => d,
            None => break,
        };

        used.set(edge_index(cx, cy, nd));
        let (nx, ny) = step(cx, cy, nd);
        used.set(edge_index(nx, ny, (nd + 2) % 4));

        // Emit a vertex only where the direction changes. Everything in
        // between is collinear by construction, so the run carries no shape
        // information — and keeping every lattice vertex would make
        // `remove_staircase`'s 1-px step test fire on ordinary straight edges,
        // chamfering every 90 degree corner. Staircased (diagonal) edges are
        // unaffected: there every single step is a direction change.
        if din.is_some() && din != Some(nd) {
            poly.push((cx as f64, cy as f64));
        }

        cx = nx;
        cy = ny;
        din = Some(nd);
        steps += 1;

        if cx == sx && cy == sy {
            break;
        }
        if steps > max_steps {
            break;
        }
    }

    poly.push((cx as f64, cy as f64));
    if poly.len() > 1 && poly.first() == poly.last() {
        poly.pop(); // drop the duplicated closing vertex
    }
    poly
}

fn polygon_area(pts: &[Point]) -> f64 {
    let n = pts.len();
    if n < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..n {
        let (x1, y1) = pts[i];
        let (x2, y2) = pts[(i + 1) % n];
        a += x1 * y2 - x2 * y1;
    }
    a * 0.5
}

fn dedupe_consecutive(pts: &[Point]) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last().map_or(true, |&q| q != p) {
            out.push(p);
        }
    }
    if out.len() > 1 && out.first() == out.last() {
        out.pop();
    }
    out
}

fn simplify_closed(pts: &[Point], tolerance: f64) -> Vec<Point> {
    let pts = dedupe_consecutive(pts);
    if pts.len() < 4 || tolerance <= 0.0 {
        return pts;
    }
    // Rotate so the Douglas-Peucker endpoints land on a real corner.
    let mut best = 0usize;
    for i in 1..pts.len() {
        let better = pts[i].0 < pts[best].0
            || (pts[i].0 == pts[best].0 && pts[i].1 < pts[best].1);
        if better {
            best = i;
        }
    }
    let mut ring: Vec<Point> = Vec::with_capacity(pts.len() + 1);
    for k in 0..pts.len() {
        ring.push(pts[(best + k) % pts.len()]);
    }
    ring.push(ring[0]);

    let mut out: Vec<Point> = Vec::with_capacity(ring.len());
    dp(&ring, 0, ring.len() - 1, tolerance, &mut out);
    if out.len() < 3 {
        return pts;
    }
    out
}

fn dp(pts: &[Point], first: usize, last: usize, tol: f64, out: &mut Vec<Point>) {
    if last <= first + 1 {
        out.push(pts[first]);
        return;
    }
    let (x1, y1) = pts[first];
    let (x2, y2) = pts[last];
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;

    let mut max_d = 0.0f64;
    let mut idx = first;
    for i in (first + 1)..last {
        let (px, py) = pts[i];
        let d = if len2 > 0.0 {
            let t = ((px - x1) * dx + (py - y1) * dy) / len2;
            let cx = x1 + t * dx;
            let cy = y1 + t * dy;
            ((px - cx).powi(2) + (py - cy).powi(2)).sqrt()
        } else {
            ((px - x1).powi(2) + (py - y1).powi(2)).sqrt()
        };
        if d > max_d {
            max_d = d;
            idx = i;
        }
    }

    if max_d > tol {
        dp(pts, first, idx, tol, out);
        dp(pts, idx, last, tol, out);
    } else {
        out.push(pts[first]);
    }
}

fn chaikin(pts: &[Point], iterations: u32) -> Vec<Point> {
    let mut cur = pts.to_vec();
    for _ in 0..iterations {
        let n = cur.len();
        if n < 3 {
            break;
        }
        let mut next = Vec::with_capacity(n * 2);
        for i in 0..n {
            let (x0, y0) = cur[i];
            let (x1, y1) = cur[(i + 1) % n];
            next.push((x0 * 0.75 + x1 * 0.25, y0 * 0.75 + y1 * 0.25));
            next.push((x0 * 0.25 + x1 * 0.75, y0 * 0.25 + y1 * 0.75));
        }
        cur = next;
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_single_pixel_square() {
        let mask = vec![true];
        let polys = trace_mask(&mask, 1, 1, 0.0, 0, 0.0);
        assert_eq!(polys.len(), 1);
        assert_eq!(polys[0].len(), 4);
        assert!((polygon_area(&polys[0]).abs() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn finds_hole_as_second_ring() {
        // 3x3 square with the centre pixel removed -> outer ring + hole.
        let w = 3;
        let h = 3;
        let mut mask = vec![true; w * h];
        mask[4] = false;
        let polys = trace_mask(&mask, w, h, 0.0, 0, 0.0);
        assert_eq!(polys.len(), 2);
        let areas: Vec<f64> = polys.iter().map(|p| polygon_area(p).abs()).collect();
        let has_outer = areas.iter().any(|a| (*a - 9.0).abs() < 1e-9);
        let has_hole = areas.iter().any(|a| (*a - 1.0).abs() < 1e-9);
        assert!(has_outer, "outer ring area missing: {:?}", areas);
        assert!(has_hole, "hole area missing: {:?}", areas);
    }

    #[test]
    fn keep_ring_rescues_long_thin_line() {
        // A 1x20 horizontal strip: area 20, perimeter ~42.  With min_area 30 it
        // fails the area test but passes the elongated-rescue test.
        let ring: Vec<Point> = vec![
            (0.0, 0.0),
            (20.0, 0.0),
            (20.0, 1.0),
            (0.0, 1.0),
        ];
        assert!(keep_ring(&ring, 30.0), "long thin ring must be rescued");
        // A 2x2 speck: area 4, perimeter 8 -> must NOT be rescued.
        let speck: Vec<Point> = vec![(0.0, 0.0), (2.0, 0.0), (2.0, 2.0), (0.0, 2.0)];
        assert!(!keep_ring(&speck, 30.0), "small blob must be dropped");
    }

    #[test]
    fn trace_keeps_long_thin_ring_under_min_area() {
        // 1px-tall, 24px-long line. min_area 40 would drop it by area alone;
        // the rescue keeps it.
        let w = 24;
        let h = 3;
        let mut mask = vec![false; w * h];
        for x in 0..w {
            mask[1 * w + x] = true;
        }
        let rings = trace_rings(&mask, w, h, 40.0);
        assert_eq!(rings.len(), 1, "thin line must survive under large min_area");
    }

    #[test]
    fn trace_drops_small_blob_under_min_area() {
        // 2x2 blob, min_area 40 -> dropped.
        let w = 4;
        let h = 4;
        let mut mask = vec![false; w * h];
        for y in 1..3 {
            for x in 1..3 {
                mask[y * w + x] = true;
            }
        }
        let rings = trace_rings(&mask, w, h, 40.0);
        assert_eq!(rings.len(), 0, "2x2 blob must be dropped under min_area 40");
    }

    #[test]
    fn dedupe_rings_removes_exact_duplicate() {
        let a: Vec<Point> = vec![(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        let b: Vec<Point> = vec![(4.0, 4.0), (0.0, 4.0), (0.0, 0.0), (4.0, 0.0)]; // same ring, rotated
        let c: Vec<Point> = vec![(0.0, 0.0), (5.0, 0.0), (5.0, 5.0), (0.0, 5.0)]; // differs by 1 px
        let rings = dedupe_rings(vec![a.clone(), b.clone(), c.clone()]);
        assert_eq!(rings.len(), 2, "rotated duplicate must be removed, 1px-offset kept");
    }

    /// End behaviour of the duplicate filter: after tracing a *composite*
    /// shape, no ring may be a duplicate of another.  Uses the tracer's own
    /// coincidence rule, so this is the contract `dedupe_rings` maintains.
    fn assert_no_two_rings_coincide(rings: &[Vec<Point>]) {
        for i in 0..rings.len() {
            for j in (i + 1)..rings.len() {
                assert!(
                    !rings_coincident(&rings[i], &rings[j]),
                    "ring {} duplicates ring {}: {:?} vs {:?}",
                    i,
                    j,
                    rings[i],
                    rings[j]
                );
            }
        }
    }

    fn solid_square(w: usize, h: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> Vec<bool> {
        let mut mask = vec![false; w * h];
        for y in y0..y1 {
            for x in x0..x1 {
                mask[y * w + x] = true;
            }
        }
        mask
    }

    /// Composite shapes with self-touching outlines, internal slits and thin
    /// annuli must never produce doubled rings, whatever the walker does
    /// internally.  This is the integration-level guard for the
    /// intra-region half of docs/CONVERTER-ISSUES.md §9.
    #[test]
    fn traced_composite_shapes_have_no_duplicate_rings() {
        // (a) square with a 2-px slit cut into its interior: one outer contour
        // and one slit contour, never a doubled pair.
        let mut slit = solid_square(12, 12, 0, 0, 12, 12);
        for y in 3..8 {
            slit[y * 12 + 5] = false;
            slit[y * 12 + 6] = false;
        }
        let rings = trace_rings(&slit, 12, 12, 0.0);
        assert_eq!(rings.len(), 2, "interior slit: outer + slit contour");
        assert_no_two_rings_coincide(&rings);

        // (b) square with an open U-channel from the border: the channel is an
        // indentation of the outer contour, so still exactly one ring.
        let mut channel = solid_square(12, 12, 0, 0, 12, 12);
        for y in 0..6 {
            channel[y * 12 + 5] = false;
            channel[y * 12 + 6] = false;
        }
        let rings = trace_rings(&channel, 12, 12, 0.0);
        assert_eq!(rings.len(), 1, "open channel is one outer contour");
        assert_no_two_rings_coincide(&rings);

        // (c) plus sign: simply connected despite touching itself.
        let mut plus = vec![false; 11 * 11];
        for i in 0..11 {
            plus[5 * 11 + i] = true;
            plus[i * 11 + 5] = true;
        }
        let rings = trace_rings(&plus, 11, 11, 0.0);
        assert_eq!(rings.len(), 1, "plus sign is a single connected shape");
        assert_no_two_rings_coincide(&rings);

        // (d) 1-px annulus: outer and inner contour run 2 px apart and must
        // both survive as distinct rings.
        let mut annulus = solid_square(9, 9, 1, 1, 8, 8);
        for y in 3..6 {
            for x in 3..6 {
                annulus[y * 9 + x] = false;
            }
        }
        let rings = trace_rings(&annulus, 9, 9, 0.0);
        assert_eq!(rings.len(), 2, "annulus: outer + inner contour");
        assert_no_two_rings_coincide(&rings);

        // (e) 1-px diagonal staircase: the crack walker only connects pixels
        // that share an edge, so a 45-degree hairline fragments into one 1-px
        // ring per pixel.  All of them are distinct — nothing is doubled.
        let mut diag = vec![false; 24 * 24];
        for i in 0..20 {
            diag[(i + 2) * 24 + (i + 2)] = true;
        }
        let rings = trace_rings(&diag, 24, 24, 0.0);
        assert_eq!(rings.len(), 20, "diagonal hairline: one ring per pixel");
        assert_no_two_rings_coincide(&rings);

        // (f) salt-and-pepper field: five isolated holes in a solid mask, all
        // distinct, plus the outer contour.
        let mut field = vec![true; 30 * 30];
        field[7 * 30 + 7] = false;
        field[7 * 30 + 9] = false;
        field[13 * 30 + 21] = false;
        field[22 * 30 + 5] = false;
        field[22 * 30 + 8] = false;
        let rings = trace_rings(&field, 30, 30, 0.0);
        assert_eq!(rings.len(), 6, "field + five isolated specks");
        assert_no_two_rings_coincide(&rings);
    }

    /// §3 measurement, pinned as a test: a 1-px feature survives down to the
    /// raster limit and no further.
    ///
    /// Measured behaviour (default `min_area = 2`):
    /// - a 1-px **horizontal/vertical line** of length >= 2 survives (its area
    ///   is its length, which clears `min_area`);
    /// - a single pixel is a speck by definition (perimeter 4 < 6*sqrt(1)) and
    ///   is dropped — it is indistinguishable from salt-and-pepper noise;
    /// - under a large `min_area` (40) the elongated rescue keeps 1-px lines
    ///   from length 19 on (perimeter 2*(1+L) >= 40) and drops a 2x2 blob
    ///   (perimeter 8 < 40);
    /// - a **diagonal** hairline fragments into one 1-px ring per pixel,
    ///   because the crack walker only connects edge-adjacent pixels.  Each
    ///   fragment alone is speck-shaped, so the default `min_area` drops the
    ///   whole line; `min_area <= 1` keeps it as the pixel staircase it is.
    /// Sub-pixel strokes cannot exist in a pixel tracer at all: this is the
    /// raster boundary, not a filter artefact.
    #[test]
    fn thin_features_survive_down_to_the_raster_limit() {
        for &len in &[2usize, 3, 8, 24] {
            // horizontal
            let (w, h) = (len + 4, 7);
            let mut mask = vec![false; w * h];
            for x in 2..(2 + len) {
                mask[3 * w + x] = true;
            }
            let rings = trace_rings(&mask, w, h, 2.0);
            assert_eq!(rings.len(), 1, "horizontal 1-px line of length {} must survive", len);
            let area = polygon_area(&rings[0]).abs();
            assert!((area - len as f64).abs() < 1e-9, "line area {area} != {len}");
        }

        // A single pixel is a speck under the default min-area.
        let mask = vec![false, false, false, false, true, false, false, false, false];
        assert!(trace_rings(&mask, 3, 3, 2.0).is_empty(), "single pixel must be dropped");

        // Elongated rescue: 1-px line of length 20 under min_area 40.
        let (w, h) = (24usize, 3usize);
        let mut mask = vec![false; w * h];
        for x in 0..20 {
            mask[1 * w + x] = true;
        }
        assert_eq!(
            trace_rings(&mask, w, h, 40.0).len(),
            1,
            "perimeter rescue must keep a 1x20 line under min_area 40"
        );

        // ...but a 2x2 blob is not elongated and stays dropped.
        let mut blob = vec![false; 6 * 6];
        blob[2 * 6 + 2] = true;
        blob[2 * 6 + 3] = true;
        blob[3 * 6 + 2] = true;
        blob[3 * 6 + 3] = true;
        assert!(
            trace_rings(&blob, 6, 6, 40.0).is_empty(),
            "2x2 blob must stay dropped under min_area 40"
        );

        // Diagonal hairlines: one ring per pixel (edge-adjacency only), all of
        // them speck-shaped -> dropped by the default min_area, restored as a
        // staircase by `--min-area 1`.
        let (w, h) = (24usize, 24usize);
        let mut diag = vec![false; w * h];
        for i in 0..20 {
            diag[(i + 2) * w + (i + 2)] = true;
        }
        assert!(trace_rings(&diag, w, h, 2.0).is_empty(), "diagonal hairline is dropped by default");
        assert_eq!(
            trace_rings(&diag, w, h, 1.0).len(),
            20,
            "min-area 1 keeps the diagonal hairline as its pixel staircase"
        );
    }

    // ------------------------------------------------------------------------
    // Winding invariant — feedback for svg3d-engineer's `orient_for_nonzero`.
    //
    // `walk_loop` prefers right turns (candidates: right, straight, left), so
    // every ring — outer contour and hole alike — winds the same way and its
    // shoelace area is strictly positive in image coordinates (y grows
    // downwards).  3D's hole flipping relies on exactly this, and because
    // outer and hole rings are deliberately same-signed, the *sign alone*
    // never identifies a hole (see docs/CONVERTER-ISSUES.md §12).  The test
    // pins the invariant on the whole fixture corpus plus synthetic hole
    // shapes.
    // ------------------------------------------------------------------------

    fn default_qopts() -> crate::quantize::Options {
        crate::quantize::Options {
            mode: crate::quantize::Mode::Color,
            colors: 16,
            alpha_threshold: 8,
            bw_threshold: 128.0,
            fg: None,
            kmeans_iterations: 4,
            ..Default::default()
        }
    }

    fn fixture_dirs() -> [&'static str; 4] {
        ["testdata", "testdata/extra", "testdata/smooth", "testdata/editor"]
    }

    /// Every fixture as one ring set per label mask, traced with the default
    /// `min_area` — the exact ring population the converter would emit.
    fn fixture_rings_per_label() -> Vec<(String, Vec<Vec<Vec<Point>>>)> {
        let mut out = Vec::new();
        for dir in fixture_dirs() {
            let Ok(rd) = std::fs::read_dir(dir) else { continue };
            let mut names: Vec<String> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x == "png").unwrap_or(false))
                .map(|p| p.display().to_string().replace('\\', "/"))
                .collect();
            names.sort();
            for name in names {
                let Ok(bytes) = std::fs::read(&name) else { continue };
                let Ok(img) = crate::png::decode_png(&bytes) else { continue };
                let q = crate::quantize::quantize(&img, &default_qopts());
                let mut per_label = Vec::new();
                for l in 0..q.palette.len() {
                    let mask: Vec<bool> = q.labels.iter().map(|&x| x == l as i32).collect();
                    per_label.push(trace_rings(&mask, q.width, q.height, 2.0));
                }
                out.push((name, per_label));
            }
        }
        out
    }

    #[test]
    fn trace_rings_winds_every_ring_positively() {
        let mut total = 0usize;
        for (name, per_label) in fixture_rings_per_label() {
            for rings in &per_label {
                for ring in rings {
                    total += 1;
                    let area = polygon_area(ring);
                    assert!(
                        area > 0.0,
                        "{}: every ring must wind positively (walk_loop prefers right turns), got area {} for {:?}",
                        name, area, ring
                    );
                }
            }
        }
        // Guard against a vacuously passing corpus.
        assert!(total >= 100, "fixture corpus unexpectedly small: {} rings", total);

        // Synthetic hole shapes: outer, hole and nested island must ALL come
        // out positive (same-signed by design — evenodd relies on it).
        let mut nested = solid_square(15, 15, 0, 0, 15, 15);
        for y in 4..11 {
            for x in 4..11 {
                nested[y * 15 + x] = false;
            }
        }
        for y in 6..9 {
            for x in 6..9 {
                nested[y * 15 + x] = true; // island inside the hole
            }
        }
        let rings = trace_rings(&nested, 15, 15, 0.0);
        assert_eq!(rings.len(), 3, "outer + hole + nested island");
        for ring in &rings {
            assert!(polygon_area(ring) > 0.0, "nested ring must wind positively: {:?}", ring);
        }

        let mut annulus = solid_square(9, 9, 1, 1, 8, 8);
        for y in 3..6 {
            for x in 3..6 {
                annulus[y * 9 + x] = false;
            }
        }
        for ring in trace_rings(&annulus, 9, 9, 0.0) {
            assert!(polygon_area(&ring) > 0.0, "annulus ring must wind positively");
        }

        // Staircase and salt-and-pepper masks too: every ring, every time.
        let mut diag = vec![false; 24 * 24];
        for i in 0..20 {
            diag[(i + 2) * 24 + (i + 2)] = true;
        }
        for ring in trace_rings(&diag, 24, 24, 1.0) {
            assert!(polygon_area(&ring) > 0.0, "staircase ring must wind positively");
        }
    }
}
