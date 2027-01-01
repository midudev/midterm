use std::cell::RefCell;

use crossfont::{FontDesc, FontKey, GlyphKey, Rasterize, RasterizedGlyph, Rasterizer, Size, Slant, Style, Weight};

use super::{sys, Cell};

/// La familia genérica: fontconfig la resuelve a la sans-serif del escritorio.
#[cfg(target_os = "linux")]
const FAMILIES: &[&str] = &["sans-serif"];
#[cfg(windows)]
const FAMILIES: &[&str] = &["Segoe UI", "Arial", "DejaVu Sans", "Liberation Sans"];

pub struct Face {
    rasterizer: RefCell<Option<Rasterizer>>,
    key: Option<FontKey>,
    size: Size,
    #[cfg(windows)]
    advances: Option<ffi::win32::Advances>,
    pub cell: Cell,
    /// Avances precalculados para ASCII imprimible (-1.0 si no está en la fuente).
    pub ascii: [f32; 128],
}

impl Face {
    /// `px`: tamaño en píxeles físicos.
    pub fn new(emphasized: bool, px: f32) -> Face {
        let size = sys::size(px);
        let weight = if emphasized { Weight::Bold } else { Weight::Normal };
        let mut rasterizer = Rasterizer::new().ok();
        let loaded = rasterizer.as_mut().and_then(|r| {
            FAMILIES.iter().find_map(|&family| {
                let desc = FontDesc::new(family, Style::Description { slant: Slant::Normal, weight });
                r.load_font(&desc, size).ok().map(|key| (family, key))
            })
        });
        let key = loaded.map(|(_, key)| key);
        let mut face = Face {
            rasterizer: RefCell::new(rasterizer),
            key,
            size,
            #[cfg(windows)]
            advances: loaded.and_then(|(family, _)| ffi::win32::Advances::new(family, emphasized, px)),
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

    #[cfg(windows)]
    pub fn advance(&self, c: char) -> Option<f32> {
        self.advances.as_ref()?.advance(c)
    }

    #[cfg(target_os = "linux")]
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
