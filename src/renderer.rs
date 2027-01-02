//! Rendering primitives: a layered `Frame` of instanced rectangles and glyphs, plus the glyph
//! cache (`Glyphs`) and its atlases. Each platform presents it via its own `Renderer`: macOS
//! with Metal and Core Animation (`macos.rs`), Linux with Vulkan, and Windows with Direct3D 12.
//! Software CPU rendering (`soft`) is shared across all three.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::time::Instant;

use crossfont::BitmapBuffer;

use crate::agents::Agent;
use crate::config::Color;
use crate::font::Fonts;
use crate::icons::Icon;

mod soft;

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
pub use desktop::Renderer;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::Renderer;

const RECT_STRIDE: usize = 9; // x y w h r g b a radius
const GLYPH_STRIDE: usize = 14; // x y w h u0 v0 u1 v1 r g b a kind a_right
const MAX_ATLAS: i32 = 4096;
/// Reserved glyph-cache style ID for icons (text styles use 0–3).
const ICON_STYLE: u8 = 0xFF;
/// Agent logo styles: the tintable ink layer and the intrinsic color layer.
const LOGO_INK_STYLE: u8 = 0xFE;
const LOGO_COLOR_STYLE: u8 = 0xFD;
/// Same for project technology logos in the prompt chip (`techs`).
const TECH_INK_STYLE: u8 = 0xFB;
const TECH_COLOR_STYLE: u8 = 0xFA;
/// Same for model provider logos (stats view).
const PROVIDER_INK_STYLE: u8 = 0xF9;
const PROVIDER_COLOR_STYLE: u8 = 0xF8;
/// File explorer icons (files and folder badges).
const FILE_INK_STYLE: u8 = 0xF7;
const FILE_COLOR_STYLE: u8 = 0xF6;
/// Progress ring style: the cache key encodes size and percentage.
const RING_STYLE: u8 = 0xFC;

pub struct Layer {
    rects: Vec<f32>,
    glyphs: Vec<f32>,
    /// Bounding box `(x0, y0, x1, y1)` of everything in this layer, so `region_key` can skip empty layers.
    bounds: [f32; 4],
}

impl Default for Layer {
    fn default() -> Self {
        Self {
            rects: Vec::new(),
            glyphs: Vec::new(),
            bounds: [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY],
        }
    }
}

impl Layer {
    #[inline(always)]
    fn grow(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.bounds[0] = self.bounds[0].min(x);
        self.bounds[1] = self.bounds[1].min(y);
        self.bounds[2] = self.bounds[2].max(x + w);
        self.bounds[3] = self.bounds[3].max(y + h);
    }
}

/// Ordered list of layers to draw: within each layer, rectangles first, then glyphs.
pub struct Frame {
    pub layers: [Layer; LAYERS],
    /// Cell `(x, y, width, height)` in pixels of the cursor placed in `L_CURSOR`.
    pub cursor_cell: Option<[f32; 4]>,
    /// Start instant of the cursor blink cycle when driven by Core Animation (see
    /// `crate::blink`). `None` keeps the cursor steady in the frame.
    pub blink: Option<Instant>,
    /// Epoch for sprite animation steps (`Frame::begin_sprite`).
    pub sprite_epoch: Option<Instant>,
    sprites: Vec<Sprite>,
    /// Contains an image (`Frame::image`): rendered via Metal.
    has_image: bool,
    /// Start and end offsets in `sprite_rects` for each animation step.
    sprite_steps: Vec<(usize, usize)>,
    sprite_rects: Vec<f32>,
    /// Clipping rectangle `(x0, y0, x1, y1)` outside which added primitives are discarded (`set_clip`).
    clip: Option<[f32; 4]>,
    /// Rectangles `(x0, y0, x1, y1)` that occlude subsequently added primitives (`set_occluders`).
    occluders: Vec<[f32; 4]>,
    /// Scratch buffer for visible fragments of the current primitive (avoids per-call allocation).
    pieces: Vec<[f32; 4]>,
    /// Last sprite did not fit wholly inside `clip` or hit an occluder: skip its steps.
    sprite_skip: bool,
}

/// Sub-interval of `[a, b]` after trimming fractions `cut0` from `a` and `cut1` from `b`.
#[inline(always)]
fn trim(a: f32, b: f32, cut0: f32, cut1: f32) -> (f32, f32) {
    let d = b - a;
    (a + cut0 * d, b - cut1 * d)
}

/// Self-animating element (activity indicators): its steps are rendered once into a strip,
/// and Core Animation cycles through them without redrawing frames.
struct Sprite {
    layer: usize,
    /// Bounds of the Core Animation layer.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    rect: [f32; 4],
    /// Step range in `Frame::sprite_steps`.
    steps: std::ops::Range<usize>,
    step_ms: u64,
    /// Current step index (used for screenshots/captures).
    now: usize,
}

/// High-water mark of a frame (`Frame::mark`).
#[derive(Clone, Copy)]
pub struct Mark {
    rects: [usize; LAYERS],
    glyphs: [usize; LAYERS],
    sprite_rects: usize,
}

