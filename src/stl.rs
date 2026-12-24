//! STL export: one printed object from the vector layers.
//!
//! The result is a single solid, not a pile of parts: a base plate carries the
//! whole picture, and every colour area sits on it as its own raised surface.
//! The areas differ by [`DEFAULT_STEP_MM`] (0.02 mm) in height, which is the
//! trick a slicer needs to give each colour its own top surface while the body
//! stays one piece.
//!
//! * **Plate.** A box under the picture, `thickness_mm` tall. It holds the areas
//!   together, so two separate letters are still one object, and it is the back
//!   colour in the slicer.
//! * **Front.** Every layer is extruded from the plate's top face up by its own
//!   step. Layer order is the SVG's drawing order, so the last drawn colour is
//!   the highest.
//! * **Back.** `Flat` keeps the plate's bottom as one face. `Mirror` repeats the
//!   front on the back, mirrored, so the picture reads correctly from behind.
//!   `Through` extrudes the same footprint straight through, so the picture
//!   reads the wrong way round from behind - the way a logo passes through a
//!   plate.
//!
//! Curves are flattened to polylines within a pixel tolerance, holes are
//! bridged into their outer ring, and the result is ear-clipped into triangles.
//! Nothing is written when a ring is open or degenerate: a leaking mesh is
//! worse than a clear error.

use std::path::Path;

use crate::curve::Cubic;
use crate::svg::{Layer, Ring};

/// Height difference between two neighbouring colour areas, in millimetres.
/// This is what makes each area its own top surface in the slicer.
pub const DEFAULT_STEP_MM: f64 = 0.02;
/// Default body thickness of the plate.
pub const DEFAULT_THICKNESS_MM: f64 = 3.0;
/// Flattening tolerance for the curve rings, in image pixels. A quarter pixel
/// is far below what a nozzle can lay down, and keeps the point count sane.
const FLATNESS_PX: f64 = 0.25;
/// Areas smaller than this are dropped: a 0.4 mm nozzle cannot print them, and
/// a noisy photo has tens of thousands of them.
pub const MIN_AREA_MM2: f64 = 0.01;
/// More areas than this and the picture is not a print but a photo: no nozzle
/// could print thousands of separate islands, and the mesh would be enormous.
pub const MAX_RINGS: usize = 2_000;

/// The nozzle the thin-area warning assumes, in millimetres. A colour area
/// narrower than this cannot be laid down on its own.
pub const NOZZLE_MM: f64 = 0.4;

/// What the back of the print looks like.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BackSide {
    /// One flat face: a single colour in the slicer.
    #[default]
    Flat,
    /// The same picture again, mirrored, so it reads correctly from behind.
    Mirror,
    /// The picture straight through, so it reads the wrong way round from
    /// behind.
    Through,
}

impl BackSide {
    pub fn name(self) -> &'static str {
        match self {
            BackSide::Flat => "flat",
            BackSide::Mirror => "mirror",
            BackSide::Through => "through",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "flat" | "plain" | "standard" | "back" => Some(BackSide::Flat),
            "mirror" | "mirrored" | "mirror-image" => Some(BackSide::Mirror),
            "through" | "pass" | "see-through" => Some(BackSide::Through),
            _ => None,
        }
    }
}

/// Everything the mesh needs. The sizes are already resolved by the caller.
#[derive(Clone, Debug)]
pub struct Options {
    /// Printed width of the picture, in millimetres.
    pub width_mm: f64,
    /// Printed height of the picture, in millimetres.
    pub height_mm: f64,
    /// Thickness of the body under the areas, in millimetres.
    pub thickness_mm: f64,
    /// Height difference between two neighbouring areas, in millimetres.
    pub step_mm: f64,
    pub back: BackSide,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            width_mm: 100.0,
            height_mm: 100.0,
            thickness_mm: DEFAULT_THICKNESS_MM,
            step_mm: DEFAULT_STEP_MM,
            back: BackSide::Flat,
        }
    }
}

/// What was built, for the status line and the report.
#[derive(Clone, Debug, Default)]
pub struct Report {
    pub width_mm: f64,
    pub height_mm: f64,
    /// Lowest and highest point of the model.
    pub bottom_mm: f64,
    pub top_mm: f64,
    pub layers: usize,
    pub rings: usize,
    /// Areas too small to print, left out of the mesh.
    pub dropped: usize,
    /// Areas narrower than a nozzle, which a slicer cannot lay down on their
    /// own. The width is estimated as `2 * area / edge length`, which is exact
    /// for a straight strip.
    pub thin: usize,
    /// The narrowest area found, in millimetres. 0 when every area is wide.
    pub thinnest_mm: f64,
    pub triangles: usize,
    pub back: BackSide,
    /// Millimetres per pixel, per axis. Equal unless the caller stretched the
    /// picture on purpose.
    pub mm_per_px_x: f64,
    pub mm_per_px_y: f64,
}

impl Report {
    pub fn total_mm(&self) -> f64 {
        self.top_mm - self.bottom_mm
    }

    pub fn report_lines(&self) -> Vec<String> {
        let mut v = vec!["stl".to_string()];
        v.push(format!(
            "  size            : {:.2}mm x {:.2}mm x {:.2}mm ({} triangles)",
            self.width_mm,
            self.height_mm,
            self.total_mm(),
            self.triangles
        ));
        v.push(format!("  z               : {:.3}mm .. {:.3}mm", self.bottom_mm, self.top_mm));
        v.push(format!(
            "  scale           : {:.5} x {:.5} mm/px ({} layer(s), {} ring(s), {} back)",
            self.mm_per_px_x,
            self.mm_per_px_y,
            self.layers,
            self.rings,
            self.back.name()
        ));
        if self.dropped > 0 {
            v.push(format!(
                "  dropped         : {} area(s) under {:.2} mm2 (smaller than a nozzle)",
                self.dropped, MIN_AREA_MM2
            ));
        }
        if self.thin > 0 {
            v.push(format!(
                "  thin areas      : {} narrower than {:.2} mm (thinnest {:.2} mm)",
                self.thin, NOZZLE_MM, self.thinnest_mm
            ));
        }
        v
    }
}

// ------------------------------------------------------------------- geometry --

type P = (f64, f64);

fn dist(a: P, b: P) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// The length of the outline of a ring, in millimetres.
fn perimeter(poly: &[P]) -> f64 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        sum += ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    }
    sum
}

fn area(poly: &[P]) -> f64 {
    let n = poly.len();
    if n < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        a += x1 * y2 - x2 * y1;
    }
    a * 0.5
}

/// The centre of a polygon, in the same units as its points.
fn centroid(poly: &[P]) -> (f64, f64) {
    let n = poly.len();
    if n < 3 {
        return (0.0, 0.0);
    }
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        let cross = x1 * y2 - x2 * y1;
        a += cross;
        cx += (x1 + x2) * cross;
        cy += (y1 + y2) * cross;
    }
    if a.abs() < 1e-12 {
        return (0.0, 0.0);
    }
    (cx / (3.0 * a), cy / (3.0 * a))
}

