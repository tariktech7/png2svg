//! PDF and EPS: one page with curves, gradients and the lines on top.
//!
//! Both describe a page with the same few drawing commands. EPS is PostScript
//! and has to be told first what the one-letter commands of a PDF mean.

use std::fmt::Write;

use crate::art::Art;
use crate::cli::Config;
use crate::gradient::{Gradient, Shape};
use crate::image::Rgba;
use crate::svg::{parts, Paint, Part, Ring};

/// Points in a millimetre.
const POINTS: f64 = 72.0 / 25.4;

/// A number without anything it does not need.
fn num(v: f64) -> String {
    let mut s = format!("{v:.3}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    if s == "-0" { "0".into() } else { s }
}

fn list(values: &[f64]) -> String {
    values.iter().map(|&v| num(v)).collect::<Vec<_>>().join(" ")
}

fn rgb(c: Rgba) -> String {
    list(&[c.r, c.g, c.b].map(|v| v as f64 / 255.0))
}

/// Path commands: `m`ove, `l`ine, `c`urve and `h` to close.
fn path(out: &mut String, ring: &Ring, closed: bool) {
    let mut put = |values: &[f64], command: &str| {
        for &v in values {
            out.push_str(&num(v));
            out.push(' ');
        }
        out.push_str(command);
        out.push('\n');
    };
    match ring {
        Ring::Polygon(p) => {
            for (i, p) in p.iter().enumerate() {
                put(&[p.0, p.1], if i == 0 { "m" } else { "l" });
            }
        }
        Ring::Cubic(chain) => {
            chain.first().into_iter().for_each(|c| put(&[c[0].x, c[0].y], "m"));
            for c in chain {
                if crate::outline::is_straight(c) {
                    put(&[c[3].x, c[3].y], "l");
                } else {
                    put(&[c[1].x, c[1].y, c[2].x, c[2].y, c[3].x, c[3].y], "c");
                }
            }
        }
    }
    if closed && ring.len() > 0 {
        put(&[], "h");
    }
}

/// The shading of a gradient, as both formats write it down.
fn shading(g: &Gradient) -> String {
    let (kind, place) = match g.shape {
        Shape::Linear { x1, y1, x2, y2 } => (2, list(&[x1, y1, x2, y2])),
        Shape::Radial { cx, cy, r } => (3, list(&[cx, cy, 0.0, cx, cy, r])),
        Shape::Focal { cx, cy, r, fx, fy } => (3, list(&[fx, fy, 0.0, cx, cy, r])),
    };
    let step = |a: Rgba, b: Rgba| {
        format!("<< /FunctionType 2 /Domain [0 1] /N 1 /C0 [{}] /C1 [{}] >>", rgb(a), rgb(b))
    };
    // Stops at one place would be a stretch of no length.
    let mut stops: Vec<(f64, Rgba)> = Vec::new();
    for &(at, c) in &g.stops {
        if stops.last().map_or(true, |s| at > s.0 + 1e-4) {
            stops.push((at, c));
        }
    }
    let function = match &stops[..] {
        [] => step(Rgba::TRANSPARENT, Rgba::TRANSPARENT),
        [one] => step(one.1, one.1),
        [a, b] => step(a.1, b.1),
        many => {
            let inner = &many[1..many.len() - 1];
            format!(
                "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
                many.windows(2).map(|s| step(s[0].1, s[1].1)).collect::<Vec<_>>().join(" "),
                list(&inner.iter().map(|s| s.0).collect::<Vec<_>>()),
                vec!["0 1"; many.len() - 1].join(" "),
            )
        }
    };
    format!("<< /ShadingType {kind} /ColorSpace /DeviceRGB /Coords [{place}] /Extend [true true] /Function {function} >>")
}

/// The size of the page in points, and points per pixel.
fn measure(art: &Art, cfg: &Config) -> (f64, f64, f64) {
    let scale = super::mm_per_px(art, cfg) * POINTS;
    (art.frame.width as f64 * scale, art.frame.height as f64 * scale, scale)
}

fn frame(art: &Art) -> Ring {
    let (x, y) = (art.frame.x as f64, art.frame.y as f64);
    let (w, h) = (art.frame.width as f64, art.frame.height as f64);
    Ring::Polygon(vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)])
}

fn pieces<'a>(art: &'a Art, cfg: &Config) -> Vec<Part<'a>> {
    parts(&art.layers, art.frame.width, art.frame.height, cfg.seam_cover)
}

