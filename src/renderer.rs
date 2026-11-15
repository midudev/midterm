//! Renderizado con Metal: rectángulos y glifos instanciados, en capas, sobre un `CAMetalLayer`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::hash::{BuildHasherDefault, Hasher};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crossfont::BitmapBuffer;
use objc2::encode::{Encoding, RefEncode};
use objc2::{class, msg_send};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_foundation::{NSSize as CGSize, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLSize, MTLStorageMode, MTLStoreAction,
    MTLTexture, MTLTextureDescriptor, MTLTextureUsage, MTLViewport,
};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSValue};
use objc2_quartz_core::{
    kCAAnimationDiscrete, kCAGravityTopLeft, CACurrentMediaTime, CAKeyframeAnimation, CALayer, CAMediaTiming,
    CAMediaTimingFunction, CAMetalDrawable, CAMetalLayer, CATransaction,
};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use crate::agents::Agent;
use crate::config::Color;
use crate::font::Fonts;
use crate::icons::Icon;

const RECT_STRIDE: usize = 9; // x y w h r g b a radio
const GLYPH_STRIDE: usize = 14; // x y w h u0 v0 u1 v1 r g b a kind a_derecha
const MAX_ATLAS: i32 = 4096;
/// Estilo reservado en la caché de glifos para los iconos (los de texto usan 0–3).
const ICON_STYLE: u8 = 0xFF;
/// Estilos de los logos de los agentes: la parte que se tiñe y la que tiene color propio.
const LOGO_INK_STYLE: u8 = 0xFE;
const LOGO_COLOR_STYLE: u8 = 0xFD;
/// Frames que pueden estar en vuelo a la vez (los mismos que drawables tiene la capa).
const SLOTS: usize = 3;
/// Tras un frame sincronizado con el cambio de tamaño, los que lo siguen durante este tiempo
/// también lo van (ver `Renderer::submit`).
const SYNC_TAIL: Duration = Duration::from_millis(250);
/// Sin frames durante este tiempo, la capa suelta los drawables que no se ven (`Renderer::trim`).
const IDLE_TRIM: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct Layer {
    rects: Vec<f32>,
    glyphs: Vec<f32>,
}

/// Una lista de capas que se dibujan en orden: en cada capa, primero rectángulos y luego texto.
pub struct Frame {
    pub layers: [Layer; 6],
    /// Celda (x, y, ancho, alto en píxeles) del cursor que hay en `L_CURSOR`.
    pub cursor_cell: Option<[f32; 4]>,
    /// Desde cuándo cuenta el ciclo de parpadeo del cursor, si ya lo lleva Core Animation (ver
    /// `crate::blink`). Con `None` el cursor va fijo en el frame.
    pub blink: Option<Instant>,
    /// Desde cuándo cuentan los pasos de los dibujos animados (`Frame::begin_sprite`).
    pub sprite_epoch: Option<Instant>,
    sprites: Vec<Sprite>,
    /// Inicio y fin, en `sprite_rects`, de los rectángulos de cada paso.
    sprite_steps: Vec<(usize, usize)>,
    sprite_rects: Vec<f32>,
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

impl Frame {
    pub fn new() -> Frame {
        Frame {
            layers: Default::default(),
            cursor_cell: None,
            blink: None,
            sprite_epoch: None,
            sprites: Vec::new(),
            sprite_steps: Vec::new(),
            sprite_rects: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        for l in &mut self.layers {
            l.rects.clear();
            l.glyphs.clear();
        }
        self.cursor_cell = None;
        self.blink = None;
        self.sprite_epoch = None;
        self.sprites.clear();
        self.sprite_steps.clear();
        self.sprite_rects.clear();
    }

    /// Empieza un dibujo animado de la capa `layer` en `rect` (píxeles), con un paso cada
    /// `step_ms` contados desde `sprite_epoch`; `now` es el que toca ahora. Sus pasos se añaden
    /// con `sprite_step` y `sprite_rounded`.
    pub fn begin_sprite(&mut self, layer: usize, rect: [f32; 4], step_ms: u64, now: usize) {
        let at = self.sprite_steps.len();
        self.sprites.push(Sprite { layer, rect, steps: at..at, step_ms, now });
    }

    /// Empieza el paso siguiente del último dibujo animado.
    pub fn sprite_step(&mut self) {
        let at = self.sprite_rects.len();
        self.sprite_steps.push((at, at));
        if let Some(s) = self.sprites.last_mut() {
            s.steps.end = self.sprite_steps.len();
        }
    }

    /// Rectángulo redondeado (como `rounded`) en el paso actual del último dibujo animado.
    #[allow(clippy::too_many_arguments)]
    pub fn sprite_rounded(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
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
        self.layers[layer].rects.extend_from_slice(&[x, y, w, h, c.0[0], c.0[1], c.0[2], c.0[3], 0.0]);
    }

    /// Rectángulo con esquinas redondeadas (radio en píxeles), con antialiasing.
    #[allow(clippy::too_many_arguments)]
    pub fn rounded(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, radius: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
            return;
        }
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        self.layers[layer].rects.extend_from_slice(&[x, y, w, h, c.0[0], c.0[1], c.0[2], c.0[3], r]);
    }

