//! A 3MF package: the same solid as the STL, but with one part per colour and
//! the colour written down, so a slicer colours the areas by itself.
//!
//! A 3MF file is a small ZIP with three XML files in it:
//!
//! * `[Content_Types].xml` names the file types inside,
//! * `_rels/.rels` points at the model,
//! * `3D/3dmodel.model` holds the materials, the parts and the build plate.
//!
//! One object on the plate holds every part, so the print stays one object in
//! the slicer. Each part carries its own material, which is what sets the colour
//! per part in PrusaSlicer, Orca, Bambu Studio and the rest.
//!
//! The ZIP is written without compression: a picture is a few hundred kilobytes
//! and every slicer reads stored entries. That keeps this module dependency-free,
//! which is the rule for the engine half of the program.

use crate::stl::Triangle;

/// The colour of the body under the areas, in the 3MF, when a part comes from
/// the plate and not from a colour of the picture.
const BODY_NAME: &str = "body";

/// One part of the print: a colour and the triangles that carry it.
#[derive(Clone, Debug)]
pub struct Part {
    pub name: String,
    pub colour: [u8; 3],
    pub tris: Vec<Triangle>,
}

/// Group the triangles of one model by colour, in the order the colours appear.
///
/// The body comes first, because the mesh starts with its plate, so the slicer
/// lists the base of the print at the top of the parts.
pub fn parts_from(tris: &[Triangle], colours: &[[u8; 3]]) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for (i, tri) in tris.iter().enumerate() {
        let colour = colours.get(i).copied().unwrap_or([214, 212, 206]);
        match parts.iter_mut().find(|p| p.colour == colour) {
            Some(part) => part.tris.push(*tri),
            None => parts.push(Part {
                name: name_of(colour, parts.len()),
                colour,
                tris: vec![*tri],
            }),
        }
    }
    parts
}

/// The name a slicer shows for a part. A hex code is what a picture colour is;
/// the body of the print is called what it is.
fn name_of(colour: [u8; 3], index: usize) -> String {
    if index == 0 && colour == [214, 212, 206] {
        return BODY_NAME.to_string();
    }
    format!("#{:02X}{:02X}{:02X}", colour[0], colour[1], colour[2])
}

/// The whole 3MF file, ready to write.
pub fn encode(parts: &[Part], title: &str) -> Vec<u8> {
    let model = model_xml(parts, title);
    zip(&[
        ("[Content_Types].xml", content_types().to_string()),
        ("_rels/.rels", rels().to_string()),
        ("3D/3dmodel.model", model),
    ])
}

/// Write the package to disk.
pub fn write(path: &std::path::Path, parts: &[Part], title: &str) -> std::io::Result<()> {
    std::fs::write(path, encode(parts, title))
}

