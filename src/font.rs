//! Font loading and rasterization: terminal fonts via crossfont and UI font via the system font.
//! Platform-specific details (UI font, default families, bundled fonts) live in `macos.rs` and
//! `linux.rs`.

use std::cell::RefCell;
use std::collections::HashMap;

use crossfont::{
    FontDesc, FontKey, GlyphKey, Metrics, Rasterize, RasterizedGlyph, Rasterizer, Size, Slant, Style, Weight,
};
use unicode_width::UnicodeWidthChar;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as sys;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as sys;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as sys;

#[cfg(target_os = "macos")]
use sys::system;
#[cfg(any(windows, target_os = "linux"))]
mod system;

pub const REGULAR: u8 = 0;
pub const BOLD: u8 = 1;
pub const ITALIC: u8 = 2;
/// Style bit for the small monospace UI font (tab titles). Regular weight only.
pub const SMALL: u8 = 4;
/// Style bit for badge numbers (waiting agents). Bold only.
pub const BADGE: u8 = 8;

/// Style bit for the proportional system font (San Francisco on macOS): tabs, titles, and panel
/// text. Alone it is regular; with `BOLD`, emphasized; with `SMALL`, small (tooltips); and with
/// `SMALL | BOLD`, small emphasized.
/// Characters have variable widths; per-character advance is returned by `Fonts::advance`.
pub const UI: u8 = 16;

/// With `UI`, the large system font: the home screen title. Alone it is regular; with `BOLD`,
/// emphasized.
pub const HERO: u8 = 32;

/// With `UI`, the system font one point smaller than regular: sidebar filters.
pub const COMPACT: u8 = 64;

/// System font sizes relative to the terminal font: regular and small.
const UI_RATIO: f32 = 0.96;
const UI_SMALL_RATIO: f32 = 0.86;
/// Home screen title size relative to the terminal font.
const HERO_RATIO: f32 = 2.15;

/// Small font size relative to the terminal font.
const SMALL_RATIO: f32 = 0.88;
/// Badge font size relative to the terminal font.
const BADGE_RATIO: f32 = 0.62;

/// Font metrics in physical pixels: character advance, line height, and distance from the top of
/// the line to the baseline.
#[derive(Clone, Copy, Debug)]
pub struct Cell {
    pub w: f32,
    pub h: f32,
    pub baseline: f32,
}

pub struct Fonts {
    rasterizer: Rasterizer,
    family: String,
    px: f32,
    size: Size,
    keys: [FontKey; 4],
    small_key: FontKey,
    small_size: Size,
    /// Small font metrics, without terminal line-height scaling.
    pub small: Cell,
    badge_key: FontKey,
    badge_size: Size,
    badge: Cell,
    /// System font faces: regular, emphasized, small, hero (regular and emphasized), compact, and
    /// small emphasized.
    ui: [system::Face; 7],
    /// Cached system font advances, keyed by character and face.
    advances: RefCell<HashMap<(char, u8), f32>>,
    /// Cell metrics in physical pixels.
    pub cell_w: f32,
    pub cell_h: f32,
    /// Distance from the top of the cell to the baseline.
    pub baseline: f32,
    pub underline_y: f32,
    pub underline_h: f32,
    pub strike_y: f32,
}

