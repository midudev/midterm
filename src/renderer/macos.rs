//! macOS: Metal sobre un `CAMetalLayer` para las ráfagas y, para los frames sueltos, el pintado
//! por CPU de `soft` en superficies (`IOSurface`) que enseña Core Animation. El cursor que
//! parpadea y los indicadores de actividad van en capas que anima Core Animation sin frames.

use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSColor, NSView, NSViewLayerContentsPlacement};
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRect, NSValue};
use objc2_foundation::{NSSize as CGSize, NSString};
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLDrawable, MTLLibrary, MTLLoadAction, MTLPixelFormat,
    MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLResourceOptions, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureUsage,
};
use objc2_quartz_core::{
    CACurrentMediaTime, CAKeyframeAnimation, CALayer, CAMediaTiming, CAMediaTimingFunction, CAMetalDrawable,
    CAMetalLayer, CATransaction,
};
use winit::window::Window;

use super::soft::{self, Target};
use super::{Atlas, Frame, GlyphHasher, Glyphs, Sprites, GLYPH_STRIDE, LAYERS, L_CURSOR, RECT_STRIDE};
use crate::config::Color;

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
/// nuestra (`Surface::set_volatile`).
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
            let function =
                |name: &str| lib.newFunctionWithName(&NSString::from_str(name)).ok_or(format!("shader {name}"));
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

/// Pone al día la textura `tex` del atlas (ver `Renderer::sync_atlases`).
fn sync_atlas(gpu: &Gpu, atlas: &mut Atlas, tex: &mut Option<Texture>) {
    if let (Some(t), Some(dirty)) = (tex.as_ref(), atlas.dirty.as_mut()) {
        for [x, y, w, h] in std::mem::take(dirty) {
            write_texture(t, x, y, w, h, &atlas.region(x, y, w, h));
        }
        return;
    }
    let format = if atlas.rgba { MTLPixelFormat::RGBA8Unorm } else { MTLPixelFormat::R8Unorm };
    let s = atlas.size as usize;
    let Some(t) = gpu.texture(format, s, s, MTLTextureUsage::ShaderRead) else { return };
    let used_h = atlas.used_rows();
    if used_h > 0 {
        write_texture(&t, 0, 0, s, used_h, &atlas.px[..used_h * s * atlas.bpp()]);
    }
    *tex = Some(t);
    atlas.dirty = Some(Vec::new());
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
    /// La vista de la ventana: a través de ella se llega a su NSWindow y a su pantalla.
    view: Retained<NSView>,
    /// Último fondo puesto a la capa y a la ventana, con la pantalla para la que se calculó.
    backdrop: Cell<Option<([f32; 4], usize)>>,
    drawable_size: (u32, u32),
    /// Los glifos e iconos ya rasterizados (en `Glyphs`) y sus texturas de Metal, que se crean
    /// al primer frame de Metal (ver `sync_atlases`).
    glyphs: Glyphs,
    mask_tex: Option<Texture>,
    color_tex: Option<Texture>,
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
}

/// El pintado por CPU (ver `soft` y `Renderer::draw`).
struct Cpu {
    /// La capa que enseña lo pintado, encima de la de Metal y debajo de las que se animan.
    layer: Retained<CALayer>,
    /// Superficies que se turnan: la que está en pantalla (`front`) y las de repuesto, en las
    /// que se pinta el frame siguiente (ver `MAX_SURFACES`).
    bufs: Vec<Surface>,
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
    surface: Option<Surface>,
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
        ffi::appkit::set_layer(&view, &layer);
        view.setWantsLayer(true);
        view.setLayerContentsPlacement(NSViewLayerContentsPlacement::TopLeft);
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
            glyphs: Glyphs::new(),
            mask_tex: None,
            color_tex: None,
            image: None,
            slots: Default::default(),
            next_slot: 0,
            capture: std::env::var_os("MIDTERM_SCREENSHOT_NOW").is_some()
                || std::env::var("MIDTERM_RENDER").as_deref() == Ok("check"),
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