    /// La imagen subida con `Renderer::set_image`, estirada a `w`×`h`.
    pub fn image(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.layers[layer].glyphs.extend_from_slice(&[x, y, w, h, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, alpha, 2.0, alpha]);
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
        self.layers[layer].glyphs.extend_from_slice(&[
            gx, gy, g.w, g.h, g.uv[0], g.uv[1], g.uv[2], g.uv[3], c.0[0], c.0[1], c.0[2], a0, kind, a1,
        ]);
    }

    /// Glifo girado 90° a la derecha, para texto que baja: `baseline_x` es la línea base
    /// (vertical; el glifo crece hacia la derecha) y `pen_y`, donde empieza el carácter.
    pub fn glyph_rotated(&mut self, layer: usize, g: &GlyphEntry, baseline_x: f32, pen_y: f32, c: Color) {
        let gx = baseline_x + g.top - g.h;
        let gy = pen_y + g.left;
        let kind = if g.color { 5.0 } else { 4.0 };
        self.layers[layer].glyphs.extend_from_slice(&[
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
            let att = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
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
        let desc = unsafe {
            MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(format, w, h, false)
        };
        desc.setUsage(usage);
        // Memoria unificada: la CPU escribe en la textura sin copias intermedias.
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&desc)
    }
}

/// Copia `data` (filas seguidas, de arriba abajo) a la zona `x, y, w, h` de la textura.
fn write_texture(tex: &ProtocolObject<dyn MTLTexture>, x: usize, y: usize, w: usize, h: usize, bpp: usize, data: &[u8]) {
    assert!(data.len() >= w * h * bpp);
    let region = MTLRegion { origin: MTLOrigin { x, y, z: 0 }, size: MTLSize { width: w, height: h, depth: 1 } };
    let bytes = NonNull::new(data.as_ptr() as *mut c_void).expect("datos");
    // SAFETY: `data` cubre la región entera y la textura es Shared.
    unsafe { tex.replaceRegion_mipmapLevel_withBytes_bytesPerRow(region, 0, bytes, w * bpp) };
}

struct Atlas {
    tex: Texture,
    size: i32,
    rgba: bool,
    x: i32,
    y: i32,
    row_h: i32,
}

impl Atlas {
    fn new(gpu: &Gpu, size: i32, rgba: bool) -> Atlas {
        let format = if rgba { MTLPixelFormat::RGBA8Unorm } else { MTLPixelFormat::R8Unorm };
        let tex = gpu.texture(format, size as usize, size as usize, MTLTextureUsage::ShaderRead).expect("textura");
        Atlas { tex, size, rgba, x: 1, y: 1, row_h: 0 }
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
        write_texture(&self.tex, x as usize, y as usize, w as usize, h as usize, bpp, data);
        let s = self.size as f32;
        Some([x as f32 / s, y as f32 / s, (x + w) as f32 / s, (y + h) as f32 / s])
    }

