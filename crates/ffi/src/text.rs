//! CoreText: glyphs, advances, font family listing, and bundled font registration.

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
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

/// Shapes and rasterizes a programming ligature sequence (e.g. `"->"`, `"==="`, `"!="`) using
/// CoreText OpenType shaping (`kCTLigatureAttributeName = 2`).
///
/// Returns `None` if `family` does not actually ligate `seq` (i.e. CoreText produces the exact
/// same single-character glyph IDs as unligated character lookup). When the font does ligate it,
/// returns `(rgb_coverage, width, height, left, top)` matching `crossfont::RasterizedGlyph`.
pub fn shape_ligature(
    family: &str,
    px: f32,
    bold: bool,
    italic: bool,
    seq: &str,
) -> Option<(Vec<u8>, i32, i32, i32, i32)> {
    use core_text::font::new_from_name;

    type CFRef = *const std::ffi::c_void;
    type CGRef = *mut std::ffi::c_void;
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[allow(non_upper_case_globals)]
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFAttributedStringCreate(alloc: CFRef, str_ref: CFStringRef, attrs: CFDictionaryRef) -> CFRef;
        fn CFRelease(cf: CFRef);
    }
    #[allow(non_upper_case_globals)]
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGColorSpaceCreateDeviceRGB() -> CGRef;
        fn CGColorSpaceRelease(cs: CGRef);
        fn CGBitmapContextCreate(
            data: *mut std::ffi::c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: CGRef,
            bitmap_info: u32,
        ) -> CGRef;
        fn CGContextRelease(ctx: CGRef);
        fn CGContextSetRGBFillColor(ctx: CGRef, r: f64, g: f64, b: f64, a: f64);
        fn CGContextFillRect(ctx: CGRef, rect: CGRect);
        fn CGContextSetAllowsFontSmoothing(ctx: CGRef, allow: bool);
        fn CGContextSetShouldSmoothFonts(ctx: CGRef, smooth: bool);
        fn CGContextSetAllowsAntialiasing(ctx: CGRef, allow: bool);
        fn CGContextSetShouldAntialias(ctx: CGRef, aa: bool);
        fn CGContextSetTextPosition(ctx: CGRef, x: f64, y: f64);
    }
    #[allow(non_upper_case_globals)]
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontAttributeName: CFStringRef;
        static kCTLigatureAttributeName: CFStringRef;
        static kCTForegroundColorFromContextAttributeName: CFStringRef;
        fn CTFontCreateCopyWithSymbolicTraits(
            font: CFRef,
            size: f64,
            matrix: CFRef,
            sym_trait_value: u32,
            sym_trait_mask: u32,
        ) -> CFRef;
        fn CTLineCreateWithAttributedString(attr_str: CFRef) -> CFRef;
        fn CTLineGetGlyphRuns(line: CFRef) -> CFArrayRef;
        fn CTLineGetImageBounds(line: CFRef, ctx: CGRef) -> CGRect;
        fn CTLineDraw(line: CFRef, ctx: CGRef);
        fn CTRunGetGlyphCount(run: CFRef) -> isize;
        fn CTRunGetGlyphs(run: CFRef, range_loc: isize, range_len: isize, buf: *mut u16);
    }

    // kCGImageAlphaPremultipliedFirst (2) | kCGBitmapByteOrder32Host (0x2000 on little-endian)
    const BITMAP_INFO: u32 = 2 | 0x2000;

    let base = new_from_name(family, px as f64).ok()?;
    let traits: u32 = (if italic { 1 } else { 0 }) | (if bold { 2 } else { 0 });
    // SAFETY: CoreText copy with symbolic traits returns +1 retained font or null.
    let ct_font: CTFont = if traits != 0 {
        unsafe {
            let copy = CTFontCreateCopyWithSymbolicTraits(
                base.as_concrete_TypeRef().cast(),
                px as f64,
                std::ptr::null(),
                traits,
                traits,
            );
            if !copy.is_null() {
                CTFont::wrap_under_create_rule(copy.cast())
            } else {
                base
            }
        }
    } else {
        base
    };

    let utf16: Vec<u16> = seq.encode_utf16().collect();
    if utf16.len() < 2 {
        return None;
    }
    let mut plain_glyphs = vec![0u16; utf16.len()];
    // SAFETY: `utf16` and `plain_glyphs` have identical length.
    unsafe {
        let _ = ct_font.get_glyphs_for_characters(utf16.as_ptr(), plain_glyphs.as_mut_ptr(), utf16.len() as isize);
    }

    let cf_str = CFString::new(seq);
    // SAFETY: CoreText/CoreGraphics/CoreFoundation objects created here are all released before returning.
    unsafe {
        let font_key = CFString::wrap_under_get_rule(kCTFontAttributeName);
        let liga_key = CFString::wrap_under_get_rule(kCTLigatureAttributeName);
        let liga_val = CFNumber::from(2i32);
        // Without it the text is black, whatever the fill color.
        let ink_key = CFString::wrap_under_get_rule(kCTForegroundColorFromContextAttributeName);
        let attrs = CFDictionary::from_CFType_pairs(&[
            (font_key.as_CFType(), ct_font.as_CFType()),
            (liga_key.as_CFType(), liga_val.as_CFType()),
            (ink_key.as_CFType(), CFBoolean::true_value().as_CFType()),
        ]);
        let attr_str =
            CFAttributedStringCreate(std::ptr::null(), cf_str.as_concrete_TypeRef(), attrs.as_concrete_TypeRef());
        if attr_str.is_null() {
            return None;
        }
        let line = CTLineCreateWithAttributedString(attr_str);
        CFRelease(attr_str);
        if line.is_null() {
            return None;
        }

        let runs_ref = CTLineGetGlyphRuns(line);
        let mut shaped: Vec<u16> = Vec::new();
        if !runs_ref.is_null() {
            let runs = CFArray::<CFType>::wrap_under_get_rule(runs_ref);
            for r in runs.iter() {
                let count = CTRunGetGlyphCount(r.as_CFTypeRef());
                if count > 0 {
                    let start = shaped.len();
                    shaped.resize(start + count as usize, 0);
                    CTRunGetGlyphs(r.as_CFTypeRef(), 0, count, shaped[start..].as_mut_ptr());
                }
            }
        }

        if shaped.is_empty() || shaped == plain_glyphs {
            CFRelease(line);
            return None;
        }

        let cs = CGColorSpaceCreateDeviceRGB();
        let mut scratch_buf = [0u8; 4];
        let scratch = CGBitmapContextCreate(scratch_buf.as_mut_ptr().cast(), 1, 1, 8, 4, cs, BITMAP_INFO);
        let bounds = if !scratch.is_null() {
            let b = CTLineGetImageBounds(line, scratch);
            CGContextRelease(scratch);
            b
        } else {
            CGColorSpaceRelease(cs);
            CFRelease(line);
            return None;
        };

        let left = bounds.origin.x.floor() as i32;
        let width = (bounds.origin.x - f64::from(left) + bounds.size.width).ceil() as i32;
        let descent = (-bounds.origin.y).ceil() as i32;
        let top = (bounds.size.height + bounds.origin.y).ceil() as i32;
        let height = descent + top;
        if width <= 0 || height <= 0 || width > 512 || height > 256 {
            CGColorSpaceRelease(cs);
            CFRelease(line);
            return None;
        }
        let (w, h) = (width as usize, height as usize);
        let mut bgra = vec![0u8; w * h * 4];
        let cg = CGBitmapContextCreate(bgra.as_mut_ptr().cast(), w, h, 8, w * 4, cs, BITMAP_INFO);
        CGColorSpaceRelease(cs);
        if cg.is_null() {
            CFRelease(line);
            return None;
        }
        CGContextSetRGBFillColor(cg, 0.0, 0.0, 0.0, 1.0);
        CGContextFillRect(
            cg,
            CGRect { origin: CGPoint { x: 0.0, y: 0.0 }, size: CGSize { width: w as f64, height: h as f64 } },
        );
        CGContextSetAllowsFontSmoothing(cg, true);
        CGContextSetShouldSmoothFonts(cg, true);
        CGContextSetAllowsAntialiasing(cg, true);
        CGContextSetShouldAntialias(cg, true);
        CGContextSetRGBFillColor(cg, 1.0, 1.0, 1.0, 1.0);
        CGContextSetTextPosition(cg, f64::from(-left), f64::from(descent));
        CTLineDraw(line, cg);
        CGContextRelease(cg);
        CFRelease(line);

        let rgb: Vec<u8> = bgra.as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
        Some((rgb, width, height, left, top))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ligatures_have_ink() {
        // No coding font ships with macOS: the "fi" of a text font takes the same path.
        let (rgb, w, h, ..) = super::shape_ligature("Helvetica", 32.0, false, false, "fi").unwrap();
        assert_eq!(rgb.len(), (w * h * 3) as usize);
        assert!(rgb.iter().any(|&c| c > 200), "drawn in black on black");
        // Menlo has none: each character is drawn on its own.
        assert!(super::shape_ligature("Menlo", 32.0, false, false, "->").is_none());
    }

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
