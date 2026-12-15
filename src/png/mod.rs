//! A dependency-free PNG codec.
//!
//! The decoder is implemented from the specification: container parsing,
//! zlib/DEFLATE decompression, scanline un-filtering, all colour types, bit
//! depths 1/2/4/8/16 and Adam7 interlacing. The encoder is the minimal inverse
//! needed to show the editor's label map in a browser.

mod decoder;
mod encode;
mod inflate;

pub use decoder::decode_png;
pub use encode::{encode_rgba, encode_small};
