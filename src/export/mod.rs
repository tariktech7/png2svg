//! The file formats a page can be written as.
//!
//! SVG stays with `svg.rs`. PDF and EPS keep curves and gradients, DXF is made
//! of short straight steps on one layer per colour for cutting machines, PNG
//! and ICO are drawn at any size.

mod dxf;
mod ico;
mod page;

use std::sync::Arc;

use crate::art::Art;
use crate::cli::Config;
use crate::pipeline::Reduced;
use crate::svg::Layer;

/// What a result is written as.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Hash)]
pub enum Format {
    #[default]
    Svg,
    Pdf,
    Eps,
    Dxf,
    Png,
    Ico,
    Stl,
    Mf3,
}

impl Format {
    pub const ALL: [Format; 8] = [
        Format::Svg, Format::Pdf, Format::Eps, Format::Dxf, Format::Png, Format::Ico, Format::Stl, Format::Mf3,
    ];

    /// The name, which is the file extension as well.
    pub fn extension(self) -> &'static str {
        match self {
            Format::Svg => "svg",
            Format::Pdf => "pdf",
            Format::Eps => "eps",
            Format::Dxf => "dxf",
            Format::Png => "png",
            Format::Ico => "ico",
            Format::Stl => "stl",
            Format::Mf3 => "3mf",
        }
    }

    pub fn from_name(name: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|f| f.extension().eq_ignore_ascii_case(name))
    }

    /// The format a file name asks for.
    pub fn of_path(path: &std::path::Path) -> Option<Format> {
        Format::from_name(&path.extension()?.to_string_lossy())
    }

    /// A solid for a 3D printer.
    pub fn is_solid(self) -> bool {
        matches!(self, Format::Stl | Format::Mf3)
    }

    /// What it is good for, in a few words.
    pub fn purpose(self) -> &'static str {
        match self {
            Format::Svg => "For the web, Inkscape, Illustrator, Figma and Cricut",
            Format::Pdf => "For print shops. Keeps curves and gradients",
            Format::Eps => "For stock sites and older print software",
            Format::Dxf => "For laser cutters, CNC, CAD and Silhouette Studio",
            Format::Png => "A picture in any size, always sharp",
            Format::Ico => "A Windows icon or favicon with seven sizes",
            Format::Stl => "A solid for the 3D printer",
            Format::Mf3 => "A solid for the 3D printer, with its colours",
        }
    }
}

/// The largest side of an exported picture.
pub const MAX_SIDE: usize = 30_000;

/// Millimetres per pixel of the trace. A size given in millimetres is the size
/// of the page; without one a pixel of the picture is 1/96 of an inch, as on
/// the web.
pub fn mm_per_px(art: &Art, cfg: &Config) -> f64 {
    match (cfg.width_mm, cfg.height_mm) {
        (Some(w), _) => w / art.frame.width.max(1) as f64,
        (None, Some(h)) => h / art.frame.height.max(1) as f64,
        _ => cfg.scale * 25.4 / 96.0,
    }
}

/// A converted picture, ready to be written to a file.
pub struct Made {
    pub bytes: Vec<u8>,
    /// The plain picture, for the report.
    pub layers: Arc<Vec<Layer>>,
    pub art: Art,
    /// What a print needs to know: size, thickness, parts.
    pub notes: Vec<String>,
}

/// Trace a picture and write it in the format the settings ask for.
pub fn convert(r: &Reduced, name: &str) -> Result<Made, String> {
    let (q, cfg) = (&r.q, &r.cfg);
    let title = format!("generated locally by png2svg {}", crate::cli::VERSION);
    let (layers, art) = crate::pipeline::render(r);
    let (bytes, notes) = if cfg.format.is_solid() {
        solid(r, &layers, name)?
    } else if cfg.is_3d() && cfg.format == Format::Svg {
        let mut layers = layers.to_vec();
        let options = cfg.threed_options();
        let (document, report) =
            crate::threed::render_document(&mut layers, q.width, q.height, &options, Some(&title))
                .map_err(|e| e.to_string())?;
        (document.into_bytes(), report.report_lines())
    } else {
        let title = if cfg.format == Format::Svg { title.as_str() } else { name };
        (write(&art, cfg.format, cfg, title), Vec::new())
    };
    Ok(Made { bytes, layers, art, notes })
}

