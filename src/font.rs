//! Carga de fuentes y rasterizado nativo (CoreText en macOS, FreeType en Linux).

use crossfont::{
    FontDesc, FontKey, GlyphKey, Metrics, Rasterize, RasterizedGlyph, Rasterizer, Size, Slant, Style, Weight,
};

pub const REGULAR: u8 = 0;
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;

#[cfg(target_os = "macos")]
const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "SF Mono", "Menlo", "Monaco"];
#[cfg(not(target_os = "macos"))]
const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "DejaVu Sans Mono", "monospace"];

pub struct Fonts {
    rasterizer: Rasterizer,
    size: Size,
    keys: [FontKey; 4],
    /// Medidas de celda en píxeles físicos.
    pub cell_w: f32,
    pub cell_h: f32,
    /// Distancia desde la parte superior de la celda hasta la línea base.
    pub baseline: f32,
    pub underline_y: f32,
    pub underline_h: f32,
    pub strike_y: f32,
}

impl Fonts {
    /// `size_pt` en puntos, `scale` = factor de escala de la pantalla (2.0 en Retina).
    pub fn new(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Result<Fonts, String> {
        #[cfg(target_os = "macos")]
        bundled::register();
        let mut rasterizer = Rasterizer::new().map_err(|e| e.to_string())?;
        let px = size_pt * scale;
        // CoreText interpreta el tamaño como píxeles del bitmap; FreeType convierte pt→px a 96 ppp.
        let size = if cfg!(target_os = "macos") { Size::new(px) } else { Size::from_px(px) };

        let mut candidates: Vec<&str> = Vec::new();
        if let Some(f) = family {
            candidates.push(f);
        }
        candidates.extend(DEFAULT_FAMILIES.iter().copied());

        let style = |slant, weight| Style::Description { slant, weight };
        let mut chosen = None;
        for name in candidates {
            let desc = FontDesc::new(name, style(Slant::Normal, Weight::Normal));
            if let Ok(key) = rasterizer.load_font(&desc, size) {
                chosen = Some((name.to_string(), key));
                break;
            }
        }
        let (family, regular) = chosen.ok_or_else(|| crate::i18n::t(crate::i18n::S::NoMonospaceFont).to_string())?;

        let mut load = |slant, weight| {
            rasterizer.load_font(&FontDesc::new(family.as_str(), style(slant, weight)), size).unwrap_or(regular)
        };
        let bold = load(Slant::Normal, Weight::Bold);
        let italic = load(Slant::Italic, Weight::Normal);
        let bold_italic = load(Slant::Italic, Weight::Bold);

        // Asegura que la métrica de avance se calcula con un glifo cargado.
        let _ = rasterizer.get_glyph(GlyphKey { character: '0', font_key: regular, size });
        let m: Metrics = rasterizer.metrics(regular, size).map_err(|e| e.to_string())?;

        let natural_h = m.line_height as f32;
        let cell_w = (m.average_advance as f32).round().max(1.0);
        let cell_h = (natural_h * line_height).round().max(1.0);
        let offset = ((cell_h - natural_h) / 2.0).floor();
        let baseline = offset + natural_h + m.descent;
        let underline_h = m.underline_thickness.max(1.0).round();
        let underline_y = (baseline - m.underline_position - underline_h / 2.0).round();
        let strike_y = (baseline - m.strikeout_position - m.strikeout_thickness.max(1.0) / 2.0).round();

        Ok(Fonts {
            rasterizer,
            size,
            keys: [regular, bold, italic, bold_italic],
            cell_w,
            cell_h,
            baseline: baseline.round(),
            underline_y,
            underline_h,
            strike_y,
        })
    }

    pub fn rasterize(&mut self, c: char, style: u8) -> RasterizedGlyph {
        let key = GlyphKey { character: c, font_key: self.keys[(style & 3) as usize], size: self.size };
        match self.rasterizer.get_glyph(key) {
            Ok(g) => g,
            // Glifo ausente en todas las fuentes de reserva: dibuja el "tofu" que devuelve la fuente.
            Err(crossfont::Error::MissingGlyph(g)) => g,
            Err(_) => RasterizedGlyph::default(),
        }
    }
}

/// Familias monoespaciadas disponibles (instaladas + la incluida), en orden alfabético.
#[cfg(target_os = "macos")]
pub fn monospace_families() -> Vec<String> {
    use core_foundation::base::{CFType, CFTypeRef, TCFType};
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_text::font_descriptor::{
        kCTFontFamilyNameAttribute, kCTFontMonoSpaceTrait, kCTFontSymbolicTrait, kCTFontTraitsAttribute,
        CTFontDescriptorCopyAttribute,
    };

    bundled::register();
    let mut out: Vec<String> = Vec::new();
    let Some(descs) = core_text::font_collection::create_for_all_families().get_descriptors() else { return out };
    for d in descs.iter() {
        // Sin `traits()` ni `family_name()` del crate: hacen assert si falta el atributo.
        let (mono, family) = unsafe {
            let copy = |key| {
                let v = CTFontDescriptorCopyAttribute(d.as_concrete_TypeRef(), key);
                (!v.is_null()).then(|| CFType::wrap_under_create_rule(v))
            };
            let mono = copy(kCTFontTraitsAttribute)
                .and_then(|t| t.downcast_into::<CFDictionary>())
                .and_then(|t| t.find(kCTFontSymbolicTrait as *const _).map(|v| *v as CFTypeRef))
                .and_then(|v| CFType::wrap_under_get_rule(v).downcast_into::<CFNumber>())
                .and_then(|n| n.to_i64())
                .is_some_and(|bits| bits as u32 & kCTFontMonoSpaceTrait != 0);
            let family = copy(kCTFontFamilyNameAttribute).and_then(|f| f.downcast_into::<CFString>());
            (mono, family)
        };
        if let (true, Some(f)) = (mono, family) {
            let f = f.to_string();
            if !f.starts_with('.') && f != "LastResort" {
                out.push(f);
            }
        }
    }
    out.sort_by_key(|f| f.to_lowercase());
    out.dedup();
    out
}

#[cfg(not(target_os = "macos"))]
pub fn monospace_families() -> Vec<String> {
    DEFAULT_FAMILIES.iter().map(|s| s.to_string()).collect()
}

/// Fuentes que viajan con la app (Hack): se registran solo para este proceso,
/// así funcionan aunque no estén instaladas en el sistema.
#[cfg(target_os = "macos")]
mod bundled {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::Once;

