//! Vulkan on Linux and WSLg, Direct3D 12 on Windows. Both share the CPU path.
//! The CPU path only repaints tiles that change.
//!
//! What Core Animation animates without frames on macOS (cursor blink, activity
//! indicators) requests a frame on each change here (`settle` and `trim`).

#[cfg_attr(target_os = "linux", path = "linux/gpu.rs")]
#[cfg_attr(windows, path = "windows/gpu.rs")]
mod gpu;

use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use softbuffer::{Context, Rect, Surface};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

use super::soft::{self, Target};
use super::{Frame, Glyphs, Sprites};
use crate::config::Color;

type Shown = Surface<Arc<Window>, Arc<Window>>;
type Image = (u64, usize, usize, Vec<u8>);

fn cpu_surface(window: &Arc<Window>) -> Result<Shown, String> {
    let context = Context::new(window.clone()).map_err(|e| format!("softbuffer: {e}"))?;
    Surface::new(&context, window.clone()).map_err(|e| format!("softbuffer: {e}"))
}

pub struct Renderer {
    glyphs: Glyphs,
    window: Arc<Window>,
    gpu: Option<Box<gpu::Gpu>>,
    /// Whether the GPU has already presented at least one frame in this window.
    gpu_shown: bool,
    /// The last GPU failure and how many consecutive failures have occurred.
    gpu_failed: Option<(Instant, u32)>,
    /// When to reopen the lost GPU.
    gpu_retry: Option<Instant>,
    surface: Option<Shown>,
    expose_full: bool,
    exposed: bool,
    requested: std::cell::Cell<bool>,
    size: (usize, usize),
    /// Hashes of the last two presented frames, not of the last two attempts.
    tiles: Vec<u64>,
    previous: Vec<u64>,
    /// Only test screenshots keep a copy of the window.
    capture: Option<Vec<u8>>,
    continuous_capture: bool,
    verify: bool,
    tiles_scratch: Vec<u64>,
    dirty_scratch: Vec<bool>,
    /// Regions changed since the last presented frame.
    damage: Vec<Rect>,
    /// The image for `Frame::image`: key, width, height, and premultiplied RGBA.
    image: Option<Image>,
    /// Self-animating elements, according to the last frame (see `settle`).
    anim: Anim,
}

#[derive(Default)]
struct Anim {
    /// When the cursor started blinking (`Frame::blink`).
    blink: Option<Instant>,
    /// When animated sprite steps started counting, and how often they advance.
    sprites: Option<(Instant, u64)>,
    /// When what is visible changes: another frame must be painted.
    next: Option<Instant>,
}

