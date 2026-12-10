//! Carga de fuentes y rasterizado nativo (CoreText).

use std::cell::RefCell;
use std::collections::HashMap;

use crossfont::{
    FontDesc, FontKey, GlyphKey, Metrics, Rasterize, RasterizedGlyph, Rasterizer, Size, Slant, Style, Weight,
};
use unicode_width::UnicodeWidthChar;

pub const REGULAR: u8 = 0;
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
/// Bit de estilo para la fuente pequeña de la interfaz (títulos de las pestañas). Solo regular.
pub const SMALL: u8 = 4;
/// Bit de estilo para los números de las insignias (los agentes que esperan). Solo negrita.
pub const BADGE: u8 = 8;

/// Bit de estilo para la fuente del sistema (San Francisco, proporcional): pestañas, títulos y
/// textos de los paneles. Sola es la normal; con `BOLD`, la enfatizada; con `SMALL`, la pequeña
/// (la de los tooltips), y con `SMALL | BOLD`, la pequeña enfatizada.
/// Sus caracteres no miden todos lo mismo: el avance de cada uno lo da `Fonts::advance`.
pub const UI: u8 = 16;

/// Con `UI`, la fuente del sistema en grande: el título de la pantalla de inicio. Sola es la
/// normal; con `BOLD`, la enfatizada.
pub const HERO: u8 = 32;

/// Con `UI`, la fuente del sistema un punto más pequeña que la normal: los filtros de la barra
/// lateral.
pub const COMPACT: u8 = 64;

/// Tamaño de la fuente del sistema respecto a la del terminal: la normal y la pequeña.
const UI_RATIO: f32 = 0.96;
const UI_SMALL_RATIO: f32 = 0.86;
/// Tamaño del título de la pantalla de inicio respecto a la del terminal.
const HERO_RATIO: f32 = 2.15;

/// Tamaño de la fuente pequeña respecto a la del terminal.
const SMALL_RATIO: f32 = 0.88;
/// Tamaño de la fuente de las insignias respecto a la del terminal.
const BADGE_RATIO: f32 = 0.62;

/// Medidas de una fuente en píxeles físicos: avance de cada carácter, alto de línea y distancia
/// desde la parte superior de la línea hasta la línea base.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub w: f32,
    pub h: f32,
    pub baseline: f32,
}

#[cfg(target_os = "macos")]
const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "SF Mono", "Menlo", "Monaco"];
#[cfg(not(target_os = "macos"))]
const DEFAULT_FAMILIES: &[&str] = &["Hack", "Geist Mono", "JetBrains Mono", "DejaVu Sans Mono", "monospace"];

pub struct Fonts {
    rasterizer: Rasterizer,
    size: Size,
    keys: [FontKey; 4],
    small_key: FontKey,
    small_size: Size,
    /// La fuente pequeña, sin el interlineado del terminal.
    pub small: Cell,
    badge_key: FontKey,
    badge_size: Size,
    badge: Cell,
    /// La fuente del sistema: normal, enfatizada, pequeña, la grande (normal y enfatizada), la
    /// compacta y la pequeña enfatizada.
    ui: [system::Face; 7],
    /// Avances ya medidos de la fuente del sistema, por carácter y cara.
    advances: RefCell<HashMap<(char, u8), f32>>,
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
    /// Como `new`, pero aprovecha las fuentes que `preload` haya dejado cargadas en otro hilo si
    /// se pidieron con estos mismos parámetros (el arranque normal).
    pub fn load(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Result<Fonts, String> {
        match preload::take(family, size_pt, scale, line_height) {
            Some(fonts) => Ok(fonts),
            None => Fonts::new(family, size_pt, scale, line_height),
        }
    }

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

        let small_px = (px * SMALL_RATIO).round().max(1.0);
        let small_size = if cfg!(target_os = "macos") { Size::new(small_px) } else { Size::from_px(small_px) };
        let small_desc = FontDesc::new(family.as_str(), style(Slant::Normal, Weight::Normal));
        let small_key = rasterizer.load_font(&small_desc, small_size).unwrap_or(regular);
        let _ = rasterizer.get_glyph(GlyphKey { character: '0', font_key: small_key, size: small_size });
        let sm = rasterizer.metrics(small_key, small_size).unwrap_or(m);
        let small = Cell {
            w: (sm.average_advance as f32).round().max(1.0),
            h: (sm.line_height as f32).round().max(1.0),
            baseline: (sm.line_height as f32 + sm.descent).round(),
        };

        // Sin bajar de 8 pt, que las cifras se lean también sin Retina.
        let badge_px = (px * BADGE_RATIO).max(8.0 * scale).round().max(1.0);
        let badge_size = if cfg!(target_os = "macos") { Size::new(badge_px) } else { Size::from_px(badge_px) };
        let badge_desc = FontDesc::new(family.as_str(), style(Slant::Normal, Weight::Bold));
        let badge_key = rasterizer.load_font(&badge_desc, badge_size).unwrap_or(small_key);
        let _ = rasterizer.get_glyph(GlyphKey { character: '0', font_key: badge_key, size: badge_size });
        let bm = rasterizer.metrics(badge_key, badge_size).unwrap_or(sm);
        let badge = Cell {
            w: (bm.average_advance as f32).round().max(1.0),
            h: (bm.line_height as f32).round().max(1.0),
            baseline: (bm.line_height as f32 + bm.descent).round(),
        };

        Ok(Fonts {
            rasterizer,
            size,
            keys: [regular, bold, italic, bold_italic],
            small_key,
            small_size,
            small,
            badge_key,
            badge_size,
            badge,
            ui: [
                system::Face::new(false, (px * UI_RATIO).round().max(1.0)),
                system::Face::new(true, (px * UI_RATIO).round().max(1.0)),
                system::Face::new(false, (px * UI_SMALL_RATIO).round().max(1.0)),
                system::Face::new(false, (px * HERO_RATIO).round().max(1.0)),
                system::Face::new(true, (px * HERO_RATIO).round().max(1.0)),
                system::Face::new(false, ((px * UI_RATIO).round() - scale).max(1.0)),
                system::Face::new(true, (px * UI_SMALL_RATIO).round().max(1.0)),
            ],
            advances: RefCell::new(HashMap::new()),
            cell_w,
            cell_h,
            baseline: baseline.round(),
            underline_y,
            underline_h,
            strike_y,
        })
    }