/// Terminal text.
pub const L_TERM: usize = 0;
/// Underlines, unfocused cursor, block separators.
pub const L_DECOR: usize = 1;
/// Focused pane cursor, which can blink without new frames (see `Frame::blink`).
pub const L_CURSOR: usize = 2;
/// Floating elements inside a pane (block details, IME).
pub const L_PANE_UI: usize = 3;
/// Tabs, dividers, and search bar.
pub const L_UI: usize = 4;
/// Command palette and notifications.
pub const L_TOP: usize = 5;
/// Notification status badge above its logo (in `L_TOP`, the logo would cover it).
pub const L_TOP_BADGE: usize = 6;
/// Total number of layers.
pub const LAYERS: usize = 7;

impl Frame {
    pub fn new() -> Frame {
        Frame {
            layers: Default::default(),
            cursor_cell: None,
            blink: None,
            sprite_epoch: None,
            sprites: Vec::new(),
            has_image: false,
            sprite_steps: Vec::new(),
            sprite_rects: Vec::new(),
            clip: None,
            occluders: Vec::new(),
            pieces: Vec::new(),
            sprite_skip: false,
        }
    }

    pub fn clear(&mut self) {
        for l in &mut self.layers {
            l.rects.clear();
            l.glyphs.clear();
            l.bounds = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
        }
        self.cursor_cell = None;
        self.blink = None;
        self.sprite_epoch = None;
        self.sprites.clear();
        self.has_image = false;
        self.sprite_steps.clear();
        self.sprite_rects.clear();
        self.clip = None;
        self.occluders.clear();
        self.sprite_skip = false;
    }

    /// Clips all subsequently added primitives to `rect` (`x, y, width, height` in pixels);
    /// `None` clears the clip. Clipping happens eagerly on insertion at zero GPU/CPU draw cost:
    /// rectangles and glyphs (along with their UVs) are trimmed and out-of-bounds parts are
    /// dropped. Rotated glyphs and sprites that do not fit completely are skipped.
    pub fn set_clip(&mut self, rect: Option<[f32; 4]>) {
        self.clip = rect.map(|[x, y, w, h]| [x, y, x + w, y + h]);
    }

    /// Active clip rectangle (`set_clip`), as `(x, y, width, height)`.
    pub fn clip(&self) -> Option<[f32; 4]> {
        self.clip.map(|[x0, y0, x1, y1]| [x0, y0, x1 - x0, y1 - y0])
    }

