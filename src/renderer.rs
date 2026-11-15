//! Renderizado con Metal: rectángulos y glifos instanciados, en capas, sobre un `CAMetalLayer`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::rc::Rc;

use crossfont::BitmapBuffer;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_foundation::{CGSize, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary, MTLLoadAction, MTLOrigin,
    MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLResourceOptions, MTLSize, MTLStorageMode,
    MTLStoreAction, MTLTexture, MTLTextureDescriptor, MTLTextureUsage,
};
use objc2_quartz_core::{kCAGravityTopLeft, CAMetalDrawable, CAMetalLayer};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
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

#[derive(Default)]
pub struct Layer {
    rects: Vec<f32>,
    glyphs: Vec<f32>,
}

/// Una lista de capas que se dibujan en orden: en cada capa, primero rectángulos y luego texto.
pub struct Frame {
    pub layers: [Layer; 5],
}

/// Texto del terminal.
pub const L_TERM: usize = 0;
/// Subrayados, cursor, separadores de bloques.
pub const L_DECOR: usize = 1;
/// Elementos flotantes dentro de un panel (detalle del bloque, IME).
pub const L_PANE_UI: usize = 2;
/// Pestañas, divisores y buscador.
pub const L_UI: usize = 3;
/// Paleta y avisos.
pub const L_TOP: usize = 4;

impl Frame {
    pub fn new() -> Frame {
        Frame { layers: Default::default() }
    }

    pub fn clear(&mut self) {
        for l in &mut self.layers {
            l.rects.clear();
            l.glyphs.clear();
        }
    }

    pub fn rect(&mut self, layer: usize, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if w <= 0.0 || h <= 0.0 || c.0[3] <= 0.0 {
            return;
        }
        self.layers[layer].rects.extend_from_slice(&[x, y, w, h, c.0[0], c.0[1], c.0[2], c.0[3], 0.0]);
    }