fn cross(o: P, a: P, b: P) -> f64 {
    (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
}

fn inside_triangle(p: P, a: P, b: P, c: P) -> bool {
    // Strictly inside: a point on an edge is not inside, so an ear never
    // swallows a vertex that merely touches it.
    let d1 = cross(a, b, p);
    let d2 = cross(b, c, p);
    let d3 = cross(c, a, p);
    (d1 > 0.0 && d2 > 0.0 && d3 > 0.0) || (d1 < 0.0 && d2 < 0.0 && d3 < 0.0)
}

fn point_in_polyline(p: P, poly: &[P]) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        if (y1 > p.1) != (y2 > p.1) && p.0 < (x2 - x1) * (p.1 - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

fn chord_dist(p: P, a: P, b: P) -> f64 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-18 {
        return dist(p, a);
    }
    ((p.0 - a.0) * vy - (p.1 - a.1) * vx).abs() / len2.sqrt()
}

fn flatten_cubic(c: &Cubic, tol: f64, out: &mut Vec<P>, depth: u32) {
    let a = (c[0].x, c[0].y);
    let b = (c[3].x, c[3].y);
    let flat = chord_dist((c[1].x, c[1].y), a, b) <= tol
        && chord_dist((c[2].x, c[2].y), a, b) <= tol;
    if flat || depth >= 18 {
        out.push(b);
        return;
    }
    // de Casteljau split at the middle.
    let mid = |p: &crate::curve::Pt, q: &crate::curve::Pt| {
        crate::curve::Pt::new((p.x + q.x) * 0.5, (p.y + q.y) * 0.5)
    };
    let p01 = mid(&c[0], &c[1]);
    let p12 = mid(&c[1], &c[2]);
    let p23 = mid(&c[2], &c[3]);
    let p012 = mid(&p01, &p12);
    let p123 = mid(&p12, &p23);
    let m = mid(&p012, &p123);
    flatten_cubic(&[c[0], p01, p012, m], tol, out, depth + 1);
    flatten_cubic(&[m, p123, p23, c[3]], tol, out, depth + 1);
}

/// A ring as a closed polyline, without a repeated closing point.
fn ring_polyline(ring: &Ring) -> Vec<P> {
    let mut v: Vec<P> = match ring {
        Ring::Polygon(p) => p.iter().map(|q| (q.0, q.1)).collect(),
        Ring::Cubic(chain) => {
            let mut out = Vec::with_capacity(chain.len() * 4);
            if let Some(first) = chain.first() {
                out.push((first[0].x, first[0].y));
            }
            for c in chain {
                flatten_cubic(c, FLATNESS_PX, &mut out, 0);
            }
            out
        }
    };
    while v.len() > 1 && dist(v[0], v[v.len() - 1]) < 1e-9 {
        v.pop();
    }
    v
}

/// Rough area of a ring, in square image pixels: exact for a polygon, and the
/// polygon through the anchor points for a curve chain. Good enough to throw
/// away the specks of a noisy photo before flattening every curve.
fn ring_area_px(ring: &Ring) -> f64 {
    match ring {
        Ring::Polygon(p) => area(&p.iter().map(|q| (q.0, q.1)).collect::<Vec<_>>()),
        Ring::Cubic(chain) => {
            let pts: Vec<P> = chain.iter().map(|c| (c[0].x, c[0].y)).collect();
            area(&pts)
        }
    }
}

/// Largest number of points one ring may keep before it is triangulated. Ear
/// clipping grows with the square of the point count per ring, so a ring that
/// big would take seconds on its own.
const MAX_RING_POINTS: usize = 2000;

fn seg_dist(p: P, a: P, b: P) -> f64 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-18 {
        return dist(p, a);
    }
    let t = (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / len2).clamp(0.0, 1.0);
    dist(p, (a.0 + t * vx, a.1 + t * vy))
}

