//! Smooth curve fitting: pixel outline -> cubic Bézier chain.
//!
//! This is the piece that turns a staircase into a *smooth* outline. A polygon
//! simplifier (Douglas–Peucker) can only ever produce straight segments, which
//! is why a traced circle looks faceted no matter how the tolerance is tuned.
//! Smoothness comes from **least-squares cubic fitting**, not from point
//! reduction.
//!
//! The pipeline mirrors `visioncortex`'s spline tracer (the engine behind
//! [VTracer](https://github.com/visioncortex/vtracer)), reimplemented here from
//! scratch so the project stays dependency-free:
//!
//! 1. [`remove_staircase`] — drop 1-pixel staircase steps, keeping only the
//!    ones whose turn matches the path orientation. This biases the outline
//!    *outward* on convex arcs, which is what stops circles from looking
//!    shrunken and dented.
//! 2. [`limit_penalties`] — coarse greedy reduction (the "penalty" is a
//!    triangle-area measure) so later stages work on few points.
//! 3. [`find_corners`] — mark vertices whose turn angle is at least
//!    `corner_threshold` (60° by default). Corners are never smoothed across,
//!    so squares stay square.
//! 4. [`subdivide_keep_corners`] — iterated 4-point subdivision inserting new
//!    points until every segment is shorter than `length_threshold` (4 px).
//!    This is what turns a coarse polygon into a dense smooth polyline.
//! 5. [`find_splice_points`] — cut the smooth polyline where the curvature
//!    direction flips (inflection) or where accumulated turning reaches
//!    `splice_threshold` (45°). Each slice is then short enough for a cubic.
//! 6. [`fit_cubics`] — Schneider's least-squares fit (Graphics Gems / paper.js
//!    `simplify`): chord-length parameterisation, least-squares handle lengths,
//!    Newton–Raphson reparameterisation, recursive splitting on the worst
//!    sample. Output is a chain of cubics sharing endpoints exactly.
//! 7. [`retract_handles`] — when the two handles of a cubic cross, collapse
//!    both onto their intersection, removing the cusp/loop that would
//!    otherwise appear.

use crate::trace::Point;

/// A point in image space (y grows downwards).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

