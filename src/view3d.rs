//! A small software renderer for the print preview.
//!
//! The window has no 3D engine and the crate has no graphics dependency, so the
//! mesh is drawn on the CPU: a z-buffer, flat shading and one texture per camera
//! step. A print model is a few thousand triangles, which this draws in a few
//! milliseconds, and the window only draws again when the camera or the model
//! changes.

use crate::stl::Triangle;

/// Where the camera stands around the model: how far round it is turned
/// (`yaw`), how high it looks from (`pitch`, in degrees above the bed) and how
/// close it is (`zoom`, 1 shows the whole model).
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
}

impl Default for View {
    fn default() -> Self {
        // A touch to the side and a look from above: the picture reads, and the
        // thickness of the part shows.
        View {
            yaw: -28.0,
            pitch: 32.0,
            zoom: 1.0,
        }
    }
}

impl View {
    /// Turn the model with a drag. A drag to the right turns the front to the
    /// right, a drag up looks more from above.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw += dx * 0.6;
        self.pitch = (self.pitch - dy * 0.6).clamp(-5.0, 89.0);
    }

    /// Move closer or further away with the wheel. `delta` is in pixels.
    pub fn wheel(&mut self, delta: f32) {
        self.zoom = (self.zoom * (1.0 + delta * 0.0016)).clamp(0.35, 9.0);
    }

    pub fn reset(&mut self) {
        *self = View::default();
    }
}

/// One drawn picture: RGBA, unmultiplied, row by row from the top.
pub struct Frame {
    pub rgba: Vec<u8>,
    pub width: usize,
    pub height: usize,
}

/// The surface colour when a triangle comes without one: a light, slightly warm
/// grey, like PLA.
const BASE: [f32; 3] = [0.86, 0.85, 0.82];

