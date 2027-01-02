//! Tabs and split panes (binary tree).
//!
//! A column that runs out of readable space (when dragging a divider, shrinking the window, or
//! opening another pane beside it) folds into a narrow vertical strip (`Sizes::fold`), and its
//! freed width is distributed among the open columns. Clicking the strip unfolds it again.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.w && py >= self.y && py < self.y + self.h
    }
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// Dimensions used to distribute space, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sizes {
    /// Divider thickness.
    pub gap: f32,
    /// Width of a folded pane (vertical strip).
    pub fold: f32,
    /// Minimum size of an open pane (width, height).
    pub min: (f32, f32),
}

/// Divider between two panes. `index` identifies its split in the tree (in-order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Divider {
    /// Visible line.
    pub rect: Rect,
    /// Bounding rectangle divided by the split (both sides plus the divider line).
    pub area: Rect,
    /// true: side-by-side panes (vertical line).
    pub horizontal: bool,
    pub index: usize,
}

impl Divider {
    /// `index` of a draw-only divider: the ones between strips in a tab with a maximized pane
    /// (`Node::layout_maximized`), which cannot be dragged.
    pub const FIXED: usize = usize::MAX;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// A pane. When folded, it becomes a vertical strip showing the name of what is running.
    Leaf {
        id: usize,
        folded: bool,
    },
    Split {
        horizontal: bool,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

/// A pane floating over the others, within the tab's pane area.
#[derive(Clone, Debug, PartialEq)]
pub struct Float {
    pub id: usize,
    /// Size, in points.
    pub size: (f32, f32),
    /// Distance from the area's `anchor` corner to the pane's matching corner, in points.
    pub offset: (f32, f32),
    /// Corner it is anchored to (right, bottom): the closest corner to where it was dropped, so it
    /// stays put when the window is resized.
    pub anchor: (bool, bool),
    /// Collapsed into a pill: only its header is visible.
    pub pill: bool,
    /// Pinned: follows whichever tab becomes active.
    pub pinned: bool,
}

impl Float {
    /// Bottom-right corner, `margin` points from both edges.
    pub fn new(id: usize, size: (f32, f32), margin: f32) -> Float {
        Float { id, size, offset: (margin, margin), anchor: (true, true), pill: false, pinned: false }
    }

    /// Bounding box in pixels within `area`, using `size` points (its own or the pill's): shrinks
    /// if it does not fit and never overflows `area`.
    pub fn rect(&self, area: Rect, scale: f32, size: (f32, f32)) -> Rect {
        let w = (size.0 * scale).round().min(area.w).max(1.0);
        let h = (size.1 * scale).round().min(area.h).max(1.0);
        let (dx, dy) = (self.offset.0 * scale, self.offset.1 * scale);
        let x = if self.anchor.0 { area.x + area.w - dx - w } else { area.x + dx };
        let y = if self.anchor.1 { area.y + area.h - dy - h } else { area.y + dy };
        Rect::new(x.clamp(area.x, area.x + area.w - w).round(), y.clamp(area.y, area.y + area.h - h).round(), w, h)
    }

    /// Places it at box `r` (pixels) and anchors it to the corner of `area` closest to its center.
    /// `keep_size`: move only (used for the pill, which does not represent the pane's full size).
    pub fn place(&mut self, r: Rect, area: Rect, scale: f32, keep_size: bool) {
        let (cx, cy) = r.center();
        self.anchor = (cx > area.x + area.w / 2.0, cy > area.y + area.h / 2.0);
        if !keep_size {
            self.size = (r.w / scale, r.h / scale);
        }
        let dx = if self.anchor.0 { area.x + area.w - (r.x + r.w) } else { r.x - area.x };
        let dy = if self.anchor.1 { area.y + area.h - (r.y + r.h) } else { r.y - area.y };
        self.offset = (dx.max(0.0) / scale, dy.max(0.0) / scale);
    }
}

/// All panes in a tab: the tiled split tree plus any floating panes on top (bottom to top).
/// For tiled layout it behaves like the tree (`Deref` to `Node`), while `contains`, `panes`,
/// `visit_panes`, and `find_pane` also include floating panes so callers can map any pane to
/// its tab uniformly.
#[derive(Debug, Clone, PartialEq)]
pub struct Root {
    pub tree: Node,
    pub floats: Vec<Float>,
}

impl From<Node> for Root {
    fn from(tree: Node) -> Root {
        Root { tree, floats: Vec::new() }
    }
}

impl std::ops::Deref for Root {
    type Target = Node;
    fn deref(&self) -> &Node {
        &self.tree
    }
}

impl std::ops::DerefMut for Root {
    fn deref_mut(&mut self) -> &mut Node {
        &mut self.tree
    }
}

impl Root {
    pub fn contains(&self, id: usize) -> bool {
        self.tree.contains(id) || self.floats.iter().any(|f| f.id == id)
    }

    /// Tree panes in order, followed by floating panes from bottom to top.
    pub fn panes(&self, out: &mut Vec<usize>) {
        self.tree.panes(out);
        out.extend(self.floats.iter().map(|f| f.id));
    }

    pub fn visit_panes(&self, visit: &mut dyn FnMut(usize)) {
        self.tree.visit_panes(visit);
        for f in &self.floats {
            visit(f.id);
        }
    }

    pub fn find_pane(&self, test: &impl Fn(usize) -> bool) -> Option<usize> {
        self.tree.find_pane(test).or_else(|| self.floats.iter().map(|f| f.id).find(|&id| test(id)))
    }

    pub fn float(&self, id: usize) -> Option<&Float> {
        self.floats.iter().find(|f| f.id == id)
    }

    pub fn float_mut(&mut self, id: usize) -> Option<&mut Float> {
        self.floats.iter_mut().find(|f| f.id == id)
    }

    /// Raises it above other floating panes. Returns false if it is not floating.
    pub fn raise(&mut self, id: usize) -> bool {
        let Some(i) = self.floats.iter().position(|f| f.id == id) else { return false };
        let f = self.floats.remove(i);
        self.floats.push(f);
        true
    }

    /// Removes pane `id`, floating or tiled. If it was the last pane in the tree, the bottom-most
    /// floating pane takes over the tab. Returns `None` if the tab becomes empty.
    pub fn remove(self, id: usize) -> Option<Root> {
        let Root { tree, mut floats } = self;
        if let Some(i) = floats.iter().position(|f| f.id == id) {
            floats.remove(i);
            return Some(Root { tree, floats });
        }
        match tree.remove(id) {
            Some(tree) => Some(Root { tree, floats }),
            None if floats.is_empty() => None,
            None => {
                let first = floats.remove(0);
                Some(Root { tree: Node::leaf(first.id), floats })
            },
        }
    }
}

/// Width of side `a` in a horizontal split of `total` pixels (excluding the divider): folded
/// columns take their exact width and the remaining width is divided by `ratio`.
fn width_a(total: f32, ratio: f32, a: &Node, b: &Node, s: &Sizes) -> f32 {
    let w = match (a.all_folded(), b.all_folded()) {
        (true, false) => a.folded_width(s),
        (false, true) => total - b.folded_width(s),
        _ => {
            let (pa, pb) = (a.folded_width(s), b.folded_width(s));
            pa + ((total - pa - pb).max(0.0) * ratio).round()
        },
    };
    w.clamp(0.0, total.max(0.0))
}

/// Splits `r` into `(side_a, divider, side_b)`.
fn split_rects(r: Rect, horizontal: bool, ratio: f32, a: &Node, b: &Node, s: &Sizes) -> (Rect, Rect, Rect) {
    let gap = s.gap;
    if horizontal {
        let wa = width_a(r.w - gap, ratio, a, b, s);
        (
            Rect::new(r.x, r.y, wa, r.h),
            Rect::new(r.x + wa, r.y, gap, r.h),
            Rect::new(r.x + wa + gap, r.y, r.w - wa - gap, r.h),
        )
    } else {
        let ha = ((r.h - gap) * ratio).round();
        (
            Rect::new(r.x, r.y, r.w, ha),
            Rect::new(r.x, r.y + ha, r.w, gap),
            Rect::new(r.x, r.y + ha + gap, r.w, r.h - ha - gap),
        )
    }
}

/// A split along the path from the root to a pane.
struct Step {
    index: usize,
    area: Rect,
    horizontal: bool,
    /// Whether the pane is on side `b` (right or bottom).
    in_b: bool,
}

/// While dragging a divider, side `n` should measure `want`: if it does not fit, fold its
/// column closest to the divider (`right`: edge facing the divider is on the right); if fully
/// folded and given enough room, unfold it. Snaps past the midpoint between both sizes to avoid
/// jitter.
fn refold_side(n: &mut Node, want: f32, right: bool, s: &Sizes) -> bool {
    let lo = n.min_size(true, s);
    let fold = if want < lo {
        true
    } else if n.all_folded() {
        false
    } else {
        return false;
    };
    let mut m = n.clone();
    if !m.fold_edge(right, fold) {
        return false;
    }
    let mid = (lo + m.min_size(true, s)) / 2.0;
    if (fold && want < mid) || (!fold && want > mid) {
        *n = m;
        return true;
    }
    false
}

impl Node {
    pub fn leaf(id: usize) -> Node {
        Node::Leaf { id, folded: false }
    }

    /// With pane `keep` maximized: it fills `r` and all other panes become folded strips on either
    /// side in tree order (earlier ones on the left), without mutating the tree so restoring brings
    /// everything back. Dividers between strips cannot be dragged (`Divider::FIXED`). Returns false
    /// if `keep` is not found.
    pub fn layout_maximized(
        &self,
        keep: usize,
        r: Rect,
        s: &Sizes,
        panes: &mut Vec<(usize, Rect)>,
        dividers: &mut Vec<Divider>,
    ) -> bool {
        let mut ids = Vec::new();
        self.panes(&mut ids);
        let Some(at) = ids.iter().position(|&id| id == keep) else { return false };
        let strips = (ids.len() - 1) as f32 * (s.fold + s.gap);
        let main = (r.w - strips).max(1.0);
        let mut x = r.x;
        for (i, &id) in ids.iter().enumerate() {
            let w = if i == at { main } else { s.fold };
            panes.push((id, Rect::new(x, r.y, w, r.h)));
            x += w;
            if i + 1 < ids.len() {
                let line = Rect::new(x, r.y, s.gap, r.h);
                dividers.push(Divider { rect: line, area: r, horizontal: true, index: Divider::FIXED });
                x += s.gap;
            }
        }
        true
    }

    /// Computes the rectangle for each pane and divider.
    pub fn layout(&self, r: Rect, s: &Sizes, panes: &mut Vec<(usize, Rect)>, dividers: &mut Vec<Divider>) {
        match self {
            Node::Leaf { id, .. } => panes.push((*id, r)),
            Node::Split { horizontal, ratio, a, b } => {
                let (ra, rd, rb) = split_rects(r, *horizontal, *ratio, a, b, s);
                a.layout(ra, s, panes, dividers);
                dividers.push(Divider { rect: rd, area: r, horizontal: *horizontal, index: dividers.len() });
                b.layout(rb, s, panes, dividers);
            },
        }
    }

    /// Splits pane `target` and places `new` to its right or below it. Space is distributed
    /// equally among all panes in that row (or column), not just the two.
    pub fn split(&mut self, target: usize, new: usize, horizontal: bool) -> bool {
        self.insert(target, Node::leaf(new), horizontal, false)
    }

    /// Inserts `node` (a single pane or an entire tab's tree) beside `target`: to the right or
    /// below, or to the left or above if `before` is true. Equalizes the row like `split`.
    pub fn insert(&mut self, target: usize, node: Node, horizontal: bool, before: bool) -> bool {
        let ok = self.insert_in(target, &mut Some(node), horizontal, before).is_some();
        if ok {
            self.normalize();
        }
        ok
    }

    /// Returns `None` if `target` is absent. `Some(true)` while the path to the new pane only
    /// crosses splits on the same axis: those form its row and get equalized.
    fn insert_in(&mut self, target: usize, node: &mut Option<Node>, horizontal: bool, before: bool) -> Option<bool> {
        match self {
            Node::Leaf { id, folded } if *id == target => {
                let (old, new) = (Node::Leaf { id: target, folded: *folded }, node.take()?);
                let (a, b) = if before { (new, old) } else { (old, new) };
                *self = Node::Split { horizontal, ratio: 0.5, a: Box::new(a), b: Box::new(b) };
                self.equalize_node();
                Some(true)
            },
            Node::Leaf { .. } => None,
            Node::Split { horizontal: h, a, b, .. } => {
                let same_axis = *h == horizontal;
                let in_row = a
                    .insert_in(target, node, horizontal, before)
                    .or_else(|| b.insert_in(target, node, horizontal, before))?
                    && same_axis;
                if in_row {
                    self.equalize_node();
                }
                Some(in_row)
            },
        }
    }

    /// Removes a pane; returns `None` if the tree becomes empty.
    pub fn remove(self, target: usize) -> Option<Node> {
        let mut n = self.remove_in(target)?;
        n.normalize();
        Some(n)
    }

    fn remove_in(self, target: usize) -> Option<Node> {
        match self {
            Node::Leaf { id, folded } => (id != target).then_some(Node::Leaf { id, folded }),
            Node::Split { horizontal, ratio, a, b } => match (a.remove_in(target), b.remove_in(target)) {
                (Some(a), Some(b)) => Some(Node::Split { horizontal, ratio, a: Box::new(a), b: Box::new(b) }),
                (Some(n), None) | (None, Some(n)) => Some(n),
                (None, None) => None,
            },
        }
    }

    pub fn panes(&self, out: &mut Vec<usize>) {
        self.visit_panes(&mut |id| out.push(id));
    }

    /// Replaces pane `old` with `new` in place (preserving its size and folded state).
    pub fn replace(&mut self, old: usize, new: usize) -> bool {
        match self {
            Node::Leaf { id, .. } if *id == old => {
                *id = new;
                true
            },
            Node::Leaf { .. } => false,
            Node::Split { a, b, .. } => a.replace(old, new) || b.replace(old, new),
        }
    }

    pub fn visit_panes(&self, visit: &mut dyn FnMut(usize)) {
        match self {
            Node::Leaf { id, .. } => visit(*id),
            Node::Split { a, b, .. } => {
                a.visit_panes(visit);
                b.visit_panes(visit);
            },
        }
    }

    pub fn find_pane(&self, test: &impl Fn(usize) -> bool) -> Option<usize> {
        match self {
            Node::Leaf { id, .. } => test(*id).then_some(*id),
            Node::Split { a, b, .. } => a.find_pane(test).or_else(|| b.find_pane(test)),
        }
    }

    pub fn contains(&self, id: usize) -> bool {
        self.find_pane(&|p| p == id).is_some()
    }

    /// Whether the pane is folded into a vertical strip.
    pub fn is_folded(&self, target: usize) -> bool {
        match self {
            Node::Leaf { id, folded } => *id == target && *folded,
            Node::Split { a, b, .. } => a.is_folded(target) || b.is_folded(target),
        }
    }

    /// All columns in this subtree are folded: takes only its fixed width and no flex space.
    fn all_folded(&self) -> bool {
        match self {
            Node::Leaf { folded, .. } => *folded,
            Node::Split { a, b, .. } => a.all_folded() && b.all_folded(),
        }
    }

    /// Total width occupied by its folded columns, including the dividers between them.
    fn folded_width(&self, s: &Sizes) -> f32 {
        match self {
            Node::Leaf { folded, .. } => {
                if *folded {
                    s.fold
                } else {
                    0.0
                }
            },
            Node::Split { horizontal: true, a, b, .. } => {
                let gap = if a.all_folded() || b.all_folded() { s.gap } else { 0.0 };
                a.folded_width(s) + gap + b.folded_width(s)
            },
            Node::Split { a, b, .. } => a.folded_width(s).max(b.folded_width(s)),
        }
    }

    /// Valid layout invariant: at least one column remains open to absorb remaining width, and every
    /// vertically split column is either completely folded or completely unfolded.
    fn valid(&self) -> bool {
        !self.all_folded() && self.consistent()
    }

    fn consistent(&self) -> bool {
        match self {
            Node::Leaf { .. } => true,
            Node::Split { horizontal, a, b, .. } => {
                (*horizontal || a.all_folded() == b.all_folded()) && a.consistent() && b.consistent()
            },
        }
    }

    /// Unfolds whatever is needed to restore tree validity (after removing or moving panes).
    fn normalize(&mut self) {
        self.fix_columns();
        if self.all_folded() {
            self.set_all_folded(false);
            self.equalize();
        }
    }

    fn fix_columns(&mut self) {
        if let Node::Split { horizontal, a, b, .. } = self {
            a.fix_columns();
            b.fix_columns();
            if !*horizontal && a.all_folded() != b.all_folded() {
                let shut = if a.all_folded() { a } else { b };
                shut.set_all_folded(false);
                shut.equalize();
            }
        }
    }

    fn set_all_folded(&mut self, folded: bool) {
        match self {
            Node::Leaf { folded: f, .. } => *f = folded,
            Node::Split { a, b, .. } => {
                a.set_all_folded(folded);
                b.set_all_folded(folded);
            },
        }
    }

    fn set_folded(&mut self, target: usize, folded: bool) -> bool {
        match self {
            Node::Leaf { id, folded: f } if *id == target && *f != folded => {
                *f = folded;
                true
            },
            Node::Leaf { .. } => false,
            Node::Split { a, b, .. } => a.set_folded(target, folded) || b.set_folded(target, folded),
        }
    }

    /// Folds (or unfolds) the column closest to an edge that is not already in that state: the
    /// right edge if `right` is true. In a vertically split column, applies to every row.
    fn fold_edge(&mut self, right: bool, fold: bool) -> bool {
        match self {
            Node::Leaf { folded, .. } => {
                let changed = *folded != fold;
                *folded = fold;
                changed
            },
            Node::Split { horizontal: true, a, b, .. } => {
                let (near, far) = if right { (b, a) } else { (a, b) };
                near.fold_edge(right, fold) || far.fold_edge(right, fold)
            },
            Node::Split { a, b, .. } => {
                let x = a.fold_edge(right, fold);
                let y = b.fold_edge(right, fold);
                x || y
            },
        }
    }

    /// Unfolds pane `target` and equalizes its row of columns.
    pub fn unfold(&mut self, target: usize) -> bool {
        let mut before = Vec::new();
        self.folded_sides(&mut before);
        if !self.set_folded(target, false) {
            return false;
        }
        self.normalize();
        let mut after = Vec::new();
        self.folded_sides(&mut after);
        // Splits that had one side fully folded did not share space; equalize them now.
        for (i, _) in before.iter().zip(&after).enumerate().filter(|(_, (x, y))| x != y) {
            self.equalize_split(i);
        }
        self.equalize_row(target);
        true
    }

    /// Folds columns that no longer have readable width (window shrank, another pane opened beside
    /// them…), from narrowest to widest and rightmost first on ties, until all open panes fit.
    /// Only folds `keep` (the focused or newly opened pane) as a last resort. Returns whether any
    /// column was folded.
    pub fn fit(&mut self, r: Rect, s: &Sizes, keep: usize) -> bool {
        let mut changed = false;
        for _ in 0..64 {
            let mut panes = Vec::new();
            self.layout(r, s, &mut panes, &mut Vec::new());
            let mut narrow: Vec<(usize, Rect)> =
                panes.into_iter().filter(|(id, p)| p.w < s.min.0 - 0.5 && !self.is_folded(*id)).collect();
            crate::sort::by(&mut narrow, |a, b| a.1.w.total_cmp(&b.1.w).then(b.1.x.total_cmp(&a.1.x)));
            let next = [false, true].into_iter().find_map(|fold_keep| {
                narrow.iter().find_map(|(id, _)| {
                    let mut t = self.clone();
                    (t.fold_column(*id) && t.valid() && (fold_keep || !t.is_folded(keep))).then_some(t)
                })
            });
            let Some(t) = next else { break };
            *self = t;
            changed = true;
        }
        changed
    }

    /// Folds the pane and, if it is in a vertically split column, the entire column (all its panes
    /// share the same width).
    fn fold_column(&mut self, target: usize) -> bool {
        match self {
            Node::Leaf { id, folded } if *id == target => {
                *folded = true;
                true
            },
            Node::Leaf { .. } => false,
            Node::Split { horizontal, a, b, .. } => {
                let horizontal = *horizontal;
                let found = a.fold_column(target) || b.fold_column(target);
                if found && !horizontal && a.all_folded() != b.all_folded() {
                    self.set_all_folded(true);
                }
                found
            },
        }
    }

    /// Closest open pane to `from` (center-to-center): receives focus when `from` is folded.
    pub fn nearest_open(&self, r: Rect, s: &Sizes, from: usize) -> Option<usize> {
        let mut panes = Vec::new();
        self.layout(r, s, &mut panes, &mut Vec::new());
        let (fx, fy) = panes.iter().find(|(id, _)| *id == from)?.1.center();
        panes
            .iter()
            .filter(|(id, _)| *id != from && !self.is_folded(*id))
            .min_by(|(_, a), (_, b)| {
                let d = |r: &Rect| {
                    let (x, y) = r.center();
                    (x - fx).powi(2) + (y - fy).powi(2)
                };
                d(a).total_cmp(&d(b))
            })
            .map(|(id, _)| *id)
    }

    /// Records whether each side of every split (in-order) is completely folded.
    fn folded_sides(&self, out: &mut Vec<(bool, bool)>) {
        if let Node::Split { a, b, .. } = self {
            a.folded_sides(out);
            out.push((a.all_folded(), b.all_folded()));
            b.folded_sides(out);
        }
    }

    /// Equalizes contiguous horizontal splits above the pane (its row of columns).
    fn equalize_row(&mut self, target: usize) -> Option<bool> {
        match self {
            Node::Leaf { id, .. } => (*id == target).then_some(true),
            Node::Split { horizontal, a, b, .. } => {
                let horizontal = *horizontal;
                let in_row = a.equalize_row(target).or_else(|| b.equalize_row(target))? && horizontal;
                if in_row {
                    self.equalize_node();
                }
                Some(in_row)
            },
        }
    }

    fn splits(&self) -> usize {
        match self {
            Node::Leaf { .. } => 0,
            Node::Split { a, b, .. } => a.splits() + 1 + b.splits(),
        }
    }

    /// The `idx`-th split (same in-order indexing as `Divider::index`).
    fn split_mut(&mut self, idx: usize) -> Option<&mut Node> {
        let na = match self {
            Node::Leaf { .. } => return None,
            Node::Split { a, .. } => a.splits(),
        };
        if idx == na {
            return Some(self);
        }
        let Node::Split { a, b, .. } = self else { return None };
        if idx < na {
            a.split_mut(idx)
        } else {
            b.split_mut(idx - na - 1)
        }
    }

    /// Minimum size of the subtree along an axis without shrinking any open pane below its minimum.
    /// A folded pane has width `fold`.
    fn min_size(&self, horizontal: bool, s: &Sizes) -> f32 {
        match self {
            Node::Leaf { folded, .. } => match (horizontal, *folded) {
                (true, true) => s.fold,
                (true, false) => s.min.0,
                (false, _) => s.min.1,
            },
            Node::Split { horizontal: h, a, b, .. } if *h == horizontal => {
                a.min_size(horizontal, s) + s.gap + b.min_size(horizontal, s)
            },
            Node::Split { a, b, .. } => a.min_size(horizontal, s).max(b.min_size(horizontal, s)),
        }
    }

    /// Number of open panes lined up along an axis.
    fn weight(&self, horizontal: bool) -> f32 {
        match self {
            Node::Leaf { folded, .. } => {
                if horizontal && *folded {
                    0.0
                } else {
                    1.0
                }
            },
            Node::Split { horizontal: h, a, b, .. } if *h == horizontal => a.weight(horizontal) + b.weight(horizontal),
            Node::Split { a, b, .. } => a.weight(horizontal).max(b.weight(horizontal)),
        }
    }

    /// Size of side `a` of this split node within `area`.
    fn size_a(&self, area: Rect, s: &Sizes) -> f32 {
        match self {
            Node::Split { horizontal: true, ratio, a, b } => width_a(area.w - s.gap, *ratio, a, b, s),
            Node::Split { ratio, .. } => ((area.h - s.gap) * ratio).round(),
            Node::Leaf { .. } => 0.0,
        }
    }

    /// Snapshot of subtree pane layouts, used to check whether a drag changed anything.
    fn snapshot(&self, r: Rect, s: &Sizes) -> Vec<(usize, Rect, bool)> {
        let mut rects = Vec::new();
        self.layout(r, s, &mut rects, &mut Vec::new());
        rects.into_iter().map(|(id, r)| (id, r, self.is_folded(id))).collect()
    }

    /// Moves divider `idx` so side `a` measures `size` pixels without crushing any pane: columns
    /// running out of space fold, and folded columns dragged open unfold. `area` is the split's
    /// bounding box. Returns true if anything changed.
    pub fn drag(&mut self, idx: usize, area: Rect, s: &Sizes, size: f32) -> bool {
        let Some(before) = self.split_mut(idx).map(|n| n.snapshot(area, s)) else { return false };
        let mut t = self.clone();
        if !t.place(idx, area, s, size) {
            return false;
        }
        let Some(after) = t.split_mut(idx).map(|n| n.snapshot(area, s)) else { return false };
        if after == before {
            return false;
        }
        *self = t;
        true
    }

    fn place(&mut self, idx: usize, area: Rect, s: &Sizes, size: f32) -> bool {
        let Some(Node::Split { horizontal, .. }) = self.split_mut(idx) else { return false };
        let horizontal = *horizontal;
        let total = if horizontal { area.w } else { area.h } - s.gap;
        if total <= 0.0 {
            return false;
        }
        if horizontal {
            self.refold(idx, total, size, s);
        }
        let Some(Node::Split { ratio, a, b, .. }) = self.split_mut(idx) else { return false };
        let lo = a.min_size(horizontal, s);
        let hi = total - b.min_size(horizontal, s);
        if lo > hi {
            return false;
        }
        let size = size.round().clamp(lo, hi);
        if !horizontal {
            *ratio = size / total;
        } else if !a.all_folded() && !b.all_folded() {
            // `ratio` distributes only the unfolded flex space.
            let (pa, pb) = (a.folded_width(s), b.folded_width(s));
            let flex = total - pa - pb;
            if flex > 0.0 {
                *ratio = ((size - pa) / flex).clamp(0.0, 1.0);
            }
        }
        true
    }

    /// Folds and unfolds columns on both sides of divider `idx` until side `a` can reach `size`
    /// (or as close as possible).
    fn refold(&mut self, idx: usize, total: f32, size: f32, s: &Sizes) {
        for _ in 0..32 {
            let changed = [true, false].into_iter().any(|side_a| {
                let mut next = self.clone();
                let Some(Node::Split { a, b, .. }) = next.split_mut(idx) else { return false };
                let ok = if side_a { refold_side(a, size, true, s) } else { refold_side(b, total - size, false, s) };
                if ok && next.valid() {
                    *self = next;
                    return true;
                }
                false
            });
            if !changed {
                return;
            }
        }
    }

    /// Path from the root to pane `target`, ordered from deepest split to highest.
    fn path(&self, target: usize, r: Rect, s: &Sizes, offset: usize, out: &mut Vec<Step>) -> bool {
        match self {
            Node::Leaf { id, .. } => *id == target,
            Node::Split { horizontal, ratio, a, b } => {
                let index = offset + a.splits();
                let (ra, _, rb) = split_rects(r, *horizontal, *ratio, a, b, s);
                let in_b = if a.path(target, ra, s, offset, out) {
                    false
                } else if b.path(target, rb, s, index + 1, out) {
                    true
                } else {
                    return false;
                };
                out.push(Step { index, area: r, horizontal: *horizontal, in_b });
                true
            },
        }
    }

    /// Moves the nearest edge of pane `target` by `step` pixels in direction `dir`:
    /// the edge on that side if present, otherwise the opposite edge.
    pub fn resize_pane(&mut self, r: Rect, s: &Sizes, target: usize, dir: Dir, step: f32) -> bool {
        let mut path = Vec::new();
        if !self.path(target, r, s, 0, &mut path) {
            return false;
        }
        let horizontal = matches!(dir, Dir::Left | Dir::Right);
        let forward = matches!(dir, Dir::Right | Dir::Down);
        let axis = || path.iter().filter(|s| s.horizontal == horizontal);
        // Forward moves the right/bottom edge (pane on side a); backward moves the left/top edge.
        let Some(st) = axis().find(|s| s.in_b != forward).or_else(|| axis().find(|s| s.in_b == forward)) else {
            return false;
        };
        let (index, area) = (st.index, st.area);
        let Some(current) = self.split_mut(index).map(|n| n.size_a(area, s)) else { return false };
        let delta = if forward { step } else { -step };
        self.drag(index, area, s, current + delta)
    }

    /// Distributes space so all open panes have equal size.
    pub fn equalize(&mut self) {
        if let Node::Split { a, b, .. } = self {
            a.equalize();
            b.equalize();
        }
        self.equalize_node();
    }

    /// Equalizes only split `idx` (double-click on its divider).
    pub fn equalize_split(&mut self, idx: usize) -> bool {
        self.split_mut(idx).is_some_and(|n| n.equalize_node())
    }

    fn equalize_node(&mut self) -> bool {
        let Node::Split { horizontal, ratio, a, b } = self else { return false };
        let wa = a.weight(*horizontal);
        let wb = b.weight(*horizontal);
        let new = if wa + wb > 0.0 { wa / (wa + wb) } else { 0.5 };
        let changed = (new - *ratio).abs() > f32::EPSILON;
        *ratio = new;
        changed
    }
}

/// Finds the neighboring pane in a given direction.
pub fn neighbor(rects: &[(usize, Rect)], from: usize, dir: Dir) -> Option<usize> {
    let f = rects.iter().find(|(id, _)| *id == from)?.1;
    let (fx, fy) = f.center();
    rects
        .iter()
        .filter(|(id, _)| *id != from)
        .filter(|(_, r)| match dir {
            Dir::Left => r.x + r.w <= f.x + 1.0 && r.y < f.y + f.h && r.y + r.h > f.y,
            Dir::Right => r.x >= f.x + f.w - 1.0 && r.y < f.y + f.h && r.y + r.h > f.y,
            Dir::Up => r.y + r.h <= f.y + 1.0 && r.x < f.x + f.w && r.x + r.w > f.x,
            Dir::Down => r.y >= f.y + f.h - 1.0 && r.x < f.x + f.w && r.x + r.w > f.x,
        })
        .min_by(|(_, a), (_, b)| {
            let d = |r: &Rect| {
                let (x, y) = r.center();
                (x - fx).powi(2) + (y - fy).powi(2)
            };
            d(a).total_cmp(&d(b))
        })
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: Sizes = Sizes { gap: 1.0, fold: 8.0, min: (20.0, 10.0) };
    /// No folding possible: zero minimums.
    const S0: Sizes = Sizes { gap: 1.0, fold: 0.0, min: (0.0, 0.0) };

    #[test]
    fn split_and_remove() {
        let mut n = Node::leaf(1);
        assert!(n.split(1, 2, true));
        assert!(n.split(2, 3, false));
        let mut rects = Vec::new();
        let mut divs = Vec::new();
        n.layout(Rect::new(0.0, 0.0, 101.0, 101.0), &S, &mut rects, &mut divs);
        assert_eq!(rects.len(), 3);
        assert_eq!(divs.len(), 2);
        assert_eq!(neighbor(&rects, 1, Dir::Right), Some(2));
        assert_eq!(neighbor(&rects, 2, Dir::Down), Some(3));
        assert_eq!(neighbor(&rects, 3, Dir::Up), Some(2));
        let n = n.remove(2).unwrap();
        let mut ids = Vec::new();
        n.panes(&mut ids);
        assert_eq!(ids, vec![1, 3]);
        let n = n.remove(1).unwrap().remove(3);
        assert!(n.is_none());
    }

    fn sizes(n: &Node, r: Rect) -> Vec<(usize, Rect)> {
        let mut rects = Vec::new();
        n.layout(r, &S, &mut rects, &mut Vec::new());
        rects
    }

    fn widths(n: &Node, r: Rect) -> Vec<f32> {
        sizes(n, r).iter().map(|(_, r)| r.w).collect()
    }

    fn folded(n: &Node) -> Vec<usize> {
        let mut ids = Vec::new();
        n.panes(&mut ids);
        ids.into_iter().filter(|id| n.is_folded(*id)).collect()
    }

    #[test]
    fn drag_and_resize() {
        // [1 | [2 / 3]]
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        let r = Rect::new(0.0, 0.0, 201.0, 101.0);
        let mut divs = Vec::new();
        n.layout(r, &S, &mut Vec::new(), &mut divs);
        assert_eq!(divs.iter().map(|d| (d.index, d.horizontal)).collect::<Vec<_>>(), vec![(0, true), (1, false)]);

        // Drag the vertical divider to 60 px.
        assert!(n.drag(0, divs[0].area, &S, 60.0));
        assert_eq!(sizes(&n, r)[0].1.w, 60.0);
        // Refuses to crush the right side below minimum (without crossing the fold threshold).
        n.drag(0, divs[0].area, &S, 184.0);
        assert_eq!(sizes(&n, r)[1].1.w, 20.0);
        assert!(folded(&n).is_empty());

        // Keyboard: pane 1 grows rightward, and pane 2 (no right neighbor) moves its left edge.
        n.drag(0, divs[0].area, &S, 100.0);
        assert!(n.resize_pane(r, &S, 1, Dir::Right, 10.0));
        assert_eq!(sizes(&n, r)[0].1.w, 110.0);
        assert!(n.resize_pane(r, &S, 2, Dir::Right, 10.0));
        assert_eq!(sizes(&n, r)[0].1.w, 120.0);
        assert!(n.resize_pane(r, &S, 3, Dir::Up, 10.0));
        assert_eq!(sizes(&n, r)[1].1.h, 40.0);
        // With no vertical split above pane 1, there is nothing to move.
        assert!(!n.resize_pane(r, &S, 1, Dir::Down, 10.0));
    }

    #[test]
    fn split_shares_row() {
        let r = Rect::new(0.0, 0.0, 302.0, 100.0);
        // [1 | 2] and split 2: three equal columns, not 50 / 25 / 25.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, true);
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));

        // [1 | [2 / 3]]: splitting 1 counts the 2/3 column as one column.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.split(1, 4, true);
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));

        // A split on the other axis breaks the row: [1 | [2 / 3]] and split 3 horizontally;
        // pane 1 keeps its width while 3 and 4 share the right half.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.drag(0, r, &S0, 200.0);
        n.split(3, 4, true);
        let rects = sizes(&n, r);
        assert_eq!(rects[0].1.w, 200.0);
        assert!((rects[2].1.w - rects[3].1.w).abs() <= 1.0, "{rects:?}");
    }

    #[test]
    fn insert_tab_as_column() {
        let r = Rect::new(0.0, 0.0, 302.0, 100.0);
        let ids = |n: &Node| sizes(n, r).iter().map(|(id, _)| *id).collect::<Vec<_>>();
        // A tab [3 | 4] to the left of pane 2 in [1 | 2]: four equal columns.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        let mut tab = Node::leaf(3);
        tab.split(3, 4, true);
        assert!(n.insert(2, tab, true, true));
        assert_eq!(ids(&n), vec![1, 3, 4, 2]);
        let widths = widths(&n, Rect::new(0.0, 0.0, 403.0, 100.0));
        assert!(widths.iter().all(|w| (w - 100.0).abs() <= 1.0), "{widths:?}");
        // Above a pane: new row, the rest keep their columns.
        assert!(n.insert(1, Node::leaf(5), false, true));
        assert_eq!(ids(&n), vec![5, 1, 3, 4, 2]);
        assert!(!n.insert(9, Node::leaf(6), true, false));
    }

    #[test]
    fn equalize() {
        // [1 | [2 | 3]] → three equal columns.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, true);
        n.equalize();
        let rects = sizes(&n, Rect::new(0.0, 0.0, 302.0, 100.0));
        assert!(rects.iter().all(|(_, r)| (r.w - 100.0).abs() <= 1.0), "{rects:?}");
    }

    #[test]
    fn fold_by_dragging() {
        // [1 | 2]: shrinking 2 below minimum clamps at 20 px; past the midpoint between 20 and 8
        // it folds into an 8 px strip and pane 1 takes the rest.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 200.0 - 16.0);
        assert_eq!(widths(&n, r), vec![180.0, 20.0]);
        assert!(folded(&n).is_empty());
        n.drag(0, r, &S, 200.0 - 13.0);
        assert_eq!(folded(&n), vec![2]);
        assert_eq!(widths(&n, r), vec![192.0, 8.0]);
        // Dragging back unfolds it to at least the readable width.
        assert!(n.drag(0, r, &S, 200.0 - 15.0));
        assert!(folded(&n).is_empty());
        assert_eq!(widths(&n, r), vec![180.0, 20.0]);
        // With a wider window, the folded strip keeps the same width.
        n.drag(0, r, &S, 199.0);
        assert_eq!(widths(&n, Rect::new(0.0, 0.0, 401.0, 100.0)), vec![392.0, 8.0]);
        // Never leaves all panes folded: dragging to the opposite edge unfolds 2 and folds 1.
        n.drag(0, r, &S, 0.0);
        assert_eq!(folded(&n), vec![1]);
        assert_eq!(widths(&n, r), vec![8.0, 192.0]);
    }

    #[test]
    fn fold_nearest_column_and_unfold_row() {
        // [1 | [2 | 3]]: pushing the left divider folds 2 first (nearest) and then 3;
        // pane 1 takes the rest.
        let r = Rect::new(0.0, 0.0, 302.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, true);
        n.drag(0, r, &S, 301.0 - 21.0 - 13.0);
        assert_eq!(folded(&n), vec![2]);
        let w = widths(&n, r);
        assert_eq!(w[1], 8.0);
        assert_eq!(w[0] + w[1] + w[2] + 2.0, 302.0);
        n.drag(0, r, &S, 300.0);
        assert_eq!(folded(&n), vec![2, 3]);
        assert_eq!(widths(&n, r), vec![284.0, 8.0, 8.0]);

        // Clicking to unfold 2 distributes the row among the open columns.
        assert!(n.unfold(2));
        assert_eq!(folded(&n), vec![3]);
        let w = widths(&n, r);
        assert!((w[0] - w[1]).abs() <= 1.0 && w[2] == 8.0, "{w:?}");
        assert!(n.unfold(3));
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));
        assert!(!n.unfold(3));
    }

    #[test]
    fn fold_stacked_column() {
        // [1 | [2 / 3]]: the right column folds as a whole, including both panes.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.drag(0, r, &S, 195.0);
        assert_eq!(folded(&n), vec![2, 3]);
        let rects = sizes(&n, r);
        assert_eq!((rects[1].1.w, rects[2].1.w), (8.0, 8.0));
        // Unfolding one unfolds the entire column.
        n.unfold(3);
        assert!(folded(&n).is_empty());
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));
    }

    #[test]
    fn fit_folds_when_the_window_shrinks() {
        // [1 | [2 / 3]], column 2/3 at one third: shrinking the window drops it below minimum and
        // folds the whole column; pane 1 takes the rest.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.drag(0, Rect::new(0.0, 0.0, 301.0, 100.0), &S, 200.0);
        let wide = Rect::new(0.0, 0.0, 301.0, 100.0);
        assert!(!n.fit(wide, &S, 1));
        let r = Rect::new(0.0, 0.0, 35.0, 100.0);
        assert!(n.fit(r, &S, 1));
        assert_eq!(folded(&n), vec![2, 3]);
        assert_eq!(widths(&n, r), vec![26.0, 8.0, 8.0]);
        // Even if focus is in that column: it is the only one without room.
        let mut m = Node::leaf(1);
        m.split(1, 2, true);
        m.split(2, 3, false);
        m.drag(0, wide, &S, 200.0);
        assert!(m.fit(r, &S, 3));
        assert_eq!(folded(&m), vec![2, 3]);
        assert_eq!(m.nearest_open(r, &S, 3), Some(1));

        // When unfolding it with a click, if both do not fit, the other folds.
        assert!(n.unfold(2));
        assert!(n.fit(r, &S, 2));
        assert_eq!(folded(&n), vec![1]);
        assert_eq!(widths(&n, r), vec![8.0, 26.0, 26.0]);
        // Never folds everything, even if not a single pane fits.
        let tiny = Rect::new(0.0, 0.0, 15.0, 100.0);
        n.fit(tiny, &S, 2);
        assert_eq!(folded(&n), vec![1]);
    }

    #[test]
    fn maximized_keeps_the_others_as_strips_in_order() {
        let s = S;
        let r = Rect::new(0.0, 0.0, 1000.0, 600.0);
        // 1 | (2 / 3) | 4: maximizing 3 puts 1 and 2 on its left and 4 on its right.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.split(2, 4, true);
        let before = n.clone();
        let (mut panes, mut divs) = (Vec::new(), Vec::new());
        assert!(n.layout_maximized(3, r, &s, &mut panes, &mut divs));
        let ids: Vec<usize> = panes.iter().map(|p| p.0).collect();
        let mut order = Vec::new();
        n.panes(&mut order);
        assert_eq!(ids, order);
        let main = panes.iter().find(|p| p.0 == 3).unwrap().1;
        assert_eq!(main.w, 1000.0 - 3.0 * (s.fold + s.gap));
        assert_eq!(main.h, 600.0);
        for (id, rect) in &panes {
            if *id != 3 {
                assert_eq!(rect.w, s.fold);
            }
        }
        let end = panes.last().unwrap().1;
        assert_eq!(end.x + end.w, 1000.0);
        assert_eq!(divs.len(), 3);
        assert!(divs.iter().all(|d| d.index == Divider::FIXED));
        // The tree is unchanged.
        assert_eq!(format!("{n:?}"), format!("{before:?}"));
        assert!(!n.layout_maximized(9, r, &s, &mut Vec::new(), &mut Vec::new()));
    }

    #[test]
    fn floats_stay_in_their_corner_and_count_as_panes() {
        let area = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let mut f = Float::new(9, (200.0, 100.0), 10.0);
        // Bottom-right, 10 points from edges (scale 2: 20 px).
        assert_eq!(f.rect(area, 2.0, f.size), Rect::new(580.0, 380.0, 400.0, 200.0));
        // Dropped top-left: anchors to that corner and keeps its offset.
        f.place(Rect::new(30.0, 40.0, 300.0, 200.0), area, 2.0, false);
        assert_eq!(f.anchor, (false, false));
        let small = Rect::new(0.0, 0.0, 500.0, 300.0);
        assert_eq!(f.rect(small, 2.0, f.size), Rect::new(30.0, 40.0, 300.0, 200.0));
        // Larger than the area: shrinks to fit without overflowing.
        let tiny = Rect::new(0.0, 0.0, 200.0, 100.0);
        assert_eq!(f.rect(tiny, 2.0, f.size), Rect::new(0.0, 0.0, 200.0, 100.0));

        let mut root = Root::from(Node::leaf(1));
        root.floats.push(f);
        root.floats.push(Float::new(10, (10.0, 10.0), 0.0));
        assert!(root.contains(9) && !root.tree.contains(9));
        let mut ids = Vec::new();
        root.panes(&mut ids);
        assert_eq!(ids, vec![1, 9, 10]);
        assert!(root.raise(9));
        assert_eq!(root.floats.last().unwrap().id, 9);
        // Removing the last tree pane promotes the bottom-most float into the tree.
        let root = root.remove(1).unwrap();
        assert!(root.tree.contains(10));
        assert_eq!(root.floats.len(), 1);
        assert!(root.remove(9).unwrap().remove(10).is_none());
    }

    #[test]
    fn removing_keeps_an_open_column() {
        // [1 | 2] with 2 folded: closing 1 unfolds 2.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 199.0);
        assert_eq!(folded(&n), vec![2]);
        let n = n.remove(1).unwrap();
        assert!(folded(&n).is_empty());
        // An open pane cannot sit below a folded one: the column unfolds.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 199.0);
        assert!(n.insert(2, Node::leaf(3), false, false));
        assert!(folded(&n).is_empty());
    }
}
