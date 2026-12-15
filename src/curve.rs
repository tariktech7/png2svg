//! Points and cubic curves, and the numbers that say how smooth they are.

/// A point in image space as a plain pair (y grows downwards).
pub type Point = (f64, f64);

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
    pub fn sub(self, o: Pt) -> Pt {
        Pt::new(self.x - o.x, self.y - o.y)
    }
    #[inline]
    pub fn add(self, o: Pt) -> Pt {
        Pt::new(self.x + o.x, self.y + o.y)
    }
    #[inline]
    pub fn scale(self, k: f64) -> Pt {
        Pt::new(self.x * k, self.y * k)
    }
    #[inline]
    pub fn dot(self, o: Pt) -> f64 {
        self.x * o.x + self.y * o.y
    }
    #[inline]
    pub fn norm(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    /// Unit vector; falls back to `(1, 0)` for a degenerate input so no NaN can
    /// escape into the fit.
    #[inline]
    pub fn normalized(self) -> Pt {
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

#[inline]
pub fn dist(a: Pt, b: Pt) -> f64 {
    a.sub(b).norm()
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

/// The weights of the four points of a cubic.
fn bernstein(u: f64) -> [f64; 4] {
    let v = 1.0 - u;
    [v * v * v, 3.0 * u * v * v, 3.0 * u * u * v, u * u * u]
}

/// The point of a curve at `u` in `0..=1`.
pub fn cubic_at(c: &Cubic, u: f64) -> Pt {
    let b = bernstein(u);
    let mut x = 0.0;
    let mut y = 0.0;
    for k in 0..4 {
        x += b[k] * c[k].x;
        y += b[k] * c[k].y;
    }
    Pt::new(x, y)
}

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