    /// Intersects `rect` with the current clip and returns the previous clip.
    pub fn intersect_clip(&mut self, rect: [f32; 4]) -> Option<[f32; 4]> {
        let prev = self.clip();
        let next = [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]];
        self.clip = Some(match self.clip {
            Some(c) => [c[0].max(next[0]), c[1].max(next[1]), c[2].min(next[2]), c[3].min(next[3])],
            None => next,
        });
        prev
    }

    /// Excludes these boxes (`x, y, width, height` in pixels) from subsequently added primitives,
    /// used to mask areas covered by a floating pane. Like `set_clip`, occlusion is resolved on
    /// insertion: each rectangle or glyph is split into its visible fragments (with adjusted UVs)
    /// across all layers, making layer order irrelevant. Rotated glyphs and sprites touching an
    /// occluder are skipped, and split rounded rectangles lose their corner radius.
    pub fn set_occluders(&mut self, rects: &[[f32; 4]]) {
        self.occluders.clear();
        self.occluders.extend(rects.iter().map(|&[x, y, w, h]| [x, y, x + w, y + h]));
    }

    /// Whether any part of `(x0, y0, x1, y1)` lies outside `clip` or overlaps `occluders`.
    fn hidden_part(&self, b: [f32; 4]) -> bool {
        let out = self.clip.is_some_and(|c| b[0] < c[0] || b[1] < c[1] || b[2] > c[2] || b[3] > c[3]);
        out || self.occluders.iter().any(|o| o[0] < b[2] && o[2] > b[0] && o[1] < b[3] && o[3] > b[1])
    }

    /// Visible fragments of box `b` (`x, y, width, height`) inside `clip` and outside
    /// `occluders` (at most four extra pieces per intersecting occluder), as `(x0, y0, x1, y1)`.
    fn visible(&self, b: [f32; 4], out: &mut Vec<[f32; 4]>) {
        out.clear();
        let mut first = [b[0], b[1], b[0] + b[2], b[1] + b[3]];
        if let Some(c) = self.clip {
            first = [first[0].max(c[0]), first[1].max(c[1]), first[2].min(c[2]), first[3].min(c[3])];
        }
        if first[2] <= first[0] || first[3] <= first[1] {
            return;
        }
        out.push(first);
        for o in &self.occluders {
            let mut i = 0;
            while i < out.len() {
                let p = out[i];
                if o[0] >= p[2] || o[2] <= p[0] || o[1] >= p[3] || o[3] <= p[1] {
                    i += 1;
                    continue;
                }
                out.swap_remove(i);
                let (y0, y1) = (p[1].max(o[1]), p[3].min(o[3]));
                for q in
                    [[p[0], p[1], p[2], o[1]], [p[0], o[3], p[2], p[3]], [p[0], y0, o[0], y1], [o[2], y0, p[2], y1]]
                {
                    if q[2] > q[0] && q[3] > q[1] {
                        out.push(q);
                    }
                }
            }
        }
    }

    /// Appends a rectangle `(x, y, width, height)`, clipped and occluded.
    fn push_rect(&mut self, layer: usize, b: [f32; 4], c: Color, radius: f32) {
        let fit = |w: f32, h: f32| radius.min(w / 2.0).min(h / 2.0).max(0.0);
        if !self.hidden_part([b[0], b[1], b[0] + b[2], b[1] + b[3]]) {
            let l = &mut self.layers[layer];
            l.grow(b[0], b[1], b[2], b[3]);
            l.rects.extend_from_slice(&[b[0], b[1], b[2], b[3], c.0[0], c.0[1], c.0[2], c.0[3], fit(b[2], b[3])]);
            return;
        }
        let mut pieces = std::mem::take(&mut self.pieces);
        self.visible(b, &mut pieces);
        // When split by an occluder, rounding would appear on the cut edges: disable it.
        let whole = pieces.len() == 1
            && self
                .occluders
                .iter()
                .all(|o| o[0] >= b[0] + b[2] || o[2] <= b[0] || o[1] >= b[1] + b[3] || o[3] <= b[1]);
        let l = &mut self.layers[layer];
        for p in &pieces {
            let (w, h) = (p[2] - p[0], p[3] - p[1]);
            l.grow(p[0], p[1], w, h);
            let r = if whole { fit(w, h) } else { 0.0 };
            l.rects.extend_from_slice(&[p[0], p[1], w, h, c.0[0], c.0[1], c.0[2], c.0[3], r]);
        }
        self.pieces = pieces;
    }

    /// Appends a glyph or image `(x, y, width, height)` with texture `uv` and left/right edge
    /// opacities, clipped and occluded.
    #[allow(clippy::too_many_arguments)]
    fn push_quad(&mut self, layer: usize, b: [f32; 4], uv: [f32; 4], rgb: [f32; 3], a: (f32, f32), kind: f32) {
        if b[2] <= 0.0 || b[3] <= 0.0 {
            return;
        }
        if !self.hidden_part([b[0], b[1], b[0] + b[2], b[1] + b[3]]) {
            let l = &mut self.layers[layer];
            l.grow(b[0], b[1], b[2], b[3]);
            l.glyphs.extend_from_slice(&[
                b[0], b[1], b[2], b[3], uv[0], uv[1], uv[2], uv[3], rgb[0], rgb[1], rgb[2], a.0, kind, a.1,
            ]);
            return;
        }
        let mut pieces = std::mem::take(&mut self.pieces);
        self.visible(b, &mut pieces);
        let l = &mut self.layers[layer];
        for p in &pieces {
            let cut =
                [(p[0] - b[0]) / b[2], (p[1] - b[1]) / b[3], (b[0] + b[2] - p[2]) / b[2], (b[1] + b[3] - p[3]) / b[3]];
            let (u0, u1) = trim(uv[0], uv[2], cut[0], cut[2]);
            let (v0, v1) = trim(uv[1], uv[3], cut[1], cut[3]);
            let (a0, a1) = trim(a.0, a.1, cut[0], cut[2]);
            let (w, h) = (p[2] - p[0], p[3] - p[1]);
            l.grow(p[0], p[1], w, h);
            l.glyphs.extend_from_slice(&[p[0], p[1], w, h, u0, v0, u1, v1, rgb[0], rgb[1], rgb[2], a0, kind, a1]);
        }
        self.pieces = pieces;
    }

    /// Records the current frame position so subsequent draws can be faded (`fade_since`).
    pub fn mark(&self) -> Mark {
        Mark {
            rects: std::array::from_fn(|i| self.layers[i].rects.len()),
            glyphs: std::array::from_fn(|i| self.layers[i].glyphs.len()),
            sprite_rects: self.sprite_rects.len(),
        }
    }

    /// Multiplies the opacity of everything drawn since `mark` across all layers (including
    /// sprites) by `alpha`, allowing a composite element to fade as a whole.
    pub fn fade_since(&mut self, mark: Mark, alpha: f32) {
        if alpha >= 1.0 {
            return;
        }
        let fade = |data: &mut [f32], stride: usize, alphas: &[usize]| {
            for item in data.chunks_exact_mut(stride) {
                for &a in alphas {
                    item[a] *= alpha;
                }
            }
        };
        for (i, l) in self.layers.iter_mut().enumerate() {
            fade(&mut l.rects[mark.rects[i]..], RECT_STRIDE, &[7]);
            fade(&mut l.glyphs[mark.glyphs[i]..], GLYPH_STRIDE, &[11, 13]);
        }
        fade(&mut self.sprite_rects[mark.sprite_rects..], RECT_STRIDE, &[7]);
    }

    /// Starts an animated sprite on `layer` within `rect` (pixels), advancing every `step_ms`
    /// from `sprite_epoch`, with current step `now`. Add steps via `sprite_step` and
    /// `sprite_rounded`.
    pub fn begin_sprite(&mut self, layer: usize, rect: [f32; 4], step_ms: u64, now: usize) {
        self.sprite_skip = self.hidden_part([rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]]);
        if self.sprite_skip {
            return;
        }
        let at = self.sprite_steps.len();
        self.sprites.push(Sprite { layer, rect, steps: at..at, step_ms, now });
    }

    /// Begins the next animation step of the most recently started sprite.
    pub fn sprite_step(&mut self) {
        if self.sprite_skip {
            return;
        }
        let at = self.sprite_rects.len();
        self.sprite_steps.push((at, at));
        if let Some(s) = self.sprites.last_mut() {
            s.steps.end = self.sprite_steps.len();
        }
    }

    /// Adds a rounded rectangle (like `rounded`) to the current step of the last sprite.
    #[allow(clippy::too_many_arguments)]
    pub fn sprite_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 || self.sprite_skip {
            return;
        }
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        self.sprite_rects.extend_from_slice(&[x, y, w, h, c.0[0], c.0[1], c.0[2], c.0[3], r]);
        if let Some(step) = self.sprite_steps.last_mut() {
            step.1 = self.sprite_rects.len();
        }
    }

    pub fn rect(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
            return;
        }
        self.push_rect(layer, [x, y, w, h], c, 0.0);
    }

    /// Antialiased rounded rectangle (radius in pixels).
    #[allow(clippy::too_many_arguments)]
    pub fn rounded(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
            return;
        }
        self.push_rect(layer, [x, y, w, h], c, radius);
    }

    /// Draws the image uploaded via `Renderer::set_image`, stretched to `w`×`h`.
    pub fn image(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.has_image = true;
        self.push_quad(layer, [x, y, w, h], [0.0, 0.0, 1.0, 1.0], [1.0, 1.0, 1.0], (alpha, alpha), 2.0);
    }

    /// Draws an atlas-backed RGBA entry (e.g. inline terminal image) stretched to `w`×`h`.
    pub fn glyph_stretched(&mut self, layer: usize, g: &GlyphEntry, x: f32, y: f32, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let kind = if g.color { 1.0 } else { 0.0 };
        self.push_quad(layer, [x, y, w, h], g.uv, [1.0, 1.0, 1.0], (1.0, 1.0), kind);
    }

    pub fn glyph(&mut self, layer: usize, g: &GlyphEntry, x: f32, baseline_y: f32, c: Color) {
        self.glyph_fade(layer, g, x, baseline_y, c, |_| 1.0);
    }

    /// Draws a glyph with horizontal opacity given by `fade(x)` in `[0, 1]`: evaluated at the
    /// left and right edges and interpolated by the GPU, allowing a letter to fade out smoothly
    /// (e.g. a clipped tab title).
    pub fn glyph_fade(
        &mut self,
        layer: usize,
        g: &GlyphEntry,
        x: f32,
        baseline_y: f32,
        c: Color,
        fade: impl Fn(f32) -> f32,
    ) {
        let gx = x + g.left;
        let gy = baseline_y - g.top;
        let kind = if g.color { 1.0 } else { 0.0 };
        let (a0, a1) = (c.0[3] * fade(gx), c.0[3] * fade(gx + g.w));
        if a0 <= 0.0 && a1 <= 0.0 {
            return;
        }
        self.push_quad(layer, [gx, gy, g.w, g.h], g.uv, [c.0[0], c.0[1], c.0[2]], (a0, a1), kind);
    }

    /// Draws a glyph clipped vertically to `band` `(top, bottom)` with vertical opacity given by
    /// `fade(y)` in `[0, 1]`: contiguous rows with equal opacity are merged into one quad, while
    /// varying regions are emitted as `step`-pixel strips sampled at their center. This cleanly
    /// clips scrolling text at its container edge and fades it out smoothly.
    #[allow(clippy::too_many_arguments)]
    pub fn glyph_band(
        &mut self,
        layer: usize,
        g: &GlyphEntry,
        x: f32,
        baseline_y: f32,
        c: Color,
        band: (f32, f32),
        step: f32,
        fade: impl Fn(f32) -> f32,
    ) {
        let gx = x + g.left;
        let gy = baseline_y - g.top;
        let (y0, y1) = (gy.max(band.0), (gy + g.h).min(band.1));
        if y1 <= y0 || c.0[3] <= 0.0 || g.h <= 0.0 {
            return;
        }
        let kind = if g.color { 1.0 } else { 0.0 };
        let dv = (g.uv[3] - g.uv[1]) / g.h;
        let mut push = |a: f32, b: f32, alpha: f32| {
            if alpha <= 0.0 {
                return;
            }
            let (v0, v1) = (g.uv[1] + (a - gy) * dv, g.uv[1] + (b - gy) * dv);
            let uv = [g.uv[0], v0, g.uv[2], v1];
            self.push_quad(layer, [gx, a, g.w, b - a], uv, [c.0[0], c.0[1], c.0[2]], (alpha, alpha), kind);
        };
        let step = step.max(1.0);
        // Current merged strip: start y and opacity.
        let mut run: Option<(f32, f32)> = None;
        let mut y = y0;
        while y < y1 {
            let next = (y + step).min(y1);
            let alpha = c.0[3] * fade((y + next) / 2.0).clamp(0.0, 1.0);
            match run {
                Some((_, a)) if (a - alpha).abs() < 1.0 / 512.0 => {},
                Some((from, a)) => {
                    push(from, y, a);
                    run = Some((y, alpha));
                },
                None => run = Some((y, alpha)),
            }
            y = next;
        }
        if let Some((from, a)) = run {
            push(from, y1, a);
        }
    }

    /// Draws a glyph rotated 90° clockwise for downward vertical text: `baseline_x` is the
    /// vertical baseline (glyph extends rightward) and `pen_y` is the character start.
    pub fn glyph_rotated(&mut self, layer: usize, g: &GlyphEntry, baseline_x: f32, pen_y: f32, c: Color) {
        let gx = baseline_x + g.top - g.h;
        let gy = pen_y + g.left;
        let kind = if g.color { 5.0 } else { 4.0 };
        if self.hidden_part([gx, gy, gx + g.h, gy + g.w]) {
            return;
        }
        let l = &mut self.layers[layer];
        l.grow(gx, gy, g.h, g.w);
        l.glyphs.extend_from_slice(&[
            gx, gy, g.h, g.w, g.uv[0], g.uv[1], g.uv[2], g.uv[3], c.0[0], c.0[1], c.0[2], c.0[3], kind, c.0[3],
        ]);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GlyphEntry {
    pub left: f32,
    pub top: f32,
    pub w: f32,
    pub h: f32,
    pub uv: [f32; 4],
    pub color: bool,
}

/// Hasher for the glyph cache. Keyed by `(char, style)` and queried once per cell per frame,
/// where `HashMap`'s default SipHash is several times slower than this Fx-style mix.
#[derive(Default)]
struct GlyphHasher(u64);

impl GlyphHasher {
    fn mix(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for GlyphHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.mix(b as u64);
        }
    }
    fn write_u8(&mut self, v: u8) {
        self.mix(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.mix(v as u64);
    }
}

/// Converts an RGB glyph pixel to grayscale coverage. CoreText produces identical channels;
/// FreeType may emit LCD subpixel weights where taking the max thickens strokes, so average them.
#[inline(always)]
fn coverage(px: &[u8]) -> u8 {
    if cfg!(any(windows, target_os = "linux")) {
        ((px[0] as u16 + px[1] as u16 + px[2] as u16) / 3) as u8
    } else {
        px[0].max(px[1]).max(px[2])
    }
}

/// A glyph (or icon) texture atlas: CPU-side pixels read directly by `soft` and uploaded as
/// needed by each backend (e.g. a Metal texture on macOS).
struct Atlas {
    px: Vec<u8>,
    size: i32,
    rgba: bool,
    x: i32,
    y: i32,
    row_h: i32,
    /// Regions `(x, y, width, height)` added since tracking started (`Some`, used by the macOS
    /// Metal texture). `None` until someone starts tracking (fresh atlas).
    dirty: Option<Vec<[usize; 4]>>,
}

impl Atlas {
    fn new(size: i32, rgba: bool) -> Atlas {
        let px = vec![0; (size * size) as usize * if rgba { 4 } else { 1 }];
        Atlas { px, size, rgba, x: 1, y: 1, row_h: 0, dirty: None }
    }

    fn bpp(&self) -> usize {
        if self.rgba {
            4
        } else {
            1
        }
    }

    /// Backing pixel bytes and side length, for CPU rendering.
    fn pixels(&self) -> (&[u8], usize) {
        (&self.px, self.size as usize)
    }

    /// Number of occupied rows from the top.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn used_rows(&self) -> usize {
        (self.y + self.row_h).min(self.size) as usize
    }

    /// Tightly packed pixel bytes for the sub-region `(x, y, w, h)`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn region(&self, x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
        let (bpp, stride) = (self.bpp(), self.size as usize * self.bpp());
        let mut out = Vec::with_capacity(w * h * bpp);
        for row in y..y + h {
            out.extend_from_slice(&self.px[row * stride + x * bpp..row * stride + (x + w) * bpp]);
        }
        out
    }

    fn insert(&mut self, w: i32, h: i32, data: &[u8]) -> Option<[f32; 4]> {
        if w + 2 > self.size || h + 2 > self.size {
            return None;
        }
        if self.x + w + 1 > self.size {
            self.x = 1;
            self.y += self.row_h + 1;
            self.row_h = 0;
        }
        if self.y + h + 1 > self.size {
            return None;
        }
        let (x, y) = (self.x, self.y);
        self.x += w + 1;
        self.row_h = self.row_h.max(h);
        let bpp = self.bpp();
        let row = w as usize * bpp;
        for (i, line) in data.chunks_exact(row).take(h as usize).enumerate() {
            let at = ((y as usize + i) * self.size as usize + x as usize) * bpp;
            self.px[at..at + row].copy_from_slice(line);
        }
        if let Some(d) = &mut self.dirty {
            d.push([x as usize, y as usize, w as usize, h as usize]);
        }
        let s = self.size as f32;
        Some([x as f32 / s, y as f32 / s, (x + w) as f32 / s, (y + h) as f32 / s])
    }

    /// Doubles the atlas size (up to `MAX_ATLAS`), or resets it if already at maximum size.
    fn grow_or_reset(&mut self) {
        *self = Atlas::new((self.size * 2).min(MAX_ATLAS), self.rgba);
    }
}