    /// Duplica el tamaño (hasta MAX_ATLAS) o, si ya es máximo, vacía el atlas.
    fn grow_or_reset(&mut self, gpu: &Gpu) {
        *self = Atlas::new(gpu, (self.size * 2).min(MAX_ATLAS), self.rgba);
    }
}

/// `CGColorRef`, para pasárselo a la capa.
#[repr(C)]
struct CGColor {
    _private: [u8; 0],
}

// SAFETY: es la codificación de `CGColorRef` en Objective-C.
unsafe impl RefEncode for CGColor {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGColor", &[]));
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
    view: Retained<AnyObject>,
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
}

/// Una capa Metal pequeña encima de la principal. Se pinta en los frames (lo que hay en su zona,
/// más lo que se anima) y Core Animation le aplica la animación: el parpadeo (opacidad) o qué
/// paso de la tira se ve. Así, lo que solo se mueve no pide frames: con frames periódicos, el
/// driver de Metal retiene unos 200 MB que suelta a los pocos segundos de dejar de pintar.
struct Overlay {
    layer: Retained<CAMetalLayer>,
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

/// Dónde empieza cada lista en el buffer de instancias: rectángulos y glifos de cada capa y
/// los rectángulos de los dibujos animados.
struct Offsets {
    layers: [(usize, usize); 6],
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
        let RawWindowHandle::AppKit(handle) = window.window_handle().map_err(|e| e.to_string())?.as_raw() else {
            return Err("not an AppKit window".into());
        };
        let size = window.inner_size();
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&gpu.device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setDrawableSize(CGSize::new(size.width as f64, size.height as f64));
        layer.setContentsScale(window.scale_factor());
        // Al redimensionar, el último frame se queda arriba a la izquierda en vez de estirarse.
        layer.setContentsGravity(unsafe { kCAGravityTopLeft });
        layer.setOpaque(false);
        // SAFETY: la vista es un NSView vivo mientras exista la ventana.
        let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<AnyObject>()) }.ok_or("no NSView")?;
        unsafe {
            let _: () = msg_send![&*view, setLayer: &*layer];
            let _: () = msg_send![&*view, setWantsLayer: true];
            // NSViewLayerContentsPlacementTopLeft
            let _: () = msg_send![&*view, setLayerContentsPlacement: 11isize];
        }
        let mask = Atlas::new(&gpu, 1024, false);
        let color = Atlas::new(&gpu, 256, true);
        let overlays = CALayer::new();
        layer.addSublayer(&overlays);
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
            capture: std::env::var_os("MIDTERM_SCREENSHOT_NOW").is_some(),
            shot: None,
            synced_at: None,
            overlays,
            cursor_overlay: None,
            sprite_overlays: Vec::new(),
            last_draw: None,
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
        // SAFETY: la vista, su ventana y su pantalla viven mientras exista la ventana, y esto
        // corre en el hilo principal.
        unsafe {
            let window: *mut AnyObject = msg_send![&*self.view, window];
            let Some(window) = window.as_ref() else { return };
            let screen: *mut AnyObject = msg_send![window, screen];
            let key = (c.0, screen as usize);
            if self.backdrop.get() == Some(key) {
                return;
            }
            self.backdrop.set(Some(key));
            // En el espacio de color de la pantalla, igual que lo que pinta Metal (la capa no
            // tiene uno propio): en sRGB el borde se notaría en pantallas P3.
            let [r, g, b, a] = c.0.map(|v| v.clamp(0.0, 1.0) as f64);
            let space: *mut AnyObject = match screen.as_ref() {
                Some(s) => msg_send![s, colorSpace],
                None => std::ptr::null_mut(),
            };
            let color: Option<Retained<AnyObject>> = match space.as_ref() {
                Some(space) => {
                    let comps = [r, g, b, a];
                    msg_send![class!(NSColor), colorWithColorSpace: space, components: comps.as_ptr(), count: 4isize]
                }
                None => msg_send![class!(NSColor), colorWithSRGBRed: r, green: g, blue: b, alpha: a],
            };
            let Some(color) = color else { return };
            let cg: *const CGColor = msg_send![&*color, CGColor];
            // Sin la animación implícita de Core Animation: el cambio de tema es instantáneo.
            let _: () = msg_send![class!(CATransaction), begin];
            let _: () = msg_send![class!(CATransaction), setDisableActions: true];
            let _: () = msg_send![&*self.layer, setBackgroundColor: cg];
            let _: () = msg_send![class!(CATransaction), commit];
            // Translúcida, winit deja la ventana sin fondo: con él se vería dos veces.
            if self.layer.isOpaque() {
                let _: () = msg_send![window, setBackgroundColor: &*color];
            }
        }
    }

