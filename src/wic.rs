//! Pictures that Windows can read and this program has no decoder of its own
//! for: WebP, HEIC, AVIF, GIF, TIFF, ICO and whatever else a codec is
//! installed for.
//!
//! The Windows Imaging Component is a set of COM objects. Only a dozen of their
//! methods are needed, so they are called by their place in the method table
//! instead of pulling in a crate with all of COM. Nothing leaves the machine:
//! the codecs run in this process.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

use crate::image::{Image, Rgba};

/// The same limit as for the formats this program decodes itself.
const MAX_PIXELS: usize = 64_000_000;

const FACTORY: GUID = GUID::from_u128(0xcacaf262_9370_4615_a13b_9f5539da4c0a);
const IID_FACTORY: GUID = GUID::from_u128(0xec5ec8a9_c395_4314_9c77_54d7a935ff70);
const RGBA32: GUID = GUID::from_u128(0xf5c7ad2d_6a8d_43dd_a7a8_a29935261ae9);

/// One reference to a COM object, given back when it goes out of scope.
struct Com(*mut c_void);

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: slot 2 of every COM object is `Release`, and this is the only
        // place that calls it for this reference.
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = transmute(self.slot(2));
            release(self.0);
        }
    }
}

impl Com {
    /// The method at a place in the table of the object.
    ///
    /// # Safety
    /// The table must have that many entries.
    unsafe fn slot(&self, n: usize) -> *const c_void {
        *(*(self.0 as *const *const *const c_void)).add(n)
    }
}

/// Call a method: the object, its place in the table, and the arguments with
/// their types as the Windows headers declare them.
macro_rules! call {
    ($on:expr, $slot:expr $(, $arg:expr => $ty:ty)*) => {{
        let method: unsafe extern "system" fn(*mut c_void $(, $ty)*) -> i32 = transmute($on.slot($slot));
        method($on.0 $(, $arg)*)
    }};
}

/// A method whose last argument receives a new object.
macro_rules! make {
    ($on:expr, $slot:expr $(, $arg:expr => $ty:ty)*) => {{
        let mut out: *mut c_void = null_mut();
        let code = call!($on, $slot $(, $arg => $ty)*, &mut out => *mut *mut c_void);
        if code < 0 || out.is_null() { Err(code) } else { Ok(Com(out)) }
    }};
}

/// COM for this thread, for as long as this lives.
struct Apartment(bool);

impl Apartment {
    fn new() -> Self {
        // SAFETY: a plain call. On the window thread it says that another kind
        // of apartment is there already, which is just as good, and then there
        // is nothing to give back.
        Apartment(unsafe { CoInitializeEx(null(), COINIT_MULTITHREADED as u32) } >= 0)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful call in `new`, on the same thread.
            unsafe { CoUninitialize() }
        }
    }
}

/// Why a picture could not be read.
#[derive(Debug, PartialEq)]
pub enum Trouble {
    /// No installed codec knows this format.
    NoCodec,
    TooLarge(u32, u32),
    /// The codec gave up, with this code.
    Broken(i32),
}