/// Rasterized glyphs, icons, and logos mapped into atlases (a coverage mask atlas for text and
/// an RGBA atlas for color emojis and logos). Accessed through the renderer (`Deref`).
pub struct Glyphs {
    mask: Atlas,
    color: Atlas,
    /// Direct lookup table for printable ASCII, avoiding a hash per cell.
    ascii: [Option<GlyphEntry>; 95],
    cache: HashMap<(char, u8), Option<GlyphEntry>, BuildHasherDefault<GlyphHasher>>,
    /// Ligatures already looked up, by their characters and style. `None` if the font lacks it.
    ligatures: HashMap<([char; 4], u8), Option<GlyphEntry>>,
    /// Images of the panes in the color atlas, with the last frame that showed each one.
    inline_images: HashMap<u64, (GlyphEntry, u32)>,
    /// Current frame and pixels of the images it shows (see `inline_image`).
    inline_frame: u32,
    inline_area: usize,
    atlas_reset: bool,
    /// Incremented whenever atlases are rebuilt, invalidating frames built against older UVs.
    epoch: u64,
}

impl Glyphs {
    fn new() -> Glyphs {
        Glyphs {
            mask: Atlas::new(1024, false),
            color: Atlas::new(256, true),
            ascii: [None; 95],
            cache: HashMap::default(),
            ligatures: HashMap::new(),
            inline_images: HashMap::new(),
            inline_frame: 0,
            inline_area: 0,
            atlas_reset: false,
            epoch: 1,
        }
    }

