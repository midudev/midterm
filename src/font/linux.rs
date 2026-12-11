//! Linux: la fuente de la interfaz es la sans-serif del escritorio (la que dé fontconfig: Ubuntu,
//! Cantarell, Noto Sans, DejaVu Sans…), rasterizada con crossfont igual que las del terminal. Las
//! que viajan con la app se añaden a las de fontconfig para este proceso.

use std::path::PathBuf;
use std::sync::{Once, OnceLock};

use crossfont::Size;

pub const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "DejaVu Sans Mono", "monospace"];

/// FreeType convierte puntos a píxeles a 96 ppp: se le dan píxeles.
pub fn size(px: f32) -> Size {
    Size::from_px(px)
}

/// `/usr/share/midterm/fonts` (o junto al ejecutable, `../share/midterm/fonts`) o, al ejecutar
/// con `cargo run`, `assets/fonts`.
fn fonts_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    let installed = exe.parent()?.parent()?.join("share/midterm/fonts");
    let dev = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/fonts"));
    [installed, dev].into_iter().find(|d| d.is_dir())
}

pub fn register_bundled() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        if let Some(dir) = fonts_dir() {
            ffi::font::add_dir(&dir);
        }
    });
}

/// Familias monoespaciadas instaladas (las de `fc-list`) y la incluida, en orden alfabético. Sin
/// `fc-list`, las de por defecto.
pub fn monospace_families() -> Vec<String> {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES
        .get_or_init(|| {
            let out = std::process::Command::new("fc-list").args([":spacing=mono", "family"]).output();
            let mut fams = match out {
                Ok(o) if o.status.success() => parse_families(&String::from_utf8_lossy(&o.stdout)),
                _ => Vec::new(),
            };
            if !fams.iter().any(|f| f == "Hack") && fonts_dir().is_some() {
                fams.push("Hack".into());
            }
            if fams.is_empty() {
                fams = DEFAULT_FAMILIES.iter().map(|s| s.to_string()).collect();
            }
            crate::sort::by_cached_key(&mut fams, |f| f.to_lowercase());
            fams.dedup();
            fams
        })
        .clone()
}

/// Una familia por línea; con varios nombres (`DejaVu Sans Mono,DejaVu Sans Mono Book`), el primero.
fn parse_families(out: &str) -> Vec<String> {
    out.lines().filter_map(|l| l.split(',').next()).map(str::trim).filter(|f| !f.is_empty()).map(String::from).collect()
}

/// Antes de abrir la ventana no se sabe la escala (en Wayland la da el compositor al abrirla):
/// las fuentes se cargan con la ventana ya abierta.
pub fn main_display_scale() -> Option<f32> {
    None
}

pub(super) mod system {
    use std::cell::RefCell;

    use crossfont::{FontDesc, FontKey, GlyphKey, Rasterize, RasterizedGlyph, Rasterizer, Size, Slant, Style, Weight};

    use super::super::Cell;

    /// La familia genérica: fontconfig la resuelve a la sans-serif del escritorio.
    const FAMILY: &str = "sans-serif";

    pub struct Face {
        rasterizer: RefCell<Option<Rasterizer>>,
        key: Option<FontKey>,
        size: Size,
        pub cell: Cell,
        /// Avances precalculados para ASCII imprimible (-1.0 si no está en la fuente).
        pub ascii: [f32; 128],
    }

    impl Face {
        /// `px`: tamaño en píxeles físicos.
        pub fn new(emphasized: bool, px: f32) -> Face {
            let size = super::size(px);
            let weight = if emphasized { Weight::Bold } else { Weight::Normal };
            let desc = FontDesc::new(FAMILY, Style::Description { slant: Slant::Normal, weight });
            let mut rasterizer = Rasterizer::new().ok();
            let key = rasterizer.as_mut().and_then(|r| r.load_font(&desc, size).ok());
            let mut face = Face {
                rasterizer: RefCell::new(rasterizer),
                key,
                size,
                cell: Cell { w: (px * 0.6).round().max(1.0), h: (px * 1.2).round().max(1.0), baseline: px.round() },
                ascii: [-1.0; 128],
            };
            if let (Some(key), Some(r)) = (key, face.rasterizer.get_mut().as_mut()) {
                let _ = r.get_glyph(GlyphKey { character: '0', font_key: key, size });
                if let Ok(m) = r.metrics(key, size) {
                    let h = (m.line_height as f32).round().max(1.0);
                    face.cell = Cell { w: face.cell.w, h, baseline: (m.line_height as f32 + m.descent).round() };
                }
            }
            for b in 32u8..127 {
                if let Some(w) = face.advance(b as char) {
                    face.ascii[b as usize] = w;
                }
            }
            let zero = face.ascii[b'0' as usize];
            if zero >= 0.0 {
                face.cell.w = zero.round().max(1.0);
            }
            face
        }

        pub fn advance(&self, c: char) -> Option<f32> {
            if c == ' ' {
                // El espacio no tiene glifo que rasterizar: el avance lo da su caja vacía.
                return self.glyph(' ').map(|g| g.advance.0 as f32).filter(|w| *w > 0.0).or(Some(self.cell.w * 0.5));
            }
            self.glyph(c).map(|g| g.advance.0 as f32)
        }

        /// Blanco sobre negro, como las demás de crossfont.
        pub fn rasterize(&self, c: char) -> Option<RasterizedGlyph> {
            self.glyph(c)
        }

        fn glyph(&self, c: char) -> Option<RasterizedGlyph> {
            let key = GlyphKey { character: c, font_key: self.key?, size: self.size };
            self.rasterizer.borrow_mut().as_mut()?.get_glyph(key).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_fc_list() {
        let out = "DejaVu Sans Mono\nNoto Mono,Noto Mono Regular\n\n";
        assert_eq!(parse_families(out), ["DejaVu Sans Mono", "Noto Mono"]);
    }
}