/// Douglas-Peucker on one open run of a ring. `base` is the index of `pts[0]`
/// in the full ring, so the keep flags land on the right points.
fn simplify_run(pts: &[P], tol: f64, keep: &mut [bool], base: usize) {
    if pts.len() < 3 {
        return;
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let mut worst = 0.0;
    let mut at = 0;
    for (i, &p) in pts.iter().enumerate().take(pts.len() - 1).skip(1) {
        let d = seg_dist(p, a, b);
        if d > worst {
            worst = d;
            at = i;
        }
    }
    if worst > tol {
        keep[base + at] = true;
        simplify_run(&pts[..=at], tol, keep, base);
        simplify_run(&pts[at..], tol, keep, base + at);
    }
}

/// Drop points that sit within `tol` of the line through their neighbours. The
/// print never shows them: the tolerance stays far below a nozzle.
fn simplify_ring(poly: &[P], tol: f64) -> Vec<P> {
    let n = poly.len();
    if n <= 4 || tol <= 0.0 {
        return poly.to_vec();
    }
    // Split the closed ring at its two furthest-apart points, so both runs are
    // open and the two anchors survive.
    let mut far = 0;
    let mut far_d = 0.0;
    for (i, &p) in poly.iter().enumerate() {
        let d = dist(p, poly[0]);
        if d > far_d {
            far_d = d;
            far = i;
        }
    }
    if far == 0 {
        return poly.to_vec();
    }
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[far] = true;
    simplify_run(&poly[..=far], tol, &mut keep, 0);
    let mut tail: Vec<P> = poly[far..].to_vec();
    tail.push(poly[0]);
    let mut tail_keep = vec![false; tail.len()];
    tail_keep[0] = true;
    tail_keep[tail.len() - 1] = true;
    simplify_run(&tail, tol, &mut tail_keep, 0);
    for (i, k) in tail_keep.iter().enumerate().take(tail.len() - 1) {
        if *k {
            keep[far + i] = true;
        }
    }
    let out: Vec<P> = (0..n).filter(|&i| keep[i]).map(|i| poly[i]).collect();
    if out.len() < 3 {
        poly.to_vec()
    } else {
        out
    }
}

/// Drop duplicate points and points that sit exactly on the line between their
/// neighbours. The cap and the wall both walk this ring, so a point has to go
/// from both or from neither: while ear clipping dropped such a point on its
/// own, the cap ended up one edge shorter than the wall around it, and the
/// print showed that as a hole in the surface.
fn clean_ring(poly: &mut Vec<P>) {
    dedupe(poly);
    let mut changed = true;
    while changed && poly.len() > 3 {
        changed = false;
        let n = poly.len();
        for i in 0..n {
            let a = poly[(i + n - 1) % n];
            let b = poly[i];
            let c = poly[(i + 1) % n];
            if cross(a, b, c).abs() <= 1e-9 {
                poly.remove(i);
                changed = true;
                break;
            }
        }
    }
}

fn dedupe(poly: &mut Vec<P>) {
    let mut out: Vec<P> = Vec::with_capacity(poly.len());
    for &p in poly.iter() {
        if out.last().map_or(true, |&l| dist(l, p) >= 1e-9) {
            out.push(p);
        }
    }
    while out.len() > 1 && dist(out[0], out[out.len() - 1]) < 1e-9 {
        out.pop();
    }
    *poly = out;
}

// -------------------------------------------------------------- triangulation --

fn bbox_of(poly: &[P]) -> (f64, f64, f64, f64) {
    let mut bb = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in poly {
        bb.0 = bb.0.min(x);
        bb.1 = bb.1.min(y);
        bb.2 = bb.2.max(x);
        bb.3 = bb.3.max(y);
    }
    bb
}

/// Which rings bound a hole: a ring inside an odd number of others. A box test
/// keeps it cheap for a picture with many areas.
fn classify_holes(polys: &[Vec<P>]) -> Vec<bool> {
    let boxes: Vec<(f64, f64, f64, f64)> = polys.iter().map(|p| bbox_of(p)).collect();
    let reps: Vec<P> = polys
        .iter()
        .map(|p| {
            p.iter().cloned().fold((f64::MAX, f64::MAX), |b, q| {
                if q.0 < b.0 || (q.0 == b.0 && q.1 < b.1) {
                    q
                } else {
                    b
                }
            })
        })
        .collect();
    (0..polys.len())
        .map(|i| {
            let rep = reps[i];
            let depth = (0..polys.len())
                .filter(|&j| {
                    if j == i {
                        return false;
                    }
                    let b = boxes[j];
                    rep.0 >= b.0
                        && rep.0 <= b.2
                        && rep.1 >= b.1
                        && rep.1 <= b.3
                        && point_in_polyline(rep, &polys[j])
                })
                .count();
            depth % 2 == 1
        })
        .collect()
}

/// Triangulate a set of rings under the even-odd rule: outer contours and the
/// holes they enclose, in one triangle list. The area of the triangles equals
/// the area of the filled region.
fn triangulate(rings: &[Vec<P>], is_hole: &[bool]) -> Vec<[P; 3]> {
    let boxes: Vec<(f64, f64, f64, f64)> = rings.iter().map(|r| bbox_of(r)).collect();
    let mut outer: Vec<(usize, f64)> = Vec::new();
    let mut holes: Vec<usize> = Vec::new();
    for (i, ring) in rings.iter().enumerate() {
        if is_hole[i] {
            holes.push(i);
        } else {
            outer.push((i, area(ring).abs()));
        }
    }

    // Each hole belongs to the smallest outer ring that encloses it.
    let mut assigned: Vec<(usize, Vec<usize>)> =
        outer.iter().map(|(i, _)| (*i, Vec::new())).collect();
    for hi in holes {
        let Some(&rep) = rings[hi].first() else {
            continue;
        };
        let b = boxes[hi];
        let mut best: Option<(usize, f64)> = None;
        for (slot, (oi, oa)) in outer.iter().enumerate() {
            let ob = boxes[*oi];
            if b.0 < ob.0 || b.2 > ob.2 || b.1 < ob.1 || b.3 > ob.3 {
                continue; // the hole sticks out of this outer ring
            }
            if point_in_polyline(rep, &rings[*oi]) && best.map_or(true, |(_, ba)| *oa < ba) {
                best = Some((slot, *oa));
            }
        }
        match best {
            Some((slot, _)) => assigned[slot].1.push(hi),
            // A hole with no owner cannot be cut out; treat it as material so
            // nothing disappears from the surface.
            None => assigned.push((hi, Vec::new())),
        }
    }

    let mut out = Vec::new();
    for (oi, hole_indices) in &assigned {
        let mut poly = rings[*oi].clone();
        if area(&poly) < 0.0 {
            poly.reverse();
        }
        let mut my_holes: Vec<Vec<P>> = hole_indices
            .iter()
            .map(|&h| {
                let mut h = rings[h].clone();
                if area(&h) > 0.0 {
                    h.reverse();
                }
                h
            })
            .collect();
        // Bridges are shorter when the widest hole goes first.
        my_holes.sort_by(|a, b| {
            let ax = a.iter().fold(f64::MIN, |m, p| m.max(p.0));
            let bx = b.iter().fold(f64::MIN, |m, p| m.max(p.0));
            bx.total_cmp(&ax)
        });
        let merged = bridge_holes(poly, my_holes);
        ear_clip(merged, &mut out);
    }
    out
}

/// Join every hole to the outer ring with a zero-width bridge, so the whole
/// region becomes one simple polygon that ear clipping can eat.
fn bridge_holes(mut poly: Vec<P>, mut holes: Vec<Vec<P>>) -> Vec<P> {
    for hole in holes.drain(..) {
        if hole.len() < 3 {
            continue;
        }
        // The hole's rightmost point: a ray to the right cannot leave and
        // re-enter the hole there.
        let m = (0..hole.len())
            .fold(0, |best, i| if hole[i].0 > hole[best].0 { i } else { best });
        let mp = hole[m];

        // First edge of the outer ring the ray meets.
        let mut best: Option<(f64, usize)> = None;
        for i in 0..poly.len() {
            let a = poly[i];
            let b = poly[(i + 1) % poly.len()];
            if (a.1 > mp.1) == (b.1 > mp.1) {
                continue;
            }
            let t = (mp.1 - a.1) / (b.1 - a.1);
            let x = a.0 + t * (b.0 - a.0);
            if x >= mp.0 - 1e-12 && best.map_or(true, |(bx, _)| x < bx) {
                best = Some((x, i));
            }
        }
        let Some((xi, edge)) = best else { continue };

        // Of the two ends of that edge, take the one further right; if another
        // vertex sits inside the triangle, take the closer one instead.
        let a = poly[edge];
        let b = poly[(edge + 1) % poly.len()];
        let mut k = if a.0 >= b.0 { edge } else { (edge + 1) % poly.len() };
        let corner = poly[k];
        for (j, &q) in poly.iter().enumerate() {
            if j == k || dist(q, mp) < 1e-12 {
                continue;
            }
            if inside_triangle(q, mp, (xi, mp.1), corner) {
                k = j;
            }
        }

        // Walk out to the hole, all the way round, and back: the two halves of
        // the bridge lie exactly on each other.
        let mut merged = Vec::with_capacity(poly.len() + hole.len() + 4);
        merged.extend_from_slice(&poly[..=k]);
        for t in 0..hole.len() {
            merged.push(hole[(m + t) % hole.len()]);
        }
        merged.push(hole[m]);
        merged.extend_from_slice(&poly[k..]);
        poly = merged;
    }
    poly
}

/// Ear clipping: cut one triangle at a time from a simple, counter-clockwise
/// polygon. A degenerate polygon loses its thinnest vertex instead of looping.
fn ear_clip(mut poly: Vec<P>, out: &mut Vec<[P; 3]>) {
    dedupe(&mut poly);
    if poly.len() < 3 {
        return;
    }
    if area(&poly) < 0.0 {
        poly.reverse();
    }
    // A point on the line between its neighbours adds no area and no ear, so it
    // goes first. Without this a simplified outline spends its whole budget on
    // pseudo-ears and crawls towards the end one vertex at a time.
    let mut i = 0;
    while poly.len() > 3 && i < poly.len() {
        let n = poly.len();
        let a = poly[(i + n - 1) % n];
        let b = poly[i];
        let c = poly[(i + 1) % n];
        if cross(a, b, c).abs() <= 1e-9 {
            poly.remove(i);
            i = 0;
        } else {
            i += 1;
        }
    }
    let mut guard = poly.len() * poly.len() + 16;
    while poly.len() > 3 && guard > 0 {
        guard -= 1;
        let n = poly.len();
        let mut cut = None;
        for i in 0..n {
            let a = poly[(i + n - 1) % n];
            let b = poly[i];
            let c = poly[(i + 1) % n];
            if cross(a, b, c) <= 1e-9 {
                continue; // reflex or flat: not an ear
            }
            let (x0, x1) = (a.0.min(b.0).min(c.0), a.0.max(b.0).max(c.0));
            let (y0, y1) = (a.1.min(b.1).min(c.1), a.1.max(b.1).max(c.1));
            let blocked = poly.iter().any(|&p| {
                p != a
                    && p != b
                    && p != c
                    && p.0 >= x0
                    && p.0 <= x1
                    && p.1 >= y0
                    && p.1 <= y1
                    && inside_triangle(p, a, b, c)
            });
            if !blocked {
                cut = Some((i, [a, b, c]));
                break;
            }
        }
        match cut {
            Some((i, tri)) => {
                out.push(tri);
                poly.remove(i);
            }
            None => {
                // No ear: cut the flattest vertex off with the triangle it
                // forms. Dropping the vertex instead would leave the cap one
                // edge shorter than the wall around it - a real hole in the
                // surface, which is what made a crest report 122 open edges.
                // The triangle is a sliver by construction, so it cannot show.
                let mut worst = 0;
                let mut worst_val = f64::MAX;
                for i in 0..n {
                    let a = poly[(i + n - 1) % n];
                    let b = poly[i];
                    let c = poly[(i + 1) % n];
                    let v = cross(a, b, c).abs();
                    if v < worst_val {
                        worst_val = v;
                        worst = i;
                    }
                }
                let a = poly[(worst + n - 1) % n];
                let b = poly[worst];
                let c = poly[(worst + 1) % n];
                if cross(a, b, c).abs() > 1e-12 {
                    out.push([a, b, c]);
                }
                poly.remove(worst);
            }
        }
    }
    if poly.len() == 3 && cross(poly[0], poly[1], poly[2]).abs() > 1e-12 {
        out.push([poly[0], poly[1], poly[2]]);
    }
}

// ----------------------------------------------------------------------- mesh --

/// One triangle of the mesh: three corners in millimetres, x and y on the bed,
/// z up.
pub type Triangle = [[f64; 3]; 3];

/// A corner rounded to a hundred-thousandth of a millimetre, so two triangles
/// that share a corner share its key - the same rounding the check uses.
fn corner_key(p: [f64; 3]) -> [i64; 3] {
    [
        (p[0] * 100_000.0).round() as i64,
        (p[1] * 100_000.0).round() as i64,
        (p[2] * 100_000.0).round() as i64,
    ]
}

fn edge_key(a: [f64; 3], b: [f64; 3]) -> ([i64; 3], [i64; 3]) {
    let (ka, kb) = (corner_key(a), corner_key(b));
    if ka <= kb {
        (ka, kb)
    } else {
        (kb, ka)
    }
}

/// Split every edge at the corners another triangle puts on it.
///
/// Two colour areas meet along one border, but each is simplified on its own,
/// so one cap may run that border as a single straight edge while its
/// neighbour runs the same line in five. The material is continuous and the
/// volume is exact, yet an edge that serves one triangle only is what a slicer
/// and the check call a hole. Cutting the long edge at those corners makes both
/// sides agree, and the model reports watertight.
fn weld_t_junctions(tris: &mut Vec<Triangle>, colours: &mut Vec<[u8; 3]>) {
    // Six passes: a triangle can carry two open edges, and closing one changes
    // the edges of its neighbours.
    for _ in 0..6 {
        if !weld_one_pass(tris, colours) {
            return;
        }
    }
}

/// One weld pass. Returns whether it split anything, so the caller looks again.
fn weld_one_pass(tris: &mut Vec<Triangle>, colours: &mut Vec<[u8; 3]>) -> bool {
    use std::collections::{HashMap, HashSet};
    // How far off a line a corner may sit and still count as lying on it. A
    // tenth of a micrometre: far below a printer, far above the rounding of a
    // coordinate.
    const EPS: f64 = 1e-4;

    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut seen: HashSet<[i64; 3]> = HashSet::new();
    for t in tris.iter() {
        for &p in t.iter() {
            if seen.insert(corner_key(p)) {
                verts.push(p);
            }
        }
    }

    let mut faces: HashMap<([i64; 3], [i64; 3]), u32> = HashMap::new();
    for t in tris.iter() {
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            *faces.entry(edge_key(t[i], t[j])).or_insert(0) += 1;
        }
    }

    // The open edges: the triangle that owns each one, and where its edge
    // starts in that triangle.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (ti, t) in tris.iter().enumerate() {
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            if faces.get(&edge_key(t[i], t[j])) == Some(&1) {
                open.push((ti, i));
            }
        }
    }
    if open.is_empty() {
        return false;
    }

    let mut plan: HashMap<usize, (usize, Vec<[f64; 3]>)> = HashMap::new();
    for (ti, i) in open {
        if plan.contains_key(&ti) {
            continue; // its other edge waits for the next pass
        }
        let t = tris[ti];
        let (a, b) = (t[i], t[(i + 1) % 3]);
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let len2 = d[0] * d[0] + d[1] * d[1] + d[2] * d[2];
        if len2 <= 1e-12 {
            continue;
        }
        let mut on: Vec<([f64; 3], f64)> = Vec::new();
        for &v in verts.iter() {
            let e = [v[0] - a[0], v[1] - a[1], v[2] - a[2]];
            let t_par = (e[0] * d[0] + e[1] * d[1] + e[2] * d[2]) / len2;
            if t_par <= 1e-6 || t_par >= 1.0 - 1e-6 {
                continue;
            }
            let off = [
                e[0] - t_par * d[0],
                e[1] - t_par * d[1],
                e[2] - t_par * d[2],
            ];
            if (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt() > EPS {
                continue;
            }
            on.push((v, t_par));
        }
        if on.is_empty() {
            continue;
        }
        on.sort_by(|p, q| p.1.partial_cmp(&q.1).unwrap_or(std::cmp::Ordering::Equal));
        on.dedup_by(|p, q| (p.1 - q.1).abs() < 1e-9);
        plan.insert(ti, (i, on.into_iter().map(|(v, _)| v).collect()));
    }
    if plan.is_empty() {
        return false;
    }

    let mut out_tris: Vec<Triangle> = Vec::with_capacity(tris.len() + plan.len() * 2);
    let mut out_cols: Vec<[u8; 3]> = Vec::with_capacity(colours.len() + plan.len() * 2);
    for (ti, t) in tris.iter().enumerate() {
        let colour = colours.get(ti).copied().unwrap_or([0, 0, 0]);
        let (i, pts) = match plan.get(&ti) {
            None => {
                out_tris.push(*t);
                out_cols.push(colour);
                continue;
            }
            Some(p) => (p.0, &p.1),
        };
        // A fan from the corner opposite the edge keeps the winding of the
        // triangle it replaces, so the surface still faces the same way.
        let a = t[i];
        let b = t[(i + 1) % 3];
        let c = t[(i + 2) % 3];
        let mut prev = a;
        for v in pts.iter() {
            if area3(prev, *v, c) > 0.0 {
                out_tris.push([prev, *v, c]);
                out_cols.push(colour);
            }
            prev = *v;
        }
        if area3(prev, b, c) > 0.0 {
            out_tris.push([prev, b, c]);
            out_cols.push(colour);
        }
    }
    *tris = out_tris;
    *colours = out_cols;
    true
}

