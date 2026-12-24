//! From a label map to smooth outlines that sit where the picture has them.
//!
//! Three ideas carry the quality of the whole program:
//!
//! 1. **Every border exists once.** The map is cut into *arcs*: the line
//!    between two areas, from one meeting point to the next. An arc is fitted a
//!    single time and both areas use the same curve, so neighbours can neither
//!    overlap nor leave a gap.
//! 2. **Soft edges are read, not thrown away.** An anti-aliased pixel that is
//!    30 % red says where the edge runs through it. The position of every piece
//!    of border is measured from the original pixels, to a fraction of a pixel,
//!    so the fit starts from the real line and not from a pixel staircase.
//! 3. **Corners are constructed.** A corner is where its two sides meet, so it
//!    is computed from the sides and stays sharp. Everything between two corners
//!    is a straight line when it is one, and a smooth curve otherwise.

use crate::curve::{cubic_at, dist, Cubic, Point, Pt};
use crate::image::{Image, Rgba};

/// Nothing: a transparent pixel, or the world outside the picture.
pub const NONE: i32 = -1;

/// How closely and how smoothly outlines are followed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// A turn of at least this many radians is a corner.
    pub corner: f64,
    /// How far, in pixels, a curve may stray from the measured border.
    pub error: f64,
}

impl Default for Fit {
    fn default() -> Self {
        Fit { corner: 60f64.to_radians(), error: 0.3 }
    }
}

/// The line between two areas, from one meeting point to the next.
pub struct Arc {
    /// What lies to the left and to the right, walking along the arc.
    pub left: i32,
    pub right: i32,
    /// Index into [`Graph::nodes`]; both are the same entry for a loop that
    /// meets nothing, where `closed` is set.
    from: usize,
    to: usize,
    closed: bool,
    /// The corners of the pixels it runs along. One entry per pixel step.
    lattice: Vec<(u32, u32)>,
    /// The measured border.
    points: Vec<Pt>,
    /// The picture has no soft pixels here, so the points still are a staircase.
    hard: bool,
}

/// One direction of one arc.
#[derive(Clone, Copy)]
struct Half {
    arc: u32,
    reversed: bool,
}

struct Node {
    at: (u32, u32),
    /// The halves that leave this point.
    out: Vec<Half>,
}

/// All borders of a label map.
pub struct Graph {
    w: usize,
    h: usize,
    arcs: Vec<Arc>,
    nodes: Vec<Node>,
}

const STEP: [(i64, i64); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)]; // N E S W

struct Map<'a> {
    labels: &'a [i32],
    w: usize,
    h: usize,
}

impl Map<'_> {
    #[inline]
    fn at(&self, x: i64, y: i64) -> i32 {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            NONE
        } else {
            self.labels[y as usize * self.w + x as usize].max(NONE)
        }
    }

    /// The four pixels around a lattice point: top left, top right, bottom
    /// left, bottom right.
    #[inline]
    fn quad(&self, x: i64, y: i64) -> [i32; 4] {
        [self.at(x - 1, y - 1), self.at(x, y - 1), self.at(x - 1, y), self.at(x, y)]
    }

    /// Does a border leave the point in this direction?
    #[inline]
    fn crack(q: [i32; 4], d: usize) -> bool {
        match d {
            0 => q[0] != q[1],
            1 => q[1] != q[3],
            2 => q[2] != q[3],
            _ => q[0] != q[2],
        }
    }

    /// The areas to the left and right of a border leaving in this direction.
    #[inline]
    fn sides(q: [i32; 4], d: usize) -> (i32, i32) {
        match d {
            0 => (q[0], q[1]),
            1 => (q[1], q[3]),
            2 => (q[3], q[2]),
            _ => (q[2], q[0]),
        }
    }

    /// Borders end here: three or more areas meet, or the border reaches the
    /// edge of the picture.
    fn is_node(&self, x: i64, y: i64, q: [i32; 4]) -> bool {
        let n = (0..4).filter(|&d| Self::crack(q, d)).count();
        if n == 0 {
            return false;
        }
        let (w, h) = (self.w as i64, self.h as i64);
        let side = x == 0 || x == w;
        let top = y == 0 || y == h;
        if (side && !top && (Self::crack(q, 1) || Self::crack(q, 3)))
            || (top && !side && (Self::crack(q, 0) || Self::crack(q, 2)))
        {
            return true;
        }
        match n {
            3 => true,
            4 => q[0] != q[3] && q[1] != q[2],
            _ => false,
        }
    }

    /// Where the border goes on after arriving in direction `d`. Only called
    /// away from nodes.
    fn onward(&self, x: i64, y: i64, d: usize) -> usize {
        let q = self.quad(x, y);
        let back = (d + 2) % 4;
        if (0..4).all(|d| Self::crack(q, d)) {
            // Two areas touch corner to corner. One of them is connected
            // through the point, the other one is cut.
            let down = if q[0] == q[3] && q[1] == q[2] { self.rarer(x, y, q) } else { q[0] == q[3] };
            return match (down, back) {
                (true, 0) => 1,
                (true, 1) => 0,
                (true, 2) => 3,
                (true, _) => 2,
                (false, 0) => 3,
                (false, 3) => 0,
                (false, 2) => 1,
                (false, _) => 2,
            };
        }
        (0..4).find(|&o| o != back && Self::crack(q, o)).unwrap_or(back)
    }

    /// On a checkerboard corner: is the top-left colour the rarer one around
    /// here? The rarer one is the thin line, and a line must not fall apart.
    fn rarer(&self, x: i64, y: i64, q: [i32; 4]) -> bool {
        let (mut a, mut b) = (0, 0);
        for dy in -3..3 {
            for dx in -3..3 {
                let l = self.at(x + dx, y + dy);
                a += (l == q[0]) as i32;
                b += (l == q[1]) as i32;
            }
        }
        a <= b
    }
}

impl Graph {
    /// Find every border of the map and measure it in `source`, the picture the
    /// labels came from. Without a source the borders follow the pixels.
    pub fn new(
        labels: &[i32],
        palette: &[Rgba],
        w: usize,
        h: usize,
        source: Option<&Image>,
    ) -> Graph {
        let map = Map { labels, w, h };
        let mut graph = Graph { w, h, arcs: Vec::new(), nodes: Vec::new() };
        if w == 0 || h == 0 || labels.len() < w * h {
            return graph;
        }
        let row = w + 1;
        // Bit 0: the step to the right of the point is done, bit 1: the one down.
        let mut done = vec![0u8; row * (h + 1)];
        let mut ids: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
        let mut loops: Vec<(i64, i64, usize)> = Vec::new();
        for y in 0..=h as i64 {
            for x in 0..=w as i64 {
                let q = map.quad(x, y);
                if q[0] == q[1] && q[0] == q[2] && q[0] == q[3] {
                    continue;
                }
                if map.is_node(x, y, q) {
                    ids.insert(y as usize * row + x as usize, graph.nodes.len());
                    graph.nodes.push(Node { at: (x as u32, y as u32), out: Vec::new() });
                } else if Map::crack(q, 1) {
                    loops.push((x, y, 1));
                }
            }
        }
        let bit = |x: i64, y: i64, d: usize| -> (usize, u8) {
            let i = |x: i64, y: i64| y as usize * row + x as usize;
            match d {
                0 => (i(x, y - 1), 2),
                1 => (i(x, y), 1),
                2 => (i(x, y), 2),
                _ => (i(x - 1, y), 1),
            }
        };
        let mut walk = |x0: i64, y0: i64, d0: usize, start: Option<usize>, graph: &mut Graph| {
            let (b, m) = bit(x0, y0, d0);
            if done[b] & m != 0 {
                return;
            }
            let (left, right) = Map::sides(map.quad(x0, y0), d0);
            let mut lattice = vec![(x0 as u32, y0 as u32)];
            let (mut x, mut y, mut d) = (x0, y0, d0);
            let end = loop {
                let (b, m) = bit(x, y, d);
                done[b] |= m;
                x += STEP[d].0;
                y += STEP[d].1;
                lattice.push((x as u32, y as u32));
                if map.is_node(x, y, map.quad(x, y)) {
                    break ids.get(&(y as usize * row + x as usize)).copied();
                }
                d = map.onward(x, y, d);
                let (b, m) = bit(x, y, d);
                if done[b] & m != 0 {
                    break None;
                }
            };
            let arc = graph.arcs.len() as u32;
            if let (Some(a), Some(b)) = (start, end) {
                graph.nodes[a].out.push(Half { arc, reversed: false });
                graph.nodes[b].out.push(Half { arc, reversed: true });
            }
            graph.arcs.push(Arc {
                left,
                right,
                from: start.unwrap_or(0),
                to: end.unwrap_or(0),
                closed: start.is_none(),
                lattice,
                points: Vec::new(),
                hard: false,
            });
        };
        for id in 0..graph.nodes.len() {
            let (x, y) = graph.nodes[id].at;
            let (x, y) = (x as i64, y as i64);
            let q = map.quad(x, y);
            for d in 0..4 {
                if Map::crack(q, d) {
                    walk(x, y, d, Some(id), &mut graph);
                }
            }
        }
        for (x, y, d) in loops {
            walk(x, y, d, None, &mut graph);
        }

        let probe = Probe { map: &map, palette, source };
        in_parallel(&mut graph.arcs, |arc| probe.measure(arc));
        graph
    }

