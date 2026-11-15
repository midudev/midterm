//! Miniaturas de Quick Look (el fotograma de un vídeo, una imagen, la primera página de un PDF…)
//! y el tipo de un fichero tal como lo nombra macOS («Imagen PNG», «Película MPEG-4»).
//!
//! Llamadas directas a QuickLook, CoreGraphics y LaunchServices: sin dependencias nuevas.
//! Pueden tardar (Quick Look decodifica el fichero), así que se usan desde otro hilo.

use std::path::Path;

/// Bitmap RGBA premultiplicado, fila de arriba primero.
pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::path::Path;

    use core_foundation::base::TCFType;
    use core_foundation::string::{CFString, CFStringRef};
    use core_foundation::url::{CFURLRef, CFURL};

    use super::Thumb;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    type CGImageRef = *mut c_void;

    #[link(name = "QuickLook", kind = "framework")]
    extern "C" {
        static kQLThumbnailOptionIconModeKey: CFStringRef;
        fn QLThumbnailImageCreate(
            alloc: *const c_void,
            url: CFURLRef,
            max: CGSize,
            options: *const c_void,
        ) -> CGImageRef;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageRelease(image: CGImageRef);
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            info: u32,
        ) -> *mut c_void;
        fn CGContextDrawImage(ctx: *mut c_void, rect: CGRect, image: CGImageRef);
        fn CGContextRelease(ctx: *mut c_void);
    }

    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn LSCopyKindStringForURL(url: CFURLRef, out: *mut CFStringRef) -> i32;
    }

    /// kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big: bytes R G B A.
    const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);

    fn url(path: &Path) -> Option<CFURL> {
        CFURL::from_path(path, path.is_dir())
    }

    /// `icon`: el icono del Finder en lugar del contenido (apps, .zip…).
    pub fn thumbnail(path: &Path, max_w: u32, max_h: u32, icon: bool) -> Option<Thumb> {
        use core_foundation::boolean::CFBoolean;
        use core_foundation::dictionary::CFDictionary;
        let url = url(path)?;
        let max = CGSize { width: max_w as f64, height: max_h as f64 };
        // SAFETY: llamadas C con punteros que poseemos; cada objeto creado se libera abajo.
        unsafe {
            let options = icon.then(|| {
                let key = CFString::wrap_under_get_rule(kQLThumbnailOptionIconModeKey);
                CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())])
            });
            let opts = options.as_ref().map_or(std::ptr::null(), |d| d.as_concrete_TypeRef().cast());
            let image = QLThumbnailImageCreate(std::ptr::null(), url.as_concrete_TypeRef(), max, opts);
            if image.is_null() {
                return None;
            }
            let (iw, ih) = (CGImageGetWidth(image) as f64, CGImageGetHeight(image) as f64);
            // Quick Look devuelve como mucho `max`, pero por si acaso se encaja.
            let k = (max_w as f64 / iw).min(max_h as f64 / ih).min(1.0);
            let (w, h) = ((iw * k).round().max(1.0) as usize, (ih * k).round().max(1.0) as usize);
            let mut rgba = vec![0u8; w * h * 4];
            let space = CGColorSpaceCreateDeviceRGB();
            let ctx = CGBitmapContextCreate(rgba.as_mut_ptr().cast(), w, h, 8, w * 4, space, RGBA_PREMULTIPLIED);
            let ok = !ctx.is_null();
            if ok {
                let rect =
                    CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } };
                CGContextDrawImage(ctx, rect, image);
                CGContextRelease(ctx);
            }
            CGColorSpaceRelease(space);
            CGImageRelease(image);
            ok.then_some(Thumb { w: w as u32, h: h as u32, rgba })
        }
    }

    /// El .icns de un paquete (.app, .prefPane…) según su Info.plist.
    pub fn bundle_icon(path: &Path) -> Option<std::path::PathBuf> {
        use core_foundation::bundle::CFBundle;
        let bundle = CFBundle::new(url(path)?)?;
        let info = bundle.info_dictionary();
        let key = CFString::from_static_string("CFBundleIconFile");
        let name = info.find(&key)?.downcast::<CFString>()?.to_string();
        let res = path.join("Contents/Resources");
        [res.join(&name), res.join(format!("{name}.icns"))].into_iter().find(|p| p.is_file())
    }

    pub fn kind(path: &Path) -> Option<String> {
        let url = url(path)?;
        let mut out: CFStringRef = std::ptr::null();
        // SAFETY: `out` recibe un CFString con +1 de retención (regla Copy) que pasa a CFString.
        unsafe {
            if LSCopyKindStringForURL(url.as_concrete_TypeRef(), &mut out) != 0 || out.is_null() {
                return None;
            }
            Some(CFString::wrap_under_create_rule(out).to_string())
        }
    }
}

/// Miniatura que cabe en `max_w`×`max_h` píxeles, o None si Quick Look no sabe dibujarla.
pub fn thumbnail(path: &Path, max_w: u32, max_h: u32) -> Option<Thumb> {
    #[cfg(target_os = "macos")]
    {
        mac::thumbnail(path, max_w, max_h, false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max_w, max_h);
        None
    }
}

/// Icono del fichero tal como lo dibuja el Finder (el de la app, el de un .zip…).
pub fn icon(path: &Path, max: u32) -> Option<Thumb> {
    #[cfg(target_os = "macos")]
    {
        // Quick Look no dibuja paquetes: su icono sale del .icns que declaran.
        let file = if path.is_dir() { mac::bundle_icon(path)? } else { path.to_path_buf() };
        mac::thumbnail(&file, max, max, true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, max);
        None
    }
}

/// Tipo del fichero en el idioma del sistema («Imagen PNG», «Carpeta»…).
pub fn kind(path: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        mac::kind(path).filter(|k| !k.is_empty())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_and_kind() {
        let png = Path::new("/System/Library/CoreServices/Finder.app/Contents/Resources/Finder.icns");
        let t = thumbnail(png, 64, 64).expect("miniatura del .icns");
        assert!(t.w > 0 && t.w <= 64 && t.h <= 64);
        let t = icon(Path::new("/System/Library/CoreServices/Finder.app"), 64).expect("icono");
        assert!(t.w > 0 && t.h > 0 && t.w <= 64 && t.h <= 64, "{}×{}", t.w, t.h);
        assert_eq!(t.rgba.len(), (t.w * t.h * 4) as usize);
        assert!(t.rgba.chunks(4).any(|p| p[3] > 0), "vacía");
        assert!(kind(Path::new("/System/Library/CoreServices/Finder.app")).is_some());
        assert!(thumbnail(Path::new("/no/existe"), 64, 64).is_none());
    }
}
