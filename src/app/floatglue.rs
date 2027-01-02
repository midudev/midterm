//! Floating panes. Any pane (terminal, browser, smart pane, start screen) can be undocked from
//! the tab's tiled layout with ⌥⌘F to float on top inside the window; ⌥⌘F again docks it back
//! beside the pane underneath it.
//!
//! Drag its header (or hold ⌘ from anywhere) to move it, snapping to the edges of the pane area;
//! resize from its edges and corners. On release it anchors to the nearest corner so it stays in
//! place when the window is resized. The header lets you open a terminal, fold the pane into a
//! status pill, dock it back, or close it.
//!
//! Tiled cards can be rearranged by dragging their header (or holding ⌘ from anywhere) without
//! leaving the layout: depending on where the pointer is over another card, it snaps to that
//! side (whichever is closest) or swaps places in the center; at the edge of the pane area it
//! becomes a full column (or row) on that side. While dragging, a preview shows the target slot
//! (`Drop`). A free-floating pane docks the same way when dragged to the edge of the area.
//!
//! Anything covered underneath is skipped during rendering (`Frame::set_occluders`), so layer
//! assignment doesn't matter: z-order follows the tab's list (`Root::floats`, bottom to top).

use super::*;
use crate::layout::Float;

/// Header (and pill) height, in points.
pub(super) const HEADER_PT: f32 = 34.0;
/// Pill width.
const PILL_W_PT: f32 = 240.0;
/// Distance from the edges when appearing and when snapping, in points.
const MARGIN_PT: f32 = 14.0;
/// Outer margin and spacing between auto-fitted cards in default floating mode.
pub(super) const CARD_MARGIN_PT: f32 = 12.0;
pub(super) const CARD_TOP_PT: f32 = 4.0;
pub(super) const CARD_GAP_PT: f32 = 12.0;
/// Distance threshold for edge snapping.
const SNAP_PT: f32 = 12.0;
/// Minimum size, in points.
const MIN_PT: (f32, f32) = (260.0, 140.0);
/// Initial size of a floating pane relative to the pane area (width, height).
const DEFAULT_FLOAT_FRAC: (f32, f32) = (0.65, 0.78);
pub(super) const RADIUS_PT: f32 = 9.0;
/// Hit strip for grabbing edges: outside and inside the frame, plus corner length.
const EDGE_OUT_PT: f32 = 5.0;
const EDGE_IN_PT: f32 = 3.0;
const CORNER_PT: f32 = 14.0;

/// Geometry of each part of a floating pane (free-floating or auto-fitted card), in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FloatGeom {
    pub(super) id: usize,
    pub(super) frame: Rect,
    pub(super) header: Rect,
    /// Where the pane content goes (below the header, inside the border).
    pub(super) body: Rect,
    pub(super) pill: bool,
    /// Auto-fitted card on the canvas (as opposed to a free-floating window above others).
    pub(super) tiled: bool,
    pub(super) maximized: bool,
    pub(super) solo: bool,
    /// Without buttons: the ghost label following the cursor while rearranging a card.
    bare: bool,
}

impl FloatGeom {
    fn new(f: &Float, area: Rect, scale: f32) -> FloatGeom {
        let size = if f.pill { (PILL_W_PT, HEADER_PT) } else { f.size };
        Self::around(f.id, f.rect(area, scale, size), f.pill, scale)
    }

    /// Starts rearranging this card from (x, y).
    fn arrange(&self, at: (f32, f32), direct: bool) -> FloatDrag {
        let grab = (at.0 - self.frame.x) / self.frame.w.max(1.0);
        FloatDrag::Arrange { id: self.id, start: at, direct, moving: false, grab, drop: None }
    }

    /// Auto-fitted floating card fitted to `frame` inside the canvas.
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

    /// Frame of a pane whose content is at `body` (while animating a transition).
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

    /// Header buttons, from right to left.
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

