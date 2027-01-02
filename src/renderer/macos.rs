//! macOS: Metal on a `CAMetalLayer` for bursts and, for standalone frames, CPU painting
//! via `soft` into surfaces (`IOSurface`) displayed by Core Animation. The blinking cursor
//! and activity indicators live in layers animated by Core Animation without frames.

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

/// Frames that can be in flight at once (matching the layer's drawable count).
const SLOTS: usize = 3;
/// After a frame synchronized with a resize, subsequent frames within this duration
/// are also synchronized (see `Renderer::submit`).
const SYNC_TAIL: Duration = Duration::from_millis(250);
/// After this duration with no frames, the layer releases off-screen drawables (`Renderer::trim`).
const IDLE_TRIM: Duration = Duration::from_secs(5);
/// After a Metal frame, frames arriving within this duration also use Metal (see
/// `Renderer::draw`): a burst paints at more than 25 frames per second.
const METAL_HOLD: Duration = Duration::from_millis(40);
/// After this many large frames (over half the window) painted on CPU within `BIG_WINDOW`, treat
/// it as a burst (heavy output, scrolling): switch to Metal.
const BIG_FRAMES: u32 = 8;
const BIG_WINDOW: Duration = Duration::from_millis(250);
/// After this time off-screen, a surface stops counting against our memory footprint
/// (`Surface::set_volatile`).
const SPARE_AFTER: Duration = Duration::from_millis(10);
/// After this duration painting on CPU, the Metal layer releases the last frame it displayed.
const PARK_AFTER: Duration = Duration::from_secs(1);
/// After this idle time following a Metal-painted burst, repaint on CPU (`Renderer::settle`)
/// so Metal can release all its memory.
const SETTLE_AFTER: Duration = Duration::from_millis(300);
/// How long the CPU layer stays on top when switching to Metal, showing GPU-painted frames
/// in its surfaces (`Renderer::hand_over`). There is no way to know when the compositor has
/// the Metal layer's first frame (when covered, `presentedTime` returns 0) and it sometimes
/// takes tens of milliseconds (on one in eight launches, on the first transition); any less
/// produced a black frame.
const HANDOVER_COVER: Duration = Duration::from_millis(100);
/// If the cover cannot be kept up to date (the compositor does not release any surface: this
/// happens mostly when the window is occluded), instead of leaving it frozen for `HANDOVER_COVER`
/// hide it earlier, once more drawables than the layer holds have been requested and the first
/// Metal frame has been done for this long. At 25 ms an occasional black frame still appeared
/// (the compositor took long to show it: a 70 ms `nextDrawable` right after, or newly allocated
/// drawables after parking the layer that do not force any existing one to be released).
const HANDOVER_LATCH: Duration = Duration::from_millis(60);
/// Surfaces for CPU painting: the on-screen one plus spares. The compositor takes up to one
/// refresh to release each surface leaving the screen; with fewer, consecutive frames would
/// have to wait for it. Spares do not count against our memory (`SPARE_AFTER`).
const MAX_SURFACES: usize = 4;
/// Maximum surfaces the handover cover (`cover_target`) may use: when the window is occluded,
/// the compositor holds onto previously displayed surfaces longer.
const COVER_SURFACES: usize = 6;
/// Maximum time to wait for the compositor to release the surface we need to paint into.
const SURFACE_WAIT: Duration = Duration::from_millis(12);

type Device = ProtocolObject<dyn MTLDevice>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type CommandBuffer = Retained<ProtocolObject<dyn MTLCommandBuffer>>;
type Drawable = Retained<ProtocolObject<dyn CAMetalDrawable>>;
type Pipeline = Retained<ProtocolObject<dyn MTLRenderPipelineState>>;

// Instance data matches the `f32` layout written by `Frame`: `packed_float4` keeps
// the structs tightly packed (36 and 56 bytes), matching RECT_STRIDE and GLYPH_STRIDE.
const SHADERS: &str = r#"
#include <metal_stdlib>
using namespace metal;

