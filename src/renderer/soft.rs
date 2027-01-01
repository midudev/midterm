//! Pintado por CPU de un `Frame`: hace lo mismo que los shaders de Metal (`macos.rs`), píxel a
//! píxel, en una memoria BGRA cualquiera (`Target`).
//!
//! En macOS existe por la memoria: en cuanto hay un command buffer de Metal, su driver reserva
//! unos 200 MB que no suelta hasta varios segundos después del último, pinte lo que pinte. Los
//! frames sueltos (un spinner, teclear, un panel que se refresca) se pintan aquí, en superficies
//! (`IOSurface`) que enseña Core Animation, y solo las baldosas de la ventana que han cambiado;
//! Metal queda para las ráfagas. En Linux se pinta todo aquí (ver `linux.rs`).

use super::{Frame, Sprites, GLYPH_STRIDE, L_CURSOR, RECT_STRIDE};

/// Alto y ancho, en píxeles, de las baldosas en las que se mira qué ha cambiado.
pub const BAND: usize = 32;
pub const TILE: usize = 128;

/// Dónde se pinta: `w`×`h` píxeles BGRA premultiplicados, con `stride` bytes por fila.
pub struct Target<'a> {
    pub px: &'a mut [u8],
    pub stride: usize,
    pub w: usize,
    pub h: usize,
}

impl Target<'_> {
    /// Los bytes de los píxeles `x0..x1` de la fila `y`.
    #[inline(always)]
    fn span(&mut self, y: usize, x0: usize, x1: usize) -> &mut [u8] {
        let at = y * self.stride;
        &mut self.px[at + x0 * 4..at + x1 * 4]
    }

    /// Los cuatro bytes del píxel `x, y`.
    #[inline(always)]
    fn pixel(&mut self, x: usize, y: usize) -> &mut [u8; 4] {
        &mut self.span(y, x, x + 1).as_chunks_mut::<4>().0[0]
    }

    /// La fila `y` entera.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn row(&self, y: usize) -> &[u8] {
        let at = y * self.stride;
        &self.px[at..at + self.w * 4]
    }
}

/// Rellena los píxeles de `span` con `px` (B G R A en memoria).
#[inline(always)]
fn fill(span: &mut [u8], px: u32) {
    span.as_chunks_mut::<4>().0.fill(px.to_le_bytes());
}