impl Anim {
    /// The next change after `now`.
    fn next_after(&self, now: Instant) -> Option<Instant> {
        let blink = self.blink.and_then(|epoch| next_blink(epoch, now));
        let sprites = self.sprites.map(|(epoch, step_ms)| {
            let step = Duration::from_millis(step_ms.max(1));
            let since = now.saturating_duration_since(epoch);
            epoch + step * (since.as_millis() / step.as_millis() + 1) as u32
        });
        match (blink, sprites) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

/// Is the cursor blinking since `epoch` visible? No fades: on and off, like `STEPS`
/// (a fade would cost a whole frame per step).
fn cursor_on(epoch: Instant, now: Instant) -> bool {
    use crate::blink::{CYCLES, PERIOD_MS, STEPS};
    let ms = now.saturating_duration_since(epoch).as_millis() as u64;
    if ms >= CYCLES * PERIOD_MS {
        return true;
    }
    let t = ms % PERIOD_MS;
    STEPS.iter().rev().find(|&&(at, _)| at <= t).is_none_or(|&(_, v)| v > 0.5)
}

/// When the cursor turns on or off next, if it is still blinking.
fn next_blink(epoch: Instant, now: Instant) -> Option<Instant> {
    use crate::blink::{CYCLES, PERIOD_MS, STEPS};
    let ms = now.saturating_duration_since(epoch).as_millis() as u64;
    if ms >= CYCLES * PERIOD_MS {
        return None;
    }
    let (cycle, t) = (ms / PERIOD_MS, ms % PERIOD_MS);
    let at = STEPS
        .iter()
        .map(|&(at, _)| at)
        .find(|&at| at > t)
        .map_or((cycle + 1) * PERIOD_MS + STEPS[1].0, |at| cycle * PERIOD_MS + at);
    (at < CYCLES * PERIOD_MS).then(|| epoch + Duration::from_millis(at))
}

/// How long to wait before reopening the GPU after consecutive failure number `n`.
fn gpu_delay(n: u32) -> Duration {
    Duration::from_millis(match n {
        0 | 1 => 0,
        n => (250 << (n - 2).min(5)).min(5000),
    })
}

/// After this much time without failing, the next GPU failure is treated as a new issue.
const GPU_STABLE: Duration = Duration::from_secs(60);

impl Renderer {
    pub fn new(window: &Arc<Window>) -> Result<Renderer, String> {
        let mode = std::env::var("MIDTERM_RENDER").unwrap_or_default();
        let gpu = match mode.as_str() {
            "cpu" | "verify" => None,
            _ => gpu::Gpu::new(window, mode == "gpu").map(Box::new),
        };
        if mode == "gpu" && gpu.is_none() {
            elog!("midterm: GPU no disponible, usando CPU");
        }
        let surface = gpu.is_none().then(|| cpu_surface(window)).transpose()?;
        let expose_full = window.window_handle().is_ok_and(|h| {
            matches!(h.as_raw(), RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_) | RawWindowHandle::Win32(_))
        });
        let continuous_capture = std::env::var("MIDTERM_SCREENSHOT_NOW").is_ok();
        Ok(Renderer {
            expose_full,
            exposed: false,
            requested: std::cell::Cell::new(false),
            continuous_capture,
            glyphs: Glyphs::new(),
            window: window.clone(),
            gpu,
            gpu_shown: false,
            gpu_failed: None,
            gpu_retry: None,
            surface,
            previous: Vec::new(),
            capture: continuous_capture.then(Vec::new),
            verify: mode == "verify",
            size: (0, 0),
            tiles: Vec::new(),
            tiles_scratch: Vec::new(),
            dirty_scratch: Vec::new(),
            damage: Vec::new(),
            image: None,
            anim: Anim::default(),
        })
    }

    /// The frame is already in physical pixels: nothing to scale.
    pub fn set_scale(&self, _scale: f64) {}

    /// Linux and Windows windows are always opaque (softbuffer does not support transparency).
    pub fn set_opaque(&self, _opaque: bool) {}

    /// Stores the image drawn by `Frame::image` (premultiplied RGBA, top row first).
    /// With the same `key` as last time, does nothing.
    pub fn set_image(&mut self, key: u64, w: u32, h: u32, rgba: &[u8]) {
        let (w, h) = (w as usize, h as usize);
        if self.image.as_ref().is_some_and(|(k, ..)| *k == key) || w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return;
        }
        self.image = Some((key, w, h, rgba[..w * h * 4].to_vec()));
    }

    pub fn expect_redraw(&self) {
        self.requested.set(true);
    }

    /// winit also translates Expose to RedrawRequested without changing visibility
    /// (e.g. when moving a window that only partially covers this one).
    pub fn redraw_requested(&mut self) {
        if !self.requested.replace(false) {
            self.expose();
        }
    }

    /// X11 and Win32 may lose window contents when obscured, even if shared memory
    /// remains intact. When visible again, the whole buffer is resent without repainting.
    pub fn expose(&mut self) {
        self.exposed = self.expose_full;
    }

