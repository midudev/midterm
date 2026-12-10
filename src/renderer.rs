//! Renderizado con Metal: rectángulos y glifos instanciados, en capas, sobre un `CAMetalLayer`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::time::{Duration, Instant};

use crossfont::BitmapBuffer;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSColor, NSView, NSViewLayerContentsPlacement};
use objc2_foundation::{NSSize as CGSize, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction,
    MTLPixelFormat, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLStorageMode, MTLStoreAction,
    MTLTexture, MTLTextureUsage,
};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSValue};
use objc2_quartz_core::{
    CACurrentMediaTime, CAKeyframeAnimation, CALayer, CAMediaTiming,
    CAMediaTimingFunction, CAMetalDrawable, CAMetalLayer, CATransaction,
};
use winit::window::Window;

use crate::agents::Agent;
use crate::config::Color;
use crate::font::Fonts;
use crate::icons::Icon;

mod soft;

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
/// Estilo de los anillos de progreso: la clave lleva el tamaño y el porcentaje.
const RING_STYLE: u8 = 0xFC;
/// Frames que pueden estar en vuelo a la vez (los mismos que drawables tiene la capa).
const SLOTS: usize = 3;
/// Tras un frame sincronizado con el cambio de tamaño, los que lo siguen durante este tiempo
/// también lo van (ver `Renderer::submit`).
const SYNC_TAIL: Duration = Duration::from_millis(250);
/// Sin frames durante este tiempo, la capa suelta los drawables que no se ven (`Renderer::trim`).
const IDLE_TRIM: Duration = Duration::from_secs(5);
/// Tras un frame de Metal, los que llegan antes de este tiempo también van por Metal (ver
/// `Renderer::draw`): una ráfaga pinta a más de 25 frames por segundo.
const METAL_HOLD: Duration = Duration::from_millis(40);
/// Con estos frames grandes (más de media ventana) pintados por CPU en `BIG_WINDOW`, es una
/// ráfaga (salida a tope, desplazamiento): sigue Metal.
const BIG_FRAMES: u32 = 8;
const BIG_WINDOW: Duration = Duration::from_millis(250);
/// Pasado este tiempo desde que salió de pantalla, una superficie deja de contar como memoria
/// nuestra (`soft::Surface::set_volatile`).
const SPARE_AFTER: Duration = Duration::from_millis(10);
/// Tras este tiempo pintando por CPU, la capa de Metal suelta el último frame que enseñó.
const PARK_AFTER: Duration = Duration::from_secs(1);
/// Tras este tiempo sin frames después de una ráfaga pintada con Metal, se repinta por CPU
/// (`Renderer::settle`): así Metal puede soltar toda su memoria.
const SETTLE_AFTER: Duration = Duration::from_millis(300);
/// Lo que la capa de la CPU sigue encima al pasar a Metal, con los frames pintados por la GPU
/// en sus superficies (`Renderer::hand_over`). No hay forma de saber cuándo el compositor tiene
/// el primer frame de la capa de Metal (tapada, `presentedTime` da 0) y a veces tarda decenas de
/// milisegundos (en uno de cada ocho arranques, en la primera transición); con menos se veía un
/// frame en negro.
const HANDOVER_COVER: Duration = Duration::from_millis(100);
/// Si la cubierta no se puede poner al día (el compositor no suelta ninguna superficie: pasa
/// sobre todo con la ventana tapada), en vez de dejarla quieta los `HANDOVER_COVER` se esconde
/// antes, cuando ya se han pedido más drawables de los que tiene la capa y el primer frame de
/// Metal lleva hecho este rato. Con 25 ms aún salía algún frame en negro (el compositor tardaba
/// en enseñarlo: un `nextDrawable` de 70 ms justo después, o drawables recién estrenados tras
/// aparcar la capa, que no obligan a soltar ninguno).
const HANDOVER_LATCH: Duration = Duration::from_millis(60);
/// Superficies para pintar por CPU: la que está en pantalla y las de repuesto. El compositor
/// tarda hasta un refresco en soltar cada una que sale de pantalla; con menos, varios frames
/// seguidos tendrían que esperarle. Las de repuesto no cuentan como memoria (`SPARE_AFTER`).
const MAX_SURFACES: usize = 4;
/// Las que puede llegar a usar la cubierta del relevo (`cover_target`): con la ventana tapada,
/// el compositor retiene más tiempo las que ya enseñó.
const COVER_SURFACES: usize = 6;
/// Lo más que se espera a que el compositor suelte la superficie en la que toca pintar.
const SURFACE_WAIT: Duration = Duration::from_millis(12);

pub struct Layer {
    rects: Vec<f32>,
    glyphs: Vec<f32>,
    /// Caja mínima (x0, y0, x1, y1) de todo lo añadido a esta capa, para saltar capas enteras en `region_key`.
    bounds: [f32; 4],
}

