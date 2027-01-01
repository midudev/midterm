//! Lo que se pinta: un `Frame` con rectángulos y glifos instanciados, en capas, y la caché de
//! glifos (`Glyphs`) con sus atlas. Cada sistema lo enseña a su manera (`Renderer`): macOS con
//! Metal y Core Animation (`macos.rs`), Linux con Vulkan y Windows con Direct3D 12.
//! El pintado por CPU (`soft`) es el mismo en los tres.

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

const RECT_STRIDE: usize = 9; // x y w h r g b a radio
const GLYPH_STRIDE: usize = 14; // x y w h u0 v0 u1 v1 r g b a kind a_derecha
const MAX_ATLAS: i32 = 4096;
/// Estilo reservado en la caché de glifos para los iconos (los de texto usan 0–3).
const ICON_STYLE: u8 = 0xFF;
/// Estilos de los logos de los agentes: la parte que se tiñe y la que tiene color propio.
const LOGO_INK_STYLE: u8 = 0xFE;
const LOGO_COLOR_STYLE: u8 = 0xFD;
/// Lo mismo para los logos de las tecnologías del chip del prompt (`techs`).
const TECH_INK_STYLE: u8 = 0xFB;
const TECH_COLOR_STYLE: u8 = 0xFA;
/// Lo mismo para los logos de las empresas de modelos (estadísticas).
const PROVIDER_INK_STYLE: u8 = 0xF9;
const PROVIDER_COLOR_STYLE: u8 = 0xF8;
/// Iconos del explorador (archivos e insignias de carpeta).
const FILE_INK_STYLE: u8 = 0xF7;
const FILE_COLOR_STYLE: u8 = 0xF6;
/// Estilo de los anillos de progreso: la clave lleva el tamaño y el porcentaje.
const RING_STYLE: u8 = 0xFC;

pub struct Layer {
    rects: Vec<f32>,
    glyphs: Vec<f32>,
    /// Caja mínima (x0, y0, x1, y1) de todo lo añadido a esta capa, para saltar capas enteras en `region_key`.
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

/// Una lista de capas que se dibujan en orden: en cada capa, primero rectángulos y luego texto.
pub struct Frame {
    pub layers: [Layer; LAYERS],
    /// Celda (x, y, ancho, alto en píxeles) del cursor que hay en `L_CURSOR`.
    pub cursor_cell: Option<[f32; 4]>,
    /// Desde cuándo cuenta el ciclo de parpadeo del cursor, si ya lo lleva Core Animation (ver
    /// `crate::blink`). Con `None` el cursor va fijo en el frame.
    pub blink: Option<Instant>,
    /// Desde cuándo cuentan los pasos de los dibujos animados (`Frame::begin_sprite`).
    pub sprite_epoch: Option<Instant>,
    sprites: Vec<Sprite>,
    /// Lleva una imagen (`Frame::image`): se pinta con Metal.
    has_image: bool,
    /// Inicio y fin, en `sprite_rects`, de los rectángulos de cada paso.
    sprite_steps: Vec<(usize, usize)>,
    sprite_rects: Vec<f32>,
    /// Zona (x0, y0, x1, y1) fuera de la cual no se dibuja nada de lo que se añada (`set_clip`).
    clip: Option<[f32; 4]>,
    /// Cajas (x0, y0, x1, y1) que tapan lo que se añada (`set_occluders`).
    occluders: Vec<[f32; 4]>,
    /// Trozos visibles de lo que se está añadiendo (para no pedir memoria en cada uno).
    pieces: Vec<[f32; 4]>,
    /// El último dibujo animado no cabía entero en `clip` o lo tapaba algo: sus pasos no se añaden.
    sprite_skip: bool,
}

/// Lo que queda de `[a, b]` tras quitar las fracciones `cut0` (por el lado de a) y `cut1`.
#[inline(always)]
fn trim(a: f32, b: f32, cut0: f32, cut1: f32) -> (f32, f32) {
    let d = b - a;
    (a + cut0 * d, b - cut1 * d)
}

/// Algo que se anima solo (los indicadores de actividad): sus pasos se pintan una vez, en una
/// tira, y Core Animation los va pasando sin frames nuevos.
struct Sprite {
    layer: usize,
    /// Zona que ocupa la capa de Core Animation.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    rect: [f32; 4],
    /// Sus pasos en `Frame::sprite_steps`.
    steps: std::ops::Range<usize>,
    step_ms: u64,
    /// El paso que toca ahora (el que se pinta en las capturas).
    now: usize,
}

/// Hasta dónde va dibujado un frame (`Frame::mark`).
#[derive(Clone, Copy)]
pub struct Mark {
    rects: [usize; LAYERS],
    glyphs: [usize; LAYERS],
    sprite_rects: usize,
}

/// Texto del terminal.
pub const L_TERM: usize = 0;
/// Subrayados, cursor sin foco, separadores de bloques.
pub const L_DECOR: usize = 1;
/// El cursor del panel con el foco, que puede parpadear sin frames (ver `Frame::blink`).
pub const L_CURSOR: usize = 2;
/// Elementos flotantes dentro de un panel (detalle del bloque, IME).
pub const L_PANE_UI: usize = 3;
/// Pestañas, divisores y buscador.
pub const L_UI: usize = 4;
/// Paleta y avisos.
pub const L_TOP: usize = 5;
/// La insignia de estado de los avisos, sobre su logo (en `L_TOP`, el logo la taparía).
pub const L_TOP_BADGE: usize = 6;
/// Cuántas capas hay.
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