    /// Is this arc part of the frame of the picture?
    fn on_frame(&self, arc: &Arc) -> bool {
        let (a, b) = (arc.lattice[0], arc.lattice[1]);
        (a.0 == b.0 && (a.0 == 0 || a.0 as usize == self.w))
            || (a.1 == b.1 && (a.1 == 0 || a.1 as usize == self.h))
    }

    /// The frame runs exactly along the pixels, around the corners of the
    /// picture.
    fn frame_points(&self, arc: &Arc, spots: &[Pt]) -> Vec<Pt> {
        let corner = |x: u32, y: u32| {
            (x == 0 || x as usize == self.w) && (y == 0 || y as usize == self.h)
        };
        let mut pts = Vec::with_capacity(6);
        if !arc.closed {
            pts.push(spots[arc.from]);
        }
        let inner = &arc.lattice[..arc.lattice.len() - 1];
        pts.extend(inner.iter().filter(|p| corner(p.0, p.1)).map(|p| Pt::new(p.0 as f64, p.1 as f64)));
        if !arc.closed {
            pts.push(spots[arc.to]);
        }
        pts
    }

    /// A pixel on the right of where the arc begins: inside the area whose
    /// outline it is. `None` when that is outside the picture.
    pub fn beside(&self, arc: usize, reversed: bool) -> Option<usize> {
        let l = &self.arcs[arc].lattice;
        let (a, b) = if reversed { (l[l.len() - 1], l[l.len() - 2]) } else { (l[0], l[1]) };
        let (x, y) = (a.0 as i64, a.1 as i64);
        let (px, py) = match (b.0 as i64 - x, b.1 as i64 - y) {
            (1, 0) => (x, y),
            (-1, 0) => (x - 1, y - 1),
            (0, 1) => (x - 1, y),
            _ => (x, y - 1),
        };
        let h = self.h;
        (px >= 0 && py >= 0 && px < self.w as i64 && py < h as i64)
            .then(|| py as usize * self.w + px as usize)
    }

    /// The lowest label inside a loop that meets nothing, so a caller can tell
    /// whether something has to show through it. `None` for any other arc.
    pub fn lowest_inside(&self, arc: usize, labels: &[i32]) -> Option<i32> {
        let a = &self.arcs[arc];
        if !a.closed {
            return None;
        }
        let mut rows: Vec<(u32, u32)> = a
            .lattice
            .windows(2)
            .filter(|s| s[0].0 == s[1].0)
            .map(|s| (s[0].1.min(s[1].1), s[0].0))
            .collect();
        rows.sort_unstable();
        rows.chunks(2)
            .filter(|c| c.len() == 2 && c[0].0 == c[1].0)
            .flat_map(|c| {
                let y = c[0].0 as usize * self.w;
                labels[y + c[0].1 as usize..y + c[1].1 as usize].iter().copied()
            })
            .min()
    }

    /// Fit every border with smooth curves.
    pub fn smooth(&self, fit: &Fit) -> Vec<Vec<Cubic>> {
        let spots = self.meeting_points();
        let mut jobs: Vec<(&Arc, Vec<Cubic>)> = self.arcs.iter().map(|a| (a, Vec::new())).collect();
        in_parallel(&mut jobs, |(arc, out)| {
            *out = if self.on_frame(arc) {
                straight_chain(&self.frame_points(arc, &spots), arc.closed)
            } else if arc.closed {
                fit_loop(&arc.points, arc.hard, fit)
            } else {
                fit_open(spots[arc.from], &arc.points, spots[arc.to], arc.hard, fit)
            };
        });
        jobs.into_iter().map(|(_, c)| c).collect()
    }

    /// Straight edges only. With a tolerance of 0 that is the exact outline of
    /// the pixels, otherwise the measured border with fewer points.
    pub fn polygons(&self, tolerance: f64, corner: f64) -> Vec<Vec<Pt>> {
        if tolerance <= 0.0 {
            return self
                .arcs
                .iter()
                .map(|a| {
                    let mut pts: Vec<Pt> =
                        a.lattice.iter().map(|&(x, y)| Pt::new(x as f64, y as f64)).collect();
                    drop_collinear(&mut pts);
                    pts
                })
                .collect();
        }
        let fit = Fit { corner, error: tolerance };
        self.smooth(&fit)
            .iter()
            .map(|chain| {
                let mut pts: Vec<Pt> = Vec::new();
                for c in chain {
                    let n = if is_straight(c) { 1 } else { 12 };
                    pts.extend((0..n).map(|i| cubic_at(c, i as f64 / n as f64)));
                }
                pts.extend(chain.last().map(|c| c[3]));
                let mut out = Vec::new();
                if pts.len() > 2 {
                    let mid = pts.len() / 2;
                    out.push(pts[0]);
                    douglas_peucker(&pts[..=mid], tolerance, &mut out);
                    out.push(pts[mid]);
                    douglas_peucker(&pts[mid..], tolerance, &mut out);
                    out.push(pts[pts.len() - 1]);
                    out
                } else {
                    pts
                }
            })
            .collect()
    }

    /// The closed outlines of every area, in terms of arcs: `(arc, reversed)`.
    /// The area is always on the right, so holes wind the other way.
    pub fn rings(&self, colours: usize) -> Vec<Vec<Vec<(usize, bool)>>> {
        let mut out = vec![Vec::new(); colours];
        let mut used = vec![[false; 2]; self.arcs.len()];
        for (i, arc) in self.arcs.iter().enumerate() {
            for reversed in [false, true] {
                let label = if reversed { arc.left } else { arc.right };
                if label < 0 || label as usize >= colours || used[i][reversed as usize] {
                    continue;
                }
                let ring = self.follow(i, reversed, |l| l == label, &mut used);
                out[label as usize].push(ring);
            }
        }
        out
    }

    /// The outline of everything that is not transparent.
    pub fn silhouette(&self) -> Vec<Vec<(usize, bool)>> {
        let mut out = Vec::new();
        let mut used = vec![[false; 2]; self.arcs.len()];
        for (i, arc) in self.arcs.iter().enumerate() {
            for reversed in [false, true] {
                let (l, r) = if reversed { (arc.right, arc.left) } else { (arc.left, arc.right) };
                if r >= 0 && l < 0 && !used[i][reversed as usize] {
                    out.push(self.follow(i, reversed, |l| l >= 0, &mut used));
                }
            }
        }
        out
    }

    fn follow(
        &self,
        arc: usize,
        reversed: bool,
        inside: impl Fn(i32) -> bool,
        used: &mut [[bool; 2]],
    ) -> Vec<(usize, bool)> {
        let mut ring = Vec::new();
        let (mut i, mut rev) = (arc, reversed);
        loop {
            used[i][rev as usize] = true;
            ring.push((i, rev));
            let a = &self.arcs[i];
            if a.closed {
                return ring;
            }
            let node = &self.nodes[if rev { a.from } else { a.to }];
            let next = node.out.iter().find(|h| {
                let a = &self.arcs[h.arc as usize];
                let (l, r) = if h.reversed { (a.right, a.left) } else { (a.left, a.right) };
                inside(r) && !inside(l) && !used[h.arc as usize][h.reversed as usize]
            });
            match next {
                Some(h) => (i, rev) = (h.arc as usize, h.reversed),
                None => return ring,
            }
        }
    }