impl Default for Layer {
    fn default() -> Self {
        Self { rects: Vec::new(), glyphs: Vec::new(), bounds: [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY] }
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
    /// Zona que ocupa, en píxeles.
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
                for q in [
                    [p[0], p[1], p[2], o[1]],
                    [p[0], o[3], p[2], p[3]],
                    [p[0], y0, o[0], y1],
                    [o[2], y0, p[2], y1],
                ] {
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
        if self.clip.is_none() && self.occluders.is_empty() {
            let l = &mut self.layers[layer];
            l.grow(b[0], b[1], b[2], b[3]);
            l.rects.extend_from_slice(&[b[0], b[1], b[2], b[3], c.0[0], c.0[1], c.0[2], c.0[3], fit(b[2], b[3])]);
            return;
        }
        let mut pieces = std::mem::take(&mut self.pieces);
        self.visible(b, &mut pieces);
        // Partido por algo que lo tapa, el redondeo quedaría en los cortes: sin él.
        let whole = pieces.len() == 1 && self.occluders.iter().all(|o| o[0] >= b[0] + b[2] || o[2] <= b[0] || o[1] >= b[1] + b[3] || o[3] <= b[1]);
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
        if self.clip.is_none() && self.occluders.is_empty() {
            let l = &mut self.layers[layer];
            l.grow(b[0], b[1], b[2], b[3]);
            l.glyphs.extend_from_slice(&[b[0], b[1], b[2], b[3], uv[0], uv[1], uv[2], uv[3], rgb[0], rgb[1], rgb[2], a.0, kind, a.1]);
            return;
        }
        let mut pieces = std::mem::take(&mut self.pieces);
        self.visible(b, &mut pieces);
        let l = &mut self.layers[layer];
        for p in &pieces {
            let cut = [(p[0] - b[0]) / b[2], (p[1] - b[1]) / b[3], (b[0] + b[2] - p[2]) / b[2], (b[1] + b[3] - p[3]) / b[3]];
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
    pub fn glyph_fade(&mut self, layer: usize, g: &GlyphEntry, x: f32, baseline_y: f32, c: Color, fade: impl Fn(f32) -> f32) {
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

type Device = ProtocolObject<dyn MTLDevice>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type CommandBuffer = Retained<ProtocolObject<dyn MTLCommandBuffer>>;
type Drawable = Retained<ProtocolObject<dyn CAMetalDrawable>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

// Los datos de las instancias son los mismos `f32` que rellena `Frame`: `packed_float4` deja
// los structs sin relleno (36 y 56 bytes), igual que RECT_STRIDE y GLYPH_STRIDE.
const SHADERS: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct RectIn { packed_float4 rect; packed_float4 color; float radius; };
// `alpha_r`: opacidad en el borde derecho (la de `color` es la del izquierdo), para desvanecer.
struct GlyphIn { packed_float4 rect; packed_float4 uv; packed_float4 color; float kind; float alpha_r; };

struct RectOut {
    float4 pos [[position]];
    float4 color;
    float2 p;
    float3 box [[flat]];
};

struct GlyphOut {
    float4 pos [[position]];
    float2 uv;
    float4 color;
    float kind [[flat]];
};

// `vp`: tamaño (xy) y esquina (zw) de la zona del frame que se pinta.
static float4 to_clip(float2 p, float4 vp) {
    p -= vp.zw;
    return float4(p.x / vp.x * 2.0 - 1.0, 1.0 - p.y / vp.y * 2.0, 0.0, 1.0);
}

vertex RectOut rect_vs(uint vid [[vertex_id]], uint iid [[instance_id]],
                       const device RectIn* rects [[buffer(0)]],
                       constant float4& vp [[buffer(1)]]) {
    float4 rect = float4(rects[iid].rect);
    float4 color = float4(rects[iid].color);
    float2 corner = float2(float(vid & 1), float(vid >> 1));
    RectOut o;
    o.pos = to_clip(rect.xy + corner * rect.zw, vp);
    o.color = float4(color.rgb * color.a, color.a);
    o.p = (corner - 0.5) * rect.zw;
    o.box = float3(rect.zw * 0.5, rects[iid].radius);
    return o;
}

fragment float4 rect_fs(RectOut in [[stage_in]]) {
    if (in.box.z <= 0.0) {
        return in.color;
    }
    float2 q = abs(in.p) - in.box.xy + in.box.z;
    float d = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - in.box.z;
    return in.color * clamp(0.5 - d, 0.0, 1.0);
}

vertex GlyphOut glyph_vs(uint vid [[vertex_id]], uint iid [[instance_id]],
                         const device GlyphIn* glyphs [[buffer(0)]],
                         constant float4& vp [[buffer(1)]]) {
    float4 rect = float4(glyphs[iid].rect);
    float4 uv = float4(glyphs[iid].uv);
    float kind = glyphs[iid].kind;
    float2 corner = float2(float(vid & 1), float(vid >> 1));
    // kind + 4: glifo girado 90° a la derecha (texto que se lee de arriba abajo).
    bool rotated = kind > 3.5;
    GlyphOut o;
    o.pos = to_clip(rect.xy + corner * rect.zw, vp);
    o.uv = mix(uv.xy, uv.zw, rotated ? float2(corner.y, 1.0 - corner.x) : corner);
    o.color = float4(glyphs[iid].color);
    o.color.a = mix(o.color.a, glyphs[iid].alpha_r, corner.x);
    o.kind = rotated ? kind - 4.0 : kind;
    return o;
}

fragment float4 glyph_fs(GlyphOut in [[stage_in]],
                         texture2d<float> mask [[texture(0)]],
                         texture2d<float> color [[texture(1)]],
                         texture2d<float> image [[texture(2)]]) {
    constexpr sampler nearest(filter::nearest, address::clamp_to_edge);
    constexpr sampler linear(filter::linear, address::clamp_to_edge);
    if (in.kind > 1.5) {
        return image.sample(linear, in.uv) * in.color.a; // ya premultiplicado
    }
    if (in.kind > 0.5) {
        return color.sample(nearest, in.uv) * in.color.a; // ya premultiplicado
    }
    float a = mask.sample(nearest, in.uv).r * in.color.a;
    return float4(in.color.rgb * a, a);
}
"#;

/// Lo que comparten todas las ventanas: el dispositivo, la cola y los shaders compilados.
struct Gpu {
    device: Retained<Device>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    rect_pipe: Pipeline,
    glyph_pipe: Pipeline,
}

thread_local! {
    static GPU: RefCell<Option<Rc<Gpu>>> = const { RefCell::new(None) };
}

impl Gpu {
    fn shared() -> Result<Rc<Gpu>, String> {
        GPU.with(|cell| {
            if let Some(gpu) = cell.borrow().as_ref() {
                return Ok(gpu.clone());
            }
            let gpu = Rc::new(Gpu::new()?);
            *cell.borrow_mut() = Some(gpu.clone());
            Ok(gpu)
        })
    }

    fn new() -> Result<Gpu, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("no Metal device")?;
        let queue = device.newCommandQueue().ok_or("no command queue")?;
        let lib = device
            .newLibraryWithSource_options_error(&NSString::from_str(SHADERS), None)
            .map_err(|e| e.localizedDescription().to_string())?;
        let pipeline = |vs: &str, fs: &str| -> Result<Pipeline, String> {
            let function = |name: &str| lib.newFunctionWithName(&NSString::from_str(name)).ok_or(format!("shader {name}"));
            let desc = MTLRenderPipelineDescriptor::new();
            let (v, f) = (function(vs)?, function(fs)?);
            desc.setVertexFunction(Some(&v));
            desc.setFragmentFunction(Some(&f));
            let att = ffi::metal::pipeline_color(&desc);
            att.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            // Todo va premultiplicado: con alfa < 1 la ventana es translúcida (opacidad del fondo).
            att.setBlendingEnabled(true);
            att.setSourceRGBBlendFactor(MTLBlendFactor::One);
            att.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            att.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            att.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            device.newRenderPipelineStateWithDescriptor_error(&desc).map_err(|e| e.localizedDescription().to_string())
        };
        let rect_pipe = pipeline("rect_vs", "rect_fs")?;
        let glyph_pipe = pipeline("glyph_vs", "glyph_fs")?;
        Ok(Gpu { device, queue, rect_pipe, glyph_pipe })
    }

    fn texture(&self, format: MTLPixelFormat, w: usize, h: usize, usage: MTLTextureUsage) -> Option<Texture> {
        let desc = ffi::metal::texture_descriptor(format, w, h);
        desc.setUsage(usage);
        // Memoria unificada: la CPU escribe en la textura sin copias intermedias.
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&desc)
    }
}

/// Copia `data` (filas seguidas, de arriba abajo) a la zona `x, y, w, h` de la textura.
fn write_texture(tex: &ProtocolObject<dyn MTLTexture>, x: usize, y: usize, w: usize, h: usize, data: &[u8]) {
    ffi::metal::write_texture(tex, [x, y, w, h], data);
}

struct Atlas {
    /// Textura de Metal: se crea al primer frame de Metal para no reservar memoria de GPU mientras
    /// la ventana pinta por CPU.
    tex: Option<Texture>,
    /// Los bytes del atlas (CPU), y fuente para subir `tex` cuando hace falta.
    px: Vec<u8>,
    size: i32,
    rgba: bool,
    x: i32,
    y: i32,
    row_h: i32,
}

impl Atlas {
    fn new(size: i32, rgba: bool) -> Atlas {
        let px = vec![0; (size * size) as usize * if rgba { 4 } else { 1 }];
        Atlas { tex: None, px, size, rgba, x: 1, y: 1, row_h: 0 }
    }

    /// Devuelve la textura de Metal, creándola y subiendo los píxeles pendientes si aún no existe.
    fn texture(&mut self, gpu: &Gpu) -> &Texture {
        if self.tex.is_none() {
            let format = if self.rgba { MTLPixelFormat::RGBA8Unorm } else { MTLPixelFormat::R8Unorm };
            let s = self.size as usize;
            let tex = gpu.texture(format, s, s, MTLTextureUsage::ShaderRead).expect("textura");
            let used_h = (self.y + self.row_h).min(self.size) as usize;
            if used_h > 0 {
                let bpp = if self.rgba { 4 } else { 1 };
                write_texture(&tex, 0, 0, s, used_h, &self.px[..used_h * s * bpp]);
            }
            self.tex = Some(tex);
        }
        self.tex.as_ref().unwrap()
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
        // Zona nueva del atlas: ningún frame en vuelo la está leyendo.
        let bpp = if self.rgba { 4 } else { 1 };
        if let Some(tex) = &self.tex {
            write_texture(tex, x as usize, y as usize, w as usize, h as usize, data);
        }
        let row = w as usize * bpp;
        for (i, line) in data.chunks_exact(row).take(h as usize).enumerate() {
            let at = ((y as usize + i) * self.size as usize + x as usize) * bpp;
            self.px[at..at + row].copy_from_slice(line);
        }
        let s = self.size as f32;
        Some([x as f32 / s, y as f32 / s, (x + w) as f32 / s, (y + h) as f32 / s])
    }

    /// Duplica el tamaño (hasta MAX_ATLAS) o, si ya es máximo, vacía el atlas.
    fn grow_or_reset(&mut self) {
        *self = Atlas::new((self.size * 2).min(MAX_ATLAS), self.rgba);
    }
}

/// Buffer de instancias de un frame y el command buffer que lo usó por última vez.
#[derive(Default)]
struct Slot {
    buf: Option<Buffer>,
    cb: Option<CommandBuffer>,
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

pub struct Renderer {
    gpu: Rc<Gpu>,
    layer: Retained<CAMetalLayer>,
    /// La vista de la ventana: a través de ella se llega a su NSWindow y a su pantalla.
    view: Retained<NSView>,
    /// Último fondo puesto a la capa y a la ventana, con la pantalla para la que se calculó.
    backdrop: Cell<Option<([f32; 4], usize)>>,
    drawable_size: (u32, u32),
    mask: Atlas,
    color: Atlas,
    cache: HashMap<(char, u8), Option<GlyphEntry>, BuildHasherDefault<GlyphHasher>>,
    atlas_reset: bool,
    /// Imagen suelta (la miniatura de la vista previa) y la clave con la que se subió.
    image: Option<(u64, Texture)>,
    slots: [Slot; SLOTS],
    next_slot: usize,
    /// Pruebas (`MIDTERM_SCREENSHOT_NOW`): se dibuja en esta textura en vez de en la ventana.
    capture: bool,
    shot: Option<Texture>,
    /// Último frame presentado junto con el cambio de tamaño de la ventana.
    synced_at: Option<Instant>,
    /// Capas encima de la de Metal que anima Core Animation sin frames nuevos (ver `Overlay`):
    /// la del cursor que parpadea y una por dibujo animado.
    overlays: Retained<CALayer>,
    cursor_overlay: Option<Overlay>,
    sprite_overlays: Vec<Overlay>,
    /// Último frame pintado (ver `Renderer::trim`).
    last_draw: Option<Instant>,
    cpu: Cpu,
    /// Cambia cada vez que los atlas de glifos se rehacen: lo pintado con los de antes no vale.
    epoch: u64,
}

/// El pintado por CPU (ver `soft` y `Renderer::draw`).
struct Cpu {
    /// La capa que enseña lo pintado, encima de la de Metal y debajo de las que se animan.
    layer: Retained<CALayer>,
    /// Superficies que se turnan: la que está en pantalla (`front`) y las de repuesto, en las
    /// que se pinta el frame siguiente (ver `MAX_SURFACES`).
    bufs: Vec<soft::Surface>,
    front: usize,
    /// Tamaño del último frame.
    size: (u32, u32),
    /// ¿Lo último se pintó por CPU (y la capa se ve)?
    shown: bool,
    /// Frames grandes seguidos: desde cuándo se cuentan y cuántos van.
    big: (Instant, u32),
    /// Último frame de Metal.
    metal_at: Option<Instant>,
    /// Frames de 1×1 que le faltan a la capa de Metal para soltar los de tamaño completo que
    /// aún guarda, debajo (ver `Renderer::park_metal`).
    metal_live: u8,
    /// Cuándo toca el siguiente.
    park_at: Instant,
    /// El último frame, de Metal, podría haberse pintado por CPU (ver `Renderer::settle`).
    unsettled: bool,
    /// Fondo del último frame.
    clear: Color,
    /// Pruebas (`MIDTERM_RENDER=cpu|metal`): todo por CPU o todo por Metal.
    force: Option<bool>,
    /// Pruebas (`MIDTERM_RENDER=verify`): todo por CPU y, tras cada frame, se comprueba que
    /// repintar solo lo que cambia deja lo mismo que pintarlo entero.
    verify: bool,
    /// Pruebas: el frame de las capturas pintado por CPU (BGRA).
    shot: Vec<u8>,
    /// Pruebas (`MIDTERM_RENDER=check`): cada frame se pinta de las dos formas, sin enseñarlo, y
    /// se cuentan los píxeles que no coinciden.
    check: bool,
    /// Buffers reutilizables para hashes y daño de baldosas (0 reservas por frame).
    tiles_scratch: Vec<u64>,
    dirty_scratch: Vec<bool>,
    /// Pasando de la CPU a Metal: los frames de Metal que aún tapa la capa de la CPU.
    handover: Handover,
}

#[derive(Default)]
struct Handover {
    since: Option<Instant>,
    /// El primer frame de Metal desde que empezó.
    first: Option<CommandBuffer>,
    /// Los frames de Metal (con drawable) desde que empezó.
    frames: usize,
    /// El último frame no se pudo pintar en la cubierta (`HANDOVER_LATCH`).
    stale: bool,
}

/// Una capa pequeña encima de la principal. Se pinta por CPU en los frames (lo que hay en su
/// zona, más lo que se anima) y Core Animation le aplica la animación: el parpadeo (opacidad) o qué
/// paso de la tira se ve. Así, lo que solo se mueve no pide frames: con frames periódicos, el
/// driver de Metal retiene unos 200 MB que suelta a los pocos segundos de dejar de pintar.
struct Overlay {
    layer: Retained<CALayer>,
    /// Lo que enseña (se cambia entera cada vez que se repinta).
    surface: Option<soft::Surface>,
    /// Con qué inicio, paso y número de pasos se le puso la animación.
    anim: Option<(Instant, u64, usize)>,
    /// Resumen de lo último que se pintó en ella (ver `Renderer::region_key`).
    painted: Option<u64>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.layer.removeFromSuperlayer();
    }
}

/// Una transacción de Core Animation sin animaciones implícitas, que se manda al soltarla (las
/// de dentro de otra van con ella).
struct Transaction;

impl Transaction {
    fn new() -> Transaction {
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        Transaction
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        CATransaction::commit();
    }
}

/// Dónde empieza cada lista en el buffer de instancias: rectángulos y glifos de cada capa y
/// los rectángulos de los dibujos animados.
struct Offsets {
    layers: [(usize, usize); LAYERS],
    sprites: usize,
}

/// Qué pasos de los dibujos animados se pintan en una pasada.
#[derive(Clone, Copy)]
enum Sprites {
    None,
    /// Todos, en el paso que toca (capturas).
    Now,
    /// Solo el paso `.1` del dibujo `.0`.
    One(usize, usize),
}

impl Renderer {
    /// Crea la capa Metal de la ventana y la pone como capa de su vista.
    pub fn new(window: &Window) -> Result<Renderer, String> {
        let gpu = Gpu::shared()?;
        let view = ffi::appkit::view(window).ok_or("not an AppKit window")?;
        let size = window.inner_size();
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&gpu.device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setDrawableSize(CGSize::new(size.width as f64, size.height as f64));
        layer.setContentsScale(window.scale_factor());
        // Al redimensionar, el último frame se queda arriba a la izquierda en vez de estirarse.
        layer.setContentsGravity(ffi::quartz::gravity_top_left());
        layer.setOpaque(false);
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        view.setLayerContentsPlacement(NSViewLayerContentsPlacement::TopLeft);
        let mask = Atlas::new(1024, false);
        let color = Atlas::new(256, true);
        let overlays = CALayer::new();
        layer.addSublayer(&overlays);
        let cpu_layer = CALayer::new();
        cpu_layer.setOpaque(true);
        cpu_layer.setHidden(true);
        overlays.addSublayer(&cpu_layer);
        let force = match std::env::var("MIDTERM_RENDER").as_deref() {
            Ok("cpu" | "verify") => Some(true),
            Ok("metal") => Some(false),
            _ => None,
        };
        Ok(Renderer {
            gpu,
            layer,
            view,
            backdrop: Cell::new(None),
            drawable_size: (size.width, size.height),
            mask,
            color,
            cache: HashMap::default(),
            atlas_reset: false,
            image: None,
            slots: Default::default(),
            next_slot: 0,
            capture: std::env::var_os("MIDTERM_SCREENSHOT_NOW").is_some() || std::env::var("MIDTERM_RENDER").as_deref() == Ok("check"),
            shot: None,
            synced_at: None,
            overlays,
            cursor_overlay: None,
            sprite_overlays: Vec::new(),
            last_draw: None,
            cpu: Cpu {
                layer: cpu_layer,
                bufs: Vec::new(),
                front: 0,
                size: (0, 0),
                shown: false,
                big: (Instant::now(), 0),
                metal_at: None,
                metal_live: 0,
                park_at: Instant::now(),
                unsettled: false,
                clear: Color([0.0; 4]),
                force,
                verify: std::env::var("MIDTERM_RENDER").as_deref() == Ok("verify"),
                shot: Vec::new(),
                check: std::env::var("MIDTERM_RENDER").as_deref() == Ok("check"),
                tiles_scratch: Vec::new(),
                handover: Handover::default(),
                dirty_scratch: Vec::new(),
            },
            epoch: 1,
        })
    }

    /// Píxeles físicos por punto de la pantalla en la que está la ventana.
    pub fn set_scale(&self, scale: f64) {
        self.layer.setContentsScale(scale);
    }

    /// Con el fondo opaco, el compositor no tiene que mezclar la ventana con lo que hay detrás.
    /// Llamar después de `Window::set_transparent`, que le cambia el fondo a la ventana.
    pub fn set_opaque(&self, opaque: bool) {
        self.layer.setOpaque(opaque);
        self.backdrop.set(None);
    }

    /// Pone el fondo del terminal a la capa (y, si es opaca, a la ventana). Es lo que se ve
    /// mientras macOS agranda la ventana (zoom, redimensionar) y el último frame, pegado arriba a
    /// la izquierda, aún no la cubre; sin esto asomaría el gris de la ventana.
    fn set_backdrop(&self, c: Color) {
        let Some(window) = self.view.window() else { return };
        let screen = window.screen();
        let key = (c.0, screen.as_ref().map_or(0, |s| Retained::as_ptr(s) as usize));
        if self.backdrop.get() == Some(key) {
            return;
        }
        self.backdrop.set(Some(key));
        // En el espacio de color de la pantalla, igual que lo que pinta Metal (la capa no tiene
        // uno propio): en sRGB el borde se notaría en pantallas P3.
        let [r, g, b, a] = c.0.map(|v| v.clamp(0.0, 1.0) as f64);
        let space = screen.and_then(|s| s.colorSpace());
        let color = space
            .and_then(|space| ffi::appkit::color_in(&space, [r, g, b, a]))
            .unwrap_or_else(|| NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a));
        // Sin la animación implícita de Core Animation: el cambio de tema es instantáneo.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setBackgroundColor(Some(&color.CGColor()));
        CATransaction::commit();
        // Translúcida, winit deja la ventana sin fondo: con él se vería dos veces.
        if self.layer.isOpaque() {
            window.setBackgroundColor(Some(&color));
        }
    }

    /// Vacía la caché de glifos (cambio de fuente, tamaño o escala).
    pub fn clear_glyphs(&mut self) {
        self.cache.clear();
        self.epoch += 1;
        // Texturas nuevas y tamaño inicial: los frames en vuelo siguen leyendo las de antes.
        self.mask = Atlas::new(1024, false);
        self.color = Atlas::new(256, true);
    }

    /// Devuelve true si durante el último frame hubo que rehacer el atlas (hay que repintar).
    pub fn take_atlas_reset(&mut self) -> bool {
        std::mem::take(&mut self.atlas_reset)
    }

    pub fn glyph(&mut self, fonts: &mut Fonts, c: char, style: u8) -> Option<GlyphEntry> {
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
                for px in buf.chunks_exact(3) {
                    out.push(px[0].max(px[1]).max(px[2]));
                }
                (out, false)
            },
            BitmapBuffer::Rgba(buf) => (buf, true),
        };
        let uv = self.upload(color, g.width, g.height, &data)?;
        let entry =
            GlyphEntry { left: g.left as f32, top: g.top as f32, w: g.width as f32, h: g.height as f32, uv, color };
        self.cache.insert((c, style), Some(entry));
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

    /// Sube la imagen que dibuja `Frame::image` (RGBA premultiplicado, fila de arriba primero).
    /// Con la misma `key` que la última vez no hace nada.
    pub fn set_image(&mut self, key: u64, w: u32, h: u32, rgba: &[u8]) {
        if self.image.as_ref().is_some_and(|(k, _)| *k == key) || w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize
        {
            return;
        }
        // Textura nueva cada vez (cambia poco): la anterior puede estar en un frame en vuelo.
        let (w, h) = (w as usize, h as usize);
        let Some(tex) = self.gpu.texture(MTLPixelFormat::RGBA8Unorm, w, h, MTLTextureUsage::ShaderRead) else { return };
        write_texture(&tex, 0, 0, w, h, rgba);
        self.image = Some((key, tex));
    }

    /// Sube un bitmap al atlas que toque; si no cabe, lo agranda (o lo vacía) y reintenta.
    fn upload(&mut self, color: bool, w: i32, h: i32, data: &[u8]) -> Option<[f32; 4]> {
        let atlas = if color { &mut self.color } else { &mut self.mask };
        match atlas.insert(w, h, data) {
            Some(uv) => Some(uv),
            None => {
                atlas.grow_or_reset();
                self.epoch += 1;
                self.cache.retain(|_, e| e.map(|e| e.color != color).unwrap_or(true));
                self.atlas_reset = true;
                atlas.insert(w, h, data)
            },
        }
    }

    /// Dibuja el frame y lo presenta: por su cuenta en el próximo refresco de la pantalla o, con
    /// `sync` (al cambiar de tamaño la ventana), junto con el tamaño nuevo (ver `submit`). False
    /// si no había drawable libre (hay que volver a intentarlo).
    ///
    /// Los frames sueltos se pintan por CPU (`draw_cpu`) y Metal queda para las ráfagas: con un
    /// solo command buffer, su driver reserva unos 200 MB durante varios segundos.
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color, sync: bool) -> bool {
        let now = Instant::now();
        self.last_draw = Some(now);
        self.cpu.clear = clear;
        // También por CPU: cambiarle el fondo a la ventana la primera vez la deja un instante sin
        // nada encima (un frame en negro); así pasa al abrirla, no en la primera transición.
        self.set_backdrop(clear);
        if self.capture {
            if self.cpu.force == Some(true) && !frame.has_image {
                self.shoot_cpu(frame, width, height, clear);
                return true;
            }
        } else if self.use_cpu(frame, sync && self.cpu.size != (width, height) && self.cpu.size != (0, 0)) {
            self.cpu.size = (width, height);
            self.draw_cpu(frame, width, height, clear);
            return true;
        }
        self.cpu.size = (width, height);
        // Al pasar de CPU a Metal, la capa de la CPU sigue encima un rato (`hand_over`): si se
        // escondiera antes de que el compositor tenga el primer frame de Metal, un instante se
        // vería el que Metal tiene debajo (el de 1×1 del fondo si ya estaba aparcada: un refresco
        // en negro en mitad de una transición). Presentarlo con la transacción que la esconde no
        // basta: a veces llega después. Mientras tanto, el frame se pinta también en una de sus
        // superficies, para que la transición no se pare.
        let sync = self.present_mode(sync);
        let covering = self.cpu.shown && self.cpu.handover.since.is_none_or(|t| t.elapsed() < HANDOVER_COVER);
        let cover = if !self.capture && !sync && covering { self.cover_target(width, height) } else { None };
        // Buffer de instancias: uno por frame en vuelo, para no pisar lo que aún lee la GPU.
        let mut slot = std::mem::take(&mut self.slots[self.next_slot]);
        if let Some(cb) = slot.cb.take() {
            let status = cb.status();
            if status != MTLCommandBufferStatus::Completed && status != MTLCommandBufferStatus::Error {
                cb.waitUntilCompleted();
            }
        }
        let offsets = self.fill(&mut slot, frame);
        let encoded = self.encode(&slot, frame, &offsets, width, height, clear, cover.as_ref().map(|(_, t)| &**t));
        let presented = encoded.is_some();
        if let Some((cb, drawable, cover_cb)) = encoded {
            // La de la cubierta, aparte: el de los slots se guarda unos frames, y mientras viva su
            // textura la superficie cuenta como en uso.
            let cover = cover.zip(cover_cb).map(|((i, _), cb)| {
                cb.commit();
                (i, cb)
            });
            self.submit(&cb, drawable.as_deref(), sync);
            if !self.capture {
                self.cpu.metal_at = Some(now);
                self.cpu.metal_live = SLOTS as u8;
                self.cpu.park_at = now + PARK_AFTER;
                self.cpu.unsettled = !frame.has_image && self.layer.isOpaque() && self.cpu.force != Some(false);
                // Al cambiar de tamaño, el frame sale con la transacción del tamaño nuevo: la
                // capa de la CPU, con el viejo, se esconde en ella.
                if sync {
                    self.hide_cpu();
                } else if drawable.is_some() {
                    self.hand_over(&cb, cover);
                }
            }
            slot.cb = Some(cb);
        }
        self.slots[self.next_slot] = slot;
        self.next_slot = (self.next_slot + 1) % SLOTS;
        bench::metal_frame(now.elapsed());
        if self.cpu.check && presented && !frame.has_image {
            self.check(frame, width, height, clear);
        }
        presented
    }