    /// A partir de ahora, nada de lo que se añada sale de `rect` (x, y, ancho, alto, en
    /// píxeles); `None` lo quita. Se recorta aquí, al añadir, así que no cuesta nada en la GPU
    /// ni al pintar por CPU: los rectángulos y los glifos se acortan (con su textura) y lo que
    /// queda fuera no se añade. Los glifos girados y los dibujos animados que no caben enteros
    /// no se dibujan.
    pub fn set_clip(&mut self, rect: Option<[f32; 4]>) {
        self.clip = rect.map(|[x, y, w, h]| [x, y, x + w, y + h]);
    }

    /// Recorte activo (`set_clip`), en `(x, y, ancho, alto)`.
    pub fn clip(&self) -> Option<[f32; 4]> {
        self.clip.map(|[x0, y0, x1, y1]| [x0, y0, x1 - x0, y1 - y0])
    }

    /// Recorta a la intersección de `rect` con el recorte ya activo y devuelve el anterior.
    pub fn intersect_clip(&mut self, rect: [f32; 4]) -> Option<[f32; 4]> {
        let prev = self.clip();
        let next = [rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]];
        self.clip = Some(match self.clip {
            Some(c) => [c[0].max(next[0]), c[1].max(next[1]), c[2].min(next[2]), c[3].min(next[3])],
            None => next,
        });
        prev
    }

    /// A partir de ahora, lo que se añada no se dibuja debajo de estas cajas (x, y, ancho, alto,
    /// en píxeles): es lo que tapa un panel flotante. Como `set_clip`, se resuelve al añadir:
    /// cada rectángulo o glifo se parte en los trozos que quedan a la vista (con su textura),
    /// en todas las capas, así el orden de las capas no importa. Los glifos girados y los
    /// dibujos animados que toquen una caja no se dibujan, y los rectángulos redondeados que se
    /// parten pierden el redondeo.
    pub fn set_occluders(&mut self, rects: &[[f32; 4]]) {
        self.occluders.clear();
        self.occluders.extend(rects.iter().map(|&[x, y, w, h]| [x, y, x + w, y + h]));
    }

    /// Algo de la caja (x0, y0, x1, y1) queda fuera de `clip` o debajo de una de `occluders`.
    fn hidden_part(&self, b: [f32; 4]) -> bool {
        let out = self.clip.is_some_and(|c| b[0] < c[0] || b[1] < c[1] || b[2] > c[2] || b[3] > c[3]);
        out || self.occluders.iter().any(|o| o[0] < b[2] && o[2] > b[0] && o[1] < b[3] && o[3] > b[1])
    }

    /// Los trozos de la caja `b` (x, y, ancho, alto) que se ven: dentro de `clip` y fuera de
    /// los `occluders` (como mucho cuatro más por cada uno que la toque), en (x0, y0, x1, y1).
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

    /// Añade un rectángulo (x, y, ancho, alto), recortado y sin lo tapado.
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
        // Partido por algo que lo tapa, el redondeo quedaría en los cortes: sin él.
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

    /// Añade un glifo o una imagen (x, y, ancho, alto) con su textura `uv` y la opacidad en
    /// sus bordes izquierdo y derecho, recortado y sin lo tapado.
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

    /// Hasta dónde va dibujado el frame, para atenuar luego lo que venga (`fade_since`).
    pub fn mark(&self) -> Mark {
        Mark {
            rects: std::array::from_fn(|i| self.layers[i].rects.len()),
            glyphs: std::array::from_fn(|i| self.layers[i].glyphs.len()),
            sprite_rects: self.sprite_rects.len(),
        }
    }

    /// Multiplica por `alpha` la opacidad de todo lo dibujado desde `mark`, en todas las capas
    /// (dibujos animados incluidos): para fundir de una vez algo hecho de muchas piezas.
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

    /// Empieza un dibujo animado de la capa `layer` en `rect` (píxeles), con un paso cada
    /// `step_ms` contados desde `sprite_epoch`; `now` es el que toca ahora. Sus pasos se añaden
    /// con `sprite_step` y `sprite_rounded`.
    pub fn begin_sprite(&mut self, layer: usize, rect: [f32; 4], step_ms: u64, now: usize) {
        self.sprite_skip = self.hidden_part([rect[0], rect[1], rect[0] + rect[2], rect[1] + rect[3]]);
        if self.sprite_skip {
            return;
        }
        let at = self.sprite_steps.len();
        self.sprites.push(Sprite { layer, rect, steps: at..at, step_ms, now });
    }

    /// Empieza el paso siguiente del último dibujo animado.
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

    /// Rectángulo redondeado (como `rounded`) en el paso actual del último dibujo animado.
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

    /// Rectángulo con esquinas redondeadas (radio en píxeles), con antialiasing.
    #[allow(clippy::too_many_arguments)]
    pub fn rounded(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
            return;
        }
        self.push_rect(layer, [x, y, w, h], c, radius);
    }

    /// La imagen subida con `Renderer::set_image`, estirada a `w`×`h`.
    pub fn image(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.has_image = true;
        self.push_quad(layer, [x, y, w, h], [0.0, 0.0, 1.0, 1.0], [1.0, 1.0, 1.0], (alpha, alpha), 2.0);
    }

    pub fn glyph(&mut self, layer: usize, g: &GlyphEntry, x: f32, baseline_y: f32, c: Color) {
        self.glyph_fade(layer, g, x, baseline_y, c, |_| 1.0);
    }

    /// Glifo con la opacidad que da `fade` para cada x de la pantalla (0 a 1): se calcula en sus
    /// bordes izquierdo y derecho y la GPU la reparte entre ellos, así una letra puede quedar
    /// medio desvanecida (el título de una pestaña que no cabe).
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

    /// Glifo recortado a las filas `band` (de arriba abajo) de la pantalla y con la opacidad que
    /// da `fade` para cada y (0 a 1): las filas seguidas con la misma opacidad van en un trozo
    /// y el resto, en tiras de `step` píxeles con la de su centro. Así un texto que se desplaza
    /// se corta limpio en el borde de su caja y se desvanece al acercarse a él.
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
        // El trozo que se va juntando: desde dónde y con qué opacidad.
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

    /// Glifo girado 90° a la derecha, para texto que baja: `baseline_x` es la línea base
    /// (vertical; el glifo crece hacia la derecha) y `pen_y`, donde empieza el carácter.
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