    /// Paints the frame and presents it. Returns false on failure.
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color, _sync: bool) -> bool {
        let now = Instant::now();
        let (Some(nw), Some(nh)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else { return false };
        let (w, h) = (width as usize, height as usize);
        self.anim.blink = frame.blink;
        self.anim.sprites = (!frame.sprites.is_empty())
            .then(|| (frame.sprite_epoch.unwrap_or(now), frame.sprites.iter().map(|s| s.step_ms).min().unwrap_or(1)));
        self.anim.next = self.anim.next_after(now);
        let cursor = frame.blink.is_none_or(|epoch| cursor_on(epoch, now));

        let a = clear.0[3];
        let clear = [clear.0[0] * a, clear.0[1] * a, clear.0[2] * a, a];
        if let Some(at) = self.gpu_retry {
            if now >= at {
                self.gpu = gpu::Gpu::recover(&self.window, self.gpu_failed.map_or(0, |(_, n)| n)).map(Box::new);
                self.gpu_retry = None;
                if self.gpu.is_none() {
                    self.gpu_lost(now);
                }
            }
            // Meanwhile, what was visible stays on screen, and `settle` requests another frame.
            if let Some(at) = self.gpu_retry {
                self.anim.next = Some(self.anim.next.map_or(at, |next| next.min(at)));
                return true;
            }
        }
        if let Some(gpu) = &mut self.gpu {
            let target = gpu::Target { width, height, clear, cursor };
            if let Some(shown) = gpu.draw(frame, &mut self.glyphs, self.image.as_ref(), target, self.capture.as_mut()) {
                if shown {
                    self.size = (w, h);
                    self.gpu_shown = true;
                }
                return shown;
            }
            // Drop the GPU before attaching anything else to the window, and stop accumulating
            // dirty regions pending upload.
            self.gpu = None;
            self.glyphs.mask.dirty = None;
            self.glyphs.color.dirty = None;
            self.size = (0, 0);
            if self.gpu_shown && gpu::Gpu::KEEPS_WINDOW {
                elog!("midterm: fallo de la GPU, se vuelve a abrir");
                self.gpu_lost(now);
                return false;
            }
            elog!("midterm: fallo de la GPU, usando CPU");
        }
        if self.surface.is_none() {
            self.surface = cpu_surface(&self.window).ok();
        }
        let Some(surface) = &mut self.surface else { return false };
        if self.size != (w, h) {
            if surface.resize(nw, nh).is_err() {
                return false;
            }
            self.size = (w, h);
            self.previous.clear();
            self.tiles.clear();
        }
        let image_key = self.image.as_ref().map(|(k, ..)| *k);
        let seed = clear.iter().fold(self.glyphs.epoch ^ image_key.unwrap_or(0), |s, f| {
            (s.rotate_left(7) ^ f.to_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let hashes = &mut self.tiles_scratch;
        soft::tiles_into(hashes, frame, w, h, seed, cursor);
        if hashes == &self.tiles && !self.exposed && self.capture.as_ref().is_none_or(|px| !px.is_empty()) {
            return true;
        }

        // The compositor needs to know what changed relative to the window it is showing.
        // The buffer it lends us, however, may contain an earlier frame (Wayland).
        let cols = w.div_ceil(soft::TILE);
        let full = [0.0, 0.0, w as f32, h as f32];
        let visible = soft::damage_into(&mut self.dirty_scratch, &self.tiles, hashes, cols);
        self.damage.clear();
        visible.each((w, h), full, |[x0, y0, x1, y1]| {
            self.damage.push(Rect {
                x: x0 as u32,
                y: y0 as u32,
                width: NonZeroU32::new((x1 - x0) as u32).unwrap(),
                height: NonZeroU32::new((y1 - y0) as u32).unwrap(),
            });
        });

        let Ok(mut buf) = surface.buffer_mut() else { return false };
        let age = buf.age();
        let repaint = if age == 1 {
            visible
        } else {
            let old = if age == 2 { self.previous.as_slice() } else { &[] };
            soft::damage_into(&mut self.dirty_scratch, old, hashes, cols)
        };
        let scene = soft::Scene {
            frame,
            mask: self.glyphs.mask.pixels(),
            color: self.glyphs.color.pixels(),
            image: self.image.as_ref().map(|(_, w, h, px)| (px.as_slice(), *w, *h)),
            clear,
        };
        // Blending only reads pixels from tiles previously filled with the background.
        // The high byte of the remaining pixels is already zero, as required by softbuffer (0RGB).
        let mut t = Target { px: bytemuck::cast_slice_mut(&mut buf), stride: w * 4, w, h };
        soft::repaint(&mut t, &repaint, &scene, cursor, Sprites::Now);
        repaint.each((w, h), full, |[x0, y0, x1, y1]| {
            for y in y0..y1 {
                for px in &mut buf[y * w + x0..y * w + x1] {
                    *px = px.to_le() & 0x00ff_ffff;
                }
            }
        });
        if self.verify {
            let mut reference = vec![0; w * h * 4];
            let mut t = Target { px: &mut reference, stride: w * 4, w, h };
            soft::paint(&mut t, [0, 0, w, h], [0.0, 0.0], &scene, cursor, Sprites::Now);
            let diff = reference
                .as_chunks::<4>()
                .0
                .iter()
                .zip(buf.iter())
                .filter(|(p, q)| u32::from_le_bytes(**p) & 0x00ff_ffff != **q)
                .count();
            elog!("verify: {diff} distintos (age={age}, {} baldosas)", repaint.changed);
        }
        if let Some(px) = &mut self.capture {
            px.clear();
            px.extend(buf.iter().flat_map(|v| [(*v >> 16) as u8, (*v >> 8) as u8, *v as u8, 255]));
        }
        let shown =
            if self.exposed || self.damage.is_empty() { buf.present() } else { buf.present_with_damage(&self.damage) };
        if shown.is_err() {
            self.previous.clear();
            self.tiles.clear();
            return false;
        }
        self.exposed = false;
        std::mem::swap(&mut self.previous, &mut self.tiles);
        std::mem::swap(&mut self.tiles, hashes);
        true
    }

    /// Records a GPU failure and when to retry opening it.
    fn gpu_lost(&mut self, now: Instant) {
        let before = self.gpu_failed.filter(|(at, _)| now.saturating_duration_since(*at) < GPU_STABLE);
        let n = before.map_or(0, |(_, n)| n).saturating_add(1);
        self.gpu_failed = Some((now, n));
        self.gpu_retry = Some(now + gpu_delay(n));
    }

    /// On Linux, the renderer is chosen when creating the window.
    pub fn prefer_gpu(&mut self) {}

    /// When to check again (`settle`): the next cursor or indicator change.
    pub fn trim(&mut self) -> Option<Instant> {
        self.anim.next
    }

    /// True, once per change, when the blinking cursor or an activity indicator needs
    /// to change: another frame must be painted.
    pub fn settle(&mut self) -> bool {
        let now = Instant::now();
        let due = self.anim.next.is_some_and(|t| now >= t);
        if due {
            self.anim.next = self.anim.next_after(now);
        }
        due
    }

    /// Reads the last frame (for test screenshots): RGBA, top row first.
    pub fn read_pixels(&mut self, width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        if self.size != (w, h) {
            return vec![0; w * h * 4];
        }
        let shot = if self.continuous_capture { self.capture.clone() } else { self.capture.take() };
        shot.filter(|px| px.len() == w * h * 4).unwrap_or_else(|| vec![0; w * h * 4])
    }

    #[cfg(feature = "bench")]
    pub fn request_capture(&mut self) {
        self.capture = Some(Vec::new());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blink::{PERIOD_MS, STEPS};

    #[test]
    fn the_cursor_blinks_without_fades() {
        let epoch = Instant::now();
        let at = |ms: u64| epoch + Duration::from_millis(ms);
        assert!(cursor_on(epoch, at(0)));
        assert!(!cursor_on(epoch, at(STEPS[1].0)));
        assert!(cursor_on(epoch, at(STEPS[2].0)));
        assert!(cursor_on(epoch, at(PERIOD_MS + 1)));
        // The next change, from on to off and from off to the next cycle.
        assert_eq!(next_blink(epoch, at(1)), Some(at(STEPS[1].0)));
        assert_eq!(next_blink(epoch, at(STEPS[2].0)), Some(at(PERIOD_MS + STEPS[1].0)));
        assert_eq!(next_blink(epoch, at((crate::blink::CYCLES - 1) * PERIOD_MS + STEPS[2].0)), None);
        // After the cycles, steady.
        assert_eq!(next_blink(epoch, at(crate::blink::CYCLES * PERIOD_MS)), None);
    }

    #[test]
    fn sprite_damage_tracks_its_pixels_even_with_the_same_step() {
        let tiles = |x, color| {
            let mut f = Frame::new();
            f.begin_sprite(super::super::L_UI, [x, 1.0, 10.0, 10.0], 80, 0);
            f.sprite_step();
            f.sprite_rounded(x, 1.0, 10.0, 10.0, 0.0, color);
            let mut out = Vec::new();
            soft::tiles_into(&mut out, &f, 256, 64, 1, true);
            out
        };
        let red = Color::rgb(255, 0, 0);
        let before = tiles(1.0, red);
        for after in [tiles(2.0, red), tiles(1.0, Color::rgb(0, 255, 0))] {
            assert_eq!(soft::damage(&before, &after, 2).0, [true, false, false, false]);
        }
    }

    #[test]
    fn sprites_step_on_their_grid() {
        let epoch = Instant::now();
        let a = Anim { sprites: Some((epoch, 80)), ..Anim::default() };
        assert_eq!(a.next_after(epoch + Duration::from_millis(10)), Some(epoch + Duration::from_millis(80)));
        assert_eq!(a.next_after(epoch + Duration::from_millis(80)), Some(epoch + Duration::from_millis(160)));
    }
}