    /// Clears the glyph cache (on font, size, or scale change).
    pub fn clear_glyphs(&mut self) {
        self.ascii.fill(None);
        self.cache.clear();
        self.ligatures.clear();
        self.inline_images.clear();
        self.epoch += 1;
        // Fresh atlases at initial size (on macOS, backed by new textures so in-flight frames
        // keep reading the previous ones).
        self.mask = Atlas::new(1024, false);
        self.color = Atlas::new(256, true);
    }

    /// Returns `true` if an atlas had to be rebuilt during the last frame (requires a redraw).
    pub fn take_atlas_reset(&mut self) -> bool {
        self.inline_frame = self.inline_frame.wrapping_add(1);
        self.inline_area = 0;
        std::mem::take(&mut self.atlas_reset)
    }

    pub fn glyph(&mut self, fonts: &mut Fonts, c: char, style: u8) -> Option<GlyphEntry> {
        let ascii = style == crate::font::REGULAR && (' '..='~').contains(&c);
        if ascii {
            if let Some(e) = self.ascii[c as usize - 32] {
                return Some(e);
            }
        }
        if let Some(e) = self.cache.get(&(c, style)) {
            return *e;
        }
        let g = fonts.rasterize(c, style);
        if g.width <= 0 || g.height <= 0 {
            self.cache.insert((c, style), None);
            return None;
        }
        let (data, color) = match g.buffer {
            BitmapBuffer::Rgb(buf) => {
                let mut out = Vec::with_capacity((g.width * g.height) as usize);
                for px in buf.as_chunks::<3>().0 {
                    out.push(coverage(px));
                }
                (out, false)
            },
            BitmapBuffer::Rgba(buf) => (buf, true),
        };
        let uv = self.upload(color, g.width, g.height, &data)?;
        let entry =
            GlyphEntry { left: g.left as f32, top: g.top as f32, w: g.width as f32, h: g.height as f32, uv, color };
        if ascii {
            self.ascii[c as usize - 32] = Some(entry);
        } else {
            self.cache.insert((c, style), Some(entry));
        }
        Some(entry)
    }

