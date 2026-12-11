//! Captura de una ventana tal como la compone el sistema, con sus capas de Core Animation (el
//! banco de pruebas). Un proceso puede capturar sus propias ventanas sin permiso de grabación.

use std::ffi::c_void;

/// La ventana `number` (`NSWindow.windowNumber`): ancho, alto y píxeles RGB, fila de arriba
/// primero. Usa `CGWindowListCreateImage`, que el SDK de macOS 27 ya no declara.
pub fn window(number: isize) -> Result<(usize, usize, Vec<u8>), &'static str> {
    #[repr(C)]
    struct Rect([f64; 4]);
    type Create = unsafe extern "C" fn(Rect, u32, u32, u32) -> *mut c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetWidth(i: *mut c_void) -> usize;
        fn CGImageGetHeight(i: *mut c_void) -> usize;
        fn CGImageGetBytesPerRow(i: *mut c_void) -> usize;
        fn CGImageGetDataProvider(i: *mut c_void) -> *mut c_void;
        fn CGDataProviderCopyData(p: *mut c_void) -> *const c_void;
        fn CFDataGetBytePtr(d: *const c_void) -> *const u8;
        fn CFDataGetLength(d: *const c_void) -> isize;
        fn CFRelease(o: *const c_void);
    }
    // SAFETY: la función se busca por nombre y tiene esa firma; las de CoreGraphics reciben lo
    // que ellas mismas han devuelto, y todo lo creado se suelta al final.
    unsafe {
        let sym = libc::dlsym(libc::RTLD_DEFAULT, c"CGWindowListCreateImage".as_ptr());
        if sym.is_null() {
            return Err("no hay CGWindowListCreateImage");
        }
        let create: Create = std::mem::transmute::<*mut c_void, Create>(sym);
        // CGRectNull; kCGWindowListOptionIncludingWindow; kCGWindowImageBoundsIgnoreFraming |
        // kCGWindowImageBestResolution.
        let img = create(Rect([f64::INFINITY, f64::INFINITY, 0.0, 0.0]), 1 << 3, number as u32, 1 | (1 << 3));
        if img.is_null() {
            return Err("sin imagen");
        }
        let (w, h, stride) = (CGImageGetWidth(img), CGImageGetHeight(img), CGImageGetBytesPerRow(img));
        let data = CGDataProviderCopyData(CGImageGetDataProvider(img));
        let mut out = Vec::with_capacity(w * h * 3);
        if !data.is_null() && stride >= w * 4 && !CFDataGetBytePtr(data).is_null() {
            let bytes = std::slice::from_raw_parts(CFDataGetBytePtr(data), CFDataGetLength(data).max(0) as usize);
            for row in bytes.chunks(stride).take(h) {
                for px in row[..(w * 4).min(row.len())].as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0]]);
                }
            }
            CFRelease(data);
        }
        CFRelease(img.cast_const());
        Ok((w, h, out))
    }
}