    /// Copia las instancias de todas las capas al buffer del slot. Devuelve dónde empieza cada
    /// lista.
    fn fill(&self, slot: &mut Slot, frame: &Frame) -> Offsets {
        let align = |n: usize| n.next_multiple_of(256);
        let mut offsets = Offsets { layers: [(0, 0); LAYERS], sprites: 0 };
        let mut total = 0;
        for (l, o) in frame.layers.iter().zip(&mut offsets.layers) {
            let r = total;
            total += align(std::mem::size_of_val(l.rects.as_slice()));
            *o = (r, total);
            total += align(std::mem::size_of_val(l.glyphs.as_slice()));
        }
        offsets.sprites = total;
        total += std::mem::size_of_val(frame.sprite_rects.as_slice());
        if total == 0 {
            return offsets;
        }
        if slot.buf.as_ref().is_none_or(|b| b.length() < total) {
            let len = total.next_power_of_two().max(64 * 1024);
            slot.buf = self.gpu.device.newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared);
        }
        let Some(buf) = &slot.buf else { return offsets };
        let lists = frame.layers.iter().zip(&offsets.layers).flat_map(|(l, &(r, g))| [(&l.rects, r), (&l.glyphs, g)]);
        for (data, off) in lists.chain([(&frame.sprite_rects, offsets.sprites)]) {
            // Ningún frame en vuelo usa el buffer.
            ffi::metal::write_buffer_f32(buf, off, data);
        }
        offsets
    }

    /// Graba el frame en un command buffer, aún sin mandarlo, con el drawable en el que pinta
    /// (ninguno en las capturas) y, si hay `cover`, también en ella. `None` si no había drawable
    /// libre.
    #[allow(clippy::too_many_arguments)]
    fn encode(
        &mut self,
        slot: &Slot,
        frame: &Frame,
        offsets: &Offsets,
        width: u32,
        height: u32,
        clear: Color,
        cover: Option<&ProtocolObject<dyn MTLTexture>>,
    ) -> Option<(CommandBuffer, Option<Drawable>, Option<CommandBuffer>)> {
        // El drawable se pide lo más tarde posible: con la capa en vsync puede tener que esperar.
        let (target, drawable) = if self.capture {
            if self.shot.as_ref().is_none_or(|t| t.width() != width as usize || t.height() != height as usize) {
                let usage = MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead;
                self.shot = self.gpu.texture(MTLPixelFormat::BGRA8Unorm, width as usize, height as usize, usage);
            }
            (self.shot.clone()?, None)
        } else {
            if self.drawable_size != (width, height) {
                self.drawable_size = (width, height);
                self.layer.setDrawableSize(CGSize::new(width as f64, height as f64));
            }
            let t0 = Instant::now();
            let d = self.layer.nextDrawable();
            bench::drawable(t0.elapsed(), d.is_some(), false);
            let d = d?;
            (d.texture(), Some(d))
        };
        let cb = self.gpu.queue.commandBuffer()?;
        // Translúcida, el fondo ya lo pone la capa debajo del frame (ver `set_backdrop`); si
        // también se limpiara con él, se vería dos veces. Las capturas no tienen capa debajo.
        let clear = if self.capture || self.layer.isOpaque() { clear } else { Color([0.0; 4]) };
        // Lo que se anima va en sus capas; en las capturas, en el frame.
        let (cursor, sprites) =
            if self.capture { (true, Sprites::Now) } else { (!self.paint_overlays(frame, clear), Sprites::None) };
        let enc = cb.renderCommandEncoderWithDescriptor(&pass(&target, clear))?;
        self.mask.texture(&self.gpu);
        self.color.texture(&self.gpu);
        let vp = [width as f32, height as f32, 0.0, 0.0];
        self.draw_layers(&enc, slot, frame, offsets, vp, cursor, sprites);
        enc.endEncoding();
        let cover = cover.and_then(|t| {
            let cb = self.gpu.queue.commandBuffer()?;
            let enc = cb.renderCommandEncoderWithDescriptor(&pass(t, clear))?;
            self.draw_layers(&enc, slot, frame, offsets, vp, cursor, sprites);
            enc.endEncoding();
            Some(cb)
        });
        Some((cb, drawable, cover))
    }

    /// Graba en `enc` la zona `vp` (ancho, alto, x, y en píxeles) del frame: el cursor de
    /// `L_CURSOR` solo con `cursor` y, de los dibujos animados, lo que diga `sprites`.
    #[allow(clippy::too_many_arguments)]
    fn draw_layers(
        &self,
        enc: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        slot: &Slot,
        frame: &Frame,
        offsets: &Offsets,
        vp: [f32; 4],
        cursor: bool,
        sprites: Sprites,
    ) {
        let Some(buf) = &slot.buf else { return };
        let (Some(mask_tex), Some(color_tex)) = (&self.mask.tex, &self.color.tex) else { return };
        ffi::metal::set_vertex_bytes(enc, &vp, 1);
        ffi::metal::set_fragment_texture(enc, mask_tex, 0);
        ffi::metal::set_fragment_texture(enc, color_tex, 1);
        // Sin imagen se enlaza otra textura cualquiera: el shader solo la lee con kind 2.
        let image = self.image.as_ref().map_or(color_tex, |(_, t)| t);
        ffi::metal::set_fragment_texture(enc, image, 2);
        // `n` instancias de `stride` floats desde el byte `off` del buffer.
        let draw = |pipe: &Pipeline, off: usize, stride: usize, n: usize| {
            if n == 0 {
                return;
            }
            enc.setRenderPipelineState(pipe);
            ffi::metal::draw_instances(enc, buf, off, stride * 4, n, 0);
        };
        for (i, (l, &(r, g))) in frame.layers.iter().zip(&offsets.layers).enumerate() {
            if i == L_CURSOR && !cursor {
                continue;
            }
            draw(&self.gpu.rect_pipe, r, RECT_STRIDE, l.rects.len() / RECT_STRIDE);
            for (k, s) in frame.sprites.iter().enumerate().filter(|(_, s)| s.layer == i) {
                let step = match sprites {
                    Sprites::Now => s.now,
                    Sprites::One(j, step) if j == k => step,
                    _ => continue,
                };
                if let Some(&(a, b)) = frame.sprite_steps[s.steps.clone()].get(step) {
                    draw(&self.gpu.rect_pipe, offsets.sprites + a * 4, RECT_STRIDE, (b - a) / RECT_STRIDE);
                }
            }
            draw(&self.gpu.glyph_pipe, g, GLYPH_STRIDE, l.glyphs.len() / GLYPH_STRIDE);
        }
    }

    /// Pone al día las capas que anima Core Animation (ver `Overlay`), pintándolas por CPU.
    /// Devuelve true si el cursor va en la suya (y entonces no en el frame).
    fn paint_overlays(&mut self, frame: &Frame, clear: Color) -> bool {
        let idle = self.cursor_overlay.is_none() && self.sprite_overlays.is_empty();
        if idle && frame.blink.is_none() && frame.sprites.is_empty() {
            return false;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.place_overlays();
        let mut cursor = false;
        if let (Some(epoch), Some(cell)) = (frame.blink, frame.cursor_cell) {
            let mut ov = self.cursor_overlay.take().unwrap_or_else(|| self.new_overlay());
            if self.paint_overlay(&mut ov, frame, clear, cell, 1, |_| (true, Sprites::None)) {
                // (Con o sin fundidos: si cambian las animaciones, se vuelve a poner.)
                let key = (epoch, crate::anim::off() as u64, 0);
                if ov.anim != Some(key) {
                    ov.layer.addAnimation_forKey(&blink_animation(epoch), Some(&NSString::from_str("blink")));
                    ov.anim = Some(key);
                }
                self.cursor_overlay = Some(ov);
                cursor = true;
            }
        } else {
            // Al volver a la actividad, la capa se quita: así no queda nada viejo que pueda
            // asomar al empezar otra vez.
            self.cursor_overlay = None;
        }
        let epoch = frame.sprite_epoch.unwrap_or_else(Instant::now);
        let mut ovs = std::mem::take(&mut self.sprite_overlays);
        ovs.truncate(frame.sprites.len());
        for (i, s) in frame.sprites.iter().enumerate() {
            if ovs.len() <= i {
                ovs.push(self.new_overlay());
            }
            let n = s.steps.len();
            // Un píxel de margen para el antialiasing de los bordes.
            let [x, y, w, h] = s.rect;
            let rect = [x - 1.0, y - 1.0, w + 2.0, h + 2.0];
            if !self.paint_overlay(&mut ovs[i], frame, clear, rect, n, |k| (!cursor, Sprites::One(i, k))) {
                continue;
            }
            let key = (epoch, s.step_ms, n);
            if ovs[i].anim != Some(key) {
                let anim = strip_animation(n, s.step_ms, epoch);
                ovs[i].layer.addAnimation_forKey(&anim, Some(&NSString::from_str("steps")));
                ovs[i].anim = Some(key);
            }
        }
        self.sprite_overlays = ovs;
        CATransaction::commit();
        cursor
    }

    /// Pone la capa que contiene a las demás del tamaño de la ventana y con la y hacia abajo,
    /// como en el frame (AppKit puede haber volteado ya la de la vista).
    fn place_overlays(&self) {
        self.overlays.setFrame(self.layer.bounds());
        self.overlays.setGeometryFlipped(!self.layer.isGeometryFlipped());
    }

    fn new_overlay(&self) -> Overlay {
        let layer = CALayer::new();
        self.overlays.addSublayer(&layer);
        Overlay { layer, surface: None, anim: None, painted: None }
    }

    /// Pinta en `ov` la zona `rect` (píxeles) del frame `tiles` veces, una al lado de otra, con lo
    /// que diga `tile` para cada una, y la pone encima de esa zona; si allí no ha cambiado nada,
    /// no hace falta. False si no se pudo.
    fn paint_overlay(
        &self,
        ov: &mut Overlay,
        frame: &Frame,
        clear: Color,
        rect: [f32; 4],
        tiles: usize,
        tile: impl Fn(usize) -> (bool, Sprites),
    ) -> bool {
        let (x, y) = (rect[0].floor(), rect[1].floor());
        let (w, h) = ((rect[0] + rect[2]).ceil() - x, (rect[1] + rect[3]).ceil() - y);
        if w < 1.0 || h < 1.0 || tiles == 0 {
            return false;
        }
        let key = self.region_key(frame, [x, y, w, h], tiles, tile(0), clear);
        if ov.painted == Some(key) {
            return true;
        }
        let scale = self.layer.contentsScale();
        let (pw, ph) = (w as usize, h as usize);
        // Superficie nueva cada vez (es pequeña y cambia poco): la anterior aún puede estar
        // en pantalla.
        let Some(mut surface) = soft::Surface::new(pw * tiles, ph) else { return false };
        let scene = self.scene(frame, clear);
        surface.with(|t| {
            for k in 0..tiles {
                let (cursor, sprites) = tile(k);
                soft::paint(t, [k * pw, 0, (k + 1) * pw, ph], [x - (k * pw) as f32, y], &scene, cursor, sprites);
            }
        });
        let (px, py, lw, lh) = (x as f64 / scale, y as f64 / scale, w as f64 / scale, h as f64 / scale);
        ov.layer.setFrame(NSRect::new(NSPoint::new(px, py), CGSize::new(lw, lh)));
        surface.show_in(&ov.layer);
        ov.surface = Some(surface);
        ov.painted = Some(key);
        true
    }

    /// El frame y lo que hace falta para pintarlo por CPU. El fondo, premultiplicado.
    fn scene<'a>(&'a self, frame: &'a Frame, clear: Color) -> soft::Scene<'a> {
        let a = clear.0[3].clamp(0.0, 1.0);
        soft::Scene {
            frame,
            mask: (&self.mask.px, self.mask.size as usize),
            color: (&self.color.px, self.color.size as usize),
            clear: [clear.0[0] * a, clear.0[1] * a, clear.0[2] * a, a],
        }
    }

    /// Lo que se pinte a continuación va por Metal, como en una ráfaga (ver `use_cpu`): para las
    /// transiciones, que cambian casi toda la ventana en cada frame.
    pub fn prefer_gpu(&mut self) {
        if self.cpu.force.is_none() {
            self.cpu.metal_at = Some(Instant::now());
        }
    }

    /// ¿Este frame se pinta por CPU? Por Metal van los que llevan una imagen, los de una ventana
    /// translúcida (debajo se vería el último de Metal), los que cambian de tamaño (`resizing`)
    /// y los que siguen de cerca a otro de Metal: las ráfagas.
    fn use_cpu(&self, frame: &Frame, resizing: bool) -> bool {
        if frame.has_image || !self.layer.isOpaque() {
            return false;
        }
        if let Some(force) = self.cpu.force {
            return force;
        }
        !resizing && !self.cpu.metal_at.is_some_and(|t| t.elapsed() < METAL_HOLD)
    }

    /// Pinta el frame por CPU: solo las baldosas que han cambiado respecto a lo que ya tiene la
    /// superficie en la que toca pintar, que pasa a ser el contenido de la capa.
    fn draw_cpu(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let now = Instant::now();
        // Si se estaba pasando a Metal, la capa de la CPU vuelve a tener lo último.
        self.cpu.handover = Handover::default();
        let (w, h) = (width as usize, height as usize);
        // Todo lo que cambia en las capas va en una sola transacción: mandarla al compositor es
        // lo que más cuesta de un frame pequeño (medio milisegundo).
        let txn = Transaction::new();
        let cursor = !self.paint_overlays(frame, clear);
        let seed = clear.0.iter().fold(self.epoch, |s, f| (s.rotate_left(7) ^ f.to_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut hashes = std::mem::take(&mut self.cpu.tiles_scratch);
        soft::tiles_into(&mut hashes, frame, w, h, seed, cursor);
        let cols = w.div_ceil(soft::TILE);
        if self.cpu.bufs.iter().any(|b| b.w != w || b.h != h) {
            self.cpu.bufs.clear();
            self.cpu.shown = false;
        }
        // Se pinta en una superficie que el compositor ya no esté leyendo; de ellas, la que
        // menos haya que repintar. Si no hay, una nueva (hasta `MAX_SURFACES`) o, como `nextDrawable`,
        // se espera a que suelte alguna.
        let front = self.cpu.shown.then_some(self.cpu.front);
        // Es lo que ya se ve: no hay nada que cambiar. Hay que mirarlo aquí, en la que está en
        // pantalla: que la de detrás ya tenga el frame (al borrar se vuelve a uno de antes) no
        // quiere decir que se vea.
        if front.and_then(|f| self.cpu.bufs.get(f)).is_some_and(|b| b.tiles == hashes) {
            self.cpu.tiles_scratch = hashes;
            drop(txn);
            bench::cpu_frame(now.elapsed(), 0, self.cpu.front, self.cpu.bufs.len());
            return;
        }
        let pick = |bufs: &[soft::Surface]| {
            let free = bufs.iter().enumerate().filter(|(i, b)| Some(*i) != front && !b.in_use());
            free.min_by_key(|(_, b)| hashes.iter().enumerate().filter(|(k, h)| b.tiles.get(*k) != Some(*h)).count()).map(|(i, _)| i)
        };
        let mut back = pick(&self.cpu.bufs);
        if back.is_none() && self.cpu.bufs.len() < MAX_SURFACES {
            let Some(b) = soft::Surface::new(w, h) else {
                self.cpu.tiles_scratch = hashes;
                return;
            };
            self.cpu.bufs.push(b);
            back = Some(self.cpu.bufs.len() - 1);
        }
        while back.is_none() && now.elapsed() < SURFACE_WAIT {
            std::thread::sleep(Duration::from_micros(250));
            back = pick(&self.cpu.bufs);
        }
        let back = back.unwrap_or_else(|| (0..self.cpu.bufs.len()).find(|i| Some(*i) != front).unwrap_or(0));
        bench::drawable(now.elapsed(), true, true);
        let mut buf = self.cpu.bufs.swap_remove(back);
        // `swap_remove` ha traído la última al sitio de la que se saca: se deshace al devolverla.
        let restore = |bufs: &mut Vec<soft::Surface>, buf: soft::Surface| {
            bufs.push(buf);
            let last = bufs.len() - 1;
            bufs.swap(back, last);
        };
        buf.set_volatile(false);
        // Solo se repintan las baldosas que han cambiado.
        let mut dirty_buf = std::mem::take(&mut self.cpu.dirty_scratch);
        let dmg = soft::damage_into(&mut dirty_buf, &buf.tiles, &hashes, cols);
        let changed = dmg.changed;
        if changed > 0 {
            let scene = self.scene(frame, clear);
            buf.with(|t| {
                soft::repaint(t, &dmg, &scene, cursor);
                if self.cpu.verify {
                    verify(t, &scene, cursor);
                }
            });
        }
        drop(dmg);
        self.cpu.dirty_scratch = dirty_buf;
        std::mem::swap(&mut buf.tiles, &mut hashes);
        self.cpu.tiles_scratch = hashes;
        // Aunque no se haya repintado nada en ella, se pone: tiene un frame distinto del que se ve.
        let scale = self.layer.contentsScale();
        // La colocación solo cambia con el tamaño, y entonces la capa empieza de cero.
        if !self.cpu.shown {
            self.place_overlays();
            self.cpu.layer.setFrame(NSRect::new(NSPoint::new(0.0, 0.0), CGSize::new(w as f64 / scale, h as f64 / scale)));
            self.cpu.layer.setHidden(false);
            bench::note("show_cpu");
        }
        buf.show_in(&self.cpu.layer);
        restore(&mut self.cpu.bufs, buf);
        if let Some(b) = front.and_then(|f| self.cpu.bufs.get_mut(f)) {
            b.idle_since = now;
        }
        self.cpu.front = back;
        self.cpu.shown = true;
        drop(txn);
        bench::cpu_frame(now.elapsed(), changed.div_ceil(cols.max(1)), back, self.cpu.bufs.len());
        // Muchos frames grandes seguidos: una ráfaga. El siguiente va por Metal.
        if changed * 2 > cols * h.div_ceil(soft::BAND) {
            if now.duration_since(self.cpu.big.0) > BIG_WINDOW {
                self.cpu.big = (now, 0);
            }
            self.cpu.big.1 += 1;
            if self.cpu.big.1 >= BIG_FRAMES && self.cpu.force.is_none() {
                self.cpu.big.1 = 0;
                self.cpu.metal_at = Some(now);
            }
        }
    }

    /// Una superficie de la CPU libre para pintar en ella con la GPU el frame que va por Metal
    /// (ver `hand_over`), con su textura. `None` si no hay (o son de otro tamaño).
    fn cover_target(&mut self, width: u32, height: u32) -> Option<(usize, Texture)> {
        let (w, h) = (width as usize, height as usize);
        if self.cpu.bufs.iter().any(|b| b.w != w || b.h != h) {
            return None;
        }
        let front = self.cpu.front;
        let mut free = (0..self.cpu.bufs.len()).find(|&i| i != front && !self.cpu.bufs[i].in_use());
        if free.is_none() && self.cpu.bufs.len() < COVER_SURFACES {
            self.cpu.bufs.push(soft::Surface::new(w, h)?);
            free = Some(self.cpu.bufs.len() - 1);
        }
        let Some(i) = free else {
            bench::note("relevo: sin superficie libre");
            return None;
        };
        let b = &mut self.cpu.bufs[i];
        b.set_volatile(false);
        // Lo que tenga pintado ya no es lo que dicen sus baldosas.
        b.tiles.clear();
        Some((i, b.texture(&self.gpu.device)?))
    }

    /// Un frame de Metal mientras se ve la capa de la CPU. Esa capa sigue encima `HANDOVER_COVER`
    /// enseñando los mismos frames, que la GPU pinta también en sus superficies (`cover`: la que
    /// tiene este; se espera a que acabe para ponérsela): así no hace falta saber cuándo tiene el
    /// compositor el primero de la capa de Metal, y la transición no se para mientras tanto.
    fn hand_over(&mut self, frame_cb: &CommandBuffer, cover: Option<(usize, CommandBuffer)>) {
        if !self.cpu.shown {
            return;
        }
        let now = Instant::now();
        let h = &mut self.cpu.handover;
        let since = *h.since.get_or_insert(now);
        h.first.get_or_insert_with(|| frame_cb.clone());
        h.frames += 1;
        h.stale = cover.is_none();
        if let Some((b, cb)) = cover.filter(|_| now.duration_since(since) < HANDOVER_COVER) {
            cb.waitUntilCompleted();
            self.cpu.bufs[b].touch();
            let txn = Transaction::new();
            self.cpu.bufs[b].show_in(&self.cpu.layer);
            drop(txn);
            if let Some(old) = self.cpu.bufs.get_mut(self.cpu.front) {
                old.idle_since = now;
            }
            self.cpu.front = b;
        }
        self.finish_handover();
    }

    /// Esconde la capa de la CPU cuando ha pasado `HANDOVER_COVER` desde que empezó a pintar
    /// Metal o, con la cubierta parada, `HANDOVER_LATCH` desde que acabó el primer frame de Metal.
    /// `false` si aún no (`trim` vuelve a mirar).
    fn finish_handover(&mut self) -> bool {
        let h = &self.cpu.handover;
        let Some(since) = h.since else { return true };
        let latched = h.stale
            && h.frames > self.layer.maximumDrawableCount()
            && h.first.as_ref().is_some_and(|cb| {
                cb.status() == MTLCommandBufferStatus::Completed
                    && CACurrentMediaTime() - cb.GPUEndTime() >= HANDOVER_LATCH.as_secs_f64()
            });
        if since.elapsed() < HANDOVER_COVER && !latched {
            return false;
        }
        let how = if latched { " (cubierta parada)" } else { "" };
        bench::note(&format!("relevo {:.1} ms{how}", since.elapsed().as_secs_f64() * 1e3));
        self.hide_cpu();
        true
    }

    /// Esconde la capa de la CPU (el frame va por Metal). Sus superficies se guardan sin que
    /// cuenten como memoria nuestra, para la vuelta.
    fn hide_cpu(&mut self) {
        self.cpu.handover = Handover::default();
        if !self.cpu.shown {
            return;
        }
        self.cpu.shown = false;
        bench::note("hide_cpu");
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.cpu.layer.setHidden(true);
        ffi::surface::clear_contents(&self.cpu.layer);
        CATransaction::commit();
        // Dejan de contar como memoria nuestra en `trim`, cuando el compositor las suelte.
        let now = Instant::now();
        for b in &mut self.cpu.bufs {
            b.tiles.clear();
            b.idle_since = now;
        }
    }

    /// Pruebas (`MIDTERM_RENDER=check`): compara el frame que acaba de pintar Metal con el mismo
    /// pintado por CPU y escribe cuántos píxeles no coinciden y por cuánto.
    fn check(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let metal = self.read_pixels(width, height);
        self.shoot_cpu(frame, width, height, clear);
        let (mut n, mut max) = (0u32, 0u8);
        for (i, (m, c)) in metal.chunks_exact(4).zip(self.cpu.shot.chunks_exact(4)).enumerate() {
            let d = m[0].abs_diff(c[2]).max(m[1].abs_diff(c[1])).max(m[2].abs_diff(c[0])).max(m[3].abs_diff(c[3]));
            if d > 0 && n < 4 {
                eprintln!("  ({}, {}): metal {:?}, cpu {:?}", i % width as usize, i / width as usize, &m[..3], [c[2], c[1], c[0]]);
            }
            n += (d > 0) as u32;
            max = max.max(d);
        }
        self.cpu.shot.clear();
        eprintln!("check: {n} distintos, max {max}");
    }

    /// Pruebas: el frame de las capturas, pintado por CPU.
    fn shoot_cpu(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let (w, h) = (width as usize, height as usize);
        let mut shot = std::mem::take(&mut self.cpu.shot);
        shot.clear();
        shot.resize(w * h * 4, 0);
        let mut t = soft::Target { px: &mut shot, stride: w * 4, w, h };
        soft::paint(&mut t, [0, 0, w, h], [0.0, 0.0], &self.scene(frame, clear), true, Sprites::Now);
        self.cpu.shot = shot;
    }

    /// Con la CPU pintando, la capa de Metal suelta los frames que guarda (unos 22 MB cada uno a
    /// pantalla completa; el último sigue debajo de la capa de la CPU): se le presentan frames de
    /// 1×1, uno por llamada, hasta que ha renovado todos sus drawables.
    fn park_metal(&mut self) {
        bench::note("park");
        self.cpu.metal_live -= 1;
        // Los command buffers de los últimos frames retienen sus drawables.
        for slot in &mut self.slots {
            slot.cb = None;
        }
        self.drawable_size = (1, 1);
        self.layer.setDrawableSize(CGSize::new(1.0, 1.0));
        if self.layer.presentsWithTransaction() {
            self.layer.setPresentsWithTransaction(false);
        }
        let (Some(d), Some(cb)) = (self.layer.nextDrawable(), self.gpu.queue.commandBuffer()) else { return };
        if let Some(enc) = cb.renderCommandEncoderWithDescriptor(&pass(&d.texture(), self.cpu.clear)) {
            enc.endEncoding();
        }
        cb.presentDrawable(ProtocolObject::from_ref(&*d));
        cb.commit();
    }

    /// Resumen de todo lo que se pinta en `area` (x, y, ancho, alto) con lo que dice el primer
    /// paso, `(cursor, sprites)`: con salida a tope y un indicador en la barra, casi ningún frame
    /// cambia su zona y así no se repintan sus pasos en cada uno.
    fn region_key(&self, frame: &Frame, area: [f32; 4], tiles: usize, (cursor, sprites): (bool, Sprites), clear: Color) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = GlyphHasher::default();
        let floats = |h: &mut GlyphHasher, v: &[f32]| v.iter().for_each(|f| h.write_u32(f.to_bits()));
        let [x0, y0, w, hh] = area;
        let (x1, y1) = (x0 + w, y0 + hh);
        floats(&mut h, &area);
        floats(&mut h, &clear.0);
        (tiles, cursor, self.layer.contentsScale().to_bits()).hash(&mut h);
        (self.epoch, self.image.as_ref().map(|(k, _)| *k)).hash(&mut h);
        for (i, l) in frame.layers.iter().enumerate() {
            if (i == L_CURSOR && !cursor) || l.bounds[0] >= x1 || l.bounds[2] <= x0 || l.bounds[1] >= y1 || l.bounds[3] <= y0 {
                continue;
            }
            for (data, stride) in [(&l.rects, RECT_STRIDE), (&l.glyphs, GLYPH_STRIDE)] {
                for inst in data.chunks_exact(stride) {
                    if inst[0] < x1 && inst[0] + inst[2] > x0 && inst[1] < y1 && inst[1] + inst[3] > y0 {
                        (i, stride).hash(&mut h);
                        floats(&mut h, inst);
                    }
                }
            }
        }
        if let Sprites::One(k, _) = sprites {
            if let Some(s) = frame.sprites.get(k) {
                (s.layer, s.step_ms).hash(&mut h);
                for &(a, b) in &frame.sprite_steps[s.steps.clone()] {
                    floats(&mut h, &frame.sprite_rects[a..b]);
                    a.wrapping_sub(b).hash(&mut h);
                }
            }
        }
        h.finish()
    }

    /// Manda el frame a la GPU y lo presenta. Por su cuenta, el drawable sale en el próximo
    /// refresco en el que esté listo, sin esperar a nadie: es lo que menos latencia da al
    /// teclear. Pero al cambiar de tamaño la ventana llega uno o dos refrescos tarde, y durante el
    /// zoom de macOS (que no deja correr el bucle de eventos) solo al final; entretanto se ve el
    /// frame anterior, pegado arriba a la izquierda, y luego todo salta. Con `sync` va en la
    /// misma transacción de Core Animation que el tamaño nuevo de la ventana, a costa de esperar
    /// aquí a que la GPU tenga el trabajo en cola.
    ///
    /// Mientras dura el redimensionado, los demás frames (lo que repinta la shell al cambiar de
    /// tamaño) también van sincronizados: mezclar los dos modos seguidos deja a veces la capa sin
    /// drawables libres y `nextDrawable` se queda esperando su segundo entero.
    fn submit(&mut self, cb: &CommandBuffer, drawable: Option<&ProtocolObject<dyn CAMetalDrawable>>, sync: bool) {
        let sync = sync && drawable.is_some();
        match drawable {
            Some(d) if sync => {
                cb.commit();
                // Presentado antes de estar en cola, Core Animation podría enseñarlo a medio pintar.
                cb.waitUntilScheduled();
                d.present();
            },
            Some(d) => {
                cb.presentDrawable(ProtocolObject::from_ref(d));
                cb.commit();
            },
            None => cb.commit(),
        }
        if self.capture {
            cb.waitUntilCompleted();
        }
    }

    /// Si el frame que se va a pintar con Metal sale con la transacción (ver `submit`), con la
    /// cola de `SYNC_TAIL`. Se pone en la capa antes de pedirle el drawable: el que se pide con
    /// la capa en el otro modo se presenta en ese, y uno suelto al pasar de la CPU a Metal llega
    /// después de que la transacción haya escondido la capa de la CPU.
    fn present_mode(&mut self, sync: bool) -> bool {
        if sync {
            self.synced_at = Some(Instant::now());
        }
        let sync = sync || self.synced_at.is_some_and(|t| t.elapsed() < SYNC_TAIL);
        if !self.capture && self.layer.presentsWithTransaction() != sync {
            self.layer.setPresentsWithTransaction(sync);
        }
        sync
    }

    /// Suelta la memoria que no hace falta cuando se deja de pintar. Devuelve cuándo volver a mirar.
    ///
    /// Pintando por CPU: a los `SPARE_AFTER`, la superficie que no está en pantalla deja de
    /// contar (unos 22 MB a pantalla completa) y, a los `PARK_AFTER` del último frame de Metal,
    /// su capa suelta el que enseñaba. Con Metal: tras `IDLE_TRIM`, la capa suelta los drawables
    /// de repuesto y se queda solo con el que se ve; el frame siguiente vuelve a ponerle su
    /// tamaño y pide otros.
    pub fn trim(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n: Instant| n.min(t)));
        if !self.finish_handover() {
            let h = &self.cpu.handover;
            let due = if h.stale { now + Duration::from_millis(2) } else { h.since.map_or(now, |t| t + HANDOVER_COVER) };
            at(due);
        }
        let front = self.cpu.shown.then_some(self.cpu.front);
        for (_, b) in self.cpu.bufs.iter_mut().enumerate().filter(|(i, b)| Some(*i) != front && !b.is_volatile()) {
            let due = b.idle_since + SPARE_AFTER;
            // Con la capa escondida ya no se enseña ninguna, aunque el compositor tarde en soltarlas.
            let hidden = front.is_none() && now >= due + Duration::from_millis(100);
            if now >= due && (hidden || !b.in_use()) {
                b.set_volatile(true);
                bench::note(if b.is_volatile() { "volátil" } else { "volátil: no se pudo" });
            }
            if !b.is_volatile() {
                at(due.max(now + Duration::from_millis(10)));
            }
        }
        if self.cpu.shown {
            if self.cpu.metal_live > 0 {
                if now >= self.cpu.park_at {
                    self.park_metal();
                    // Espaciados, para que cada uno llegue a la pantalla.
                    self.cpu.park_at = now + Duration::from_millis(100);
                    if self.cpu.metal_live == 0 {
                        // Al terminar de aparcar Metal, suelta buffers de instancias grandes.
                        for slot in &mut self.slots {
                            if slot.buf.as_ref().is_some_and(|b| b.length() > 256 * 1024) {
                                slot.buf = None;
                            }
                        }
                    }
                }
                if self.cpu.metal_live > 0 {
                    at(self.cpu.park_at);
                }
            }
            return next;
        }
        if self.cpu.unsettled {
            at(self.cpu.metal_at.unwrap_or(now) + SETTLE_AFTER);
        }
        if let Some(last) = self.last_draw {
            let due = last + IDLE_TRIM;
            if now < due {
                at(due);
            } else {
                self.last_draw = None;
                self.drawable_size = (1, 1);
                self.layer.setDrawableSize(CGSize::new(1.0, 1.0));
            }
        }
        next
    }

    /// True, una vez, cuando ha pasado `SETTLE_AFTER` desde el último frame de una ráfaga pintada
    /// con Metal: hay que pedir otro, que irá por CPU.
    pub fn settle(&mut self) -> bool {
        let due = self.cpu.unsettled && self.cpu.metal_at.is_some_and(|t| t.elapsed() >= SETTLE_AFTER);
        if due {
            self.cpu.unsettled = false;
            bench::note("settle");
        }
        due
    }

    /// Lee el último frame (para capturas de prueba): RGBA, fila de arriba primero.
    pub fn read_pixels(&self, width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        let mut buf = vec![0u8; w * h * 4];
        if self.cpu.shot.len() == buf.len() {
            buf.copy_from_slice(&self.cpu.shot);
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2); // BGRA → RGBA
            }
            return buf;
        }
        let Some(tex) = self.shot.as_ref().filter(|t| t.width() == w && t.height() == h) else { return buf };
        ffi::metal::read_texture(tex, [0, 0, w, h], &mut buf);
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA → RGBA
        }
        buf
    }
}