struct RectIn { packed_float4 rect; packed_float4 color; float radius; };
// `alpha_r`: opacity at the right edge (`color` holds the left edge), for fading.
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

// `vp`: size (xy) and origin (zw) of the frame region being painted.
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
    // kind + 4: glyph rotated 90° clockwise (text read top-to-bottom).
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
        return image.sample(linear, in.uv) * in.color.a; // already premultiplied
    }
    if (in.kind > 0.5) {
        return color.sample(nearest, in.uv) * in.color.a; // already premultiplied
    }
    float a = mask.sample(nearest, in.uv).r * in.color.a;
    return float4(in.color.rgb * a, a);
}
"#;

/// Shared across all windows: the device, command queue, and compiled shaders.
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
            // Everything is premultiplied: with alpha < 1 the window is translucent (background opacity).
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
        // Unified memory: the CPU writes to the texture with no intermediate copies.
        desc.setStorageMode(MTLStorageMode::Shared);
        self.device.newTextureWithDescriptor(&desc)
    }
}

/// Copies `data` (contiguous rows, top to bottom) into the `x, y, w, h` region of the texture.
fn write_texture(tex: &ProtocolObject<dyn MTLTexture>, x: usize, y: usize, w: usize, h: usize, data: &[u8]) {
    ffi::metal::write_texture(tex, [x, y, w, h], data);
}

/// Brings the atlas texture `tex` up to date (see `Renderer::sync_atlases`).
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

/// Per-frame instance buffer and the command buffer that last used it.
#[derive(Default)]
struct Slot {
    buf: Option<Buffer>,
    cb: Option<CommandBuffer>,
}

pub struct Renderer {
    gpu: Rc<Gpu>,
    layer: Retained<CAMetalLayer>,
    /// The window's view: used to reach its NSWindow and screen.
    view: Retained<NSView>,
    /// Last backdrop applied to the layer and window, along with the screen it was computed for.
    backdrop: Cell<Option<([f32; 4], usize)>>,
    drawable_size: (u32, u32),
    /// Already rasterized glyphs and icons (in `Glyphs`) and their Metal textures, created
    /// on the first Metal frame (see `sync_atlases`).
    glyphs: Glyphs,
    mask_tex: Option<Texture>,
    color_tex: Option<Texture>,
    /// Standalone image (the preview thumbnail) and the key it was uploaded with.
    image: Option<(u64, Texture)>,
    slots: [Slot; SLOTS],
    next_slot: usize,
    /// Testing (`MIDTERM_SCREENSHOT_NOW`): render into this texture instead of the window.
    capture: bool,
    shot: Option<Texture>,
    /// Last frame presented synchronized with a window resize.
    synced_at: Option<Instant>,
    /// Layers above Metal animated by Core Animation without new frames (see `Overlay`):
    /// one for the blinking cursor and one per animated sprite.
    overlays: Retained<CALayer>,
    cursor_overlay: Option<Overlay>,
    sprite_overlays: Vec<Overlay>,
    /// Last painted frame (see `Renderer::trim`).
    last_draw: Option<Instant>,
    cpu: Cpu,
}