    /// Looks up or rasterizes a programming font ligature sequence (e.g. `"->"`, `"==="`).
    /// At most four characters.
    pub fn ligature(&mut self, fonts: &Fonts, seq: &[char], style: u8) -> Option<GlyphEntry> {
        let mut key = (['\0'; 4], style);
        for (slot, c) in key.0.iter_mut().zip(seq) {
            *slot = *c;
        }
        if let Some(cached) = self.ligatures.get(&key) {
            return *cached;
        }
        let Some(g) = fonts.rasterize_ligature(&seq.iter().collect::<String>(), style) else {
            self.ligatures.insert(key, None);
            return None;
        };
        if g.width <= 0 || g.height <= 0 {
            self.ligatures.insert(key, None);
            return None;
        }
        let (data, color) = match g.buffer {
            BitmapBuffer::Rgb(buf) => {
                let mut out = Vec::with_capacity((g.width * g.height) as usize);
                for px in buf.as_chunks::<3>().0 {
                    out.push(coverage(px));
                }
                (out, false)
            },
            BitmapBuffer::Rgba(buf) => (buf, true),
        };
        let uv = self.upload(color, g.width, g.height, &data)?;
        let entry =
            GlyphEntry { left: g.left as f32, top: g.top as f32, w: g.width as f32, h: g.height as f32, uv, color };
        self.ligatures.insert(key, Some(entry));
        Some(entry)
    }

