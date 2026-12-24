//! Pictures from and to the Windows clipboard.
//!
//! egui handles clipboard *text* only. A screenshot, a picture copied in a
//! browser or a file copied in Explorer are other formats, and "paste" is the
//! shortest way from any of them to an SVG. The way back is as short: a copied
//! result lands in Word, Figma or a chat without a file in between.

use std::path::PathBuf;

use crate::image::Image;

/// What was on the clipboard.
pub enum Pasted {
    /// Files copied in Explorer.
    Files(Vec<PathBuf>),
    /// Pixels: a screenshot, or "Copy image" in a browser.
    Picture(Image),
}

/// The names in a `CF_HDROP` block: a 20-byte header that says where the names
/// start and whether they are UTF-16, then NUL-separated names, closed by an
/// empty one.
fn dropped_names(block: &[u8]) -> Vec<PathBuf> {
    let word = |at: usize| {
        block
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .unwrap_or(0)
    };
    let names = block.get(word(0) as usize..).unwrap_or(&[]);
    if block.len() < 20 || word(16) == 0 {
        // The old one-byte form has not been written since Windows 98.
        return Vec::new();
    }
    let wide: Vec<u16> = names
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    wide.split(|&c| c == 0)
        .take_while(|name| !name.is_empty())
        .map(|name| PathBuf::from(String::from_utf16_lossy(name)))
        .collect()
}

/// Files first, then the PNG a browser adds (it keeps transparency), then the
/// bitmap every program writes.
pub fn read() -> Option<Pasted> {
    let files: Vec<PathBuf> = block(Format::Files)
        .map(|b| dropped_names(&b))
        .unwrap_or_default();
    if !files.is_empty() {
        return Some(Pasted::Files(files));
    }
    block(Format::Png)
        .and_then(|b| crate::decode::decode_image(&b).ok())
        .or_else(|| block(Format::Bitmap).and_then(|b| crate::bmp::decode_dib(&b).ok()))
        .map(Pasted::Picture)
}

/// Put an SVG there: as a drawing for programs that know it, as text for the
/// others. False when the clipboard did not take it.
pub fn write_svg(svg: &str) -> bool {
    let text: Vec<u8> = svg.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    fill(&[(Format::Svg, svg.as_bytes()), (Format::Text, &text)])
}

/// Put a picture there, straight RGBA: a PNG with its transparency, and a
/// bitmap on white for programs that only know that.
pub fn write_picture(width: usize, height: usize, rgba: &[u8]) -> bool {
    let mut png = crate::png::Writer::new(width, height, false, None);
    png.rows(rgba);
    let mut dib = Vec::with_capacity(40 + rgba.len());
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(width as u32).to_le_bytes());
    dib.extend_from_slice(&(height as u32).to_le_bytes());
    dib.extend_from_slice(&[1, 0, 32, 0]);
    dib.extend_from_slice(&[0; 24]);
    let solid = crate::preview::on_ground(rgba, crate::image::Rgba::new(255, 255, 255, 255));
    for row in solid.chunks_exact(width.max(1) * 4).rev() {
        dib.extend(row.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]));
    }
    fill(&[(Format::Png, &png.finish()), (Format::Bitmap, &dib)])
}

#[derive(Clone, Copy)]
enum Format {
    Files,
    Png,
    Bitmap,
    Svg,
    Text,
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn id_of(format: Format) -> u32 {
    let named = |name: &str| {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: the name ends with a zero and outlives the call.
        unsafe { windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW(name.as_ptr()) }
    };
    match format {
        Format::Files => 15,  // CF_HDROP
        Format::Bitmap => 8,  // CF_DIB
        Format::Text => 13,   // CF_UNICODETEXT
        Format::Png => named("PNG"),
        Format::Svg => named("image/svg+xml"),
    }
}

/// Open the clipboard. Another program may hold it for a moment.
#[cfg(windows)]
#[allow(unsafe_code)]
fn open() -> bool {
    (0..10).any(|_| {
        // SAFETY: no pointers; every success is paired with a CloseClipboard.
        let ok = unsafe { windows_sys::Win32::System::DataExchange::OpenClipboard(0) } != 0;
        if !ok {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        ok
    })
}

/// Replace what is on the clipboard with these formats of one thing.
#[cfg(windows)]
#[allow(unsafe_code)]
fn fill(blocks: &[(Format, &[u8])]) -> bool {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    if !open() {
        return false;
    }
    let mut taken = 0;
    // SAFETY: every block is as large as the bytes copied into it. The system
    // owns it once SetClipboardData took it, and it is freed here otherwise.
    unsafe {
        EmptyClipboard();
        for (format, bytes) in blocks {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
            if memory.is_null() {
                continue;
            }
            let to = GlobalLock(memory) as *mut u8;
            if !to.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
                GlobalUnlock(memory);
                if SetClipboardData(id_of(*format), memory as isize) != 0 {
                    taken += 1;
                    continue;
                }
            }
            GlobalFree(memory);
        }
        CloseClipboard();
    }
    taken > 0
}

#[cfg(not(windows))]
fn fill(_blocks: &[(Format, &[u8])]) -> bool {
    false
}

/// A copy of one clipboard format, or `None` when it is not there.
#[cfg(windows)]
#[allow(unsafe_code)]
fn block(format: Format) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    let id = id_of(format);
    if !open() {
        return None;
    }
    let mut out = None;
    // SAFETY: the clipboard is open, so the handle stays valid until it is
    // closed below; the copy is made before that, and never reads past the size
    // the system reports for the block.
    unsafe {
        let handle = GetClipboardData(id);
        if handle != 0 {
            let memory = handle as *mut core::ffi::c_void;
            let data = GlobalLock(memory) as *const u8;
            if !data.is_null() {
                out = Some(std::slice::from_raw_parts(data, GlobalSize(memory)).to_vec());
                GlobalUnlock(memory);
            }
        }
        CloseClipboard();
    }
    out
}

#[cfg(not(windows))]
fn block(_format: Format) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_files_are_read_from_the_drop_block() {
        let mut block = vec![0u8; 20];
        block[0] = 20;
        block[16] = 1;
        for c in "C:\\a b\\logo.png\0D:\\ü.jpg\0\0".encode_utf16() {
            block.extend_from_slice(&c.to_le_bytes());
        }
        assert_eq!(
            dropped_names(&block),
            [PathBuf::from("C:\\a b\\logo.png"), PathBuf::from("D:\\ü.jpg")]
        );
    }

    #[test]
    fn a_broken_drop_block_is_empty_and_not_a_panic() {
        for len in [0, 3, 19, 20, 21] {
            assert!(dropped_names(&vec![255u8; len]).is_empty());
        }
    }
}
