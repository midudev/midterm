//! Linux (y WSLg): todo se pinta por CPU (`soft`) y softbuffer lo enseña en la ventana, por
//! Wayland o por X11. Sin GPU no hay memoria de vídeo que reservar ni drivers que cargar, y una
//! terminal cambia poco de un frame a otro: solo se repintan las baldosas que han cambiado y
//! solo esas se mandan al compositor.
//!
//! Lo que en macOS anima Core Animation sin frames (el parpadeo del cursor, los indicadores de
//! actividad) aquí pide un frame en cada cambio (`settle` y `trim`), que repinta solo su zona.

use std::num::NonZeroU32;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use softbuffer::{Context, Rect, Surface};
use winit::window::Window;

use super::soft::{self, Target};
use super::{Frame, GlyphHasher, Glyphs, Sprites};
use crate::config::Color;

type Shown = Surface<Arc<Window>, Arc<Window>>;

pub struct Renderer {
    glyphs: Glyphs,
    surface: Shown,
    /// Lo pintado, BGRA premultiplicado: de aquí se copia a los buffers de softbuffer, que pueden
    /// llegar con un frame viejo (o nada) dentro.
    canvas: Vec<u8>,
    size: (usize, usize),
    /// Resumen de cada baldosa de `canvas` (ver `soft::tiles_into`).
    tiles: Vec<u64>,
    tiles_scratch: Vec<u64>,
    dirty_scratch: Vec<bool>,
    /// Zonas de `canvas` cambiadas desde el último frame enseñado.
    damage: Vec<Rect>,
    /// La imagen de `Frame::image`: clave, ancho, alto y RGBA premultiplicado.
    image: Option<(u64, usize, usize, Vec<u8>)>,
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
    let at = STEPS.iter().map(|&(at, _)| at).find(|&at| at > t).map_or((cycle + 1) * PERIOD_MS, |at| cycle * PERIOD_MS + at);
    Some(epoch + Duration::from_millis(at))
}