impl Pt {
    pub const fn new(x: f64, y: f64) -> Self {
        Pt { x, y }
    }
    #[inline]
    fn sub(self, o: Pt) -> Pt {
        Pt::new(self.x - o.x, self.y - o.y)
    }
    #[inline]
    fn add(self, o: Pt) -> Pt {
        Pt::new(self.x + o.x, self.y + o.y)
    }
    #[inline]
    fn scale(self, k: f64) -> Pt {
        Pt::new(self.x * k, self.y * k)
    }
    #[inline]
    fn dot(self, o: Pt) -> f64 {
        self.x * o.x + self.y * o.y
    }
    #[inline]
    fn norm(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    /// Unit vector; falls back to `(1, 0)` for a degenerate input so no NaN can
    /// escape into the fit.
    #[inline]
    fn normalized(self) -> Pt {
        let n = self.norm();
        if n < 1e-12 {
            Pt::new(1.0, 0.0)
        } else {
            Pt::new(self.x / n, self.y / n)
        }
    }
}

impl From<Point> for Pt {
    fn from(p: Point) -> Self {
        Pt::new(p.0, p.1)
    }
}

/// One cubic Bézier: `[start, control1, control2, end]`.
pub type Cubic = [Pt; 4];

/// Parameters for the spline fit. Defaults follow VTracer.
#[derive(Clone, Copy, Debug)]
pub struct FitParams {
    /// Minimum turn angle (radians) for a vertex to count as a corner.
    pub corner_threshold: f64,
    /// Subdivide until all segments are shorter than this (px).
    pub length_threshold: f64,
    /// Maximum subdivision iterations.
    pub max_iterations: usize,
    /// Minimum accumulated turn (radians) to cut a new spline slice.
    pub splice_threshold: f64,
    /// How far the 4-point scheme bulges outward. VTracer uses 8.0.
    pub outset_ratio: f64,
    /// Maximum distance (px) the fitted cubic may stray from the samples.
    pub fit_error: f64,
}

impl Default for FitParams {
    fn default() -> Self {
        Self {
            corner_threshold: std::f64::consts::PI / 3.0, // 60°
            length_threshold: 4.0,
            max_iterations: 10,
            splice_threshold: std::f64::consts::PI / 4.0, // 45°
            outset_ratio: 8.0,
            fit_error: 10.0,
        }
    }
}

// ---------------------------------------------------------------- helpers ----

#[inline]
fn dist(a: Pt, b: Pt) -> f64 {
    a.sub(b).norm()
}

fn dedupe(pts: &[Pt]) -> Vec<Pt> {
    let mut out: Vec<Pt> = Vec::with_capacity(pts.len());
    for &p in pts {
        if out.last().map_or(true, |&q| dist(q, p) > 1e-9) {
            out.push(p);
        }
    }
    out
}

/// Direction of a normalised vector as an angle in `[-π, π]`.
fn angle(p: Pt) -> f64 {
    if p.y.is_sign_negative() {
        -p.x.acos()
    } else {
        p.x.acos()
    }
}

/// Signed difference `to - from` wrapped into `[-π, π]`.
fn signed_angle_difference(from: f64, to: f64) -> f64 {
    let mut to = to;
    if from > to {
        to += 2.0 * std::f64::consts::PI;
    }
    let diff = to - from;
    if diff > std::f64::consts::PI {
        diff - 2.0 * std::f64::consts::PI
    } else {
        diff
    }
}

/// Signed area of the triangle `(p1, p2, p3)`; positive means clockwise
/// (screen coordinates, y downwards).
fn signed_area(p1: Pt, p2: Pt, p3: Pt) -> f64 {
    (p2.x - p1.x) * (p3.y - p1.y) - (p3.x - p1.x) * (p2.y - p1.y)
}

// ------------------------------------------------------- stage 1: staircase ----

/// Remove 1-pixel staircase steps.
///
/// At every vertex that is one lattice step from a neighbour we look at the
/// turn direction. Vertices whose turn matches the path orientation are kept
/// (they are the *outer* corners of the staircase); the others are dropped.
/// The effect is an outline that hugs the outside of a convex arc instead of
/// zig-zagging along the inside — the single biggest reason a fitted circle
/// comes out round rather than dented.
///
/// `path` is closed: the last point repeats the first.
fn remove_staircase(path: &[Pt], clockwise: bool) -> Vec<Pt> {
    let len = path.len();
    if len == 0 {
        return Vec::new();
    }
    let l1 = |i: usize, j: usize| -> f64 {
        (path[i].x - path[j].x).abs() + (path[i].y - path[j].y).abs()
    };

    let mut out: Vec<Pt> = Vec::with_capacity(len);
    for i in 0..len {
        let j = (i + 1) % len;
        let h = if i > 0 { i - 1 } else { len - 1 };
        let keep = if i == 0 || i == len - 1 {
            true
        } else if l1(i, h) == 1.0 || l1(i, j) == 1.0 {
            let area = signed_area(path[h], path[i], path[j]);
            area != 0.0 && (area > 0.0) == clockwise
        } else {
            true
        };
        if keep {
            out.push(path[i]);
        }
    }
    out
}

// ------------------------------------------------- stage 2: coarse reduction ----

/// Greedy reduction: walk forward and commit a vertex once the largest
/// "penalty" over the points passed so far exceeds the tolerance.
///
/// The penalty is `area² / |chord|` for the triangle `(last, point, i)`, a
/// cheap proxy for how far the point departs from the chord.
fn limit_penalties(path: &[Pt]) -> Vec<Pt> {
    const TOLERANCE: f64 = 1.0;
    let len = path.len();
    if len == 0 {
        return Vec::new();
    }

    let past_delta = |from: usize, to: usize| -> f64 {
        (from..to)
            .skip(1)
            .map(|i| evaluate_penalty(path[from], path[i], path[to]))
            .fold(0.0f64, f64::max)
    };

    let mut out: Vec<Pt> = Vec::with_capacity(len);
    let mut last = 0usize;
    for i in 0..len {
        if i == 0 {
            out.push(path[i]);
        } else if i == last + 1 {
            // always skip the vertex right after `last` unless the penalty
            // check below decides to commit its predecessor
        } else if past_delta(last, i) >= TOLERANCE {
            last = i - 1;
            out.push(path[i - 1]);
        }
        if i == len - 1 {
            out.push(path[i]);
        }
    }
    out
}

fn evaluate_penalty(a: Pt, b: Pt, c: Pt) -> f64 {
    let l1 = dist(a, b);
    let l2 = dist(b, c);
    let l3 = dist(c, a);
    if l3 < 1e-12 {
        return 0.0;
    }
    let p = (l1 + l2 + l3) / 2.0;
    let heron = p * (p - l1) * (p - l2) * (p - l3);
    let area = if heron > 0.0 { heron.sqrt() } else { 0.0 };
    area * area / l3
}

// -------------------------------------------------------- stage 3: corners ----

/// Mark corners on a closed path (last point repeats the first, so it is
/// dropped and the result has one entry fewer).
fn find_corners(path: &[Pt], threshold: f64) -> Vec<bool> {
    if path.len() < 2 {
        return Vec::new();
    }
    let p = &path[0..path.len() - 1];
    let n = p.len();
    let mut corners = vec![false; n];
    for i in 0..n {
        let prev = if i == 0 { n - 1 } else { i - 1 };
        let next = (i + 1) % n;
        let a1 = angle(p[i].sub(p[prev]).normalized());
        let a2 = angle(p[next].sub(p[i]).normalized());
        if signed_angle_difference(a1, a2).abs() >= threshold {
            corners[i] = true;
        }
    }
    corners
}

// --------------------------------------------------- stage 4: subdivision ----

/// One iteration of the 4-point subdivision scheme, keeping corners fixed.
///
/// Returns the new path (re-closed), the updated corner flags, and whether no
/// further subdivision is needed.
fn subdivide_keep_corners(
    path: &[Pt],
    corners: &[bool],
    outset_ratio: f64,
    segment_length: f64,
) -> (Vec<Pt>, Vec<bool>, bool) {
    let p = &path[0..path.len() - 1];
    let len = p.len();
    let mut can_terminate = true;
    let mut new_path: Vec<Pt> = Vec::with_capacity(len * 2);
    let mut new_corners: Vec<bool> = Vec::with_capacity(len * 2);

    for i in 0..len {
        new_path.push(p[i]);
        new_corners.push(corners[i]);

        let j = (i + 1) % len;
        if dist(p[i], p[j]) <= segment_length {
            continue;
        }
        let mut prev = if i == 0 { len - 1 } else { i - 1 };
        let mut next = (j + 1) % len;

        // Do not smooth across a large length discontinuity.
        let length_prev = dist(p[prev], p[i]);
        let length_next = dist(p[next], p[j]);
        let length_curr = dist(p[i], p[j]);
        if length_curr <= 0.0
            || length_prev / length_curr >= 2.0
            || length_next / length_curr >= 2.0
        {
            continue;
        }

        // Switch to a 3-point scheme next to a corner so the corner survives.
        if corners[i] {
            prev = i;
        }
        if corners[j] {
            next = j;
        }
        if prev == i && next == j {
            continue; // two corners in a row: nothing to smooth
        }

        let np = find_new_point_4point(p[i], p[j], p[prev], p[next], outset_ratio);
        new_path.push(np);
        new_corners.push(false);
        if dist(p[i], np) > segment_length || dist(p[j], np) > segment_length {
            can_terminate = false;
        }
    }

    new_path.push(new_path[0]);
    (new_path, new_corners, can_terminate)
}

fn find_new_point_4point(p_i: Pt, p_j: Pt, p_1: Pt, p_2: Pt, outset_ratio: f64) -> Pt {
    let mid_out = p_i.add(p_j).scale(0.5);
    let mid_in = p_1.add(p_2).scale(0.5);
    let v = mid_out.sub(mid_in);
    let magnitude = v.norm() / outset_ratio;
    if magnitude < f64::EPSILON {
        return mid_out;
    }
    mid_out.add(v.normalized().scale(magnitude))
}

/// Run subdivision until every segment is short enough (or the iteration cap
/// is hit). Corners stay pinned.
fn smooth(path: &[Pt], p: &FitParams) -> Vec<Pt> {
    if path.len() < 4 || p.max_iterations == 0 {
        return path.to_vec();
    }
    let mut corners = find_corners(path, p.corner_threshold);
    let mut cur = path.to_vec();
    for _ in 0..p.max_iterations {
        let (next, next_corners, done) =
            subdivide_keep_corners(&cur, &corners, p.outset_ratio, p.length_threshold);
        cur = next;
        corners = next_corners;
        if done {
            break;
        }
    }
    cur
}

// ------------------------------------------------------ stage 5: splices ----

/// Mark splice points on a closed path: where the curvature flips sign (an
/// inflection) or where the accumulated turning reaches `threshold`.
fn find_splice_points(path: &[Pt], threshold: f64) -> Vec<bool> {
    if path.len() < 2 {
        return Vec::new();
    }
    let p = &path[0..path.len() - 1];
    let n = p.len();
    let mut splice = vec![false; n];
    let mut increasing = false;
    let mut started = false;
    let mut displacement = 0.0f64;

    for i in 0..n {
        let prev = if i == 0 { n - 1 } else { i - 1 };
        let next = (i + 1) % n;
        let a1 = angle(p[i].sub(p[prev]).normalized());
        let a2 = angle(p[next].sub(p[i]).normalized());
        let diff = signed_angle_difference(a1, a2);
        let currently_increasing = diff.is_sign_positive();

        if !started {
            increasing = currently_increasing;
            started = true;
        } else if increasing != currently_increasing {
            splice[i] = true; // inflection
            increasing = currently_increasing;
        }

        displacement += diff;
        if displacement.abs() >= threshold {
            splice[i] = true;
        }
        if splice[i] {
            displacement = 0.0;
        }
    }
    splice
}

/// Indices at which to cut the smooth path into fit slices.
///
/// `path` is the closed path *with* the duplicated final point;
/// [`find_splice_points`] drops it, so the returned indices address the
/// de-duplicated ring.
fn splice_cuts(path: &[Pt], threshold: f64) -> Vec<usize> {
    let flags = find_splice_points(path, threshold);
    let ring_len = flags.len();
    let mut cuts: Vec<usize> = flags
        .iter()
        .enumerate()
        .filter(|(_, &f)| f)
        .map(|(i, _)| i)
        .collect();
    if cuts.is_empty() {
        cuts.push(0);
    }
    if cuts.len() == 1 {
        // A single cut cannot bound a slice; add the antipodal point.
        cuts.push((cuts[0] + ring_len / 2) % ring_len);
    }
    cuts
}

/// Points from `from` to `to` inclusive, wrapping around the ring.
fn circular_subpath(path: &[Pt], from: usize, to: usize) -> Vec<Pt> {
    let len = path.len();
    let mut out = Vec::new();
    if from < to {
        out.extend_from_slice(&path[from..=to]);
    } else if from > to {
        out.extend_from_slice(&path[from..len]);
        out.extend_from_slice(&path[0..=to]);
    }
    out
}

// ------------------------------------------------------- stage 6: Schneider ----

/// Insert witness points so that no two consecutive samples are farther apart
/// than `spacing`. The fit only measures its error *at the samples*, so sparse
/// slices would otherwise let a cubic balloon between two far-apart points.
fn densify(points: &[Pt], spacing: f64) -> Vec<Pt> {
    if points.len() < 2 {
        return points.to_vec();
    }
    let spacing = if spacing > 1e-6 { spacing } else { 1.0 };
    let mut out: Vec<Pt> = Vec::with_capacity(points.len() * 2);
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        out.push(a);
        let d = dist(a, b);
        let n = (d / spacing).ceil() as usize;
        for k in 1..n.max(1) {
            let t = k as f64 / n as f64;
            out.push(Pt::new(
                a.x + (b.x - a.x) * t,
                a.y + (b.y - a.y) * t,
            ));
        }
    }
    out.push(points[points.len() - 1]);
    out
}

