//! Format sniffing: the one place that maps bytes to a decoder.

use crate::image::Image;

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];

/// The file name endings of what can be read. Only for dialogs and folder
/// listings: the format itself is sniffed from the bytes.
pub const EXTENSIONS: [&str; 13] =
    ["png", "jpg", "jpeg", "jfif", "webp", "heic", "heif", "avif", "gif", "tif", "tiff", "bmp", "ico"];

/// The same for people.
pub const FORMATS: &str = "PNG, JPEG, WebP, HEIC, AVIF, GIF, TIFF, BMP or ICO";

/// Does the name look like a picture this program reads?
pub fn is_picture(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Decodes a picture. PNG, JPEG and BMP are read by this program itself, all
/// others by the codecs of Windows (see `wic.rs`).
pub fn decode_image(bytes: &[u8]) -> Result<Image, String> {
    let own = if bytes.starts_with(PNG_MAGIC) {
        crate::png::decode_png(bytes)
    } else if bytes.starts_with(JPEG_MAGIC) {
        crate::jpeg::decode(bytes)
    } else if bytes.starts_with(b"BM") {
        crate::bmp::decode(bytes)
    } else if let Some(png) = png_in_icon(bytes) {
        crate::png::decode_png(png)
    } else {
        return by_windows(bytes);
    };
    // The rare kinds, like a JPEG with 12 bits.
    own.or_else(|e| if e.contains("unsupported") { by_windows(bytes).map_err(|_| e) } else { Err(e) })
}

/// The largest picture of an icon file, when it is stored as a PNG. Windows
/// only reads those for 256 pixels.
fn png_in_icon(bytes: &[u8]) -> Option<&[u8]> {
    if !bytes.starts_with(&[0, 0, 1, 0]) {
        return None;
    }
    let count = u16::from_le_bytes([*bytes.get(4)?, *bytes.get(5)?]) as usize;
    let entry = bytes.get(6..6 + count * 16)?.chunks_exact(16).max_by_key(|e| {
        // A zero means 256.
        let side = |v: u8| if v == 0 { 256 } else { v as u32 };
        (side(e[0]) * side(e[1]), u16::from_le_bytes([e[6], e[7]]))
    })?;
    let word = |at: usize| u32::from_le_bytes([entry[at], entry[at + 1], entry[at + 2], entry[at + 3]]) as usize;
    let picture = bytes.get(word(12)..word(12).checked_add(word(8))?)?;
    picture.starts_with(PNG_MAGIC).then_some(picture)
}

/// The name of a format that Windows reads, and what has to be installed from
/// the Microsoft Store when it cannot.
fn known(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    let at = |from: usize, what: &[u8]| bytes.get(from..from + what.len()) == Some(what);
    if at(0, b"RIFF") && at(8, b"WEBP") {
        return Some(("WebP", "WebP Image Extensions"));
    }
    if at(4, b"ftyp") {
        // The kinds of picture the file says it has.
        let brands = &bytes[8..bytes.len().min(64)];
        let avif = brands.windows(4).any(|b| b == b"avif" || b == b"avis");
        let heic = brands.windows(4).any(|b| [b"heic", b"heix", b"hevc", b"mif1", b"msf1"].iter().any(|h| b == *h));
        if avif {
            return Some(("AVIF", "AV1 Video Extension"));
        }
        if heic {
            return Some(("HEIC", "HEIF Image Extensions and HEVC Video Extensions"));
        }
    }
    if at(0, &[0xFF, 0x0A]) || at(4, b"JXL ") {
        return Some(("JPEG XL", "JPEG XL Image Extension"));
    }
    let built_in = [(&b"GIF8"[..], "GIF"), (b"II*\0", "TIFF"), (b"MM\0*", "TIFF"), (&[0, 0, 1, 0], "ICO")];
    built_in.iter().find(|(magic, _)| at(0, magic)).map(|(_, name)| (*name, ""))
}

/// The format of a file in lower case, for reports.
pub fn format(bytes: &[u8]) -> String {
    let own = [(PNG_MAGIC, "png"), (JPEG_MAGIC, "jpeg"), (b"BM", "bmp")];
    let name = own.iter().find(|(magic, _)| bytes.starts_with(magic)).map(|(_, name)| *name);
    name.or(known(bytes).map(|k| k.0)).unwrap_or("unknown").to_lowercase()
}

#[cfg(windows)]
fn by_windows(bytes: &[u8]) -> Result<Image, String> {
    use crate::wic::{decode, Trouble};
    let known = known(bytes);
    let name = known.map_or("picture", |k| k.0);
    decode(bytes).map_err(|trouble| match (trouble, known) {
        (Trouble::NoCodec, Some((name, codec))) if !codec.is_empty() => {
            format!("Windows cannot read {name} yet. Install {codec} from the Microsoft Store and try again")
        }
        (Trouble::NoCodec, _) => unsupported(bytes),
        (Trouble::TooLarge(w, h), _) => format!("the {name} is too large: {w}x{h} pixels"),
        (Trouble::Broken(_), None) => unsupported(bytes),
        (Trouble::Broken(code), _) => format!("the {name} is damaged or of an unknown kind (code {code:08X})"),
    })
}

#[cfg(not(windows))]
fn by_windows(bytes: &[u8]) -> Result<Image, String> {
    match known(bytes) {
        Some((name, _)) => Err(format!("unsupported image format: {name} can only be read on Windows")),
        None => Err(unsupported(bytes)),
    }
}

fn unsupported(bytes: &[u8]) -> String {
    let start: Vec<String> = bytes.iter().take(8).map(|b| format!("{b:02X}")).collect();
    format!("unsupported image format (starts with [{}]); a picture has to be {FORMATS}", start.join(" "))
}

#[cfg(test)]
mod tests {
    use super::decode_image;

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/testdata/jpeg/{}", env!("CARGO_MANIFEST_DIR"), name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("cannot read {}: {}", path, e))
    }

    #[test]
    fn png_is_dispatched_to_the_png_decoder() {
        let px = [crate::image::Rgba::new(10, 20, 30, 255)];
        let png = crate::png::encode(1, 1, &px);
        let img = decode_image(&png).expect("png decode");
        assert_eq!((img.width, img.height), (1, 1));
        assert_eq!(img.pixels[0], px[0]);
    }

    #[test]
    fn jpeg_is_dispatched_to_the_jpeg_decoder() {
        let img = decode_image(&fixture("baseline-420.jpg")).expect("jpeg decode");
        assert_eq!((img.width, img.height), (280, 175));
    }

    #[test]
    fn unknown_bytes_are_rejected_without_panicking() {
        for probe in [&b""[..], b"\x00\x01\x02", b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", b"%PDF-1.7"] {
            let err = decode_image(probe).expect_err("must not decode");
            assert!(err.contains("unsupported image format"), "{}", err);
        }
        // Only the first bytes are right.
        for probe in [&b"GIF89a"[..], b"RIFFxxxxWEBP", b"\0\0\0\x18ftypheic\0\0\0\0mif1heic", b"II*\0\x08\0\0\0", b"\0\0\x01\0\x01\0"] {
            decode_image(probe).expect_err("must not decode");
        }
    }

    /// The same picture in every format Windows reads: red, green, blue and
    /// white quarters, 32 x 24 pixels.
    #[test]
    #[cfg(windows)]
    fn windows_reads_the_other_formats() {
        for name in ["quarters.gif", "quarters.tif", "quarters.ico", "quarters-bitmap.ico", "quarters.webp", "quarters.avif", "quarters.heic"] {
            let path = format!("{}/testdata/formats/{name}", env!("CARGO_MANIFEST_DIR"));
            let img = match decode_image(&std::fs::read(&path).unwrap()) {
                Ok(img) => img,
                // A Windows without that codec says what to do.
                Err(e) if e.contains("Microsoft Store") => continue,
                Err(e) => panic!("{name}: {e}"),
            };
            assert_eq!((img.width, img.height), if name.ends_with("ico") { (32, 32) } else { (32, 24) }, "{name}");
            let near = |x: usize, y: usize, want: [i32; 3]| {
                let p = img.pixels[y * img.width + x];
                let off = [p.r, p.g, p.b].iter().zip(want).map(|(a, b)| (*a as i32 - b).abs()).max().unwrap();
                assert!(off < 40 && p.a == 255, "{name} at {x},{y}: {p:?}");
            };
            let (right, low) = (img.width - 6, img.height - 6);
            near(5, 5, [255, 0, 0]);
            near(right, 5, [0, 160, 0]);
            near(5, low, [0, 0, 255]);
            near(right, low, [255, 255, 255]);
        }
    }

    /// Turned by a flag, the way phones store an upright photo.
    #[test]
    #[cfg(windows)]
    fn a_turned_picture_comes_out_upright() {
        let path = format!("{}/testdata/formats/turned.tif", env!("CARGO_MANIFEST_DIR"));
        let img = decode_image(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!((img.width, img.height), (24, 32));
        // Orientation 6: the lower left corner of the pixels is on top left.
        let p = img.pixels[5 * 24 + 5];
        assert!(p.b > 200 && p.r < 50, "{p:?}");
    }

    #[test]
    fn truncated_magic_is_rejected() {
        let err = decode_image(&[0xFF, 0xD8]).expect_err("must not decode");
        assert!(err.contains("unsupported image format"), "{}", err);
    }
}