    /// The areas on both sides of an arc, seen along `reversed`.
    pub fn sides(&self, arc: usize, reversed: bool) -> (i32, i32) {
        let a = &self.arcs[arc];
        if reversed { (a.right, a.left) } else { (a.left, a.right) }
    }

    /// Where three or more areas meet: the point that is closest to all the
    /// borders that end there.
    fn meeting_points(&self) -> Vec<Pt> {
        self.nodes
            .iter()
            .map(|node| {
                let at = Pt::new(node.at.0 as f64, node.at.1 as f64);
                let mut sides = Vec::with_capacity(4);
                let (mut fix_x, mut fix_y) = (None, None);
                let side_x = node.at.0 == 0 || node.at.0 as usize == self.w;
                let side_y = node.at.1 == 0 || node.at.1 as usize == self.h;
                if side_x {
                    fix_x = Some(at.x);
                }
                if side_y {
                    fix_y = Some(at.y);
                }
                for h in &node.out {
                    let arc = &self.arcs[h.arc as usize];
                    if self.on_frame(arc) {
                        continue;
                    }
                    let n = arc.points.len();
                    let reach = if arc.hard { 6 } else { 4 };
                    let near: Vec<Pt> = (0..n.min(reach))
                        .map(|k| arc.points[if h.reversed { n - 1 - k } else { k }])
                        .collect();
                    sides.extend(line_through(&near));
                }
                let mut p = meet(&sides, at, 0.15);
                if dist(p, at) > 1.5 {
                    p = at;
                }
                Pt::new(
                    fix_x.unwrap_or(p.x.clamp(0.0, self.w as f64)),
                    fix_y.unwrap_or(p.y.clamp(0.0, self.h as f64)),
                )
            })
            .collect()
    }
}

/// Put the arcs of a ring one after the other.
pub fn join_cubics(ring: &[(usize, bool)], arcs: &[Vec<Cubic>]) -> Vec<Cubic> {
    let mut out = Vec::new();
    for &(i, reversed) in ring {
        if reversed {
            out.extend(arcs[i].iter().rev().map(|c| [c[3], c[2], c[1], c[0]]));
        } else {
            out.extend_from_slice(&arcs[i]);
        }
    }
    out
}

pub fn join_points(ring: &[(usize, bool)], arcs: &[Vec<Pt>]) -> Vec<Point> {
    let mut out: Vec<Pt> = Vec::new();
    for &(i, reversed) in ring {
        // The last point of an arc is the first one of the next.
        let n = arcs[i].len().saturating_sub(1);
        if reversed {
            out.extend(arcs[i].iter().rev().take(n));
        } else {
            out.extend(arcs[i].iter().take(n));
        }
    }
    // A pixel outline that closes in the middle of a straight side.
    if out.len() > 3 {
        let n = out.len();
        if turn(out[n - 1], out[0], out[1]).abs() < 1e-12 {
            out.remove(0);
        }
    }
    out.iter().map(|p| (p.x, p.y)).collect()
}

/// Run a job for every item on all cores. The items keep their order.
fn in_parallel<T: Send>(items: &mut [T], job: impl Fn(&mut T) + Sync) {
    let threads = crate::parallel::threads();
    if items.len() < 64 || threads < 2 {
        items.iter_mut().for_each(job);
        return;
    }
    // Small portions: one outline of a photo can be as long as all the others.
    let chunk = (items.len() / (threads * 16)).max(1);
    let queue = std::sync::Mutex::new(items.chunks_mut(chunk));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let next = queue.lock().unwrap_or_else(|e| e.into_inner()).next();
                match next {
                    Some(part) => part.iter_mut().for_each(&job),
                    None => return,
                }
            });
        }
    });
}

// ------------------------------------------------------------- measuring ----

/// Reads the position of a border out of the original pixels.
struct Probe<'a> {
    map: &'a Map<'a>,
    palette: &'a [Rgba],
    source: Option<&'a Image>,
}

type Colour = [f64; 4];

/// Premultiplied, so a half transparent pixel lies halfway to "nothing".
fn colour(p: Rgba) -> Colour {
    let a = p.a as f64 / 255.0;
    [p.r as f64 * a, p.g as f64 * a, p.b as f64 * a, p.a as f64]
}

/// How far `c` lies on the way from `a` to `b`.
fn along(a: &Colour, b: &Colour, c: &Colour) -> f64 {
    let (mut num, mut den) = (0.0, 0.0);
    for k in 0..4 {
        num += (c[k] - a[k]) * (b[k] - a[k]);
        den += (b[k] - a[k]) * (b[k] - a[k]);
    }
    if den < 1.0 { 0.0 } else { num / den }
}

fn colour_gap(a: &Colour, b: &Colour) -> f64 {
    (0..4).map(|k| (a[k] - b[k]).powi(2)).sum::<f64>().sqrt()
}