    /// Las texturas de Metal de los atlas, al día: se crean al primer frame de Metal (así no se
    /// reserva memoria de GPU mientras la ventana pinta por CPU) y luego se les copia lo que se
    /// haya añadido a los atlas. Lo nuevo va en zonas que ningún frame en vuelo está leyendo; un
    /// atlas rehecho (`Glyphs::clear`, lleno) estrena textura y los frames en vuelo siguen con la
    /// de antes.
    fn sync_atlases(&mut self) {
        sync_atlas(&self.gpu, &mut self.glyphs.mask, &mut self.mask_tex);
        sync_atlas(&self.gpu, &mut self.glyphs.color, &mut self.color_tex);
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
        self.sync_atlases();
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
        let (Some(mask_tex), Some(color_tex)) = (&self.mask_tex, &self.color_tex) else { return };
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
        let Some(mut surface) = Surface::new(pw * tiles, ph) else { return false };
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
            mask: self.glyphs.mask.pixels(),
            color: self.glyphs.color.pixels(),
            image: None,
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
        let seed = clear.0.iter().fold(self.glyphs.epoch, |s, f| {
            (s.rotate_left(7) ^ f.to_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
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
        let pick = |bufs: &[Surface]| {
            let free = bufs.iter().enumerate().filter(|(i, b)| Some(*i) != front && !b.in_use());
            free.min_by_key(|(_, b)| hashes.iter().enumerate().filter(|(k, h)| b.tiles.get(*k) != Some(*h)).count())
                .map(|(i, _)| i)
        };
        let mut back = pick(&self.cpu.bufs);
        if back.is_none() && self.cpu.bufs.len() < MAX_SURFACES {
            let Some(b) = Surface::new(w, h) else {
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
        let restore = |bufs: &mut Vec<Surface>, buf: Surface| {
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
                soft::repaint(t, &dmg, &scene, cursor, Sprites::None);
                if self.cpu.verify {
                    verify(t, &scene, cursor);
                }
            });
        }
        self.cpu.dirty_scratch = dirty_buf;
        std::mem::swap(&mut buf.tiles, &mut hashes);
        self.cpu.tiles_scratch = hashes;
        // Aunque no se haya repintado nada en ella, se pone: tiene un frame distinto del que se ve.
        let scale = self.layer.contentsScale();
        // La colocación solo cambia con el tamaño, y entonces la capa empieza de cero.
        if !self.cpu.shown {
            self.place_overlays();
            self.cpu
                .layer
                .setFrame(NSRect::new(NSPoint::new(0.0, 0.0), CGSize::new(w as f64 / scale, h as f64 / scale)));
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
            self.cpu.bufs.push(Surface::new(w, h)?);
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
        for (i, (m, c)) in metal.as_chunks::<4>().0.iter().zip(self.cpu.shot.as_chunks::<4>().0).enumerate() {
            let d = m[0].abs_diff(c[2]).max(m[1].abs_diff(c[1])).max(m[2].abs_diff(c[0])).max(m[3].abs_diff(c[3]));
            if d > 0 && n < 4 {
                eprintln!(
                    "  ({}, {}): metal {:?}, cpu {:?}",
                    i % width as usize,
                    i / width as usize,
                    &m[..3],
                    [c[2], c[1], c[0]]
                );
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
    fn region_key(
        &self,
        frame: &Frame,
        area: [f32; 4],
        tiles: usize,
        (cursor, sprites): (bool, Sprites),
        clear: Color,
    ) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = GlyphHasher::default();
        let floats = |h: &mut GlyphHasher, v: &[f32]| v.iter().for_each(|f| h.write_u32(f.to_bits()));
        let [x0, y0, w, hh] = area;
        let (x1, y1) = (x0 + w, y0 + hh);
        floats(&mut h, &area);
        floats(&mut h, &clear.0);
        (tiles, cursor, self.layer.contentsScale().to_bits()).hash(&mut h);
        (self.glyphs.epoch, self.image.as_ref().map(|(k, _)| *k)).hash(&mut h);
        for (i, l) in frame.layers.iter().enumerate() {
            if (i == L_CURSOR && !cursor)
                || l.bounds[0] >= x1
                || l.bounds[2] <= x0
                || l.bounds[1] >= y1
                || l.bounds[3] <= y0
            {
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
            let due =
                if h.stale { now + Duration::from_millis(2) } else { h.since.map_or(now, |t| t + HANDOVER_COVER) };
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
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2); // BGRA → RGBA
            }
            return buf;
        }
        let Some(tex) = self.shot.as_ref().filter(|t| t.width() == w && t.height() == h) else { return buf };
        ffi::metal::read_texture(tex, [0, 0, w, h], &mut buf);
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA → RGBA
        }
        buf
    }
}

/// Los glifos se piden al renderer (`renderer.glyph(…)`): están en su caché.
impl Deref for Renderer {
    type Target = Glyphs;
    fn deref(&self) -> &Glyphs {
        &self.glyphs
    }
}

impl DerefMut for Renderer {
    fn deref_mut(&mut self) -> &mut Glyphs {
        &mut self.glyphs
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
        n += row.as_chunks::<4>().0.iter().zip(t.row(y).as_chunks::<4>().0).filter(|(a, b)| a != b).count();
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
    let tiles: Vec<_> =
        (0..n).map(|k| NSValue::new(NSRect::new(NSPoint::new(k as f64 * w, 0.0), CGSize::new(w, 1.0)))).collect();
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

/// Una imagen BGRA premultiplicada, fila de arriba primero, que Core Animation enseña sin copiarla.
pub struct Surface {
    inner: ffi::surface::Surface,
    pub w: usize,
    pub h: usize,
    /// Resumen de lo que hay pintado en cada baldosa (ver `tiles`); vacío si no hay nada.
    pub tiles: Vec<u64>,
    /// Desde cuándo no está en pantalla.
    pub idle_since: std::time::Instant,
    volatile: bool,
}

impl Surface {
    pub fn new(w: usize, h: usize) -> Option<Surface> {
        let inner = ffi::surface::Surface::new(w, h)?;
        Some(Surface { inner, w, h, tiles: Vec::new(), idle_since: std::time::Instant::now(), volatile: false })
    }

    /// Una textura de Metal que pinta en la superficie (ver `ffi::surface::Surface::texture`).
    /// Mientras viva, la superficie cuenta como en uso (`in_use`): no hay que guardarla.
    pub fn texture(&self, device: &ProtocolObject<dyn MTLDevice>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        self.inner.texture(device)
    }

    /// La pone como contenido de `layer`.
    pub fn show_in(&self, layer: &CALayer) {
        self.inner.show_in(layer);
    }

    /// ¿La está leyendo aún el compositor? (Sigue en pantalla o acaba de salir de ella.)
    pub fn in_use(&self) -> bool {
        self.inner.in_use()
    }

    /// Volátil, la memoria de la superficie no cuenta como nuestra y el sistema puede quedársela
    /// si le hace falta; mientras no lo haga, el contenido sigue ahí. Es lo que se hace con la
    /// que no está en pantalla cuando se deja de pintar. Al volver (`false`), si el sistema se la
    /// quedó se olvida lo que tenía pintado.
    pub fn set_volatile(&mut self, volatile: bool) {
        if self.volatile == volatile {
            return;
        }
        let Some(old) = self.inner.set_purgeable(volatile) else { return };
        self.volatile = volatile;
        if !volatile && old == ffi::surface::Purgeable::Emptied {
            self.tiles.clear();
        }
    }

    pub fn is_volatile(&self) -> bool {
        self.volatile
    }

    /// Tras pintar en ella con la GPU: Core Animation solo nota que ha cambiado una superficie
    /// que ya enseñó si se ha bloqueado para escribir (le cambia la «seed»).
    pub fn touch(&mut self) {
        self.inner.with_pixels(|_, _| {});
    }

    /// Da acceso a los píxeles mientras dura `f`.
    pub fn with(&mut self, f: impl FnOnce(&mut Target)) {
        let (w, h) = (self.w, self.h);
        self.inner.with_pixels(|px, stride| f(&mut Target { px, stride, w, h }));
    }
}