/// Lo que hay que pintar: el frame, los atlas de glifos (bytes y lado) y el color de fondo.
pub struct Scene<'a> {
    pub frame: &'a Frame,
    pub mask: (&'a [u8], usize),
    pub color: (&'a [u8], usize),
    /// La imagen de `Frame::image` (RGBA premultiplicado, ancho y alto), si este sistema la pinta
    /// por CPU (Linux). macOS pinta por Metal los frames que llevan imagen.
    pub image: Option<(&'a [u8], usize, usize)>,
    pub clear: [f32; 4],
}

/// Resumen de lo que se pinta en cada baldosa de `TILE`×`BAND` píxeles de una ventana de `w`×`h`,
/// por filas (`w.div_ceil(TILE)` en cada una): dos frames con el mismo resumen en una baldosa
/// pintan allí lo mismo. `seed` cambia con todo lo demás que afecta al resultado (fondo, atlas,
/// tamaño). Reutiliza el buffer `out`.
pub fn tiles_into(out: &mut Vec<u64>, frame: &Frame, w: usize, h: usize, seed: u64, cursor: bool) {
    let (cols, rows) = (w.div_ceil(TILE), h.div_ceil(BAND));
    out.clear();
    out.resize(cols * rows, seed | 1);
    if out.is_empty() {
        return;
    }
    const K: u64 = 0x517c_c1b7_2722_0a95;
    for (i, l) in frame.layers.iter().enumerate() {
        if i == L_CURSOR && !cursor {
            continue;
        }
        // La longitud constante permite desenrollar el hash de cada instancia. En Linux
        // cuentan también la posición, el color y la forma del paso visible de cada indicador.
        let mut add = |inst: &[f32]| {
            let (x0, x1) = (inst[0], inst[0] + inst[2]);
            let (y0, y1) = (inst[1], inst[1] + inst[3]);
            if y1 <= 0.0 || y0 >= h as f32 || x1 <= 0.0 || x0 >= w as f32 {
                return;
            }
            let mut v = (i * 31 + inst.len()) as u64;
            for f in inst {
                v = (v.rotate_left(5) ^ f.to_bits() as u64).wrapping_mul(K);
            }
            let b0 = y0 as usize / BAND;
            let b1 = (y1 as usize / BAND).min(rows - 1);
            let c0 = x0 as usize / TILE;
            let c1 = (x1 as usize / TILE).min(cols - 1);
            for row in out[b0 * cols..(b1 + 1) * cols].chunks_exact_mut(cols) {
                for t in &mut row[c0..=c1] {
                    *t = (t.rotate_left(5) ^ v).wrapping_mul(K);
                }
            }
        };
        for r in l.rects.as_chunks::<RECT_STRIDE>().0 {
            add(r);
        }
        #[cfg(any(windows, target_os = "linux"))]
        for r in frame.sprite_rects_in(i, Sprites::Now) {
            add(r);
        }
        for g in l.glyphs.as_chunks::<GLYPH_STRIDE>().0 {
            add(g);
        }
    }
}

/// Baldosas que hay que repintar para pasar de un frame a otro.
pub struct Damage<'a> {
    cols: usize,
    dirty: &'a [bool],
    bounds: [f32; 4],
    /// Cuántas son.
    pub changed: usize,
}

/// Las baldosas en las que `new` no resume lo mismo que `old` (lo que ya hay pintado),
/// reutilizando el buffer `dirty`.
pub fn damage_into<'a>(dirty: &'a mut Vec<bool>, old: &[u64], new: &[u64], cols: usize) -> Damage<'a> {
    dirty.clear();
    dirty.reserve(new.len());
    let mut changed = 0;
    for (i, h) in new.iter().enumerate() {
        let d = old.get(i) != Some(h);
        dirty.push(d);
        changed += d as usize;
    }
    // Una sola caja para descartar de golpe el texto que queda lejos del cambio.
    let mut bounds = [usize::MAX, usize::MAX, 0, 0];
    for (b, row) in dirty.chunks_exact(cols.max(1)).enumerate() {
        if let Some(first) = row.iter().position(|&d| d) {
            let last = row.iter().rposition(|&d| d).unwrap();
            bounds[0] = bounds[0].min(first * TILE);
            bounds[1] = bounds[1].min(b * BAND);
            bounds[2] = bounds[2].max((last + 1) * TILE);
            bounds[3] = (b + 1) * BAND;
        }
    }
    Damage { cols, dirty, changed, bounds: bounds.map(|v| v as f32) }
}

#[cfg(test)]
pub fn damage(old: &[u64], new: &[u64], cols: usize) -> (Vec<bool>, usize) {
    let mut dirty = Vec::new();
    let changed = damage_into(&mut dirty, old, new, cols).changed;
    (dirty, changed)
}

impl Damage<'_> {
    /// Llama a `f` con cada tramo de baldosas seguidas (x0, y0, x1, y1 en píxeles de una
    /// superficie de `w`×`h`) que hay que repintar en la zona del frame `x0..x1` × `y0..y1`.
    pub(super) fn each(&self, (w, h): (usize, usize), [x0, y0, x1, y1]: [f32; 4], mut f: impl FnMut([usize; 4])) {
        let [left, top, right, bottom] = self.bounds;
        if x1 <= left || y1 <= top || x0 >= right || y0 >= bottom {
            return;
        }
        let rows = self.dirty.len() / self.cols.max(1);
        if rows == 0 || y1 <= 0.0 || y0 >= h as f32 || x1 <= 0.0 || x0 >= w as f32 {
            return;
        }
        // Las mismas baldosas en las que `tiles` cuenta lo que ocupa esa zona.
        let b0 = (y0.max(0.0) as usize / BAND).min(rows - 1);
        let b1 = (y1.max(0.0) as usize / BAND).min(rows - 1);
        let c0 = (x0.max(0.0) as usize / TILE).min(self.cols - 1);
        let c1 = (x1.max(0.0) as usize / TILE).min(self.cols - 1);
        for b in b0..=b1 {
            let row = &self.dirty[b * self.cols..(b + 1) * self.cols];
            let mut c = c0;
            while c <= c1 {
                if !row[c] {
                    c += 1;
                    continue;
                }
                let start = c;
                while c <= c1 && row[c] {
                    c += 1;
                }
                f([start * TILE, b * BAND, (c * TILE).min(w), ((b + 1) * BAND).min(h)]);
            }
        }
    }
}

