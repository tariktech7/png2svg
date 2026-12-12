//! Minimal EXIF reader: just the orientation tag (0x0112) from APP1.

/// Parses the orientation out of an APP1 payload (`Exif\0\0` + TIFF header).
/// Returns 1 when anything is missing or malformed: "no rotation" is the only
/// safe default.
pub fn orientation(app1: &[u8]) -> u8 {
    let tiff = match app1.strip_prefix(b"Exif\x00\x00") {
        Some(t) => t,
        None => return 1,
    };
    let le = match tiff.get(0..2) {
        Some(b"II") => true,
        Some(b"MM") => false,
        _ => return 1,
    };
    // The magic 42 proves this really is a TIFF structure.
    if read_u16(tiff, 2, le) != Some(42) {
        return 1;
    }
    let ifd = match read_u32(tiff, 4, le) {
        Some(v) => v as usize,
        None => return 1,
    };
    let count = match read_u16(tiff, ifd, le) {
        Some(v) => v as usize,
        None => return 1,
    };
    // Each entry is 12 bytes; refuse counts that cannot fit instead of
    // looping over a bogus value.
    if count > 1024 {
        return 1;
    }
    for i in 0..count {
        let entry = match ifd.checked_add(2 + i * 12) {
            Some(v) => v,
            None => return 1,
        };
        let tag = match read_u16(tiff, entry, le) {
            Some(v) => v,
            None => return 1,
        };
        if tag != 0x0112 {
            continue;
        }
        let ty = read_u16(tiff, entry + 2, le).unwrap_or(0);
        let n = read_u32(tiff, entry + 4, le).unwrap_or(0);
        if n == 0 {
            return 1;
        }
        // Orientation is a SHORT, stored inline in the value field.
        let value = match ty {
            3 => read_u16(tiff, entry + 8, le),
            // Some writers use LONG; accept it too.
            4 => read_u32(tiff, entry + 8, le).map(|v| v as u16),
            _ => None,
        };
        return match value {
            Some(v @ 1..=8) => v as u8,
            _ => 1,
        };
    }
    1
}

fn read_u16(buf: &[u8], at: usize, le: bool) -> Option<u16> {
    let b = buf.get(at..at.checked_add(2)?)?;
    Some(if le {
        u16::from_le_bytes([b[0], b[1]])
    } else {
        u16::from_be_bytes([b[0], b[1]])
    })
}

fn read_u32(buf: &[u8], at: usize, le: bool) -> Option<u32> {
    let b = buf.get(at..at.checked_add(4)?)?;
    Some(if le {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    })
}

#[cfg(test)]
mod tests {
    use super::orientation;

    fn app1(tiff: &[u8]) -> Vec<u8> {
        let mut v = b"Exif\x00\x00".to_vec();
        v.extend_from_slice(tiff);
        v
    }

    #[test]
    fn reads_orientation_from_a_big_endian_tiff() {
        // MM, magic 42, IFD at 8, one entry: tag 0x0112 SHORT 1 value 6.
        let tiff = [
            0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(orientation(&app1(&tiff)), 6);
    }

    #[test]
    fn reads_orientation_from_a_little_endian_tiff() {
        let tiff = [
            0x49, 0x49, 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00, 0x01, 0x00, 0x12, 0x01, 0x03, 0x00,
            0x01, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(orientation(&app1(&tiff)), 8);
    }

    #[test]
    fn malformed_or_absent_exif_means_no_rotation() {
        assert_eq!(orientation(b"http://ns.adobe.com/xap/1.0/\x00"), 1);
        assert_eq!(orientation(b"Exif\x00\x00"), 1);
        assert_eq!(orientation(b"Exif\x00\x00MM\x00"), 1);
        // IFD offset far outside the payload.
        let tiff = [0x4D, 0x4D, 0x00, 0x2A, 0xFF, 0xFF, 0xFF, 0xF0, 0x00, 0x01];
        assert_eq!(orientation(&app1(&tiff)), 1);
        // Entry count that cannot fit in the payload.
        let tiff = [0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, 0xFF, 0xFF];
        assert_eq!(orientation(&app1(&tiff)), 1);
    }

    #[test]
    fn orientation_zero_is_not_accepted() {
        let tiff = [
            0x4D, 0x4D, 0x00, 0x2A, 0x00, 0x00, 0x00, 0x08, 0x00, 0x01, 0x01, 0x12, 0x00, 0x03,
            0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        assert_eq!(orientation(&app1(&tiff)), 1);
    }
}
