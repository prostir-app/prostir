//! Text and memory at the border with the system's functions: UTF-16 strings ending in
//! a 0, and buffers the system allocates and the caller frees.

use std::ffi::{OsStr, OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};

use windows_sys::Win32::Foundation::LocalFree;

/// `text` as the system's functions take it: UTF-16 with a 0 at its end.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// The string at `text`, up to its 0; empty where it is null.
///
/// # Safety
/// `text` is null, or points to UTF-16 units that end in a 0 and do not change
/// during the call.
pub unsafe fn from_wide(text: *const u16) -> OsString {
    if text.is_null() {
        return OsString::new();
    }
    // SAFETY: each unit up to the 0 can be read (the caller's promise), and none past
    // it is.
    let len = (0..).take_while(|&i| unsafe { *text.add(i) } != 0).count();
    // SAFETY: those `len` units were just read; they are copied before returning.
    OsString::from_wide(unsafe { std::slice::from_raw_parts(text, len) })
}

/// The text in `units`, a field of a structure the system filled in: up to its 0, or all
/// of it where it has none.
pub fn text(units: &[u16]) -> String {
    let len = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..len])
}

/// Memory a function of the system allocated for the caller to free with `LocalFree`.
pub struct Local(pub *mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the memory is this value's own, freed once; null is allowed.
        unsafe { LocalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_ends_at_its_0_or_with_its_field() {
        let field = |text: &str| text.encode_utf16().collect::<Vec<u16>>();
        assert_eq!(text(&field("DELL\0old")), "DELL");
        assert_eq!(text(&field("DELL")), "DELL");
        assert_eq!(text(&field("\0")), "");
        assert_eq!(text(&[]), "");
    }
}