/// Decode with the codecs of Windows. An animation gives its first picture, an
/// icon its largest one.
pub fn decode(bytes: &[u8]) -> Result<Image, Trouble> {
    const NOT_FOUND: i32 = 0x88982F50u32 as i32;
    // What a codec answers when the one that it needs in turn is missing.
    const NO_DECODER: [i32; 4] =
        [NOT_FOUND, 0x88982F8Bu32 as i32, 0xC00D5212u32 as i32, 0xC00D36B4u32 as i32];
    let trouble = |code: i32| if NO_DECODER.contains(&code) { Trouble::NoCodec } else { Trouble::Broken(code) };
    let len = u32::try_from(bytes.len()).map_err(|_| Trouble::Broken(0))?;

    // Dropped last: every object below belongs to it.
    let _apartment = Apartment::new();
    // SAFETY: the slots and signatures are those of wincodec.h. Every pointer
    // stays valid for its call, `bytes` outlives the stream that reads it, and
    // the buffer of `CopyPixels` is as large as the call is told.
    unsafe {
        let mut factory: *mut c_void = null_mut();
        let code = CoCreateInstance(&FACTORY, null_mut(), CLSCTX_INPROC_SERVER, &IID_FACTORY, &mut factory);
        if code < 0 || factory.is_null() {
            return Err(Trouble::Broken(code));
        }
        let factory = Com(factory);
        let stream = make!(factory, 14).map_err(trouble)?;
        let code = call!(stream, 16, bytes.as_ptr() => *const u8, len => u32);
        if code < 0 {
            return Err(trouble(code));
        }
        let decoder = make!(factory, 4, stream.0 => *mut c_void, null() => *const GUID, 0 => u32).map_err(trouble)?;

        let size = |frame: &Com| {
            let (mut w, mut h) = (0u32, 0u32);
            let code = call!(frame, 3, &mut w => *mut u32, &mut h => *mut u32);
            if code < 0 { Err(trouble(code)) } else { Ok((w, h)) }
        };
        let mut count = 0u32;
        call!(decoder, 12, &mut count => *mut u32);
        let mut frame = make!(decoder, 13, 0 => u32).map_err(trouble)?;
        let (mut w, mut h) = size(&frame)?;
        if bytes.starts_with(&[0, 0, 1, 0]) {
            for n in 1..count.min(64) {
                let Ok(other) = make!(decoder, 13, n => u32) else { continue };
                let (w2, h2) = size(&other)?;
                if w2 as u64 * h2 as u64 > w as u64 * h as u64 {
                    (frame, w, h) = (other, w2, h2);
                }
            }
        }
        if w == 0 || h == 0 {
            return Err(Trouble::Broken(0));
        }
        if w as u64 * h as u64 > MAX_PIXELS as u64 {
            return Err(Trouble::TooLarge(w, h));
        }

        let turned = orientation(&frame, bytes);
        let converter = make!(factory, 10).map_err(trouble)?;
        let code = call!(converter, 8, frame.0 => *mut c_void, &RGBA32 => *const GUID, 0 => u32,
            null_mut() => *mut c_void, 0.0 => f64, 0 => u32);
        if code < 0 {
            return Err(trouble(code));
        }
        let mut raw = vec![0u8; w as usize * h as usize * 4];
        let code = call!(converter, 7, null() => *const c_void, w * 4 => u32, raw.len() as u32 => u32,
            raw.as_mut_ptr() => *mut u8);
        if code < 0 {
            return Err(trouble(code));
        }
        let pixels = raw.chunks_exact(4).map(|p| Rgba::new(p[0], p[1], p[2], p[3])).collect();
        let image = Image { width: w as usize, height: h as usize, pixels };
        Ok(crate::jpeg::orient(image, turned))
    }
}

/// How the picture has to be turned, as an EXIF number. The files of phones
/// store it apart from the pixels.
///
/// # Safety
/// `frame` must be an `IWICBitmapFrameDecode`.
unsafe fn orientation(frame: &Com, bytes: &[u8]) -> u8 {
    #[link(name = "ole32")]
    extern "system" {
        fn PropVariantClear(value: *mut [u64; 3]) -> i32;
    }
    const UI2: u16 = 18;
    let Ok(reader) = make!(frame, 8) else { return 1 };
    let name = if bytes.get(4..8) == Some(b"ftyp") { "/heifProps/{ushort=1}" } else { "System.Photo.Orientation" };
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // A PROPVARIANT: the type in the first two bytes, the value from the ninth.
    let mut value = [0u64; 3];
    if call!(reader, 5, name.as_ptr() => *const u16, &mut value => *mut [u64; 3]) < 0 {
        return 1;
    }
    let found = if value[0] as u16 == UI2 { value[1] as u16 } else { 1 };
    PropVariantClear(&mut value);
    if (1..=8).contains(&found) { found as u8 } else { 1 }
}
