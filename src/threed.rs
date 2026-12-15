//! 3D-target preparation: physical units, nonzero winding, defect checks.
//!
//! Everything the 3D pipeline needs beyond the screen writer lives here; see
//! `docs/SVG-3D.md` (research) for the reasoning. In short:
//!
//! * **Physical units.** 1 mm = 96/25.4 px = 3.7795 px. The `viewBox` stays in
//!   image pixels (geometry untouched); the root element's `width`/`height`
//!   carry millimetres, so Blender and slicers see a real size instead of raw
//!   user units interpreted in a metre scene.
//! * **Nonzero winding.** The tracer winds every ring the same way, which is
//!   correct under `evenodd` but wrong under `nonzero`. Rings are classified by
//!   even-odd nesting; holes are reversed so `nonzero` hollows them out.
//! * **Defects.** Open cubic chains (end != start), degenerate rings and
//!   self-intersecting rings are rejected with a clear error instead of being
//!   silently extruded into a non-manifold mesh.
//! * **Warnings.** Walls thinner than the nozzle are reported.
//! * **Flattening.** `flatness > 0` converts Bezier chains to polygons within
//!   a pixel tolerance, for consumers that dislike curve segments.

// Parts of this module's surface (unit helpers, defect descriptions, the
// document seam) are consumed by the CLI integration and the tests below
// rather than by other modules of the crate, so the binary-only dead-code
// lint is relaxed here instead of at every item.
#![allow(dead_code)]

use crate::cli::Target3dOptions;
use crate::curve::{self, Cubic};
use crate::svg::{self, FillRule, Layer, Options as SvgOptions, RenderStyle, Ring};

/// 1 mm in CSS pixels: 96/25.4 = 3.7795275590551185.
pub const PX_PER_MM: f64 = 96.0 / 25.4;
/// 1 px in millimetres: 25.4/96 = 0.2645833333333333.
pub const MM_PER_PX: f64 = 25.4 / 96.0;
/// Default nozzle diameter for the thin-wall warning (mm).
pub const DEFAULT_NOZZLE_MM: f64 = 0.4;

/// Pixels to millimetres.
pub fn px_to_mm(px: f64) -> f64 {
    px * MM_PER_PX
}

/// Millimetres to pixels.
pub fn mm_to_px(mm: f64) -> f64 {
    mm * PX_PER_MM
}

/// Why a 3D conversion was refused. 3D defaults to fail-loud: a defect that
/// survives into the mesh (open loop, self-intersection) is worse than no file.
#[derive(Clone, Debug)]
pub enum ThreedError {
    /// Image has no pixels.
    EmptyCanvas,
    /// Resolved physical scale is not usable.
    BadScale(String),
    /// `--width-mm` and `--height-mm` disagree with the image aspect ratio.
    AspectMismatch {
        width_px: usize,
        height_px: usize,
        width_mm: f64,
        height_mm: f64,
    },
    /// A cubic chain does not close on itself.
    OpenPath {
        layer: usize,
        ring: usize,
        start: (f64, f64),
        end: (f64, f64),
    },
    /// A ring has fewer than three usable vertices or zero enclosed area.
    DegenerateRing {
        layer: usize,
        ring: usize,
        vertices: usize,
        area: f64,
    },
    /// A ring crosses itself.
    SelfIntersecting {
        layer: usize,
        ring: usize,
        crossings: usize,
    },
}

impl std::fmt::Display for ThreedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThreedError::EmptyCanvas => write!(f, "image has no pixels"),
            ThreedError::BadScale(m) => write!(f, "{}", m),
            ThreedError::AspectMismatch {
                width_px,
                height_px,
                width_mm,
                height_mm,
            } => write!(
                f,
                "--width-mm/--height-mm aspect {:.4} contradicts the image aspect {:.4} \
                 ({}x{} px); pass only one of them and the other is derived",
                width_mm / height_mm,
                *width_px as f64 / *height_px as f64,
                width_px,
                height_px
            ),
            ThreedError::OpenPath {
                layer,
                ring,
                start,
                end,
            } => write!(
                f,
                "layer {} ring {} is open: chain starts at ({}, {}) but ends at ({}, {}); \
                 a 3D loop must close, otherwise the extruded mesh leaks",
                layer, ring, start.0, start.1, end.0, end.1
            ),
            ThreedError::DegenerateRing {
                layer,
                ring,
                vertices,
                area,
            } => write!(
                f,
                "layer {} ring {} is degenerate: {} vertices, enclosed area {:.6}; \
                 a dropped ring is an error in 3D, not a silent simplification",
                layer, ring, vertices, area
            ),
            ThreedError::SelfIntersecting {
                layer,
                ring,
                crossings,
            } => write!(
                f,
                "layer {} ring {} crosses itself {} time(s); self-intersecting \
                 contours break slicers (non-manifold walls)",
                layer, ring, crossings
            ),
        }
    }
}

/// One flagged ring, for the report and for error messages.
pub enum RingDefect {
    /// Cubic chain whose end does not meet its start.
    OpenCubic {
        layer: usize,
        ring: usize,
        start: P,
        end: P,
        gap: f64,
    },
    /// Polygon ring without usable area.
    Degenerate {
        layer: usize,
        ring: usize,
        vertices: usize,
        area: f64,
    },
    /// Ring crossing itself.
    SelfIntersecting {
        layer: usize,
        ring: usize,
        crossings: usize,
    },
}

impl RingDefect {
    /// `(layer, ring)` of the flagged ring.
    pub fn position(&self) -> (usize, usize) {
        match self {
            RingDefect::OpenCubic { layer, ring, .. } => (*layer, *ring),
            RingDefect::Degenerate { layer, ring, .. } => (*layer, *ring),
            RingDefect::SelfIntersecting { layer, ring, .. } => (*layer, *ring),
        }
    }