    /// Rectángulo con esquinas redondeadas (radio en píxeles), con antialiasing.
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

static float4 to_clip(float2 p, float2 vp) {
    return float4(p.x / vp.x * 2.0 - 1.0, 1.0 - p.y / vp.y * 2.0, 0.0, 1.0);
}

vertex RectOut rect_vs(uint vid [[vertex_id]], uint iid [[instance_id]],
                       const device RectIn* rects [[buffer(0)]],
                       constant float2& vp [[buffer(1)]]) {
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
                         constant float2& vp [[buffer(1)]]) {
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
        // SAFETY: devuelve un objeto con +1 (regla «Create») o nulo.
        let device = unsafe { Retained::from_raw(MTLCreateSystemDefaultDevice()) }.ok_or("no Metal device")?;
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

/// Buffer de instancias de un frame y el command buffer que lo usó por última vez.
#[derive(Default)]
struct Slot {
    buf: Option<Buffer>,
    cb: Option<CommandBuffer>,
}

pub struct Renderer {
    gpu: Rc<Gpu>,
    layer: Retained<CAMetalLayer>,
    drawable_size: (u32, u32),
    mask: Atlas,
    color: Atlas,
    cache: HashMap<(char, u8), Option<GlyphEntry>>,
    atlas_reset: bool,
    /// Imagen suelta (la miniatura de la vista previa) y la clave con la que se subió.
    image: Option<(u64, Texture)>,
    slots: [Slot; SLOTS],
    next_slot: usize,
    /// Pruebas (`MIDTERM_SCREENSHOT_NOW`): se dibuja en esta textura en vez de en la ventana.
    capture: bool,
    shot: Option<Texture>,
}

impl Renderer {
    /// Crea la capa Metal de la ventana y la pone como capa de su vista.
    pub fn new(window: &Window) -> Result<Renderer, String> {
        let gpu = Gpu::shared()?;
        let RawWindowHandle::AppKit(handle) = window.window_handle().map_err(|e| e.to_string())?.as_raw() else {
            return Err("not an AppKit window".into());
        };
        let size = window.inner_size();
        let layer = unsafe { CAMetalLayer::new() };
        unsafe {
            layer.setDevice(Some(&gpu.device));
            layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
            layer.setFramebufferOnly(true);
            layer.setDrawableSize(CGSize::new(size.width as f64, size.height as f64));
        }
        layer.setContentsScale(window.scale_factor());
        // Al redimensionar, el último frame se queda arriba a la izquierda en vez de estirarse.
        layer.setContentsGravity(unsafe { kCAGravityTopLeft });
        layer.setOpaque(false);
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        // SAFETY: la vista es un NSView vivo mientras exista la ventana.
        unsafe {
            let _: () = msg_send![&*view, setLayer: &*layer];
            let _: () = msg_send![&*view, setWantsLayer: true];
            // NSViewLayerContentsPlacementTopLeft
            let _: () = msg_send![&*view, setLayerContentsPlacement: 11isize];
        }
        let mask = Atlas::new(&gpu, 1024, false);
        let color = Atlas::new(&gpu, 256, true);
        Ok(Renderer {
            gpu,
            layer,
            drawable_size: (size.width, size.height),
            mask,
            color,
            cache: HashMap::new(),
            atlas_reset: false,
            image: None,
            slots: Default::default(),
            next_slot: 0,
            capture: std::env::var_os("MIDTERM_SCREENSHOT_NOW").is_some(),
            shot: None,
        })
    }

    /// Píxeles físicos por punto de la pantalla en la que está la ventana.
    pub fn set_scale(&self, scale: f64) {
        self.layer.setContentsScale(scale);
    }

    /// Con el fondo opaco, el compositor no tiene que mezclar la ventana con lo que hay detrás.
    pub fn set_opaque(&self, opaque: bool) {
        self.layer.setOpaque(opaque);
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

    /// Dibuja el frame y lo presenta en el próximo refresco de la pantalla. False si no había
    /// drawable libre (hay que volver a intentarlo).
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) -> bool {
        // Buffer de instancias: uno por frame en vuelo, para no pisar lo que aún lee la GPU.
        let mut slot = std::mem::take(&mut self.slots[self.next_slot]);
        if let Some(cb) = slot.cb.take() {
            let status = cb.status();
            if status != MTLCommandBufferStatus::Completed && status != MTLCommandBufferStatus::Error {
                unsafe { cb.waitUntilCompleted() };
            }
        }
        let offsets = self.fill(&mut slot, frame);
        let presented = self.encode(&mut slot, frame, &offsets, width, height, clear);
        self.slots[self.next_slot] = slot;
        self.next_slot = (self.next_slot + 1) % SLOTS;
        presented
    }

    /// Copia las instancias de todas las capas al buffer del slot. Devuelve dónde empieza cada
    /// lista (rectángulos y glifos de cada capa).
    fn fill(&self, slot: &mut Slot, frame: &Frame) -> Vec<(usize, usize)> {
        let align = |n: usize| n.next_multiple_of(256);
        let mut offsets = Vec::with_capacity(frame.layers.len());
        let mut total = 0;
        for l in &frame.layers {
            let r = total;
            total += align(std::mem::size_of_val(l.rects.as_slice()));
            offsets.push((r, total));
            total += align(std::mem::size_of_val(l.glyphs.as_slice()));
        }
        if total == 0 {
            return offsets;
        }
        if slot.buf.as_ref().is_none_or(|b| b.length() < total) {
            let len = total.next_power_of_two().max(64 * 1024);
            slot.buf = self.gpu.device.newBufferWithLength_options(len, MTLResourceOptions::MTLResourceStorageModeShared);
        }
        let Some(buf) = &slot.buf else { return offsets };
        let base = buf.contents().as_ptr().cast::<u8>();
        for (l, &(r, g)) in frame.layers.iter().zip(&offsets) {
            for (data, off) in [(&l.rects, r), (&l.glyphs, g)] {
                // SAFETY: el buffer tiene `total` bytes y ningún frame en vuelo lo usa.
                unsafe {
                    std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), base.add(off), data.len() * 4);
                }
            }
        }
        offsets
    }

