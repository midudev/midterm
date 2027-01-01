//! macOS: la fuente de la interfaz es la del sistema (San Francisco), que se pide a CoreText, y
//! las que viajan con la app se registran para este proceso.

use crossfont::Size;

pub const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "SF Mono", "Menlo", "Monaco"];

/// CoreText interpreta el tamaño como píxeles del bitmap.
pub fn size(px: f32) -> Size {
    Size::new(px)
}

pub fn register_bundled() {
    bundled::register();
}

/// Familias monoespaciadas disponibles (instaladas + la incluida), en orden alfabético.
pub fn monospace_families() -> Vec<String> {
    bundled::register();
    let mut out: Vec<String> =
        ffi::text::monospace_families().into_iter().filter(|f| !f.starts_with('.') && f != "LastResort").collect();
    crate::sort::by_cached_key(&mut out, |f| f.to_lowercase());
    out.dedup();
    out
}

/// Píxeles por punto de la pantalla principal (antes de abrir ninguna ventana).
pub fn main_display_scale() -> Option<f32> {
    let mode = core_graphics::display::CGDisplay::main().display_mode()?;
    let (px, pt) = (mode.pixel_width(), mode.width());
    (pt > 0).then(|| px as f32 / pt as f32)
}

/// La fuente del sistema, que no tiene nombre de familia que pedirle a crossfont: se le pide a
/// CoreText y se rasteriza aquí, igual que hace crossfont con las demás.
pub(super) mod system {
    use core_graphics::base::{kCGBitmapByteOrder32Host, kCGImageAlphaPremultipliedFirst, CGGlyph};
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::CGContext;
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_text::font::{kCTFontEmphasizedSystemFontType, kCTFontSystemFontType, new_ui_font_for_language, CTFont};
    use core_text::font_descriptor::kCTFontDefaultOrientation;
    use crossfont::{BitmapBuffer, RasterizedGlyph};

    use super::super::Cell;

    pub struct Face {
        font: CTFont,
        pub cell: Cell,
        /// Avances precalculados para ASCII imprimible (-1.0 si no está en la fuente).
        pub ascii: [f32; 128],
    }

    impl Face {
        /// `px`: tamaño en píxeles físicos.
        pub fn new(emphasized: bool, px: f32) -> Face {
            let kind = if emphasized { kCTFontEmphasizedSystemFontType } else { kCTFontSystemFontType };
            let font = new_ui_font_for_language(kind, px as f64, None);
            let (ascent, descent) = (font.ascent().round() as f32, font.descent().round() as f32);
            let h = ascent + descent + font.leading().round() as f32;
            let ascii = ffi::text::ascii_advances(&font);
            let zero = ascii[b'0' as usize];
            Face {
                font,
                cell: Cell {
                    w: (if zero >= 0.0 { zero } else { px * 0.6 }).round().max(1.0),
                    h: h.max(1.0),
                    baseline: h - descent,
                },
                ascii,
            }
        }

        /// Glifo de `c`, si la fuente lo tiene (los de fuera del plano básico, no).
        fn index(&self, c: char) -> Option<CGGlyph> {
            ffi::text::glyph(&self.font, c)
        }

        pub fn advance(&self, c: char) -> Option<f32> {
            let glyph = self.index(c)?;
            Some(ffi::text::advance(&self.font, glyph) as f32)
        }

        /// Blanco sobre negro, como crossfont: el renderer se queda con la cobertura.
        pub fn rasterize(&self, c: char) -> Option<RasterizedGlyph> {
            let glyph = self.index(c)?;
            let b = self.font.get_bounding_rects_for_glyphs(kCTFontDefaultOrientation, &[glyph]);
            let left = b.origin.x.floor() as i32;
            let width = (b.origin.x - f64::from(left) + b.size.width).ceil() as i32;
            let descent = (-b.origin.y).ceil() as i32;
            let top = (b.size.height + b.origin.y).ceil() as i32;
            let height = descent + top;
            let empty = |buffer| RasterizedGlyph {
                character: c,
                width: 0,
                height: 0,
                top: 0,
                left: 0,
                advance: (0, 0),
                buffer,
            };
            if width <= 0 || height <= 0 {
                return Some(empty(BitmapBuffer::Rgb(Vec::new())));
            }
            let (w, h) = (width as usize, height as usize);
            let cg = CGContext::create_bitmap_context(
                None,
                w,
                h,
                8,
                w * 4,
                &CGColorSpace::create_device_rgb(),
                kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Host,
            );
            cg.set_rgb_fill_color(0.0, 0.0, 0.0, 1.0);
            cg.fill_rect(CGRect::new(&CGPoint::new(0.0, 0.0), &CGSize::new(w as f64, h as f64)));
            cg.set_allows_font_smoothing(true);
            cg.set_should_smooth_fonts(true);
            cg.set_allows_antialiasing(true);
            cg.set_should_antialias(true);
            cg.set_rgb_fill_color(1.0, 1.0, 1.0, 1.0);
            let origin = CGPoint::new(f64::from(-left), f64::from(descent));
            self.font.draw_glyphs(&[glyph], &[origin], cg.clone());
            // BGRA en memoria (orden del host, alfa primero).
            let mut cg = cg;
            let buffer = cg.data().as_chunks::<4>().0.iter().flat_map(|p| [p[2], p[1], p[0]]).collect();
            Some(RasterizedGlyph {
                character: c,
                width,
                height,
                top,
                left,
                advance: (0, 0),
                buffer: BitmapBuffer::Rgb(buffer),
            })
        }
    }
}

/// Fuentes que viajan con la app (Hack): se registran solo para este proceso,
/// así funcionan aunque no estén instaladas en el sistema.
mod bundled {
    use std::path::PathBuf;
    use std::sync::Once;

    /// `Midterm.app/Contents/Resources/fonts` o, al ejecutar con `cargo run`, `assets/fonts`.
    fn fonts_dir() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let exe = exe.canonicalize().unwrap_or(exe);
        let in_bundle = exe.parent()?.parent()?.join("Resources/fonts");
        let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
        [in_bundle, dev].into_iter().find(|d| d.is_dir())
    }

    pub fn register() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let Some(dir) = fonts_dir() else { return };
            let Ok(entries) = std::fs::read_dir(dir) else { return };
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "ttf" || x == "otf") {
                    ffi::text::register_font(&p);
                }
            }
        });
    }
}