/// Pruebas (`MIDTERM_RENDER=verify`): pinta el frame entero aparte y escribe cuántos píxeles de
/// `t`, que se ha repintado por zonas, no coinciden.
fn verify(t: &soft::Target, scene: &soft::Scene, cursor: bool) {
    let mut full = vec![0u8; t.w * t.h * 4];
    let mut whole = soft::Target { px: &mut full, stride: t.w * 4, w: t.w, h: t.h };
    soft::paint(&mut whole, [0, 0, t.w, t.h], [0.0, 0.0], scene, cursor, Sprites::None);
    let mut n = 0usize;
    for (y, row) in full.chunks_exact(t.w * 4).enumerate() {
        n += row.chunks_exact(4).zip(t.row(y).chunks_exact(4)).filter(|(a, b)| a != b).count();
    }
    eprintln!("verify: {n} distintos");
}

/// Pasada que pinta en `target` desde `clear`.
fn pass(target: &ProtocolObject<dyn MTLTexture>, clear: Color) -> Retained<MTLRenderPassDescriptor> {
    let pass = MTLRenderPassDescriptor::renderPassDescriptor();
    let att = ffi::metal::pass_color(&pass);
    att.setTexture(Some(target));
    att.setLoadAction(MTLLoadAction::Clear);
    att.setStoreAction(MTLStoreAction::Store);
    let a = clear.0[3].clamp(0.0, 1.0) as f64;
    att.setClearColor(MTLClearColor {
        red: clear.0[0] as f64 * a,
        green: clear.0[1] as f64 * a,
        blue: clear.0[2] as f64 * a,
        alpha: a,
    });
    pass
}