/// Hash de la caché de glifos. La clave es un carácter y un estilo y se consulta una vez por
/// celda y frame: el SipHash de `HashMap` cuesta ahí varias veces más que esta mezcla (la de Fx).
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

/// Cobertura de un píxel de un glifo en RGB. CoreText da los tres canales iguales; FreeType
/// puede darlos por subpíxel (pantallas LCD), y entonces el mayor engorda el trazo: la media.
#[inline(always)]
fn coverage(px: &[u8]) -> u8 {
    if cfg!(any(windows, target_os = "linux")) {
        ((px[0] as u16 + px[1] as u16 + px[2] as u16) / 3) as u8
    } else {
        px[0].max(px[1]).max(px[2])
    }
}

/// Un atlas de glifos (o de iconos): los bytes en la CPU, que lee `soft` y de los que cada
/// sistema saca lo que necesite (en macOS, una textura de Metal).
struct Atlas {
    px: Vec<u8>,
    size: i32,
    rgba: bool,
    x: i32,
    y: i32,
    row_h: i32,
    /// Zonas (x, y, ancho, alto) añadidas desde que alguien empezó a seguirlas (`Some`): la
    /// textura de Metal de macOS. `None` mientras nadie las sigue (un atlas recién hecho).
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

    /// Los bytes y el lado, para pintar por CPU.
    fn pixels(&self) -> (&[u8], usize) {
        (&self.px, self.size as usize)
    }