/// CPU painting state (see `soft` and `Renderer::draw`).
struct Cpu {
    /// Layer displaying CPU-painted content, above Metal and below animated overlays.
    layer: Retained<CALayer>,
    /// Rotating surfaces: the one on screen (`front`) and spares used to paint the next
    /// frame (see `MAX_SURFACES`).
    bufs: Vec<Surface>,
    front: usize,
    /// Size of the last frame.
    size: (u32, u32),
    /// Whether the last frame was painted on CPU (and the layer is visible).
    shown: bool,
    /// Consecutive large frames: when counting started and how many so far.
    big: (Instant, u32),
    /// Timestamp of the last Metal frame.
    metal_at: Option<Instant>,
    /// Remaining 1×1 frames needed for the Metal layer to release the full-size drawables
    /// it still holds underneath (see `Renderer::park_metal`).
    metal_live: u8,
    /// When the next park frame is due.
    park_at: Instant,
    /// Whether the last Metal frame could have been painted on CPU (see `Renderer::settle`).
    unsettled: bool,
    /// Background color of the last frame.
    clear: Color,
    /// Testing (`MIDTERM_RENDER=cpu|metal`): force all frames to CPU or all to Metal.
    force: Option<bool>,
    /// Testing (`MIDTERM_RENDER=verify`): paint everything on CPU and verify after each frame
    /// that partial tile repainting matches a full paint.
    verify: bool,
    /// Testing: screenshot frame painted on CPU (BGRA).
    shot: Vec<u8>,
    /// Testing (`MIDTERM_RENDER=check`): paint every frame both ways without displaying it
    /// and count differing pixels.
    check: bool,
    /// Reusable buffers for tile hashes and damage (zero allocations per frame).
    tiles_scratch: Vec<u64>,
    dirty_scratch: Vec<bool>,
    /// Handing over from CPU to Metal: Metal frames still covered by the CPU layer.
    handover: Handover,
}

#[derive(Default)]
struct Handover {
    since: Option<Instant>,
    /// The first Metal frame since handover started.
    first: Option<CommandBuffer>,
    /// Number of Metal frames (with a drawable) since handover started.
    frames: usize,
    /// The last frame could not be painted onto the cover (`HANDOVER_LATCH`).
    stale: bool,
}

/// A small layer on top of the main one. Painted on CPU during frames (whatever is in its
/// region plus the animated content) while Core Animation drives the animation: blink (opacity)
/// or which strip step is shown. This way, elements that only animate do not request frames:
/// periodic frames cause the Metal driver to hold onto ~200 MB that it only releases a few
/// seconds after painting stops.
struct Overlay {
    layer: Retained<CALayer>,
    /// What it displays (replaced completely on each repaint).
    surface: Option<Surface>,
    /// Epoch, step interval, and step count the animation was configured with.
    anim: Option<(Instant, u64, usize)>,
    /// Hash of the last content painted into it (see `Renderer::region_key`).
    painted: Option<u64>,
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.layer.removeFromSuperlayer();
    }
}

/// A Core Animation transaction with implicit actions disabled, committed on drop
/// (nested ones commit with the outer transaction).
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

/// Byte offset of each list in the instance buffer: rects and glyphs per layer,
/// plus animated sprite rects.
struct Offsets {
    layers: [(usize, usize); LAYERS],
    sprites: usize,
}

impl Renderer {
    /// Creates the window's Metal layer and attaches it to its view.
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
        // When resizing, anchor the last frame to the top-left instead of stretching it.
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

    /// Physical pixels per point of the display the window is on.
    pub fn set_scale(&self, scale: f64) {
        self.layer.setContentsScale(scale);
    }

    /// With an opaque background, the compositor does not have to blend the window with what is behind it.
    /// Call after `Window::set_transparent`, which changes the window's background.
    pub fn set_opaque(&self, opaque: bool) {
        self.layer.setOpaque(opaque);
        self.backdrop.set(None);
    }

