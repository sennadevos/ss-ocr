//! The Cactus engine's C ABI (`cactus.h`), and a safe wrapper for Mirage, its vision model.
//!
//! Only the three functions this tool needs are declared. The engine keeps one model in
//! global state, so [`Mirage`] is a handle to that state, not an owner of separate state.
//! `build.rs` links `libcactus.a` into the binary.

use std::ffi::{CStr, c_char, c_int, c_uchar, c_ulonglong};

use serde_json::Value;

const CACTUS_VISION: c_int = 4;

/// Room for the engine's JSON answer. cactus-compute uses the same 16 MiB.
const OUT_CAPACITY: usize = 16 * 1024 * 1024;

unsafe extern "C" {
    fn cactus_load(cact: *const c_uchar, n: c_ulonglong) -> c_int;
    fn cactus_models() -> c_int;
    fn cactus_last_error() -> *const c_char;
    fn cactus_describe(
        rgb: *const c_uchar,
        width: c_int,
        height: c_int,
        options: *const c_char,
        language: *const c_char,
        keywords: *const c_char,
        out: *mut c_char,
        out_capacity: c_int,
    ) -> c_int;
}

/// Packed 8-bit RGB pixels, row by row.
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// The engine's own message, or ours.
#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn last_error(fallback: &str) -> Error {
    // SAFETY: returns null or a NUL-terminated string the engine keeps until its next call.
    let message = unsafe {
        let ptr = cactus_last_error();
        if ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(ptr).to_string_lossy().into_owned()
        }
    };
    Error(if message.is_empty() {
        fallback.to_owned()
    } else {
        message
    })
}

pub struct Mirage {
    out: Vec<u8>,
}

impl Mirage {
    /// Load Mirage weights (a `.cact` archive). The engine copies what it needs, so `weights`
    /// may be dropped afterwards.
    pub fn load(weights: &[u8]) -> Result<Self, Error> {
        // SAFETY: pointer and length describe `weights`, which outlives the call.
        if unsafe { cactus_load(weights.as_ptr(), weights.len() as c_ulonglong) } < 0 {
            return Err(last_error("cactus_load failed"));
        }
        // SAFETY: no arguments, reads engine state.
        if unsafe { cactus_models() } & CACTUS_VISION == 0 {
            return Err(Error("the weights are not a Mirage vision model".into()));
        }
        Ok(Self {
            out: vec![0; OUT_CAPACITY],
        })
    }

    /// Mirage's JSON record for the image: scene, objects, text lines, relations and so on.
    pub fn describe(&mut self, image: &Rgb) -> Result<Value, Error> {
        let (width, height) = (c_int::try_from(image.width), c_int::try_from(image.height));
        let (Ok(width), Ok(height)) = (width, height) else {
            return Err(Error("image is too large".into()));
        };
        if width == 0 || height == 0 || image.data.len() != image.width as usize * image.height as usize * 3 {
            return Err(Error("image has no pixels or the wrong amount of data".into()));
        }
        self.out[0] = 0;
        // SAFETY: `data` holds width*height*3 bytes (checked above); `out` holds OUT_CAPACITY
        // writable bytes; options is NUL-terminated; null language and keywords mean "none".
        let code = unsafe {
            cactus_describe(
                image.data.as_ptr(),
                width,
                height,
                c"{}".as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                self.out.as_mut_ptr().cast(),
                OUT_CAPACITY as c_int,
            )
        };
        if code < 0 {
            return Err(last_error("cactus_describe failed"));
        }
        let text = CStr::from_bytes_until_nul(&self.out)
            .map_err(|_| Error("the engine's answer was not terminated".into()))?;
        serde_json::from_slice(text.to_bytes()).map_err(|e| Error(format!("unreadable model output: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_something_that_is_not_a_model() {
        assert!(Mirage::load(b"definitely not a cact archive").is_err());
    }
}
