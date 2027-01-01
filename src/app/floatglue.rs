//! Paneles flotantes. Cualquier panel (un terminal, el navegador, un panel inteligente, la
//! pantalla de inicio) sale del mosaico de la pestaña con ⌥⌘F y flota encima, dentro de la
//! ventana; ⌥⌘F otra vez lo devuelve al mosaico junto al panel que tenga debajo.
//!
//! Se mueve arrastrando su cabecera (o con ⌘ desde cualquier punto) y se imanta a los bordes
//! de la zona de los paneles; se redimensiona desde los bordes y las esquinas. Al soltarlo se
//! queda pegado a la esquina más cercana, así sigue en su sitio al cambiar el tamaño de la
//! ventana. La cabecera permite abrir una terminal, plegar el panel en una píldora con su
//! estado, volver al mosaico y cerrar.
//!
//! Las tarjetas del mosaico se recolocan arrastrando su cabecera (o con ⌘ desde cualquier
//! punto) sin salir de él: según dónde esté el ratón sobre otra tarjeta, se pone a ese lado (el
//! más cercano) o, en su centro, se cambian de sitio; en el borde de la zona de paneles pasa a
//! ser una columna (o fila) entera de ese lado. Mientras se arrastra se ve el hueco que ocupará
//! (`Drop`). Un panel que flota libre se acopla igual si se lleva al borde de la zona.
//!
//! Lo que queda debajo no se dibuja (`Frame::set_occluders`), así que da igual en qué capa vaya
//! cada cosa: el orden es el de la lista de la pestaña (`Root::floats`, de abajo arriba).

use super::*;
use crate::layout::Float;

/// Alto de la cabecera (y de la píldora), en puntos.
pub(super) const HEADER_PT: f32 = 34.0;
/// Ancho de la píldora.
const PILL_W_PT: f32 = 240.0;
/// Distancia a los bordes al aparecer y a la que se imanta, en puntos.
const MARGIN_PT: f32 = 14.0;
/// Margen exterior y separación entre tarjetas autoajustadas en el modo flotante por defecto.
pub(super) const CARD_MARGIN_PT: f32 = 12.0;
pub(super) const CARD_TOP_PT: f32 = 4.0;
pub(super) const CARD_GAP_PT: f32 = 12.0;
/// A cuánto de esa distancia se imanta.
const SNAP_PT: f32 = 12.0;
/// Lo menos que mide, en puntos.
const MIN_PT: (f32, f32) = (260.0, 140.0);
/// Tamaño inicial de un panel flotante respecto a la zona de paneles (ancho, alto).
const DEFAULT_FLOAT_FRAC: (f32, f32) = (0.65, 0.78);
pub(super) const RADIUS_PT: f32 = 9.0;
/// Franja para agarrar los bordes: por fuera y por dentro del marco, y largo de las esquinas.
const EDGE_OUT_PT: f32 = 5.0;
const EDGE_IN_PT: f32 = 3.0;
const CORNER_PT: f32 = 14.0;

/// Dónde está cada parte de un panel flotante (desacoplado o tarjeta autoajustada), en píxeles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FloatGeom {
    pub(super) id: usize,
    pub(super) frame: Rect,
    pub(super) header: Rect,
    /// Donde va el panel (debajo de la cabecera, dentro del borde).
    pub(super) body: Rect,
    pub(super) pill: bool,
    /// Tarjeta autoajustada en el lienzo (frente a ventana libre encima de las demás).
    pub(super) tiled: bool,
    pub(super) maximized: bool,
    pub(super) solo: bool,
    /// Sin botones: la etiqueta que sigue al ratón al recolocar una tarjeta.
    bare: bool,
}

impl FloatGeom {
    fn new(f: &Float, area: Rect, scale: f32) -> FloatGeom {
        let size = if f.pill { (PILL_W_PT, HEADER_PT) } else { f.size };
        Self::around(f.id, f.rect(area, scale, size), f.pill, scale)
    }

    /// Empieza a recolocar esta tarjeta desde (x, y).
    fn arrange(&self, at: (f32, f32), direct: bool) -> FloatDrag {
        let grab = (at.0 - self.frame.x) / self.frame.w.max(1.0);
        FloatDrag::Arrange { id: self.id, start: at, direct, moving: false, grab, drop: None }
    }

    /// Tarjeta flotante autoajustada a `frame` dentro del lienzo.
    pub(super) fn card(id: usize, frame: Rect, maximized: bool, solo: bool, scale: f32) -> FloatGeom {
        let mut g = Self::around(id, frame, false, scale);
        g.tiled = true;
        g.maximized = maximized;
        g.solo = solo;
        g
    }

    fn around(id: usize, frame: Rect, pill: bool, scale: f32) -> FloatGeom {
        let hh = (HEADER_PT * scale).round().min(frame.h);
        let b = scale.round().max(1.0);
        let header = Rect::new(frame.x, frame.y, frame.w, hh);
        let body = Rect::new(frame.x + b, frame.y + hh, (frame.w - 2.0 * b).max(1.0), (frame.h - hh - b).max(1.0));
        FloatGeom { id, frame, header, body, pill, tiled: false, maximized: false, solo: false, bare: false }
    }

    /// El marco de un panel cuyo contenido va en `body` (mientras se mueve con una transición).
    fn with_body(&self, body: Rect, scale: f32) -> FloatGeom {
        let hh = (HEADER_PT * scale).round();
        let b = scale.round().max(1.0);
        let frame = Rect::new(body.x - b, body.y - hh, body.w + 2.0 * b, body.h + hh + b);
        let mut g = Self::around(self.id, frame, self.pill, scale);
        g.tiled = self.tiled;
        g.maximized = self.maximized;
        g.solo = self.solo;
        g
    }

    /// Los botones de la cabecera, de derecha a izquierda.
    fn buttons(&self, scale: f32) -> Vec<(FloatHit, Rect)> {
        use FloatHit::*;
        let actions: &[FloatHit] = if self.bare {
            return Vec::new();
        } else if self.tiled && self.solo {
            &[Close, NewTerminal]
        } else if self.tiled {
            &[Close, Undock, Maximize, NewTerminal]
        } else if self.pill {
            &[Close, Dock, Pill]
        } else {
            &[Close, Dock, Pill, NewTerminal]
        };
        let pad = (6.0 * scale).round();
        let gap = (2.0 * scale).round();
        let available = (self.header.w - 2.0 * pad + gap) / actions.len() as f32 - gap;
        let size = (self.header.h - 2.0 * pad).min(available.floor()).max(1.0);
        let y = (self.header.y + (self.header.h - size) / 2.0).round();
        let right = self.header.x + self.header.w - pad;
        actions
            .iter()
            .enumerate()
            .map(|(i, &hit)| (hit, Rect::new(right - size - i as f32 * (size + gap), y, size, size)))
            .collect()
    }