    /// Filas con algo, desde arriba.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn used_rows(&self) -> usize {
        (self.y + self.row_h).min(self.size) as usize
    }

    /// Los bytes de la zona `x, y, w, h`, fila tras fila.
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

    /// Duplica el tamaño (hasta MAX_ATLAS) o, si ya es máximo, vacía el atlas.
    fn grow_or_reset(&mut self) {
        *self = Atlas::new((self.size * 2).min(MAX_ATLAS), self.rgba);
    }
}

/// Los glifos, iconos y logos ya rasterizados: dónde están en los atlas (uno de cobertura, para
/// el texto, y otro de color, para los emojis y los logos). Se le piden al renderer, que los
/// lleva (`Deref`).
pub struct Glyphs {
    mask: Atlas,
    color: Atlas,
    /// Acceso directo al alfabeto más frecuente, sin calcular un hash por celda.
    ascii: [Option<GlyphEntry>; 95],
    cache: HashMap<(char, u8), Option<GlyphEntry>, BuildHasherDefault<GlyphHasher>>,
    atlas_reset: bool,
    /// Cambia cada vez que los atlas de glifos se rehacen: lo pintado con los de antes no vale.
    epoch: u64,
}

impl Glyphs {
    fn new() -> Glyphs {
        Glyphs {
            mask: Atlas::new(1024, false),
            color: Atlas::new(256, true),
            ascii: [None; 95],
            cache: HashMap::default(),
            atlas_reset: false,
            epoch: 1,
        }
    }

    /// Vacía la caché de glifos (cambio de fuente, tamaño o escala).
    pub fn clear_glyphs(&mut self) {
        self.ascii.fill(None);
        self.cache.clear();
        self.epoch += 1;
        // Atlas nuevos y de tamaño inicial (en macOS, con texturas nuevas: los frames en vuelo
        // siguen leyendo las de antes).
        self.mask = Atlas::new(1024, false);
        self.color = Atlas::new(256, true);
    }

    /// Devuelve true si durante el último frame hubo que rehacer el atlas (hay que repintar).
    pub fn take_atlas_reset(&mut self) -> bool {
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

    /// Icono de `size` px de lado. Se dibuja con `Frame::glyph` pasando como línea base
    /// la parte superior del icono.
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

    /// Anillo de progreso de `size` px de lado (menos de 256) con el arco de `percent`, de 0 a
    /// 100 (ver `icons::ring`). Se dibuja como los iconos; el trazo crece con el tamaño.
    pub fn ring(&mut self, size: u32, percent: u8) -> Option<GlyphEntry> {
        let percent = percent.min(100);
        // Por debajo de los sustitutos de UTF-16: 255 × 128 + 100 < 0xD800.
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

    /// Logo de un agente de `size` px de lado: la parte que se tiñe con el color del título y la
    /// que tiene color propio (puede faltar cualquiera de las dos). Se dibujan una encima de
    /// otra, como los iconos, con la parte superior como línea base.
    pub fn logo(&mut self, agent: Agent, size: u32) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let c = agent.cache_key(size);
        self.logo_art([(c, LOGO_INK_STYLE), (c, LOGO_COLOR_STYLE)], crate::logos::of(agent), size)
    }

    /// Logo de una tecnología del proyecto (el chip del prompt), como `logo`.
    pub fn tech_logo(&mut self, tech: crate::techs::Tech, size: u32) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let c = tech.cache_key(size);
        self.logo_art([(c, TECH_INK_STYLE), (c, TECH_COLOR_STYLE)], tech.logo(), size)
    }