/// Twice the area of a triangle in 3D, so a degenerate one can be left out.
fn area3(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}

#[derive(Default)]
struct Mesh {
    tris: Vec<Triangle>,
    top: f64,
    bottom: f64,
}

impl Mesh {
    fn add(&mut self, a: [f64; 3], b: [f64; 3], c: [f64; 3]) {
        // A flat triangle carries no surface; leave it out.
        let ux = b[0] - a[0];
        let uy = b[1] - a[1];
        let uz = b[2] - a[2];
        let vx = c[0] - a[0];
        let vy = c[1] - a[1];
        let vz = c[2] - a[2];
        let nx = uy * vz - uz * vy;
        let ny = uz * vx - ux * vz;
        let nz = ux * vy - uy * vx;
        if (nx * nx + ny * ny + nz * nz).sqrt() < 1e-12 {
            return;
        }
        for p in [a, b, c] {
            self.top = self.top.max(p[2]);
            self.bottom = self.bottom.min(p[2]);
        }
        self.tris.push([a, b, c]);
    }

    /// A horizontal cap of a triangulated region. `up` picks the side the
    /// normal points to.
    fn cap(&mut self, tris: &[[P; 3]], z: f64, up: bool) {
        for t in tris {
            let a = [t[0].0, t[0].1, z];
            let b = [t[1].0, t[1].1, z];
            let c = [t[2].0, t[2].1, z];
            if up {
                self.add(a, b, c);
            } else {
                self.add(a, c, b);
            }
        }
    }

    /// The vertical wall around a ring, from `z0` to `z1`.
    ///
    /// The normal points away from the material. Which side that is depends on
    /// two things: which way the ring goes, and whether it bounds a hole. An
    /// outer ring that runs counter-clockwise leaves the material on its left,
    /// a hole that runs counter-clockwise on its right.
    fn wall(&mut self, poly: &[P], z0: f64, z1: f64, is_hole: bool) {
        let n = poly.len();
        if n < 3 || (z1 - z0).abs() < 1e-12 {
            return;
        }
        let outward_right = (area(poly) >= 0.0) != is_hole;
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            if dist(a, b) < 1e-12 {
                continue;
            }
            let a0 = [a.0, a.1, z0];
            let b0 = [b.0, b.1, z0];
            let a1 = [a.0, a.1, z1];
            let b1 = [b.0, b.1, z1];
            // Outward direction of this edge in the plane.
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let (ox, oy) = if outward_right { (dy, -dx) } else { (-dy, dx) };
            // Orientation of the first candidate triangle (a0, b0, a1).
            let nx = (b0[1] - a0[1]) * (a1[2] - a0[2]) - (b0[2] - a0[2]) * (a1[1] - a0[1]);
            let ny = (b0[2] - a0[2]) * (a1[0] - a0[0]) - (b0[0] - a0[0]) * (a1[2] - a0[2]);
            let flip = nx * ox + ny * oy < 0.0;
            if flip {
                self.add(a0, a1, b0);
                self.add(b0, a1, b1);
            } else {
                self.add(a0, b0, a1);
                self.add(b0, b1, a1);
            }
        }
    }

    /// A closed box: the plate under the picture.
    fn box_up(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, z0: f64, z1: f64) {
        let ring = vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
        self.cap(
            &[
                [ring[0], ring[1], ring[2]],
                [ring[0], ring[2], ring[3]],
            ],
            z1,
            true,
        );
        self.cap(
            &[
                [ring[0], ring[1], ring[2]],
                [ring[0], ring[2], ring[3]],
            ],
            z0,
            false,
        );
        self.wall(&ring, z0, z1, false);
    }
}

// --------------------------------------------------------------------- public --

/// Resolve the printed size in millimetres.
///
/// Only one side given: the other follows the picture, so nothing is stretched.
/// Both given: the caller wants those sizes, stretched on purpose. Neither:
/// the longer side becomes `DEFAULT_LONG_SIDE_MM` and the other follows.
pub fn resolve_size(
    w: usize,
    h: usize,
    width_mm: Option<f64>,
    height_mm: Option<f64>,
) -> (f64, f64) {
    let aspect = w.max(1) as f64 / h.max(1) as f64;
    match (width_mm, height_mm) {
        (Some(wm), Some(hm)) => (wm, hm),
        (Some(wm), None) => (wm, wm / aspect),
        (None, Some(hm)) => (hm * aspect, hm),
        (None, None) => {
            if aspect >= 1.0 {
                (DEFAULT_LONG_SIDE_MM, DEFAULT_LONG_SIDE_MM / aspect)
            } else {
                (DEFAULT_LONG_SIDE_MM * aspect, DEFAULT_LONG_SIDE_MM)
            }
        }
    }
}

/// The size a picture gets when the user picks nothing, in millimetres.
pub const DEFAULT_LONG_SIDE_MM: f64 = 100.0;

/// Build the mesh and the report for one picture.
///
/// `layers` are the SVG layers of the picture; `w` and `h` are its pixel size.
#[cfg(test)]
pub fn build(layers: &[Layer], w: usize, h: usize, o: &Options) -> Result<(Vec<Triangle>, Report), String> {
    build_coloured(layers, w, h, o).map(|(tris, _, report)| (tris, report))
}

