//! Format sniffing: the one place that maps bytes to a decoder.

use crate::image::Image;

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = &[0xFF, 0xD8, 0xFF];

/// The file name endings of what can be read. Only for dialogs and folder
/// listings: the format itself is sniffed from the bytes.
pub const EXTENSIONS: [&str; 4] = ["png", "jpg", "jpeg", "bmp"];

/// Does the name look like a picture this program reads?
pub fn is_picture(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Decodes a PNG, JPEG or BMP image. New formats only need one more arm here.
pub fn decode_image(bytes: &[u8]) -> Result<Image, String> {
    if bytes.starts_with(PNG_MAGIC) {
        return crate::png::decode_png(bytes);
    }
    if bytes.starts_with(JPEG_MAGIC) {
        return crate::jpeg::decode(bytes);
    }
    if bytes.starts_with(b"BM") {
        return crate::bmp::decode(bytes);
    }
    let preview: Vec<String> = bytes
        .iter()
        .take(8)
        .map(|b| format!("{:02X}", b))
        .collect();
    Err(format!(
        "unsupported image format (starts with [{}]); supported formats: PNG, JPEG, BMP",
        preview.join(" ")
    ))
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
        let png = crate::png::encode_small(1, 1, &px);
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
        for probe in [&b""[..], b"GIF89a", b"RIFFxxxxWEBP", b"\x00\x01\x02"] {
            let err = decode_image(probe).expect_err("must not decode");
            assert!(err.contains("unsupported image format"), "{}", err);
        }
    }

    #[test]
    fn truncated_magic_is_rejected() {
        let err = decode_image(&[0xFF, 0xD8]).expect_err("must not decode");
        assert!(err.contains("unsupported image format"), "{}", err);
    }
}
