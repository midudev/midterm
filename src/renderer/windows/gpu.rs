//! Rectangles, glyphs, and sprites on Direct3D 12. Only new atlas rows are uploaded.
use std::sync::Arc;

use ffi::win32::d3d12::{Batch, Image, Surface};
use winit::window::Window;

use crate::renderer::{Atlas, Frame, Glyphs, Sprites, L_CURSOR};

pub(super) struct Target {
    pub width: u32,
    pub height: u32,
    pub clear: [f32; 4],
    pub cursor: bool,
}

pub(super) struct Gpu {
    surface: Surface,
    image_key: Option<u64>,
    initialized: bool,
}

fn atlas(src: &mut Atlas) -> Image<'_> {
    let size = src.size as usize;
    let used = src.used_rows();
    let rows = src.dirty.get_or_insert_with(|| vec![[0, 0, size, used]]);
    // Atlas::insert appends glyphs left to right. Merge entries on the same row.
    rows.dedup_by(|next, prev| {
        if next[1] != prev[1] {
            return false;
        }
        prev[2] = next[0] + next[2] - prev[0];
        prev[3] = prev[3].max(next[3]);
        true
    });
    Image { bytes: &src.px, width: size, height: size, dirty: rows }
}

fn batches(frame: &Frame, cursor: bool) -> Vec<Batch<'_>> {
    let mut result = Vec::with_capacity(frame.layers.len() * 2);
    for (i, layer) in frame.layers.iter().enumerate() {
        if i == L_CURSOR && !cursor {
            continue;
        }
        if !layer.rects.is_empty() {
            result.push(Batch { bytes: bytemuck::cast_slice(&layer.rects), glyphs: false });
        }
        for r in frame.sprite_rects_in(i, Sprites::Now) {
            result.push(Batch { bytes: bytemuck::cast_slice(r), glyphs: false });
        }
        if !layer.glyphs.is_empty() {
            result.push(Batch { bytes: bytemuck::cast_slice(&layer.glyphs), glyphs: true });
        }
    }
    result
}

impl Gpu {
    /// On a window that has already presented a Direct3D frame, GDI (softbuffer) output is
    /// invisible: falling back to CPU is not possible.
    pub const KEEPS_WINDOW: bool = true;

    /// Consecutive failures after which we stop waiting for the GPU (~4 s, see `gpu_delay`).
    const TRIES: u32 = 5;

    /// Creates a new surface after `failures` consecutive failures (driver update, GPU reset).
    /// The GPU may take a moment to return; otherwise fall back to software emulation (WARP).
    pub fn recover(window: &Arc<Window>, failures: u32) -> Option<Self> {
        let surface = Surface::new(window.clone(), failures > Self::TRIES);
        let surface = surface.map_err(|e| elog!("midterm: Direct3D 12: {e}")).ok()?;
        elog!("midterm: Direct3D 12 ({})", surface.name());
        Some(Self { surface, image_key: None, initialized: false })
    }

    pub fn new(window: &Arc<Window>, force: bool) -> Option<Self> {
        let warp = std::env::var("MIDTERM_RENDER").as_deref() == Ok("warp");
        let surface = Surface::new(window.clone(), warp)
            .or_else(|e| if force { Surface::new(window.clone(), true) } else { Err(e) })
            .map_err(|e| {
                if force || warp {
                    elog!("midterm: Direct3D 12: {e}");
                }
            })
            .ok()?;
        if force || warp {
            elog!("midterm: Direct3D 12 ({})", surface.name());
        }
        Some(Self { surface, image_key: None, initialized: false })
    }