/// The model itself: materials, one object per part, and one object that holds
/// them all, so the print stays a single object on the plate.
fn model_xml(parts: &[Part], title: &str) -> String {
    let mut xml = String::with_capacity(4096 + parts.iter().map(|p| p.tris.len()).sum::<usize>() * 260);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    xml.push_str(&format!(
        "  <metadata name=\"Application\">png2svg {}</metadata>\n",
        crate::cli::VERSION
    ));
    xml.push_str(&format!(
        "  <metadata name=\"Title\">{}</metadata>\n",
        escape(title)
    ));
    // The picture is traced with its corner at (0, 0), but a 3MF is a plate
    // format: a slicer puts its bed around the origin, so a model that starts
    // at the corner hangs half off the plate. The vertices are moved to the
    // middle here, once, instead of leaving a transform in the build item -
    // every slicer reads a coordinate the same way.
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut lox, mut loy) = (f64::INFINITY, f64::INFINITY);
    let (mut hix, mut hiy) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for part in parts {
        for t in &part.tris {
            for p in t {
                lox = lox.min(p[0]);
                hix = hix.max(p[0]);
                loy = loy.min(p[1]);
                hiy = hiy.max(p[1]);
            }
        }
    }
    if lox.is_finite() && hix.is_finite() {
        cx = (lox + hix) / 2.0;
        cy = (loy + hiy) / 2.0;
    }
    xml.push_str("  <resources>\n");
    // The materials. The body is part 0, every picture colour follows.
    xml.push_str("    <basematerials id=\"1\">\n");
    for part in parts {
        xml.push_str(&format!(
            "      <base name=\"{}\" displaycolor=\"#{:02X}{:02X}{:02X}\"/>\n",
            escape(&part.name),
            part.colour[0],
            part.colour[1],
            part.colour[2]
        ));
    }
    xml.push_str("    </basematerials>\n");
    // One object per colour, each with its own material index.
    for (i, part) in parts.iter().enumerate() {
        let id = 2 + i;
        xml.push_str(&format!(
            "    <object id=\"{id}\" type=\"model\" pid=\"1\" pindex=\"{i}\">\n      <mesh>\n"
        ));
        let (verts, faces) = weld(&part.tris);
        xml.push_str("        <vertices>\n");
        for v in &verts {
            xml.push_str(&format!(
                "          <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>\n",
                num(v[0] - cx),
                num(v[1] - cy),
                num(v[2])
            ));
        }
        xml.push_str("        </vertices>\n        <triangles>\n");
        for f in &faces {
            xml.push_str(&format!(
                "          <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>\n",
                f[0], f[1], f[2]
            ));
        }
        xml.push_str("        </triangles>\n      </mesh>\n    </object>\n");
    }
    // One object that holds every part: a slicer shows parts, not a pile of
    // objects that would need gluing together.
    let together = 2 + parts.len();
    xml.push_str(&format!(
        "    <object id=\"{together}\" type=\"model\">\n      <components>\n"
    ));
    for i in 0..parts.len() {
        xml.push_str(&format!("        <component objectid=\"{}\"/>\n", 2 + i));
    }
    xml.push_str("      </components>\n    </object>\n  </resources>\n");
    xml.push_str(&format!(
        "  <build>\n    <item objectid=\"{together}\"/>\n  </build>\n</model>\n"
    ));
    xml
}

/// Shared vertices of one part. Triangles that touch share a corner, and a
/// welded mesh is what a slicer expects to see inside a part.
fn weld(tris: &[Triangle]) -> (Vec<[f64; 3]>, Vec<[u32; 3]>) {
    use std::collections::HashMap;
    let mut seen: HashMap<[u64; 3], u32> = HashMap::new();
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut faces: Vec<[u32; 3]> = Vec::with_capacity(tris.len());
    for t in tris {
        let mut face = [0u32; 3];
        for (k, corner) in t.iter().enumerate() {
            let key = [corner[0].to_bits(), corner[1].to_bits(), corner[2].to_bits()];
            let next = verts.len() as u32;
            let index = *seen.entry(key).or_insert(next);
            if index == next {
                verts.push(*corner);
            }
            face[k] = index;
        }
        faces.push(face);
    }
    (verts, faces)
}

fn content_types() -> &'static str {
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
  <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
  <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n\
</Types>\n"
}

fn rels() -> &'static str {
    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
  <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel0\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n\
</Relationships>\n"
}

/// A number as a slicer wants to read it: no exponent, no trailing zeros.
fn num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    if v.abs() < 1e-9 {
        return "0".to_string();
    }
    let text = format!("{:.4}", v);
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" || text.is_empty() {
        "0".to_string()
    } else {
        text.to_string()
    }
}

/// Escape the five characters that would break the XML.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

// --------------------------------------------------------------------- zip ----