impl Probe<'_> {
    fn palette(&self, label: i32) -> Colour {
        self.palette.get(label.max(0) as usize).filter(|_| label >= 0).map_or([0.0; 4], |&c| colour(c))
    }

    fn measure(&self, arc: &mut Arc) {
        let n = arc.lattice.len() - 1;
        let step = |i: usize| {
            let (a, b) = (arc.lattice[i], arc.lattice[i + 1]);
            (b.0 as i64 - a.0 as i64, b.1 as i64 - a.1 as i64)
        };
        let mut points = Vec::with_capacity(n);
        let (mut tilted, mut flat) = (0usize, 0usize);
        for i in 0..n {
            // The direction of the border around here. A step that runs across
            // it sees the edge at a hopeless angle, and its neighbours already
            // say everything about it.
            let (mut dx, mut dy) = (0i64, 0i64);
            for k in -3..=3i64 {
                let j = i as i64 + k;
                let j = if arc.closed {
                    j.rem_euclid(n as i64)
                } else if j < 0 || j >= n as i64 {
                    continue;
                } else {
                    j
                };
                let s = step(j as usize);
                dx += s.0;
                dy += s.1;
            }
            let s = step(i);
            let (own, other) = if s.0 != 0 { (dx.abs(), dy.abs()) } else { (dy.abs(), dx.abs()) };
            if n > 4 && 2 * other > 3 * own {
                continue;
            }
            let (x, y) = (arc.lattice[i].0 as i64, arc.lattice[i].1 as i64);
            let shift = self.shift(x, y, s);
            if other > 0 {
                tilted += 1;
                flat += (shift.abs() < 0.04) as usize;
            }
            // From the right side to the left one.
            let normal = (s.1 as f64, -s.0 as f64);
            points.push(Pt::new(
                x as f64 + s.0 as f64 * 0.5 + normal.0 * shift,
                y as f64 + s.1 as f64 * 0.5 + normal.1 * shift,
            ));
        }
        // Where the border is tilted, a smooth picture has soft pixels.
        arc.hard = tilted > 0 && flat * 2 > tilted;
        arc.points = points;
    }

    /// How far the border lies from the pixel edge, towards the left side.
    fn shift(&self, x: i64, y: i64, s: (i64, i64)) -> f64 {
        let Some(source) = self.source else { return 0.0 };
        // The first pixel on either side, and the way away from the border.
        let (left, away) = match s {
            (1, 0) => ((x, y - 1), (0, -1)),
            (-1, 0) => ((x - 1, y), (0, 1)),
            (0, 1) => ((x, y), (1, 0)),
            _ => ((x - 1, y - 1), (-1, 0)),
        };
        let right = (left.0 - away.0, left.1 - away.1);
        let (w, h) = (self.map.w as i64, self.map.h as i64);
        let within = |p: (i64, i64)| p.0 >= 0 && p.1 >= 0 && p.0 < w && p.1 < h;
        if !within(left) || !within(right) {
            return 0.0; // the edge of the picture is where it is
        }
        const REACH: usize = 4;
        let read = |p: (i64, i64), dir: i64| -> ([Colour; REACH], usize, i32) {
            let label = self.map.at(p.0, p.1);
            let mut px = [[0.0; 4]; REACH];
            let mut n = 0;
            while n < REACH {
                let at = (p.0 + away.0 * dir * n as i64, p.1 + away.1 * dir * n as i64);
                if !within(at) || self.map.at(at.0, at.1) != label {
                    break;
                }
                px[n] = colour(source.pixels[at.1 as usize * self.map.w + at.0 as usize]);
                n += 1;
            }
            (px, n, label)
        };
        let (l, nl, label_l) = read(left, 1);
        let (r, nr, label_r) = read(right, -1);
        let (pl, pr) = (self.palette(label_l), self.palette(label_r));
        // The clean colour of each side: a few pixels away from the border, or
        // the palette when the side is too thin to have a clean pixel.
        let a = if nl >= 3 { l[nl - 1] } else { pl };
        let b = if nr >= 3 { r[nr - 1] } else { pr };
        let contrast = colour_gap(&a, &b);
        let settled = |px: &[Colour; REACH], n: usize| {
            n < 3 || colour_gap(&px[n - 1], &px[n - 2]) < 0.15 * contrast
        };
        if contrast > 14.0 && settled(&l, nl) && settled(&r, nr) {
            // A real edge. What the other colour covers on this side, plus what
            // this one covers over there, is exactly where the line runs.
            let side = |px: &[Colour; REACH], n: usize, own: &Colour, other: &Colour| {
                let mut sum = 0.0;
                for (i, c) in px.iter().enumerate().take(n.min(3)) {
                    // A thin shape shares its pixels with its other border.
                    let share = if n < REACH { (n as f64 / 2.0 - i as f64).clamp(0.0, 1.0) } else { 1.0 };
                    sum += along(own, other, c).clamp(0.0, 1.0) * share;
                }
                sum
            };
            return (side(&l, nl, &a, &b) - side(&r, nr, &b, &a)).clamp(-1.3, 1.3);
        }
        // A slope: the border is where the colour passes the middle between the
        // two palette entries.
        let (tl, tr) = (along(&pl, &pr, &l[0]), along(&pl, &pr, &r[0]));
        if tr - tl > 1e-3 {
            0.5 - ((0.5 - tl) / (tr - tl)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

// --------------------------------------------------------------- fitting ----

fn turn(a: Pt, b: Pt, c: Pt) -> f64 {
    let (u, v) = (b.sub(a), c.sub(b));
    (u.x * v.y - u.y * v.x).atan2(u.dot(v))
}

fn drop_collinear(pts: &mut Vec<Pt>) {
    let mut out: Vec<Pt> = Vec::with_capacity(pts.len());
    for &p in pts.iter() {
        while out.len() >= 2 && turn(out[out.len() - 2], out[out.len() - 1], p).abs() < 1e-12 {
            out.pop();
        }
        out.push(p);
    }
    *pts = out;
}

fn line(a: Pt, b: Pt) -> Cubic {
    let d = b.sub(a);
    [a, a.add(d.scale(1.0 / 3.0)), a.add(d.scale(2.0 / 3.0)), b]
}

/// Both handles on the chord, within a hundredth of a pixel.
pub fn is_straight(c: &Cubic) -> bool {
    let d = c[3].sub(c[0]);
    let len = d.norm();
    len > 1e-9
        && [c[1], c[2]].iter().all(|p| {
            let v = p.sub(c[0]);
            let t = v.dot(d) / len;
            (v.x * d.y - v.y * d.x).abs() / len < 0.01 && t >= -0.01 && t <= len + 0.01
        })
}

fn straight_chain(pts: &[Pt], closed: bool) -> Vec<Cubic> {
    let mut out: Vec<Cubic> = pts.windows(2).map(|w| line(w[0], w[1])).collect();
    if closed && dist(pts[0], pts[pts.len() - 1]) > 1e-9 {
        out.push(line(pts[pts.len() - 1], pts[0]));
    }
    out
}

/// The line that lies closest to the points: a point on it and its direction.
fn line_through(pts: &[Pt]) -> Option<(Pt, Pt)> {
    if pts.len() < 2 {
        return None;
    }
    let n = pts.len() as f64;
    let c = pts.iter().fold(Pt::new(0.0, 0.0), |s, p| s.add(*p)).scale(1.0 / n);
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for p in pts {
        let d = p.sub(c);
        xx += d.x * d.x;
        xy += d.x * d.y;
        yy += d.y * d.y;
    }
    if xx + yy < 1e-12 {
        return None;
    }
    let angle = 0.5 * (2.0 * xy).atan2(xx - yy);
    let mut dir = Pt::new(angle.cos(), angle.sin());
    if dir.dot(pts[pts.len() - 1].sub(pts[0])) < 0.0 {
        dir = dir.scale(-1.0);
    }
    Some((c, dir))
}

fn off_line(l: &(Pt, Pt), p: Pt) -> f64 {
    let d = p.sub(l.0);
    (d.x * l.1.y - d.y * l.1.x).abs()
}

/// The point closest to all the lines; `pull` holds it near `at` where the
/// lines alone leave it open.
fn meet(lines: &[(Pt, Pt)], at: Pt, pull: f64) -> Pt {
    let (mut a, mut b, mut d) = (pull, 0.0, pull);
    let (mut u, mut v) = (0.0, 0.0);
    for (p, dir) in lines {
        let p = p.sub(at);
        let (xx, xy, yy) = (1.0 - dir.x * dir.x, -dir.x * dir.y, 1.0 - dir.y * dir.y);
        a += xx;
        b += xy;
        d += yy;
        u += xx * p.x + xy * p.y;
        v += xy * p.x + yy * p.y;
    }
    let det = a * d - b * b;
    if det.abs() < 1e-9 {
        return at;
    }
    at.add(Pt::new((u * d - v * b) / det, (a * v - b * u) / det))
}

/// A piece of border between two fixed points, with the arc length of every
/// point.
struct Run {
    pts: Vec<Pt>,
    at: Vec<f64>,
}

impl Run {
    fn new(pts: Vec<Pt>) -> Run {
        let mut at = Vec::with_capacity(pts.len());
        let mut s = 0.0;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                s += dist(*p, pts[i - 1]);
            }
            at.push(s);
        }
        Run { pts, at }
    }

    /// Position and direction of the border around point `i`, from a parabola
    /// through its neighbours. `lo..=hi` limits which ones may be used.
    fn local(&self, i: usize, half: usize, lo: usize, hi: usize) -> (Pt, Pt) {
        let (a, b) = (i.saturating_sub(half).max(lo), (i + half).min(hi));
        let (mut s1, mut s2, mut s3, mut s4) = (0.0, 0.0, 0.0, 0.0);
        let (mut t0, mut t1, mut t2) = (Pt::new(0.0, 0.0), Pt::new(0.0, 0.0), Pt::new(0.0, 0.0));
        let n = (b - a + 1) as f64;
        for k in a..=b {
            let s = self.at[k] - self.at[i];
            let p = self.pts[k].sub(self.pts[i]);
            let ss = s * s;
            s1 += s;
            s2 += ss;
            s3 += ss * s;
            s4 += ss * ss;
            t0 = t0.add(p);
            t1 = t1.add(p.scale(s));
            t2 = t2.add(p.scale(ss));
        }
        let det = n * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
        if b - a < 3 || det.abs() < 1e-9 {
            let dir = self.pts[b].sub(self.pts[a]);
            return (self.pts[i], dir.normalized());
        }
        let solve = |r0: f64, r1: f64, r2: f64| {
            let c0 = r0 * (s2 * s4 - s3 * s3) - s1 * (r1 * s4 - s3 * r2) + s2 * (r1 * s3 - s2 * r2);
            let c1 = n * (r1 * s4 - r2 * s3) - r0 * (s1 * s4 - s3 * s2) + s2 * (s1 * r2 - r1 * s2);
            (c0 / det, c1 / det)
        };
        let (x, dx) = solve(t0.x, t1.x, t2.x);
        let (y, dy) = solve(t0.y, t1.y, t2.y);
        (self.pts[i].add(Pt::new(x, y)), Pt::new(dx, dy).normalized())
    }
}

struct Corner {
    /// The corner lies after this point.
    after: usize,
    at: Pt,
    score: f64,
    /// How far from here the pixels hold both sides at once. What was measured
    /// in them belongs to neither.
    blur: f64,
}

/// How far the points jump from one side of the border to the other: next to
/// nothing in a clean picture, up to a third of a pixel after JPEG or a cheap
/// smoothing. A bend does not count, it goes one way.
fn roughness(pts: &[Pt], closed: bool) -> f64 {
    let n = pts.len();
    if n < 12 {
        return 0.0;
    }
    let off = |i: usize| {
        let (a, p, b) = (pts[i % n], pts[(i + 1) % n], pts[(i + 2) % n]);
        let d = b.sub(a);
        let v = p.sub(a);
        (v.x * d.y - v.y * d.x) / d.norm().max(1e-9)
    };
    let count = if closed { n } else { n - 2 };
    let mut jumps: Vec<f64> = (1..count).map(|i| (off(i) - off(i - 1)).abs() / 2.0).collect();
    let at = jumps.len() * 4 / 5;
    *jumps.select_nth_unstable_by(at, f64::total_cmp).1
}

/// How far the middle of a stretch hangs off its own line, against its ends. A
/// flat arc does, noise does not care where it is.
fn sag(l: &(Pt, Pt), pts: &[Pt]) -> f64 {
    let third = (pts.len() / 3).max(1);
    let mean = |part: &[Pt]| {
        part.iter()
            .map(|p| {
                let d = p.sub(l.0);
                d.x * l.1.y - d.y * l.1.x
            })
            .sum::<f64>()
            / part.len().max(1) as f64
    };
    let last = pts.len() - third;
    mean(&pts[third.min(last)..last.max(third)]) - (mean(&pts[..third]) + mean(&pts[last..])) / 2.0
}

/// Find the corners of a line of points. `closed` means the last point is next
/// to the first one.
fn corners(pts: &[Pt], closed: bool, hard: bool, min_turn: f64) -> Vec<Corner> {
    let n = pts.len();
    let mut found: Vec<Corner> = Vec::new();
    if n < 4 {
        return found;
    }
    let get = |i: i64| -> Option<Pt> {
        if closed {
            Some(pts[i.rem_euclid(n as i64) as usize])
        } else if i < 0 || i >= n as i64 {
            None
        } else {
            Some(pts[i as usize])
        }
    };
    // A long look first, then a short one for small serifs and steps. Rough
    // borders need an even longer one, where the noise averages out.
    let looks: &[(f64, f64, f64)] = if hard {
        &[(0.6, 7.0, 0.42), (0.2, 3.6, 0.16), (0.2, 2.5, 0.02)]
    } else if roughness(pts, closed) > ROUGH {
        &[(0.75, 5.0, 0.12), (1.2, 9.5, 0.36), (0.2, 2.9, 0.09)]
    } else {
        &[(0.75, 5.0, 0.12), (0.2, 2.9, 0.09)]
    };
    let gaps = if closed { n } else { n - 1 };
    let mut side: [Vec<Pt>; 2] = [Vec::new(), Vec::new()];
    for &(skip, reach, bend) in looks {
        let mut here: Vec<Corner> = Vec::new();
        for i in 0..gaps as i64 {
            let (Some(p), Some(q)) = (get(i), get(i + 1)) else { continue };
            // Cheap test first: nothing turns here.
            if let (Some(a), Some(b)) = (get(i - 2), get(i + 3)) {
                if turn(a, p.add(q).scale(0.5), b).abs() < min_turn * 0.45 {
                    continue;
                }
            }
            let mid = p.add(q).scale(0.5);
            for (k, s) in side.iter_mut().enumerate() {
                s.clear();
                for j in 0..12i64 {
                    let Some(r) = get(if k == 0 { i - j } else { i + 1 + j }) else { break };
                    if j as usize * 2 >= n {
                        break;
                    }
                    let d = dist(r, mid);
                    if d > reach {
                        break;
                    }
                    if d >= skip {
                        s.push(r);
                    }
                }
            }
            if side[0].len() < 2 || side[1].len() < 2 || side[0].len() + side[1].len() < 5 {
                continue;
            }
            side[0].reverse();
            let (Some(a), Some(b)) = (line_through(&side[0]), line_through(&side[1])) else { continue };
            let angle = (a.1.x * b.1.y - a.1.y * b.1.x).atan2(a.1.dot(b.1)).abs();
            if angle < min_turn {
                continue;
            }
            let worst = |l: &(Pt, Pt), s: &[Pt]| s.iter().map(|p| off_line(l, *p)).fold(0.0, f64::max);
            let bent = worst(&a, &side[0]).max(worst(&b, &side[1]));
            if bent > bend || reach > 9.0 && side[0].len().min(side[1].len()) < 5 {
                continue;
            }
            if reach > 9.0 && sag(&a, &side[0]).abs().max(sag(&b, &side[1]).abs()) > 0.12 {
                continue;
            }
            let x = meet(&[a, b], mid, 1e-9);
            // A round bend lies well inside the point where its sides would
            // meet. A corner does not, only the last bit of a sharp tip is lost
            // between the pixels.
            let gap = dist(x, p).min(dist(x, q)).min(dist(x, mid));
            let open = (std::f64::consts::PI - angle).max(0.2);
            let allowed = 0.25 + 0.5 / (open / 2.0).tan() + if hard { 0.2 } else { 0.0 };
            if gap > allowed.min(2.6) {
                continue;
            }
            // The corner has to lie between its sides.
            let (da, db) = (x.sub(side[0][side[0].len() - 1]), side[1][0].sub(x));
            if da.dot(a.1) < -0.3 || db.dot(b.1) < -0.3 {
                continue;
            }
            let blur = (0.7 / (open / 2.0).tan()).min(3.0);
            here.push(Corner { after: i as usize, at: x, score: angle - bent * 2.0 - dist(x, mid) * 0.5, blur });
        }
        here.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.after.cmp(&b.after)));
        for c in here {
            if found.iter().all(|f| dist(f.at, c.at) > 1.8) {
                found.push(c);
            }
        }
    }
    found.sort_by_key(|c| c.after);
    found.dedup_by_key(|c| c.after);
    found
}

