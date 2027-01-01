//! CoreText: glifos, avances, la lista de familias y fuentes que trae la app.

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

/// Glifo de `c`, si la fuente lo tiene (los de fuera del plano básico, no).
pub fn glyph(font: &CTFont, c: char) -> Option<u16> {
    let mut units = [0u16; 2];
    let units = c.encode_utf16(&mut units);
    if units.len() != 1 {
        return None;
    }
    let mut glyph = 0u16;
    // SAFETY: un carácter y sitio para un glifo.
    let found = unsafe { font.get_glyphs_for_characters(units.as_ptr(), &mut glyph, 1) };
    (found && glyph != 0).then_some(glyph)
}

/// Avance horizontal del glifo, en puntos.
pub fn advance(font: &CTFont, glyph: u16) -> f64 {
    // SAFETY: un glifo; no se piden los avances uno a uno (nulo).
    unsafe { font.get_advances_for_glyphs(kCTFontDefaultOrientation, &glyph, std::ptr::null_mut(), 1) }
}

/// Las familias monoespaciadas instaladas (con repetidas y las ocultas, que empiezan por `.`).
pub fn monospace_families() -> Vec<String> {
    // Las de CoreText que no tiene el crate `core-text`.
    #[allow(non_upper_case_globals)]
    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        static kCTFontCollectionRemoveDuplicatesOption: CFStringRef;
        static kCTFontFamilyNameAttribute: CFStringRef;
        static kCTFontTraitsAttribute: CFStringRef;
        static kCTFontSymbolicTrait: CFStringRef;
        fn CTFontCollectionCreateFromAvailableFonts(options: CFDictionaryRef) -> CFTypeRef;
        fn CTFontCollectionCreateMatchingFontDescriptors(collection: CFTypeRef) -> CFArrayRef;
        fn CTFontDescriptorCopyAttribute(descriptor: CFTypeRef, attribute: CFStringRef) -> CFTypeRef;
    }
    /// kCTFontMonoSpaceTrait
    const MONOSPACE: u32 = 1 << 10;

    let mut out = Vec::new();
    // SAFETY: la colección llega con +1 (regla «Create») y se suelta al final; la lista de
    // descriptores sigue la regla «Get» pese a su nombre, así que se retiene al envolverla.
    let descs = unsafe {
        let key = CFString::wrap_under_get_rule(kCTFontCollectionRemoveDuplicatesOption);
        let options = CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFNumber::from(1i64).as_CFType())]);
        let collection = CTFontCollectionCreateFromAvailableFonts(options.as_concrete_TypeRef());
        if collection.is_null() {
            return out;
        }
        let collection = CFType::wrap_under_create_rule(collection);
        let list = CTFontCollectionCreateMatchingFontDescriptors(collection.as_CFTypeRef());
        if list.is_null() {
            return out;
        }
        CFArray::<CFType>::wrap_under_create_rule(list)
    };
    for d in descs.iter() {
        // Cada atributo puede faltar: se mira uno a uno.
        // SAFETY: `d` es un descriptor vivo; lo copiado llega con +1 y lo suelta su envoltorio.
        // Las claves son constantes de CoreText y el valor del rasgo, un CFNumber del diccionario.
        let (mono, family) = unsafe {
            let copy = |key| {
                let v = CTFontDescriptorCopyAttribute(d.as_CFTypeRef(), key);
                (!v.is_null()).then(|| CFType::wrap_under_create_rule(v))
            };
            let mono = copy(kCTFontTraitsAttribute)
                .and_then(|t| t.downcast_into::<CFDictionary>())
                // Retenido mientras vive el diccionario (`t` se suelta al acabar este cierre).
                .and_then(|t| {
                    t.find(kCTFontSymbolicTrait as *const _).map(|v| CFType::wrap_under_get_rule(*v as CFTypeRef))
                })
                .and_then(|v| v.downcast_into::<CFNumber>())
                .and_then(|n| n.to_i64())
                .is_some_and(|bits| bits as u32 & MONOSPACE != 0);
            let family = copy(kCTFontFamilyNameAttribute).and_then(|f| f.downcast_into::<CFString>());
            (mono, family)
        };
        if let (true, Some(f)) = (mono, family) {
            out.push(f.to_string());
        }
    }
    out
}

/// Registra para este proceso las fuentes del fichero `path`. Falla sin consecuencias si la
/// fuente ya está instalada en el sistema.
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
    // SAFETY: `bytes` vive durante la llamada; la URL creada (+1) se suelta al final.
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
        // Fuera del plano básico no hay glifo de un solo código.
        assert_eq!(super::glyph(&font, '😀'), None);
        assert!(super::monospace_families().iter().any(|f| f == "Menlo"));
    }
}