/// Repinta en `t` las baldosas de `dmg` con lo que el frame tiene en ellas, como `paint`: el
/// fondo y las capas en orden. El resto de `t` no se toca: con un panel al lado de otro, lo que
/// pasa en uno no repinta el otro, y las zonas vacías que siguen vacías tampoco se rellenan. De
/// los dibujos animados, lo que diga `sprites` (en macOS, ninguno: van en sus capas).
pub fn repaint(t: &mut Target, dmg: &Damage, sc: &Scene, cursor: bool, sprites: Sprites) {
    if dmg.changed == 0 {
        return;
    }
    if dmg.changed == dmg.dirty.len() {
        return paint(t, [0, 0, t.w, t.h], [0.0, 0.0], sc, cursor, sprites);
    }
    let size = (t.w, t.h);
    let whole = [0.0, 0.0, t.w as f32, t.h as f32];
    let c = sc.clear;
    let bg = u32::from_le_bytes([quant(c[2]), quant(c[1]), quant(c[0]), quant(c[3])]);
    dmg.each(size, whole, |clip| {
        for y in clip[1]..clip[3] {
            fill(t.span(y, clip[0], clip[2]), bg);
        }
    });
    let area = |i: &[f32]| [i[0], i[1], i[0] + i[2], i[1] + i[3]];
    let mut ink = Ink::default();
    for (i, l) in sc.frame.layers.iter().enumerate() {
        if i == L_CURSOR && !cursor {
            continue;
        }
        for r in l.rects.as_chunks::<RECT_STRIDE>().0 {
            // La tabla del color, solo si el rectángulo toca algo que se repinta.
            let mut flat = None;
            dmg.each(size, area(r), |clip| rect(t, clip, [0.0, 0.0], r, flat.get_or_insert_with(|| Flat::of(r))));
        }
        for r in sc.frame.sprite_rects_in(i, sprites) {
            dmg.each(size, area(r), |clip| rect(t, clip, [0.0, 0.0], r, &Flat::of(r)));
        }
        for g in l.glyphs.as_chunks::<GLYPH_STRIDE>().0 {
            dmg.each(size, area(g), |clip| glyph(t, clip, [0.0, 0.0], sc, g, &mut ink));
        }
    }
}

/// Un valor entre 0 y 1 como byte, con el redondeo de la GPU: al más cercano, sobre el producto
/// exacto (por eso en `f64`).
#[inline(always)]
fn quant(v: f32) -> u8 {
    (v as f64 * 255.0 + 0.5) as u8
}

/// Un byte como lo lee la GPU de una textura: entre 0 y 1.
const UNORM: [f32; 256] = {
    let mut t = [0.0; 256];
    let mut i = 0;
    while i < 256 {
        t[i] = i as f32 / 255.0;
        i += 1;
    }
    t
};

/// Mezcla `src` (r, g, b, a premultiplicados) sobre el píxel con la misma aritmética que la GPU
/// (comprobado bit a bit con `MIDTERM_RENDER=check`): `dst·(1 − a) + src` en una sola operación
/// (`mul_add`) de `f32`.
#[inline(always)]
fn blend(p: &mut [u8; 4], src: [f32; 4]) {
    let k = 1.0 - src[3];
    p[0] = quant(UNORM[p[0] as usize].mul_add(k, src[2]));
    p[1] = quant(UNORM[p[1] as usize].mul_add(k, src[1]));
    p[2] = quant(UNORM[p[2] as usize].mul_add(k, src[0]));
    p[3] = quant(UNORM[p[3] as usize].mul_add(k, src[3]));
}

/// Primer píxel cuyo centro queda a la derecha de `v` (o debajo): la regla de la GPU para
/// decidir qué píxeles cubre un rectángulo.
#[inline]
fn edge(v: f32, lo: usize, hi: usize) -> usize {
    ((v - 0.5).ceil().max(lo as f32) as usize).min(hi)
}