/// A ZIP with stored entries: no compression, no dependency, every reader takes
/// it.
fn zip(files: &[(&str, String)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, body) in files {
        let bytes = body.as_bytes();
        let crc = crc32(bytes);
        let offset = out.len() as u32;
        // Local file header. A fixed date (1980-01-01) keeps the file the same
        // for the same model, which makes a test able to compare bytes.
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&33u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra length
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(bytes);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&0u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // time
        central.extend_from_slice(&33u16.to_le_bytes()); // date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        central.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let cd_size = central.len() as u32;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with central directory
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length
    out
}

/// The usual CRC-32, as a ZIP needs it.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, slot) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *slot = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x: f64, colour: (u8, u8, u8)) -> (Vec<Triangle>, Vec<[u8; 3]>) {
        let t = vec![
            [[x, 0.0, 3.0], [x + 1.0, 0.0, 3.0], [x + 1.0, 1.0, 3.0]],
            [[x, 0.0, 3.0], [x + 1.0, 1.0, 3.0], [x, 1.0, 3.0]],
        ];
        let c = vec![
            [colour.0, colour.1, colour.2],
            [colour.0, colour.1, colour.2],
        ];
        (t, c)
    }

    #[test]
    fn one_part_per_colour_in_the_order_they_appear() {
        let (mut tris, mut colours) = quad(0.0, (214, 212, 206));
        let (t2, c2) = quad(5.0, (255, 59, 59));
        tris.extend(t2);
        colours.extend(c2);
        let parts = parts_from(&tris, &colours);
        assert_eq!(parts.len(), 2, "two colours, two parts");
        assert_eq!(parts[0].tris.len(), 2);
        assert_eq!(parts[0].name, "body", "the base of the print has its name");
        assert_eq!(parts[1].name, "#FF3B3B");
        assert_eq!(parts[1].colour, [255, 59, 59]);
    }

    #[test]
    fn the_body_is_named_and_every_other_part_is_a_hex_code() {
        let (tris, colours) = quad(0.0, (0, 128, 0));
        let parts = parts_from(&tris, &colours);
        assert_eq!(parts[0].name, "#008000", "no body yet, so no body name");
    }

    #[test]
    fn a_corner_is_written_once_per_part() {
        let (tris, _) = quad(0.0, (1, 2, 3));
        let (verts, faces) = weld(&tris);
        assert_eq!(verts.len(), 4, "two triangles share two corners");
        assert_eq!(faces.len(), 2);
        assert_eq!(faces[0][0], faces[1][0], "and they point at the same one");
    }

    #[test]
    fn the_model_names_a_material_for_every_part() {
        let (mut tris, mut colours) = quad(0.0, (214, 212, 206));
        let (t2, c2) = quad(5.0, (255, 59, 59));
        tris.extend(t2);
        colours.extend(c2);
        let parts = parts_from(&tris, &colours);
        let xml = model_xml(&parts, "logo & friends");
        assert!(xml.contains("<basematerials id=\"1\">"), "{xml}");
        assert!(xml.contains("displaycolor=\"#D6D4CE\""));
        assert!(xml.contains("displaycolor=\"#FF3B3B\""));
        assert!(xml.contains("pindex=\"0\""));
        assert!(xml.contains("pindex=\"1\""));
        assert!(
            xml.contains("<component objectid=\"3\"/>"),
            "the parts hang under one object"
        );
        assert!(xml.contains("<item objectid=\"4\"/>"), "one item on the plate");
        // Centred on the plate, so a slicer does not find it half off the bed.
        assert!(
            !xml.contains("<vertex x=\"0\"") && !xml.contains(" y=\"0\" "),
            "no corner of the model sits at the origin: {xml}"
        );
        assert!(xml.contains("logo &amp; friends"), "the title is escaped");
        assert_eq!(
            xml.matches("<triangle ").count(),
            4,
            "every triangle of every part is in the file"
        );
    }

    #[test]
    fn the_package_holds_the_three_files_a_slicer_looks_for() {
        let (tris, colours) = quad(0.0, (1, 2, 3));
        let bytes = encode(&parts_from(&tris, &colours), "logo");
        assert!(bytes.starts_with(b"PK\x03\x04"), "it is a zip");
        let text = String::from_utf8_lossy(&bytes);
        for name in ["[Content_Types].xml", "_rels/.rels", "3D/3dmodel.model"] {
            assert!(text.contains(name), "missing {name}");
        }
        assert_eq!(&bytes[bytes.len() - 22..bytes.len() - 18], b"PK\x05\x06");
    }

    #[test]
    fn numbers_are_short_and_plain() {
        assert_eq!(num(0.0), "0");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(1.5), "1.5");
        assert_eq!(num(100.0), "100");
        assert_eq!(num(0.0001), "0.0001");
        assert_eq!(num(12.345678), "12.3457");
        assert_eq!(num(f64::NAN), "0");
    }

    #[test]
    fn the_checksum_matches_the_known_value() {
        // "123456789" has the well known CRC-32 0xCBF43926.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