    fn encode(
        &mut self,
        slot: &mut Slot,
        frame: &Frame,
        offsets: &[(usize, usize)],
        width: u32,
        height: u32,
        clear: Color,
    ) -> bool {
        // El drawable se pide lo más tarde posible: con la capa en vsync puede tener que esperar.
        let (target, drawable) = if self.capture {
            if self.shot.as_ref().is_none_or(|t| t.width() != width as usize || t.height() != height as usize) {
                let usage = MTLTextureUsage::RenderTarget | MTLTextureUsage::ShaderRead;
                self.shot = self.gpu.texture(MTLPixelFormat::BGRA8Unorm, width as usize, height as usize, usage);
            }
            let Some(t) = self.shot.clone() else { return false };
            (t, None)
        } else {
            if self.drawable_size != (width, height) {
                self.drawable_size = (width, height);
                unsafe { self.layer.setDrawableSize(CGSize::new(width as f64, height as f64)) };
            }
            let Some(d) = (unsafe { self.layer.nextDrawable() }) else { return false };
            (unsafe { d.texture() }, Some(d))
        };
        let Some(cb) = self.gpu.queue.commandBuffer() else { return false };

        let pass = MTLRenderPassDescriptor::renderPassDescriptor();
        let att = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        att.setTexture(Some(&target));
        att.setLoadAction(MTLLoadAction::Clear);
        att.setStoreAction(MTLStoreAction::Store);
        let a = clear.0[3].clamp(0.0, 1.0) as f64;
        att.setClearColor(MTLClearColor {
            red: clear.0[0] as f64 * a,
            green: clear.0[1] as f64 * a,
            blue: clear.0[2] as f64 * a,
            alpha: a,
        });
        let Some(enc) = cb.renderCommandEncoderWithDescriptor(&pass) else { return false };

        let viewport = [width as f32, height as f32];
        unsafe {
            let vp = NonNull::new(viewport.as_ptr() as *mut c_void).expect("viewport");
            enc.setVertexBytes_length_atIndex(vp, std::mem::size_of_val(&viewport), 1);
            enc.setFragmentTexture_atIndex(Some(&self.mask.tex), 0);
            enc.setFragmentTexture_atIndex(Some(&self.color.tex), 1);
            // Sin imagen se enlaza otra textura cualquiera: el shader solo la lee con kind 2.
            let image = self.image.as_ref().map_or(&self.color.tex, |(_, t)| t);
            enc.setFragmentTexture_atIndex(Some(image), 2);
        }
        if let Some(buf) = &slot.buf {
            for (l, &(r, g)) in frame.layers.iter().zip(offsets) {
                let lists = [(&l.rects, r, RECT_STRIDE, &self.gpu.rect_pipe), (&l.glyphs, g, GLYPH_STRIDE, &self.gpu.glyph_pipe)];
                for (data, off, stride, pipe) in lists {
                    if data.is_empty() {
                        continue;
                    }
                    enc.setRenderPipelineState(pipe);
                    unsafe {
                        enc.setVertexBuffer_offset_atIndex(Some(buf), off, 0);
                        enc.drawPrimitives_vertexStart_vertexCount_instanceCount(
                            MTLPrimitiveType::TriangleStrip,
                            0,
                            4,
                            data.len() / stride,
                        );
                    }
                }
            }
        }
        enc.endEncoding();
        if let Some(d) = &drawable {
            cb.presentDrawable(ProtocolObject::from_ref(&**d));
        }
        cb.commit();
        if self.capture {
            unsafe { cb.waitUntilCompleted() };
        }
        slot.cb = Some(cb);
        true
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