    /// Lo que hay en (x, y): los bordes de los libres se agarran un poco por fuera del marco.
    fn hit(&self, x: f32, y: f32, scale: f32) -> Option<FloatHit> {
        let f = self.frame;
        if !self.pill && !self.tiled {
            let (out, inn, corner) = (EDGE_OUT_PT * scale, EDGE_IN_PT * scale, CORNER_PT * scale);
            let near = x >= f.x - out && x < f.x + f.w + out && y >= f.y - out && y < f.y + f.h + out;
            if near {
                let (w, e) = (x < f.x + inn, x >= f.x + f.w - inn);
                let (n, s) = (y < f.y + inn, y >= f.y + f.h - inn);
                // Cerca de una esquina, las dos direcciones.
                let (w, e) = (w || ((n || s) && x < f.x + corner), e || ((n || s) && x >= f.x + f.w - corner));
                let (n, s) = (n || ((w || e) && y < f.y + corner), s || ((w || e) && y >= f.y + f.h - corner));
                if n || s || w || e {
                    return Some(FloatHit::Edge(Edge { n, s, w, e }));
                }
            }
        }
        if !f.contains(x, y) {
            return None;
        }
        if let Some((b, _)) = self.buttons(scale).into_iter().find(|(_, r)| r.contains(x, y)) {
            return Some(b);
        }
        Some(if self.header.contains(x, y) || self.pill { FloatHit::Header } else { FloatHit::Body })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Edge {
    n: bool,
    s: bool,
    w: bool,
    e: bool,
}

impl Edge {
    fn cursor(self) -> CursorIcon {
        match (self.n || self.s, self.w || self.e) {
            (true, false) => CursorIcon::NsResize,
            (false, true) => CursorIcon::EwResize,
            _ if (self.n && self.w) || (self.s && self.e) => CursorIcon::NwseResize,
            _ => CursorIcon::NeswResize,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FloatHit {
    Header,
    NewTerminal,
    Pill,
    Dock,
    Maximize,
    Undock,
    Close,
    Edge(Edge),
    Body,
}

const NO_GLOW: [(FloatHit, f32); 2] = [(FloatHit::Body, 0.0); 2];

impl FloatHit {
    /// Uno de los botones de la cabecera.
    pub(super) fn is_button(self) -> bool {
        self.on_header() && self != FloatHit::Header
    }

    /// En la cabecera: en ella o en uno de sus botones.
    pub(super) fn on_header(self) -> bool {
        !matches!(self, FloatHit::Body | FloatHit::Edge(_))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum FloatDrag {
    /// Moviendo uno libre: `grab`, el ratón respecto a la esquina del marco al empezar; `dock`,
    /// el borde de la zona donde se acoplaría al soltarlo y la caja que tendría.
    Move {
        id: usize,
        grab: (f32, f32),
        start: (f32, f32),
        moved: bool,
        dock: Option<(Drop, Rect)>,
    },
    Resize {
        id: usize,
        edge: Edge,
        start: (f32, f32),
        frame: Rect,
    },
    /// Recolocando una tarjeta del mosaico: desde su cabecera (`direct`) o con ⌘ desde cualquier
    /// punto (`!direct`: sin moverse, el clic sigue siendo del panel y ⌘+clic abre enlaces).
    /// `grab`: dónde se agarró, de 0 a 1 a lo ancho; `drop`: dónde quedaría y con qué caja.
    Arrange {
        id: usize,
        start: (f32, f32),
        direct: bool,
        moving: bool,
        grab: f32,
        drop: Option<(Drop, Rect)>,
    },
}

/// Dónde va un panel al soltarlo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Drop {
    /// Junto a la tarjeta `target`, a ese lado.
    Beside(usize, Dir),
    /// En el sitio de la tarjeta `target`, que pasa al suyo.
    Swap(usize),
    /// Una columna (o fila) entera en ese borde de la zona de paneles.
    Edge(Dir),
}

/// Franja junto a los bordes de la zona de paneles que acopla de lado a lado, en puntos.
const EDGE_BAND_PT: f32 = 18.0;
/// Más allá de los bordes, hasta dónde sigue valiendo soltar (márgenes, barra de pestañas).
const OUTSIDE_PT: f32 = 28.0;
/// Media anchura (de 0 a 0,5) del centro de una tarjeta, donde soltar las cambia de sitio.
const SWAP_ZONE: f32 = 0.2;
/// Hueco provisional para cambiar dos paneles de sitio en el árbol.
const SWAP_TMP: usize = usize::MAX - 1;

/// El lado de la tarjeta `r` que manda con el ratón en (x, y): el centro (None) o el borde más
/// cercano en proporción a su tamaño (las cuatro esquinas parten la tarjeta en triángulos).
fn zone(r: Rect, x: f32, y: f32) -> Option<Dir> {
    let u = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
    let v = ((y - r.y) / r.h.max(1.0)).clamp(0.0, 1.0);
    if (u - 0.5).abs() < SWAP_ZONE && (v - 0.5).abs() < SWAP_ZONE {
        return None;
    }
    [(u, Dir::Left), (1.0 - u, Dir::Right), (v, Dir::Up), (1.0 - v, Dir::Down)]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, d)| d)
}

/// Cuántos paneles forman la fila (o columna) de arriba del árbol en ese eje.
fn row_len(n: &Node, horizontal: bool) -> usize {
    match n {
        Node::Split { horizontal: h, a, b, .. } if *h == horizontal => row_len(a, horizontal) + row_len(b, horizontal),
        _ => 1,
    }
}

/// El árbol `tree` con el panel `id` (de él o flotando fuera) soltado en `drop`.
fn dropped(tree: &Node, id: usize, drop: Drop) -> Option<Node> {
    let mut t = tree.clone();
    if t.contains(id) {
        if let Drop::Swap(other) = drop {
            if other == id || !t.contains(other) {
                return None;
            }
            t.replace(id, SWAP_TMP);
            t.replace(other, id);
            t.replace(SWAP_TMP, other);
            return Some(t);
        }
        t = t.remove(id)?;
    }
    match drop {
        Drop::Swap(_) => None,
        Drop::Beside(target, dir) => {
            let horizontal = matches!(dir, Dir::Left | Dir::Right);
            t.insert(target, Node::leaf(id), horizontal, matches!(dir, Dir::Left | Dir::Up)).then_some(t)
        },
        Drop::Edge(dir) => {
            // Le toca lo mismo que a cada uno de los que ya forman esa fila.
            let horizontal = matches!(dir, Dir::Left | Dir::Right);
            let share = 1.0 / (row_len(&t, horizontal) as f32 + 1.0);
            let leaf = Box::new(Node::leaf(id));
            Some(if matches!(dir, Dir::Left | Dir::Up) {
                Node::Split { horizontal, ratio: share, a: leaf, b: Box::new(t) }
            } else {
                Node::Split { horizontal, ratio: 1.0 - share, a: Box::new(t), b: leaf }
            })
        },
    }
}

/// Lo que se dibuja del marco de un panel flotante.
pub(super) struct FloatChrome {
    geom: FloatGeom,
    label: String,
    agent: Option<crate::agents::Agent>,
    icon: crate::icons::Icon,
    status: Activity,
    focused: bool,
    hover: Option<FloatHit>,
    /// Cuánto está encendido cada botón bajo el ratón (se enciende y se apaga con un fundido).
    glow: [(FloatHit, f32); 2],
    /// Opacidad (entra con un fundido al salir del mosaico, ver `motion`).
    alpha: f32,
}

impl FloatChrome {
    pub(super) fn frame(&self) -> [f32; 4] {
        let f = self.geom.frame;
        [f.x, f.y, f.w, f.h]
    }

    pub(super) fn id(&self) -> usize {
        self.geom.id
    }

    /// El botón de la cabecera bajo el ratón: dónde está, qué hace y el atajo que hace lo mismo
    /// con el panel que tiene el foco.
    pub(super) fn button_tip(&self, scale: f32) -> Option<(Rect, &'static str, &'static str)> {
        let hit = self.hover?;
        let g = self.geom;
        let (label, keys) = match hit {
            FloatHit::NewTerminal => (S::ActNewTab, "⌘D"),
            FloatHit::Close => (S::ActClosePane, "⌘W"),
            FloatHit::Maximize if g.maximized => (S::PaneTipRestore, "⇧⌘↩"),
            FloatHit::Maximize => (S::PaneTipMaximize, "⇧⌘↩"),
            FloatHit::Undock => (S::PaneTipFloat, "⌥⌘F"),
            FloatHit::Dock => (S::PaneTipDock, "⌥⌘F"),
            FloatHit::Pill if g.pill => (S::PaneTipUnfold, ""),
            FloatHit::Pill => (S::PaneTipFold, ""),
            _ => return None,
        };
        let (_, r) = g.buttons(scale).into_iter().find(|(h, _)| *h == hit)?;
        Some((r, i18n::t(label), keys))
    }
}

/// Mientras se recoloca un panel: el hueco donde quedaría y la etiqueta que sigue al ratón.
pub(super) struct ArrangeView {
    preview: Option<Rect>,
    ghost: Option<FloatChrome>,
}

impl ArrangeView {
    /// Lo que tapa la etiqueta (nada de lo de debajo se dibuja ahí).
    pub(super) fn occluder(&self) -> Option<[f32; 4]> {
        self.ghost.as_ref().map(|g| g.frame())
    }
}

/// Tamaño por defecto de un panel flotante dentro de `area` (en puntos): amplio y cómodo (~65 % ×
/// 78 %), sin bajar del mínimo ni salirse del margen.
fn default_float_size(area: Rect, scale: f32) -> (f32, f32) {
    let s = scale.max(1.0);
    let avail_w = (area.w / s - 2.0 * MARGIN_PT).max(MIN_PT.0);
    let avail_h = (area.h / s - 2.0 * MARGIN_PT).max(MIN_PT.1);
    (
        (area.w / s * DEFAULT_FLOAT_FRAC.0).clamp(MIN_PT.0, avail_w),
        (area.h / s * DEFAULT_FLOAT_FRAC.1).clamp(MIN_PT.1, avail_h),
    )
}

/// Se imanta a `edge` si está a menos de `snap`.
fn snap(v: f32, edges: &[f32], snap: f32) -> f32 {
    edges
        .iter()
        .copied()
        .filter(|e| (v - e).abs() < snap)
        .min_by(|a, b| (v - a).abs().total_cmp(&(v - b).abs()))
        .unwrap_or(v)
}

/// La caja `frame` estirada desde `edge` hasta el ratón (`d`: lo que se ha movido), sin bajar
/// de `min` ni salirse de `area`.
fn resized(frame: Rect, edge: Edge, d: (f32, f32), min: (f32, f32), area: Rect) -> Rect {
    let (mut x0, mut y0, mut x1, mut y1) = (frame.x, frame.y, frame.x + frame.w, frame.y + frame.h);
    if edge.w {
        x0 = (x0 + d.0).clamp(area.x, x1 - min.0);
    }
    if edge.e {
        x1 = (x1 + d.0).clamp(x0 + min.0, area.x + area.w);
    }
    if edge.n {
        y0 = (y0 + d.1).clamp(area.y, y1 - min.1);
    }
    if edge.s {
        y1 = (y1 + d.1).clamp(y0 + min.1, area.y + area.h);
    }
    Rect::new(x0.round(), y0.round(), (x1 - x0).round(), (y1 - y0).round())
}

impl App {
    pub(super) fn scale(&self) -> f32 {
        self.gfx.as_ref().map_or(1.0, |g| g.scale)
    }

    /// Dónde va cada panel flotante libre del lienzo (de abajo arriba) en `area`.
    pub(super) fn layout_floats(&self, area: Rect) -> Vec<FloatGeom> {
        let scale = self.scale();
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        tab.root.floats.iter().map(|f| FloatGeom::new(f, area, scale)).collect()
    }

    /// El panel flotante libre bajo (x, y), el de más arriba, y la parte.
    pub(super) fn float_at(&self, x: f32, y: f32) -> Option<(FloatGeom, FloatHit)> {
        let scale = self.scale();
        self.layout.floats.iter().rev().find_map(|g| g.hit(x, y, scale).map(|h| (*g, h)))
    }

    /// La tarjeta autoajustada bajo (x, y), si no la tapa ningún flotante libre.
    pub(super) fn card_at(&self, x: f32, y: f32) -> Option<(FloatGeom, FloatHit)> {
        if self.float_at(x, y).is_some() {
            return None;
        }
        let scale = self.scale();
        self.layout.cards.iter().find_map(|g| g.hit(x, y, scale).map(|h| (*g, h)))
    }

    /// Inserta la tarjeta `id` en el lienzo flotante repartiéndose el hueco con las demás: en
    /// columnas mientras sean cómodas de leer y, si no, partiendo la tarjeta más amplia (o
    /// plegando la más estrecha si ya no cabe otra).
    pub(super) fn insert_auto_card(&mut self, id: usize, beside: Option<usize>) {
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(Node::leaf(id).into(), id, None));
            self.active = 0;
            self.structure_changed();
            return;
        }
        // Desde un flotante, que la terminal nueva no quede oculta debajo del que la abrió.
        let tab = &mut self.tabs[self.active];
        if let Some(origin) = beside.and_then(|p| tab.root.float(p)) {
            let mut next = Float::new(id, origin.size, MARGIN_PT);
            next.anchor = origin.anchor;
            next.offset = (origin.offset.0 + HEADER_PT, origin.offset.1 + HEADER_PT);
            tab.root.floats.push(next);
            tab.focused = id;
            self.structure_changed();
            return;
        }
        let scale = self.scale();
        let (cw, ch) = self.gfx.as_ref().map_or((8.0, 16.0), |g| (g.fonts.cell_w, g.fonts.cell_h));
        let pad = self.cfg.grid_pad(scale);
        let hh = (HEADER_PT * scale).round();
        let gap = self.layout.sizes.gap;
        let comfort_w = (50.0 * cw + 2.0 * pad).max(self.layout.sizes.min.0 * 1.35);
        let comfort_h = (10.0 * ch + 2.0 * pad + hh).max(self.layout.sizes.min.1 * 1.5);
        let content = self.layout.content;

        let open_cards: Vec<(usize, Rect)> = if !self.layout.cards.is_empty() {
            self.layout.cards.iter().map(|c| (c.id, c.frame)).collect()
        } else {
            self.layout
                .panes
                .iter()
                .filter(|(p, _)| !self.layout.folded.contains(p) && !self.layout.floats.iter().any(|f| f.id == *p))
                .copied()
                .collect()
        };

        let tab = &mut self.tabs[self.active];
        tab.maximized = None;
        let mut tree_ids = Vec::new();
        tab.root.tree.panes(&mut tree_ids);
        let last_id = *tree_ids.last().unwrap_or(&id);

        let all_full_h =
            !open_cards.is_empty() && open_cards.iter().all(|(_, r)| (r.h - content.h).abs() <= 4.0 * scale);
        let fits_another_col = content.w >= (open_cards.len() + 1) as f32 * comfort_w + open_cards.len() as f32 * gap;

        // El + de una cabecera abre junto a esa tarjeta si hay sitio. Si es demasiado
        // pequeña, se usa el reparto habitual del mosaico.
        let origin = open_cards.iter().find(|(p, _)| Some(*p) == beside);
        let split = |&(p, r): &(usize, Rect)| {
            if r.h >= 2.0 * comfort_h + gap && r.h * 1.35 >= r.w {
                Some((p, false))
            } else {
                (r.w >= 2.0 * comfort_w + gap).then_some((p, true))
            }
        };
        let (target, horizontal) = if open_cards.len() <= 1 || (all_full_h && fits_another_col) {
            (origin.or_else(|| open_cards.last()).map_or(last_id, |(p, _)| *p), true)
        } else if let Some(target) = origin.and_then(split) {
            target
        } else {
            let biggest = open_cards
                .iter()
                .max_by(|(_, a), (_, b)| (a.w * a.h).total_cmp(&(b.w * b.h)).then((a.x + a.y).total_cmp(&(b.x + b.y))));
            biggest.and_then(split).unwrap_or((last_id, true))
        };
        tab.root.split(target, id, horizontal);
        tab.focused = id;
        self.structure_changed();
    }

    /// El panel está flotando libre encima del lienzo.
    pub(super) fn is_floating(&self, id: usize) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.root.float(id).is_some())
    }