/// Tiempo de Core Animation del instante `t` (los dos cuentan desde el arranque del sistema).
fn media_time(t: Instant) -> f64 {
    CACurrentMediaTime() - t.elapsed().as_secs_f64()
}

fn numbers(v: impl Iterator<Item = f64>) -> Retained<NSArray<NSNumber>> {
    NSArray::from_retained_slice(&v.map(NSNumber::numberWithDouble).collect::<Vec<_>>())
}

/// El parpadeo del cursor (`crate::blink`) como animación de su opacidad, contado desde `epoch`.
fn blink_animation(epoch: Instant) -> Retained<CAKeyframeAnimation> {
    use crate::blink::{CYCLES, KEYFRAMES, PERIOD_MS, STEPS};
    let a = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    if crate::anim::off() {
        // Sin animaciones, de un valor al siguiente sin fundidos (un instante más que valores).
        ffi::quartz::set_numbers(&a, &numbers(STEPS.iter().map(|&(_, v)| v as f64)));
        let times = STEPS.iter().map(|&(ms, _)| ms as f64 / PERIOD_MS as f64).chain([1.0]);
        a.setKeyTimes(Some(&numbers(times)));
        a.setCalculationMode(ffi::quartz::discrete());
        a.setDuration(PERIOD_MS as f64 / 1000.0);
        a.setRepeatCount(CYCLES as f32);
        a.setBeginTime(media_time(epoch));
        return a;
    }
    let values = numbers(KEYFRAMES.iter().map(|&(_, v)| v as f64));
    ffi::quartz::set_numbers(&a, &values);
    a.setKeyTimes(Some(&numbers(KEYFRAMES.iter().map(|&(ms, _)| ms as f64 / PERIOD_MS as f64))));
    // Los fundidos, con la misma curva suave que el resto de la app (3x² − 2x³).
    let smooth = CAMediaTimingFunction::functionWithControlPoints(1.0 / 3.0, 0.0, 2.0 / 3.0, 1.0);
    let linear = CAMediaTimingFunction::functionWithControlPoints(0.0, 0.0, 1.0, 1.0);
    let curves: Vec<_> =
        KEYFRAMES.windows(2).map(|w| if w[0].1 != w[1].1 { smooth.clone() } else { linear.clone() }).collect();
    a.setTimingFunctions(Some(&NSArray::from_retained_slice(&curves)));
    a.setDuration(PERIOD_MS as f64 / 1000.0);
    a.setRepeatCount(CYCLES as f32);
    a.setBeginTime(media_time(epoch));
    a
}