    /// Icono de un fichero o insignia de una carpeta. Se conserva la variante de cada tema.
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

    /// Logo de la empresa/proveedor de un modelo (página de estadísticas), como `logo`.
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

    /// Sube un bitmap al atlas que toque; si no cabe, lo agranda (o lo vacía) y reintenta.
    fn upload(&mut self, color: bool, w: i32, h: i32, data: &[u8]) -> Option<[f32; 4]> {
        let atlas = if color { &mut self.color } else { &mut self.mask };
        match atlas.insert(w, h, data) {
            Some(uv) => Some(uv),
            None => {
                atlas.grow_or_reset();
                self.epoch += 1;
                self.ascii.fill(None);
                self.cache.retain(|_, e| e.map(|e| e.color != color).unwrap_or(true));
                self.atlas_reset = true;
                atlas.insert(w, h, data)
            },
        }
    }
}

impl Frame {
    /// Los rectángulos (como los de `Layer::rects`) de los dibujos animados de la capa `layer`
    /// que dice `sprites`.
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

/// Qué pasos de los dibujos animados se pintan en una pasada.
#[derive(Clone, Copy)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum Sprites {
    None,
    /// Todos, en el paso que toca (capturas).
    Now,
    /// Solo el paso `.1` del dibujo `.0`.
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
        // Un glifo de 8 px que empieza en 16: se queda la mitad izquierda, con media textura.
        let g = GlyphEntry { left: 0.0, top: 0.0, w: 8.0, h: 8.0, uv: [0.0, 0.0, 0.5, 0.5], color: false };
        f.glyph(L_TERM, &g, 16.0, 0.0, c);
        let q = &f.layers[L_TERM].glyphs;
        assert_eq!(&q[..8], &[16.0, 0.0, 4.0, 8.0, 0.0, 0.0, 0.25, 0.5]);
        f.set_clip(None);
        f.rect(L_TERM, 30.0, 0.0, 5.0, 5.0, c);
        assert_eq!(f.layers[L_TERM].rects.len(), 2 * RECT_STRIDE);

        // `intersect_clip` estrecha el recorte activo y devuelve el anterior para restaurarlo.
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
        // Un rectángulo de 30×30 con el agujero en medio: arriba, abajo, izquierda y derecha.
        f.rect(L_UI, 0.0, 0.0, 30.0, 30.0, c);
        let r = &f.layers[L_UI].rects;
        assert_eq!(r.len(), 4 * RECT_STRIDE);
        let area: f32 = r.as_chunks::<RECT_STRIDE>().0.iter().map(|q| q[2] * q[3]).sum();
        assert_eq!(area, 900.0 - 100.0);
        // Del todo debajo: nada.
        f.rect(L_TERM, 12.0, 12.0, 4.0, 4.0, c);
        assert!(f.layers[L_TERM].rects.is_empty());
        // Un glifo que asoma por la derecha del agujero: solo esa parte, con su textura.
        let g = GlyphEntry { left: 0.0, top: 0.0, w: 10.0, h: 10.0, uv: [0.0, 0.0, 1.0, 1.0], color: false };
        f.glyph(L_TERM, &g, 15.0, 10.0, c);
        let q = &f.layers[L_TERM].glyphs;
        assert_eq!(&q[..8], &[20.0, 10.0, 5.0, 10.0, 0.5, 0.0, 1.0, 1.0]);
        // Los dibujos animados que toca se saltan enteros.
        f.begin_sprite(L_UI, [5.0, 5.0, 10.0, 10.0], 100, 0);
        f.sprite_step();
        f.sprite_rounded(5.0, 5.0, 10.0, 10.0, 0.0, c);
        assert!(f.sprites.is_empty() && f.sprite_rects.is_empty());
    }
}