/// The points of a border between two ends, without the ones that the pixels
/// right at the ends got wrong. Each end comes with its blur.
fn section(from: (Pt, f64), pts: impl Iterator<Item = Pt>, to: (Pt, f64), hard: bool) -> Run {
    let mid: Vec<Pt> = pts.collect();
    let room = |blur: f64| match mid.len() {
        0..=3 => 0.3,
        _ if hard => 0.4,
        4..=9 => 0.8,
        _ => blur.max(0.8),
    };
    let (a, b) = (room(from.1), room(to.1));
    let mut out = vec![from.0];
    out.extend(mid.iter().filter(|p| dist(**p, from.0) > a && dist(**p, to.0) > b));
    out.push(to.0);
    Run::new(out)
}

fn fit_open(from: Pt, pts: &[Pt], to: Pt, hard: bool, fit: &Fit) -> Vec<Cubic> {
    let found = corners(pts, false, hard, fit.corner);
    let mut out = Vec::new();
    let (mut start, mut first) = ((from, 0.0), 0usize);
    for c in found {
        // Too close to the end: the meeting point already is that corner.
        if dist(c.at, from) < 1.2 || dist(c.at, to) < 1.2 || c.after + 1 <= first {
            continue;
        }
        let end = (c.at, c.blur);
        fit_section(&section(start, pts[first..=c.after].iter().copied(), end, hard), hard, fit, &mut out);
        start = end;
        first = c.after + 1;
    }
    fit_section(&section(start, pts[first.min(pts.len())..].iter().copied(), (to, 0.0), hard), hard, fit, &mut out);
    if out.is_empty() {
        out.push(line(from, to));
    }
    out
}