fn chord_length_parameterize(points: &[Pt]) -> Vec<f64> {
    let n = points.len();
    let mut u = vec![0.0f64; n];
    for i in 1..n {
        u[i] = u[i - 1] + dist(points[i], points[i - 1]);
    }
    let total = u[n - 1];
    if total <= 1e-12 {
        for (i, ui) in u.iter_mut().enumerate() {
            *ui = i as f64 / (n - 1) as f64;
        }
    } else {
        for ui in u.iter_mut() {
            *ui /= total;
        }
    }
    u
}

#[inline]
fn bernstein(u: f64) -> [f64; 4] {
    let v = 1.0 - u;
    [v * v * v, 3.0 * u * v * v, 3.0 * u * u * v, u * u * u]
}

fn cubic_at(c: &Cubic, u: f64) -> Pt {
    let b = bernstein(u);
    let mut x = 0.0;
    let mut y = 0.0;
    for k in 0..4 {
        x += b[k] * c[k].x;
        y += b[k] * c[k].y;
    }
    Pt::new(x, y)
}

fn cubic_derivative_at(c: &Cubic, u: f64) -> Pt {
    let v = 1.0 - u;
    let d0 = c[1].sub(c[0]).scale(3.0 * v * v);
    let d1 = c[2].sub(c[1]).scale(6.0 * v * u);
    let d2 = c[3].sub(c[2]).scale(3.0 * u * u);
    d0.add(d1).add(d2)
}

fn cubic_second_derivative_at(c: &Cubic, u: f64) -> Pt {
    let v = 1.0 - u;
    let d0 = c[2].sub(c[1].scale(2.0)).add(c[0]).scale(6.0 * v);
    let d1 = c[3].sub(c[2].scale(2.0)).add(c[1]).scale(6.0 * u);
    d0.add(d1)
}

/// Least-squares fit of one cubic to `points` at parameters `u`, with the
/// end tangent directions fixed. This is the `GenerateBezier` step of
/// Schneider's algorithm.
fn generate_bezier(points: &[Pt], u: &[f64], left_tan: Pt, right_tan: Pt) -> Cubic {
    let first = points[0];
    let last = points[points.len() - 1];

    let (mut c00, mut c01, mut c11) = (0.0f64, 0.0f64, 0.0f64);
    let (mut x0, mut x1) = (0.0f64, 0.0f64);

    for (i, &p) in points.iter().enumerate() {
        let b = bernstein(u[i]);
        let a0 = left_tan.scale(b[1]);
        let a1 = right_tan.scale(b[2]);
        c00 += a0.dot(a0);
        c01 += a0.dot(a1);
        c11 += a1.dot(a1);
        // The endpoints are fixed, so only the handles are unknown.
        let known = first.scale(b[0] + b[1]).add(last.scale(b[2] + b[3]));
        let tmp = p.sub(known);
        x0 += a0.dot(tmp);
        x1 += a1.dot(tmp);
    }

    let det_c0_c1 = c00 * c11 - c01 * c01;
    let det_c0_x = c00 * x1 - c01 * x0;
    let det_x_c1 = x0 * c11 - x1 * c01;

    // The 2x2 system is singular whenever the two end tangents are nearly
    // parallel or anti-parallel. Anti-parallel is the *normal* case — a smooth
    // arc leaves forward and arrives backward — so the determinant is always
    // small, and on a short, nearly straight slice it is small enough that the
    // solution explodes: a 5 px chord came back with 7 px handles, which loop
    // the curve back on itself. `retract_handles` cannot repair that, because
    // the handles never *cross*; they simply overshoot past the far endpoint.
    //
    // `det / (c00 * c11)` reads as `1 - (t_l . t_r)^2` on a symmetric sample
    // set, i.e. `sin^2` of the angle between the tangents, so the test means
    // "are the tangents within ~6 degrees of opposite?". That is exactly the
    // regime where the Wu/Barsky heuristic below is not merely safe but
    // *accurate*: for an arc of angle `a`, the optimal handle is
    // `(4/3) r tan(a/4)`, which equals `chord/3` to within 1% for a < 20 deg.
    let conditioning = det_c0_c1 / (c00 * c11).max(1e-12);
    let (mut alpha_l, mut alpha_r) = if conditioning < 1e-2 {
        (0.0, 0.0)
    } else {
        (det_x_c1 / det_c0_c1, det_c0_x / det_c0_c1)
    };

    // Degenerate solution: fall back to the Wu/Barsky heuristic, which places
    // the handles one third of the chord along each tangent.
    let seg_len = dist(first, last);
    let epsilon = 1e-6 * seg_len;
    if alpha_l < epsilon || alpha_r < epsilon {
        let d = seg_len / 3.0;
        alpha_l = d;
        alpha_r = d;
    }

    // Safety net for the overshoot the conditioning test above cannot see: a
    // handle must never reach past its own endpoint. Retraction only catches
    // handles that cross; this catches the ones that shoot straight out, which
    // is what a near-singular solve produces when the tangents are a fraction
    // of a degree off exact opposition.
    if seg_len > 1e-9 {
        let dir = last.sub(first).scale(1.0 / seg_len);
        let fwd_l = left_tan.dot(dir) * alpha_l;
        if fwd_l > seg_len {
            alpha_l *= seg_len / fwd_l;
        }
        let fwd_r = right_tan.dot(dir) * alpha_r;
        if fwd_r > seg_len {
            alpha_r *= seg_len / fwd_r;
        }
    }

    [
        first,
        first.add(left_tan.scale(alpha_l)),
        last.add(right_tan.scale(alpha_r)),
        last,
    ]
}

