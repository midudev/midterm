//! fontconfig (Linux): añadir las fuentes que viajan con la app a las que ve este proceso.

use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Las fuentes de `dir` pasan a estar disponibles para este proceso (como si estuvieran
/// instaladas), en la configuración de fontconfig que usa crossfont. true si ha ido bien.
pub fn add_dir(dir: &Path) -> bool {
    let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: con la configuración nula, fontconfig usa la actual (la crea si hace falta); la ruta
    // es una cadena C que vive durante toda la llamada, y fontconfig se queda con una copia.
    unsafe { fontconfig_sys::FcConfigAppFontAddDir(std::ptr::null_mut(), path.as_ptr().cast()) != 0 }
}