fn fit_loop(pts: &[Pt], hard: bool, fit: &Fit) -> Vec<Cubic> {
    let n = pts.len();
    if n < 3 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let found = corners(pts, true, hard, fit.corner);
    if found.len() >= 2 {
        let mut found = found;
        sharpen(pts, &mut found, hard, fit);
        for (k, c) in found.iter().enumerate() {
            let next = &found[(k + 1) % found.len()];
            let count = (next.after + n - c.after - 1) % n + 1;
            let piece = (1..=count).map(|j| pts[(c.after + j) % n]);
            let ends = ((c.at, c.blur), (next.at, next.blur));
            fit_section(&section(ends.0, piece, ends.1, hard), hard, fit, &mut out);
        }
        return out;
    }
    if let [c] = &found[..] {
        let piece = (1..=n).map(|j| pts[(c.after + j) % n]);
        fit_section(&section((c.at, c.blur), piece, (c.at, c.blur), hard), hard, fit, &mut out);
        return out;
    }
    // No corner anywhere: a smooth blob. Its curves start and end where it is
    // widest, the way a designer would set the points of a circle.
    let long = !hard && n as f64 > LONG && roughness(pts, true) > ROUGH;
    let half = if long { 4 } else { smoothing(hard) };
    let wrapped: Vec<Pt> = (0..n + 2 * half + 1).map(|i| pts[(i + n - half) % n]).collect();
    let run = Run::new(wrapped);
    let last = run.pts.len() - 1;
    let round: Vec<Pt> = (0..n)
        .map(|i| if n >= 10 { run.local(i + half, half, 0, last).0 } else { pts[i] })
        .collect();
    let mut stops: Vec<(usize, Pt)> = Vec::new();
    for dir in [Pt::new(0.0, -1.0), Pt::new(1.0, 0.0), Pt::new(0.0, 1.0), Pt::new(-1.0, 0.0)] {
        let best = round.iter().map(|p| p.dot(dir)).fold(f64::MIN, f64::max);
        let near = if hard { 0.25 } else { 0.06 };
        // The middle of the flat stretch at the top.
        let top = (0..n).max_by(|&a, &b| round[a].dot(dir).total_cmp(&round[b].dot(dir))).unwrap_or(0);
        let reach = |sign: i64| {
            (1..(n / 8).max(1) as i64)
                .take_while(|k| round[(top as i64 + sign * k).rem_euclid(n as i64) as usize].dot(dir) > best - near)
                .count() as i64
        };
        let i = (top as i64 + (reach(1) - reach(-1)) / 2).rem_euclid(n as i64) as usize;
        stops.push((i, Pt::new(-dir.y, dir.x)));
    }
    stops.sort_by_key(|s| s.0);
    stops.dedup_by_key(|s| s.0);
    // Which way round the tangents point.
    let area: f64 = (0..n).map(|i| pts[i].x * pts[(i + 1) % n].y - pts[(i + 1) % n].x * pts[i].y).sum();
    let sign = if area >= 0.0 { 1.0 } else { -1.0 };
    let tolerance = tolerance(hard, fit).max(if long { 0.4 } else { 0.0 });
    for k in 0..stops.len() {
        let (i, ta) = stops[k];
        let (j, tb) = stops[(k + 1) % stops.len()];
        let count = (j + n - i - 1) % n + 1;
        let piece: Vec<Pt> = (0..=count).map(|s| round[(i + s) % n]).collect();
        let run = Run::new(piece);
        schneider(&run, 0, run.pts.len() - 1, ta.scale(sign), tb.scale(-sign), tolerance, half, &mut out);
    }
    out
}

/// Where both sides of a corner are straight all the way, the corner is the
/// crossing of the whole sides, not just of their last few pixels.
fn sharpen(pts: &[Pt], found: &mut [Corner], hard: bool, fit: &Fit) {
    let (n, m) = (pts.len(), found.len());
    let rough = !hard && roughness(pts, true) > ROUGH;
    let limit = tolerance(hard, fit).min(if hard { 0.6 } else { 0.25 }).max(if rough { 0.4 } else { 0.0 });
    let sides: Vec<Option<(Pt, Pt)>> = (0..m)
        .map(|k| {
            let (c, next) = (&found[k], &found[(k + 1) % m]);
            let count = (next.after + n - c.after - 1) % n + 1;
            let inner: Vec<Pt> = (1..=count)
                .map(|j| pts[(c.after + j) % n])
                .filter(|p| dist(*p, c.at) > c.blur.max(0.9) && dist(*p, next.at) > next.blur.max(0.9))
                .collect();
            let l = line_through(&inner).filter(|_| inner.len() >= 3)?;
            let straight = !rough || inner.len() >= 6 && sag(&l, &inner).abs() < 0.12;
            (straight && inner.iter().all(|p| off_line(&l, *p) <= limit)).then_some(l)
        })
        .collect();
    for k in 0..m {
        if let (Some(a), Some(b)) = (sides[(k + m - 1) % m], sides[k]) {
            let x = meet(&[a, b], found[k].at, 1e-6);
            if dist(x, found[k].at) < 1.0 {
                found[k].at = x;
            }
        }
    }
}

/// From here on a border counts as rough.
const ROUGH: f64 = 0.04;
/// A rough border longer than this, in pixels, is smoothed more.
const LONG: f64 = 90.0;

fn smoothing(hard: bool) -> usize {
    if hard { 4 } else { 2 }
}

fn tolerance(hard: bool, fit: &Fit) -> f64 {
    if hard { fit.error.max(0.55) } else { fit.error.max(0.02) }
}

/// Fit the stretch between two corners.
fn fit_section(run: &Run, hard: bool, fit: &Fit, out: &mut Vec<Cubic>) {
    let last = run.pts.len() - 1;
    let (a, b) = (run.pts[0], run.pts[last]);
    let tolerance = tolerance(hard, fit);
    let rough = !hard && roughness(&run.pts, false) > ROUGH;
    if last < 2 {
        if dist(a, b) > 1e-9 {
            out.push(line(a, b));
        }
        return;
    }
    let chord = b.sub(a);
    if chord.norm() > 1e-6 {
        let whole = (a, chord.normalized());
        let mut sum = 0.0;
        let mut worst = 0.0f64;
        for p in &run.pts {
            let d = p.sub(a);
            let off = d.x * whole.1.y - d.y * whole.1.x;
            sum += off;
            worst = worst.max(off.abs());
        }
        // Straight means: never far off, and not leaning to one side.
        let lean = (sum / run.pts.len() as f64).abs();
        let even = rough && worst <= 0.55 && lean <= 0.12 && sag(&whole, &run.pts).abs() < 0.12;
        if even || worst <= tolerance.max(0.15) && lean <= 0.35 * tolerance.max(0.15) {
            out.push(line(a, b));
            return;
        }
    }
    // On a small shape every bend is meant.
    let long = rough && run.at[last] > LONG;
    let half = if long { 4 } else { smoothing(hard) };
    let tolerance = if long { tolerance.max(0.4) } else { tolerance };
    // Calm the points down, but leave both ends alone.
    let mut calm = run.pts.clone();
    if last >= 6 {
        for (i, p) in calm.iter_mut().enumerate().take(last).skip(1) {
            let room = i.min(last - i).min(half);
            if room >= 2 {
                *p = run.local(i, room, 0, last).0;
            }
        }
    }
    let calm = Run::new(calm);
    let reach = if hard || long { 7 } else { 5 };
    let end = |i: usize| calm.local(i, reach, 0, last).1;
    let stops = if hard { Vec::new() } else { straight_parts(&calm, rough) };
    let mut at = 0;
    let mut dir = end(0);
    for (s, e) in stops {
        let Some((p, d)) = line_through(&calm.pts[s..=e]) else { continue };
        let on = |q: Pt| p.add(d.scale(q.sub(p).dot(d)));
        let (ps, pe) = (if s == 0 { a } else { on(calm.pts[s]) }, if e == last { b } else { on(calm.pts[e]) });
        if s > at {
            let mut part = calm.pts[at..=s].to_vec();
            part[0] = out_end(out, at, calm.pts[at]);
            let n = part.len() - 1;
            part[n] = ps;
            let part = Run::new(part);
            schneider(&part, 0, n, dir, d.scale(-1.0), tolerance, half, out);
        }
        out.push(line(ps, pe));
        at = e;
        dir = d;
    }
    if at < last {
        let mut part = calm.pts[at..].to_vec();
        part[0] = out_end(out, at, calm.pts[at]);
        let n = part.len() - 1;
        schneider(&Run::new(part), 0, n, dir, end(last).scale(-1.0), tolerance, half, out);
    }
}

/// The point the next curve starts at: where the last one ended.
fn out_end(out: &[Cubic], at: usize, or: Pt) -> Pt {
    match out.last() {
        Some(c) if at > 0 => c[3],
        _ => or,
    }
}

/// Long stretches that really are straight, like the sides of a rounded
/// rectangle. Fitting them together with the curve next to them would bend them.
fn straight_parts(run: &Run, rough: bool) -> Vec<(usize, usize)> {
    // Noise hides a slight bend, so a rough border has to be straight for
    // longer.
    let (least, hang, off) = if rough { (60.0, 0.04, 0.3) } else { (24.0, 0.035, 0.14) };
    let n = run.pts.len();
    let mut out = Vec::new();
    let mut s = 0;
    let good = |a: usize, b: usize| {
        let pts = &run.pts[a..=b];
        line_through(pts).map_or(false, |l| sag(&l, pts).abs() < hang && pts.iter().all(|p| off_line(&l, *p) < off))
    };
    while s + 4 < n {
        let Some(mut e) = (s..n).find(|&e| run.at[e] - run.at[s] >= least) else { break };
        if !good(s, e) {
            s += 1;
            continue;
        }
        let mut step = 16;
        while step > 0 {
            if e + step < n && good(s, e + step) {
                e += step;
            } else {
                step /= 2;
            }
        }
        out.push((s, e));
        s = e + 1;
    }
    out
}