/// Draw the mesh as seen from `view`, into an image of `width` x `height`
/// pixels. `colours` holds one RGB colour per triangle, or nothing.
///
/// `samples` is 2 for a smooth picture and 1 for a quick one: the window draws
/// the model with one sample while the user turns it, and with two once the
/// hand is still again.
pub fn render(
    tris: &[Triangle],
    colours: &[[u8; 3]],
    view: &View,
    width: usize,
    height: usize,
    samples: usize,
) -> Frame {
    let (width, height) = (width.max(1), height.max(1));
    let ss = samples.clamp(1, 2);
    let (w, h) = (width * ss, height * ss);

    let mut frame = Frame {
        rgba: vec![0; width * height * 4],
        width,
        height,
    };

    // Centre and size of the model, and a background to sit on.
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for t in tris {
        for p in t {
            for (i, v) in p.iter().enumerate() {
                lo[i] = lo[i].min(*v as f32);
                hi[i] = hi[i].max(*v as f32);
            }
        }
    }
    let mut buf = vec![0u8; w * h * 4];
    for y in 0..h {
        let t = if h > 1 { y as f32 / (h - 1) as f32 } else { 0.0 };
        // Darker at the bottom, a touch of blue in the dark, so a light part
        // stands off the background.
        let top = [0.126, 0.137, 0.157];
        let bottom = [0.063, 0.070, 0.086];
        let c = [
            top[0] + (bottom[0] - top[0]) * t,
            top[1] + (bottom[1] - top[1]) * t,
            top[2] + (bottom[2] - top[2]) * t,
        ];
        let px = [
            (c[0] * 255.0).round() as u8,
            (c[1] * 255.0).round() as u8,
            (c[2] * 255.0).round() as u8,
            255,
        ];
        for x in 0..w {
            let i = (y * w + x) * 4;
            buf[i..i + 4].copy_from_slice(&px);
        }
    }

    if tris.is_empty() || !lo[0].is_finite() {
        for y in 0..height {
            for x in 0..width {
                let i = (y * width + x) * 4;
                let s = ((y * h / height) * w + (x * w / width)) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&buf[s..s + 4]);
            }
        }
        return frame;
    }

    let centre = [
        (lo[0] + hi[0]) * 0.5,
        (lo[1] + hi[1]) * 0.5,
        (lo[2] + hi[2]) * 0.5,
    ];
    // A flat plate must still fill the view, so the size is the longest side.
    let radius = ((hi[0] - lo[0]).max(hi[1] - lo[1]).max(hi[2] - lo[2]) * 0.5).max(0.5);
    let dist = radius * 3.4 / view.zoom;
    // Nearly the full width of the shorter side, with a margin all round so no
    // corner of the part touches the edge of the window.
    let focal = w.min(h) as f32 * 0.35 * dist / radius;

    let (sy, cy) = view.yaw.to_radians().sin_cos();
    let (sp, cp) = view.pitch.to_radians().sin_cos();
    // Model space (z up) to camera space (x right, y up, z towards the viewer).
    let place = |p: [f64; 3]| -> [f32; 3] {
        let x = p[0] as f32 - centre[0];
        let y = p[1] as f32 - centre[1];
        let z = p[2] as f32 - centre[2];
        let (x, y) = (x * cy - y * sy, x * sy + y * cy);
        let (y, z) = (y * cp + z * sp, -y * sp + z * cp);
        [x, y, z]
    };

    // The light comes from over the viewer's left shoulder.
    let light = {
        let l = [0.42f32, 0.52, 0.74];
        let n = (l[0] * l[0] + l[1] * l[1] + l[2] * l[2]).sqrt();
        [l[0] / n, l[1] / n, l[2] / n]
    };

    let mut depth = vec![0f32; w * h];
    for (n_tri, t) in tris.iter().enumerate() {
        let albedo = match colours.get(n_tri) {
            Some(c) => [
                c[0] as f32 / 255.0,
                c[1] as f32 / 255.0,
                c[2] as f32 / 255.0,
            ],
            None => BASE,
        };
        let a = place(t[0]);
        let b = place(t[1]);
        let c = place(t[2]);
        let (da, db, dc) = (dist - a[2], dist - b[2], dist - c[2]);
        if da <= radius * 0.05 || db <= radius * 0.05 || dc <= radius * 0.05 {
            continue; // behind the camera
        }
        let pa = [
            w as f32 * 0.5 + a[0] * focal / da,
            h as f32 * 0.5 - a[1] * focal / da,
        ];
        let pb = [
            w as f32 * 0.5 + b[0] * focal / db,
            h as f32 * 0.5 - b[1] * focal / db,
        ];
        let pc = [
            w as f32 * 0.5 + c[0] * focal / dc,
            h as f32 * 0.5 - c[1] * focal / dc,
        ];
        // The edge function is positive on one side of a line; inside the
        // triangle all three have the sign of the triangle itself.
        let edge = |u: [f32; 2], v: [f32; 2], x: f32, y: f32| {
            (v[0] - u[0]) * (y - u[1]) - (v[1] - u[1]) * (x - u[0])
        };
        let norm = edge(pb, pc, pa[0], pa[1]);
        if norm.abs() < 1e-7 {
            continue; // edge on: nothing to fill
        }

        // Flat shading from the normal of this triangle.
        let (u, v) = (
            [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
            [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
        );
        let n = [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let d = if len > 0.0 {
            ((n[0] * light[0] + n[1] * light[1] + n[2] * light[2]) / len)
                .abs()
                .min(1.0)
        } else {
            0.0
        };
        // A cool fill in the shadows keeps the back faces readable.
        let k = 0.34 + 0.66 * d;
        let fill = 0.16 * (1.0 - d);
        let shade = [
            albedo[0] * k + 0.30 * fill,
            albedo[1] * k + 0.34 * fill,
            albedo[2] * k + 0.42 * fill,
        ];
        let px = [
            (shade[0].min(1.0) * 255.0).round() as u8,
            (shade[1].min(1.0) * 255.0).round() as u8,
            (shade[2].min(1.0) * 255.0).round() as u8,
            255,
        ];

        let (x0, x1) = (
            pa[0].min(pb[0]).min(pc[0]),
            pa[0].max(pb[0]).max(pc[0]),
        );
        let (y0, y1) = (
            pa[1].min(pb[1]).min(pc[1]),
            pa[1].max(pb[1]).max(pc[1]),
        );
        if x1 < 0.0 || y1 < 0.0 || x0 > w as f32 - 1.0 || y0 > h as f32 - 1.0 {
            continue; // off the image
        }
        let (x0, x1) = (x0.max(0.0) as usize, (x1.ceil() as usize).min(w - 1));
        let (y0, y1) = (y0.max(0.0) as usize, (y1.ceil() as usize).min(h - 1));

        for py in y0..=y1 {
            let fy = py as f32 + 0.5;
            for px_i in x0..=x1 {
                let fx = px_i as f32 + 0.5;
                // Barycentric weights in screen space.
                let wa = edge(pb, pc, fx, fy) / norm;
                let wb = edge(pc, pa, fx, fy) / norm;
                let wc = 1.0 - wa - wb;
                if wa < 0.0 || wb < 0.0 || wc < 0.0 {
                    continue;
                }
                // 1/depth is linear in screen space, depth itself is not.
                let inv = wa / da + wb / db + wc / dc;
                let i = py * w + px_i;
                if inv <= depth[i] {
                    continue;
                }
                depth[i] = inv;
                buf[i * 4..i * 4 + 4].copy_from_slice(&px);
            }
        }
    }

    // Downsample to the size the window asked for.
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * 4;
            if ss == 1 {
                let s = (y * w + x) * 4;
                frame.rgba[i..i + 4].copy_from_slice(&buf[s..s + 4]);
                continue;
            }
            let mut sum = [0u32; 3];
            for dy in 0..ss {
                for dx in 0..ss {
                    let s = ((y * ss + dy) * w + (x * ss + dx)) * 4;
                    for k in 0..3 {
                        sum[k] += buf[s + k] as u32;
                    }
                }
            }
            let n = (ss * ss) as u32;
            frame.rgba[i] = (sum[0] / n) as u8;
            frame.rgba[i + 1] = (sum[1] / n) as u8;
            frame.rgba[i + 2] = (sum[2] / n) as u8;
            frame.rgba[i + 3] = 255;
        }
    }
    frame
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 20 x 10 x 3 mm plate: two caps and four walls, all facing out.
    fn plate() -> Vec<Triangle> {
        let (x0, x1, y0, y1, z0, z1) = (0.0, 20.0, 0.0, 10.0, 0.0, 3.0);
        let quad = |a: [f64; 3], b: [f64; 3], c: [f64; 3], d: [f64; 3]| {
            vec![[a, b, c], [a, c, d]]
        };
        let mut t = Vec::new();
        t.extend(quad(
            [x0, y0, z1],
            [x1, y0, z1],
            [x1, y1, z1],
            [x0, y1, z1],
        ));
        t.extend(quad(
            [x0, y0, z0],
            [x0, y1, z0],
            [x1, y1, z0],
            [x1, y0, z0],
        ));
        t.extend(quad(
            [x0, y0, z0],
            [x1, y0, z0],
            [x1, y0, z1],
            [x0, y0, z1],
        ));
        t.extend(quad(
            [x1, y0, z0],
            [x1, y1, z0],
            [x1, y1, z1],
            [x1, y0, z1],
        ));
        t.extend(quad(
            [x1, y1, z0],
            [x0, y1, z0],
            [x0, y1, z1],
            [x1, y1, z1],
        ));
        t.extend(quad(
            [x0, y1, z0],
            [x0, y0, z0],
            [x0, y0, z1],
            [x0, y1, z1],
        ));
        t
    }

    fn covered(frame: &Frame) -> usize {
        (0..frame.width * frame.height)
            .filter(|i| frame.rgba[i * 4] > 120)
            .count()
    }

    /// The quick pass has to show the same model, only rougher: it is what the
    /// user sees while turning a heavy part.
    #[test]
    fn the_quick_pass_draws_the_same_model() {
        let sharp = covered(&render(&plate(), &[], &View::default(), 200, 150, 2));
        let quick = covered(&render(&plate(), &[], &View::default(), 200, 150, 1));
        let share = (sharp as f64 - quick as f64).abs() / sharp as f64;
        assert!(share < 0.10, "the shape stays: {sharp} -> {quick}");
    }

    #[test]
    fn the_model_is_drawn_in_the_middle_of_the_view() {
        let frame = render(&plate(), &[], &View::default(), 200, 150, 2);
        assert_eq!(frame.rgba.len(), 200 * 150 * 4);
        let filled = covered(&frame);
        assert!(
            filled > 2000,
            "the plate should cover the view: {filled} pixels"
        );
        assert!(
            filled < 200 * 150 / 2,
            "and leave room around it: {filled} pixels"
        );
        // The corner is background, dark.
        assert!(frame.rgba[0] < 60, "the background is dark");
        // The middle is the part, light.
        let mid = ((75 * 200) + 100) * 4;
        assert!(frame.rgba[mid] > 150, "the part is light: {}", frame.rgba[mid]);
    }

    #[test]
    fn turning_the_model_changes_the_picture() {
        let a = render(&plate(), &[], &View::default(), 160, 120, 2);
        let mut view = View::default();
        view.orbit(90.0, 0.0);
        let b = render(&plate(), &[], &view, 160, 120, 2);
        assert_ne!(a.rgba, b.rgba, "a drag must turn the view");
    }

    #[test]
    fn the_wheel_moves_closer_and_further_away() {
        let mut view = View::default();
        let near_before = covered(&render(&plate(), &[], &view, 200, 150, 2));
        view.wheel(600.0);
        assert!(view.zoom > 1.0, "the wheel zooms in: {}", view.zoom);
        let zoomed = covered(&render(&plate(), &[], &view, 200, 150, 2));
        assert!(
            zoomed > near_before,
            "closer covers more: {near_before} -> {zoomed}"
        );
        view.wheel(-1400.0);
        assert!(view.zoom < 1.0, "and out again: {}", view.zoom);
        let away = covered(&render(&plate(), &[], &view, 200, 150, 2));
        assert!(
            away < near_before,
            "further away covers less: {near_before} -> {away}"
        );
    }

    #[test]
    fn the_camera_stays_inside_its_limits() {
        let mut view = View::default();
        for _ in 0..100 {
            view.orbit(0.0, 100.0);
        }
        assert!(view.pitch >= -5.0 && view.pitch <= 89.0, "{}", view.pitch);
        for _ in 0..50 {
            view.wheel(5000.0);
        }
        assert!(view.zoom <= 9.0, "{}", view.zoom);
        view.reset();
        assert_eq!(view.pitch, View::default().pitch);
    }

    #[test]
    fn an_empty_model_draws_the_background_only() {
        let frame = render(&[], &[], &View::default(), 80, 60, 2);
        assert_eq!(frame.rgba.len(), 80 * 60 * 4);
        assert_eq!(covered(&frame), 0);
        assert_eq!(frame.rgba[3], 255, "the background is opaque");
    }

    #[test]
    fn a_flat_plate_lies_on_the_bed_seen_from_above() {
        // From straight above the plate is a bright quad; from below the back is
        // darker. Both are drawn, never empty.
        let mut above = View::default();
        above.pitch = 89.0;
        let mut below = View::default();
        below.pitch = -5.0;
        let a = covered(&render(&plate(), &[], &above, 200, 150, 2));
        let b = covered(&render(&plate(), &[], &below, 200, 150, 2));
        assert!(a > 2000, "seen from above: {a}");
        assert!(b > 2000, "seen from the bed side: {b}");
    }
}