    pub fn draw(
        &mut self,
        frame: &Frame,
        glyphs: &mut Glyphs,
        image: Option<&super::Image>,
        target: Target,
        capture: Option<&mut Vec<u8>>,
    ) -> Option<bool> {
        let key = image.map(|i| i.0);
        let (w, h, bytes) = image.map_or((1, 1, [255; 4].as_slice()), |(_, w, h, px)| (*w, *h, px.as_slice()));
        let full = [[0, 0, w, h]];
        let dirty = if self.initialized && key == self.image_key { &[][..] } else { &full };
        let images = [atlas(&mut glyphs.mask), atlas(&mut glyphs.color), Image { width: w, height: h, bytes, dirty }];
        let result = self.surface.draw(
            (target.width, target.height),
            target.clear,
            images,
            &batches(frame, target.cursor),
            capture,
        );
        if let Err(e) = result {
            elog!("midterm: Direct3D 12: {e}");
            return None;
        }
        glyphs.mask.dirty.as_mut()?.clear();
        glyphs.color.dirty.as_mut()?.clear();
        self.initialized = true;
        self.image_key = key;
        Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Single test: winit only allows one event loop per process, and Direct3D 12 has one
    /// device per adapter (removing it in one window removes it in all others).
    #[test]
    #[allow(deprecated)] // The test does not run the application event loop.
    fn warp_draws_and_recovers() {
        let events = EventLoop::builder().with_any_thread(true).build().unwrap();
        let window = || Arc::new(events.create_window(Window::default_attributes().with_visible(false)).unwrap());
        draws_and_reads_back_after_resize_and_incremental_uploads(window());
        a_lost_device_is_replaced(window(), window());
    }

    /// Without a device drawing fails, while a fresh surface on the same window succeeds even
    /// if other windows still hold the lost device.
    fn a_lost_device_is_replaced(window: Arc<Window>, other: Arc<Window>) {
        let open = |w: &Arc<Window>| Gpu::recover(w, Gpu::TRIES + 1).unwrap();
        let (mut gpu, mut idle) = (open(&window), open(&other));
        let mut glyphs = Glyphs::new();
        let mut frame = Frame::new();
        frame.rect(L_UI, 0., 0., 10., 10., Color::rgb(255, 0, 0));
        let draw = |gpu: &mut Gpu, glyphs: &mut Glyphs| {
            let mut rgba = Vec::new();
            let target = Target { width: 64, height: 16, clear: [0., 0., 0., 1.], cursor: false };
            let shown = gpu.draw(&frame, glyphs, None, target, Some(&mut rgba));
            shown.map(|_| rgba[..4].to_vec())
        };
        let red = Some(vec![255, 0, 0, 255]);
        assert_eq!(draw(&mut idle, &mut glyphs), red);
        glyphs.mask.dirty = None;
        glyphs.color.dirty = None;
        assert_eq!(draw(&mut gpu, &mut glyphs), red);
        gpu.surface.remove_device().unwrap();
        assert_eq!(draw(&mut gpu, &mut glyphs), None);
        drop(gpu);
        glyphs.mask.dirty = None;
        glyphs.color.dirty = None;
        assert_eq!(draw(&mut open(&window), &mut glyphs), red);
        // The other window discovers the lost device on its next draw.
        assert_eq!(draw(&mut idle, &mut glyphs), None);
        drop(idle);
        glyphs.mask.dirty = None;
        glyphs.color.dirty = None;
        assert_eq!(draw(&mut open(&other), &mut glyphs), red);
    }
    use crate::{
        config::Color,
        renderer::{GlyphEntry, L_UI},
    };
    use winit::{event_loop::EventLoop, platform::windows::EventLoopBuilderExtWindows};

    fn draws_and_reads_back_after_resize_and_incremental_uploads(window: Arc<Window>) {
        let surface = Surface::new(window, true).unwrap();
        let mut gpu = Gpu { surface, image_key: None, initialized: false };
        let mut glyphs = Glyphs::new();
        let mut rgba = Vec::new();
        let image = (1, 1, 1, vec![23, 42, 72, 255]);
        for width in [65, 65, 65, 127] {
            let mut frame = Frame::new();
            frame.rect(L_UI, 0., 0., 10., 10., Color::rgb(255, 0, 0));
            let uv = glyphs.mask.insert(2, 1, &[255, 0]).unwrap();
            let glyph = GlyphEntry { left: 0., top: 0., w: 2., h: 1., uv, color: false };
            frame.glyph(L_UI, &glyph, 1., 1., Color::rgb(0, 255, 0));
            let uv = glyphs.color.insert(1, 1, &[0, 0, 255, 255]).unwrap();
            frame.glyph(L_UI, &GlyphEntry { uv, color: true, w: 1., ..glyph }, 3., 1., Color::rgb(0, 0, 0));
            frame.image(L_UI, 4., 1., 1., 1., 1.);
            frame.rect(L_CURSOR, 5., 1., 1., 1., Color::rgb(255, 255, 255));
            let target = Target { width, height: 15, clear: [0., 0., 0., 1.], cursor: false };
            assert_eq!(gpu.draw(&frame, &mut glyphs, Some(&image), target, Some(&mut rgba)), Some(true));
            assert_eq!(rgba.len(), width as usize * 15 * 4);
            let px = |x: usize| &rgba[(width as usize + x) * 4..][..4];
            assert_eq!(px(1), [0, 255, 0, 255]);
            assert_eq!(px(2), [255, 0, 0, 255]);
            assert_eq!(px(3), [0, 0, 255, 255]);
            assert_eq!(px(4), [23, 42, 72, 255]);
            assert_eq!(px(5), [255, 0, 0, 255]);
            assert_eq!(px(15), [0, 0, 0, 255]);
        }
    }
}