/// Pinta en la zona `clip` (x0, y0, x1, y1) de `t` lo que el frame tiene ahí, siendo `origin`
/// el punto del frame que cae en la esquina de `t`: primero el fondo y luego las capas en orden.
/// El cursor de `L_CURSOR`, solo con `cursor`; de los dibujos animados, lo que diga `sprites`.
pub fn paint(t: &mut Target, clip: [usize; 4], origin: [f32; 2], sc: &Scene, cursor: bool, sprites: Sprites) {
    let clip = [clip[0].min(t.w), clip[1].min(t.h), clip[2].min(t.w), clip[3].min(t.h)];
    if clip[0] >= clip[2] || clip[1] >= clip[3] {
        return;
    }
    let c = sc.clear;
    let bg = u32::from_le_bytes([quant(c[2]), quant(c[1]), quant(c[0]), quant(c[3])]);
    for y in clip[1]..clip[3] {
        fill(t.span(y, clip[0], clip[2]), bg);
    }
    // Zona del frame que se ve, para saltarse lo que cae fuera.
    let (fy0, fy1) = (clip[1] as f32 + origin[1], clip[3] as f32 + origin[1]);
    let (fx0, fx1) = (clip[0] as f32 + origin[0], clip[2] as f32 + origin[0]);
    let visible = |i: &[f32]| i[1] < fy1 && i[1] + i[3] > fy0 && i[0] < fx1 && i[0] + i[2] > fx0;
    let f = sc.frame;
    let mut ink = Ink::default();
    for (i, l) in f.layers.iter().enumerate() {
        if i == L_CURSOR && !cursor {
            continue;
        }
        for r in l.rects.as_chunks::<RECT_STRIDE>().0.iter().filter(|r| visible(*r)) {
            rect(t, clip, origin, r, &Flat::of(r));
        }
        for r in f.sprite_rects_in(i, sprites).filter(|r| visible(r)) {
            rect(t, clip, origin, r, &Flat::of(r));
        }
        for g in l.glyphs.as_chunks::<GLYPH_STRIDE>().0.iter().filter(|g| visible(*g)) {
            glyph(t, clip, origin, sc, g, &mut ink);
        }
    }
}

/// Un color (r, g, b, a premultiplicados) listo para mezclarlo sobre muchos píxeles seguidos con
/// el mismo resultado que `blend` en cada uno: opaco es un valor fijo y, si no, lo que sale solo
/// depende del byte que había, así que se calcula una vez para los 256 de cada canal. Mezclar
/// píxel a píxel el velo de un panel sin foco era lo que más CPU gastaba al pintar.
struct Flat {
    src: [f32; 4],
    solid: Option<u32>,
    /// Por canal, en el orden de la memoria (B G R A): el byte que queda sobre cada byte.
    lut: Option<[[u8; 256]; 4]>,
}

impl Flat {
    /// El color de un rectángulo (x y w h r g b a radio). Con pocos píxeles no compensa la tabla.
    fn of(r: &[f32]) -> Flat {
        let a = r[7];
        let src = [r[4] * a, r[5] * a, r[6] * a, a];
        let area = (r[2] * r[3]) as usize;
        if src[3] >= 1.0 {
            let px = u32::from_le_bytes([quant(src[2]), quant(src[1]), quant(src[0]), 255]);
            return Flat { src, solid: Some(px), lut: None };
        }
        let lut = (area >= 1024).then(|| {
            let k = 1.0 - src[3];
            let mut lut = [[0u8; 256]; 4];
            for (ch, s) in [src[2], src[1], src[0], src[3]].into_iter().enumerate() {
                for (d, out) in lut[ch].iter_mut().enumerate() {
                    *out = quant(UNORM[d].mul_add(k, s));
                }
            }
            lut
        });
        Flat { src, solid: None, lut }
    }

    /// Mezcla el color sobre los píxeles `x0..x1` de la fila `py`.
    fn span(&self, t: &mut Target, py: usize, x0: usize, x1: usize) {
        if x0 >= x1 {
            return;
        }
        let row = t.span(py, x0, x1).as_chunks_mut::<4>().0;
        if let Some(px) = self.solid {
            row.fill(px.to_le_bytes());
        } else if let Some(lut) = &self.lut {
            // Casi todo son tramos del mismo color (el fondo): se aprovecha el último.
            let (mut last, mut out) = ([0u8; 4], [0u8; 4]);
            let mut known = false;
            for d in row {
                if !known || *d != last {
                    last = *d;
                    out = [
                        lut[0][last[0] as usize],
                        lut[1][last[1] as usize],
                        lut[2][last[2] as usize],
                        lut[3][last[3] as usize],
                    ];
                    known = true;
                }
                *d = out;
            }
        } else {
            for p in row {
                blend(p, self.src);
            }
        }
    }
}