/// The outline of everything that is not transparent, as closed polylines in
/// image pixels.
///
/// This is the base of a print whose background was removed: the piece is the
/// logo itself, not a plate the size of the picture.
pub fn silhouette_rings(outline: &[Ring]) -> Vec<Vec<P>> {
    outline.iter().map(ring_polyline).collect()
}

/// The same model, with the colour of every triangle.
///
/// An STL carries no colour, but a picture does: the preview paints each area
/// with its own palette colour, so the print looks like the print and not like
/// a blank plate. The body under the areas is a neutral grey.
#[cfg(test)]
pub fn build_coloured(
    layers: &[Layer],
    w: usize,
    h: usize,
    o: &Options,
) -> Result<(Vec<Triangle>, Vec<[u8; 3]>, Report), String> {
    build_coloured_with_base(layers, None, w, h, o)
}

/// As [`build_coloured`], but the body under the areas is the given outline
/// instead of the whole picture.
///
/// `base` is the silhouette of everything that is not transparent, in image
/// pixels (see [`silhouette_rings`]). With `None` the body is the full canvas,
/// which is right for a picture that has no transparency.
pub fn build_coloured_with_base(
    layers: &[Layer],
    base: Option<&[Vec<P>]>,
    w: usize,
    h: usize,
    o: &Options,
) -> Result<(Vec<Triangle>, Vec<[u8; 3]>, Report), String> {
    /// The body: a light grey, like the filament most people have.
    const BODY: [u8; 3] = [214, 212, 206];
    if w == 0 || h == 0 {
        return Err("the picture has no pixels".to_string());
    }
    if !o.width_mm.is_finite() || o.width_mm <= 0.0 || !o.height_mm.is_finite() || o.height_mm <= 0.0
    {
        return Err("width and height must be positive millimetres".to_string());
    }
    if !o.thickness_mm.is_finite() || o.thickness_mm <= 0.0 {
        return Err("thickness must be positive millimetres".to_string());
    }
    if !o.step_mm.is_finite() || o.step_mm <= 0.0 {
        return Err("the step between two areas must be positive".to_string());
    }
    // An open cubic chain would extrude into a leaking wall.
    if let Some(d) = crate::threed::find_open_rings(layers).first() {
        return Err(format!(
            "cannot print this picture: {}; press Re-trace or raise the fit error",
            d.detail()
        ));
    }

    let sx = o.width_mm / w as f64;
    let sy = o.height_mm / h as f64;
    // Image y points down; the model's y points up, so the front face reads
    // correctly when it lies on the print bed. A traced outline can sit half a
    // pixel outside the picture, so the result is held inside the plate: the
    // print is exactly as wide and tall as the user asked.
    let map = |p: P| {
        (
            (p.0 * sx).clamp(0.0, o.width_mm),
            ((h as f64 - p.1) * sy).clamp(0.0, o.height_mm),
        )
    };
    let mirror_x = |p: P| (o.width_mm - p.0, p.1);

    let mut mesh = Mesh::default();
    let tol = (o.width_mm.min(o.height_mm) / 6000.0).max(0.002);
    let mut colours: Vec<[u8; 3]> = Vec::new();
    // Every kept ring, with its pixel area and centre. The base of a print with
    // a removed background is matched to these, so the base wall and the colour
    // wall share the exact same polyline instead of two nearly equal ones.
    let mut ring_shapes: Vec<(f64, (f64, f64), Vec<P>, [u8; 3])> = Vec::new();
    if base.is_none() {
        // Plate: the whole picture, so separate letters stay one object. It is
        // the first part of the model, the one the projection shows as body.
        mesh.box_up(0.0, 0.0, o.width_mm, o.height_mm, 0.0, o.thickness_mm);
        colours.resize(mesh.tris.len(), BODY);
    }

    let started = std::time::Instant::now();
    let mut cap_time = std::time::Duration::ZERO;
    let mut rings_seen = 0usize;
    let mut used_layers = 0usize;
    let mut dropped = 0usize;
    let mut thin = 0usize;
    let mut thinnest_mm = 0.0f64;
    for (i, layer) in layers.iter().enumerate() {
        // A ring that carries no contour, or one too small to print, is left
        // out: a noisy photo has tens of thousands of them, and no nozzle could
        // lay them down anyway.
        let layer_started = std::time::Instant::now();
        let mut rings: Vec<Vec<P>> = Vec::new();
        for ring in &layer.rings {
            // The cheap area test comes first, so a photo pays for the curves
            // it keeps, not for every speck it contains.
            if ring_area_px(ring).abs() * sx * sy < MIN_AREA_MM2 {
                dropped += 1;
                continue;
            }
            let poly = ring_polyline(ring);
            if poly.len() < 3 {
                dropped += 1;
                continue;
            }
            let mapped: Vec<P> = poly.iter().map(|&p| map(p)).collect();
            if area(&mapped).abs() < MIN_AREA_MM2 {
                dropped += 1;
                continue;
            }
            // A quarter of a nozzle is not visible on the print, and it keeps
            // the triangles down to a number a slicer can handle.
            let mut tol = (o.width_mm.min(o.height_mm) / 6000.0).max(0.002);
            let mut simple = simplify_ring(&mapped, tol);
            while simple.len() > MAX_RING_POINTS && tol < 1.0 {
                tol *= 2.0;
                simple = simplify_ring(&mapped, tol);
            }
            clean_ring(&mut simple);
            if simple.len() < 3 {
                dropped += 1;
                continue;
            }
            ring_shapes.push((
                area(&poly).abs(),
                centroid(&poly),
                simple.clone(),
                [layer.color.r, layer.color.g, layer.color.b],
            ));
            // How wide is this area? For a strip the edge length is twice its
            // length, so `2 * area / edges` is the width itself.
            let edge_len = perimeter(&simple);
            if edge_len > 0.0 {
                let width = 2.0 * area(&simple).abs() / edge_len;
                if width < NOZZLE_MM {
                    thin += 1;
                }
                if thinnest_mm == 0.0 || width < thinnest_mm {
                    thinnest_mm = width;
                }
            }
            rings.push(simple);
        }
        if rings.is_empty() {
            continue;
        }
        if rings_seen + rings.len() > MAX_RINGS {
            return Err(format!(
                "this picture has more than {} printable areas - that is a photo, not a logo. \
                 Raise --min-area, lower the colour count, or print a simpler picture",
                MAX_RINGS
            ));
        }
        used_layers += 1;
        rings_seen += rings.len();
        if std::env::var_os("PNG2SVG_TIMING").is_some() {
            eprintln!(
                "stl layer {}: {} of {} rings kept in {:.0} ms",
                i,
                rings.len(),
                layer.rings.len(),
                layer_started.elapsed().as_secs_f64() * 1000.0
            );
        }
        let caps_started = std::time::Instant::now();
        let holes = classify_holes(&rings);
        let caps = triangulate(&rings, &holes);
        cap_time += caps_started.elapsed();
        if caps.is_empty() {
            continue;
        }
        let step = (i as f64 + 1.0) * o.step_mm;
        let top = o.thickness_mm + step;
        // Front: a raised plate of its own, sitting on the body. Through goes
        // all the way down in one piece, so it has no lid in the middle.
        let low = if o.back == BackSide::Through {
            -step
        } else {
            o.thickness_mm
        };
        let tint = [layer.color.r, layer.color.g, layer.color.b];
        mesh.cap(&caps, top, true);
        mesh.cap(&caps, low, false);
        for (r, &hole) in rings.iter().zip(holes.iter()) {
            mesh.wall(r, low, top, hole);
        }
        colours.resize(mesh.tris.len(), tint);
        // Back: nothing, the same picture again, or the same picture straight
        // through.
        match o.back {
            BackSide::Flat => {}
            BackSide::Mirror => {
                // A second, mirrored plate on the underside, closed on its own.
                let back_rings: Vec<Vec<P>> = rings
                    .iter()
                    .map(|r| r.iter().map(|&p| mirror_x(p)).collect())
                    .collect();
                // Mirroring does not change which ring is a hole.
                let back_caps = triangulate(&back_rings, &holes);
                let low = -step;
                let tint = [layer.color.r, layer.color.g, layer.color.b];
                mesh.cap(&back_caps, low, false);
                mesh.cap(&back_caps, 0.0, true);
                for (r, &hole) in back_rings.iter().zip(holes.iter()) {
                    mesh.wall(r, low, 0.0, hole);
                }
                colours.resize(mesh.tris.len(), tint);
            }
            // Already one closed tube from `low` to `top`.
            BackSide::Through => {}
        }
    }

    // The body: the whole picture when it has no transparency, otherwise the
    // outline of what is left. A logo with its background removed must print as
    // the logo, not as a plate the size of the canvas.
    let mut base_polys: Vec<Vec<P>> = Vec::new();
    let mut base_colors: Vec<[u8; 3]> = Vec::new();
    if let Some(rings) = base {
        let mut used: std::collections::HashSet<usize> = std::collections::HashSet::new();
        for ring in rings {
            let a = area(ring).abs();
            let c = centroid(ring);
            let mut best: Option<(f64, usize)> = None;
            for (idx, (ra, rc, _, _)) in ring_shapes.iter().enumerate() {
                let ratio = (a - ra).abs() / a.max(*ra).max(1e-9);
                let d = ((c.0 - rc.0).powi(2) + (c.1 - rc.1).powi(2)).sqrt();
                if ratio < 0.02 && d < 2.0 {
                    let score = ratio + d / 100.0;
                    if best.map_or(true, |(s, _)| score < s) {
                        best = Some((score, idx));
                    }
                }
            }
            if let Some((_, idx)) = best {
                if used.insert(idx) {
                    base_polys.push(ring_shapes[idx].2.clone());
                    base_colors.push(ring_shapes[idx].3);
                }
            } else {
                // No colour ring matches: map and simplify the silhouette itself.
                let mapped: Vec<P> = ring.iter().map(|&p| map(p)).collect();
                if area(&mapped).abs() < MIN_AREA_MM2 {
                    continue;
                }
                let mut simple = simplify_ring(&mapped, tol);
                clean_ring(&mut simple);
                if simple.len() >= 3 {
                    base_polys.push(simple);
                    base_colors.push(BODY);
                }
            }
        }
    }
    if base_polys.is_empty() {
        if base.is_some() {
            // The silhouette had no ring left: fall back to the full plate.
            mesh.box_up(0.0, 0.0, o.width_mm, o.height_mm, 0.0, o.thickness_mm);
        }
        colours.resize(mesh.tris.len(), BODY);
    } else if o.back == BackSide::Through {
        // In `Through` mode every colour layer already runs from `-step` to
        // `thickness_mm + step`, so emitting an extra silhouette base at
        // `0..thickness_mm` would create an internal cap and overlapping walls.
    } else {
        // The base belongs to the colour that owns its outline, not to a
        // separate body: its bottom cap and side walls join that colour's own
        // bottom cap at `thickness_mm`, so the union is closed without a
        // duplicate cap that the weld pass would tear apart.
        let holes = classify_holes(&base_polys);
        let caps = triangulate(&base_polys, &holes);
        let main = base_polys
            .iter()
            .enumerate()
            .max_by(|a, b| area(a.1).abs().total_cmp(&area(b.1).abs()))
            .map(|(i, _)| i)
            .unwrap_or(0);
        mesh.cap(&caps, 0.0, false);
        colours.resize(mesh.tris.len(), base_colors[main]);
        for (i, (r, &hole)) in base_polys.iter().zip(holes.iter()).enumerate() {
            mesh.wall(r, 0.0, o.thickness_mm, hole);
            colours.resize(mesh.tris.len(), base_colors[i]);
        }
    }

    // Two colour areas meet along one border, each simplified on its own. Cut
    // the longer side of every such seam at the corners of the other, so the
    // check finds no open edge where the surfaces meet.
    weld_t_junctions(&mut mesh.tris, &mut colours);

    if std::env::var_os("PNG2SVG_TIMING").is_some() {
        eprintln!(
            "stl: {} rings in {:.0} ms, caps+triangles {:.0} ms, {} triangles",
            rings_seen,
            (started.elapsed() - cap_time).as_secs_f64() * 1000.0,
            cap_time.as_secs_f64() * 1000.0,
            mesh.tris.len()
        );
    }
    // The real size of the model, not the canvas: a logo with its background
    // removed is smaller than the picture it came from.
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for t in &mesh.tris {
        for v in t {
            for a in 0..3 {
                lo[a] = lo[a].min(v[a]);
                hi[a] = hi[a].max(v[a]);
            }
        }
    }
    let report = Report {
        width_mm: hi[0] - lo[0],
        height_mm: hi[1] - lo[1],
        bottom_mm: mesh.bottom,
        top_mm: mesh.top,
        layers: used_layers,
        rings: rings_seen,
        dropped,
        thin,
        thinnest_mm,
        triangles: mesh.tris.len(),
        back: o.back,
        mm_per_px_x: sx,
        mm_per_px_y: sy,
    };
    if mesh.tris.is_empty() {
        return Err("nothing to print: every area was empty".to_string());
    }
    colours.resize(mesh.tris.len(), BODY);
    Ok((mesh.tris, colours, report))
}

