//! Paneles flotantes. Cualquier panel (un terminal, el navegador, un panel inteligente, la
//! pantalla de inicio) sale del mosaico de la pestaña con ⌥⌘F y flota encima, dentro de la
//! ventana; ⌥⌘F otra vez lo devuelve al mosaico junto al panel que tenga debajo.
//!
//! Se mueve arrastrando su cabecera (o con ⌘ desde cualquier punto) y se imanta a los bordes
//! de la zona de los paneles; se redimensiona desde los bordes y las esquinas. Al soltarlo se
//! queda pegado a la esquina más cercana, así sigue en su sitio al cambiar el tamaño de la
//! ventana. La cabecera tiene cuatro botones: fijar (se va contigo al cambiar de pestaña),
//! plegar en una píldora con su estado, volver al mosaico y cerrar.
//!
//! Al arrastrar uno sobre un panel del mosaico sale en su centro una rosa con cuatro destinos:
//! soltarlo en uno lo acopla a ese lado de ese panel; en cualquier otro sitio sigue flotando.
//! ⌘+arrastrar un panel del mosaico lo despega y lo hace flotar bajo el ratón.
//!
//! Lo que queda debajo no se dibuja (`Frame::set_occluders`), así que da igual en qué capa vaya
//! cada cosa: el orden es el de la lista de la pestaña (`Root::floats`, de abajo arriba).

use super::*;
use crate::layout::Float;

/// Alto de la cabecera (y de la píldora), en puntos.
const HEADER_PT: f32 = 28.0;
/// Ancho de la píldora.
const PILL_W_PT: f32 = 240.0;
/// Distancia a los bordes al aparecer y a la que se imanta, en puntos.
const MARGIN_PT: f32 = 14.0;
/// A cuánto de esa distancia se imanta.
const SNAP_PT: f32 = 12.0;
/// Lo menos que mide, en puntos.
const MIN_PT: (f32, f32) = (260.0, 140.0);
const RADIUS_PT: f32 = 9.0;
/// Franja para agarrar los bordes: por fuera y por dentro del marco, y largo de las esquinas.
const EDGE_OUT_PT: f32 = 5.0;
const EDGE_IN_PT: f32 = 3.0;
const CORNER_PT: f32 = 14.0;

/// Dónde está cada parte de un panel flotante, en píxeles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FloatGeom {
    pub(super) id: usize,
    pub(super) frame: Rect,
    pub(super) header: Rect,
    /// Donde va el panel (debajo de la cabecera, dentro del borde).
    pub(super) body: Rect,
    pub(super) pill: bool,
    pub(super) pinned: bool,
}

impl FloatGeom {
    fn new(f: &Float, area: Rect, scale: f32) -> FloatGeom {
        let size = if f.pill { (PILL_W_PT, HEADER_PT) } else { f.size };
        Self::around(f.id, f.rect(area, scale, size), f.pill, f.pinned, scale)
    }

    fn around(id: usize, frame: Rect, pill: bool, pinned: bool, scale: f32) -> FloatGeom {
        let hh = (HEADER_PT * scale).round().min(frame.h);
        let b = scale.round().max(1.0);
        let header = Rect::new(frame.x, frame.y, frame.w, hh);
        let body = Rect::new(frame.x + b, frame.y + hh, (frame.w - 2.0 * b).max(1.0), (frame.h - hh - b).max(1.0));
        FloatGeom { id, frame, header, body, pill, pinned }
    }

    /// El marco de un panel cuyo contenido va en `body` (mientras se mueve con una transición).
    fn with_body(&self, body: Rect, scale: f32) -> FloatGeom {
        let hh = (HEADER_PT * scale).round();
        let b = scale.round().max(1.0);
        let frame = Rect::new(body.x - b, body.y - hh, body.w + 2.0 * b, body.h + hh + b);
        Self::around(self.id, frame, self.pill, self.pinned, scale)
    }

    /// Los botones de la cabecera, de derecha a izquierda.
    fn buttons(&self, scale: f32) -> [(FloatHit, Rect); 4] {
        let size = (self.header.h - (8.0 * scale).round()).max(1.0);
        let gap = (2.0 * scale).round();
        let y = (self.header.y + (self.header.h - size) / 2.0).round();
        let right = self.header.x + self.header.w - (5.0 * scale).round();
        let at = |i: f32| Rect::new(right - (i + 1.0) * size - i * gap, y, size, size);
        [(FloatHit::Close, at(0.0)), (FloatHit::Dock, at(1.0)), (FloatHit::Pill, at(2.0)), (FloatHit::Pin, at(3.0))]
    }