    /// Image of a pane (see `images`), identified by `id`. `None` if too many are visible at once:
    /// if they did not fit together in the atlas, it would be rebuilt on every frame.
    pub fn inline_image(&mut self, id: u64, px: &crate::images::Pixels) -> Option<GlyphEntry> {
        const MAX_AREA: usize = MAX_ATLAS as usize * MAX_ATLAS as usize / 2;
        let known = self.inline_images.get(&id).copied();
        if let Some((entry, frame)) = known {
            if frame == self.inline_frame {
                return Some(entry);
            }
        }
        let area = px.width as usize * px.height as usize;
        if self.inline_area + area > MAX_AREA {
            return None;
        }
        let entry = match known {
            Some((entry, _)) => entry,
            None => {
                let uv = self.upload(true, px.width as i32, px.height as i32, &px.rgba)?;
                GlyphEntry { left: 0.0, top: 0.0, w: px.width as f32, h: px.height as f32, uv, color: true }
            },
        };
        self.inline_area += area;
        self.inline_images.insert(id, (entry, self.inline_frame));
        Some(entry)
    }

    /// Square icon of `size` px. Drawn with `Frame::glyph` using the top edge as the baseline.
    pub fn icon(&mut self, icon: Icon, size: u32) -> Option<GlyphEntry> {
        let key = (icon.cache_key(size), ICON_STYLE);
        if let Some(e) = self.cache.get(&key) {
            return *e;
        }
        let data = crate::icons::rasterize(icon, size);
        let uv = self.upload(false, size as i32, size as i32, &data)?;
        let s = size as f32;
        let entry = GlyphEntry { left: 0.0, top: 0.0, w: s, h: s, uv, color: false };
        self.cache.insert(key, Some(entry));
        Some(entry)
    }

    /// Square progress ring of `size` px (< 256) showing `percent` in `0..=100` (see
    /// `icons::ring`). Drawn like icons; stroke width scales with size.
    pub fn ring(&mut self, size: u32, percent: u8) -> Option<GlyphEntry> {
        let percent = percent.min(100);
        // Below UTF-16 surrogates: 255 * 128 + 100 < 0xD800.
        let c = char::from_u32(size * 128 + u32::from(percent)).filter(|_| size > 0 && size < 256)?;
        let key = (c, RING_STYLE);
        if let Some(e) = self.cache.get(&key) {
            return *e;
        }
        let data = crate::icons::ring(size, (size as f32 * 0.2).max(1.5), percent);
        let uv = self.upload(false, size as i32, size as i32, &data)?;
        let s = size as f32;
        let entry = GlyphEntry { left: 0.0, top: 0.0, w: s, h: s, uv, color: false };
        self.cache.insert(key, Some(entry));
        Some(entry)
    }

    /// Agent logo of `size` px: returns `(tintable_ink, intrinsic_color)` layers (either may be
    /// `None`). Drawn stacked like icons, using the top edge as the baseline.
    pub fn logo(&mut self, agent: Agent, size: u32) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let c = agent.cache_key(size);
        self.logo_art([(c, LOGO_INK_STYLE), (c, LOGO_COLOR_STYLE)], crate::logos::of(agent), size)
    }

    /// Project technology logo (prompt chip), same layout as `logo`.
    pub fn tech_logo(&mut self, tech: crate::techs::Tech, size: u32) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let c = tech.cache_key(size);
        self.logo_art([(c, TECH_INK_STYLE), (c, TECH_COLOR_STYLE)], tech.logo(), size)
    }

    /// File icon or folder badge, preserving the light/dark theme variant.
    pub fn file_logo(
        &mut self,
        symbol: crate::fileicons::Symbol,
        dark: bool,
        size: u32,
    ) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        use crate::fileicons::Symbol;
        match symbol {
            Symbol::Agent(agent) => self.logo(agent, size),
            Symbol::Catalog(id) => {
                let (c, art) = crate::fileicons::artwork(id, dark, size);
                self.logo_art([(c, FILE_INK_STYLE), (c, FILE_COLOR_STYLE)], art, size)
            },
        }
    }

    /// Model provider logo (stats page), same layout as `logo`.
    pub fn family_logo(
        &mut self,
        family: crate::stats::summary::Family,
        size: u32,
    ) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let Some(logo) = crate::logos::of_family(family) else { return (None, None) };
        let c = family.cache_key(size);
        self.logo_art([(c, PROVIDER_INK_STYLE), (c, PROVIDER_COLOR_STYLE)], logo, size)
    }

    fn logo_art(
        &mut self,
        keys: [(char, u8); 2],
        logo: &crate::logos::Logo,
        size: u32,
    ) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let cached = keys.map(|k| self.cache.get(&k).copied());
        if let [Some(ink), Some(own)] = cached {
            return (ink, own);
        }
        let art = crate::logos::rasterize(logo, size);
        let s = size as f32;
        let mut out = [None; 2];
        for (i, data) in [art.ink, art.color].into_iter().enumerate() {
            if let Some(e) = cached[i] {
                out[i] = e;
                continue;
            }
            let color = i == 1;
            let uv = data.and_then(|d| self.upload(color, size as i32, size as i32, &d));
            out[i] = uv.map(|uv| GlyphEntry { left: 0.0, top: 0.0, w: s, h: s, uv, color });
            self.cache.insert(keys[i], out[i]);
        }
        (out[0], out[1])
    }

    /// Uploads a bitmap to the appropriate atlas; grows (or resets) and retries if full.
    fn upload(&mut self, color: bool, w: i32, h: i32, data: &[u8]) -> Option<[f32; 4]> {
        let atlas = if color { &mut self.color } else { &mut self.mask };
        match atlas.insert(w, h, data) {
            Some(uv) => Some(uv),
            None => {
                atlas.grow_or_reset();
                self.epoch += 1;
                self.ascii.fill(None);
                self.cache.retain(|_, e| e.map(|e| e.color != color).unwrap_or(true));
                if color {
                    self.inline_images.clear();
                } else {
                    self.ligatures.clear();
                }
                self.atlas_reset = true;
                atlas.insert(w, h, data)
            },
        }
    }
}