/// The width of the line under a border, in pixels of the picture.
fn cover(part: &Part) -> f64 {
    part.outline.unwrap_or(0.5)
}

// --------------------------------------------------------------------- pdf ----

pub fn pdf(art: &Art, cfg: &Config, title: &str) -> Vec<u8> {
    let (width, height, scale) = measure(art, cfg);
    // From pixels with y down to points with y up.
    let place = [scale, 0.0, 0.0, -scale, -art.frame.x as f64 * scale, height + art.frame.y as f64 * scale];
    let place: String = place.map(|v| format!("{v:.6}")).join(" ");
    let mut body = format!("{place} cm 1 j 1 J\n");
    if let Some(c) = cfg.background {
        let _ = writeln!(body, "{} rg", rgb(c));
        path(&mut body, &frame(art), true);
        body.push_str("f\n");
    }
    let mut gradients: Vec<&Gradient> = Vec::new();
    let mut alphas: Vec<u8> = vec![255];
    let mut alpha = 255;
    for part in pieces(art, cfg) {
        if part.color.a != alpha {
            alpha = part.color.a;
            let at = alphas.iter().position(|&a| a == alpha).unwrap_or_else(|| {
                alphas.push(alpha);
                alphas.len() - 1
            });
            let _ = writeln!(body, "/A{at} gs");
        }
        let stroked = part.outline.is_some() || !part.seams.is_empty();
        match part.paint {
            Paint::Flat(c) => {
                let _ = writeln!(body, "{} rg", rgb(c));
                if stroked {
                    let _ = writeln!(body, "{} RG {} w", rgb(c), num(cover(&part)));
                }
            }
            Paint::Shaded(_, g) => {
                gradients.push(g);
                let n = gradients.len() - 1;
                let _ = writeln!(body, "/Pattern cs /P{n} scn");
                if stroked {
                    let _ = writeln!(body, "/Pattern CS /P{n} SCN {} w", num(cover(&part)));
                }
            }
        }
        if part.ground {
            path(&mut body, &frame(art), true);
        }
        part.rings.iter().for_each(|r| path(&mut body, r, true));
        body.push_str(if part.outline.is_some() { "B*\n" } else { "f*\n" });
        if !part.seams.is_empty() {
            part.seams.iter().for_each(|r| path(&mut body, r, false));
            body.push_str("S\n");
        }
    }
    if alpha != 255 {
        body.push_str("/A0 gs\n");
    }
    for run in art.lines.chunk_by(|a, b| a.same_look(b)) {
        // A cut line is a colour of its own, so the printer leaves it out and
        // the plotter finds it by name.
        let color = if run[0].cut { "/Cut CS 1 SCN".to_string() } else { format!("{} RG", rgb(run[0].color)) };
        let _ = writeln!(body, "{color} {} w", num(run[0].width));
        run.iter().for_each(|l| path(&mut body, &l.path, l.closed));
        body.push_str("S\n");
    }

    let packed = crate::deflate::zlib(body.as_bytes());
    let patterns: String = (0..gradients.len()).map(|i| format!("/P{i} {} 0 R ", 7 + i)).collect();
    let states: String = alphas
        .iter()
        .enumerate()
        .map(|(i, &a)| format!("/A{i} << /ca {0} /CA {0} >> ", num(a as f64 / 255.0)))
        .collect();
    let mut objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Contents 4 0 R /Resources << \
             /ExtGState << {states}>> /Pattern << {patterns}>> /ColorSpace << /Cut 6 0 R >> >> >>",
            num(width),
            num(height)
        )
        .into_bytes(),
        [format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", packed.len()).as_bytes(), &packed, b"\nendstream"].concat(),
        format!("<< /Title {} /Producer (png2svg {}) >>", text(title), crate::cli::VERSION).into_bytes(),
        b"[/Separation /CutContour /DeviceCMYK << /FunctionType 2 /Domain [0 1] /N 1 /C0 [0 0 0 0] /C1 [0 1 0 0] >>]".to_vec(),
    ];
    for g in &gradients {
        objects.push(format!("<< /PatternType 2 /Matrix [{place}] /Shading {} >>", shading(g)).into_bytes());
    }

    // The table at the end says where every object begins.
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut table = String::from("0000000000 65535 f \n");
    for (i, object) in objects.iter().enumerate() {
        let _ = writeln!(table, "{:010} 00000 n ", out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let at = out.len();
    let count = objects.len() + 1;
    out.extend_from_slice(
        format!("xref\n0 {count}\n{table}trailer\n<< /Size {count} /Root 1 0 R /Info 5 0 R >>\nstartxref\n{at}\n%%EOF\n").as_bytes(),
    );
    out
}

/// A text as UTF-16, which holds every file name.
fn text(s: &str) -> String {
    let units: String = s.encode_utf16().map(|u| format!("{u:04X}")).collect();
    format!("<FEFF{units}>")
}

// --------------------------------------------------------------------- eps ----

pub fn eps(art: &Art, cfg: &Config, title: &str) -> Vec<u8> {
    let (width, height, scale) = measure(art, cfg);
    let title: String = title.chars().map(|c| if c.is_ascii_graphic() || c == ' ' { c } else { '_' }).collect();
    let mut out = format!(
        "%!PS-Adobe-3.0 EPSF-3.0\n%%BoundingBox: 0 0 {} {}\n%%HiResBoundingBox: 0 0 {} {}\n%%Title: {title}\n\
         %%Creator: png2svg {}\n%%LanguageLevel: 3\n%%DocumentData: Clean7Bit\n%%Pages: 1\n%%EndComments\n%%BeginProlog\n\
         /m {{moveto}} bind def /l {{lineto}} bind def /c {{curveto}} bind def /h {{closepath}} bind def\n\
         /k {{setrgbcolor}} bind def /w {{setlinewidth}} bind def /f {{eofill}} bind def /s {{stroke}} bind def\n\
         /q {{gsave}} bind def /Q {{grestore}} bind def /g {{eoclip newpath shfill}} bind def\n\
         %%EndProlog\n%%Page: 1 1\nq\n0 {} translate {scale:.6} {:.6} scale {} {} translate\n1 setlinejoin 1 setlinecap\n",
        width.ceil(),
        height.ceil(),
        num(width),
        num(height),
        crate::cli::VERSION,
        num(height),
        -scale,
        -art.frame.x,
        -art.frame.y,
    );
    // There is no transparency in PostScript: a thin colour is mixed with the
    // ground it stands on.
    let ground = cfg.background.unwrap_or(Rgba::new(255, 255, 255, 255));
    let solid = |c: Rgba, a: u8| {
        let mix = |c: u8, g: u8| ((c as u32 * a as u32 + g as u32 * (255 - a as u32) + 127) / 255) as u8;
        Rgba::new(mix(c.r, ground.r), mix(c.g, ground.g), mix(c.b, ground.b), 255)
    };
    if let Some(c) = cfg.background {
        path(&mut out, &frame(art), true);
        let _ = writeln!(out, "{} k f", rgb(c));
    }
    for part in pieces(art, cfg) {
        let alpha = part.color.a;
        // The lines under the borders come first: the fill of a gradient cannot
        // be reused for them, so they take its middle colour.
        let edge = match part.paint {
            Paint::Flat(c) => c,
            Paint::Shaded(_, g) => g.at(0.5),
        };
        let mut area = String::new();
        if part.ground {
            path(&mut area, &frame(art), true);
        }
        part.rings.iter().for_each(|r| path(&mut area, r, true));
        if part.outline.is_some() {
            let _ = writeln!(out, "{area}{} k {} w s", rgb(solid(edge, alpha)), num(cover(&part)));
        } else if !part.seams.is_empty() {
            part.seams.iter().for_each(|r| path(&mut out, r, false));
            let _ = writeln!(out, "{} k {} w s", rgb(solid(edge, alpha)), num(cover(&part)));
        }
        match part.paint {
            Paint::Flat(c) => {
                let _ = writeln!(out, "{area}{} k f", rgb(solid(c, alpha)));
            }
            Paint::Shaded(_, g) => {
                let mut g = g.clone();
                g.stops.iter_mut().for_each(|s| s.1 = solid(s.1, alpha));
                // The shading is only data, so the path may stand before it.
                let _ = writeln!(out, "q\n{area}{} g Q", shading(&g));
            }
        }
    }
    for run in art.lines.chunk_by(|a, b| a.same_look(b)) {
        run.iter().for_each(|l| path(&mut out, &l.path, l.closed));
        if run[0].cut {
            out.push_str("[/Separation (CutContour) /DeviceCMYK {0 exch 0 0}] setcolorspace 1 setcolor ");
        } else {
            let _ = write!(out, "{} k ", rgb(run[0].color));
        }
        let _ = writeln!(out, "{} w s", num(run[0].width));
    }
    out.push_str("Q\nshowpage\n%%EOF\n");
    out.into_bytes()
}