/// One Newton–Raphson step towards the parameter whose curve point is closest
/// to `point`.
fn newton_raphson_root_find(c: &Cubic, point: Pt, u: f64) -> f64 {
    let q = cubic_at(c, u);
    let q1 = cubic_derivative_at(c, u);
    let q2 = cubic_second_derivative_at(c, u);
    let diff = q.sub(point);
    let numerator = diff.dot(q1);
    let denominator = q1.dot(q1) + diff.dot(q2);
    if denominator.abs() < 1e-12 {
        u
    } else {
        u - numerator / denominator
    }
}

fn reparameterize(c: &Cubic, points: &[Pt], u: &[f64]) -> Vec<f64> {
    points
        .iter()
        .enumerate()
        .map(|(i, &p)| newton_raphson_root_find(c, p, u[i]))
        .collect()
}

struct MaxError {
    error: f64,
    index: usize,
}

fn find_max_error(c: &Cubic, points: &[Pt], u: &[f64]) -> MaxError {
    let mut best = MaxError {
        error: 0.0,
        index: 0,
    };
    for (i, &p) in points.iter().enumerate() {
        let d = dist(cubic_at(c, u[i]), p);
        if d > best.error {
            best.error = d;
            best.index = i;
        }
    }
    best
}

/// Schneider's recursive fit. Appends every cubic of the fit to `out`.
fn fit_cubic_rec(
    points: &[Pt],
    left_tan: Pt,
    right_tan: Pt,
    error: f64,
    depth: u32,
    out: &mut Vec<Cubic>,
) {
    let n = points.len();
    if n < 2 {
        return;
    }
    if n == 2 {
        let d = dist(points[0], points[1]) / 3.0;
        out.push([
            points[0],
            points[0].add(left_tan.scale(d)),
            points[1].add(right_tan.scale(d)),
            points[1],
        ]);
        return;
    }

    let mut u = chord_length_parameterize(points);
    let mut bez = generate_bezier(points, &u, left_tan, right_tan);
    let mut max_error = find_max_error(&bez, points, &u);

    // Try to improve the parameterisation before giving up and splitting.
    const MAX_REPARAM: usize = 20;
    for _ in 0..MAX_REPARAM {
        if max_error.error <= error {
            break;
        }
        let u_prime = reparameterize(&bez, points, &u);
        let candidate = generate_bezier(points, &u_prime, left_tan, right_tan);
        let candidate_error = find_max_error(&candidate, points, &u_prime);
        if candidate_error.error < max_error.error {
            bez = candidate;
            u = u_prime;
            max_error = candidate_error;
        } else {
            break;
        }
    }

    if max_error.error <= error || depth >= 24 {
        out.push(bez);
        return;
    }

    // Split at the worst sample. Keep both halves at least two points long.
    let mut split = max_error.index;
    if split == 0 {
        split = 1;
    }
    if split >= n - 1 {
        split = n - 2;
    }
    if split == 0 || split >= n - 1 {
        out.push(bez);
        return;
    }

    let center_tan = points[split - 1].sub(points[split + 1]).normalized();
    fit_cubic_rec(&points[0..=split], left_tan, center_tan, error, depth + 1, out);
    fit_cubic_rec(
        &points[split..],
        center_tan.scale(-1.0),
        right_tan,
        error,
        depth + 1,
        out,
    );
}

/// Fit a chain of cubics to a polyline, pinning both endpoints exactly.
fn fit_cubics(points: &[Pt], left_tan: Pt, right_tan: Pt, error: f64) -> Vec<Cubic> {
    if points.len() < 2 {
        return Vec::new();
    }
    let dense = densify(points, error);
    let mut out = Vec::new();
    fit_cubic_rec(&dense, left_tan, right_tan, error, 0, &mut out);

    if out.is_empty() {
        // Straight-line fallback.
        let (a, b) = (points[0], points[points.len() - 1]);
        out.push([a, a, b, b]);
    }

    // Pin the outer endpoints bit-for-bit, then de-cusp each cubic.
    let last = out.len() - 1;
    out[0][0] = points[0];
    out[last][3] = points[points.len() - 1];
    for c in out.iter_mut() {
        *c = retract_handles(c[0], c[1], c[2], c[3]);
    }
    out
}

// -------------------------------------------------- stage 7: handle repair ----

/// If the two handles of a cubic cross, both are collapsed onto the
/// intersection of the lines `(a, b)` and `(c, d)`. That removes the loop or
/// cusp the crossing would produce, at the cost of a slightly tighter curve.
fn retract_handles(a: Pt, b: Pt, c: Pt, d: Pt) -> Cubic {
    let da = a.sub(d);
    let ab = b.sub(a);
    let dab = signed_angle_difference(angle(da.normalized()), angle(ab.normalized()));
    let bc = c.sub(b);
    let abc = signed_angle_difference(angle(ab.normalized()), angle(bc.normalized()));

    if dab.is_sign_positive() != abc.is_sign_positive() {
        if let Some((hit, _)) = find_intersection(a, b, c, d) {
            return [a, hit, hit, d];
        }
    }
    [a, b, c, d]
}