    /// One-line description, as printed by `--report`.
    pub fn detail(&self) -> String {
        match self {
            RingDefect::OpenCubic { start, end, gap, .. } => format!(
                "open path: starts at ({}, {}) but ends at ({}, {}), gap {:.6} px",
                start.0, start.1, end.0, end.1, gap
            ),
            RingDefect::Degenerate { vertices, area, .. } => format!(
                "degenerate ring: {} vertices, enclosed area {:.6}",
                vertices, area
            ),
            RingDefect::SelfIntersecting { crossings, .. } => {
                format!("{} self-crossing(s)", crossings)
            }
        }
    }
}

/// A wall thinner than the nozzle, in millimetres.
#[derive(Clone, Debug)]
pub struct WallWarn {
    pub layer: usize,
    pub ring_a: usize,
    pub ring_b: usize,
    pub mm: f64,
}

/// What the 3D preparation did, for `--report` / the editor readout.
#[derive(Clone, Debug)]
pub struct ThreedReport {
    pub width_px: usize,
    pub height_px: usize,
    pub width_mm: f64,
    pub height_mm: f64,
    pub mm_per_px: f64,
    pub fill_rule: FillRule,
    pub rings: usize,
    pub holes_reversed: usize,
    pub rings_flattened: usize,
    pub duplicate_nodes_removed: usize,
    pub thin_walls: Vec<WallWarn>,
    pub forced_include_size: bool,
}

impl ThreedReport {
    /// Human-readable lines in the style of `main::print_quality_report`.
    pub fn report_lines(&self) -> Vec<String> {
        let mut v = Vec::new();
        v.push("3d target".to_string());
        v.push(format!(
            "  physical size   : {:.4}mm x {:.4}mm (viewBox 0 0 {} {})",
            self.width_mm, self.height_mm, self.width_px, self.height_px
        ));
        v.push(format!(
            "  scale           : {:.6} mm/px (1 mm = {:.4} px)",
            self.mm_per_px, PX_PER_MM
        ));
        v.push(format!(
            "  fill-rule       : {} ({} hole(s) reversed for nonzero)",
            self.fill_rule.as_str(),
            self.holes_reversed
        ));
        v.push(format!("  rings           : {}", self.rings));
        if self.rings_flattened > 0 {
            v.push(format!(
                "  flattened rings : {} (Bezier -> polygon)",
                self.rings_flattened
            ));
        }
        if self.duplicate_nodes_removed > 0 {
            v.push(format!(
                "  duplicate nodes : {} removed",
                self.duplicate_nodes_removed
            ));
        }
        if self.thin_walls.is_empty() {
            v.push("  thin walls      : none below the nozzle".to_string());
        } else {
            v.push(format!(
                "  thin walls      : {} pair(s) below the nozzle:",
                self.thin_walls.len()
            ));
            for w in &self.thin_walls {
                v.push(format!(
                    "    layer {} rings {}/{}: {:.4}mm",
                    w.layer, w.ring_a, w.ring_b, w.mm
                ));
            }
        }
        v
    }
}

// ----------------------------------------------------------------- geometry --

type P = (f64, f64);

fn tup(p: crate::curve::Pt) -> P {
    (p.x, p.y)
}

fn dist(a: P, b: P) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// Point on a cubic Bezier (Bernstein form).
fn cubic_at(c: &Cubic, t: f64) -> P {
    let mt = 1.0 - t;
    let a = mt * mt * mt;
    let b = 3.0 * mt * mt * t;
    let d = 3.0 * mt * t * t;
    let e = t * t * t;
    (
        a * c[0].x + b * c[1].x + d * c[2].x + e * c[3].x,
        a * c[0].y + b * c[1].y + d * c[2].y + e * c[3].y,
    )
}

/// Dense polyline of a ring, without a closing duplicate. `per_cubic` samples
/// per cubic segment; polygons pass through (minus a closing duplicate).
pub fn ring_polyline(ring: &Ring, per_cubic: usize) -> Vec<P> {
    match ring {
        Ring::Polygon(p) => {
            let mut v = p.clone();
            while v.len() > 1
                && (v[0].0 - v[v.len() - 1].0).abs() < 1e-12
                && (v[0].1 - v[v.len() - 1].1).abs() < 1e-12
            {
                v.pop();
            }
            v
        }
        Ring::Cubic(chain) => {
            let per = per_cubic.max(4);
            let mut out = Vec::with_capacity(chain.len() * per);
            for c in chain {
                for k in 0..per {
                    out.push(cubic_at(c, k as f64 / per as f64));
                }
            }
            out
        }
    }
}

/// Signed area (shoelace) of a ring, from a dense polyline.
pub fn ring_signed_area(ring: &Ring) -> f64 {
    polyline_signed_area(&ring_polyline(ring, 32))
}