impl Renderer {
    pub fn new(window: &Arc<Window>) -> Result<Renderer, String> {
        let context = Context::new(window.clone()).map_err(|e| format!("softbuffer: {e}"))?;
        let surface = Surface::new(&context, window.clone()).map_err(|e| format!("softbuffer: {e}"))?;
        Ok(Renderer {
            glyphs: Glyphs::new(),
            surface,
            canvas: Vec::new(),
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

    /// Las ventanas de Linux van siempre opacas (softbuffer no lleva transparencia).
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

    /// Pinta el frame (solo las baldosas que han cambiado) y lo enseña. False si no se pudo.
    pub fn draw(&mut self, frame: &Frame, width: u32, height: u32, clear: Color, _sync: bool) -> bool {
        let now = Instant::now();
        let (Some(nw), Some(nh)) = (NonZeroU32::new(width), NonZeroU32::new(height)) else { return false };
        let (w, h) = (width as usize, height as usize);
        if self.size != (w, h) {
            if self.surface.resize(nw, nh).is_err() {
                return false;
            }
            self.size = (w, h);
            self.canvas = vec![0; w * h * 4];
            self.tiles.clear();
        }
        self.anim.blink = frame.blink;
        self.anim.sprites = (!frame.sprites.is_empty())
            .then(|| (frame.sprite_epoch.unwrap_or(now), frame.sprites.iter().map(|s| s.step_ms).min().unwrap_or(1)));
        self.anim.next = self.anim.next_after(now);
        let cursor = frame.blink.is_none_or(|epoch| cursor_on(epoch, now));

        let a = clear.0[3];
        let clear = [clear.0[0] * a, clear.0[1] * a, clear.0[2] * a, a];
        let image_key = self.image.as_ref().map(|(k, ..)| *k);
        let seed = clear.iter().fold(self.glyphs.epoch ^ image_key.unwrap_or(0), |s, f| {
            (s.rotate_left(7) ^ f.to_bits() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
        });
        let mut hashes = std::mem::take(&mut self.tiles_scratch);
        soft::tiles_into(&mut hashes, frame, w, h, seed, cursor);
        mix_sprites(&mut hashes, frame, w, h);
        let cols = w.div_ceil(soft::TILE);
        let mut dirty = std::mem::take(&mut self.dirty_scratch);
        // Solo se repintan (y se mandan al compositor) las baldosas que han cambiado.
        let dmg = soft::damage_into(&mut dirty, &self.tiles, &hashes, cols);
        if dmg.changed > 0 {
            let scene = soft::Scene {
                frame,
                mask: self.glyphs.mask.pixels(),
                color: self.glyphs.color.pixels(),
                image: self.image.as_ref().map(|(_, w, h, px)| (px.as_slice(), *w, *h)),
                clear,
            };
            let mut t = Target { px: &mut self.canvas, stride: w * 4, w, h };
            soft::repaint(&mut t, &dmg, &scene, cursor, Sprites::Now);
            dmg.each((w, h), [0.0, 0.0, w as f32, h as f32], |[x0, y0, x1, y1]| {
                self.damage.push(Rect {
                    x: x0 as u32,
                    y: y0 as u32,
                    width: NonZeroU32::new((x1 - x0) as u32).unwrap_or(NonZeroU32::MIN),
                    height: NonZeroU32::new((y1 - y0) as u32).unwrap_or(NonZeroU32::MIN),
                });
            });
        }
        self.dirty_scratch = dirty;
        std::mem::swap(&mut self.tiles, &mut hashes);
        self.tiles_scratch = hashes;
        if self.damage.is_empty() {
            return true;
        }
        self.present()
    }

    /// Copia lo que ha cambiado de `canvas` al buffer de softbuffer y lo enseña. Un buffer que no
    /// es el del frame anterior (los compositores alternan dos o tres) se copia entero.
    fn present(&mut self) -> bool {
        let (w, h) = self.size;
        let Ok(mut buf) = self.surface.buffer_mut() else { return false };
        let whole = buf.age() != 1;
        let full = [Rect { x: 0, y: 0, width: NonZeroU32::new(w as u32).unwrap(), height: NonZeroU32::new(h as u32).unwrap() }];
        let rects: &[Rect] = if whole { &full } else { &self.damage };
        for r in rects {
            let (x0, x1) = (r.x as usize, (r.x + r.width.get()) as usize);
            for y in r.y as usize..(r.y + r.height.get()) as usize {
                let src = &self.canvas[(y * w + x0) * 4..(y * w + x1) * 4];
                let dst = &mut buf[y * w + x0..y * w + x1];
                for (d, s) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                    // B G R A en memoria → 0RGB.
                    *d = u32::from_le_bytes([s[0], s[1], s[2], 0]);
                }
            }
        }
        let shown = if whole { buf.present() } else { buf.present_with_damage(&self.damage) };
        self.damage.clear();
        shown.is_ok()
    }

    /// Todo va por CPU: no hay GPU a la que pasar las transiciones.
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
    pub fn read_pixels(&self, width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (width as usize, height as usize);
        if self.size != (w, h) {
            return vec![0; w * h * 4];
        }
        let mut out = self.canvas.clone();
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA → RGBA
        }
        out
    }
}

/// Mezcla en el resumen de cada baldosa el paso que toca de los dibujos animados que la tocan:
/// `tiles_into` no los cuenta (en macOS van en sus capas).
fn mix_sprites(tiles: &mut [u64], frame: &Frame, w: usize, h: usize) {
    use std::hash::{Hash, Hasher};
    let cols = w.div_ceil(soft::TILE);
    let rows = h.div_ceil(soft::BAND);
    for (k, s) in frame.sprites.iter().enumerate() {
        let [x, y, sw, sh] = s.rect;
        if x + sw <= 0.0 || y + sh <= 0.0 || x >= w as f32 || y >= h as f32 || cols == 0 || rows == 0 {
            continue;
        }
        let mut hs = GlyphHasher::default();
        (k, s.now, s.layer).hash(&mut hs);
        let v = hs.finish();
        let c0 = (x.max(0.0) as usize / soft::TILE).min(cols - 1);
        let c1 = (((x + sw).max(0.0) as usize) / soft::TILE).min(cols - 1);
        let b0 = (y.max(0.0) as usize / soft::BAND).min(rows - 1);
        let b1 = (((y + sh).max(0.0) as usize) / soft::BAND).min(rows - 1);
        for b in b0..=b1 {
            for c in c0..=c1 {
                let t = &mut tiles[b * cols + c];
                *t = (t.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95) | 1;
            }
        }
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
        assert_eq!(next_blink(epoch, at(STEPS[2].0)), Some(at(PERIOD_MS)));
        // Tras los ciclos, fijo.
        assert_eq!(next_blink(epoch, at(crate::blink::CYCLES * PERIOD_MS)), None);
    }

    #[test]
    fn sprites_step_on_their_grid() {
        let epoch = Instant::now();
        let a = Anim { sprites: Some((epoch, 80)), ..Anim::default() };
        assert_eq!(a.next_after(epoch + Duration::from_millis(10)), Some(epoch + Duration::from_millis(80)));
        assert_eq!(a.next_after(epoch + Duration::from_millis(80)), Some(epoch + Duration::from_millis(160)));
    }
}