impl Fonts {
    /// Like `new`, but reuses fonts preloaded on a background thread by `preload` if they were
    /// requested with the exact same parameters (the normal startup path).
    pub fn load(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Result<Fonts, String> {
        match preload::take(family, size_pt, scale, line_height) {
            Some(fonts) => Ok(fonts),
            None => Fonts::new(family, size_pt, scale, line_height),
        }
    }

    /// `size_pt` in points, `scale` = display scale factor (2.0 on Retina).
    pub fn new(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Result<Fonts, String> {
        sys::register_bundled();
        let mut rasterizer = Rasterizer::new().map_err(|e| e.to_string())?;
        let px = size_pt * scale;
        let size = sys::size(px);

        let style = |slant, weight| Style::Description { slant, weight };
        let mut try_family = |name: &str| {
            let desc = FontDesc::new(name, style(Slant::Normal, Weight::Normal));
            rasterizer.load_font(&desc, size).ok().map(|key| (name.to_owned(), key))
        };
        let chosen = family.into_iter().chain(sys::DEFAULT_FAMILIES.iter().copied()).find_map(&mut try_family);
        // Minimal Windows installations may even lack the common fonts. Only enumerate
        // DirectWrite if all defaults failed.
        #[cfg(windows)]
        let chosen = chosen.or_else(|| sys::monospace_families().iter().find_map(|name| try_family(name)));
        let (family, regular) = chosen.ok_or_else(|| crate::i18n::t(crate::i18n::S::NoMonospaceFont).to_string())?;

        let mut load = |slant, weight| {
            rasterizer.load_font(&FontDesc::new(family.as_str(), style(slant, weight)), size).unwrap_or(regular)
        };
        let bold = load(Slant::Normal, Weight::Bold);
        let italic = load(Slant::Italic, Weight::Normal);
        let bold_italic = load(Slant::Italic, Weight::Bold);

        // Ensure advance metrics are computed with a loaded glyph.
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
        let small_size = sys::size(small_px);
        let small_desc = FontDesc::new(family.as_str(), style(Slant::Normal, Weight::Normal));
        let small_key = rasterizer.load_font(&small_desc, small_size).unwrap_or(regular);
        let _ = rasterizer.get_glyph(GlyphKey { character: '0', font_key: small_key, size: small_size });
        let sm = rasterizer.metrics(small_key, small_size).unwrap_or(m);
        let small = Cell {
            w: (sm.average_advance as f32).round().max(1.0),
            h: (sm.line_height as f32).round().max(1.0),
            baseline: (sm.line_height as f32 + sm.descent).round(),
        };

        // Floor at 8 pt so digits remain legible on non-Retina displays.
        let badge_px = (px * BADGE_RATIO).max(8.0 * scale).round().max(1.0);
        let badge_size = sys::size(badge_px);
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
            family,
            px,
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

    /// Metrics of the font used to render `style`.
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

    /// Pen advance after `c`: cell multiples for terminal fonts; actual character width for the
    /// system font (may be fractional pixels).
    pub fn advance(&self, c: char, style: u8) -> f32 {
        if style & UI == 0 {
            let cells = if c.is_ascii() {
                if c.is_ascii_control() {
                    0.0
                } else {
                    1.0
                }
            } else {
                c.width().unwrap_or(0) as f32
            };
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
            // Characters missing from the system font (emoji, CJK…) fall back to the small terminal font.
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
            // Glyph missing across all fallback fonts: draw the "tofu" box returned by the font.
            Err(crossfont::Error::MissingGlyph(g)) => g,
            Err(_) => RasterizedGlyph::default(),
        }
    }

    /// Rasterizes a multi-character programming ligature sequence (e.g. `"->"`, `"==="`) using
    /// the platform shaping engine, returning `None` if the active font does not ligate `seq`.
    pub fn rasterize_ligature(&self, seq: &str, style: u8) -> Option<RasterizedGlyph> {
        #[cfg(target_os = "macos")]
        {
            let bold = style & BOLD != 0;
            let italic = style & ITALIC != 0;
            let (rgb, width, height, left, top) = ffi::text::shape_ligature(&self.family, self.px, bold, italic, seq)?;
            Some(RasterizedGlyph {
                character: seq.chars().next().unwrap_or(' '),
                width,
                height,
                top,
                left,
                advance: (0, 0),
                buffer: crossfont::BitmapBuffer::Rgb(rgb),
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (seq, style, &self.family, self.px);
            None
        }
    }
}

/// System font face index used to render `style`.
fn ui_face(style: u8) -> usize {
    if style & HERO != 0 {
        3 + (style & BOLD) as usize
    } else if style & COMPACT != 0 {
        5
    } else if style & SMALL != 0 {
        if style & BOLD != 0 {
            6
        } else {
            2
        }
    } else {
        (style & BOLD) as usize
    }
}

pub use preload::start as preload;
pub use sys::{main_display_scale, monospace_families};

/// Loads fonts on a background thread while AppKit initializes: saves ~45 ms that would otherwise
/// delay the first frame on the main thread.
#[cfg(windows)]
mod preload {
    // crossfont's DirectWrite objects are not Send. DPI comes from the window,
    // so fonts are created once on its thread.
    pub fn start(_spec: impl FnOnce() -> Option<(Option<String>, f32, f32, f32)> + Send + 'static) {}
    pub fn take(_: Option<&str>, _: f32, _: f32, _: f32) -> Option<super::Fonts> {
        None
    }
}

#[cfg(unix)]
mod preload {
    use std::sync::Mutex;
    use std::thread::JoinHandle;

    use super::Fonts;

    /// Family, point size, scale, and line height: the arguments to `Fonts::new`.
    pub type Spec = (Option<String>, f32, f32, f32);

    struct Ready(Spec, Fonts);

    static PENDING: Mutex<Option<JoinHandle<Option<Ready>>>> = Mutex::new(None);

    /// Starts loading fonts using the result of `spec` (evaluated on the background thread).
    pub fn start(spec: impl FnOnce() -> Option<Spec> + Send + 'static) {
        let load = move || {
            let spec = spec()?;
            // On failure, retry on the main thread, which is responsible for reporting the error.
            let fonts = Fonts::new(spec.0.as_deref(), spec.1, spec.2, spec.3).ok()?;
            Some(Ready(spec, fonts))
        };
        let thread = std::thread::Builder::new().name("fonts".into()).spawn(load);
        if let (Ok(handle), Ok(mut pending)) = (thread, PENDING.lock()) {
            *pending = Some(handle);
        }
    }

    /// Returns the preloaded fonts if available and matching the requested parameters (blocking
    /// until ready).
    pub fn take(family: Option<&str>, size_pt: f32, scale: f32, line_height: f32) -> Option<Fonts> {
        let handle = PENDING.lock().ok()?.take()?;
        let Ready(spec, fonts) = handle.join().ok()??;
        (spec.0.as_deref() == family && (spec.1, spec.2, spec.3) == (size_pt, scale, line_height)).then_some(fonts)
    }
}