/// Intersection of the lines `(p1, p2)` and `(p3, p4)`. Returns `None` when
/// they are parallel and not coincident.
fn find_intersection(p1: Pt, p2: Pt, p3: Pt, p4: Pt) -> Option<(Pt, (f64, f64))> {
    const EPS: f64 = 1e-7;
    let negligible = |v: f64| -EPS < v && v < EPS;

    let denom = (p4.y - p3.y) * (p2.x - p1.x) - (p4.x - p3.x) * (p2.y - p1.y);
    let numera = (p4.x - p3.x) * (p1.y - p3.y) - (p4.y - p3.y) * (p1.x - p3.x);
    let numerb = (p2.x - p1.x) * (p1.y - p3.y) - (p2.y - p1.y) * (p1.x - p3.x);

    if negligible(denom) {
        if negligible(numera) && negligible(numerb) {
            // Coincident lines: use the midpoint of the first segment.
            return Some((p1.add(p2).scale(0.5), (f64::NAN, f64::NAN)));
        }
        return None;
    }
    let mua = numera / denom;
    let mub = numerb / denom;
    Some((
        Pt::new(p1.x + mua * (p2.x - p1.x), p1.y + mua * (p2.y - p1.y)),
        (mua, mub),
    ))
}

// -------------------------------------------------------------- entry point ----

/// Fit one closed ring into a chain of cubics.
///
/// `ring` is the walker output: closed, **without** a duplicated final point.
/// `clockwise` selects the staircase bias direction.
pub fn fit_ring(ring: &[Pt], clockwise: bool, p: &FitParams) -> Vec<Cubic> {
    let cleaned = dedupe(ring);
    if cleaned.len() < 3 {
        return Vec::new();
    }

    // Internally the path is closed *with* a duplicated final point.
    let mut path = cleaned.clone();
    path.push(cleaned[0]);

    let traced = remove_staircase(&path, clockwise);
    let reduced = limit_penalties(&traced);
    let path = dedupe(&reduced);
    if path.len() < 4 {
        return Vec::new();
    }

    let path = smooth(&path, p);
    if path.len() < 4 {
        return Vec::new();
    }

    let base = &path[0..path.len() - 1];
    // `splice_cuts` takes the still-closed path (it drops the duplicate
    // itself), but the indices it returns address `base`.
    let cuts = splice_cuts(&path, p.splice_threshold);
    let n = base.len();

    // Tangent of the smoothed polyline *through* a cut point, taken across the
    // cut so both neighbouring slices agree on it.
    let shared_tangent = |idx: usize| -> Pt {
        let d = base[(idx + 1) % n].sub(base[(idx + n - 1) % n]);
        if d.norm() > 1e-9 {
            d.normalized()
        } else {
            Pt::new(1.0, 0.0)
        }
    };
    // A cut on a genuine corner must keep its one-sided tangents, otherwise the
    // corner would be rounded off.
    let is_corner = |idx: usize| -> bool {
        let a = base[idx].sub(base[(idx + n - 1) % n]).normalized();
        let b = base[(idx + 1) % n].sub(base[idx]).normalized();
        signed_angle_difference(angle(a), angle(b)).abs() >= p.corner_threshold
    };

    let mut chain: Vec<Cubic> = Vec::new();
    for i in 0..cuts.len() {
        let j = (i + 1) % cuts.len();
        let slice = circular_subpath(base, cuts[i], cuts[j]);
        if slice.len() < 2 {
            continue;
        }
        // Sharing the tangent at a smooth cut makes the chain G1 continuous
        // there, which is what removes the residual kink between slices.
        let left_tan = if is_corner(cuts[i]) {
            tangent_out(&slice)
        } else {
            shared_tangent(cuts[i])
        };
        let right_tan = if is_corner(cuts[j]) {
            tangent_in(&slice)
        } else {
            shared_tangent(cuts[j]).scale(-1.0)
        };
        for c in fit_cubics(&slice, left_tan, right_tan, p.fit_error) {
            chain.push(c);
        }
    }

    // Slices are inclusive on both ends, so the chain is already continuous.
    chain
}

/// Direction leaving the start of a slice.
fn tangent_out(pts: &[Pt]) -> Pt {
    for i in 1..pts.len() {
        let d = pts[i].sub(pts[0]);
        if d.norm() > 1e-9 {
            return d.normalized();
        }
    }
    Pt::new(1.0, 0.0)
}

/// Direction arriving at the end of a slice (points *backwards*, which is the
/// handle convention: the second handle sits behind the end point).
fn tangent_in(pts: &[Pt]) -> Pt {
    let n = pts.len();
    for i in (0..n - 1).rev() {
        let d = pts[i].sub(pts[n - 1]);
        if d.norm() > 1e-9 {
            return d.normalized();
        }
    }
    Pt::new(-1.0, 0.0)
}

// ------------------------------------------------------------------ metrics ----

/// Largest deviation of the chain from a circle of radius `r` about `(cx, cy)`,
/// sampled densely.
///
/// Test-only: it is the assertion behind `disc_fits_smoothly`, not something
/// the converter needs at run time.
#[cfg(test)]
pub fn max_radial_deviation(chain: &[Cubic], cx: f64, cy: f64, r: f64) -> f64 {
    let mut worst: f64 = 0.0;
    for c in chain {
        for k in 0..=64 {
            let q = cubic_at(c, k as f64 / 64.0);
            let d = ((q.x - cx).powi(2) + (q.y - cy).powi(2)).sqrt();
            worst = worst.max((d - r).abs());
        }
    }
    worst
}

/// Sample a chain into a polyline (no closing duplicate).
fn flatten(chain: &[Cubic], per_curve: usize) -> Vec<Pt> {
    let mut out = Vec::with_capacity(chain.len() * per_curve + 1);
    for c in chain {
        for k in 0..per_curve {
            out.push(cubic_at(c, k as f64 / per_curve as f64));
        }
    }
    out
}

/// Resample a closed polyline at (approximately) uniform arc-length spacing.
///
/// Uniform sampling is what makes the smoothness metric meaningful: measuring
/// only at the vertices of a polygon would ignore the perfectly straight runs
/// between them and would flatter a coarse, obviously faceted outline.
fn resample_closed(pts: &[Pt], spacing: f64) -> Vec<Pt> {
    if pts.len() < 2 {
        return pts.to_vec();
    }
    let spacing = if spacing > 1e-6 { spacing } else { 1.0 };
    let mut ring: Vec<Pt> = pts.to_vec();
    ring.push(pts[0]);

    let mut out = vec![ring[0]];
    let mut carried = 0.0f64;
    for w in ring.windows(2) {
        let (a, b) = (w[0], w[1]);
        let seg = dist(a, b);
        if seg <= 1e-12 {
            continue;
        }
        let mut t = 0.0f64;
        while carried + (seg - t) >= spacing {
            t += spacing - carried;
            carried = 0.0;
            out.push(Pt::new(
                a.x + (b.x - a.x) * (t / seg),
                a.y + (b.y - a.y) * (t / seg),
            ));
        }
        carried += seg - t;
    }
    out
}

