//! fontconfig (Linux): register fonts bundled with the app for this process.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Makes fonts in `dir` available to this process (as if installed) in the fontconfig
/// configuration used by crossfont. Returns `true` on success.
pub fn add_dir(dir: &Path) -> bool {
    let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: passing null uses the current fontconfig config (creating it if needed); `path` is a
    // valid C string for the duration of the call, and fontconfig copies it internally.
    unsafe { fontconfig_sys::FcConfigAppFontAddDir(std::ptr::null_mut(), path.as_ptr().cast()) != 0 }
}
