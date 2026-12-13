//! What a slicer needs to know before it prints: is the mesh closed, how big is
//! it and how much material is in it.
//!
//! A mesh that leaks is not always refused by a slicer: it may print a wall that
//! is missing, or fill a hole that should be empty. So the window shows the
//! numbers instead of leaving the user to find out on the printer. Thin areas
//! are counted where the rings are built (see `stl::Report`), because that is
//! where their width is already known.

use crate::stl::Triangle;

/// The result of looking at a finished mesh.
#[derive(Clone, Debug, Default)]
pub struct Check {
    pub triangles: usize,
    /// Edges that belong to one triangle only: holes in the surface.
    pub open_edges: usize,
    /// Enclosed material, in cubic millimetres. Negative means the triangles
    /// face the wrong way; the window shows the amount either way.
    pub volume_mm3: f64,
    /// Size of the model on the bed: width, depth, height.
    pub size_mm: [f64; 3],
}

impl Check {
    /// A solid a printer can fill without guessing. Two areas that touch share
    /// an edge, and the edge then belongs to four triangles: that is a normal
    /// solid made of one piece, not a hole, so only open edges count here.
    pub fn watertight(&self) -> bool {
        self.open_edges == 0 && self.triangles > 0
    }

    /// Enclosed material in cubic centimetres, the unit a slicer shows.
    pub fn cm3(&self) -> f64 {
        (self.volume_mm3.abs()) / 1000.0
    }

    /// The numbers as one short line, for the status of the window.
    pub fn summary(&self) -> String {
        format!(
            "{} · {} open edges · volume {:.2} cm³ · {:.1} x {:.1} x {:.2} mm",
            if self.watertight() {
                "watertight"
            } else {
                "not watertight"
            },
            self.open_edges,
            self.cm3(),
            self.size_mm[0],
            self.size_mm[1],
            self.size_mm[2]
        )
    }
}

/// Look at a mesh: count the edges, measure the volume and the size.
pub fn check(tris: &[Triangle]) -> Check {
    use std::collections::HashMap;

    if tris.is_empty() {
        return Check::default();
    }
    // Corners are compared after rounding to a hundred-thousandth of a
    // millimetre, so two triangles that share a corner always share it here, even
    // when the last bit of the two sums differs.
    let key = |p: [f64; 3]| [quant(p[0]), quant(p[1]), quant(p[2])];
    let mut edges: HashMap<([i64; 3], [i64; 3]), u32> = HashMap::with_capacity(tris.len() * 3);
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    let mut volume = 0.0;
    for t in tris {
        for p in t {
            for (i, v) in p.iter().enumerate() {
                lo[i] = lo[i].min(*v);
                hi[i] = hi[i].max(*v);
            }
        }
        // Signed volume of the pyramid from the origin to this triangle. The
        // sign follows the winding, so a closed surface adds up to the material
        // inside it.
        let [a, b, c] = *t;
        volume += (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
            + a[2] * (b[0] * c[1] - b[1] * c[0]))
            / 6.0;
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            let (p, q) = (key(t[i]), key(t[j]));
            let edge = if p <= q { (p, q) } else { (q, p) };
            *edges.entry(edge).or_insert(0) += 1;
        }
    }
    // An edge with two faces is what a closed surface looks like; three or more
    // means two areas touch there, which still prints as one piece.
    let open_edges = edges.values().filter(|n| **n == 1).count();
    Check {
        triangles: tris.len(),
        open_edges,
        volume_mm3: volume,
        size_mm: [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]],
    }
}

fn quant(v: f64) -> i64 {
    if !v.is_finite() {
        return 0;
    }
    (v * 100_000.0).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A closed box with outward faces: 12 triangles, volume w * d * h.
    fn boxed(w: f64, d: f64, h: f64) -> Vec<Triangle> {
        let (x0, y0, z0) = (0.0, 0.0, 0.0);
        let (x1, y1, z1) = (w, d, h);
        let quad = |a: [f64; 3], b: [f64; 3], c: [f64; 3], e: [f64; 3]| {
            vec![[a, b, c], [a, c, e]]
        };
        let mut t = Vec::new();
        t.extend(quad(
            [x0, y0, z1],
            [x0, y1, z1],
            [x1, y1, z1],
            [x1, y0, z1],
        ));
        t.extend(quad(
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y1, z0],
            [x0, y1, z0],
        ));
        t.extend(quad(
            [x0, y0, z0],
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y0, z0],
        ));
        t.extend(quad(
            [x1, y0, z0],
            [x1, y0, z1],
            [x1, y1, z1],
            [x1, y1, z0],
        ));
        t.extend(quad(
            [x1, y1, z0],
            [x1, y1, z1],
            [x0, y1, z1],
            [x0, y1, z0],
        ));
        t.extend(quad(
            [x0, y1, z0],
            [x0, y1, z1],
            [x0, y0, z1],
            [x0, y0, z0],
        ));
        t
    }

    #[test]
    fn a_closed_box_is_watertight_and_its_volume_is_the_material_inside() {
        let c = check(&boxed(2.0, 3.0, 4.0));
        assert_eq!(c.triangles, 12);
        assert_eq!(c.open_edges, 0, "a box has no holes");
        assert!(c.watertight(), "every edge is shared by two faces");
        assert!(
            (c.volume_mm3.abs() - 24.0).abs() < 1e-9,
            "2 x 3 x 4 mm: {}",
            c.volume_mm3
        );
        assert!((c.cm3() - 0.024).abs() < 1e-9);
        assert_eq!(c.size_mm, [2.0, 3.0, 4.0]);
    }

    #[test]
    fn a_missing_face_shows_up_as_three_open_edges() {
        let mut tris = boxed(2.0, 2.0, 2.0);
        tris.pop();
        let c = check(&tris);
        assert_eq!(c.open_edges, 3, "one triangle leaves three edges open");
        assert!(!c.watertight());
        assert!(c.summary().contains("not watertight"), "{}", c.summary());
    }

    #[test]
    fn the_summary_names_the_numbers_a_user_asks_for() {
        let c = check(&boxed(10.0, 10.0, 3.0));
        let text = c.summary();
        assert!(text.contains("watertight"), "{text}");
        assert!(text.contains("0 open edges"), "{text}");
        assert!(text.contains("0.30 cm"), "{text}");
        assert!(text.contains("10.0 x 10.0 x 3.00 mm"), "{text}");
    }

    #[test]
    fn an_empty_mesh_is_not_watertight() {
        let c = check(&[]);
        assert_eq!(c.triangles, 0);
        assert!(!c.watertight());
    }

}