    /// Vacía la caché de glifos (cambio de fuente, tamaño o escala).
    pub fn clear_glyphs(&mut self) {
        self.cache.clear();
        // Texturas nuevas: los frames en vuelo siguen leyendo las de antes.
        self.mask = Atlas::new(&self.gpu, self.mask.size, false);
        self.color = Atlas::new(&self.gpu, self.color.size, true);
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
        let (data, color) = match &g.buffer {
            BitmapBuffer::Rgb(buf) => {
                let mut out = Vec::with_capacity((g.width * g.height) as usize);
                for px in buf.chunks_exact(3) {
                    out.push(px[0].max(px[1]).max(px[2]));
                }
                (out, false)
            },
            BitmapBuffer::Rgba(buf) => (buf.clone(), true),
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

    /// Logo de un agente de `size` px de lado: la parte que se tiñe con el color del título y la
    /// que tiene color propio (puede faltar cualquiera de las dos). Se dibujan una encima de
    /// otra, como los iconos, con la parte superior como línea base.
    pub fn logo(&mut self, agent: Agent, size: u32) -> (Option<GlyphEntry>, Option<GlyphEntry>) {
        let c = agent.cache_key(size);
        let keys = [(c, LOGO_INK_STYLE), (c, LOGO_COLOR_STYLE)];
        let cached = keys.map(|k| self.cache.get(&k).copied());
        if let [Some(ink), Some(own)] = cached {
            return (ink, own);
        }
        let art = crate::logos::rasterize(crate::logos::of(agent), size);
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
        write_texture(&tex, 0, 0, w, h, 4, rgba);
        self.image = Some((key, tex));
    }

    /// Sube un bitmap al atlas que toque; si no cabe, lo agranda (o lo vacía) y reintenta.
    fn upload(&mut self, color: bool, w: i32, h: i32, data: &[u8]) -> Option<[f32; 4]> {
        let atlas = if color { &mut self.color } else { &mut self.mask };
        match atlas.insert(w, h, data) {
            Some(uv) => Some(uv),
            None => {
                atlas.grow_or_reset(&self.gpu);
                self.cache.retain(|_, e| e.map(|e| e.color != color).unwrap_or(true));
                self.atlas_reset = true;
                atlas.insert(w, h, data)
            },
        }
    }

    /// Dibuja el frame y lo presenta: por su cuenta en el próximo refresco de la pantalla o, con
    /// `sync` (al cambiar de tamaño la ventana), junto con el tamaño nuevo (ver `submit`). False
    /// si no había drawable libre (hay que volver a intentarlo).
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color, sync: bool) -> bool {
        self.last_draw = Some(Instant::now());
        // Buffer de instancias: uno por frame en vuelo, para no pisar lo que aún lee la GPU.
        let mut slot = std::mem::take(&mut self.slots[self.next_slot]);
        if let Some(cb) = slot.cb.take() {
            let status = cb.status();
            if status != MTLCommandBufferStatus::Completed && status != MTLCommandBufferStatus::Error {
                cb.waitUntilCompleted();
            }
        }
        let offsets = self.fill(&mut slot, frame);
        self.set_backdrop(clear);
        let encoded = self.encode(&slot, frame, &offsets, width, height, clear);
        let presented = encoded.is_some();
        if let Some((cb, drawable)) = encoded {
            self.submit(&cb, drawable.as_deref(), sync);
            slot.cb = Some(cb);
        }
        self.slots[self.next_slot] = slot;
        self.next_slot = (self.next_slot + 1) % SLOTS;
        presented
    }

    /// Copia las instancias de todas las capas al buffer del slot. Devuelve dónde empieza cada
    /// lista.
    fn fill(&self, slot: &mut Slot, frame: &Frame) -> Offsets {
        let align = |n: usize| n.next_multiple_of(256);
        let mut offsets = Offsets { layers: [(0, 0); 6], sprites: 0 };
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
        let base = buf.contents().as_ptr().cast::<u8>();
        let lists = frame.layers.iter().zip(&offsets.layers).flat_map(|(l, &(r, g))| [(&l.rects, r), (&l.glyphs, g)]);
        for (data, off) in lists.chain([(&frame.sprite_rects, offsets.sprites)]) {
            // SAFETY: el buffer tiene `total` bytes y ningún frame en vuelo lo usa.
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), base.add(off), data.len() * 4);
            }
        }
        offsets
    }

    /// Graba el frame en un command buffer, aún sin mandarlo, con el drawable en el que pinta
    /// (ninguno en las capturas). `None` si no había drawable libre.
    fn encode(
        &mut self,
        slot: &Slot,
        frame: &Frame,
        offsets: &Offsets,
        width: u32,
        height: u32,
        clear: Color,
    ) -> Option<(CommandBuffer, Option<Drawable>)> {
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
            let d = self.layer.nextDrawable()?;
            (d.texture(), Some(d))
        };
        let cb = self.gpu.queue.commandBuffer()?;
        // Translúcida, el fondo ya lo pone la capa debajo del frame (ver `set_backdrop`); si
        // también se limpiara con él, se vería dos veces. Las capturas no tienen capa debajo.
        let clear = if self.capture || self.layer.isOpaque() { clear } else { Color([0.0; 4]) };
        // Lo que se anima va en sus capas; en las capturas, en el frame.
        let (cursor, sprites) =
            if self.capture { (true, Sprites::Now) } else { (!self.paint_overlays(&cb, slot, frame, offsets, clear), Sprites::None) };
        let enc = cb.renderCommandEncoderWithDescriptor(&pass(&target, clear))?;
        self.draw_layers(&enc, slot, frame, offsets, [width as f32, height as f32, 0.0, 0.0], cursor, sprites);
        enc.endEncoding();
        Some((cb, drawable))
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
        unsafe {
            let vp = NonNull::new(vp.as_ptr() as *mut c_void).expect("viewport");
            enc.setVertexBytes_length_atIndex(vp, 4 * 4, 1);
            enc.setFragmentTexture_atIndex(Some(&self.mask.tex), 0);
            enc.setFragmentTexture_atIndex(Some(&self.color.tex), 1);
            // Sin imagen se enlaza otra textura cualquiera: el shader solo la lee con kind 2.
            let image = self.image.as_ref().map_or(&self.color.tex, |(_, t)| t);
            enc.setFragmentTexture_atIndex(Some(image), 2);
        }
        let draw = |pipe: &Pipeline, off: usize, n: usize| {
            if n == 0 {
                return;
            }
            enc.setRenderPipelineState(pipe);
            unsafe {
                enc.setVertexBuffer_offset_atIndex(Some(buf), off, 0);
                enc.drawPrimitives_vertexStart_vertexCount_instanceCount(MTLPrimitiveType::TriangleStrip, 0, 4, n);
            }
        };
        for (i, (l, &(r, g))) in frame.layers.iter().zip(&offsets.layers).enumerate() {
            if i == L_CURSOR && !cursor {
                continue;
            }
            draw(&self.gpu.rect_pipe, r, l.rects.len() / RECT_STRIDE);
            for (k, s) in frame.sprites.iter().enumerate().filter(|(_, s)| s.layer == i) {
                let step = match sprites {
                    Sprites::Now => s.now,
                    Sprites::One(j, step) if j == k => step,
                    _ => continue,
                };
                if let Some(&(a, b)) = frame.sprite_steps[s.steps.clone()].get(step) {
                    draw(&self.gpu.rect_pipe, offsets.sprites + a * 4, (b - a) / RECT_STRIDE);
                }
            }
            draw(&self.gpu.glyph_pipe, g, l.glyphs.len() / GLYPH_STRIDE);
        }
    }

    /// Pone al día las capas que anima Core Animation (ver `Overlay`) y graba en `cb` lo que
    /// llevan. Devuelve true si el cursor va en la suya (y entonces no en el frame).
    fn paint_overlays(&mut self, cb: &CommandBuffer, slot: &Slot, frame: &Frame, offsets: &Offsets, clear: Color) -> bool {
        let idle = self.cursor_overlay.is_none() && self.sprite_overlays.is_empty();
        if idle && frame.blink.is_none() && frame.sprites.is_empty() {
            return false;
        }
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.overlays.setFrame(self.layer.bounds());
        // Con la y hacia abajo, como en el frame (AppKit puede haber volteado ya la de la vista).
        self.overlays.setGeometryFlipped(!self.layer.isGeometryFlipped());
        let mut cursor = false;
        if let (Some(epoch), Some(cell)) = (frame.blink, frame.cursor_cell) {
            let mut ov = self.cursor_overlay.take().unwrap_or_else(|| self.new_overlay());
            if self.paint_overlay(&mut ov, cb, (slot, frame, offsets), clear, cell, 1, |_| (true, Sprites::None)) {
                if ov.anim != Some((epoch, 0, 0)) {
                    ov.layer.addAnimation_forKey(&blink_animation(epoch), Some(&NSString::from_str("blink")));
                    ov.anim = Some((epoch, 0, 0));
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
            if !self.paint_overlay(&mut ovs[i], cb, (slot, frame, offsets), clear, rect, n, |k| (!cursor, Sprites::One(i, k))) {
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

    fn new_overlay(&self) -> Overlay {
        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&self.gpu.device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        layer.setOpaque(false);
        self.overlays.addSublayer(&layer);
        Overlay { layer, anim: None, painted: None }
    }

    /// Pinta en `ov` la zona `rect` (píxeles) del frame `tiles` veces, una al lado de otra, con lo
    /// que diga `tile` para cada una, y la pone encima de esa zona; si allí no ha cambiado nada,
    /// no hace falta. False si no tenía drawable.
    #[allow(clippy::too_many_arguments)]
    fn paint_overlay(
        &self,
        ov: &mut Overlay,
        cb: &CommandBuffer,
        (slot, frame, offsets): (&Slot, &Frame, &Offsets),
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
        let size = CGSize::new(w as f64 * tiles as f64, h as f64);
        if ov.layer.drawableSize() != size {
            ov.layer.setDrawableSize(size);
        }
        if ov.layer.contentsScale() != scale {
            ov.layer.setContentsScale(scale);
        }
        let (px, py, pw, ph) = (x as f64 / scale, y as f64 / scale, w as f64 / scale, h as f64 / scale);
        ov.layer.setFrame(NSRect::new(NSPoint::new(px, py), CGSize::new(pw, ph)));
        let Some(d) = ov.layer.nextDrawable() else { return false };
        let Some(enc) = cb.renderCommandEncoderWithDescriptor(&pass(&d.texture(), clear)) else { return false };
        for k in 0..tiles {
            let (cursor, sprites) = tile(k);
            let (w, h) = (w as f64, h as f64);
            enc.setViewport(MTLViewport { originX: k as f64 * w, originY: 0.0, width: w, height: h, znear: 0.0, zfar: 1.0 });
            self.draw_layers(&enc, slot, frame, offsets, [w as f32, h as f32, x, y], cursor, sprites);
        }
        enc.endEncoding();
        cb.presentDrawable(ProtocolObject::from_ref(&*d));
        ov.painted = Some(key);
        true
    }

    /// Resumen de todo lo que se pinta en `area` (x, y, ancho, alto) con lo que dice el primer
    /// paso, `(cursor, sprites)`: con salida a tope y un indicador en la barra, casi ningún frame
    /// cambia su zona y así no se repintan sus pasos en cada uno.
    fn region_key(&self, frame: &Frame, area: [f32; 4], tiles: usize, (cursor, sprites): (bool, Sprites), clear: Color) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let floats = |h: &mut std::collections::hash_map::DefaultHasher, v: &[f32]| v.iter().for_each(|f| f.to_bits().hash(h));
        let [x0, y0, w, hh] = area;
        let (x1, y1) = (x0 + w, y0 + hh);
        floats(&mut h, &area);
        floats(&mut h, &clear.0);
        (tiles, cursor, self.layer.contentsScale().to_bits()).hash(&mut h);
        (Retained::as_ptr(&self.mask.tex), Retained::as_ptr(&self.color.tex), self.image.as_ref().map(|(k, _)| *k)).hash(&mut h);
        for (i, l) in frame.layers.iter().enumerate() {
            if i == L_CURSOR && !cursor {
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
        if sync {
            self.synced_at = Some(Instant::now());
        }
        let tail = self.synced_at.is_some_and(|t| t.elapsed() < SYNC_TAIL);
        let sync = (sync || tail) && drawable.is_some();
        if self.layer.presentsWithTransaction() != sync {
            self.layer.setPresentsWithTransaction(sync);
        }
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

    /// Tras `IDLE_TRIM` sin pintar, la capa suelta los drawables de repuesto (unos 22 MB cada
    /// uno a pantalla completa): se queda solo con el que se ve, que no cambia. El frame siguiente
    /// vuelve a ponerle su tamaño y pide otros. Devuelve cuándo volver a mirar.
    pub fn trim(&mut self) -> Option<Instant> {
        let due = self.last_draw? + IDLE_TRIM;
        if Instant::now() < due {
            return Some(due);
        }
        self.last_draw = None;
        self.drawable_size = (1, 1);
        self.layer.setDrawableSize(CGSize::new(1.0, 1.0));
        None
    }

    /// Lee el último frame (para capturas de prueba): RGBA, fila de arriba primero.
    pub fn read_pixels(&self, width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        let mut buf = vec![0u8; w * h * 4];
        let Some(tex) = self.shot.as_ref().filter(|t| t.width() == w && t.height() == h) else { return buf };
        let region = MTLRegion { origin: MTLOrigin { x: 0, y: 0, z: 0 }, size: MTLSize { width: w, height: h, depth: 1 } };
        let bytes = NonNull::new(buf.as_mut_ptr().cast::<c_void>()).expect("buffer");
        unsafe { tex.getBytes_bytesPerRow_fromRegion_mipmapLevel(bytes, w * 4, region, 0) };
        for px in buf.chunks_exact_mut(4) {
            px.swap(0, 2); // BGRA → RGBA
        }
        buf
    }
}

/// Pasada que pinta en `target` desde `clear`.
fn pass(target: &ProtocolObject<dyn MTLTexture>, clear: Color) -> Retained<MTLRenderPassDescriptor> {
    let pass = MTLRenderPassDescriptor::renderPassDescriptor();
    let att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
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
    use crate::blink::{CYCLES, KEYFRAMES, PERIOD_MS};
    let a = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    let values = numbers(KEYFRAMES.iter().map(|&(_, v)| v as f64));
    // SAFETY: un NSArray de NSNumber es un NSArray de objetos.
    unsafe { a.setValues(Some(&Retained::cast_unchecked::<NSArray>(values))) };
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
    let tiles: Vec<_> =
        (0..n).map(|k| unsafe { NSValue::valueWithRect(NSRect::new(NSPoint::new(k as f64 * w, 0.0), CGSize::new(w, 1.0))) }).collect();
    // SAFETY: un NSArray de NSValue es un NSArray de objetos.
    unsafe { a.setValues(Some(&Retained::cast_unchecked::<NSArray>(NSArray::from_retained_slice(&tiles)))) };
    a.setKeyTimes(Some(&numbers((0..=n).map(|k| k as f64 / n as f64))));
    a.setCalculationMode(unsafe { kCAAnimationDiscrete });
    a.setDuration((n as u64 * step_ms) as f64 / 1000.0);
    a.setRepeatCount(f32::INFINITY);
    a.setBeginTime(media_time(epoch));
    a
}