    /// ⌥⌘F: el panel con el foco sale del mosaico o vuelve a él.
    pub(super) fn toggle_float(&mut self) {
        let Some(id) = self.focused_id() else { return };
        if self.is_floating(id) {
            self.dock_pane(id);
        } else {
            self.float_pane(id);
        }
    }

    /// Saca el panel del mosaico y lo pone a flotar abajo a la derecha. En el mosaico tiene que
    /// quedar otro.
    pub(super) fn float_pane(&mut self, id: usize) {
        let content = self.layout.content;
        let scale = self.scale();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let mut ids = Vec::new();
        tab.root.tree.panes(&mut ids);
        if !ids.contains(&id) {
            return;
        }
        if ids.len() < 2 {
            self.toast(i18n::t(S::FloatNeedsAnother));
            return;
        }
        let tree = std::mem::replace(&mut tab.root.tree, Node::leaf(usize::MAX));
        let Some(tree) = tree.remove(id) else { return };
        tab.root.tree = tree;
        let size = default_float_size(content, scale);
        tab.root.floats.push(Float::new(id, size, MARGIN_PT));
        tab.focused = id;
        if tab.maximized == Some(id) {
            tab.maximized = None;
        }
        self.structure_changed();
    }

    /// Devuelve al mosaico un panel que flota: junto al panel que tiene debajo (a su izquierda
    /// si está más a la izquierda que su centro), o como una columna más a la derecha.
    pub(super) fn dock_pane(&mut self, id: usize) {
        let Some(geom) = self.layout.floats.iter().find(|g| g.id == id).copied() else { return };
        let (cx, cy) = geom.frame.center();
        let under = self
            .layout
            .panes
            .iter()
            .filter(|(p, _)| !self.layout.floats.iter().any(|g| g.id == *p))
            .find(|(_, r)| r.contains(cx, cy))
            .copied();
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(i) = tab.root.floats.iter().position(|f| f.id == id) else { return };
        tab.root.floats.remove(i);
        let mut ids = Vec::new();
        tab.root.tree.panes(&mut ids);
        match under.filter(|(p, _)| ids.contains(p)) {
            Some((target, r)) => {
                tab.root.tree.insert(target, Node::leaf(id), true, cx < r.x + r.w / 2.0);
            },
            None => {
                let old = std::mem::replace(&mut tab.root.tree, Node::leaf(usize::MAX));
                tab.root.tree =
                    Node::Split { horizontal: true, ratio: 0.5, a: Box::new(old), b: Box::new(Node::leaf(id)) };
                tab.root.tree.equalize();
            },
        }
        tab.focused = id;
        tab.maximized = None;
        self.structure_changed();
    }