/// The layers as one printable body.
fn solid(r: &Reduced, layers: &[Layer], name: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    use crate::{stl, threemf};
    let (q, cfg) = (&r.q, &r.cfg);
    let (width_mm, height_mm) = stl::resolve_size(q.width, q.height, cfg.width_mm, cfg.height_mm);
    let options = stl::Options {
        width_mm,
        height_mm,
        thickness_mm: cfg.thickness_mm,
        step_mm: cfg.step_mm,
        back: cfg.back,
    };
    // A picture whose background was removed prints as its own outline, not as
    // a plate the size of the canvas.
    let base = q.labels.iter().any(|&l| l < 0).then(|| {
        stl::silhouette_rings(&crate::pipeline::silhouette(
            &q.labels, &q.palette, q.width, q.height, Some(&r.source), cfg,
        ))
    });
    let (tris, colours, report) =
        stl::build_coloured_with_base(layers, base.as_deref(), q.width, q.height, &options)?;
    let mut notes = report.report_lines();
    if cfg.format == Format::Stl {
        return Ok((stl::encode(&tris), notes));
    }
    let parts = threemf::parts_from(&tris, &colours);
    notes.push(format!("  parts           : {} (one per colour, each with its material)", parts.len()));
    Ok((threemf::encode(&parts, name), notes))
}

/// Write a page. The settings are those of the trace. The solids are not made
/// from a page, see `stl.rs`.
pub fn write(art: &Art, format: Format, cfg: &Config, title: &str) -> Vec<u8> {
    let started = std::time::Instant::now();
    let out = match format {
        Format::Svg | Format::Stl | Format::Mf3 => svg(art, cfg, Some(title)).into_bytes(),
        Format::Pdf => page::pdf(art, cfg, title),
        Format::Eps => page::eps(art, cfg, title),
        Format::Dxf => dxf::write(art, mm_per_px(art, cfg)),
        Format::Png => png(art, cfg),
        Format::Ico => ico::write(art, cfg),
    };
    crate::pipeline::timing(format.extension(), started);
    out
}

pub fn svg(art: &Art, cfg: &Config, title: Option<&str>) -> String {
    let options = crate::svg::Options {
        width: art.frame.width,
        height: art.frame.height,
        precision: cfg.precision,
        include_size: cfg.include_size,
        scale: cfg.scale,
        background: cfg.background,
        optimize: cfg.optimize,
        stroke: cfg.seam_cover,
    };
    let style = (cfg.width_mm.is_some() || cfg.height_mm.is_some()).then(|| crate::svg::RenderStyle {
        mm_per_px: Some(mm_per_px(art, cfg)),
        fill_rule: cfg.effective_fill_rule(),
    });
    let origin = (art.frame.x, art.frame.y);
    crate::svg::render_lines(&art.layers, &art.lines, origin, &options, style.as_ref(), title)
}

/// How many output pixels a pixel of the trace gets in a PNG.
pub fn png_scale(art: &Art, cfg: &Config) -> f64 {
    let long = art.frame.width.max(art.frame.height).max(1) as f64;
    let asked = match cfg.png_size {
        0 => long * cfg.scale,
        n => n as f64,
    };
    asked.clamp(1.0, MAX_SIDE as f64) / long
}