    /// Medidas de la fuente con la que se dibuja `style`.
    pub fn cell(&self, style: u8) -> Cell {
        if style & UI != 0 {
            self.ui[ui_face(style)].cell
        } else if style & BADGE != 0 {
            self.badge
        } else if style & SMALL != 0 {
            self.small
        } else {
            Cell { w: self.cell_w, h: self.cell_h, baseline: self.baseline }
        }
    }

    /// Lo que avanza la pluma tras `c`: en las fuentes del terminal, sus celdas; en la del
    /// sistema, lo que mida cada carácter (puede no ser un número entero de píxeles).
    pub fn advance(&self, c: char, style: u8) -> f32 {
        if style & UI == 0 {
            let cells = if c.is_ascii() { if c.is_ascii_control() { 0.0 } else { 1.0 } } else { c.width().unwrap_or(0) as f32 };
            return cells * self.cell(style).w;
        }
        let face = ui_face(style);
        if (c as u32) < 128 {
            let w = self.ui[face].ascii[c as usize];
            if w >= 0.0 {
                return w;
            }
        }
        let cells = c.width().unwrap_or(0) as f32;
        let mut map = self.advances.borrow_mut();
        if map.len() > 4096 {
            map.clear();
        }
        *map.entry((c, face as u8)).or_insert_with(|| {
            // Lo que no tiene la fuente del sistema (emojis, CJK…) sale con la pequeña del terminal.
            self.ui[face].advance(c).unwrap_or(cells * self.small.w)
        })
    }

    pub fn rasterize(&mut self, c: char, style: u8) -> RasterizedGlyph {
        if style & UI != 0 {
            return match self.ui[ui_face(style)].rasterize(c) {
                Some(g) => g,
                None => self.rasterize(c, SMALL),
            };
        }
        let key = if style & BADGE != 0 {
            GlyphKey { character: c, font_key: self.badge_key, size: self.badge_size }
        } else if style & SMALL != 0 {
            GlyphKey { character: c, font_key: self.small_key, size: self.small_size }
        } else {
            GlyphKey { character: c, font_key: self.keys[(style & 3) as usize], size: self.size }
        };
        match self.rasterizer.get_glyph(key) {
            Ok(g) => g,
            // Glifo ausente en todas las fuentes de reserva: dibuja el "tofu" que devuelve la fuente.
            Err(crossfont::Error::MissingGlyph(g)) => g,
            Err(_) => RasterizedGlyph::default(),
        }
    }
}

/// Cara de la fuente del sistema con la que se dibuja `style`.
fn ui_face(style: u8) -> usize {
    if style & HERO != 0 {
        3 + (style & BOLD) as usize
    } else if style & COMPACT != 0 {
        5
    } else if style & SMALL != 0 {
        if style & BOLD != 0 { 6 } else { 2 }
    } else {
        (style & BOLD) as usize
    }
}