/// Schneider's least-squares fit: one cubic, and two of them where one is not
/// enough. The tangents point into the curve at both ends.
#[allow(clippy::too_many_arguments)]
fn schneider(run: &Run, a: usize, b: usize, ta: Pt, tb: Pt, tolerance: f64, half: usize, out: &mut Vec<Cubic>) {
    let (p, q) = (run.pts[a], run.pts[b]);
    let len = run.at[b] - run.at[a];
    if b - a < 2 || len < 1e-9 {
        if dist(p, q) > 1e-9 {
            let h = dist(p, q) / 3.0;
            out.push([p, p.add(ta.scale(h)), q.add(tb.scale(h)), q]);
        }
        return;
    }
    let pts = &run.pts[a..=b];
    let mut u: Vec<f64> = run.at[a..=b].iter().map(|s| (s - run.at[a]) / len).collect();
    let mut best: Option<(f64, usize, Cubic)> = None;
    for round in 0..5 {
        let c = least_squares(pts, &u, ta, tb);
        let (mut worst, mut at) = (0.0, pts.len() / 2);
        for (i, (p, &t)) in pts.iter().zip(&u).enumerate() {
            let d = dist(cubic_at(&c, t), *p);
            if d > worst {
                (worst, at) = (d, i);
            }
        }
        if best.map_or(true, |b| worst < b.0) {
            best = Some((worst, at, c));
        }
        // Hopeless cases are not worth more rounds.
        if worst <= tolerance * 0.5 || worst > tolerance * 12.0 {
            break;
        }
        if round < 4 {
            reparameterise(&c, pts, &mut u);
        }
    }
    let Some((worst, at, c)) = best else { return };
    if worst <= tolerance {
        out.push(c);
        return;
    }
    // Not at the very ends: a piece of two points says nothing.
    let room = (pts.len() / 5).clamp(1, 6);
    let m = a + at.clamp(room, pts.len() - 1 - room);
    let dir = run.local(m, half + 2, a, b).1;
    schneider(run, a, m, ta, dir.scale(-1.0), tolerance, half, out);
    schneider(run, m, b, dir, tb, tolerance, half, out);
}

fn least_squares(pts: &[Pt], u: &[f64], ta: Pt, tb: Pt) -> Cubic {
    let (p, q) = (pts[0], pts[pts.len() - 1]);
    let (mut c00, mut c01, mut c11, mut x0, mut x1) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (pt, &t) in pts.iter().zip(u) {
        let s = 1.0 - t;
        let (b0, b1, b2, b3) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
        let (a1, a2) = (ta.scale(b1), tb.scale(b2));
        c00 += a1.dot(a1);
        c01 += a1.dot(a2);
        c11 += a2.dot(a2);
        let rest = pt.sub(p.scale(b0 + b1)).sub(q.scale(b2 + b3));
        x0 += a1.dot(rest);
        x1 += a2.dot(rest);
    }
    let chord = dist(p, q);
    let det = c00 * c11 - c01 * c01;
    let (mut ha, mut hb) = if det.abs() > 1e-9 * (c00 * c11).max(1e-12) {
        ((x0 * c11 - x1 * c01) / det, (c00 * x1 - c01 * x0) / det)
    } else {
        (0.0, 0.0)
    };
    // The length of the points bounds a sensible handle.
    let len: f64 = pts.windows(2).map(|w| dist(w[0], w[1])).sum();
    let (low, high) = (0.02 * chord.max(len * 0.2), 0.9 * len);
    if !(ha > low && hb > low && ha < high && hb < high) {
        // One handle at a time is better than giving up on both.
        let third = len.max(chord) / 3.0;
        (ha, hb) = (third, third);
        if c00 > 1e-9 {
            let v = (x0 - c01 * hb) / c00;
            if v > low && v < high {
                ha = v;
            }
        }
        if c11 > 1e-9 {
            let v = (x1 - c01 * ha) / c11;
            if v > low && v < high {
                hb = v;
            }
        }
    }
    [p, p.add(ta.scale(ha)), q.add(tb.scale(hb)), q]
}

/// Move every parameter to the closest point of the curve.
fn reparameterise(c: &Cubic, pts: &[Pt], u: &mut [f64]) {
    let d1: Vec<Pt> = (0..3).map(|i| c[i + 1].sub(c[i]).scale(3.0)).collect();
    let d2 = [d1[1].sub(d1[0]).scale(2.0), d1[2].sub(d1[1]).scale(2.0)];
    let last = u.len() - 1;
    for i in 1..last {
        let t = u[i];
        let s = 1.0 - t;
        let off = cubic_at(c, t).sub(pts[i]);
        let v = d1[0].scale(s * s).add(d1[1].scale(2.0 * s * t)).add(d1[2].scale(t * t));
        let a = d2[0].scale(s).add(d2[1].scale(t));
        let den = v.dot(v) + off.dot(a);
        if den.abs() > 1e-9 {
            u[i] = (t - off.dot(v) / den).clamp(0.0, 1.0);
        }
    }
    for i in 1..=last {
        if u[i] < u[i - 1] {
            u[i] = u[i - 1];
        }
    }
}

fn douglas_peucker(pts: &[Pt], tolerance: f64, out: &mut Vec<Pt>) {
    if pts.len() < 3 {
        return;
    }
    let (a, b) = (pts[0], pts[pts.len() - 1]);
    let d = b.sub(a);
    let len = d.norm();
    let (mut worst, mut at) = (0.0, 0);
    for (i, p) in pts.iter().enumerate().skip(1).take(pts.len() - 2) {
        let v = p.sub(a);
        let off = if len < 1e-9 { v.norm() } else { (v.x * d.y - v.y * d.x).abs() / len };
        if off > worst {
            (worst, at) = (off, i);
        }
    }
    if worst > tolerance {
        douglas_peucker(&pts[..=at], tolerance, out);
        out.push(pts[at]);
        douglas_peucker(&pts[at..], tolerance, out);
    }
}