fn png(art: &Art, cfg: &Config) -> Vec<u8> {
    let art = art.printed();
    let scale = png_scale(&art, cfg);
    let view = art.view(scale);
    let dpi = (cfg.width_mm.is_some() || cfg.height_mm.is_some()).then(|| 25.4 * scale / mm_per_px(&art, cfg));
    let ground = cfg.background;
    let mut out = crate::png::Writer::new(view.width, view.height, ground.is_some(), dpi);
    crate::preview::draw_strips(&art, &view, |rows| match ground {
        Some(c) => out.rows(&crate::preview::on_ground(rows, c)),
        None => out.rows(rows),
    });
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Rgba;
    use crate::svg::Ring;

    #[test]
    fn a_file_name_names_its_format() {
        for f in Format::ALL {
            assert_eq!(Format::of_path(std::path::Path::new(&format!("a.b.{}", f.extension().to_uppercase()))), Some(f));
        }
        assert_eq!(Format::of_path(std::path::Path::new("logo")), None);
        assert_eq!(Format::of_path(std::path::Path::new("logo.txt")), None);
    }
    /// A red square with a cut line around it.
    fn page() -> Art {
        let ring = |a: f64, b: f64| Ring::Polygon(vec![(a, a), (b, a), (b, b), (a, b)]);
        let layer = Layer {
            color: Rgba::new(255, 0, 0, 255),
            rings: vec![ring(10.0, 90.0)],
            seams: Vec::new(),
            buried: Vec::new(),
            shades: Vec::new(),
        };
        let mut art = Art::plain(Arc::new(vec![layer]), 100, 100);
        art.lines.push(crate::art::Line {
            path: ring(5.0, 95.0),
            closed: true,
            width: 0.5,
            color: crate::art::CUT,
            cut: true,
        });
        art
    }

    fn cfg(format: Format) -> Config {
        Config { format, width_mm: Some(50.0), ..Config::default() }
    }

    #[test]
    fn a_pdf_finds_its_own_parts() {
        let bytes = write(&page(), Format::Pdf, &cfg(Format::Pdf), "a (b) \u{e4}");
        assert!(bytes.starts_with(b"%PDF-1.") && bytes.ends_with(b"%%EOF\n"));
        // One byte, one character, or the offsets would not fit.
        let text: String = bytes.iter().map(|&b| if b < 128 { b as char } else { '?' }).collect();
        let at = |s: &str| text.rfind(s).unwrap_or_else(|| panic!("no {s}"));
        let start: usize = text[at("startxref") + 9..].split_whitespace().next().unwrap().parse().unwrap();
        assert!(text[start..].starts_with("xref"));
        let table: Vec<&str> = text[start..].lines().skip(3).take_while(|l| l.ends_with("n ")).collect();
        assert!(table.len() >= 4);
        for (i, line) in table.iter().enumerate() {
            let offset: usize = line[..10].parse().unwrap();
            assert!(text[offset..].starts_with(&format!("{} 0 obj", i + 1)), "object {}", i + 1);
        }
        assert!(text.contains("CutContour"), "print shops look for that name");
        // 50 mm are 141.732 points.
        assert!(text.contains("/MediaBox [0 0 141.732 141.732]"), "{}", &text[..600.min(text.len())]);
    }

    #[test]
    fn an_eps_says_how_big_it_is() {
        let text = String::from_utf8(write(&page(), Format::Eps, &cfg(Format::Eps), "x")).unwrap();
        assert!(text.starts_with("%!PS-Adobe-3.0 EPSF-3.0\n"));
        assert!(text.contains("%%BoundingBox: 0 0 142 142\n"));
        assert!(text.trim_end().ends_with("%%EOF"));
    }

    #[test]
    fn a_dxf_holds_the_cut_line_in_its_own_layer() {
        let text = String::from_utf8(write(&page(), Format::Dxf, &cfg(Format::Dxf), "x")).unwrap();
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        assert_eq!(lines.len() % 2, 0, "codes and values take turns");
        assert_eq!(lines[lines.len() - 1], "EOF");
        assert!(lines.contains(&"CUT"));
    }

    #[test]
    fn a_png_has_the_size_that_was_asked_for() {
        let mut cfg = cfg(Format::Png);
        cfg.png_size = 250;
        let img = crate::decode::decode_image(&write(&page(), Format::Png, &cfg, "x")).unwrap();
        assert_eq!((img.width, img.height), (250, 250));
        assert_eq!(img.pixels[125 * 250 + 125], Rgba::new(255, 0, 0, 255));
        assert_eq!(img.pixels[0].a, 0, "nothing is there");
        assert_eq!(img.pixels[125 * 250 + 12].a, 0, "and a cut line is not printed");
    }

    #[test]
    fn an_icon_has_seven_sizes() {
        let bytes = write(&page(), Format::Ico, &cfg(Format::Ico), "x");
        assert_eq!(bytes[..6], [0, 0, 1, 0, 7, 0]);
        let mut end = 6 + 7 * 16;
        for entry in bytes[6..end].chunks_exact(16) {
            let word = |i: usize| u32::from_le_bytes(entry[i..i + 4].try_into().unwrap()) as usize;
            assert_eq!(word(12), end, "the pictures follow each other");
            end += word(8);
        }
        assert_eq!(end, bytes.len());
        let img = crate::decode::decode_image(&bytes).unwrap();
        assert_eq!((img.width, img.height), (256, 256));
    }
}
