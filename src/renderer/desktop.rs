//! Vulkan en Linux y WSLg, Direct3D 12 en Windows. Los dos comparten la ruta de CPU.
//! La ruta por CPU repinta solo las baldosas que cambian.
//!
//! Lo que en macOS anima Core Animation sin frames (el parpadeo del cursor, los indicadores de
//! actividad) aquí pide un frame en cada cambio (`settle` y `trim`).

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
    /// La GPU ya ha enseñado algún frame en esta ventana.
    gpu_shown: bool,
    /// El último fallo de la GPU y cuántos van seguidos.
    gpu_failed: Option<(Instant, u32)>,
    /// Cuándo se vuelve a abrir la GPU perdida.
    gpu_retry: Option<Instant>,
    surface: Option<Shown>,
    expose_full: bool,
    exposed: bool,
    requested: std::cell::Cell<bool>,
    size: (usize, usize),
    /// Resúmenes de los dos últimos frames presentados, no de los dos últimos intentos.
    tiles: Vec<u64>,
    previous: Vec<u64>,
    /// Solo las capturas de prueba conservan una copia de la ventana.
    capture: Option<Vec<u8>>,
    continuous_capture: bool,
    verify: bool,
    tiles_scratch: Vec<u64>,
    dirty_scratch: Vec<bool>,
    /// Zonas cambiadas desde el último frame enseñado.
    damage: Vec<Rect>,
    /// La imagen de `Frame::image`: clave, ancho, alto y RGBA premultiplicado.
    image: Option<Image>,
    /// Lo que se anima solo, según el último frame (ver `settle`).
    anim: Anim,
}

#[derive(Default)]
struct Anim {
    /// Desde cuándo parpadea el cursor (`Frame::blink`).
    blink: Option<Instant>,
    /// Desde cuándo cuentan los pasos de los dibujos animados, y cada cuánto avanzan.
    sprites: Option<(Instant, u64)>,
    /// Cuándo cambia lo que se ve: hay que pintar otro frame.
    next: Option<Instant>,
}

impl Anim {
    /// El siguiente cambio después de `now`.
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

/// ¿Se ve el cursor que parpadea desde `epoch`? Sin fundidos: encendido y apagado, como `STEPS`
/// (un fundido costaría un frame entero por paso).
fn cursor_on(epoch: Instant, now: Instant) -> bool {
    use crate::blink::{CYCLES, PERIOD_MS, STEPS};
    let ms = now.saturating_duration_since(epoch).as_millis() as u64;
    if ms >= CYCLES * PERIOD_MS {
        return true;
    }
    let t = ms % PERIOD_MS;
    STEPS.iter().rev().find(|&&(at, _)| at <= t).is_none_or(|&(_, v)| v > 0.5)
}

/// Cuándo se enciende o se apaga el cursor la próxima vez, si aún parpadea.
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

/// Cuánto se espera para abrir la GPU tras el fallo seguido número `n`.
fn gpu_delay(n: u32) -> Duration {
    Duration::from_millis(match n {
        0 | 1 => 0,
        n => (250 << (n - 2).min(5)).min(5000),
    })
}

/// Con este tiempo sin fallar, el siguiente fallo de la GPU es otro problema.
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

    /// El frame ya viene en píxeles físicos: no hay nada que escalar.
    pub fn set_scale(&self, _scale: f64) {}

    /// Las ventanas de Linux y Windows van siempre opacas (softbuffer no lleva transparencia).
    pub fn set_opaque(&self, _opaque: bool) {}

    /// Guarda la imagen que dibuja `Frame::image` (RGBA premultiplicado, fila de arriba primero).
    /// Con la misma `key` que la última vez no hace nada.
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

    /// winit también traduce Expose a RedrawRequested sin cambiar la visibilidad
    /// (p. ej. al mover una ventana que tapa solo una parte de esta).
    pub fn redraw_requested(&mut self) {
        if !self.requested.replace(false) {
            self.expose();
        }
    }

    /// X11 y Win32 pueden perder el contenido de la ventana al taparla, aunque la memoria
    /// compartida siga intacta. Al volver a verla se envía toda, sin volver a pintarla.
    pub fn expose(&mut self) {
        self.exposed = self.expose_full;
    }

    /// Pinta el frame y lo enseña. False si no se pudo.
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
            // Mientras tanto se queda lo que se veía, y `settle` pide otro frame.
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
            // Soltar la GPU antes de conectar otra cosa a la ventana, y dejar de acumular las
            // regiones pendientes de subir.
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

        // El compositor necesita saber qué cambia respecto a la ventana que está enseñando.
        // El buffer que nos presta, en cambio, puede contener un frame anterior (Wayland).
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
        // La mezcla solo lee los píxeles de las baldosas que antes ha rellenado de fondo.
        // El byte alto de las demás ya es cero, como pide softbuffer (0RGB).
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

    /// Apunta un fallo de la GPU y cuándo volver a abrirla.
    fn gpu_lost(&mut self, now: Instant) {
        let before = self.gpu_failed.filter(|(at, _)| now.saturating_duration_since(*at) < GPU_STABLE);
        let n = before.map_or(0, |(_, n)| n).saturating_add(1);
        self.gpu_failed = Some((now, n));
        self.gpu_retry = Some(now + gpu_delay(n));
    }

    /// En Linux se elige el renderizador al crear la ventana.
    pub fn prefer_gpu(&mut self) {}

    /// Cuándo hay que volver a mirar (`settle`): el próximo cambio del cursor o de un indicador.
    pub fn trim(&mut self) -> Option<Instant> {
        self.anim.next
    }

    /// True, una vez por cambio, cuando el cursor que parpadea o un indicador de actividad tiene
    /// que cambiar: hay que pintar otro frame.
    pub fn settle(&mut self) -> bool {
        let now = Instant::now();
        let due = self.anim.next.is_some_and(|t| now >= t);
        if due {
            self.anim.next = self.anim.next_after(now);
        }
        due
    }

    /// Lee el último frame (para capturas de prueba): RGBA, fila de arriba primero.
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
        // El próximo cambio, del encendido al apagado y del apagado al ciclo siguiente.
        assert_eq!(next_blink(epoch, at(1)), Some(at(STEPS[1].0)));
        assert_eq!(next_blink(epoch, at(STEPS[2].0)), Some(at(PERIOD_MS + STEPS[1].0)));
        assert_eq!(next_blink(epoch, at((crate::blink::CYCLES - 1) * PERIOD_MS + STEPS[2].0)), None);
        // Tras los ciclos, fijo.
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