/// Give areas smaller than `min_area` pixels to the neighbour they share the
/// longest border with. A long thin line is a drawing, not dirt, and stays.
///
/// This happens on the map and not on the finished outlines: dropping an
/// outline would leave a hole in the picture.
pub fn absorb_small(
    labels: &[i32],
    palette: &[Rgba],
    source: Option<&Image>,
    w: usize,
    h: usize,
    min_area: f64,
) -> Option<Vec<i32>> {
    if min_area <= 1.0 || w == 0 || h == 0 || labels.len() < w * h {
        return None;
    }
    let open = crate::edges::small_areas(labels, w, h, |label, size, rim, outer| {
        let (size, rim) = (size as f64, rim as f64);
        let line = rim >= min_area && rim >= 6.0 * size.sqrt();
        !(size >= min_area || line || (label < 0 && outer))
    })?;
    let mut out = labels.to_vec();
    let colours: Vec<_> = palette.iter().map(|c| crate::palette::seen(*c)).collect();
    crate::edges::grow(&mut out, open, (w, h), 1, &colours, |i| match source {
        Some(s) => crate::palette::seen(s.pixels[i]),
        None => colours.get(labels[i].max(0) as usize).copied().unwrap_or_default(),
    });
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::max_radial_deviation;

    const INK: Rgba = Rgba::new(20, 30, 60, 255);
    const PAPER: Rgba = Rgba::new(250, 250, 245, 255);

    /// Draw a shape with soft edges, the way every program exports one.
    fn drawn(w: usize, h: usize, inside: impl Fn(f64, f64) -> bool) -> (Image, Vec<i32>) {
        let mut img = Image::blank(w, h);
        let mut labels = vec![0; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut n = 0;
                for k in 0..256 {
                    let (sx, sy) = ((k % 16) as f64, (k / 16) as f64);
                    n += inside(x as f64 + (sx + 0.5) / 16.0, y as f64 + (sy + 0.5) / 16.0) as u32;
                }
                let t = n as f64 / 256.0;
                let mix = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * t).round() as u8;
                img.pixels[y * w + x] =
                    Rgba::new(mix(PAPER.r, INK.r), mix(PAPER.g, INK.g), mix(PAPER.b, INK.b), 255);
                labels[y * w + x] = (t >= 0.5) as i32;
            }
        }
        (img, labels)
    }

    fn outline(w: usize, h: usize, inside: impl Fn(f64, f64) -> bool) -> Vec<Vec<Cubic>> {
        let (img, labels) = drawn(w, h, inside);
        let g = Graph::new(&labels, &[PAPER, INK], w, h, Some(&img));
        let arcs = g.smooth(&Fit { corner: 55f64.to_radians(), error: 0.3 });
        g.rings(2)[1].iter().map(|r| join_cubics(r, &arcs)).collect()
    }

    #[test]
    fn a_cheaply_smoothed_triangle_keeps_its_tips() {
        // Four steps of grey per pixel instead of 256: the border jumps by up
        // to a third of a pixel.
        let img = crate::decode::decode_image(include_bytes!("../testdata/logo.png")).expect("a picture");
        let labels: Vec<i32> = img.pixels.iter().map(|p| (p.a >= 128 && p.g > 150 && p.r < 150) as i32 - 1).collect();
        let green = [Rgba::new(94, 168, 108, 255)];
        let graph = Graph::new(&labels, &green, img.width, img.height, Some(&img));
        let sides = graph.smooth(&Fit { corner: 60f64.to_radians(), error: 0.3 });
        assert_eq!(sides[0].len(), 3, "{:?}", sides[0]);
        assert!(sides[0].iter().all(is_straight));
        for tip in [(104.0, 150.2), (132.2, 200.0), (75.8, 200.0)] {
            let near = sides[0].iter().map(|c| dist(c[0], Pt::new(tip.0, tip.1))).fold(9.0, f64::min);
            assert!(near < 0.5, "{tip:?} is {near:.2} off");
        }
    }

    #[test]
    fn a_soft_circle_comes_back_as_a_circle() {
        for r in [4.0, 9.3, 40.0, 110.0] {
            let c = r + 3.37;
            let size = (2.0 * c) as usize + 3;
            let rings = outline(size, size, |x, y| (x - c).hypot(y - c) <= r);
            assert_eq!(rings.len(), 1);
            let off = max_radial_deviation(&rings[0], c, c, r);
            assert!(off < 0.16, "radius {r}: {off:.3} px off");
            assert!(rings[0].len() <= 8, "radius {r}: {} curves", rings[0].len());
        }
    }

    #[test]
    fn a_tilted_square_keeps_four_sharp_corners() {
        let (s, c) = 0.3f64.sin_cos();
        let inside = |x: f64, y: f64| {
            let (u, v) = ((x - 40.0) * c + (y - 40.0) * s, (y - 40.0) * c - (x - 40.0) * s);
            u.abs() <= 22.0 && v.abs() <= 15.0
        };
        let rings = outline(80, 80, inside);
        assert_eq!(rings[0].len(), 4, "four sides: {:?}", rings[0]);
        for (u, v) in [(22.0, 15.0), (-22.0, 15.0), (22.0, -15.0), (-22.0, -15.0)] {
            let p = Pt::new(40.0 + u * c - v * s, 40.0 + u * s + v * c);
            let off = rings[0].iter().map(|k| dist(k[0], p)).fold(f64::MAX, f64::min);
            assert!(off < 0.12, "a corner is {off:.3} px off");
        }
    }

    #[test]
    fn hard_pixels_still_give_smooth_circles_and_square_corners() {
        let n = 96;
        let mut labels = vec![0; n * n];
        for y in 0..n {
            for x in 0..n {
                let d = (x as f64 + 0.5 - 48.0).hypot(y as f64 + 0.5 - 48.0);
                labels[y * n + x] = (d <= 40.0) as i32;
            }
        }
        let g = Graph::new(&labels, &[PAPER, INK], n, n, None);
        let arcs = g.smooth(&Fit::default());
        let ring = join_cubics(&g.rings(2)[1][0], &arcs);
        let off = max_radial_deviation(&ring, 48.0, 48.0, 40.0);
        assert!(off < 0.7, "{off:.3} px off with {} curves", ring.len());
        assert!(ring.len() <= 16, "{} curves", ring.len());

        // An L of 3 pixel wide arms: every one of its corners is real.
        let mut labels = vec![0; 100];
        for y in 2..8 {
            for x in 2..8 {
                labels[y * 10 + x] = (x < 5 || y < 5) as i32;
            }
        }
        let g = Graph::new(&labels, &[PAPER, INK], 10, 10, None);
        let arcs = g.smooth(&Fit::default());
        let ring = join_cubics(&g.rings(2)[1][0], &arcs);
        for c in [(2.0, 2.0), (8.0, 2.0), (8.0, 5.0), (5.0, 5.0), (5.0, 8.0), (2.0, 8.0)] {
            let c = Pt::new(c.0, c.1);
            let off = ring.iter().map(|k| dist(k[0], c)).fold(f64::MAX, f64::min);
            assert!(off < 0.1, "corner {c:?} is {off:.3} px off: {ring:?}");
        }
    }

    /// Both neighbours use one and the same curve, in opposite directions, and
    /// together the areas cover the picture exactly.
    #[test]
    fn neighbours_share_their_border() {
        let (w, h) = (60, 40);
        let labels: Vec<i32> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f64, (i / w) as f64);
                if (x - 30.0).hypot(y - 20.0) < 12.0 { 2 } else { (x + y * 0.4 > 33.0) as i32 }
            })
            .collect();
        let palette = [PAPER, INK, Rgba::new(200, 0, 0, 255)];
        let g = Graph::new(&labels, &palette, w, h, None);
        let arcs = g.smooth(&Fit::default());
        let mut total = 0.0;
        for rings in g.rings(3) {
            for r in rings {
                let chain = join_cubics(&r, &arcs);
                assert!(dist(chain[0][0], chain[chain.len() - 1][3]) < 1e-9, "open ring");
                for p in chain.windows(2) {
                    assert!(dist(p[0][3], p[1][0]) < 1e-9, "broken ring");
                }
                let pts: Vec<Pt> =
                    chain.iter().flat_map(|c| (0..16).map(move |i| cubic_at(c, i as f64 / 16.0))).collect();
                let n = pts.len();
                total += (0..n)
                    .map(|i| pts[i].x * pts[(i + 1) % n].y - pts[(i + 1) % n].x * pts[i].y)
                    .sum::<f64>()
                    / 2.0;
            }
        }
        assert!((total - (w * h) as f64).abs() < 1e-6, "the areas cover {total}");
    }

    #[test]
    fn a_diagonal_pixel_line_stays_in_one_piece() {
        let n = 24;
        let labels: Vec<i32> =
            (0..n * n).map(|i| (i % n == i / n && (3..20).contains(&(i / n))) as i32).collect();
        let g = Graph::new(&labels, &[PAPER, INK], n, n, None);
        assert_eq!(g.rings(2)[1].len(), 1);
    }

    #[test]
    fn small_areas_join_a_neighbour_and_lines_stay() {
        let (w, h) = (40, 12);
        let mut labels = vec![0; w * h];
        for x in 4..36 {
            labels[3 * w + x] = 1;
        }
        labels[8 * w + 8] = 1;
        labels[8 * w + 9] = 1;
        let out = absorb_small(&labels, &[PAPER, INK], None, w, h, 40.0).expect("something to clean");
        assert_eq!(out[3 * w + 10], 1, "the line is gone");
        assert_eq!(out[8 * w + 8], 0, "the dirt is still there");
        assert!(absorb_small(&out, &[PAPER, INK], None, w, h, 40.0).is_none());
    }

    #[test]
    fn empty_and_tiny_maps_do_not_panic() {
        for (w, h) in [(0, 0), (1, 1), (1, 5), (3, 2)] {
            for l in [-1, 0] {
                let g = Graph::new(&vec![l; w * h], &[INK], w, h, None);
                let arcs = g.smooth(&Fit::default());
                for r in &g.rings(1)[0] {
                    assert_eq!(join_cubics(r, &arcs).len(), 4);
                }
            }
        }
    }
}