/// Turn-angle statistics of a uniformly sampled closed polyline, in degrees
/// per `spacing` pixels of arc length. Returns `(mean, max)`.
fn kink_stats(samples: &[Pt]) -> (f64, f64) {
    let n = samples.len();
    if n < 4 {
        return (0.0, 0.0);
    }
    let mut sum = 0.0f64;
    let mut count = 0usize;
    let mut worst = 0.0f64;
    for i in 0..n {
        let a = samples[i].sub(samples[(i + n - 1) % n]);
        let b = samples[(i + 1) % n].sub(samples[i]);
        let (na, nb) = (a.norm(), b.norm());
        if na < 1e-12 || nb < 1e-12 {
            continue;
        }
        let cos = (a.dot(b) / (na * nb)).clamp(-1.0, 1.0);
        let ang = cos.acos().to_degrees();
        sum += ang;
        count += 1;
        if ang > worst {
            worst = ang;
        }
    }
    if count == 0 {
        return (0.0, 0.0);
    }
    (sum / count as f64, worst)
}

/// `(mean, max)` direction change per `spacing` px along a cubic chain.
///
/// This is the honest faceting measure. A smooth curve turns by
/// `arc_step × curvature` at every sample; a polygon turns by the whole corner
/// angle inside a single sample step, so its *max* is large even when its mean
/// looks small.
pub fn cubic_kink(chain: &[Cubic], spacing: f64) -> (f64, f64) {
    if chain.is_empty() {
        return (0.0, 0.0);
    }
    let dense = flatten(chain, 64);
    kink_stats(&resample_closed(&dense, spacing))
}

/// Same measure for a polygon ring.
pub fn polyline_kink(poly: &[Pt], spacing: f64) -> (f64, f64) {
    if poly.len() < 3 {
        return (0.0, 0.0);
    }
    kink_stats(&resample_closed(poly, spacing))
}

fn segments_cross(a1: Pt, a2: Pt, b1: Pt, b2: Pt) -> bool {
    let d = |p: Pt, q: Pt, r: Pt| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let d1 = d(b1, b2, a1);
    let d2 = d(b1, b2, a2);
    let d3 = d(a1, a2, b1);
    let d4 = d(a1, a2, b2);
    ((d1 > 0.0) != (d2 > 0.0)) && ((d3 > 0.0) != (d4 > 0.0))
}