/// Write a binary STL. A slicer reads it as one object with several surfaces.
pub fn write(path: &Path, tris: &[Triangle]) -> std::io::Result<()> {
    std::fs::write(path, encode(tris))
}

/// The bytes of a binary STL: an 80-byte header, a count, then 50 bytes per
/// triangle.
pub fn encode(tris: &[Triangle]) -> Vec<u8> {
    let header = format!("png2svg {} - one object, {} triangles", crate::cli::VERSION, tris.len());
    let mut out = Vec::with_capacity(84 + tris.len() * 50);
    let mut head = [0u8; 80];
    for (i, b) in header.bytes().take(80).enumerate() {
        head[i] = b;
    }
    out.extend_from_slice(&head);
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for t in tris {
        let n = normal(t);
        for v in [n, t[0], t[1], t[2]] {
            for c in v {
                out.extend_from_slice(&(c as f32).to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

fn normal(t: &Triangle) -> [f64; 3] {
    let u = [t[1][0] - t[0][0], t[1][1] - t[0][1], t[1][2] - t[0][2]];
    let v = [t[2][0] - t[0][0], t[2][1] - t[0][1], t[2][2] - t[0][2]];
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [n[0] / len, n[1] / len, n[2] / len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Rgba;
    use crate::svg::Ring;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Ring {
        Ring::Polygon(vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
    }

    fn layer(rings: Vec<Ring>) -> Layer {
        Layer {
            color: Rgba::new(0, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings,
        }
    }

    fn opts() -> Options {
        Options {
            width_mm: 10.0,
            height_mm: 10.0,
            thickness_mm: 3.0,
            step_mm: DEFAULT_STEP_MM,
            back: BackSide::Flat,
        }
    }

    /// Summed area of the cap triangles at one height.
    fn cap_area(tris: &[Triangle], z: f64) -> f64 {
        let mut a = 0.0;
        for t in tris {
            let flat = t.iter().all(|p| (p[2] - z).abs() < 1e-9);
            if !flat {
                continue;
            }
            let (p, q, r) = (t[0], t[1], t[2]);
            a += ((q[0] - p[0]) * (r[1] - p[1]) - (r[0] - p[0]) * (q[1] - p[1])).abs() * 0.5;
        }
        a
    }

    #[test]
    fn a_square_becomes_one_plate_and_one_raised_area() {
        // 10 x 10 px picture, half of it one colour, printed 10 x 10 mm.
        let rings = vec![square(0.0, 0.0, 10.0, 10.0)];
        let (tris, report) = build(&[layer(rings)], 10, 10, &opts()).unwrap();
        assert_eq!(report.layers, 1);
        assert_eq!(report.rings, 1);
        // Plate: 2 caps + 4 walls x 2 = 12. Area: the same 12 on top of it.
        assert_eq!(report.triangles, 12 + 12);
        assert!((report.top_mm - (3.0 + DEFAULT_STEP_MM)).abs() < 1e-12);
        assert_eq!(report.bottom_mm, 0.0);
        // The area covers the whole picture, so its cap equals the plate's.
        assert!((cap_area(&tris, 3.0 + DEFAULT_STEP_MM) - 100.0).abs() < 1e-9);
    }


    #[test]
    fn a_bar_narrower_than_the_nozzle_is_named() {
        // 1 px = 1 mm here, so this bar is 0.2 mm wide: no nozzle can lay it
        // down on its own, and the report says so.
        let thin = vec![square(2.0, 2.0, 2.2, 8.0)];
        let (_t, report) = build(&[layer(thin)], 10, 10, &opts()).unwrap();
        assert_eq!(report.thin, 1, "the 0.2 mm bar is thin");
        assert!(
            (report.thinnest_mm - 0.19).abs() < 0.02,
            "the width of a strip is 2 * area / edges: {}",
            report.thinnest_mm
        );
        assert!(
            report.report_lines().iter().any(|l| l.contains("thin areas")),
            "the report names it: {:?}",
            report.report_lines()
        );

        // A 2 mm bar is fine, and nothing is reported.
        let wide = vec![square(2.0, 2.0, 4.0, 8.0)];
        let (_t, report) = build(&[layer(wide)], 10, 10, &opts()).unwrap();
        assert_eq!(report.thin, 0);
        assert!(!report
            .report_lines()
            .iter()
            .any(|l| l.contains("thin areas")));
    }

    #[test]
    fn two_areas_that_share_a_border_leave_no_open_edge() {
        // The right area splits the shared border in two, the left one keeps it
        // as a single edge. Nothing leaks - the two caps meet along the line -
        // but the edge count called it a hole until the seam was welded.
        let left = Ring::Polygon(vec![(0.0, 0.0), (5.0, 0.0), (5.0, 10.0), (0.0, 10.0)]);
        let right = Ring::Polygon(vec![
            (5.0, 0.0),
            (5.0, 5.0),
            (5.0, 10.0),
            (10.0, 10.0),
            (10.0, 0.0),
        ]);
        let (tris, _r) = build(&[layer(vec![left]), layer(vec![right])], 10, 10, &opts()).unwrap();
        let c = crate::meshcheck::check(&tris);
        assert_eq!(c.open_edges, 0, "{}", c.summary());
    }

    #[test]
    fn a_flat_point_on_an_edge_leaves_no_hole() {
        // The cap and the wall walk the same ring, so a point exactly on the
        // line between its neighbours has to leave both. While ear clipping
        // dropped such a point on its own, the cap came out one edge shorter
        // than the wall and the check reported open edges on a solid print.
        let ring = Ring::Polygon(vec![
            (0.0, 0.0),
            (5.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
        ]);
        let (tris, _r) = build(&[layer(vec![ring])], 10, 10, &opts()).unwrap();
        let c = crate::meshcheck::check(&tris);
        assert_eq!(c.open_edges, 0, "{}", c.summary());
        assert!((cap_area(&tris, 3.0 + DEFAULT_STEP_MM) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_hole_is_cut_out_of_the_cap() {
        let rings = vec![square(0.0, 0.0, 10.0, 10.0), square(3.0, 3.0, 6.0, 6.0)];
        let (tris, _r) = build(&[layer(rings)], 10, 10, &opts()).unwrap();
        let z = 3.0 + DEFAULT_STEP_MM;
        assert!(
            (cap_area(&tris, z) - (100.0 - 9.0)).abs() < 1e-9,
            "hole must be missing from the cap: {}",
            cap_area(&tris, z)
        );
    }

    #[test]
    fn layers_rise_one_step_after_the_other() {
        let layers = vec![
            layer(vec![square(0.0, 0.0, 10.0, 10.0)]),
            layer(vec![square(2.0, 2.0, 5.0, 5.0)]),
        ];
        let (_t, report) = build(&layers, 10, 10, &opts()).unwrap();
        assert_eq!(report.layers, 2);
        assert!(
            (report.top_mm - (3.0 + 2.0 * DEFAULT_STEP_MM)).abs() < 1e-12,
            "the second layer sits one step higher: {}",
            report.top_mm
        );
    }

    #[test]
    fn the_three_backs_differ_in_the_z_range() {
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0)])];

        let flat = Options::default();
        let (_t, r) = build(&layers, 10, 10, &Options { width_mm: 10.0, height_mm: 10.0, ..flat.clone() }).unwrap();
        assert_eq!(r.bottom_mm, 0.0, "a flat back stays at z = 0");

        let (_t, mirror) = build(
            &layers,
            10,
            10,
            &Options { back: BackSide::Mirror, width_mm: 10.0, height_mm: 10.0, ..flat.clone() },
        )
        .unwrap();
        assert!(mirror.bottom_mm < -1e-9, "the mirrored back rises below the plate");

        let (_t, through) = build(
            &layers,
            10,
            10,
            &Options { back: BackSide::Through, width_mm: 10.0, height_mm: 10.0, ..flat.clone() },
        )
        .unwrap();
        assert!(
            (through.bottom_mm - mirror.bottom_mm).abs() < 1e-12,
            "both go as deep; only the footprint is mirrored"
        );
    }

    /// Edges that no second triangle shares: a closed surface has none.
    fn open_edges(tris: &[Triangle]) -> usize {
        use std::collections::HashMap;
        let key = |p: &[f64; 3]| {
            (
                (p[0] * 1e6).round() as i64,
                (p[1] * 1e6).round() as i64,
                (p[2] * 1e6).round() as i64,
            )
        };
        let mut edges: HashMap<_, usize> = HashMap::new();
        for t in tris {
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                let (p, q) = (key(&t[a]), key(&t[b]));
                let k = if p <= q { (p, q) } else { (q, p) };
                *edges.entry(k).or_insert(0) += 1;
            }
        }
        edges.values().filter(|v| *v % 2 == 1).count()
    }

    #[test]
    fn every_back_gives_a_closed_surface() {
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0), square(3.0, 3.0, 6.0, 6.0)])];
        for back in [BackSide::Flat, BackSide::Mirror, BackSide::Through] {
            let o = Options {
                width_mm: 10.0,
                height_mm: 10.0,
                back,
                ..Options::default()
            };
            let (tris, _r) = build(&layers, 10, 10, &o).unwrap();
            assert_eq!(open_edges(&tris), 0, "{} back must be watertight", back.name());
        }
    }

    #[test]
    fn a_mirrored_back_is_mirrored_in_x() {
        // A colour only on the left: the back must carry it on the right.
        let layers = vec![layer(vec![square(0.0, 0.0, 2.0, 10.0)])];
        let o = Options {
            width_mm: 10.0,
            height_mm: 10.0,
            back: BackSide::Mirror,
            ..Options::default()
        };
        let (tris, _r) = build(&layers, 10, 10, &o).unwrap();
        let low = -DEFAULT_STEP_MM;
        let mut min_x = f64::MAX;
        let mut max_x = f64::MIN;
        for t in &tris {
            for p in t {
                if (p[2] - low).abs() < 1e-9 {
                    min_x = min_x.min(p[0]);
                    max_x = max_x.max(p[0]);
                }
            }
        }
        assert!(min_x >= 8.0 - 1e-9, "back cap must sit on the right: {min_x}");
        assert!(max_x <= 10.0 + 1e-9);
    }

    #[test]
    fn a_stretched_picture_reports_both_scales() {
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0)])];
        let o = Options {
            width_mm: 20.0,
            height_mm: 5.0,
            ..Options::default()
        };
        let (_t, r) = build(&layers, 10, 10, &o).unwrap();
        assert!((r.mm_per_px_x - 2.0).abs() < 1e-12);
        assert!((r.mm_per_px_y - 0.5).abs() < 1e-12);
    }

    #[test]
    fn the_front_reads_the_right_way_up() {
        // Image row 0 is the top. A colour in the top row must sit at the high
        // y after the flip.
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 1.0)])];
        let (tris, _r) = build(&layers, 10, 10, &opts()).unwrap();
        let z = 3.0 + DEFAULT_STEP_MM;
        let ys: Vec<f64> = tris
            .iter()
            .filter(|t| t.iter().all(|p| (p[2] - z).abs() < 1e-9))
            .flat_map(|t| t.iter().map(|p| p[1]))
            .collect();
        assert!(!ys.is_empty());
        assert!(
            ys.iter().cloned().fold(f64::MAX, f64::min) >= 9.0 - 1e-9,
            "the top row ends up at y = 9..10 mm: {ys:?}"
        );
    }

    #[test]
    fn an_open_chain_is_refused() {
        let mut chain = Vec::new();
        let pts = [(0.0, 0.0), (5.0, 0.0), (5.0, 5.0)];
        for i in 0..3 {
            let (a, b) = (pts[i], pts[(i + 1) % 3]);
            let mut c = [
                crate::curve::Pt::new(a.0, a.1),
                crate::curve::Pt::new(a.0, a.1),
                crate::curve::Pt::new(b.0, b.1),
                crate::curve::Pt::new(b.0, b.1),
            ];
            if i == 2 {
                c[3] = crate::curve::Pt::new(4.0, 4.0); // does not close
            }
            chain.push(c);
        }
        let err = build(&[layer(vec![Ring::Cubic(chain)])], 10, 10, &opts()).unwrap_err();
        assert!(err.contains("open"), "{err}");
    }

    /// Signed volume of the triangle soup (divergence theorem). Positive means
    /// every shell faces outwards, which is what a slicer reads as solid.
    fn volume(tris: &[Triangle]) -> f64 {
        let mut v = 0.0;
        for t in tris {
            let (a, b, c) = (t[0], t[1], t[2]);
            v += a[0] * (b[1] * c[2] - b[2] * c[1])
                - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]);
        }
        v / 6.0
    }

    #[test]
    fn every_surface_faces_outwards() {
        // A donut: plate plus a ring area with a hole. The volume must be the
        // plate plus the raised area, so no wall may face inwards.
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0), square(3.0, 3.0, 6.0, 6.0)])];
        let (tris, _r) = build(&layers, 10, 10, &opts()).unwrap();
        let expected = 100.0 * 3.0 + (100.0 - 9.0) * DEFAULT_STEP_MM;
        let got = volume(&tris);
        assert!(
            (got - expected).abs() < 1e-6,
            "volume {got} should be {expected}"
        );
    }

    #[test]
    fn the_size_keeps_the_picture_unless_both_sides_are_given() {
        // 400 x 200 px: wider than tall.
        let (w, h) = resolve_size(400, 200, None, None);
        assert!((w - 100.0).abs() < 1e-12 && (h - 50.0).abs() < 1e-12);
        let (w, h) = resolve_size(400, 200, Some(60.0), None);
        assert!((w - 60.0).abs() < 1e-12 && (h - 30.0).abs() < 1e-12, "height follows");
        let (w, h) = resolve_size(400, 200, None, Some(30.0));
        assert!((w - 60.0).abs() < 1e-12 && (h - 30.0).abs() < 1e-12);
        let (w, h) = resolve_size(400, 200, Some(60.0), Some(60.0));
        assert!((w - 60.0).abs() < 1e-12 && (h - 60.0).abs() < 1e-12, "stretched on purpose");
        // Tall pictures take the height.
        let (w, h) = resolve_size(200, 400, None, None);
        assert!((h - 100.0).abs() < 1e-12 && (w - 50.0).abs() < 1e-12);
    }


    #[test]
    fn bad_options_are_refused() {
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0)])];
        assert!(build(&layers, 10, 10, &Options { width_mm: 0.0, ..opts() }).is_err());
        assert!(build(&layers, 10, 10, &Options { thickness_mm: -1.0, ..opts() }).is_err());
        assert!(build(&layers, 0, 0, &opts()).is_err());
    }

    #[test]
    fn the_written_file_has_a_binary_stl_header() {
        let layers = vec![layer(vec![square(0.0, 0.0, 10.0, 10.0)])];
        let (tris, report) = build(&layers, 10, 10, &opts()).unwrap();
        let dir = std::env::temp_dir().join(format!("png2svg-stl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("one.stl");
        write(&path, &tris).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 84 + report.triangles * 50);
        let count = u32::from_le_bytes(bytes[80..84].try_into().unwrap()) as usize;
        assert_eq!(count, report.triangles);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dense_outline_is_simplified_within_the_tolerance() {
        // A circle sampled every 0.1 degree: 3600 points, all within a hair of
        // the circle. Plenty of them are not needed for a print.
        let ring: Vec<(f64, f64)> = (0..3600)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / 3600.0;
                (5.0 + 4.0 * a.cos(), 5.0 + 4.0 * a.sin())
            })
            .collect();
        let before = area(&ring).abs();
        let after = simplify_ring(&ring, 0.01);
        assert!(
            after.len() < ring.len() / 4,
            "a smooth circle needs far fewer points: {} of {}",
            after.len(),
            ring.len()
        );
        let after_area = area(&after).abs();
        assert!(
            (after_area - before).abs() / before < 0.002,
            "the shape must stay: {before} -> {after_area}"
        );
    }

    #[test]
    fn areas_too_small_to_print_are_left_out() {
        // 10 x 10 mm from 1000 px: one pixel is 0.01 mm, so a 100 x 100 px
        // square is 1 mm2 and a 2 x 2 px dot is 0.0004 mm2.
        let layers = vec![layer(vec![
            square(0.0, 0.0, 800.0, 800.0),
            square(1.0, 1.0, 3.0, 3.0),
        ])];
        let (_t, report) = build(&layers, 1000, 1000, &opts()).unwrap();
        assert_eq!(report.dropped, 1);
        assert_eq!(report.rings, 1);
        assert!(report.report_lines().iter().any(|l| l.contains("dropped")));
    }

    #[test]
    fn a_photo_with_too_many_areas_is_refused_with_a_hint() {
        // One square millimetre each (100 px at 0.01 mm/px), on a grid that
        // stays inside the print, and one more of them than a print can carry.
        let mut rings = Vec::new();
        for i in 0..(MAX_RINGS + 1) {
            let x = (i % 300) as f64 * 200.0;
            let y = (i / 300) as f64 * 200.0;
            rings.push(square(x, y, x + 100.0, y + 100.0));
        }
        let big = Options {
            width_mm: 1000.0,
            height_mm: 1000.0,
            ..opts()
        };
        let err = build(&[layer(rings)], 100_000, 100_000, &big).unwrap_err();
        assert!(err.contains("min-area"), "the message must say what to do: {err}");
    }

    #[test]
    fn a_removed_background_prints_as_the_logo_not_the_canvas() {
        let (w, h) = (100usize, 100usize);
        let mut labels = vec![-1i32; w * h];
        for y in 30..70 {
            for x in 30..70 {
                labels[y * w + x] = 0;
            }
        }
        let palette = vec![Rgba::new(200, 30, 30, 255)];
        let cfg = crate::cli::Config::default();
        let layers = crate::pipeline::build_layers_from(&labels, &palette, w, h, None, &cfg);
        let base = silhouette_rings(&crate::pipeline::silhouette(&labels, &palette, w, h, None, &cfg));
        let o = Options {
            width_mm: 100.0,
            height_mm: 100.0,
            ..opts()
        };
        let (tris, _, _) = build_coloured_with_base(&layers, Some(&base), w, h, &o).unwrap();
        let check = crate::meshcheck::check(&tris);
        assert_eq!(check.open_edges, 0, "the silhouette base must close the print");
        // 40 px of 100 is 40 mm: the print is the logo, not the 100 mm canvas.
        assert!(
            (check.size_mm[0] - 40.0).abs() < 1.0 && (check.size_mm[1] - 40.0).abs() < 1.0,
            "size {:?}",
            check.size_mm
        );
        // Without transparency the full canvas is still the body.
        let (tris, _, _) = build_coloured(&layers, w, h, &o).unwrap();
        let check = crate::meshcheck::check(&tris);
        assert!((check.size_mm[0] - 100.0).abs() < 1e-6, "size {:?}", check.size_mm);
    }

    #[test]
    fn ownerless_holes_are_kept_as_material() {
        let ring = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let tris = triangulate(&[ring], &[true]);
        let tri_area: f64 = tris
            .iter()
            .map(|[a, b, c]| ((b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1)).abs() * 0.5)
            .sum();
        assert!((tri_area - 100.0).abs() < 1e-9, "area {tri_area}");
    }

    #[test]
    fn empty_hole_ring_does_not_panic() {
        let outer = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let tris = triangulate(&[outer, Vec::new()], &[false, true]);
        assert_eq!(tris.len(), 2);
    }

    #[test]
    fn removed_background_with_through_back_has_no_internal_cap() {
        let (w, h) = (100usize, 100usize);
        let mut labels = vec![-1i32; w * h];
        for y in 30..70 {
            for x in 30..70 {
                labels[y * w + x] = 0;
            }
        }
        let palette = vec![Rgba::new(200, 30, 30, 255)];
        let cfg = crate::cli::Config::default();
        let layers = crate::pipeline::build_layers_from(&labels, &palette, w, h, None, &cfg);
        let base = silhouette_rings(&crate::pipeline::silhouette(&labels, &palette, w, h, None, &cfg));
        let o = Options {
            width_mm: 100.0,
            height_mm: 100.0,
            back: BackSide::Through,
            ..opts()
        };
        let (tris, _, _) = build_coloured_with_base(&layers, Some(&base), w, h, &o).unwrap();
        let check = crate::meshcheck::check(&tris);
        assert_eq!(check.open_edges, 0, "{}", check.summary());
        assert!(
            !tris.iter().any(|t| t.iter().all(|p| p[2].abs() < 1e-9)),
            "Through mode must not add a duplicate base cap at z = 0"
        );
    }

    #[test]
    fn back_names_round_trip() {
        for b in [BackSide::Flat, BackSide::Mirror, BackSide::Through] {
            assert_eq!(BackSide::from_name(b.name()), Some(b));
        }
        assert_eq!(BackSide::from_name("standard"), Some(BackSide::Flat));
        assert_eq!(BackSide::from_name("nope"), None);
    }
}