    /// Sets the terminal background color on the layer (and, if opaque, on the window). This is
    /// visible while macOS enlarges the window (zoom, resize) and the top-left-anchored last frame
    /// does not yet cover it; without this, the window's default gray would show through.
    fn set_backdrop(&self, c: Color) {
        let Some(window) = self.view.window() else { return };
        let screen = window.screen();
        let key = (c.0, screen.as_ref().map_or(0, |s| Retained::as_ptr(s) as usize));
        if self.backdrop.get() == Some(key) {
            return;
        }
        self.backdrop.set(Some(key));
        // In the display's color space, matching what Metal renders (the layer has none of its own):
        // using sRGB would leave a visible seam on P3 displays.
        let [r, g, b, a] = c.0.map(|v| v.clamp(0.0, 1.0) as f64);
        let space = screen.and_then(|s| s.colorSpace());
        let color = space
            .and_then(|space| ffi::appkit::color_in(&space, [r, g, b, a]))
            .unwrap_or_else(|| NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a));
        // Without Core Animation's implicit animation: theme changes are instant.
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        self.layer.setBackgroundColor(Some(&color.CGColor()));
        CATransaction::commit();
        // When translucent, winit leaves the window background unset: setting it would double-blend it.
        if self.layer.isOpaque() {
            window.setBackgroundColor(Some(&color));
        }
    }

    /// Uploads the image drawn by `Frame::image` (premultiplied RGBA, top row first).
    /// With the same `key` as last time, does nothing.
    pub fn set_image(&mut self, key: u64, w: u32, h: u32, rgba: &[u8]) {
        if self.image.as_ref().is_some_and(|(k, _)| *k == key) || w == 0 || h == 0 || rgba.len() < (w * h * 4) as usize
        {
            return;
        }
        // Fresh texture every time (rarely changes): the previous one may still be in flight.
        let (w, h) = (w as usize, h as usize);
        let Some(tex) = self.gpu.texture(MTLPixelFormat::RGBA8Unorm, w, h, MTLTextureUsage::ShaderRead) else { return };
        write_texture(&tex, 0, 0, w, h, rgba);
        self.image = Some((key, tex));
    }

    /// Brings the Metal atlas textures up to date: created on the first Metal frame (so no GPU
    /// memory is allocated while the window paints on CPU) and then updated with newly added atlas
    /// regions. New regions land where no in-flight frame is reading; a rebuilt atlas (`Glyphs::clear`,
    /// when full) allocates a fresh texture while in-flight frames keep using the old one.
    fn sync_atlases(&mut self) {
        sync_atlas(&self.gpu, &mut self.glyphs.mask, &mut self.mask_tex);
        sync_atlas(&self.gpu, &mut self.glyphs.color, &mut self.color_tex);
    }

    /// Draws the frame and presents it: independently on the next display refresh or, with `sync`
    /// (during window resize), atomically with the new size (see `submit`). Returns false if no
    /// free drawable was available (caller should retry).
    ///
    /// Standalone frames are painted on CPU (`draw_cpu`) while Metal is reserved for bursts: even
    /// a single command buffer causes its driver to retain ~200 MB for several seconds.
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color, sync: bool) -> bool {
        let now = Instant::now();
        self.last_draw = Some(now);
        self.cpu.clear = clear;
        // Also on CPU: setting the window background for the first time leaves it blank for an instant
        // (one black frame); doing it here happens on open, not during the first transition.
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
        // When switching from CPU to Metal, the CPU layer stays on top briefly (`hand_over`): hiding
        // it before the compositor has the first Metal frame would briefly expose what Metal has
        // underneath (the 1×1 background frame if already parked: a black flash mid-transition).
        // Presenting it in the same transaction that hides the layer is not enough: it sometimes
        // arrives later. Meanwhile, the frame is also painted into one of its surfaces so the
        // transition does not stall.
        let sync = self.present_mode(sync);
        let covering = self.cpu.shown && self.cpu.handover.since.is_none_or(|t| t.elapsed() < HANDOVER_COVER);
        let cover = if !self.capture && !sync && covering { self.cover_target(width, height) } else { None };
        // Instance buffer: one per in-flight frame, so we do not overwrite data still read by the GPU.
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
            // Separate command buffer for the cover: slot command buffers are retained for a few frames,
            // and while its texture stays alive the surface counts as in use.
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
                // On resize, the frame is presented in the new-size transaction: hide the old-size CPU
                // layer inside it.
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

    /// Copies instances from all layers into the slot buffer. Returns the byte offset of each list.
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
            // No in-flight frame is using this buffer.
            ffi::metal::write_buffer_f32(buf, off, data);
        }
        offsets
    }

    /// Encodes the frame into a command buffer without committing it, along with the target
    /// drawable (none for screenshots) and, if `cover` is provided, encodes it there too.
    /// Returns `None` if no free drawable was available.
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
        // Acquire the drawable as late as possible: with vsync on the layer it may block.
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
        // When translucent, the layer behind the frame already provides the backdrop (see `set_backdrop`);
        // clearing with it too would double-blend it. Screenshots have no layer underneath.
        let clear = if self.capture || self.layer.isOpaque() { clear } else { Color([0.0; 4]) };
        // Animated elements live in their own layers; for screenshots, draw them into the frame.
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

    /// Encodes into `enc` the frame region `vp` (width, height, x, y in pixels): `L_CURSOR` is
    /// drawn only when `cursor` is true, and animated sprites according to `sprites`.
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
        // When there is no image, bind another texture: the shader only samples it when kind == 2.
        let image = self.image.as_ref().map_or(color_tex, |(_, t)| t);
        ffi::metal::set_fragment_texture(enc, image, 2);
        // `n` instances of `stride` floats starting at byte offset `off` in the buffer.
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

    /// Updates the layers animated by Core Animation (see `Overlay`), painting them on CPU.
    /// Returns true if the cursor is placed in its own layer (and thus omitted from the frame).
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
                // (With or without fades: if animation settings change, reinstall it.)
                let key = (epoch, crate::anim::off() as u64, 0);
                if ov.anim != Some(key) {
                    ov.layer.addAnimation_forKey(&blink_animation(epoch), Some(&NSString::from_str("blink")));
                    ov.anim = Some(key);
                }
                self.cursor_overlay = Some(ov);
                cursor = true;
            }
        } else {
            // When activity resumes, remove the layer so nothing stale can briefly appear
            // when blinking starts again.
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
            // One-pixel margin for edge antialiasing.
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

    /// Sizes the overlay container layer to match the window with a top-down Y axis,
    /// matching frame coordinates (AppKit may have already flipped the view's layer).
    fn place_overlays(&self) {
        self.overlays.setFrame(self.layer.bounds());
        self.overlays.setGeometryFlipped(!self.layer.isGeometryFlipped());
    }

    fn new_overlay(&self) -> Overlay {
        let layer = CALayer::new();
        self.overlays.addSublayer(&layer);
        Overlay { layer, surface: None, anim: None, painted: None }
    }

    /// Paints region `rect` (pixels) of the frame into `ov` `tiles` times side by side using
    /// `tile` for each one, and positions it over that region; skips repainting if nothing there
    /// changed. Returns false on failure.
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
        // Fresh surface each time (it is small and changes rarely): the previous one may still
        // be on screen.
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

    /// The frame and resources needed to paint it on CPU. Background color is premultiplied.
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

    /// Subsequent frames will use Metal, as during a burst (see `use_cpu`): for transitions
    /// that change nearly the whole window on every frame.
    pub fn prefer_gpu(&mut self) {
        if self.cpu.force.is_none() {
            self.cpu.metal_at = Some(Instant::now());
        }
    }

    /// Should this frame be painted on CPU? Metal handles frames with an image, translucent
    /// windows (otherwise the last Metal frame would show through), resizing frames (`resizing`),
    /// and frames closely following another Metal frame (bursts).
    fn use_cpu(&self, frame: &Frame, resizing: bool) -> bool {
        if frame.has_image || !self.layer.isOpaque() {
            return false;
        }
        if let Some(force) = self.cpu.force {
            return force;
        }
        !resizing && !self.cpu.metal_at.is_some_and(|t| t.elapsed() < METAL_HOLD)
    }

    /// Paints the frame on CPU: only the tiles that changed relative to the target surface
    /// are repainted, and that surface becomes the layer's contents.
    fn draw_cpu(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let now = Instant::now();
        // If a handover to Metal was in progress, the CPU layer is back in charge.
        self.cpu.handover = Handover::default();
        let (w, h) = (width as usize, height as usize);
        // Batch all layer updates into a single transaction: committing it to the compositor is
        // the costliest part of a small frame (~0.5 ms).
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
        // Paint into a surface the compositor is no longer reading; pick the one requiring the
        // least repainting. If none is free, allocate a new one (up to `MAX_SURFACES`) or wait
        // for one to be released, similar to `nextDrawable`.
        let front = self.cpu.shown.then_some(self.cpu.front);
        // Already on screen: nothing to change. This must be checked against the front surface:
        // a back surface already matching the frame (e.g. deleting back to a previous state) does
        // not mean it is currently displayed.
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
        // `swap_remove` moved the last element into `back`; undo that when putting it back.
        let restore = |bufs: &mut Vec<Surface>, buf: Surface| {
            bufs.push(buf);
            let last = bufs.len() - 1;
            bufs.swap(back, last);
        };
        buf.set_volatile(false);
        // Repaint only the tiles that changed.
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
        // Even if nothing had to be repainted in it, present it: it differs from what is on screen.
        let scale = self.layer.contentsScale();
        // Placement only changes on resize, in which case the layer starts fresh.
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
        // Many large frames in a row: a burst. Next frame goes to Metal.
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

    /// Returns a free CPU surface (with a Metal texture) for the GPU to paint the Metal frame
    /// into (see `hand_over`), or `None` if none is available (or sizes differ).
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
        // Its painted contents no longer match its tile hashes.
        b.tiles.clear();
        Some((i, b.texture(&self.gpu.device)?))
    }

    /// Handles a Metal frame while the CPU layer is visible. The CPU layer stays on top for
    /// `HANDOVER_COVER`, displaying the same frames that the GPU also paints into its surfaces
    /// (`cover`: the one for this frame; wait for it to finish before showing it). This avoids
    /// needing to know when the compositor has the first Metal frame without stalling transitions.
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

    /// Hides the CPU layer once `HANDOVER_COVER` has elapsed since Metal started painting, or
    /// when the cover is stalled and `HANDOVER_LATCH` has elapsed since the first Metal frame
    /// finished. Returns `false` if not ready yet (`trim` will check again).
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

    /// Hides the CPU layer (frames are now on Metal). Its surfaces are kept without counting
    /// against our memory footprint, ready for when we switch back.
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
        // They stop counting against our memory in `trim`, once the compositor releases them.
        let now = Instant::now();
        for b in &mut self.cpu.bufs {
            b.tiles.clear();
            b.idle_since = now;
        }
    }

    /// Testing (`MIDTERM_RENDER=check`): compares the frame Metal just rendered with the same
    /// frame painted on CPU and logs how many pixels differ and by how much.
    fn check(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let metal = self.read_pixels(width, height);
        self.shoot_cpu(frame, width, height, clear);
        let (mut n, mut max) = (0u32, 0u8);
        for (i, (m, c)) in metal.as_chunks::<4>().0.iter().zip(self.cpu.shot.as_chunks::<4>().0).enumerate() {
            let d = m[0].abs_diff(c[2]).max(m[1].abs_diff(c[1])).max(m[2].abs_diff(c[0])).max(m[3].abs_diff(c[3]));
            if d > 0 && n < 4 {
                elog!(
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
        elog!("check: {n} distintos, max {max}");
    }

    /// Testing: screenshot frame painted on CPU.
    fn shoot_cpu(&mut self, frame: &Frame, width: u32, height: u32, clear: Color) {
        let (w, h) = (width as usize, height as usize);
        let mut shot = std::mem::take(&mut self.cpu.shot);
        shot.clear();
        shot.resize(w * h * 4, 0);
        let mut t = soft::Target { px: &mut shot, stride: w * 4, w, h };
        soft::paint(&mut t, [0, 0, w, h], [0.0, 0.0], &self.scene(frame, clear), true, Sprites::Now);
        self.cpu.shot = shot;
    }

    /// While painting on CPU, have the Metal layer release the frames it holds (~22 MB each at
    /// full screen; the last one stays behind the CPU layer): present 1×1 frames, one per call,
    /// until all drawables have been recycled.
    fn park_metal(&mut self) {
        bench::note("park");
        self.cpu.metal_live -= 1;
        // Command buffers from recent frames retain their drawables.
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

    /// Hash of everything painted in `area` (x, y, width, height) for the first step
    /// `(cursor, sprites)`: during heavy output with an indicator in the bar, almost no frame
    /// changes its region, avoiding repainting its steps every frame.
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

    /// Submits the frame to the GPU and presents it. Normally the drawable is presented on the
    /// next refresh as soon as it is ready, without blocking: this gives the lowest typing
    /// latency. During window resize, however, it arrives one or two refreshes late, and during
    /// macOS zoom (which blocks the event loop) only at the end, leaving the previous frame
    /// anchored at the top-left until everything jumps. With `sync`, presentation joins the same
    /// Core Animation transaction as the new window size, at the cost of waiting here until the
    /// GPU has scheduled the work.
    ///
    /// While resizing is active, follow-up frames (such as shell redraws on resize) are also
    /// synchronized: mixing both modes back-to-back can starve the layer of free drawables,
    /// causing `nextDrawable` to block for a full second.
    fn submit(&mut self, cb: &CommandBuffer, drawable: Option<&ProtocolObject<dyn CAMetalDrawable>>, sync: bool) {
        let sync = sync && drawable.is_some();
        match drawable {
            Some(d) if sync => {
                cb.commit();
                // Presenting before it is scheduled could let Core Animation show it half-drawn.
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

    /// Determines whether the Metal frame should be presented with the transaction (see `submit`),
    /// including the `SYNC_TAIL` tail. Applied to the layer before acquiring the drawable: a
    /// drawable acquired under the other mode presents in that mode, and an unsynchronized one
    /// during CPU-to-Metal handover arrives after the transaction has already hidden the CPU layer.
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

    /// Releases unneeded memory once painting stops. Returns when to check again.
    ///
    /// On CPU: after `SPARE_AFTER`, off-screen surfaces stop counting against memory (~22 MB at
    /// full screen), and `PARK_AFTER` after the last Metal frame its layer releases the frame it
    /// held. On Metal: after `IDLE_TRIM`, the layer releases spare drawables and keeps only the
    /// displayed one; the next frame restores its size and allocates fresh ones.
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
            // With the layer hidden none is displayed anymore, even if the compositor releases them slowly.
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
                    // Spaced apart so each one reaches the screen.
                    self.cpu.park_at = now + Duration::from_millis(100);
                    if self.cpu.metal_live == 0 {
                        // Once Metal is parked, release large instance buffers.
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

    /// True, once, after `SETTLE_AFTER` has elapsed since the last frame of a Metal-painted
    /// burst: another frame must be requested, which will be painted on CPU.
    pub fn settle(&mut self) -> bool {
        let due = self.cpu.unsettled && self.cpu.metal_at.is_some_and(|t| t.elapsed() >= SETTLE_AFTER);
        if due {
            self.cpu.unsettled = false;
            bench::note("settle");
        }
        due
    }

    /// Reads the last frame (for test screenshots): RGBA, top row first.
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

/// Glyphs are requested from the renderer (`renderer.glyph(…)`): they live in its cache.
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

/// Testing (`MIDTERM_RENDER=verify`): paints the whole frame separately and logs how many
/// pixels of `t` (repainted by regions) do not match.
fn verify(t: &soft::Target, scene: &soft::Scene, cursor: bool) {
    let mut full = vec![0u8; t.w * t.h * 4];
    let mut whole = soft::Target { px: &mut full, stride: t.w * 4, w: t.w, h: t.h };
    soft::paint(&mut whole, [0, 0, t.w, t.h], [0.0, 0.0], scene, cursor, Sprites::None);
    let mut n = 0usize;
    for (y, row) in full.chunks_exact(t.w * 4).enumerate() {
        n += row.as_chunks::<4>().0.iter().zip(t.row(y).as_chunks::<4>().0).filter(|(a, b)| a != b).count();
    }
    elog!("verify: {n} distintos");
}

/// Render pass that paints into `target` starting from `clear`.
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

/// Core Animation media time for instant `t` (both count from system boot).
fn media_time(t: Instant) -> f64 {
    CACurrentMediaTime() - t.elapsed().as_secs_f64()
}

fn numbers(v: impl Iterator<Item = f64>) -> Retained<NSArray<NSNumber>> {
    NSArray::from_retained_slice(&v.map(NSNumber::numberWithDouble).collect::<Vec<_>>())
}

/// Cursor blink (`crate::blink`) as an opacity animation starting from `epoch`.
fn blink_animation(epoch: Instant) -> Retained<CAKeyframeAnimation> {
    use crate::blink::{CYCLES, KEYFRAMES, PERIOD_MS, STEPS};
    let a = CAKeyframeAnimation::animationWithKeyPath(Some(&NSString::from_str("opacity")));
    if crate::anim::off() {
        // Without animations, step directly between values with no fades (one more timestamp than values).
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
    // Fades use the same smooth curve as the rest of the app (3x² − 2x³).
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

/// Displays the `n` steps of a sprite strip one after another, one every `step_ms`, from `epoch`.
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

/// Measurements for the benchmark suite (`scripts/bench`), written to stderr; `bench` feature only.
/// With `MIDTERM_BENCH_FRAMES`, logs once per active second: presented frames, max and total
/// wait to acquire a render target, missed frames, and CPU frame count. With
/// `MIDTERM_BENCH_FRAMES=2`, also logs one line per CPU frame (with repainted tiles counted
/// as full rows: `bandas`) and renderer notes.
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
            elog!("nota {what}");
        }
    }
    pub fn metal_frame(took: Duration) {
        if LEVEL.with(|l| *l) == 2 {
            elog!("metal_frame ms {:.3}", took.as_secs_f64() * 1e3);
        }
    }
    pub fn cpu_frame(took: Duration, bands: usize, buf: usize, bufs: usize) {
        if LEVEL.with(|l| *l) == 2 {
            elog!("cpu_frame ms {:.3} bandas {bands} buf {buf}/{bufs}", took.as_secs_f64() * 1e3);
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
                elog!(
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

/// A premultiplied BGRA image, top row first, displayed by Core Animation without copying.
pub struct Surface {
    inner: ffi::surface::Surface,
    pub w: usize,
    pub h: usize,
    /// Hash of what is painted in each tile (see `tiles`); empty if nothing has been painted.
    pub tiles: Vec<u64>,
    /// When this surface left the screen.
    pub idle_since: std::time::Instant,
    volatile: bool,
}

impl Surface {
    pub fn new(w: usize, h: usize) -> Option<Surface> {
        let inner = ffi::surface::Surface::new(w, h)?;
        Some(Surface { inner, w, h, tiles: Vec::new(), idle_since: std::time::Instant::now(), volatile: false })
    }

    /// A Metal texture that renders into this surface (see `ffi::surface::Surface::texture`).
    /// While alive, the surface counts as in use (`in_use`): do not store it.
    pub fn texture(&self, device: &ProtocolObject<dyn MTLDevice>) -> Option<Retained<ProtocolObject<dyn MTLTexture>>> {
        self.inner.texture(device)
    }

    /// Sets this surface as the contents of `layer`.
    pub fn show_in(&self, layer: &CALayer) {
        self.inner.show_in(layer);
    }

    /// Is the compositor still reading it? (Still on screen or just left it.)
    pub fn in_use(&self) -> bool {
        self.inner.in_use()
    }

    /// When volatile, the surface's memory does not count against our footprint and the system
    /// may reclaim it under pressure; until it does, the contents remain intact. Used for
    /// off-screen surfaces when painting stops. When restoring (`false`), if the system
    /// reclaimed it, forget what was painted in it.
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

    /// After rendering into it with the GPU: Core Animation only notices changes to a surface
    /// it has already displayed if it is locked for writing (bumping its seed).
    pub fn touch(&mut self) {
        self.inner.with_pixels(|_, _| {});
    }

    /// Grants access to the pixel buffer for the duration of `f`.
    pub fn with(&mut self, f: impl FnOnce(&mut Target)) {
        let (w, h) = (self.w, self.h);
        self.inner.with_pixels(|px, stride| f(&mut Target { px, stride, w, h }));
    }
}