/// Count places where a ring crosses itself.
///
/// A cubic fit can overshoot and produce a small loop; the handle-retraction
/// pass is meant to prevent exactly that, so this is the metric that proves it
/// worked. Non-adjacent sampled segments only.
pub fn count_self_intersections(chain: &[Cubic], per_curve: usize) -> usize {
    let mut pts = flatten(chain, per_curve);
    if pts.is_empty() {
        return 0;
    }
    pts.push(pts[0]);
    let n = pts.len();
    if n < 4 {
        return 0;
    }
    let mut count = 0usize;
    for i in 0..n - 1 {
        for j in (i + 1)..n - 1 {
            // Skip segments that share an endpoint.
            if j == i + 1 || (i == 0 && j == n - 2) {
                continue;
            }
            if segments_cross(pts[i], pts[i + 1], pts[j], pts[j + 1]) {
                count += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> FitParams {
        FitParams::default()
    }

    /// A square must come back as four straight cubics with its corners intact.
    #[test]
    fn square_keeps_corners() {
        let ring = vec![
            Pt::new(0.0, 0.0),
            Pt::new(40.0, 0.0),
            Pt::new(40.0, 40.0),
            Pt::new(0.0, 40.0),
        ];
        let chain = fit_ring(&ring, true, &params());
        assert!(!chain.is_empty(), "square produced no curves");
        // Corners must still be present as anchors.
        let anchors: Vec<Pt> = chain.iter().map(|c| c[0]).collect();
        for corner in &ring {
            assert!(
                anchors.iter().any(|a| dist(*a, *corner) < 1.5),
                "corner {corner:?} was smoothed away; anchors = {anchors:?}"
            );
        }
    }

    /// A rasterised disc must fit to a small number of cubics that stay close
    /// to the true circle — the whole point of the spline stage.
    #[test]
    fn disc_fits_smoothly() {
        let (w, h, r, cx, cy) = (96usize, 96usize, 40.0f64, 48.0f64, 48.0f64);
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
        let rings = crate::trace::trace_mask(&mask, w, h, 0.0, 0, 0.0);
        assert_eq!(rings.len(), 1, "expected one ring for a disc");

        let ring: Vec<Pt> = rings[0].iter().map(|&p| Pt::from(p)).collect();
        let chain = fit_ring(&ring, true, &params());
        assert!(!chain.is_empty());

        let dev = max_radial_deviation(&chain, cx, cy, r);
        assert!(
            dev < 1.5,
            "disc deviates {dev:.3} px from the ideal circle (expected < 1.5)"
        );

        // Far fewer curves than the staircase has vertices.
        assert!(
            chain.len() < ring.len() / 4,
            "{} curves for {} ring points is not a real simplification",
            chain.len(),
            ring.len()
        );
    }

    /// Collinear input collapses to a single cubic.
    #[test]
    fn collinear_run_is_one_cubic() {
        let pts: Vec<Pt> = (0..=10).map(|i| Pt::new(i as f64 * 10.0, 0.0)).collect();
        let chain = fit_cubics(&pts, Pt::new(1.0, 0.0), Pt::new(-1.0, 0.0), 1.0);
        assert_eq!(chain.len(), 1, "a straight run needs exactly one cubic");
        assert!(dist(chain[0][0], pts[0]) < 1e-9, "start pinned");
        assert!(dist(chain[0][3], pts[10]) < 1e-9, "end pinned");
    }

    /// The spline chain must be continuous: every cubic starts where the
    /// previous one ended.
    #[test]
    fn chain_is_continuous() {
        let (w, h) = (64usize, 64usize);
        let mut mask = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 + 0.5 - 32.0;
                let dy = y as f64 + 0.5 - 32.0;
                if (dx * dx + dy * dy).sqrt() <= 26.0 {
                    mask[y * w + x] = true;
                }
            }
        }
        let rings = crate::trace::trace_mask(&mask, w, h, 0.0, 0, 0.0);
        let ring: Vec<Pt> = rings[0].iter().map(|&p| Pt::from(p)).collect();
        let chain = fit_ring(&ring, true, &params());
        for w2 in chain.windows(2) {
            assert!(
                dist(w2[0][3], w2[1][0]) < 1e-6,
                "chain breaks between curves: {:?} vs {:?}",
                w2[0][3],
                w2[1][0]
            );
        }
    }

    /// The whole point: the spline must be measurably smoother than the
    /// polygon trace of the same disc.
    #[test]
    fn spline_is_smoother_than_polygon() {
        let (w, h) = (96usize, 96usize);
        let mut mask = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 + 0.5 - 48.0;
                let dy = y as f64 + 0.5 - 48.0;
                if (dx * dx + dy * dy).sqrt() <= 40.0 {
                    mask[y * w + x] = true;
                }
            }
        }
        let rings = crate::trace::trace_mask(&mask, w, h, 0.0, 0, 0.0);
        let ring: Vec<Pt> = rings[0].iter().map(|&p| Pt::from(p)).collect();

        let (poly_mean, poly_max) = polyline_kink(&ring, 1.0);
        let chain = fit_ring(&ring, true, &params());
        let (spl_mean, spl_max) = cubic_kink(&chain, 1.0);

        eprintln!(
            "disc r=40: ring vertices {}, polygon kink {:.2}°/{:.2}° (mean/max per px), \
             spline curves {}, spline kink {:.2}°/{:.2}°, max radial deviation {:.3} px",
            ring.len(),
            poly_mean,
            poly_max,
            chain.len(),
            spl_mean,
            spl_max,
            max_radial_deviation(&chain, 48.0, 48.0, 40.0),
        );

        assert!(
            spl_max < poly_max * 0.25,
            "spline max kink {spl_max:.2}° should be far below polygon {poly_max:.2}°"
        );
        assert!(
            spl_mean < poly_mean * 0.5,
            "spline mean kink {spl_mean:.2}° should be below polygon {poly_mean:.2}°"
        );
    }

    /// Regression: a short, nearly straight slice. Real walker output puts
    /// splice points two indices apart on shallow arcs, and on such a slice
    /// Schneider's 2x2 system is near-singular because the end tangents are
    /// almost exactly opposite. The unfixed solver answered a 5 px chord with
    /// 7 px handles, looping the curve back on itself. The handles must stay
    /// inside the chord.
    #[test]
    fn shallow_slice_does_not_overshoot() {
        // Three points on a shallow arc, tangents within a degree of opposite.
        let slice = [Pt::new(89.0, 25.0), Pt::new(91.0, 26.6), Pt::new(93.0, 28.0)];
        let left = Pt::new(0.823, 0.568).normalized();
        let right = Pt::new(-0.816, -0.578).normalized();

        let cubics = fit_cubics(&slice, left, right, 10.0);
        assert!(!cubics.is_empty());

        let a = slice[0];
        let d = slice[slice.len() - 1];
        let chord = dist(a, d);
        let dir = d.sub(a).scale(1.0 / chord);
        for c in &cubics {
            // Neither handle may reach past the far endpoint of the chord.
            let fwd_l = c[1].sub(c[0]).dot(dir);
            let fwd_r = c[3].sub(c[2]).dot(dir);
            assert!(
                fwd_l <= chord + 1e-6,
                "left handle overshoots: {fwd_l:.3} px past a {chord:.3} px chord"
            );
            assert!(
                fwd_r <= chord + 1e-6,
                "right handle overshoots: {fwd_r:.3} px past a {chord:.3} px chord"
            );
        }

        // And the fitted curve must stay on the slice, not loop away from it.
        // (The kink metric is for *closed* chains, so measure the distance to
        // the slice polyline instead.)
        let seg_dist = |q: Pt| -> f64 {
            let mut best = f64::MAX;
            for w in slice.windows(2) {
                let (a, b) = (w[0], w[1]);
                let ab = b.sub(a);
                let len2 = ab.dot(ab);
                let t = if len2 > 1e-12 {
                    q.sub(a).dot(ab) / len2
                } else {
                    0.0
                }
                .clamp(0.0, 1.0);
                best = best.min(dist(q, a.add(ab.scale(t))));
            }
            best
        };
        let mut worst = 0.0f64;
        for c in &cubics {
            for k in 0..=64 {
                worst = worst.max(seg_dist(cubic_at(c, k as f64 / 64.0)));
            }
        }
        assert!(
            worst < 0.5,
            "fitted curve strays {worst:.3} px from a {chord:.1} px slice"
        );
    }

    /// End-to-end regression for the reported artifact: the inner boundary of
    /// an annulus is a plain circle, yet it used to come back with a 130°
    /// cusp, because the walker placed two splice points three indices apart
    /// on a shallow arc and the near-singular solve ballooned that 5 px slice.
    /// The whole boundary must now stay smooth.
    #[test]
    fn annulus_boundary_has_no_cusp() {
        let (w, h) = (128usize, 128usize);
        let mut mask = vec![false; w * h];
        for y in 0..h {
            for x in 0..w {
                let dx = x as f64 + 0.5 - 64.0;
                let dy = y as f64 + 0.5 - 64.0;
                let d = (dx * dx + dy * dy).sqrt();
                if d <= 56.0 && d > 46.0 {
                    mask[y * w + x] = true;
                }
            }
        }

        let rings = crate::trace::trace_mask_spline(&mask, w, h, &params(), 0.0);
        assert!(!rings.is_empty(), "the annulus must trace to two contours");

        let mut worst_overall = 0.0f64;
        let mut curves = 0usize;
        for chain in &rings {
            curves += chain.len();
            let (_, worst) = cubic_kink(chain, 1.0);
            worst_overall = worst_overall.max(worst);
        }
        eprintln!(
            "annulus: {} contours, {} curves, worst kink {:.3}°",
            rings.len(),
            curves,
            worst_overall
        );
        assert!(
            worst_overall < 20.0,
            "an annulus boundary should not kink {worst_overall:.1}°"
        );
    }

    /// Regression: rectilinear outlines must keep their 90° corners.
    ///
    /// The walker emits a vertex only where the direction changes, so a
    /// rectilinear outline comes back as its corners rather than one vertex per
    /// lattice step.  That is what keeps `remove_staircase`'s 1-px step test
    /// meaningful — when every point was a lattice step the test fired on
    /// ordinary straight edges and chamfered 90° corners, which cut an L-shaped
    /// hole straight across its reflex corner and lost 17% of the icon's area.
    #[test]
    fn rectilinear_outline_keeps_every_corner() {
        let (w, h) = (10usize, 10usize);
        let mut mask = vec![false; w * h];
        for y in 2..8 {
            for x in 2..8 {
                // L-shape: the bottom-right 3x3 block is missing.
                if x < 5 || y < 5 {
                    mask[y * w + x] = true;
                }
            }
        }

        let rings = crate::trace::trace_rings(&mask, w, h, 0.0);
        assert_eq!(rings.len(), 1, "the L has one outline and no holes");
        assert_eq!(
            rings[0].len(),
            6,
            "outline should be exactly its 6 corners, got {:?}",
            rings[0]
        );

        let corners = [
            (2.0, 2.0),
            (8.0, 2.0),
            (8.0, 5.0),
            (5.0, 5.0), // the reflex corner the old pipeline chamfered away
            (5.0, 8.0),
            (2.0, 8.0),
        ];
        let pts: Vec<Pt> = rings[0].iter().map(|&p| Pt::from(p)).collect();
        let chain = fit_ring(&pts, true, &params());
        assert!(!chain.is_empty());

        for corner in corners {
            let c = Pt::new(corner.0, corner.1);
            let mut best = f64::MAX;
            for k in &chain {
                for s in 0..=64 {
                    best = best.min(dist(cubic_at(k, s as f64 / 64.0), c));
                }
            }
            assert!(
                best < 0.75,
                "corner {corner:?} is {best:.3} px off the fitted chain"
            );
        }
    }
}