/// Va enseñando uno tras otro los `n` pasos de una tira, uno cada `step_ms`, desde `epoch`.
fn strip_animation(n: usize, step_ms: u64, epoch: Instant) -> Retained<CAKeyframeAnimation> {
    let a = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("contentsRect")));
    let w = 1.0 / n as f64;
    let tiles: Vec<_> = (0..n).map(|k| NSValue::new(NSRect::new(NSPoint::new(k as f64 * w, 0.0), CGSize::new(w, 1.0)))).collect();
    ffi::quartz::set_rects(&a, &NSArray::from_retained_slice(&tiles));
    a.setKeyTimes(Some(&numbers((0..=n).map(|k| k as f64 / n as f64))));
    a.setCalculationMode(ffi::quartz::discrete());
    a.setDuration((n as u64 * step_ms) as f64 / 1000.0);
    a.setRepeatCount(f32::INFINITY);
    a.setBeginTime(media_time(epoch));
    a
}

/// Medidas para el banco de pruebas (`scripts/bench`), a stderr; solo con la feature `bench`.
/// Con `MIDTERM_BENCH_FRAMES`, cada segundo con frames: los presentados, la espera máxima y total
/// para conseguir dónde pintar, las veces que no hubo y cuántos fueron por CPU. Con
/// `MIDTERM_BENCH_FRAMES=2`, además una línea por frame de CPU (con las baldosas repintadas,
/// contadas en filas enteras: `bandas`) y las notas del renderer.
#[cfg(feature = "bench")]
mod bench {
    use std::cell::Cell;
    use std::time::{Duration, Instant};
    thread_local! {
        static ST: Cell<(Option<Instant>, u32, Duration, Duration, u32)> = const { Cell::new((None, 0, Duration::ZERO, Duration::ZERO, 0)) };
        static LEVEL: u8 = std::env::var("MIDTERM_BENCH_FRAMES").ok().map_or(0, |v| if v == "2" { 2 } else { 1 });
        static CPU: Cell<u32> = const { Cell::new(0) };
    }
    pub fn note(what: &str) {
        if LEVEL.with(|l| *l) == 2 {
            eprintln!("nota {what}");
        }
    }
    pub fn metal_frame(took: Duration) {
        if LEVEL.with(|l| *l) == 2 {
            eprintln!("metal_frame ms {:.3}", took.as_secs_f64() * 1e3);
        }
    }
    pub fn cpu_frame(took: Duration, bands: usize, buf: usize, bufs: usize) {
        if LEVEL.with(|l| *l) == 2 {
            eprintln!("cpu_frame ms {:.3} bandas {bands} buf {buf}/{bufs}", took.as_secs_f64() * 1e3);
        }
    }
    pub fn drawable(wait: Duration, ok: bool, cpu: bool) {
        if LEVEL.with(|l| *l) == 0 {
            return;
        }
        if cpu {
            CPU.with(|c| c.set(c.get() + 1));
        }
        ST.with(|st| {
            let (t, mut n, mut max, mut sum, mut none) = st.get();
            let t = t.unwrap_or_else(Instant::now);
            n += ok as u32;
            none += !ok as u32;
            max = max.max(wait);
            sum += wait;
            if t.elapsed() >= Duration::from_secs(1) {
                eprintln!(
                    "frames {n} wait_max_ms {:.2} wait_sum_ms {:.1} none {none} dt_ms {:.0} cpu {}",
                    max.as_secs_f64() * 1e3,
                    sum.as_secs_f64() * 1e3,
                    t.elapsed().as_secs_f64() * 1e3,
                    CPU.with(|c| c.replace(0))
                );
                st.set((Some(Instant::now()), 0, Duration::ZERO, Duration::ZERO, 0));
            } else {
                st.set((Some(t), n, max, sum, none));
            }
        });
    }
}

#[cfg(not(feature = "bench"))]
mod bench {
    use std::time::Duration;
    #[inline(always)]
    pub fn note(_: &str) {}
    #[inline(always)]
    pub fn metal_frame(_: Duration) {}
    #[inline(always)]
    pub fn cpu_frame(_: Duration, _: usize, _: usize, _: usize) {}
    #[inline(always)]
    pub fn drawable(_: Duration, _: bool, _: bool) {}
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
        let area: f32 = r.chunks_exact(RECT_STRIDE).map(|q| q[2] * q[3]).sum();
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