/// La fuente del sistema, que no tiene nombre de familia que pedirle a crossfont: se le pide a
/// CoreText y se rasteriza aquí, igual que hace crossfont con las demás.
mod system {
    use core_graphics::base::{kCGBitmapByteOrder32Host, kCGImageAlphaPremultipliedFirst, CGGlyph};
    use core_graphics::color_space::CGColorSpace;
    use core_graphics::context::CGContext;
    use core_graphics::geometry::{CGPoint, CGRect, CGSize};
    use core_text::font::{kCTFontEmphasizedSystemFontType, kCTFontSystemFontType, new_ui_font_for_language, CTFont};
    use core_text::font_descriptor::kCTFontDefaultOrientation;
    use crossfont::{BitmapBuffer, RasterizedGlyph};

    use super::Cell;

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
            let mut face = Face { font, cell: Cell { w: 1.0, h: h.max(1.0), baseline: h - descent }, ascii: [-1.0; 128] };
            for b in 32u8..127 {
                if let Some(w) = face.advance(b as char) {
                    face.ascii[b as usize] = w;
                }
            }
            let zero = face.ascii[b'0' as usize];
            face.cell.w = (if zero >= 0.0 { zero } else { px * 0.6 }).round().max(1.0);
            face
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
            let empty = |buffer| RasterizedGlyph { character: c, width: 0, height: 0, top: 0, left: 0, advance: (0, 0), buffer };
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

/// Familias monoespaciadas disponibles (instaladas + la incluida), en orden alfabético.
#[cfg(target_os = "macos")]
pub fn monospace_families() -> Vec<String> {
    bundled::register();
    let mut out: Vec<String> =
        ffi::text::monospace_families().into_iter().filter(|f| !f.starts_with('.') && f != "LastResort").collect();
    crate::sort::by_cached_key(&mut out, |f| f.to_lowercase());
    out.dedup();
    out
}

#[cfg(not(target_os = "macos"))]
pub fn monospace_families() -> Vec<String> {
    DEFAULT_FAMILIES.iter().map(|s| s.to_string()).collect()
}

pub use preload::{main_display_scale, start as preload};

/// Carga de las fuentes en otro hilo mientras AppKit arranca: son unos 45 ms que, hechos en el
/// hilo principal, retrasan el primer frame.
mod preload {
    use std::sync::Mutex;
    use std::thread::JoinHandle;

    use super::Fonts;

    /// Familia, tamaño en puntos, escala y alto de línea: los argumentos de `Fonts::new`.
    pub type Spec = (Option<String>, f32, f32, f32);

    struct Ready(Spec, Fonts);

    static PENDING: Mutex<Option<JoinHandle<Option<Ready>>>> = Mutex::new(None);

    /// Empieza a cargar las fuentes con lo que devuelva `spec` (se evalúa ya en el otro hilo).
    pub fn start(spec: impl FnOnce() -> Option<Spec> + Send + 'static) {
        let load = move || {
            let spec = spec()?;
            // Si falla, se vuelve a intentar en el hilo principal, que es quien da el error.
            let fonts = Fonts::new(spec.0.as_deref(), spec.1, spec.2, spec.3).ok()?;
            Some(Ready(spec, fonts))
        };
        let thread = std::thread::Builder::new().name("fonts".into()).spawn(load);
        if let (Ok(handle), Ok(mut pending)) = (thread, PENDING.lock()) {
            *pending = Some(handle);
        }
    }

    /// Las fuentes precargadas, si las hay y son las que se piden (espera a que terminen).
    pub fn take(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Option<Fonts> {
        let handle = PENDING.lock().ok()?.take()?;
        let Ready(spec, fonts) = handle.join().ok()??;
        (spec.0.as_deref() == family && (spec.1, spec.2, spec.3) == (size_pt, scale, line_height)).then_some(fonts)
    }

    pub fn main_display_scale() -> Option<f32> {
        let mode = core_graphics::display::CGDisplay::main().display_mode()?;
        let (px, pt) = (mode.pixel_width(), mode.width());
        (pt > 0).then(|| px as f32 / pt as f32)
    }
}

/// Fuentes que viajan con la app (Hack): se registran solo para este proceso,
/// así funcionan aunque no estén instaladas en el sistema.
#[cfg(target_os = "macos")]
mod bundled {
    use std::path::PathBuf;
    use std::sync::Once;

    /// `Midterm.app/Contents/Resources/fonts` o, al ejecutar con `cargo run`, `assets/fonts`.
    fn fonts_dir() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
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