impl Frame {
    /// Yields sprite rectangles (formatted like `Layer::rects`) on `layer` selected by `sprites`.
    fn sprite_rects_in(&self, layer: usize, sprites: Sprites) -> impl Iterator<Item = &[f32]> {
        let steps = self.sprites.iter().enumerate().filter(move |(_, s)| s.layer == layer).filter_map(move |(k, s)| {
            let step = match sprites {
                Sprites::Now => s.now,
                Sprites::One(j, step) if j == k => step,
                _ => return None,
            };
            self.sprite_steps[s.steps.clone()].get(step).copied()
        });
        steps.flat_map(|(a, b)| self.sprite_rects[a..b].as_chunks::<RECT_STRIDE>().0.iter().map(|r| r.as_slice()))
    }
}

/// Which sprite animation steps to render in a pass.
#[derive(Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Sprites {
    None,
    /// All sprites at their current step (for captures).
    Now,
    /// Only step `.1` of sprite `.0`.
    One(usize, usize),
}

#[cfg(test)]
mod clip_tests {
    use super::*;

    #[test]
    fn clip_trims_rects_and_glyph_textures() {
        let mut f = Frame::new();
        let c = Color([1.0, 1.0, 1.0, 1.0]);
        f.set_clip(Some([10.0, 0.0, 10.0, 100.0]));
        f.rect(L_TERM, 0.0, 0.0, 15.0, 5.0, c);
        f.rect(L_TERM, 30.0, 0.0, 5.0, 5.0, c);
        assert_eq!(&f.layers[L_TERM].rects[..4], &[10.0, 0.0, 5.0, 5.0]);
        assert_eq!(f.layers[L_TERM].rects.len(), RECT_STRIDE);
        // An 8 px glyph starting at 16: keeps its left half and left half of its UVs.
        let g = GlyphEntry { left: 0.0, top: 0.0, w: 8.0, h: 8.0, uv: [0.0, 0.0, 0.5, 0.5], color: false };
        f.glyph(L_TERM, &g, 16.0, 0.0, c);
        let q = &f.layers[L_TERM].glyphs;
        assert_eq!(&q[..8], &[16.0, 0.0, 4.0, 8.0, 0.0, 0.0, 0.25, 0.5]);
        f.set_clip(None);
        f.rect(L_TERM, 30.0, 0.0, 5.0, 5.0, c);
        assert_eq!(f.layers[L_TERM].rects.len(), 2 * RECT_STRIDE);

        // `intersect_clip` narrows the active clip and returns the previous one for restoration.
        f.set_clip(Some([10.0, 10.0, 40.0, 40.0]));
        let prev = f.intersect_clip([20.0, 0.0, 50.0, 30.0]);
        assert_eq!(prev, Some([10.0, 10.0, 40.0, 40.0]));
        assert_eq!(f.clip(), Some([20.0, 10.0, 30.0, 20.0]));
        f.set_clip(prev);
        assert_eq!(f.clip(), Some([10.0, 10.0, 40.0, 40.0]));
    }

    #[test]
    fn occluders_cut_a_hole() {
        let mut f = Frame::new();
        let c = Color([1.0, 1.0, 1.0, 1.0]);
        f.set_occluders(&[[10.0, 10.0, 10.0, 10.0]]);
        // A 30×30 rectangle with a center hole splits into top, bottom, left, and right strips.
        f.rect(L_UI, 0.0, 0.0, 30.0, 30.0, c);
        let r = &f.layers[L_UI].rects;
        assert_eq!(r.len(), 4 * RECT_STRIDE);
        let area: f32 = r.as_chunks::<RECT_STRIDE>().0.iter().map(|q| q[2] * q[3]).sum();
        assert_eq!(area, 900.0 - 100.0);
        // Fully occluded: nothing emitted.
        f.rect(L_TERM, 12.0, 12.0, 4.0, 4.0, c);
        assert!(f.layers[L_TERM].rects.is_empty());
        // A glyph peeking out to the right of the hole: keeps only that slice and its UVs.
        let g = GlyphEntry { left: 0.0, top: 0.0, w: 10.0, h: 10.0, uv: [0.0, 0.0, 1.0, 1.0], color: false };
        f.glyph(L_TERM, &g, 15.0, 10.0, c);
        let q = &f.layers[L_TERM].glyphs;
        assert_eq!(&q[..8], &[20.0, 10.0, 5.0, 10.0, 0.5, 0.0, 1.0, 1.0]);
        // Sprites intersecting an occluder are skipped entirely.
        f.begin_sprite(L_UI, [5.0, 5.0, 10.0, 10.0], 100, 0);
        f.sprite_step();
        f.sprite_rounded(5.0, 5.0, 10.0, 10.0, 0.0, c);
        assert!(f.sprites.is_empty() && f.sprite_rects.is_empty());
    }
}