    /// Hit test at (x, y): free-floating edges can be grabbed slightly outside the frame.
    fn hit(&self, x: f32, y: f32, scale: f32) -> Option<FloatHit> {
        let f = self.frame;
        if !self.pill && !self.tiled {
            let (out, inn, corner) = (EDGE_OUT_PT * scale, EDGE_IN_PT * scale, CORNER_PT * scale);
            let near = x >= f.x - out && x < f.x + f.w + out && y >= f.y - out && y < f.y + f.h + out;
            if near {
                let (w, e) = (x < f.x + inn, x >= f.x + f.w - inn);
                let (n, s) = (y < f.y + inn, y >= f.y + f.h - inn);
                // Near a corner, both axes apply.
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
    /// One of the header buttons.
    pub(super) fn is_button(self) -> bool {
        self.on_header() && self != FloatHit::Header
    }

    /// Anywhere on the header: its bar or one of its buttons.
    pub(super) fn on_header(self) -> bool {
        !matches!(self, FloatHit::Body | FloatHit::Edge(_))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum FloatDrag {
    /// Moving a free-floating pane: `grab` is the pointer offset from the frame corner at drag
    /// start; `dock` is the area edge it would dock to on release and its preview box.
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
    /// Rearranging a tiled card: from its header (`direct`) or with ⌘ from anywhere (`!direct`:
    /// without movement, the click still goes to the pane and ⌘+click opens links).
    /// `grab`: horizontal grab fraction from 0 to 1; `drop`: target placement and preview box.
    Arrange {
        id: usize,
        start: (f32, f32),
        direct: bool,
        moving: bool,
        grab: f32,
        drop: Option<(Drop, Rect)>,
    },
}

/// Where a pane lands on drop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Drop {
    /// Beside card `target`, on that side.
    Beside(usize, Dir),
    /// In place of card `target`, swapping positions with it.
    Swap(usize),
    /// Full column (or row) along that edge of the pane area.
    Edge(Dir),
}

/// Strip along the edges of the pane area that docks full-span, in points.
const EDGE_BAND_PT: f32 = 18.0;
/// How far past the edges a drop still counts (margins, tab bar).
const OUTSIDE_PT: f32 = 28.0;
/// Half-width (0 to 0.5) of a card's center zone, where dropping swaps places.
const SWAP_ZONE: f32 = 0.2;
/// Temporary placeholder ID for swapping two panes in the tree.
const SWAP_TMP: usize = usize::MAX - 1;

/// Which side of card `r` wins at pointer (x, y): the center (`None`) or the closest edge
/// relative to its size (the four corners divide the card into triangles).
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

/// How many panes make up the top-level row (or column) of the tree along that axis.
fn row_len(n: &Node, horizontal: bool) -> usize {
    match n {
        Node::Split { horizontal: h, a, b, .. } if *h == horizontal => row_len(a, horizontal) + row_len(b, horizontal),
        _ => 1,
    }
}

/// Tree `tree` with pane `id` (from inside it or floating outside) dropped at `drop`.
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
            // Give it the same share as each existing pane in that row.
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

/// Drawn frame and chrome data for a floating pane.
pub(super) struct FloatChrome {
    geom: FloatGeom,
    label: String,
    agent: Option<crate::agents::Agent>,
    icon: crate::icons::Icon,
    status: Activity,
    focused: bool,
    hover: Option<FloatHit>,
    /// Hover glow strength for header buttons (fades in and out).
    glow: [(FloatHit, f32); 2],
    /// Opacity (fades in when undocking from the tiled layout, see `motion`).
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

    /// The header button under the mouse: its bounds, action label, and the shortcut that does
    /// the same for the focused pane.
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

/// While rearranging a pane: the target slot preview and the ghost label following the pointer.
pub(super) struct ArrangeView {
    preview: Option<Rect>,
    ghost: Option<FloatChrome>,
}

impl ArrangeView {
    /// Area covered by the ghost label (nothing underneath is drawn there).
    pub(super) fn occluder(&self) -> Option<[f32; 4]> {
        self.ghost.as_ref().map(|g| g.frame())
    }
}

/// Default size of a floating pane inside `area` (in points): spacious and comfortable (~65% ×
/// 78%), without going below minimum or outside the margin.
fn default_float_size(area: Rect, scale: f32) -> (f32, f32) {
    let s = scale.max(1.0);
    let avail_w = (area.w / s - 2.0 * MARGIN_PT).max(MIN_PT.0);
    let avail_h = (area.h / s - 2.0 * MARGIN_PT).max(MIN_PT.1);
    (
        (area.w / s * DEFAULT_FLOAT_FRAC.0).clamp(MIN_PT.0, avail_w),
        (area.h / s * DEFAULT_FLOAT_FRAC.1).clamp(MIN_PT.1, avail_h),
    )
}

/// Snaps to an edge in `edges` if within `snap`.
fn snap(v: f32, edges: &[f32], snap: f32) -> f32 {
    edges
        .iter()
        .copied()
        .filter(|e| (v - e).abs() < snap)
        .min_by(|a, b| (v - a).abs().total_cmp(&(v - b).abs()))
        .unwrap_or(v)
}

/// Box `frame` resized from `edge` by pointer delta `d`, clamped to `min` and `area`.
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

    /// Geometry of each free-floating pane on the canvas (bottom to top) inside `area`.
    pub(super) fn layout_floats(&self, area: Rect) -> Vec<FloatGeom> {
        let scale = self.scale();
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        tab.root.floats.iter().map(|f| FloatGeom::new(f, area, scale)).collect()
    }

    /// Topmost free-floating pane under (x, y) and which part was hit.
    pub(super) fn float_at(&self, x: f32, y: f32) -> Option<(FloatGeom, FloatHit)> {
        let scale = self.scale();
        self.layout.floats.iter().rev().find_map(|g| g.hit(x, y, scale).map(|h| (*g, h)))
    }

    /// Auto-fitted card under (x, y), if not covered by a free-floating pane.
    pub(super) fn card_at(&self, x: f32, y: f32) -> Option<(FloatGeom, FloatHit)> {
        if self.float_at(x, y).is_some() {
            return None;
        }
        let scale = self.scale();
        self.layout.cards.iter().find_map(|g| g.hit(x, y, scale).map(|h| (*g, h)))
    }

    /// Inserts card `id` into the floating canvas sharing space with the others: in columns while
    /// comfortably readable, otherwise splitting the largest card (or folding the narrowest if no
    /// more fit).
    pub(super) fn insert_auto_card(&mut self, id: usize, beside: Option<usize>) {
        if self.tabs.is_empty() {
            self.tabs.push(Tab::new(Node::leaf(id).into(), id, None));
            self.active = 0;
            self.structure_changed();
            return;
        }
        // When opened from a floating pane, keep the new terminal from being hidden beneath it.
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

        // The + button in a header opens beside that card if there is room. If it is too small,
        // fall back to the usual tiling split.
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

    /// Whether the pane is free-floating above the canvas.
    pub(super) fn is_floating(&self, id: usize) -> bool {
        self.tabs.get(self.active).is_some_and(|t| t.root.float(id).is_some())
    }

    /// ⌥⌘F: undocks the focused pane from the tiled layout or docks it back.
    pub(super) fn toggle_float(&mut self) {
        let Some(id) = self.focused_id() else { return };
        if self.is_floating(id) {
            self.dock_pane(id);
        } else {
            self.float_pane(id);
        }
    }

    /// Undocks the pane from the tiled layout and floats it at the bottom-right. At least one
    /// other pane must remain tiled.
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

    /// Docks a floating pane back into the tiled layout: beside the pane underneath it (to its
    /// left if left of its center), or as a new rightmost column.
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
        // When folded into a pill it cannot receive input: move focus elsewhere; when unfolded, focus it.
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

    /// Brings the floating pane above all others and focuses it.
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

    // ───────────────────────── Mouse ─────────────────────────

    pub(super) fn float_dragging(&self) -> bool {
        self.float_drag.is_some()
    }

    /// Click on a floating pane or an auto-fitted card frame. Returns true if consumed; on the
    /// body it raises the pane and lets the click pass through.
    pub(super) fn float_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        if state == ElementState::Released {
            return self.float_release();
        }
        if button != MouseButton::Left {
            // Right or middle click on frame or header: do not pass through to the pane.
            return self.float_at(x, y).is_some_and(|(_, h)| !matches!(h, FloatHit::Body))
                || self.card_at(x, y).is_some_and(|(_, h)| !matches!(h, FloatHit::Body));
        }
        let Some((g, hit)) = self.float_at(x, y) else {
            // Tiled card: its header focuses, maximizes (double-click), or rearranges on drag.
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

    /// End of a drag. Clicking a pill without moving it unfolds it.
    fn float_release(&mut self) -> bool {
        let Some(drag) = self.float_drag.take() else { return false };
        // Without movement: header click only focuses the pane; ⌘+click passes through to the pane.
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
            // Dropped outside any valid target: stays where it was.
            FloatDrag::Arrange { .. } => self.redraw(),
            _ => {},
        }
        let (x, y) = self.mouse.pos;
        self.on_mouse_move(x, y);
        true
    }

    /// Dragging: rearranges a tiled card, or moves (with edge snapping) or resizes a free float.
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
                    // With ⌘, the click already started a selection in the pane: clear it.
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
        // A free float dragged to the edge of the area docks there on release.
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

    /// Where pane `id` would land if dropped at (x, y), and its preview box: beside the card
    /// underneath, swapping with it, or full-span along an edge (only edges if `edges_only`).
    /// Keeps `prev` in the gaps between cards so the preview does not flicker while crossing them.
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

    /// Preview rect shown when dropping pane `id` at `drop`, or `None` if nothing would change:
    /// half of that side of the target card, the full card on swap, or the resulting column (or
    /// row) along an edge. On release, the transition animates each card to its actual position.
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

    /// Drops pane `id` (a card or a free float) at `drop` and focuses it.
    fn drop_pane(&mut self, id: usize, drop: Drop) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        let Some(tree) = dropped(&tab.root.tree, id, drop) else { return };
        tab.root.floats.retain(|f| f.id != id);
        tab.root.tree = tree;
        tab.focused = id;
        tab.maximized = None;
        self.structure_changed();
    }

    /// What to draw while rearranging a pane: the target slot preview and, for a card, its ghost
    /// label under the pointer. Dim `jobs` for the card being dragged.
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
            // Keep within the horizontal bounds of the window.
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

    /// Pointer hovering over a floating pane frame or card header (without dragging): highlights
    /// the button and updates the cursor. Returns true if consumed.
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

    // ───────────────────────── Drawing ─────────────────────────

    /// Chrome for free-floating panes, bottom to top, at their current frame position (tracking
    /// content during transitions: `jobs`).
    pub(super) fn float_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        self.chrome_for(&self.layout.floats, jobs)
    }

    /// Chrome for the space being left during a space switch (`motion::SpaceAnim`), for panes
    /// still being drawn (`jobs`).
    pub(super) fn left_chrome(&self, jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let behind = self.space_anim.iter().flat_map(|sa| sa.left_behind());
        let closed = self.dying.iter().filter_map(|d| d.card.as_ref());
        let list: Vec<FloatGeom> =
            closed.chain(behind).filter(|g| jobs.iter().any(|j| j.id == g.id)).copied().collect();
        self.chrome_for(&list, jobs)
    }

    /// Chrome for auto-fitted cards in default floating mode. Folding cards (no longer in the
    /// card layout) draw underneath while shrinking into their strip.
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

    /// Inset from a card's outer frame to its content (`FloatGeom::card`); there are no cards on
    /// the start screen.
    pub(super) fn card_inset(&self) -> Option<motion::Inset> {
        let s = self.scale();
        (!self.active_is_home()).then(|| motion::Inset { head: (HEADER_PT * s).round(), line: s.round().max(1.0) })
    }

    fn chrome_for(&self, list: &[FloatGeom], jobs: &[motion::PaneJob]) -> Vec<FloatChrome> {
        let scale = self.scale();
        let focused = self.focused_id().filter(|_| !self.sidebar.focused && !self.diff_focused());
        // The terminal card leaving the start screen fades in as the start screen fades out.
        let from_home =
            self.home_leaving.as_ref().filter(|h| h.3).map(|h| h.0).zip(self.home_leaving_alpha(Instant::now()));
        list.iter()
            .map(|g| {
                let appearing = from_home.filter(|(id, _)| *id == g.id).map_or(1.0, |(_, a)| 1.0 - a);
                let job = jobs.iter().filter(|j| j.id == g.id && !j.folded).max_by(|a, b| a.alpha.total_cmp(&b.alpha));
                // While folding or unfolding, the frame cross-fades with the strip (content is separate).
                let strip = jobs.iter().find(|j| j.id == g.id && j.folded).filter(|_| job.is_some());
                // While folding into a pill, it is a card shrinking into it (`motion::jobs`).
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

    /// Glow amounts for the header buttons of `id` (the currently hovered one and the one just
    /// left).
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

    /// Title, agent logo, and icon for pane `id`.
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

/// Border and header of a floating pane (its interior is drawn by each pane).
/// `marquee`: title marquee if scrolling (records the drawn offset). Returns in how many seconds
/// to redraw to keep scrolling (0: next frame).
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
    // While growing or shrinking in a transition, nothing overflows its frame.
    let clip_before = ctx.frame.intersect_clip([f.x, f.y, f.w, f.h]);
    let radius = (RADIUS_PT * s).round();
    let line = s.round().max(1.0);
    // When focused, use the same border as the active tab.
    let edge = if c.focused { theme.selected_border() } else { theme.border };
    let head = theme.chrome.mix(theme.fg, if theme.dark { 0.03 } else { 0.035 });
    ctx.rounded(L_TERM, f, radius, edge);
    let inner = Rect::new(f.x + line, f.y + line, f.w - 2.0 * line, f.h - 2.0 * line);
    ctx.rounded(L_TERM, inner, (radius - line).max(0.0), head);
    if !g.pill {
        // Content area, with the terminal background and rounded bottom corners.
        let b = g.body;
        ctx.rounded(L_TERM, b, (radius - line).max(0.0), theme.bg);
        ctx.rect(L_TERM, Rect::new(b.x, b.y, b.w, radius.min(b.h)), theme.bg);
        ctx.rect(L_TERM, Rect::new(b.x, b.y, b.w, line), theme.border.mix(head, 0.5));
    }

    // Header: logo (or icon), title, and status on the left; buttons on the right.
    let h = g.header;
    let buttons = g.buttons(s);
    let left = buttons.last().map_or(h.x + h.w, |(_, r)| r.x) - (6.0 * s).round();
    let px = (14.0 * s).round();
    let ix = (h.x + (10.0 * s).round()).round();
    // When there is not enough room for the logo and buttons (appearing or leaving in a
    // transition), header contents fade out instead of overlapping: fully gone before they touch.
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
    // On narrow cards the title fades out, while the buttons stay visible.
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
    // And when the whole card fades, header contents (crisp icons, most prominent) fade out
    // before the frame and return after it.
    if c.alpha < 1.0 {
        ctx.frame.fade_since(head_mark, c.alpha);
    }
    ctx.frame.fade_since(mark, c.alpha);
    ctx.frame.set_clip(clip_before);
    wake
}

/// Target slot preview while rearranging a pane (an empty card with an accent border) and, on
/// top of everything, the ghost label following the pointer.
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

/// Subtle handle in the gap between two floating cards when hovering or dragging to resize them.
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
        // A pill cannot be resized: everything is header except its buttons.
        let p = FloatGeom::around(1, Rect::new(100.0, 100.0, 240.0, 28.0), true, 1.0);
        assert_eq!(p.hit(101.0, 101.0, 1.0), Some(FloatHit::Header));
        assert_eq!(p.hit(98.0, 110.0, 1.0), None);
        // An auto-fitted card does not grab resize on its edges (resizing goes through gaps).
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
        // [1|2|3]: move 1 to the right of 3, swap 1 and 3.
        assert_eq!(ids(&dropped(&row, 1, Drop::Beside(3, Dir::Right)).unwrap()), [2, 3, 1]);
        assert_eq!(ids(&dropped(&row, 1, Drop::Swap(3)).unwrap()), [3, 2, 1]);
        assert!(dropped(&row, 1, Drop::Swap(1)).is_none());
        // 3 below 1: a vertical column holding both.
        let t = dropped(&row, 3, Drop::Beside(1, Dir::Down)).unwrap();
        assert!(
            matches!(&t, Node::Split { horizontal: true, a, .. } if matches!(**a, Node::Split { horizontal: false, .. }))
        );
        // Top edge: a full row, with an equal share for each pane in that row.
        let t = dropped(&row, 2, Drop::Edge(Dir::Up)).unwrap();
        let Node::Split { horizontal: false, ratio, a, .. } = &t else { panic!("{t:?}") };
        assert_eq!((**a).clone().remove(99).map(|n| ids(&n)), Some(vec![2]));
        assert!((ratio - 0.5).abs() < 1e-6);
        let t = dropped(&row, 3, Drop::Edge(Dir::Left)).unwrap();
        assert_eq!(ids(&t), [3, 1, 2]);
        let Node::Split { ratio, .. } = &t else { panic!() };
        assert!((ratio - 1.0 / 3.0).abs() < 1e-6);
        // A pane floating outside the tree enters without removing anything.
        assert_eq!(ids(&dropped(&row, 7, Drop::Edge(Dir::Right)).unwrap()), [1, 2, 3, 7]);
        assert!(dropped(&row, 7, Drop::Swap(2)).is_none());
    }
}