fn polyline_signed_area(poly: &[P]) -> f64 {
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

/// Representative interior-ish point of a ring: its leftmost (then lowest)
/// polyline vertex. Being leftmost, a ray cast leftwards from it can never
/// re-enter its own ring, so parity tests against other rings are unambiguous.
fn leftmost_vertex(poly: &[P]) -> Option<P> {
    let mut best = *poly.first()?;
    for &p in &poly[1..] {
        if p.0 < best.0 || (p.0 == best.0 && p.1 < best.1) {
            best = p;
        }
    }
    Some(best)
}

/// Crossing-number point-in-polygon (half-open vertex rule).
fn point_in_polyline(p: P, poly: &[P]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    for i in 0..n {
        let (x1, y1) = poly[i];
        let (x2, y2) = poly[(i + 1) % n];
        let strikes = (y1 > p.1) != (y2 > p.1);
        if strikes && p.0 < (x2 - x1) * (p.1 - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

/// Strict segment intersection (shared endpoints and mere touching do not
/// count), matching `curve::segments_cross`.
fn segments_cross(a1: P, a2: P, b1: P, b2: P) -> bool {
    let d = |p: P, q: P, r: P| (q.0 - p.0) * (r.1 - p.1) - (q.1 - p.1) * (r.0 - p.0);
    let d1 = d(b1, b2, a1);
    let d2 = d(b1, b2, a2);
    let d3 = d(a1, a2, b1);
    let d4 = d(a1, a2, b2);
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// Distance from point `p` to segment `a..b`.
fn point_seg_dist(p: P, a: P, b: P) -> f64 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let len2 = vx * vx + vy * vy;
    let t = if len2 > 1e-18 {
        (((p.0 - a.0) * vx + (p.1 - a.1) * vy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = a.0 + t * vx;
    let cy = a.1 + t * vy;
    ((p.0 - cx).powi(2) + (p.1 - cy).powi(2)).sqrt()
}

fn bbox(poly: &[P]) -> (f64, f64, f64, f64) {
    let mut bb = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for &(x, y) in poly {
        bb.0 = bb.0.min(x);
        bb.1 = bb.1.min(y);
        bb.2 = bb.2.max(x);
        bb.3 = bb.3.max(y);
    }
    bb
}

// ------------------------------------------------------------ winding / holes --

/// Classify rings of one layer as hole (`true`) or outer contour (`false`) by
/// even-odd nesting: a ring is a hole when an odd number of other rings
/// contain its representative vertex.
pub fn classify_holes(rings: &[Ring]) -> Vec<bool> {
    let polys: Vec<Vec<P>> = rings.iter().map(|r| ring_polyline(r, 32)).collect();
    let boxes: Vec<(f64, f64, f64, f64)> = polys.iter().map(|p| bbox(p)).collect();
    let reps: Vec<Option<P>> = polys.iter().map(|p| leftmost_vertex(p)).collect();
    let mut is_hole = vec![false; rings.len()];
    for i in 0..rings.len() {
        let rep = match reps[i] {
            Some(r) => r,
            None => continue,
        };
        let mut depth = 0usize;
        for j in 0..rings.len() {
            if i == j {
                continue;
            }
            // bbox prefilter: the representative must sit inside j's box.
            let b = boxes[j];
            if rep.0 < b.0 || rep.0 > b.2 || rep.1 < b.1 || rep.1 > b.3 {
                continue;
            }
            if point_in_polyline(rep, &polys[j]) {
                depth += 1;
            }
        }
        is_hole[i] = depth % 2 == 1;
    }
    is_hole
}

/// Reverse a ring in place. For cubic chains each curve keeps its geometry;
/// only the traversal direction (and per-curve control point order) flips.
pub fn reverse_ring(ring: &mut Ring) {
    match ring {
        Ring::Polygon(p) => p.reverse(),
        Ring::Cubic(chain) => {
            chain.reverse();
            for c in chain.iter_mut() {
                c.swap(0, 3);
                c.swap(1, 2);
            }
        }
    }
}

/// Wind every outer ring one way and every hole the other, so
/// `fill-rule="nonzero"` hollows holes out. Returns the number of reversed
/// rings (report figures).
pub fn orient_for_nonzero(layers: &mut [Layer]) -> usize {
    let mut reversed = 0usize;
    for layer in layers.iter_mut() {
        if layer.rings.is_empty() {
            continue;
        }
        let holes = classify_holes(&layer.rings);
        // The tracer winds all rings alike, so the outer rings share one sign;
        // the vote only guards against a pathological input.
        let mut outer_sum = 0.0;
        for (i, r) in layer.rings.iter().enumerate() {
            if !holes[i] {
                outer_sum += ring_signed_area(r);
            }
        }
        let want_outer = outer_sum >= 0.0;
        for (i, ring) in layer.rings.iter_mut().enumerate() {
            let a = ring_signed_area(ring);
            if a.abs() < 1e-9 {
                continue; // degenerate rings are rejected by the checks, not here
            }
            let want_positive = if holes[i] { !want_outer } else { want_outer };
            if (a > 0.0) != want_positive {
                reverse_ring(ring);
                reversed += 1;
            }
        }
    }
    reversed
}

// ------------------------------------------------------------------- defects --

/// Crossings of a polygon ring with itself (cyclic, adjacent edges skipped).
pub fn count_polygon_self_intersections(poly: &[P]) -> usize {
    let n = poly.len();
    if n < 4 {
        return 0;
    }
    let mut count = 0usize;
    for i in 0..n {
        let (a1, a2) = (poly[i], poly[(i + 1) % n]);
        for j in (i + 1)..n {
            if j == i + 1 || (i == 0 && j == n - 1) {
                continue; // shares an endpoint with edge i
            }
            let (b1, b2) = (poly[j], poly[(j + 1) % n]);
            if segments_cross(a1, a2, b1, b2) {
                count += 1;
            }
        }
    }
    count
}

/// Self-intersections of any ring: cubic chains via `curve`'s sampler,
/// polygons via the segment test above.
pub fn count_ring_self_intersections(ring: &Ring) -> usize {
    match ring {
        Ring::Polygon(p) => count_polygon_self_intersections(p),
        Ring::Cubic(c) => curve::count_self_intersections(c, 8),
    }
}

/// Gap between the start of the first curve and the end of the last one;
/// `0.0` for polygon rings, which the writer always terminates with `Z`.
pub fn ring_open_gap(ring: &Ring) -> f64 {
    match ring {
        Ring::Polygon(_) => 0.0,
        Ring::Cubic(chain) => match (chain.first(), chain.last()) {
            (Some(f), Some(l)) => dist(tup(f[0]), tup(l[3])),
            _ => 0.0,
        },
    }
}

/// Rings that are not usable contours: cubic chains that do not close and
/// polygons that are too small or carry no area at all.
pub fn find_open_rings(layers: &[Layer]) -> Vec<RingDefect> {
    let mut out = Vec::new();
    for (li, layer) in layers.iter().enumerate() {
        for (ri, ring) in layer.rings.iter().enumerate() {
            match ring {
                Ring::Polygon(p) => {
                    if p.len() < 3 {
                        out.push(RingDefect::Degenerate {
                            layer: li,
                            ring: ri,
                            vertices: p.len(),
                            area: 0.0,
                        });
                    } else {
                        let area = ring_signed_area(ring);
                        if area.abs() < 1e-9 {
                            out.push(RingDefect::Degenerate {
                                layer: li,
                                ring: ri,
                                vertices: p.len(),
                                area,
                            });
                        }
                    }
                }
                Ring::Cubic(chain) => {
                    if chain.is_empty() {
                        out.push(RingDefect::Degenerate {
                            layer: li,
                            ring: ri,
                            vertices: 0,
                            area: 0.0,
                        });
                    } else {
                        let gap = ring_open_gap(ring);
                        if gap > 1e-6 {
                            out.push(RingDefect::OpenCubic {
                                layer: li,
                                ring: ri,
                                start: tup(chain[0][0]),
                                end: tup(chain[chain.len() - 1][3]),
                                gap,
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

/// Rings that cross themselves; each one breaks the extruded mesh.
pub fn find_self_intersecting_rings(layers: &[Layer]) -> Vec<RingDefect> {
    let mut out = Vec::new();
    for (li, layer) in layers.iter().enumerate() {
        for (ri, ring) in layer.rings.iter().enumerate() {
            let crossings = count_ring_self_intersections(ring);
            if crossings > 0 {
                out.push(RingDefect::SelfIntersecting {
                    layer: li,
                    ring: ri,
                    crossings,
                });
            }
        }
    }
    out
}

// ---------------------------------------------------- dedupe + flatten walls --

/// Drop repeated consecutive vertices (cyclic). Returns how many were removed.
/// Cubic chains are continuous by construction, so only polygons are touched.
fn dedupe_ring(ring: &mut Ring) -> usize {
    let poly = match ring {
        Ring::Polygon(p) => p,
        Ring::Cubic(_) => return 0,
    };
    let before = poly.len();
    let mut out: Vec<P> = Vec::with_capacity(poly.len());
    for &q in poly.iter() {
        let dup = out
            .last()
            .map(|&l| dist(l, q) < 1e-9)
            .unwrap_or(false);
        if !dup {
            out.push(q);
        }
    }
    while out.len() > 1 && dist(out[0], out[out.len() - 1]) < 1e-9 {
        out.pop();
    }
    let removed = before - out.len();
    *poly = out;
    removed
}

/// Distance of a control point from the chord, the flatness test.
fn point_line_dist(p: P, a: P, b: P) -> f64 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let len2 = vx * vx + vy * vy;
    if len2 <= 1e-18 {
        return dist(p, a);
    }
    let wx = p.0 - a.0;
    let wy = p.1 - a.1;
    let cross = (wx * vy - wy * vx).abs();
    cross / len2.sqrt()
}

fn flatten_cubic(c: &Cubic, tol: f64, out: &mut Vec<P>, depth: u32) {
    let flat = point_line_dist(tup(c[1]), tup(c[0]), tup(c[3])) <= tol
        && point_line_dist(tup(c[2]), tup(c[0]), tup(c[3])) <= tol;
    if flat || depth >= 20 {
        out.push(tup(c[3]));
        return;
    }
    // de Casteljau split at t = 0.5.
    let p01 = mid(c[0], c[1]);
    let p12 = mid(c[1], c[2]);
    let p23 = mid(c[2], c[3]);
    let p012 = mid(p01, p12);
    let p123 = mid(p12, p23);
    let mid_pt = mid(p012, p123);
    let left = [c[0], p01, p012, mid_pt];
    let right = [mid_pt, p123, p23, c[3]];
    flatten_cubic(&left, tol, out, depth + 1);
    flatten_cubic(&right, tol, out, depth + 1);
}

fn mid(a: crate::curve::Pt, b: crate::curve::Pt) -> crate::curve::Pt {
    crate::curve::Pt::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
}

/// Convert a cubic ring into a polygon ring. Returns `true` when it changed.
fn flatten_ring(ring: &mut Ring, tol: f64) -> bool {
    let chain = match ring {
        Ring::Cubic(c) if !c.is_empty() => c.clone(),
        _ => return false,
    };
    let mut pts: Vec<P> = Vec::with_capacity(chain.len() * 4 + 1);
    pts.push(tup(chain[0][0]));
    for c in &chain {
        flatten_cubic(c, tol, &mut pts, 0);
    }
    *ring = Ring::Polygon(pts);
    true
}

/// Cap the number of samples used for pairwise distance checks.
fn decimate(poly: &[P], max: usize) -> Vec<P> {
    if poly.len() <= max {
        return poly.to_vec();
    }
    let step = (poly.len() + max - 1) / max;
    let mut out: Vec<P> = poly.iter().step_by(step).copied().collect();
    if let Some(&last) = poly.last() {
        if out.last() != Some(&last) {
            out.push(last);
        }
    }
    out
}

/// All segments of a closed polyline, including the wrap-around one.
fn edges_closed(poly: &[P]) -> Vec<(P, P)> {
    let n = poly.len();
    if n < 2 {
        return Vec::new();
    }
    (0..n).map(|i| (poly[i], poly[(i + 1) % n])).collect()
}

/// Ring pairs of one layer closer than `nozzle_mm`, in millimetres. Heuristic:
/// sampled point-to-segment distance with a bounding-box prefilter, so it is
/// fast enough for real images and only ever an approximation of wall width.
pub fn thin_walls(layers: &[Layer], mm_per_px: f64, nozzle_mm: f64) -> Vec<WallWarn> {
    let mut warns = Vec::new();
    if nozzle_mm <= 0.0 || mm_per_px <= 0.0 {
        return warns;
    }
    let thresh_px = nozzle_mm / mm_per_px;
    for (li, layer) in layers.iter().enumerate() {
        let polys: Vec<Vec<P>> = layer.rings.iter().map(|r| ring_polyline(r, 8)).collect();
        let boxes: Vec<(f64, f64, f64, f64)> = polys.iter().map(|p| bbox(p)).collect();
        for i in 0..polys.len() {
            for j in (i + 1)..polys.len() {
                let (ax0, ay0, ax1, ay1) = boxes[i];
                let (bx0, by0, bx1, by1) = boxes[j];
                let dx = (ax0 - bx1).max(bx0 - ax1).max(0.0);
                let dy = (ay0 - by1).max(by0 - ay1).max(0.0);
                if (dx * dx + dy * dy).sqrt() > thresh_px {
                    continue; // boxes alone are farther apart than the nozzle
                }
                let si = decimate(&polys[i], 192);
                let sj = decimate(&polys[j], 192);
                let ei = edges_closed(&si);
                let ej = edges_closed(&sj);
                let mut best = f64::MAX;
                for &p in &si {
                    for &(b1, b2) in &ej {
                        best = best.min(point_seg_dist(p, b1, b2));
                    }
                }
                for &p in &sj {
                    for &(a1, a2) in &ei {
                        best = best.min(point_seg_dist(p, a1, a2));
                    }
                }
                if best < thresh_px {
                    warns.push(WallWarn {
                        layer: li,
                        ring_a: i,
                        ring_b: j,
                        mm: best * mm_per_px, // in the document's own scale
                    });
                }
            }
        }
    }
    warns
}

// ------------------------------------------------------------------ prepare --

/// Resolve the physical scale (mm per pixel) from the CLI options.
fn resolve_mm_per_px(o: &Target3dOptions, w: usize, h: usize) -> Result<f64, ThreedError> {
    let mm_per_px = match (o.width_mm, o.height_mm) {
        (Some(wm), Some(hm)) => {
            let img_aspect = w as f64 / h as f64;
            let req_aspect = wm / hm;
            if (img_aspect - req_aspect).abs() / img_aspect > 0.005 {
                return Err(ThreedError::AspectMismatch {
                    width_px: w,
                    height_px: h,
                    width_mm: wm,
                    height_mm: hm,
                });
            }
            wm / w as f64
        }
        (Some(wm), None) => wm / w as f64,
        (None, Some(hm)) => hm / h as f64,
        (None, None) => o.scale,
    };
    if !mm_per_px.is_finite() || mm_per_px <= 0.0 {
        return Err(ThreedError::BadScale(format!(
            "resolved physical scale {} mm/px is not positive; check --width-mm/--height-mm/--scale",
            mm_per_px
        )));
    }
    Ok(mm_per_px)
}

fn first_defect_error(defects: &[RingDefect]) -> Option<ThreedError> {
    let d = defects.first()?;
    let (layer, ring) = d.position();
    Some(match d {
        RingDefect::OpenCubic { start, end, .. } => ThreedError::OpenPath {
            layer,
            ring,
            start: *start,
            end: *end,
        },
        RingDefect::Degenerate {
            vertices, area, ..
        } => ThreedError::DegenerateRing {
            layer,
            ring,
            vertices: *vertices,
            area: *area,
        },
        RingDefect::SelfIntersecting { crossings, .. } => ThreedError::SelfIntersecting {
            layer,
            ring,
            crossings: *crossings,
        },
    })
}

/// Validate, orient and report on layers for the 3D target and build the
/// writer options. Mutates `layers` (flattening, dedupe, hole reversal), so it
/// must run before `svg::render_styled`.
pub fn prepare(
    layers: &mut [Layer],
    w: usize,
    h: usize,
    o: &Target3dOptions,
) -> Result<(SvgOptions, RenderStyle, ThreedReport), ThreedError> {
    if w == 0 || h == 0 {
        return Err(ThreedError::EmptyCanvas);
    }
    let mm_per_px = resolve_mm_per_px(o, w, h)?;

    // 1. optional Bezier flattening (before any measurement, so the checks
    //    and the warnings see the geometry that is actually written).
    let mut rings_flattened = 0usize;
    if o.flatness > 0.0 {
        for layer in layers.iter_mut() {
            for ring in layer.rings.iter_mut() {
                if flatten_ring(ring, o.flatness) {
                    rings_flattened += 1;
                }
            }
        }
    }

    // 2. drop duplicated nodes (degenerate edges) before measuring.
    let mut duplicate_nodes_removed = 0usize;
    for layer in layers.iter_mut() {
        for ring in layer.rings.iter_mut() {
            duplicate_nodes_removed += dedupe_ring(ring);
        }
    }

    // 3. open paths and degenerate rings are refused up front: silently
    //    extruding a loop that does not close yields a leaking mesh.
    if let Some(e) = first_defect_error(&find_open_rings(layers)) {
        return Err(e);
    }

    // 4. self-intersections: the slicer would have to repair the mesh.
    if let Some(e) = first_defect_error(&find_self_intersecting_rings(layers)) {
        return Err(e);
    }

    // 5. winding: under nonzero, holes must run opposite to their outer ring.
    //    Under evenodd the direction is irrelevant, so nothing is touched.
    let holes_reversed = if o.fill_rule == FillRule::Nonzero {
        orient_for_nonzero(layers)
    } else {
        0
    };

    // 6. thin-wall warnings (report only; the nozzle is not a hard limit).
    let thin = thin_walls(layers, mm_per_px, o.nozzle_mm);

    let rings: usize = layers.iter().map(|l| l.rings.len()).sum();
    let mut opts = SvgOptions {
        width: w,
        height: h,
        precision: o.precision,
        include_size: o.include_size,
        scale: 1.0, // unused in mm mode; RenderStyle carries the physical scale
        background: o.background,
        // 3D output is consumed by slicers, not humans: absolute coordinates
        // keep the file diffable and avoid any doubt about pen state.
        optimize: 0,
        // A slicer builds closed solids; a seam-covering stroke would widen the
        // walls instead of hiding a gap.
        stroke: 0.0,
    };
    // A 3D document without width/height has no physical size at all, which is
    // the very defect this mode exists to fix, so the size attributes stay.
    let forced_include_size = !opts.include_size;
    opts.include_size = true;

    let style = RenderStyle {
        mm_per_px: Some(mm_per_px),
        fill_rule: o.fill_rule,
    };
    let report = ThreedReport {
        width_px: w,
        height_px: h,
        width_mm: w as f64 * mm_per_px,
        height_mm: h as f64 * mm_per_px,
        mm_per_px,
        fill_rule: o.fill_rule,
        rings,
        holes_reversed,
        rings_flattened,
        duplicate_nodes_removed,
        thin_walls: thin,
        forced_include_size,
    };
    Ok((opts, style, report))
}

/// Validate, orient and render layers for the 3D target in one call. This is
/// the seam the pipeline calls when `--target 3d` is active.
pub fn render_document(
    layers: &mut [Layer],
    w: usize,
    h: usize,
    o: &Target3dOptions,
    title: Option<&str>,
) -> Result<(String, ThreedReport), ThreedError> {
    let (opts, style, report) = prepare(layers, w, h, o)?;
    Ok((
        svg::render_styled(layers, &opts, Some(&style), title),
        report,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Config, Target};
    use crate::curve::Pt;

    fn poly(points: &[(f64, f64)]) -> Ring {
        Ring::Polygon(points.to_vec())
    }

    fn layer(rings: Vec<Ring>) -> Layer {
        Layer {
            color: crate::image::Rgba::new(0, 0, 0, 255),
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
            rings,
        }
    }

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Ring {
        poly(&[(x0, y0), (x1, y0), (x1, y1), (x0, y1)])
    }

    /// A closed chain of four straight cubics through the given corners.
    fn cubic_square(corners: &[(f64, f64); 4]) -> Ring {
        let mut chain = Vec::new();
        for i in 0..4 {
            let (a, b) = (corners[i], corners[(i + 1) % 4]);
            chain.push([
                Pt::new(a.0, a.1),
                Pt::new(a.0 * 0.75 + b.0 * 0.25, a.1 * 0.75 + b.1 * 0.25),
                Pt::new(a.0 * 0.25 + b.0 * 0.75, a.1 * 0.25 + b.1 * 0.75),
                Pt::new(b.0, b.1),
            ]);
        }
        Ring::Cubic(chain)
    }

    fn opts_3d(width_mm: Option<f64>, height_mm: Option<f64>) -> Target3dOptions {
        Target3dOptions {
            width_mm,
            height_mm,
            scale: 1.0,
            nozzle_mm: DEFAULT_NOZZLE_MM,
            flatness: 0.0,
            fill_rule: FillRule::Nonzero,
            precision: 2,
            include_size: true,
            background: None,
        }
    }

    // ------------------------------------------------------------- units ----

    #[test]
    fn mm_px_constants_are_exact() {
        // 1 mm = 96/25.4 px = 3.7795 px (CSS reference pixel).
        assert!((PX_PER_MM - 96.0 / 25.4).abs() < 1e-15);
        assert!((mm_to_px(1.0) - 3.7795).abs() < 5e-5, "1 mm must be ~3.7795 px");
        assert!((mm_to_px(1.0) - 3.7795275590551185).abs() < 1e-12);
        assert!((MM_PER_PX - 25.4 / 96.0).abs() < 1e-15);
        assert!((px_to_mm(1.0) - 0.264583).abs() < 1e-6, "1 px must be ~0.264583 mm");
        assert!((px_to_mm(96.0) - 25.4).abs() < 1e-12, "96 px must be 25.4 mm");
        let mm = px_to_mm(37.0);
        assert!((mm_to_px(mm) - 37.0).abs() < 1e-12, "round trip must be exact");
    }

    #[test]
    fn width_mm_derives_viewbox_scaled_size() {
        // 100 px wide, 20 mm wide physically -> 0.2 mm/px, height follows.
        let mut layers = vec![layer(vec![square(0.0, 0.0, 99.0, 49.0)])];
        let (opts, style, report) =
            prepare(&mut layers, 100, 50, &opts_3d(Some(20.0), None)).unwrap();
        assert!((style.mm_per_px.unwrap() - 0.2).abs() < 1e-12);
        assert!((report.width_mm - 20.0).abs() < 1e-12);
        assert!((report.height_mm - 10.0).abs() < 1e-12, "height derives from aspect");
        assert_eq!(opts.width, 100, "viewBox stays in image pixels");
        assert_eq!(opts.height, 50);
        let doc = svg::render_styled(&layers, &opts, Some(&style), None);
        assert!(doc.contains("viewBox=\"0 0 100 50\""), "{doc}");
        assert!(doc.contains("width=\"20mm\" height=\"10mm\""), "{doc}");
        assert!(doc.contains("fill-rule=\"nonzero\""), "{doc}");
    }

    #[test]
    fn scale_fallback_is_mm_per_px() {
        let o = Target3dOptions {
            scale: 2.0,
            ..opts_3d(None, None)
        };
        let mut layers = vec![layer(vec![square(0.0, 0.0, 99.0, 99.0)])];
        let (_opts, style, report) = prepare(&mut layers, 100, 100, &o).unwrap();
        assert!((style.mm_per_px.unwrap() - 2.0).abs() < 1e-12);
        assert!((report.width_mm - 200.0).abs() < 1e-12);
    }

    #[test]
    fn both_mm_flags_must_match_image_aspect() {
        let mut layers = vec![layer(vec![square(0.0, 0.0, 99.0, 99.0)])];
        let err = prepare(&mut layers, 100, 50, &opts_3d(Some(20.0), Some(20.0))).unwrap_err();
        match err {
            ThreedError::AspectMismatch { .. } => {}
            other => panic!("expected aspect mismatch, got {other:?}"),
        }
        // Consistent pair is accepted.
        let mut layers = vec![layer(vec![square(0.0, 0.0, 99.0, 49.0)])];
        let (_o, style, _r) = prepare(&mut layers, 100, 50, &opts_3d(Some(20.0), Some(10.0))).unwrap();
        assert!((style.mm_per_px.unwrap() - 0.2).abs() < 1e-12);
    }

    // ------------------------------------------------------------ winding ----

    #[test]
    fn nesting_classifies_holes() {
        let rings = vec![
            square(0.0, 0.0, 10.0, 10.0),
            square(3.0, 3.0, 7.0, 7.0),
        ];
        assert_eq!(classify_holes(&rings), vec![false, true]);

        let nested = vec![
            square(0.0, 0.0, 10.0, 10.0),
            square(2.0, 2.0, 8.0, 8.0),
            square(4.0, 4.0, 6.0, 6.0),
        ];
        assert_eq!(
            classify_holes(&nested),
            vec![false, true, false],
            "even-odd depth: ring in a hole is an outer contour again"
        );

        let siblings = vec![square(0.0, 0.0, 5.0, 5.0), square(6.0, 6.0, 9.0, 9.0)];
        assert_eq!(classify_holes(&siblings), vec![false, false]);
    }

    #[test]
    fn orient_reverses_holes_only() {
        let mut layers = vec![layer(vec![
            square(0.0, 0.0, 10.0, 10.0),
            square(3.0, 3.0, 7.0, 7.0),
        ])];
        let outer_before = ring_signed_area(&layers[0].rings[0]);
        let hole_before = ring_signed_area(&layers[0].rings[1]);
        assert!(outer_before * hole_before > 0.0, "tracer winds all rings alike");

        let reversed = orient_for_nonzero(&mut layers);
        assert_eq!(reversed, 1, "exactly the hole flips");
        let outer_after = ring_signed_area(&layers[0].rings[0]);
        let hole_after = ring_signed_area(&layers[0].rings[1]);
        assert_eq!(outer_before, outer_after, "outer ring keeps its direction");
        assert!(
            (hole_before > 0.0) != (hole_after > 0.0),
            "hole must now wind opposite to the outer ring"
        );
    }

    #[test]
    fn cubic_ring_reversal_keeps_geometry() {
        let corners = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        let mut ring = cubic_square(&corners);
        let before = ring_polyline(&ring, 64);
        reverse_ring(&mut ring);
        let after = ring_polyline(&ring, 64);
        assert_eq!(before.len(), after.len());
        // Same point set, traversed the other way: offset by one sample per
        // curve (each cubic now starts where the previous one ended).
        for p in &before {
            assert!(
                after.iter().any(|q| dist(*p, *q) < 1e-9),
                "reversed chain must keep every sample point"
            );
        }
        assert!(ring_open_gap(&ring).abs() < 1e-9, "chain stays closed");
    }

    // ------------------------------------------------------------ defects ----

    #[test]
    fn open_cubic_chain_is_detected() {
        let healthy = cubic_square(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]);
        assert_eq!(ring_open_gap(&healthy), 0.0);
        assert!(find_open_rings(&[layer(vec![healthy.clone()])]).is_empty());

        let mut broke = healthy;
        if let Ring::Cubic(chain) = &mut broke {
            chain[3][3] = Pt::new(1.0, 0.0); // end no longer meets the start
        }
        let gap = ring_open_gap(&broke);
        assert!(gap > 0.9, "chain must register as open, gap {gap}");
        let defects = find_open_rings(&[layer(vec![broke.clone()])]);
        assert_eq!(defects.len(), 1);
        assert!(defects[0].detail().contains("open path"), "{}", defects[0].detail());

        // And the 3D path refuses it instead of extruding a leak.
        let mut layers = vec![layer(vec![broke])];
        let err = prepare(&mut layers, 16, 16, &opts_3d(Some(16.0), None)).unwrap_err();
        match err {
            ThreedError::OpenPath { layer, ring, start, end } => {
                assert_eq!((layer, ring), (0, 0));
                assert!((start.0 - 0.0).abs() < 1e-9 && (end.0 - 1.0).abs() < 1e-9);
            }
            other => panic!("expected OpenPath, got {other:?}"),
        }
    }

    #[test]
    fn self_intersecting_ring_is_detected() {
        let figure8 = poly(&[(0.0, 0.0), (10.0, 10.0), (10.0, 0.0), (0.0, 10.0)]);
        assert!(count_polygon_self_intersections(&ring_polyline(&figure8, 8)) > 0);
        assert_eq!(
            count_polygon_self_intersections(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)]),
            0
        );

        // Asymmetric bowtie: it crosses itself once and still encloses area,
        // so only the intersection check can catch it.
        let bowtie = poly(&[(0.0, 0.0), (12.0, 6.0), (12.0, 0.0), (0.0, 3.0)]);
        assert_eq!(count_polygon_self_intersections(&ring_polyline(&bowtie, 8)), 1);
        let mut layers = vec![layer(vec![bowtie])];
        let err = prepare(&mut layers, 16, 16, &opts_3d(Some(16.0), None)).unwrap_err();
        assert!(
            matches!(err, ThreedError::SelfIntersecting { .. }),
            "expected SelfIntersecting, got {err:?}"
        );
    }

    #[test]
    fn degenerate_ring_is_detected() {
        let mut layers = vec![layer(vec![poly(&[(1.0, 1.0), (2.0, 2.0)])])];
        let err = prepare(&mut layers, 16, 16, &opts_3d(Some(16.0), None)).unwrap_err();
        assert!(
            matches!(err, ThreedError::DegenerateRing { .. }),
            "expected DegenerateRing, got {err:?}"
        );
    }

    #[test]
    fn duplicate_nodes_are_removed() {
        let mut layers = vec![layer(vec![poly(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (0.0, 10.0),
        ])])];
        let (_o, _s, report) = prepare(&mut layers, 16, 16, &opts_3d(Some(16.0), None)).unwrap();
        assert_eq!(report.duplicate_nodes_removed, 2);
        if let Ring::Polygon(p) = &layers[0].rings[0] {
            assert_eq!(p.len(), 4, "ring keeps its real corners only");
        } else {
            panic!("expected polygon");
        }
    }

    // ------------------------------------------------------------- flatten ----

    /// The outlines of one colour on nothing.
    fn outlines(mask: &[bool], w: usize, h: usize) -> Vec<Vec<Cubic>> {
        let labels: Vec<i32> = mask.iter().map(|&m| m as i32 - 1).collect();
        let g = crate::outline::Graph::new(&labels, &[crate::image::Rgba::new(0, 0, 0, 255)], w, h, None);
        let arcs = g.smooth(&crate::outline::Fit::default());
        g.rings(1)[0].iter().map(|r| crate::outline::join_cubics(r, &arcs)).collect()
    }

    #[test]
    fn flatten_stays_within_tolerance() {
        // A rasterised disc fitted with the real spline backend.
        let (w, h, r, cx, cy) = (96usize, 96usize, 40.0f64, 48.0, 48.0);
        let mut mask = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 + 0.5 - cx;
                let dy = y as f64 + 0.5 - cy;
                if (dx * dx + dy * dy).sqrt() <= r {
                    mask[y * w + x] = true;
                }
            }
        }
        let chains = outlines(&mask, w, h);
        assert_eq!(chains.len(), 1);
        let mut ring = Ring::Cubic(chains[0].clone());
        let reference = ring_polyline(&ring, 64);
        let tol = 1.0;
        assert!(flatten_ring(&mut ring, tol), "cubic ring must become a polygon");
        match &ring {
            Ring::Polygon(p) => {
                assert!(p.len() > chains[0].len(), "polygon must be denser than the curve count");
                for q in &reference {
                    let d = p
                        .windows(2)
                        .map(|s| point_seg_dist(*q, s[0], s[1]))
                        .fold(f64::MAX, f64::min)
                        .min(point_seg_dist(*q, p[p.len() - 1], p[0]));
                    assert!(d <= tol + 1e-9, "sample {q:?} deviates {d} px > {tol}");
                }
            }
            _ => panic!("expected polygon"),
        }
    }

    // --------------------------------------------------------- thin walls ----

    #[test]
    fn thin_walls_warn_below_the_nozzle() {
        // Gap between the two rings is 10 px.
        let layers = vec![layer(vec![square(0.0, 0.0, 100.0, 100.0), square(10.0, 10.0, 90.0, 90.0)])];
        // 0.05 mm/px -> gap = 0.5 mm; nozzle 0.4 -> fine, nozzle 0.6 -> warning.
        assert!(thin_walls(&layers, 0.05, 0.4).is_empty());
        let warns = thin_walls(&layers, 0.05, 0.6);
        assert_eq!(warns.len(), 1, "0.5 mm wall must be flagged under a 0.6 mm nozzle");
        assert!((warns[0].mm - 0.5).abs() < 0.06, "reported in mm: {}", warns[0].mm);
        assert_eq!((warns[0].ring_a, warns[0].ring_b), (0, 1));
    }

    // -------------------------------------------------------- end to end ----

    #[test]
    fn spline_donut_reverses_the_hole_and_renders_mm() {
        // 30x30 canvas with a 12x12 hole -> outer ring + hole, both cubic.
        let (w, h) = (30usize, 30usize);
        let mut mask = vec![true; w * h];
        for y in 9..21 {
            for x in 9..21 {
                mask[y * w + x] = false;
            }
        }
        let chains = outlines(&mask, w, h);
        assert_eq!(chains.len(), 2, "outer contour plus hole");
        let mut layers = vec![layer(chains.into_iter().map(Ring::Cubic).collect())];

        let (opts, style, report) = prepare(&mut layers, w, h, &opts_3d(Some(15.0), None)).unwrap();
        assert_eq!(report.rings, 2);
        assert_eq!(report.holes_reversed, 0, "the outlines wind the right way from the start");
        assert!(report.thin_walls.is_empty(), "6 px gap at 0.5 mm/px = 3 mm");
        assert!((report.width_mm - 15.0).abs() < 1e-12);
        assert!((style.mm_per_px.unwrap() - 0.5).abs() < 1e-12);

        let areas: Vec<f64> = layers[0].rings.iter().map(ring_signed_area).collect();
        let outer = areas.iter().cloned().fold(f64::MIN, f64::max);
        let inner = areas.iter().cloned().fold(f64::MAX, f64::min);
        assert!(outer > 0.0 && inner < 0.0, "hole must wind opposite: {areas:?}");

        let doc = svg::render_styled(&layers, &opts, Some(&style), None);
        assert!(doc.contains("viewBox=\"0 0 30 30\""));
        assert!(doc.contains("width=\"15mm\" height=\"15mm\""));
        assert!(doc.contains("fill-rule=\"nonzero\""));
        assert!(doc.contains('Z'), "every subpath must stay closed");
    }

    #[test]
    fn prepare_forces_the_physical_size() {
        let mut layers = vec![layer(vec![square(0.0, 0.0, 9.0, 9.0)])];
        let o = Target3dOptions {
            include_size: false, // as if --no-size was passed
            ..opts_3d(Some(10.0), None)
        };
        let (opts, style, report) = prepare(&mut layers, 10, 10, &o).unwrap();
        assert!(opts.include_size, "a 3D document without width/height has no size");
        assert!(report.forced_include_size);
        let doc = svg::render_styled(&layers, &opts, Some(&style), None);
        assert!(doc.contains("width=\"10mm\" height=\"10mm\""));
    }

    #[test]
    fn evenodd_target_does_not_reorient() {
        let o = Target3dOptions {
            fill_rule: FillRule::EvenOdd,
            ..opts_3d(Some(10.0), None)
        };
        let mut layers = vec![layer(vec![
            square(0.0, 0.0, 10.0, 10.0),
            square(3.0, 3.0, 7.0, 7.0),
        ])];
        let before: Vec<f64> = layers[0].rings.iter().map(ring_signed_area).collect();
        let (_o, style, report) = prepare(&mut layers, 12, 12, &o).unwrap();
        assert_eq!(report.holes_reversed, 0);
        let after: Vec<f64> = layers[0].rings.iter().map(ring_signed_area).collect();
        assert_eq!(before, after, "evenodd ignores winding, so nothing flips");
        assert_eq!(style.fill_rule, FillRule::EvenOdd);
    }

    #[test]
    fn config_defaults_resolve_the_3d_bundle() {
        let mut cfg = Config::default();
        assert!(!cfg.is_3d());
        assert_eq!(cfg.effective_fill_rule(), FillRule::EvenOdd, "screen default stays evenodd");
        assert_eq!(cfg.nozzle_mm, DEFAULT_NOZZLE_MM);
        assert_eq!(cfg.flatness, 0.0);

        cfg.target = Target::ThreeD;
        cfg.width_mm = Some(20.0);
        cfg.precision = 3;
        assert!(cfg.is_3d());
        assert_eq!(cfg.effective_fill_rule(), FillRule::Nonzero, "3D default is nonzero");
        let o = cfg.threed_options();
        assert_eq!(o.width_mm, Some(20.0));
        assert_eq!(o.nozzle_mm, 0.4);
        assert_eq!(o.precision, 3);
        assert_eq!(o.fill_rule, FillRule::Nonzero);
    }
}