// ------------------------------------------------- stage 8: simplification ----

/// Replace two neighbouring cubics by one, if one is enough.
///
/// A tight splice threshold cuts a smooth arc into many short curves; the SVG
/// then carries a segment per small step. This samples both curves, fits a
/// single cubic to the samples with the outer tangents fixed, and returns it
/// only when it stays within `tolerance` of every sample. `None` means the pair
/// really needs two curves.
pub fn merge_cubics(a: &Cubic, b: &Cubic, tolerance: f64) -> Option<Cubic> {
    // The chain is continuous by construction; a gap means the two are not
    // neighbours, so merging them would move the outline.
    if dist(a[3], b[0]) > 1e-6 {
        return None;
    }

    const SAMPLES: usize = 8;
    let mut points: Vec<Pt> = Vec::with_capacity(SAMPLES * 2 + 1);
    for i in 0..SAMPLES {
        points.push(cubic_at(a, i as f64 / SAMPLES as f64));
    }
    for i in 1..=SAMPLES {
        points.push(cubic_at(b, i as f64 / SAMPLES as f64));
    }

    let left = direction(a[1].sub(a[0])).unwrap_or_else(|| direction(a[3].sub(a[0])).unwrap_or(Pt::new(1.0, 0.0)));
    // The right tangent points *back* out of the end, the way
    // `fit_cubic_rec` hands it over: the handle is `last + right * alpha`.
    let right = direction(b[2].sub(b[3]))
        .or_else(|| direction(b[0].sub(b[3])))
        .unwrap_or(Pt::new(-1.0, 0.0));
    let u = chord_length_parameterize(&points);
    let candidate = generate_bezier(&points, &u, left, right);
    let candidate = retract_handles(candidate[0], candidate[1], candidate[2], candidate[3]);

    if find_max_error(&candidate, &points, &u).error <= tolerance {
        Some(candidate)
    } else {
        None
    }
}

/// A normalised copy of `v`, or `None` when it has no usable length.
fn direction(v: Pt) -> Option<Pt> {
    if v.norm() > 1e-9 {
        Some(v.normalized())
    } else {
        None
    }
}

/// Fewer cubics for the same outline.
///
/// Each curve tries to absorb the ones after it for as long as one curve can
/// hold them within `tolerance`. `tolerance <= 0` keeps the chain as it is, so
/// the default output never changes.
pub fn simplify_chain(chain: &[Cubic], tolerance: f64) -> Vec<Cubic> {
    if tolerance <= 0.0 || chain.len() < 2 {
        return chain.to_vec();
    }
    let mut out: Vec<Cubic> = Vec::with_capacity(chain.len());
    let mut i = 0usize;
    while i < chain.len() {
        let mut current = chain[i];
        while i + 1 < chain.len() {
            match merge_cubics(&current, &chain[i + 1], tolerance) {
                Some(merged) => {
                    current = merged;
                    i += 1;
                }
                None => break,
            }
        }
        out.push(current);
        i += 1;
    }
    out
}

#[cfg(test)]
mod simplify_tests {
    use super::*;

    /// Three cubics that together are one smooth arc.
    fn arc() -> Vec<Cubic> {
        let mut chain = Vec::new();
        let steps = 3;
        for k in 0..steps {
            let a = k as f64 / steps as f64 * std::f64::consts::FRAC_PI_2;
            let b = (k + 1) as f64 / steps as f64 * std::f64::consts::FRAC_PI_2;
            let p = |t: f64| Pt::new(50.0 * t.cos(), 50.0 * t.sin());
            let d = |t: f64| Pt::new(-50.0 * t.sin(), 50.0 * t.cos());
            let h = (b - a) / 3.0;
            chain.push([p(a), p(a).add(d(a).scale(h)), p(b).add(d(b).scale(-h)), p(b)]);
        }
        chain
    }

    #[test]
    fn a_smooth_arc_collapses_to_fewer_curves() {
        let chain = arc();
        let simplified = simplify_chain(&chain, 0.5);
        assert!(!simplified.is_empty());
        assert!(
            simplified.len() < chain.len(),
            "{} curves became {} - nothing was saved",
            chain.len(),
            simplified.len()
        );
        // The ends stay where they were: the ring must not move.
        assert!(dist(simplified[0][0], chain[0][0]) < 1e-9);
        assert!(dist(simplified.last().unwrap()[3], chain.last().unwrap()[3]) < 1e-9);
    }

    #[test]
    fn the_simplified_curve_stays_on_the_original_one() {
        let chain = arc();
        let simplified = simplify_chain(&chain, 0.5);
        // Every sample of the old chain must be within the tolerance of the new
        // one.
        for c in &chain {
            for s in 0..=16 {
                let p = cubic_at(c, s as f64 / 16.0);
                let mut best = f64::MAX;
                for m in &simplified {
                    // Dense samples: the distance to the nearest sample is the
                    // distance to the curve plus at most half the step.
                    for t in 0..=200 {
                        best = best.min(dist(p, cubic_at(m, t as f64 / 200.0)));
                    }
                }
                assert!(best < 0.75, "a point moved {best:.3} px, tolerance 0.5");
            }
        }
    }

    #[test]
    fn a_disjoint_pair_is_never_merged() {
        let one = [Pt::new(0.0, 0.0), Pt::new(1.0, 0.0), Pt::new(2.0, 1.0), Pt::new(3.0, 1.0)];
        let far = [Pt::new(9.0, 9.0), Pt::new(10.0, 9.0), Pt::new(11.0, 10.0), Pt::new(12.0, 10.0)];
        assert!(merge_cubics(&one, &far, 10.0).is_none());
    }

    #[test]
    fn zero_tolerance_changes_nothing() {
        let chain = arc();
        assert_eq!(simplify_chain(&chain, 0.0), chain);
    }

    #[test]
    fn a_sharp_corner_survives_a_small_tolerance() {
        // Two straight pieces that meet at a right angle: one cubic cannot hold
        // both without cutting the corner, so the pair must stay split.
        let a = [Pt::new(0.0, 0.0), Pt::new(5.0, 0.0), Pt::new(10.0, 0.0), Pt::new(10.0, 0.0)];
        let b = [Pt::new(10.0, 0.0), Pt::new(10.0, 0.0), Pt::new(10.0, 5.0), Pt::new(10.0, 10.0)];
        assert!(merge_cubics(&a, &b, 0.5).is_none(), "a corner was rounded off");
    }
}