    pub(super) fn toggle_pill(&mut self, id: usize) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(f) = tab.root.float_mut(id) else { return };
        f.pill = !f.pill;
        let pill = f.pill;
        // Plegado no se puede escribir en él: el foco va a otro panel; al abrirlo, a él.
        if pill && tab.focused == id {
            let mut ids = Vec::new();
            tab.root.panes(&mut ids);
            let open = |p: &usize| *p != id && tab.root.float(*p).is_none_or(|f| !f.pill);
            if let Some(&other) = ids.iter().rev().find(|p| open(p)) {
                tab.focused = other;
            }
        } else if !pill {
            tab.focused = id;
            tab.root.raise(id);
        }
        self.structure_changed();
    }

    /// Lo pone encima de los demás que flotan y le da el foco.
    fn raise_float(&mut self, id: usize) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let moved = tab.root.raise(id) && tab.root.floats.last().map(|f| f.id) == Some(id);
        let refocus = tab.focused != id;
        if moved || refocus {
            self.focus_pane(id);
            self.relayout();
            self.redraw();
        }
    }

    // ───────────────────────── Ratón ─────────────────────────

    pub(super) fn float_dragging(&self) -> bool {
        self.float_drag.is_some()
    }

    /// Clic en un panel flotante o en el marco de una tarjeta autoajustada. true si se lo queda;
    /// en el contenido lo sube y deja que el clic siga hasta el panel.
    pub(super) fn float_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if state == ElementState::Released {
            return self.float_release();
        }
        if button != MouseButton::Left {
            // Clic derecho o central en el marco o cabecera: no pasa al panel.
            return self.float_at(x, y).is_some_and(|(_, h)| !matches!(h, FloatHit::Body))
                || self.card_at(x, y).is_some_and(|(_, h)| !matches!(h, FloatHit::Body));
        }
        let Some((g, hit)) = self.float_at(x, y) else {
            // Tarjeta del mosaico: su cabecera enfoca, amplía (doble clic) o la recoloca al arrastrar.
            if let Some((g, hit)) = self.card_at(x, y) {
                match hit {
                    FloatHit::NewTerminal => self.open_terminal(None, Some(g.id)),
                    FloatHit::Close => self.close_pane_by_hand(g.id),
                    FloatHit::Maximize => self.toggle_maximize_pane(g.id),
                    FloatHit::Undock => self.float_pane(g.id),
                    FloatHit::Header => {
                        self.focus_pane(g.id);
                        let now = Instant::now();
                        let double = !g.solo
                            && self.mouse.last_card_click.is_some_and(|(t, id)| {
                                id == g.id && now.duration_since(t) < Duration::from_millis(400)
                            });
                        if double {
                            self.mouse.last_card_click = None;
                            self.toggle_maximize_pane(g.id);
                        } else {
                            self.mouse.last_card_click = Some((now, g.id));
                            if !g.solo && !g.maximized {
                                self.float_drag = Some(g.arrange((x, y), true));
                                self.set_cursor_icon(CursorIcon::Grabbing);
                            }
                        }
                    },
                    FloatHit::Body => {
                        if self.cmd_held() && !g.solo && !g.maximized {
                            self.float_drag = Some(g.arrange((x, y), false));
                        }
                        return false;
                    },
                    _ => {},
                }
                self.float_hover = None;
                self.redraw();
                return true;
            }
            return false;
        };
        match hit {
            FloatHit::NewTerminal => self.open_terminal(None, Some(g.id)),
            FloatHit::Pill => self.toggle_pill(g.id),
            FloatHit::Dock => self.dock_pane(g.id),
            FloatHit::Close => {
                self.focus_pane(g.id);
                self.do_action(Action::ClosePane);
            },
            FloatHit::Header => {
                self.raise_float(g.id);
                let grab = (x - g.frame.x, y - g.frame.y);
                self.float_drag = Some(FloatDrag::Move { id: g.id, grab, start: (x, y), moved: false, dock: None });
            },
            FloatHit::Edge(edge) => {
                self.raise_float(g.id);
                self.float_drag = Some(FloatDrag::Resize { id: g.id, edge, start: (x, y), frame: g.frame });
            },
            FloatHit::Body => {
                self.raise_float(g.id);
                if !self.cmd_held() {
                    return false;
                }
                let grab = (x - g.frame.x, y - g.frame.y);
                self.float_drag = Some(FloatDrag::Move { id: g.id, grab, start: (x, y), moved: false, dock: None });
            },
            FloatHit::Maximize | FloatHit::Undock => {},
        }
        self.float_hover = None;
        self.redraw();
        true
    }

    /// Fin de un arrastre. Una píldora que se pulsa sin moverla se abre.
    fn float_release(&mut self) -> bool {
        let Some(drag) = self.float_drag.take() else { return false };
        // Sin moverse: desde la cabecera solo enfoca el panel; con ⌘+clic deja que lo trate el panel.
        if let FloatDrag::Arrange { id, direct, moving: false, .. } = drag {
            if direct {
                self.focus_pane(id);
                let (x, y) = self.mouse.pos;
                self.on_mouse_move(x, y);
                return true;
            }
            return false;
        }
        self.mouse.left_down = false;
        match drag {
            FloatDrag::Move { id, moved: false, .. } => {
                if self.tabs.get(self.active).and_then(|t| t.root.float(id)).is_some_and(|f| f.pill) {
                    self.toggle_pill(id);
                }
            },
            FloatDrag::Move { id, dock: Some((drop, _)), .. }
            | FloatDrag::Arrange { id, drop: Some((drop, _)), .. } => {
                self.drop_pane(id, drop);
            },
            // Soltada fuera de cualquier sitio: se queda donde estaba.
            FloatDrag::Arrange { .. } => self.redraw(),
            _ => {},
        }
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        true
    }

    /// Arrastrando: recoloca una tarjeta en el mosaico, o mueve (imantándolo a los bordes) o
    /// redimensiona uno que flota libre.
    pub(super) fn float_drag_move(&mut self, x: f32, y: f32) {
        let Some(mut drag) = self.float_drag else { return };
        let area = self.layout.content;
        let scale = self.scale();
        let (frame, id, keep_size) = match &mut drag {
            FloatDrag::Arrange { id, start, direct, moving, drop, .. } => {
                if !*moving {
                    let tol = if *direct { 2.0 } else { 4.0 } * scale;
                    if (x - start.0).abs().max((y - start.1).abs()) < tol {
                        return;
                    }
                    *moving = true;
                    // Con ⌘ el clic ya empezó a seleccionar en el panel: se deshace.
                    if let Some(p) = self.panes.get(id) {
                        p.shared.lock().term.selection = None;
                    }
                    self.mouse.selecting = None;
                }
                *drop = self.drop_at(*id, x, y, false, *drop);
                self.float_drag = Some(drag);
                self.set_cursor_icon(CursorIcon::Grabbing);
                self.redraw();
                return;
            },
            FloatDrag::Move { id, grab, start, moved, .. } => {
                if !*moved && (x - start.0).abs().max((y - start.1).abs()) < 3.0 * scale {
                    return;
                }
                *moved = true;
                let Some(g) = self.layout.floats.iter().find(|g| g.id == *id) else { return };
                let (w, h) = (g.frame.w, g.frame.h);
                let m = MARGIN_PT * scale;
                let sx = snap(x - grab.0, &[area.x + m, area.x + area.w - w - m], SNAP_PT * scale);
                let sy = snap(y - grab.1, &[area.y + m, area.y + area.h - h - m], SNAP_PT * scale);
                let nx = sx.clamp(area.x, (area.x + area.w - w).max(area.x));
                let ny = sy.clamp(area.y, (area.y + area.h - h).max(area.y));
                (Rect::new(nx.round(), ny.round(), w, h), *id, true)
            },
            FloatDrag::Resize { id, edge, start, frame } => {
                let min = (MIN_PT.0 * scale, MIN_PT.1 * scale);
                (resized(*frame, *edge, (x - start.0, y - start.1), min, area), *id, false)
            },
        };
        self.set_cursor_icon(match drag {
            FloatDrag::Resize { edge, .. } => edge.cursor(),
            _ => CursorIcon::Grabbing,
        });
        // Uno libre llevado al borde de la zona se acopla ahí al soltarlo.
        if let FloatDrag::Move { dock, .. } = &mut drag {
            *dock = self.drop_at(id, x, y, true, None);
        }
        self.float_drag = Some(drag);
        let Some(f) = self.tabs.get_mut(self.active).and_then(|t| t.root.float_mut(id)) else { return };
        let pill = f.pill;
        f.place(frame, area, scale, keep_size || pill);
        self.relayout();
        self.redraw();
    }

    /// Dónde iría el panel `id` soltado en (x, y), y la caja que tendría: junto a la tarjeta de
    /// debajo, en su sitio, o de lado a lado en un borde de la zona (solo eso si `edges_only`).
    /// En los huecos entre tarjetas sigue valiendo `prev`, para que no parpadee al cruzarlos.
    fn drop_at(&self, id: usize, x: f32, y: f32, edges_only: bool, prev: Option<(Drop, Rect)>) -> Option<(Drop, Rect)> {
        let s = self.scale();
        let c = self.layout.content;
        let out = OUTSIDE_PT * s;
        if x < c.x - out || x > c.x + c.w + out || y < c.y - out || y > c.y + c.h + out {
            return None;
        }
        let band = EDGE_BAND_PT * s;
        let edge = [(x - c.x, Dir::Left), (c.x + c.w - x, Dir::Right), (y - c.y, Dir::Up), (c.y + c.h - y, Dir::Down)]
            .into_iter()
            .filter(|(d, _)| *d < band)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, d)| Drop::Edge(d));
        let drop = match edge {
            Some(d) => d,
            None if edges_only => return None,
            None => {
                let Some(card) = self.layout.cards.iter().find(|g| g.frame.contains(x, y)) else { return prev };
                if card.id == id {
                    return None;
                }
                match zone(card.frame, x, y) {
                    Some(dir) => Drop::Beside(card.id, dir),
                    None => Drop::Swap(card.id),
                }
            },
        };
        if prev.is_some_and(|(p, _)| p == drop) {
            return prev;
        }
        self.drop_preview(id, drop).map(|r| (drop, r))
    }

    /// El hueco que se marca al soltar el panel `id` en `drop`, o None si no cambiaría nada: la
    /// mitad de ese lado de la tarjeta de destino, la tarjeta entera si se cambian de sitio o, en
    /// un borde, la columna (o fila) que tendría. Al soltarlo, la transición lleva cada tarjeta a
    /// su sitio de verdad.
    fn drop_preview(&self, id: usize, drop: Drop) -> Option<Rect> {
        let tab = self.tabs.get(self.active)?;
        let mut tree = dropped(&tab.root.tree, id, drop)?;
        let (area, sizes) = (self.layout.content, &self.layout.sizes);
        tree.fit(area, sizes, id);
        let (mut rects, mut divs) = (Vec::new(), Vec::new());
        tree.layout(area, sizes, &mut rects, &mut divs);
        let r = rects.iter().find(|(p, _)| *p == id)?.1;
        let s = self.scale();
        let same = |a: Rect| (a.x - r.x).abs() + (a.y - r.y).abs() + (a.w - r.w).abs() + (a.h - r.h).abs() < 4.0 * s;
        if self.layout.cards.iter().find(|g| g.id == id).is_some_and(|g| same(g.frame)) {
            return None;
        }
        let target = |t: usize| self.layout.cards.iter().find(|g| g.id == t).map(|g| g.frame);
        Some(match drop {
            Drop::Edge(_) => r,
            Drop::Swap(t) => target(t)?,
            Drop::Beside(t, dir) => {
                let t = target(t)?;
                let gap = sizes.gap;
                let (w, h) = (((t.w - gap) / 2.0).round(), ((t.h - gap) / 2.0).round());
                match dir {
                    Dir::Left => Rect::new(t.x, t.y, w, t.h),
                    Dir::Right => Rect::new(t.x + t.w - w, t.y, w, t.h),
                    Dir::Up => Rect::new(t.x, t.y, t.w, h),
                    Dir::Down => Rect::new(t.x, t.y + t.h - h, t.w, h),
                }
            },
        })
    }

    /// Suelta el panel `id` (una tarjeta o uno que flota) en `drop` y le da el foco.
    fn drop_pane(&mut self, id: usize, drop: Drop) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(tree) = dropped(&tab.root.tree, id, drop) else { return };
        tab.root.floats.retain(|f| f.id != id);
        tab.root.tree = tree;
        tab.focused = id;
        tab.maximized = None;
        self.structure_changed();
    }

    /// Lo que se dibuja mientras se recoloca un panel: el hueco donde quedaría y, si es una
    /// tarjeta, su etiqueta bajo el ratón. `jobs` se apagan para la que se arrastra.
    pub(super) fn arrange_view(&self, jobs: &mut [motion::PaneJob]) -> Option<ArrangeView> {
        let (id, drop, ghost) = match self.float_drag? {
            FloatDrag::Arrange { id, moving: true, grab, drop, .. } => (id, drop, Some(grab)),
            FloatDrag::Move { id, moved: true, dock, .. } => (id, dock, None),
            _ => return None,
        };
        let s = self.scale();
        let ghost = ghost.map(|grab| {
            let (x, y) = self.mouse.pos;
            let (w, h) = ((PILL_W_PT * s).round(), (HEADER_PT * s).round());
            let gx = (grab * w).clamp(16.0 * s, w - 16.0 * s);
            // Sin salirse de la ventana por los lados.
            let area = self.layout.content;
            let left = (x - gx).clamp(area.x, (area.x + area.w - w).max(area.x));
            let mut geom = FloatGeom::around(id, Rect::new(left.round(), (y - h / 2.0).round(), w, h), true, s);
            geom.bare = true;
            for j in jobs.iter_mut().filter(|j| j.id == id) {
                j.alpha *= 0.4;
            }
            let (label, agent, icon) = self.float_label(id);
            let status = self.panes.get(&id).map(|p| p.activity()).unwrap_or_default();
            FloatChrome { geom, label, agent, icon, status, focused: true, hover: None, glow: NO_GLOW, alpha: 0.96 }
        });
        Some(ArrangeView { preview: drop.map(|(_, r)| r), ghost })
    }

    /// El ratón sobre el marco de un panel flotante o la cabecera de una tarjeta (sin arrastrar):
    /// resalta el botón y pone el cursor. true si se lo queda.
    pub(super) fn float_hover_move(&mut self, x: f32, y: f32) -> bool {
        let at = self.float_at(x, y).or_else(|| self.card_at(x, y));
        let hover = at.map(|(g, h)| (g.id, h));
        if hover != self.float_hover {
            self.float_hover = hover;
            self.redraw();
        }
        let Some((g, hit)) = at else { return false };
        let icon = match hit {
            FloatHit::Body => return false,
            FloatHit::Edge(e) => e.cursor(),
            FloatHit::Header if g.tiled && g.solo => CursorIcon::Default,
            FloatHit::Header => CursorIcon::Grab,
            _ => CursorIcon::Pointer,
        };
        self.set_cursor_icon(icon);
        let cleared = self.hovered_block.take().is_some()
            | self.hovered_link.take().is_some()
            | self.hovered_divider.take().is_some()
            | self.mouse.folded.take().is_some();
        if cleared {
            self.redraw();
        }
        true
    }

    // ───────────────────────── Dibujo ─────────────────────────

    /// Los marcos de los paneles flotantes libres, de abajo arriba, donde van en este frame (siguen
    /// al contenido mientras se mueve con una transición: `jobs`).
    pub(super) fn float_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        self.chrome_for(&self.layout.floats, jobs)
    }

    /// Los marcos del espacio que se deja al cambiar de espacio (`motion::SpaceAnim`), con los
    /// paneles suyos que aún se dibujan (`jobs`).
    pub(super) fn left_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let behind = self.space_anim.iter().flat_map(|sa| sa.left_behind());
        let closed = self.dying.iter().filter_map(|d| d.card.as_ref());
        let list: Vec<FloatGeom> =
            closed.chain(behind).filter(|g| jobs.iter().any(|j| j.id == g.id)).copied().collect();
        self.chrome_for(&list, jobs)
    }

    /// Los marcos de las tarjetas autoajustadas del modo flotante por defecto. Los de las que se
    /// pliegan (ya sin tarjeta en la distribución), debajo, mientras se encogen hasta su tira.
    pub(super) fn card_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let scale = self.scale();
        let folding = jobs
            .iter()
            .filter(|j| j.folded && self.layout.folded.contains(&j.id) && self.card_inset().is_some())
            .filter(|j| jobs.iter().any(|c| c.id == j.id && !c.folded))
            .map(|j| FloatGeom::card(j.id, j.rect, false, false, scale));
        let list: Vec<FloatGeom> = folding.chain(self.layout.cards.iter().copied()).collect();
        self.chrome_for(&list, jobs)
    }

    /// Lo que va del marco de una tarjeta a su contenido (`FloatGeom::card`); en la pantalla de
    /// inicio no hay tarjetas.
    pub(super) fn card_inset(&self) -> Option<motion::Inset> {
        let s = self.scale();
        (!self.active_is_home()).then(|| motion::Inset { head: (HEADER_PT * s).round(), line: s.round().max(1.0) })
    }

    fn chrome_for(&self, list: &[FloatGeom], jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let scale = self.scale();
        let focused = self.focused_id().filter(|_| !self.sidebar.focused && !self.diff_focused());
        // La tarjeta del terminal que deja la pantalla de inicio aparece mientras esta se funde.
        let from_home =
            self.home_leaving.as_ref().filter(|h| h.3).map(|h| h.0).zip(self.home_leaving_alpha(Instant::now()));
        list.iter()
            .map(|g| {
                let appearing = from_home.filter(|(id, _)| *id == g.id).map_or(1.0, |(_, a)| 1.0 - a);
                let job = jobs.iter().filter(|j| j.id == g.id && !j.folded).max_by(|a, b| a.alpha.total_cmp(&b.alpha));
                // Plegándose o abriéndose, el marco se funde con la tira (el contenido va aparte).
                let strip = jobs.iter().find(|j| j.id == g.id && j.folded).filter(|_| job.is_some());
                // Plegándose en píldora, es una tarjeta que se encoge hasta ella (`motion::jobs`).
                let geom = match job {
                    Some(j) => FloatGeom { pill: false, ..*g }.with_body(j.clip.unwrap_or(j.rect), scale),
                    None => *g,
                };
                let (label, agent, icon) = self.float_label(g.id);
                FloatChrome {
                    geom,
                    label,
                    agent,
                    icon,
                    status: self.panes.get(&g.id).map(|p| p.activity()).unwrap_or_default(),
                    focused: focused == Some(g.id),
                    hover: self.float_hover.filter(|(id, _)| *id == g.id).map(|(_, h)| h),
                    glow: self.button_glow(g.id),
                    alpha: match (job, strip) {
                        (Some(_), Some(s)) => 1.0 - s.alpha,
                        (Some(j), None) if !g.pill => j.alpha,
                        _ => 1.0,
                    }
                    .max(0.0)
                        * appearing,
                }
            })
            .collect()
    }

    /// Lo encendidos que están los botones de la cabecera de `id` (el que tiene el ratón y el
    /// que lo acaba de dejar).
    fn button_glow(&self, id: usize) -> [(FloatHit, f32); 2] {
        let now = Instant::now();
        let mut out = NO_GLOW;
        let hits = [
            FloatHit::NewTerminal,
            FloatHit::Pill,
            FloatHit::Dock,
            FloatHit::Maximize,
            FloatHit::Undock,
            FloatHit::Close,
        ];
        let lit =
            hits.into_iter().map(|h| (h, self.hovers.amount(HoverKey::Card(id, h), now))).filter(|(_, k)| *k > 0.0);
        for (slot, g) in out.iter_mut().zip(lit) {
            *slot = g;
        }
        out
    }

    /// Título, logo del agente e icono del panel `id`.
    pub(super) fn float_label(&self, id: usize) -> (String, Option<crate::agents::Agent>, crate::icons::Icon) {
        use crate::icons::Icon;
        if let Some(p) = self.panes.get(&id) {
            return (pane_label(p), p.agent, Icon::Terminal);
        }
        if let Some(w) = self.webs.get(&id) {
            return (w.label(), None, Icon::Globe);
        }
        if let Some(s) = self.smart.get(&id) {
            return (s.kind.title().to_string(), None, s.kind.icon());
        }
        if let Some(d) = self.dying.iter().find(|d| d.id == id) {
            return d.label.clone();
        }
        (i18n::t(S::HomeTab).to_string(), None, Icon::Bot)
    }
}

