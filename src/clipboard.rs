//! Reading a picture from the Windows clipboard.
//!
//! egui hands out clipboard *text* only. A screenshot, a picture copied in a
//! browser or a file copied in Explorer are other formats, and "paste" is the
//! shortest way from any of them to an SVG.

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

#[derive(Clone, Copy)]
enum Format {
    Files,
    Png,
    Bitmap,
}

/// A copy of one clipboard format, or `None` when it is not there.
#[cfg(windows)]
#[allow(unsafe_code)]
fn block(format: Format) -> Option<Vec<u8>> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};

    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;

    let id = match format {
        Format::Files => CF_HDROP,
        Format::Bitmap => CF_DIB,
        Format::Png => {
            let name: Vec<u16> = "PNG\0".encode_utf16().collect();
            unsafe { RegisterClipboardFormatW(name.as_ptr()) }
        }
    };
    // Another program may hold the clipboard for a moment.
    let open = (0..10).any(|_| {
        let ok = unsafe { OpenClipboard(0) } != 0;
        if !ok {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        ok
    });
    if !open {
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
