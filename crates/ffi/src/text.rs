//! CoreText: glyphs, advances, font family listing, and bundled font registration.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURLRef;
use core_text::font::CTFont;
use core_text::font_descriptor::kCTFontDefaultOrientation;

/// Glyph ID for `c` if present in `font` (BMP characters only).
pub fn glyph(font: &CTFont, c: char) -> Option<u16> {
    let mut units = [0u16; 2];
    let units = c.encode_utf16(&mut units);
    if units.len() != 1 {
        return None;
    }
    let mut glyph = 0u16;
    // SAFETY: one UTF-16 code unit and space for one glyph.
    let found = unsafe { font.get_glyphs_for_characters(units.as_ptr(), &mut glyph, 1) };
    (found && glyph != 0).then_some(glyph)
}

/// Horizontal advance of `glyph`, in points.
pub fn advance(font: &CTFont, glyph: u16) -> f64 {
    // SAFETY: one glyph; per-glyph advance array is not requested (null).
    unsafe { font.get_advances_for_glyphs(kCTFontDefaultOrientation, &glyph, std::ptr::null_mut(), 1) }
}

/// Horizontal advances for printable ASCII (`32..127`) in two CoreText calls, returning `-1.0`
/// when a glyph is missing from the font.
pub fn ascii_advances(font: &CTFont) -> [f32; 128] {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontGetAdvancesForGlyphs(
            font: CFTypeRef,
            orientation: u32,
            glyphs: *const u16,
            advances: *mut CGSize,
            count: isize,
        ) -> f64;
    }

    const COUNT: usize = 127 - 32;
    let mut chars = [0u16; COUNT];
    for (i, c) in chars.iter_mut().enumerate() {
        *c = (32 + i) as u16;
    }
    let mut glyphs = [0u16; COUNT];
    let mut sizes = [CGSize { width: 0.0, height: 0.0 }; COUNT];
    // SAFETY: all three buffers have exact length `COUNT`; CoreText writes `0` into `glyphs[i]`
    // for missing characters even when returning `false`, and populates `sizes[i]` for each glyph.
    unsafe {
        let _ = font.get_glyphs_for_characters(chars.as_ptr(), glyphs.as_mut_ptr(), COUNT as isize);
        CTFontGetAdvancesForGlyphs(
            font.as_concrete_TypeRef().cast(),
            kCTFontDefaultOrientation,
            glyphs.as_ptr(),
            sizes.as_mut_ptr(),
            COUNT as isize,
        );
    }
    let mut out = [-1.0f32; 128];
    for i in 0..COUNT {
        if glyphs[i] != 0 {
            out[32 + i] = sizes[i].width as f32;
        }
    }
    out
}

/// Installed monospace font families (including duplicates and hidden `.`-prefixed families).
pub fn monospace_families() -> Vec<String> {
    use core_foundation::set::{CFSet, CFSetRef};

    // CoreText symbols missing from the `core-text` crate.
    #[allow(non_upper_case_globals)]
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontFamilyNameAttribute: CFStringRef;
        static kCTFontTraitsAttribute: CFStringRef;
        static kCTFontSymbolicTrait: CFStringRef;
        fn CTFontDescriptorCreateWithAttributes(attributes: CFDictionaryRef) -> CFTypeRef;
        fn CTFontDescriptorCreateMatchingFontDescriptors(
            descriptor: CFTypeRef,
            mandatory_attributes: CFSetRef,
        ) -> CFArrayRef;
        fn CTFontDescriptorCopyAttribute(descriptor: CFTypeRef, attribute: CFStringRef) -> CFTypeRef;
    }
    /// kCTFontMonoSpaceTrait
    const MONOSPACE: i64 = 1 << 10;

    let mut out = Vec::new();
    // Requesting only descriptors with the monospace trait avoids inspecting ~900 proportional
    // system fonts (~10x faster).
    // SAFETY: objects from `*Create*` functions arrive with +1 retain count and are released via
    // `wrap_under_create_rule`; global keys are CoreText static constants.
    let descs = unsafe {
        let sym_key = CFString::wrap_under_get_rule(kCTFontSymbolicTrait);
        let traits = CFDictionary::from_CFType_pairs(&[(sym_key.as_CFType(), CFNumber::from(MONOSPACE).as_CFType())]);
        let traits_key = CFString::wrap_under_get_rule(kCTFontTraitsAttribute);
        let attrs = CFDictionary::from_CFType_pairs(&[(traits_key.as_CFType(), traits.as_CFType())]);
        let desc = CTFontDescriptorCreateWithAttributes(attrs.as_concrete_TypeRef());
        if desc.is_null() {
            return out;
        }
        let desc = CFType::wrap_under_create_rule(desc);
        let mandatory = CFSet::from_slice(&[traits_key.as_CFType()]);
        let list = CTFontDescriptorCreateMatchingFontDescriptors(desc.as_CFTypeRef(), mandatory.as_concrete_TypeRef());
        if list.is_null() {
            return out;
        }
        CFArray::<CFType>::wrap_under_create_rule(list)
    };
    for d in descs.iter() {
        // SAFETY: `d` is a live descriptor; the copied `CFString` arrives with +1 and is released by its wrapper.
        let family = unsafe {
            let v = CTFontDescriptorCopyAttribute(d.as_CFTypeRef(), kCTFontFamilyNameAttribute);
            (!v.is_null()).then(|| CFType::wrap_under_create_rule(v)).and_then(|f| f.downcast_into::<CFString>())
        };
        if let Some(f) = family {
            out.push(f.to_string());
        }
    }
    out
}

/// Registers the fonts in `path` for the current process. Silently ignores errors if the font is
/// already installed system-wide.
pub fn register_font(path: &Path) {
    type CFRef = *const std::ffi::c_void;
    const SCOPE_PROCESS: u32 = 1; // kCTFontManagerScopeProcess

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(alloc: CFRef, buf: *const u8, len: isize, is_dir: u8) -> CFURLRef;
        fn CFRelease(cf: CFRef);
    }
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontManagerRegisterFontsForURL(url: CFURLRef, scope: u32, error: *mut CFRef) -> bool;
    }

    let bytes = path.as_os_str().as_bytes();
    // SAFETY: `bytes` stays alive for the call; the created URL (+1) is released before returning.
    unsafe {
        let url = CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, 0);
        if url.is_null() {
            return;
        }
        CTFontManagerRegisterFontsForURL(url, SCOPE_PROCESS, std::ptr::null_mut());
        CFRelease(url.cast());
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn glyphs_advances_and_families() {
        let font = core_text::font::new_from_name("Menlo", 12.0).unwrap();
        let g = super::glyph(&font, 'M').unwrap();
        assert!(super::advance(&font, g) > 0.0);
        // Batched ASCII lookup matches per-character queries.
        let batch = super::ascii_advances(&font);
        for b in 32u8..127 {
            let expected = super::glyph(&font, b as char).map_or(-1.0, |g| super::advance(&font, g) as f32);
            assert_eq!(batch[b as usize], expected, "byte {b}");
        }
        // Characters outside the BMP do not map to a single UTF-16 code unit.
        assert_eq!(super::glyph(&font, '😀'), None);
        assert!(super::monospace_families().iter().any(|f| f == "Menlo"));
    }
}