/// El borde y la cabecera de un panel flotante (lo de dentro lo dibuja cada panel).
/// `marquee`: el de su título si se desliza (se apunta el desplazamiento dibujado). Devuelve en
/// cuántos segundos volver a dibujar para seguir deslizándolo (0: en el próximo frame).
pub(super) fn draw_chrome(
    ctx: &mut Ctx,
    c: &FloatChrome,
    spin: u64,
    marquee: Option<&mut draw::Marquee>,
    now: Instant,
) -> Option<f32> {
    use crate::icons::Icon;
    use crate::renderer::{L_PANE_UI, L_TERM, L_UI};
    let theme = ctx.theme;
    let s = ctx.scale;
    let g = c.geom;
    let f = g.frame;
    let mark = ctx.frame.mark();
    // Mientras crece o encoge en una transición, nada se sale de su marco.
    let clip_before = ctx.frame.intersect_clip([f.x, f.y, f.w, f.h]);
    let radius = (RADIUS_PT * s).round();
    let line = s.round().max(1.0);
    // Con el foco, el mismo borde que la pestaña activa.
    let edge = if c.focused { theme.selected_border() } else { theme.border };
    let head = theme.chrome.mix(theme.fg, if theme.dark { 0.03 } else { 0.035 });
    ctx.rounded(L_TERM, f, radius, edge);
    let inner = Rect::new(f.x + line, f.y + line, f.w - 2.0 * line, f.h - 2.0 * line);
    ctx.rounded(L_TERM, inner, (radius - line).max(0.0), head);
    if !g.pill {
        // El contenido, con el fondo del terminal y las esquinas de abajo redondeadas.
        let b = g.body;
        ctx.rounded(L_TERM, b, (radius - line).max(0.0), theme.bg);
        ctx.rect(L_TERM, Rect::new(b.x, b.y, b.w, radius.min(b.h)), theme.bg);
        ctx.rect(L_TERM, Rect::new(b.x, b.y, b.w, line), theme.border.mix(head, 0.5));
    }

    // Cabecera: logo (o icono), título y estado a la izquierda; los botones a la derecha.
    let h = g.header;
    let buttons = g.buttons(s);
    let left = buttons.last().map_or(h.x + h.w, |(_, r)| r.x) - (6.0 * s).round();
    let px = (14.0 * s).round();
    let ix = (h.x + (10.0 * s).round()).round();
    // Sin sitio para el logo y los botones (naciendo o yéndose en una transición), lo de la
    // cabecera se va apagando en vez de amontonarse: del todo antes de que se toquen.
    let head_mark = ctx.frame.mark();
    let room = ((left - (ix + px) - 8.0 * s) / (32.0 * s)).clamp(0.0, 1.0);
    let iy = (h.y + (h.h - px) / 2.0).round();
    let ink = if c.focused { theme.fg } else { theme.fg.mix(theme.muted, 0.5) };
    match c.agent {
        Some(agent) => draw::draw_logo(ctx, L_UI, agent, ix, iy, px, ink, 1.0),
        None => {
            if let Some(gl) = ctx.renderer.icon(c.icon, px as u32) {
                ctx.frame.glyph(L_UI, &gl, ix, iy, ink);
            }
        },
    }
    let badge = match c.status {
        Activity::Busy => Some(((8.0 * s).round(), None)),
        Activity::Waiting => Some(((6.0 * s).round(), Some(theme.ansi[3]))),
        Activity::Idle => None,
    };
    if let Some((size, color)) = badge {
        draw::draw_badge(ctx, L_PANE_UI, ix + px - line, iy + line, size, color, Some(head), c.focused, spin);
    }
    let lc = ctx.fonts.cell(draw::TAB_FONT);
    let tx = ix + px + (8.0 * s).round();
    let ty = (h.y + (h.h - lc.h) / 2.0).round();
    let mut wake = None;
    if left > tx {
        let mut shift = 0.0;
        if let Some(m) = marquee {
            let (sh, next) = m.at(ctx.text_overflow(tx, left, &c.label, draw::TAB_FONT), s, now);
            m.shift = sh;
            shift = sh;
            wake = next;
        }
        ctx.text_slide(L_UI, tx, left, ty, &c.label, ink, draw::TAB_FONT, shift);
    }
    // En tarjetas estrechas se desvanece el título, pero los botones siguen visibles.
    if room < 1.0 {
        ctx.frame.fade_since(head_mark, room * room);
    }
    for (hit, r) in buttons {
        let over = c.glow.iter().find(|(h, _)| *h == hit).map_or(0.0, |(_, k)| *k);
        let icon = match hit {
            FloatHit::NewTerminal => Icon::Plus,
            FloatHit::Pill => {
                if g.pill {
                    Icon::Maximize
                } else {
                    Icon::Minus
                }
            },
            FloatHit::Maximize => {
                if g.maximized {
                    Icon::Minimize
                } else {
                    Icon::Maximize
                }
            },
            FloatHit::Undock => Icon::Float,
            FloatHit::Dock => Icon::Columns,
            _ => Icon::Close,
        };
        if over > 0.0 {
            let bg = if hit == FloatHit::Close { theme.error.alpha(0.18) } else { theme.fg.alpha(0.10) };
            ctx.rounded(L_UI, r, (5.0 * s).round(), bg.alpha(over));
        }
        let ipx = (r.h * 0.62).round();
        if let Some(gl) = ctx.renderer.icon(icon, ipx as u32) {
            let lit = if hit == FloatHit::Close { theme.error } else { theme.fg };
            let color = theme.muted.mix(lit, over);
            ctx.frame.glyph(L_UI, &gl, (r.x + (r.w - ipx) / 2.0).round(), (r.y + (r.h - ipx) / 2.0).round(), color);
        }
    }
    // Y al fundirse la tarjeta entera, lo de la cabecera (iconos nítidos, lo que más se ve) se
    // va antes que el marco y vuelve después.
    if c.alpha < 1.0 {
        ctx.frame.fade_since(head_mark, c.alpha);
    }
    ctx.frame.fade_since(mark, c.alpha);
    ctx.frame.set_clip(clip_before);
    wake
}