    type CFRef = *const c_void;
    const SCOPE_PROCESS: u32 = 1; // kCTFontManagerScopeProcess

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(alloc: CFRef, buf: *const u8, len: isize, is_dir: u8) -> CFRef;
        fn CFRelease(cf: CFRef);
    }

    #[link(name = "CoreText", kind = "framework")]
    extern "C" {
        fn CTFontManagerRegisterFontsForURL(url: CFRef, scope: u32, error: *mut CFRef) -> bool;
    }

    /// `Midterm.app/Contents/Resources/fonts` o, al ejecutar con `cargo run`, `assets/fonts`.
    fn fonts_dir() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let in_bundle = exe.parent()?.parent()?.join("Resources/fonts");
        let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
        [in_bundle, dev].into_iter().find(|d| d.is_dir())
    }

    fn register_file(path: &Path) {
        let bytes = path.as_os_str().as_bytes();
        unsafe {
            let url =
                CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, 0);
            if url.is_null() {
                return;
            }
            // Falla sin consecuencias si la fuente ya está instalada en el sistema.
            CTFontManagerRegisterFontsForURL(url, SCOPE_PROCESS, std::ptr::null_mut());
            CFRelease(url);
        }
    }

    pub fn register() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let Some(dir) = fonts_dir() else { return };
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "ttf" || x == "otf") {
                    register_file(&p);
                }
            }
        });
    }
}
