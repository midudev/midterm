//! Quick Look, CoreGraphics, and LaunchServices: thumbnails and file kind strings.

use std::ffi::c_void;

use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::{CFURLRef, CFURL};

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
    fn QLThumbnailImageCreate(alloc: *const c_void, url: CFURLRef, max: CGSize, options: *const c_void) -> CGImageRef;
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

/// `kCGImageAlphaPremultipliedLast | kCGBitmapByteOrder32Big`: R G B A byte order.
const RGBA_PREMULTIPLIED: u32 = 1 | (4 << 12);

/// Premultiplied RGBA thumbnail (width, height, and top-down bytes) fitting within
/// `max_w`×`max_h`. `icon`: requests the Finder icon instead of content (apps, `.zip`, etc.).
pub fn thumbnail(url: &CFURL, max_w: u32, max_h: u32, icon: bool) -> Option<(u32, u32, Vec<u8>)> {
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    let max = CGSize { width: max_w as f64, height: max_h as f64 };
    // SAFETY: C calls with pointers we own; every created object is released below.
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
        // Quick Look returns at most `max`, but clamp just in case.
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
        ok.then_some((w as u32, h as u32, rgba))
    }
}

/// Localized file kind description in the system language (e.g. "PNG image", "Folder").
pub fn kind(url: &CFURL) -> Option<String> {
    let mut out: CFStringRef = std::ptr::null();
    // SAFETY: `out` receives a +1 retained `CFString` (Copy rule) whose ownership transfers to `CFString`.
    unsafe {
        if LSCopyKindStringForURL(url.as_concrete_TypeRef(), &mut out) != 0 || out.is_null() {
            return None;
        }
        Some(CFString::wrap_under_create_rule(out).to_string())
    }
}