/// El hueco donde quedará el panel que se recoloca (una tarjeta vacía con el borde del acento)
/// y, encima de todo, la etiqueta que sigue al ratón.
pub(super) fn draw_arrange(ctx: &mut Ctx, v: &ArrangeView, spin: u64) {
    use crate::renderer::L_UI;
    let theme = ctx.theme;
    let s = ctx.scale;
    if let Some(r) = v.preview {
        ctx.frame.set_occluders(&v.occluder().into_iter().collect::<Vec<_>>());
        let radius = (RADIUS_PT * s).round();
        let line = (1.5 * s).round().max(1.0);
        ctx.rounded(L_UI, r, radius, theme.accent.alpha(0.55));
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(L_UI, inner, (radius - line).max(0.0), theme.bg.mix(theme.accent, 0.08).alpha(0.88));
        ctx.frame.set_occluders(&[]);
    }
    if let Some(g) = &v.ghost {
        draw_chrome(ctx, g, spin, None, Instant::now());
    }
}

/// Indicador discreto en el hueco entre dos tarjetas flotantes cuando se pasa el ratón o se
/// arrastra para repartir su tamaño.
pub(super) fn draw_card_gap_handle(ctx: &mut Ctx, d: &Divider, active: bool) {
    use crate::renderer::L_UI;
    let s = ctx.scale;
    let r = d.rect;
    let color = if active { ctx.theme.accent } else { ctx.theme.muted.alpha(0.55) };
    let (w, h) = if d.horizontal {
        ((3.0 * s).round().max(2.0), (28.0 * s).round().min(r.h * 0.5))
    } else {
        ((28.0 * s).round().min(r.w * 0.5), (3.0 * s).round().max(2.0))
    };
    let pill = Rect::new((r.x + (r.w - w) / 2.0).round(), (r.y + (r.h - h) / 2.0).round(), w, h);
    ctx.rounded(L_UI, pill, w.min(h) / 2.0, color);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_corners_and_buttons() {
        let g = FloatGeom::around(1, Rect::new(100.0, 100.0, 400.0, 300.0), false, 1.0);
        assert_eq!(g.hit(50.0, 50.0, 1.0), None);
        assert_eq!(g.hit(300.0, 250.0, 1.0), Some(FloatHit::Body));
        assert_eq!(g.hit(200.0, 110.0, 1.0), Some(FloatHit::Header));
        assert!(matches!(
            g.hit(98.0, 250.0, 1.0),
            Some(FloatHit::Edge(Edge { w: true, n: false, s: false, e: false }))
        ));
        assert!(matches!(g.hit(499.0, 399.0, 1.0), Some(FloatHit::Edge(Edge { s: true, e: true, .. }))));
        let close = g.buttons(1.0)[0].1;
        assert_eq!(g.hit(close.x + 2.0, close.y + 2.0, 1.0), Some(FloatHit::Close));
        // La píldora no se redimensiona: todo es cabecera salvo los botones.
        let p = FloatGeom::around(1, Rect::new(100.0, 100.0, 240.0, 28.0), true, 1.0);
        assert_eq!(p.hit(101.0, 101.0, 1.0), Some(FloatHit::Header));
        assert_eq!(p.hit(98.0, 110.0, 1.0), None);
        // Una tarjeta autoajustada no captura el redimensionado en sus bordes (va por los huecos).
        let c = FloatGeom::card(2, Rect::new(100.0, 100.0, 400.0, 300.0), false, false, 1.0);
        assert_eq!(c.hit(98.0, 250.0, 1.0), None);
        assert_eq!(c.buttons(1.0).len(), 4);
        let solo = FloatGeom::card(3, Rect::new(100.0, 100.0, 400.0, 300.0), false, true, 1.0);
        assert_eq!(solo.buttons(1.0).len(), 2);
    }

    #[test]
    fn new_terminal_button_is_local_to_each_open_header() {
        for scale in [1.0, 2.0] {
            let frame = Rect::new(0.0, 0.0, 400.0 * scale, 240.0 * scale);
            let narrow = Rect { w: 96.0 * scale, ..frame };
            for g in [
                FloatGeom::card(1, frame, false, true, scale),
                FloatGeom::card(2, narrow, false, false, scale),
                FloatGeom::card(3, frame, true, false, scale),
                FloatGeom::around(4, frame, false, scale),
            ] {
                let buttons = g.buttons(scale);
                assert_eq!(buttons.last().unwrap().0, FloatHit::NewTerminal);
                let mut right = g.header.x + g.header.w;
                for (action, r) in buttons {
                    assert!(action.is_button() && r.x >= g.header.x && r.x + r.w < right);
                    assert_eq!(g.hit(r.center().0, r.center().1, scale), Some(action));
                    right = r.x;
                }
            }
            let pill = FloatGeom::around(5, frame, true, scale);
            assert!(!pill.buttons(scale).iter().any(|(hit, _)| *hit == FloatHit::NewTerminal));
            assert!(FloatGeom { bare: true, ..pill }.buttons(scale).is_empty());
        }
    }

    #[test]
    fn resizing_keeps_the_minimum_and_the_area() {
        let area = Rect::new(0.0, 0.0, 1000.0, 800.0);
        let f = Rect::new(100.0, 100.0, 400.0, 300.0);
        let e = Edge { n: false, s: true, w: false, e: true };
        assert_eq!(resized(f, e, (50.0, 20.0), (200.0, 100.0), area), Rect::new(100.0, 100.0, 450.0, 320.0));
        assert_eq!(resized(f, e, (-900.0, -900.0), (200.0, 100.0), area), Rect::new(100.0, 100.0, 200.0, 100.0));
        let nw = Edge { n: true, s: false, w: true, e: false };
        assert_eq!(resized(f, nw, (-500.0, -500.0), (200.0, 100.0), area), Rect::new(0.0, 0.0, 500.0, 400.0));
    }

    #[test]
    fn snaps_only_when_close() {
        assert_eq!(snap(18.0, &[14.0, 500.0], 12.0), 14.0);
        assert_eq!(snap(40.0, &[14.0, 500.0], 12.0), 40.0);
        assert_eq!(snap(495.0, &[14.0, 500.0], 12.0), 500.0);
    }

    #[test]
    fn default_float_uses_space_generously_and_clamps() {
        let area = Rect::new(0.0, 0.0, 2000.0, 1400.0);
        assert_eq!(default_float_size(area, 2.0), (650.0, 546.0));
        let tiny = Rect::new(0.0, 0.0, 400.0, 240.0);
        assert_eq!(default_float_size(tiny, 2.0), MIN_PT);
    }

    #[test]
    fn drop_zones_split_a_card_into_triangles_and_a_center() {
        let r = Rect::new(0.0, 0.0, 400.0, 200.0);
        assert_eq!(zone(r, 200.0, 100.0), None);
        assert_eq!(zone(r, 20.0, 100.0), Some(Dir::Left));
        assert_eq!(zone(r, 390.0, 120.0), Some(Dir::Right));
        assert_eq!(zone(r, 200.0, 10.0), Some(Dir::Up));
        assert_eq!(zone(r, 120.0, 190.0), Some(Dir::Down));
    }

    #[test]
    fn dropping_moves_swaps_and_docks_to_an_edge() {
        let ids = |n: &Node| {
            let mut v = Vec::new();
            n.panes(&mut v);
            v
        };
        let mut row = Node::leaf(1);
        row.split(1, 2, true);
        row.split(2, 3, true);
        // [1|2|3]: 1 a la derecha de 3, cambiar 1 por 3.
        assert_eq!(ids(&dropped(&row, 1, Drop::Beside(3, Dir::Right)).unwrap()), [2, 3, 1]);
        assert_eq!(ids(&dropped(&row, 1, Drop::Swap(3)).unwrap()), [3, 2, 1]);
        assert!(dropped(&row, 1, Drop::Swap(1)).is_none());
        // 3 debajo de 1: una columna con los dos.
        let t = dropped(&row, 3, Drop::Beside(1, Dir::Down)).unwrap();
        assert!(
            matches!(&t, Node::Split { horizontal: true, a, .. } if matches!(**a, Node::Split { horizontal: false, .. }))
        );
        // Al borde de arriba: una fila entera, con la parte que le toca a cada uno de la fila.
        let t = dropped(&row, 2, Drop::Edge(Dir::Up)).unwrap();
        let Node::Split { horizontal: false, ratio, a, .. } = &t else { panic!("{t:?}") };
        assert_eq!((**a).clone().remove(99).map(|n| ids(&n)), Some(vec![2]));
        assert!((ratio - 0.5).abs() < 1e-6);
        let t = dropped(&row, 3, Drop::Edge(Dir::Left)).unwrap();
        assert_eq!(ids(&t), [3, 1, 2]);
        let Node::Split { ratio, .. } = &t else { panic!() };
        assert!((ratio - 1.0 / 3.0).abs() < 1e-6);
        // Uno que flota fuera del árbol entra sin quitar nada.
        assert_eq!(ids(&dropped(&row, 7, Drop::Edge(Dir::Right)).unwrap()), [1, 2, 3, 7]);
        assert!(dropped(&row, 7, Drop::Swap(2)).is_none());
    }
}