/// Un rectángulo (x y w h r g b a radio), como `rect_fs`; `flat` es su color (`Flat::of`).
fn rect(t: &mut Target, clip: [usize; 4], origin: [f32; 2], r: &[f32], flat: &Flat) {
    let (x, y, w, h) = (r[0] - origin[0], r[1] - origin[1], r[2], r[3]);
    let (x0, x1) = (edge(x, clip[0], clip[2]), edge(x + w, clip[0], clip[2]));
    let (y0, y1) = (edge(y, clip[1], clip[3]), edge(y + h, clip[1], clip[3]));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let src = flat.src;
    let radius = r[8];
    if radius <= 0.0 {
        for py in y0..y1 {
            flat.span(t, py, x0, x1);
        }
        return;
    }
    let (hx, hy) = (w * 0.5, h * 0.5);
    for py in y0..y1 {
        let qy = (py as f32 + 0.5 - y - hy).abs() - hy + radius;
        // Cuánto cubre el rectángulo el píxel `px` de esta fila: 1 dentro, menos en el borde.
        let cov = |px: usize| {
            let qx = (px as f32 + 0.5 - x - hx).abs() - hx + radius;
            let (mx, my) = (qx.max(0.0), qy.max(0.0));
            let d = (mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - radius;
            (0.5 - d).clamp(0.0, 1.0)
        };
        let mut edge_px = |px: usize, c: f32| {
            if c > 0.0 {
                blend(t.pixel(px, py), src.map(|v| v * c));
            }
        };
        // La cobertura crece hasta el centro de la fila y luego baja: los píxeles cubiertos del
        // todo van seguidos, y ahí no hay cuentas por píxel (cubrir 1 deja el color tal cual).
        let mut xa = x0;
        while xa < x1 {
            let c = cov(xa);
            if c >= 1.0 {
                break;
            }
            edge_px(xa, c);
            xa += 1;
        }
        let mut xb = x1;
        while xb > xa {
            let c = cov(xb - 1);
            if c >= 1.0 {
                break;
            }
            edge_px(xb - 1, c);
            xb -= 1;
        }
        flat.span(t, py, xa, xb);
    }
}

/// Cuando se repite el color del texto, basta con mezclar cada cobertura de la máscara una
/// vez sobre el mismo fondo. La esquina del glifo solo propone un fondo: se comprueba cada
/// píxel por si cae sobre una selección, un borde u otra letra.
struct Ink {
    fg: [f32; 4],
    bg: [u8; 4],
    run: usize,
    table: [[u8; 4]; 256],
}

impl Default for Ink {
    fn default() -> Self {
        Self { fg: [0.0; 4], bg: [0; 4], run: 0, table: [[0; 4]; 256] }
    }
}

impl Ink {
    fn prepare(&mut self, fg: [f32; 4], bg: [u8; 4], mask: impl Fn(&mut [u8; 4], u8)) -> bool {
        // En tramos cortos de colores distintos cuesta más preparar la tabla que mezclar.
        const MIN: usize = 6;
        if self.fg != fg {
            self.fg = fg;
            self.run = 0;
        }
        self.run += 1;
        if self.run == MIN {
            self.bg = bg;
            for (m, p) in self.table.iter_mut().enumerate() {
                *p = bg;
                mask(p, m as u8);
            }
        }
        self.run >= MIN
    }
}

/// Un glifo (x y w h u0 v0 u1 v1 r g b a tipo a_derecha), como `glyph_fs`. Las imágenes (tipo 2)
/// se pintan si la escena trae una (`Scene::image`).
fn glyph(t: &mut Target, clip: [usize; 4], origin: [f32; 2], sc: &Scene, g: &[f32], ink: &mut Ink) {
    let (x, y, w, h) = (g[0] - origin[0], g[1] - origin[1], g[2], g[3]);
    let (x0, x1) = (edge(x, clip[0], clip[2]), edge(x + w, clip[0], clip[2]));
    let (y0, y1) = (edge(y, clip[1], clip[3]), edge(y + h, clip[1], clip[3]));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let rotated = g[12] > 3.5;
    let kind = if rotated { g[12] - 4.0 } else { g[12] };
    if kind > 1.5 {
        if let Some(img) = sc.image {
            image(t, [x0, y0, x1, y1], [x, y, w, h], img, [g[4], g[5], g[6], g[7]], g[11]);
        }
        return;
    }
    let colored = kind > 0.5;
    let (atlas, size) = if colored { sc.color } else { sc.mask };
    let s = size as f32;
    let (u0, v0, du, dv) = (g[4] * s, g[5] * s, (g[6] - g[4]) * s, (g[7] - g[5]) * s);
    let (a0, a1) = (g[11], g[13]);
    let rgb = [g[8], g[9], g[10]];
    let texel = |v: f32| (v.max(0.0) as usize).min(size - 1);
    // Lo normal: un glifo sin girar ni desvanecer, en píxeles enteros y a su tamaño. Cada píxel
    // es un texel y se recorre por filas, sin cuentas por píxel (da lo mismo que el caso general).
    let whole = |v: f32| (v - v.round()).abs() < 1e-3;
    if !rotated
        && a0 == a1
        && x.fract() == 0.0
        && y.fract() == 0.0
        && whole(u0)
        && whole(v0)
        && whole(du - w)
        && whole(dv - h)
    {
        let (tu, tv) = (u0.round() as isize - x as isize, v0.round() as isize - y as isize);
        let fits = |t: isize, lo: usize, hi: usize| lo as isize + t >= 0 && hi as isize + t <= size as isize;
        if fits(tu, x0, x1) && fits(tv, y0, y1) {
            let solid = (a0 >= 1.0).then(|| [quant(rgb[2]), quant(rgb[1]), quant(rgb[0]), 255]);
            let n = x1 - x0;
            let mask = |p: &mut [u8; 4], m: u8| match (m, solid) {
                (0, _) => {},
                (255, Some(px)) => *p = px,
                (m, _) => {
                    let a = UNORM[m as usize] * a0;
                    blend(p, [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]);
                },
            };
            let cached = !colored && ink.prepare([rgb[0], rgb[1], rgb[2], a0], *t.pixel(x0, y0), mask);
            for py in y0..y1 {
                let row = (py as isize + tv) as usize * size + (x0 as isize + tu) as usize;
                let dst = t.span(py, x0, x1).as_chunks_mut::<4>().0;
                if colored {
                    for (p, c) in dst.iter_mut().zip(atlas[row * 4..(row + n) * 4].as_chunks::<4>().0) {
                        if c[3] != 0 {
                            blend(
                                p,
                                [
                                    UNORM[c[0] as usize] * a0,
                                    UNORM[c[1] as usize] * a0,
                                    UNORM[c[2] as usize] * a0,
                                    UNORM[c[3] as usize] * a0,
                                ],
                            );
                        }
                    }
                } else if cached {
                    for (p, &m) in dst.iter_mut().zip(&atlas[row..row + n]) {
                        if *p == ink.bg {
                            *p = ink.table[m as usize];
                        } else {
                            mask(p, m);
                        }
                    }
                } else {
                    for (p, &m) in dst.iter_mut().zip(&atlas[row..row + n]) {
                        mask(p, m);
                    }
                }
            }
            return;
        }
    }
    for py in y0..y1 {
        let fy = (py as f32 + 0.5 - y) / h;
        for px in x0..x1 {
            let fx = (px as f32 + 0.5 - x) / w;
            let (cu, cv) = if rotated { (fy, 1.0 - fx) } else { (fx, fy) };
            let at = texel(v0 + dv * cv) * size + texel(u0 + du * cu);
            let alpha = a0 + (a1 - a0) * fx;
            if colored {
                let c = &atlas[at * 4..at * 4 + 4];
                if c[3] != 0 {
                    blend(
                        t.pixel(px, py),
                        [
                            UNORM[c[0] as usize] * alpha,
                            UNORM[c[1] as usize] * alpha,
                            UNORM[c[2] as usize] * alpha,
                            UNORM[c[3] as usize] * alpha,
                        ],
                    );
                }
            } else {
                let m = atlas[at];
                if m != 0 {
                    let a = UNORM[m as usize] * alpha;
                    blend(t.pixel(px, py), [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]);
                }
            }
        }
    }
}

/// La imagen `img` (RGBA premultiplicado) entre `uv`, estirada a `rect` y con opacidad `alpha`,
/// en los píxeles `x0..x1`, `y0..y1`: con filtro bilineal, como el `sampler` del shader.
fn image(
    t: &mut Target,
    [x0, y0, x1, y1]: [usize; 4],
    [x, y, w, h]: [f32; 4],
    img: (&[u8], usize, usize),
    uv: [f32; 4],
    alpha: f32,
) {
    let (px, iw, ih) = img;
    if iw == 0 || ih == 0 || px.len() < iw * ih * 4 {
        return;
    }
    let at = |cx: usize, cy: usize| {
        let i = (cy.min(ih - 1) * iw + cx.min(iw - 1)) * 4;
        [UNORM[px[i] as usize], UNORM[px[i + 1] as usize], UNORM[px[i + 2] as usize], UNORM[px[i + 3] as usize]]
    };
    for py in y0..y1 {
        let fy = (py as f32 + 0.5 - y) / h;
        let ty = ((uv[1] + (uv[3] - uv[1]) * fy) * ih as f32 - 0.5).max(0.0);
        let (cy, wy) = (ty as usize, ty.fract());
        for qx in x0..x1 {
            let fx = (qx as f32 + 0.5 - x) / w;
            let tx = ((uv[0] + (uv[2] - uv[0]) * fx) * iw as f32 - 0.5).max(0.0);
            let (cx, wx) = (tx as usize, tx.fract());
            let (a, b, c, d) = (at(cx, cy), at(cx + 1, cy), at(cx, cy + 1), at(cx + 1, cy + 1));
            let mut out = [0.0; 4];
            for k in 0..4 {
                let top = a[k] + (b[k] - a[k]) * wx;
                let bottom = c[k] + (d[k] - c[k]) * wx;
                out[k] = (top + (bottom - top) * wy) * alpha;
            }
            if out[3] > 0.0 {
                blend(t.pixel(qx, py), out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un rectángulo sobre un lienzo con todos los bytes posibles debajo.
    fn canvas(w: usize, h: usize) -> Vec<u8> {
        (0..w * h * 4).map(|i| (i * 37 % 256) as u8).collect()
    }

    /// El rectángulo como se pintaba antes: mezclando píxel a píxel.
    fn reference(px: &mut [u8], w: usize, h: usize, r: &[f32]) {
        let a = r[7];
        let src = [r[4] * a, r[5] * a, r[6] * a, a];
        let (hx, hy, radius) = (r[2] * 0.5, r[3] * 0.5, r[8]);
        for py in edge(r[1], 0, h)..edge(r[1] + r[3], 0, h) {
            for x in edge(r[0], 0, w)..edge(r[0] + r[2], 0, w) {
                let cov = if radius <= 0.0 {
                    1.0
                } else {
                    let qx = (x as f32 + 0.5 - r[0] - hx).abs() - hx + radius;
                    let qy = (py as f32 + 0.5 - r[1] - hy).abs() - hy + radius;
                    let (mx, my) = (qx.max(0.0), qy.max(0.0));
                    (0.5 - ((mx * mx + my * my).sqrt() + qx.max(qy).min(0.0) - radius)).clamp(0.0, 1.0)
                };
                if cov > 0.0 {
                    blend(&mut px.as_chunks_mut::<4>().0[py * w + x], src.map(|v| v * cov));
                }
            }
        }
    }

    #[test]
    fn rects_match_per_pixel_blending() {
        let (w, h) = (96, 64);
        let rects: [[f32; 9]; 6] = [
            [3.0, 2.0, 80.0, 50.0, 0.1, 0.5, 0.9, 0.38, 0.0], // translúcido grande: con tabla
            [3.5, 2.25, 9.0, 7.0, 0.9, 0.2, 0.3, 0.6, 0.0],   // translúcido pequeño: sin tabla
            [0.0, 0.0, 96.0, 64.0, 0.2, 0.3, 0.4, 1.0, 0.0],  // opaco
            [4.0, 3.0, 70.0, 40.0, 0.7, 0.1, 0.2, 0.5, 9.0],  // redondeado translúcido
            [10.5, 8.5, 60.0, 30.0, 0.3, 0.8, 0.1, 1.0, 15.0], // redondeado opaco (píldora)
            [-20.0, -10.0, 60.0, 40.0, 0.5, 0.5, 0.5, 0.25, 6.0], // recortado por el borde
        ];
        for r in &rects {
            let (mut got, mut want) = (canvas(w, h), canvas(w, h));
            rect(&mut Target { px: &mut got, stride: w * 4, w, h }, [0, 0, w, h], [0.0, 0.0], r, &Flat::of(r));
            reference(&mut want, w, h, r);
            assert!(got == want, "{r:?}");
        }
    }

    #[test]
    fn repeated_glyphs_match_uncached_pixels() {
        // Todas las coberturas, letras solapadas, fondos distintos y cambios de opacidad.
        let atlas: Vec<_> = (0..=255u8).collect();
        let f = Frame::new();
        let sc = Scene { frame: &f, mask: (&atlas, 16), color: (&[], 0), image: None, clear: [0.0; 4] };
        let (w, h) = (256, 20);
        let mut ink = Ink::default();
        for (red, alpha) in [(0.8, 1.0), (0.8, 0.6), (0.2, 0.6), (0.2, 1.0)] {
            let mut got = [12, 42, 75, 211].repeat(w * h);
            got[4 * 13 * w..].copy_from_slice(&canvas(w, h - 13));
            let mut expected = got.clone();
            for i in 0..20 {
                let x = if i < 10 { i * 16 } else { 160 + (i - 10) * 10 } as f32;
                let g = [x, 2.0, 16.0, 16.0, 0.0, 0.0, 1.0, 1.0, red, 0.3, 0.7, alpha, 0.0, alpha];
                let draw = |px: &mut [u8], ink: &mut Ink| {
                    let mut t = Target { px, stride: w * 4, w, h };
                    glyph(&mut t, [0, 0, w, h], [0.0; 2], &sc, &g, ink);
                };
                draw(&mut got, &mut ink);
                draw(&mut expected, &mut Ink::default());
            }
            assert!(got == expected, "red={red} alpha={alpha}");
        }
    }

    #[test]
    fn alternating_buffers_match_full_paint_at_tile_edges() {
        use crate::config::Color;
        use crate::renderer::L_TERM;
        let (w, h) = (2 * TILE + 13, 3 * BAND + 7);
        let mut buffers = [canvas(w, h), canvas(w, h)];
        let mut keys = [Vec::new(), Vec::new()];
        let mut hashes = Vec::new();
        let mut dirty = Vec::new();
        let mut expected = canvas(w, h);
        for n in 0..64 {
            let mut f = Frame::new();
            let x = [-3.5, 0.0, 120.5, 128.0, 238.25, 253.5, 268.0, 272.0][n / 8];
            let y = [0.0, 31.5, 32.0, 63.5, 95.75, 96.0, 102.0, 103.0][n % 8];
            f.rect(L_TERM, 1.0, 2.0, 264.0, 99.0, Color([0.3, 0.4, 0.9, 0.6]));
            f.rounded(L_TERM, x, y, 18.0, 16.0, 6.0, Color([0.9, 0.4, 0.0, 0.55]));
            f.rect(L_CURSOR, 2.0, 4.0, 2.0, 18.0, Color::rgb(235, 240, 240));
            let cursor = n % 3 == 0;
            let i = n % 2;
            tiles_into(&mut hashes, &f, w, h, 1, cursor);
            let dmg = damage_into(&mut dirty, &keys[i], &hashes, w.div_ceil(TILE));
            let sc = Scene { frame: &f, mask: (&[], 0), color: (&[], 0), image: None, clear: [0.1, 0.2, 0.3, 1.0] };
            let mut t = Target { px: &mut buffers[i], stride: w * 4, w, h };
            repaint(&mut t, &dmg, &sc, cursor, Sprites::None);
            std::mem::swap(&mut keys[i], &mut hashes);
            let mut t = Target { px: &mut expected, stride: w * 4, w, h };
            paint(&mut t, [0, 0, w, h], [0.0, 0.0], &sc, cursor, Sprites::None);
            assert!(buffers[i] == expected, "frame {n}, x={x}, y={y}");
        }
    }

    #[test]
    fn damage_is_the_tiles_that_differ() {
        let old = [1, 2, 3, 4, 5, 6];
        let new = [1, 9, 9, 4, 5, 8];
        let mut buf = Vec::new();
        let d = damage_into(&mut buf, &old, &new, 3);
        assert_eq!(d.changed, 3);
        let mut runs = Vec::new();
        d.each((3 * TILE, 2 * BAND), [0.0, 0.0, (3 * TILE) as f32, (2 * BAND) as f32], |c| runs.push(c));
        assert_eq!(runs, [[TILE, 0, 3 * TILE, BAND], [2 * TILE, BAND, 3 * TILE, 2 * BAND]]);
        // Sin nada pintado antes (o con otro tamaño), todo.
        assert_eq!(damage(&[], &new, 3).1, 6);
    }
}