    /// Lo que hay en (x, y): los bordes se agarran un poco por fuera del marco.
    fn hit(&self, x: f32, y: f32, scale: f32) -> Option<FloatHit> {
        let f = self.frame;
        if !self.pill {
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
    Pin,
    Pill,
    Dock,
    Close,
    Edge(Edge),
    Body,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum FloatDrag {
    /// Moviéndolo: `grab`, el ratón respecto a la esquina del marco al empezar; `dock`, el
    /// destino de la rosa bajo el ratón (panel del mosaico y lado).
    Move { id: usize, grab: (f32, f32), start: (f32, f32), moved: bool, dock: Option<(usize, Dir)> },
    Resize { id: usize, edge: Edge, start: (f32, f32), frame: Rect },
    /// ⌘ pulsado sobre un panel del mosaico: si el ratón se mueve, se despega y flota. Si no,
    /// el clic sigue siendo del panel (⌘+clic abre enlaces).
    Lift { id: usize, start: (f32, f32) },
}

/// Lado de acoplar al que va cada destino de la rosa.
const COMPASS: [Dir; 4] = [Dir::Left, Dir::Up, Dir::Right, Dir::Down];
/// Lado de cada destino de la rosa, en puntos, y lo que los separa.
const COMPASS_PT: f32 = 34.0;
const COMPASS_GAP_PT: f32 = 6.0;

/// La rosa de acoplar sobre el panel `pane` (en `rect`) mientras se arrastra uno que flota.
pub(super) struct Compass {
    rect: Rect,
    targets: [(Dir, Rect); 4],
    /// El destino bajo el ratón.
    hot: Option<Dir>,
}

impl Compass {
    fn new(rect: Rect, scale: f32) -> Option<Compass> {
        let t = (COMPASS_PT * scale).round();
        let gap = (COMPASS_GAP_PT * scale).round();
        if rect.w < 4.0 * t || rect.h < 4.0 * t {
            return None;
        }
        let (cx, cy) = rect.center();
        let at = |dx: f32, dy: f32| Rect::new((cx + dx - t / 2.0).round(), (cy + dy - t / 2.0).round(), t, t);
        let d = t + gap;
        let targets = COMPASS.map(|dir| {
            let (dx, dy) = match dir {
                Dir::Left => (-d, 0.0),
                Dir::Right => (d, 0.0),
                Dir::Up => (0.0, -d),
                Dir::Down => (0.0, d),
            };
            (dir, at(dx, dy))
        });
        Some(Compass { rect, targets, hot: None })
    }

    /// Donde quedaría el panel si se suelta en `dir`: la mitad de ese lado.
    fn preview(&self, dir: Dir) -> Rect {
        let r = self.rect;
        match dir {
            Dir::Left => Rect::new(r.x, r.y, r.w / 2.0, r.h),
            Dir::Right => Rect::new(r.x + r.w / 2.0, r.y, r.w / 2.0, r.h),
            Dir::Up => Rect::new(r.x, r.y, r.w, r.h / 2.0),
            Dir::Down => Rect::new(r.x, r.y + r.h / 2.0, r.w, r.h / 2.0),
        }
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
}

/// Se imanta a `edge` si está a menos de `snap`.
fn snap(v: f32, edges: &[f32], snap: f32) -> f32 {
    edges.iter().copied().filter(|e| (v - e).abs() < snap).min_by(|a, b| (v - a).abs().total_cmp(&(v - b).abs())).unwrap_or(v)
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
    fn scale(&self) -> f32 {
        self.gfx.as_ref().map_or(1.0, |g| g.scale)
    }

    /// Dónde va cada panel flotante de la pestaña activa (de abajo arriba) en `area`.
    pub(super) fn layout_floats(&self, area: Rect) -> Vec<FloatGeom> {
        let scale = self.scale();
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        tab.root.floats.iter().map(|f| FloatGeom::new(f, area, scale)).collect()
    }

    /// El panel flotante bajo (x, y), el de más arriba, y la parte.
    pub(super) fn float_at(&self, x: f32, y: f32) -> Option<(FloatGeom, FloatHit)> {
        let scale = self.scale();
        self.layout.floats.iter().rev().find_map(|g| g.hit(x, y, scale).map(|h| (*g, h)))
    }

    /// El panel está flotando en la pestaña activa.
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
        // Unas tres quintas partes de ancho y la mitad de alto, sin bajar del mínimo.
        let size = ((content.w / scale * 0.42).max(MIN_PT.0), (content.h / scale * 0.5).max(MIN_PT.1));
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
                tab.root.tree = Node::Split { horizontal: true, ratio: 0.5, a: Box::new(old), b: Box::new(Node::leaf(id)) };
                tab.root.tree.equalize();
            },
        }
        tab.focused = id;
        tab.maximized = None;
        self.structure_changed();
    }

    fn toggle_pin(&mut self, id: usize) {
        if let Some(f) = self.tabs.get_mut(self.active).and_then(|t| t.root.float_mut(id)) {
            f.pinned = !f.pinned;
            self.redraw();
        }
    }

    fn toggle_pill(&mut self, id: usize) {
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

    /// Los paneles fijados van siempre en la pestaña activa: se traen de las demás (al cambiar
    /// de pestaña, abrir una o cerrar la suya).
    pub(super) fn carry_pinned(&mut self) {
        let active = self.active;
        let mut pinned = Vec::new();
        for (_, tab) in self.tabs.iter_mut().enumerate().filter(|(i, _)| *i != active) {
            let before = pinned.len();
            tab.root.floats.retain(|f| {
                if f.pinned {
                    pinned.push(f.clone());
                }
                !f.pinned
            });
            if pinned[before..].iter().any(|f| f.id == tab.focused) {
                let mut ids = Vec::new();
                tab.root.panes(&mut ids);
                if let Some(&id) = ids.last() {
                    tab.focused = id;
                }
            }
        }
        if let Some(tab) = self.tabs.get_mut(active) {
            tab.root.floats.extend(pinned);
        }
    }

    /// Antes de cerrar la pestaña `ti`: sus paneles fijados pasan a la que se quedará activa.
    pub(super) fn rescue_pinned(&mut self, ti: usize) {
        if self.tabs.len() < 2 || ti >= self.tabs.len() {
            return;
        }
        let dest = if ti + 1 < self.tabs.len() { ti + 1 } else { ti - 1 };
        let pinned: Vec<Float> = self.tabs[ti].root.floats.iter().filter(|f| f.pinned).cloned().collect();
        self.tabs[ti].root.floats.retain(|f| !f.pinned);
        self.tabs[dest].root.floats.extend(pinned);
    }

    // ───────────────────────── Ratón ─────────────────────────

    pub(super) fn float_dragging(&self) -> bool {
        self.float_drag.is_some()
    }

    /// Clic en un panel flotante. true si se lo queda (la cabecera, los botones, los bordes o
    /// ⌘+arrastrar); en el contenido lo sube y deja que el clic siga hasta el panel.
    pub(super) fn float_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if state == ElementState::Released {
            return self.float_release();
        }
        if button != MouseButton::Left {
            // Clic derecho o central en el marco: no pasa al panel de debajo.
            return self.float_at(x, y).is_some_and(|(_, h)| !matches!(h, FloatHit::Body));
        }
        let Some((g, hit)) = self.float_at(x, y) else {
            // ⌘ sobre un panel del mosaico: se despegará si se arrastra.
            if self.cmd_held() {
                if let Some((id, _)) = self.pane_at(x, y).filter(|(id, _)| !self.layout.folded.contains(id)) {
                    self.float_drag = Some(FloatDrag::Lift { id, start: (x, y) });
                }
            }
            return false;
        };
        match hit {
            FloatHit::Pin => self.toggle_pin(g.id),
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
        }
        self.float_hover = None;
        self.redraw();
        true
    }

    /// Fin de un arrastre. Una píldora que se pulsa sin moverla se abre.
    fn float_release(&mut self) -> bool {
        let Some(drag) = self.float_drag.take() else { return false };
        // Sin moverse, el ⌘+clic es del panel.
        if let FloatDrag::Lift { .. } = drag {
            return false;
        }
        self.mouse.left_down = false;
        match drag {
            FloatDrag::Move { id, moved: false, .. } => {
                if self.tabs.get(self.active).and_then(|t| t.root.float(id)).is_some_and(|f| f.pill) {
                    self.toggle_pill(id);
                }
            },
            FloatDrag::Move { id, dock: Some((target, dir)), .. } => self.dock_at(id, target, dir),
            _ => {},
        }
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        true
    }

    /// Arrastrando un panel flotante: lo mueve (imantándolo a los bordes) o lo redimensiona.
    pub(super) fn float_drag_move(&mut self, x: f32, y: f32) {
        let Some(drag) = self.float_drag.as_mut() else { return };
        let area = self.layout.content;
        let scale = self.gfx.as_ref().map_or(1.0, |g| g.scale);
        let (frame, id, keep_size) = match drag {
            FloatDrag::Lift { id, start } => {
                if (x - start.0).abs().max((y - start.1).abs()) < 4.0 * scale {
                    return;
                }
                let id = *id;
                self.lift_pane(id, x, y);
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
        self.set_cursor_icon(match self.float_drag {
            Some(FloatDrag::Resize { edge, .. }) => edge.cursor(),
            _ => CursorIcon::Grabbing,
        });
        let Some(f) = self.tabs.get_mut(self.active).and_then(|t| t.root.float_mut(id)) else { return };
        let pill = f.pill;
        f.place(frame, area, scale, keep_size || pill);
        // El destino de la rosa bajo el ratón, si lo hay.
        let hot = self.compass().and_then(|c| c.targets.iter().find(|(_, r)| r.contains(x, y)).map(|(d, _)| *d));
        let under = self.dock_target(x, y);
        if let Some(FloatDrag::Move { dock, .. }) = self.float_drag.as_mut() {
            *dock = hot.zip(under).map(|(d, (p, _))| (p, d));
        }
        self.relayout();
        self.redraw();
    }

    /// El panel del mosaico (abierto) bajo (x, y), sin contar los que flotan.
    fn dock_target(&self, x: f32, y: f32) -> Option<(usize, Rect)> {
        self.layout
            .panes
            .iter()
            .filter(|(id, _)| !self.layout.folded.contains(id) && !self.layout.floats.iter().any(|g| g.id == *id))
            .find(|(_, r)| r.contains(x, y))
            .copied()
    }

    /// La rosa de acoplar mientras se arrastra uno que flota (sobre el panel del mosaico que
    /// tiene debajo el ratón).
    pub(super) fn compass(&self) -> Option<Compass> {
        let Some(FloatDrag::Move { moved: true, dock, .. }) = self.float_drag else { return None };
        let (x, y) = self.mouse.pos;
        let (_, rect) = self.dock_target(x, y)?;
        let mut c = Compass::new(rect, self.scale())?;
        c.hot = dock.map(|(_, d)| d);
        Some(c)
    }

    /// Despega del mosaico el panel `id` (⌘+arrastrar) y sigue arrastrándolo bajo el ratón por
    /// su cabecera, con su tamaño (sin pasar de dos tercios de la zona).
    fn lift_pane(&mut self, id: usize, x: f32, y: f32) {
        let scale = self.scale();
        let area = self.layout.content;
        let Some(r) = self.layout.rect_of(id) else {
            self.float_drag = None;
            return;
        };
        if let Some(p) = self.panes.get(&id) {
            p.shared.lock().term.selection = None;
        }
        self.mouse.selecting = None;
        self.float_pane(id);
        if !self.is_floating(id) {
            self.float_drag = None;
            return;
        }
        let w = r.w.min(area.w * 0.66).max(MIN_PT.0 * scale);
        let h = (r.h.min(area.h * 0.66) + HEADER_PT * scale).max(MIN_PT.1 * scale);
        // El ratón sobre la cabecera, en la misma proporción a lo ancho que en el panel.
        let grab = (((x - r.x) / r.w.max(1.0)) * w, (HEADER_PT * scale) / 2.0);
        let frame = Rect::new(x - grab.0, y - grab.1, w, h);
        if let Some(f) = self.tabs.get_mut(self.active).and_then(|t| t.root.float_mut(id)) {
            f.place(frame, area, scale, false);
        }
        self.float_drag = Some(FloatDrag::Move { id, grab, start: (x, y), moved: true, dock: None });
        self.relayout();
        self.redraw();
    }

    /// Acopla el panel que flota `id` al lado `dir` del panel `target` del mosaico.
    fn dock_at(&mut self, id: usize, target: usize, dir: Dir) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if !tab.root.tree.contains(target) {
            return;
        }
        let Some(i) = tab.root.floats.iter().position(|f| f.id == id) else { return };
        tab.root.floats.remove(i);
        let horizontal = matches!(dir, Dir::Left | Dir::Right);
        tab.root.tree.insert(target, Node::leaf(id), horizontal, matches!(dir, Dir::Left | Dir::Up));
        tab.focused = id;
        tab.maximized = None;
        self.structure_changed();
    }

    /// El ratón sobre el marco de un panel flotante (sin arrastrar): resalta el botón y pone el
    /// cursor. true si está sobre el marco; sobre el contenido sigue el panel.
    pub(super) fn float_hover_move(&mut self, x: f32, y: f32) -> bool {
        let at = self.float_at(x, y);
        let hover = at.map(|(g, h)| (g.id, h));
        if hover != self.float_hover {
            self.float_hover = hover;
            self.redraw();
        }
        let Some((_, hit)) = at else { return false };
        let icon = match hit {
            FloatHit::Body => return false,
            FloatHit::Edge(e) => e.cursor(),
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

    /// Los marcos de los paneles flotantes, de abajo arriba, donde van en este frame (siguen al
    /// contenido mientras se mueve con una transición: `jobs`).
    pub(super) fn float_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let scale = self.scale();
        let focused = self.focused_id().filter(|_| !self.sidebar.focused && !self.diff_focused());
        self.layout
            .floats
            .iter()
            .map(|g| {
                let job = jobs.iter().filter(|j| j.id == g.id && !j.folded).max_by(|a, b| a.alpha.total_cmp(&b.alpha));
                let geom = match job {
                    Some(j) if !g.pill => g.with_body(j.clip.unwrap_or(j.rect), scale),
                    _ => *g,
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
                    alpha: job.map_or(1.0, |j| j.alpha.max(0.0)),
                }
            })
            .collect()
    }

    /// Título, logo del agente e icono del panel `id`.
    fn float_label(&self, id: usize) -> (String, Option<crate::agents::Agent>, crate::icons::Icon) {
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
        (i18n::t(S::HomeTab).to_string(), None, Icon::Bot)
    }
}

/// La sombra, el borde y la cabecera de un panel flotante (lo de dentro lo dibuja cada panel).
pub(super) fn draw_chrome(ctx: &mut Ctx, c: &FloatChrome, spin: u64) {
    use crate::icons::Icon;
    use crate::renderer::{L_PANE_UI, L_TERM, L_UI};
    let theme = ctx.theme;
    let s = ctx.scale;
    let g = c.geom;
    let f = g.frame;
    let mark = ctx.frame.mark();
    let radius = (RADIUS_PT * s).round();
    let line = s.round().max(1.0);
    // Sombra: unas capas cada vez más anchas y más tenues, algo más abajo.
    let shade = if theme.dark { 0.16 } else { 0.07 };
    for i in 1..=6 {
        let d = i as f32 * 2.0 * s;
        let r = Rect::new(f.x - d, f.y - d + 2.0 * s, f.w + 2.0 * d, f.h + 2.0 * d);
        ctx.rounded(L_TERM, r, radius + d, crate::config::Color::hex("#000000").unwrap_or(theme.bg).alpha(shade / i as f32));
    }
    let edge = if c.focused { theme.fg.mix(theme.border, 0.55) } else { theme.border };
    let head = theme.chrome;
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
    if left > tx {
        ctx.text_fade(L_UI, tx, left, ty, &c.label, ink, draw::TAB_FONT);
    }
    for (hit, r) in buttons {
        let over = c.hover == Some(hit);
        let on = hit == FloatHit::Pin && g.pinned;
        let icon = match hit {
            FloatHit::Pin => Icon::Pin,
            FloatHit::Pill => {
                if g.pill {
                    Icon::Maximize
                } else {
                    Icon::Minus
                }
            },
            FloatHit::Dock => Icon::Columns,
            _ => Icon::Close,
        };
        if over || on {
            let bg = if over && hit == FloatHit::Close { theme.error.alpha(0.18) } else { theme.fg.alpha(if over { 0.10 } else { 0.06 }) };
            ctx.rounded(L_UI, r, (5.0 * s).round(), bg);
        }
        let ipx = (r.h * 0.62).round();
        if let Some(gl) = ctx.renderer.icon(icon, ipx as u32) {
            let color = match (over, hit) {
                (true, FloatHit::Close) => theme.error,
                (true, _) => theme.fg,
                _ if on => theme.fg,
                _ => theme.muted,
            };
            ctx.frame.glyph(L_UI, &gl, (r.x + (r.w - ipx) / 2.0).round(), (r.y + (r.h - ipx) / 2.0).round(), color);
        }
    }
    ctx.frame.fade_since(mark, c.alpha);
}

/// La rosa de acoplar: cuatro botones alrededor del centro del panel y, si el ratón está sobre
/// uno, la mitad del panel donde quedaría el que se arrastra.
pub(super) fn draw_compass(ctx: &mut Ctx, c: &Compass) {
    use crate::renderer::L_TOP;
    let theme = ctx.theme;
    let s = ctx.scale;
    let accent = theme.cursor;
    if let Some(dir) = c.hot {
        let p = c.preview(dir);
        let inset = (4.0 * s).round();
        let r = Rect::new(p.x + inset, p.y + inset, p.w - 2.0 * inset, p.h - 2.0 * inset);
        ctx.rounded(L_TOP, r, (8.0 * s).round(), accent.alpha(0.14));
    }
    let line = s.round().max(1.0);
    for (dir, r) in c.targets {
        let hot = c.hot == Some(dir);
        ctx.rounded(L_TOP, r, (7.0 * s).round(), if hot { accent } else { theme.border });
        let inner = Rect::new(r.x + line, r.y + line, r.w - 2.0 * line, r.h - 2.0 * line);
        ctx.rounded(L_TOP, inner, (7.0 * s).round() - line, theme.chrome);
        // Dentro, un panel con la mitad de ese lado marcada.
        let pad = (8.0 * s).round();
        let b = Rect::new(r.x + pad, r.y + pad, r.w - 2.0 * pad, r.h - 2.0 * pad);
        let ink = if hot { accent } else { theme.muted };
        ctx.rounded(L_TOP, b, (2.0 * s).round(), ink.alpha(0.35));
        let half = match dir {
            Dir::Left => Rect::new(b.x, b.y, b.w / 2.0, b.h),
            Dir::Right => Rect::new(b.x + b.w / 2.0, b.y, b.w / 2.0, b.h),
            Dir::Up => Rect::new(b.x, b.y, b.w, b.h / 2.0),
            Dir::Down => Rect::new(b.x, b.y + b.h / 2.0, b.w, b.h / 2.0),
        };
        ctx.rounded(L_TOP, half, (2.0 * s).round(), ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edges_corners_and_buttons() {
        let g = FloatGeom::around(1, Rect::new(100.0, 100.0, 400.0, 300.0), false, false, 1.0);
        assert_eq!(g.hit(50.0, 50.0, 1.0), None);
        assert_eq!(g.hit(300.0, 250.0, 1.0), Some(FloatHit::Body));
        assert_eq!(g.hit(200.0, 110.0, 1.0), Some(FloatHit::Header));
        assert!(matches!(g.hit(98.0, 250.0, 1.0), Some(FloatHit::Edge(Edge { w: true, n: false, s: false, e: false }))));
        assert!(matches!(g.hit(499.0, 399.0, 1.0), Some(FloatHit::Edge(Edge { s: true, e: true, .. }))));
        let close = g.buttons(1.0)[0].1;
        assert_eq!(g.hit(close.x + 2.0, close.y + 2.0, 1.0), Some(FloatHit::Close));
        // La píldora no se redimensiona: todo es cabecera salvo los botones.
        let p = FloatGeom::around(1, Rect::new(100.0, 100.0, 240.0, 28.0), true, false, 1.0);
        assert_eq!(p.hit(101.0, 101.0, 1.0), Some(FloatHit::Header));
        assert_eq!(p.hit(98.0, 110.0, 1.0), None);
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
}
