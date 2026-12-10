//! Pestañas y paneles divididos (árbol binario).
//!
//! Una columna que se queda sin sitio para leer nada (al arrastrar un divisor, encoger la ventana
//! o abrir otra al lado) se pliega: pasa a ser una pestaña vertical estrecha (`Sizes::fold`) y el
//! ancho que deja lo reparten las columnas abiertas. Un clic en la pestaña la vuelve a abrir.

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

/// Medidas con las que se reparte el espacio, en píxeles.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sizes {
    /// Grosor de los divisores.
    pub gap: f32,
    /// Ancho de un panel plegado (la pestaña vertical).
    pub fold: f32,
    /// Lo mínimo que mide un panel abierto (ancho, alto).
    pub min: (f32, f32),
}

/// Divisor entre dos paneles. `index` identifica su split dentro del árbol (orden in-order).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Divider {
    /// Línea visible.
    pub rect: Rect,
    /// Rectángulo que reparte el split (los dos lados más la línea).
    pub area: Rect,
    /// true: paneles lado a lado (línea vertical).
    pub horizontal: bool,
    pub index: usize,
}

impl Divider {
    /// `index` de un divisor que solo se dibuja: el de entre las tiras de una pestaña con un
    /// panel ampliado (`Node::layout_maximized`), que no se arrastra.
    pub const FIXED: usize = usize::MAX;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    /// Un panel. Plegado, es una pestaña vertical con el nombre de lo que ejecuta.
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

/// Un panel que flota sobre los demás, dentro de la zona de los paneles de la pestaña.
#[derive(Clone, Debug, PartialEq)]
pub struct Float {
    pub id: usize,
    /// Tamaño, en puntos.
    pub size: (f32, f32),
    /// De la esquina `anchor` de la zona a la misma esquina del panel, en puntos.
    pub offset: (f32, f32),
    /// Esquina a la que va pegado (derecha, abajo): la más cercana a donde se soltó, así sigue
    /// en su sitio al cambiar el tamaño de la ventana.
    pub anchor: (bool, bool),
    /// Plegado en una píldora: solo se ve su cabecera.
    pub pill: bool,
    /// Fijado: se va con la pestaña que se activa.
    pub pinned: bool,
}

impl Float {
    /// Abajo a la derecha, a `margin` puntos de las dos esquinas.
    pub fn new(id: usize, size: (f32, f32), margin: f32) -> Float {
        Float { id, size, offset: (margin, margin), anchor: (true, true), pill: false, pinned: false }
    }

    /// Su caja en píxeles dentro de `area`, con `size` puntos (el suyo o el de la píldora): si no
    /// cabe se encoge y nunca se sale.
    pub fn rect(&self, area: Rect, scale: f32, size: (f32, f32)) -> Rect {
        let w = (size.0 * scale).round().min(area.w).max(1.0);
        let h = (size.1 * scale).round().min(area.h).max(1.0);
        let (dx, dy) = (self.offset.0 * scale, self.offset.1 * scale);
        let x = if self.anchor.0 { area.x + area.w - dx - w } else { area.x + dx };
        let y = if self.anchor.1 { area.y + area.h - dy - h } else { area.y + dy };
        Rect::new(x.clamp(area.x, area.x + area.w - w).round(), y.clamp(area.y, area.y + area.h - h).round(), w, h)
    }

    /// Lo deja en la caja `r` (píxeles) y lo pega a la esquina de `area` más cercana a su centro.
    /// `keep_size`: solo se mueve (la píldora, que no tiene el tamaño del panel).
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

/// Los paneles de una pestaña: el árbol de los que se reparten el sitio y los que flotan encima
/// (de abajo arriba). Para repartir el sitio se usa como el árbol (`Deref` a `Node`), pero
/// `contains`, `panes`, `visit_panes` y `find_pane` cuentan también los que flotan: así el
/// resto del código sabe de qué pestaña es cada panel sin distinguirlos.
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

    /// Los del árbol en orden y luego los que flotan, de abajo arriba.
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

    /// Lo pone encima de los demás que flotan. false si no flota.
    pub fn raise(&mut self, id: usize) -> bool {
        let Some(i) = self.floats.iter().position(|f| f.id == id) else { return false };
        let f = self.floats.remove(i);
        self.floats.push(f);
        true
    }

    /// Quita el panel `id`, flote o no. Si era el último del árbol, el que flota más abajo pasa a
    /// ocupar la pestaña. None si la pestaña se queda vacía.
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

/// Lo que mide el lado a de un split horizontal de `total` píxeles (sin el divisor): las
/// columnas plegadas, lo justo, y el resto del ancho se reparte según `ratio`.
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

/// Parte `r` en (lado a, divisor, lado b).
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

/// Un split en el camino de la raíz a un panel.
struct Step {
    index: usize,
    area: Rect,
    horizontal: bool,
    /// El panel está en el lado b (derecha o abajo).
    in_b: bool,
}

/// Al arrastrar un divisor, el lado `n` debería medir `want`: si no cabe, pliega su columna más
/// cercana al divisor (`right`: está a su derecha); si está todo plegado y le sobra, la despliega.
/// Salta cuando `want` pasa del punto medio entre los dos tamaños, así no tiembla.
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

    /// Con el panel `keep` ampliado: llena `r` y los demás quedan en tiras plegadas a sus lados,
    /// en el orden del árbol (los que van antes, a la izquierda), sin tocar el árbol: al
    /// restaurarlo todo vuelve a estar como estaba. Los divisores entre las piezas no se
    /// arrastran (`Divider::FIXED`). false si `keep` no está.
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

    /// Calcula el rectángulo de cada panel y de los divisores.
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

    /// Divide el panel `target` y coloca `new` a la derecha o debajo. El espacio se reparte
    /// a partes iguales entre todos los paneles de esa fila (o columna), no solo entre los dos.
    pub fn split(&mut self, target: usize, new: usize, horizontal: bool) -> bool {
        self.insert(target, Node::leaf(new), horizontal, false)
    }

    /// Pone `node` (un panel o los de toda una pestaña) junto al panel `target`: a la derecha o
    /// debajo, o a la izquierda o encima si `before`. Reparte la fila como `split`.
    pub fn insert(&mut self, target: usize, node: Node, horizontal: bool, before: bool) -> bool {
        let ok = self.insert_in(target, &mut Some(node), horizontal, before).is_some();
        if ok {
            self.normalize();
        }
        ok
    }

    /// None si no está `target`. Some(true) mientras el camino hasta el panel nuevo solo cruce
    /// splits del mismo eje: esos son los que forman su fila y se igualan.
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

    /// Quita un panel; devuelve None si el árbol queda vacío.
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

    /// Pone el panel `new` en el sitio del panel `old` (con su tamaño y su pliegue).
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

    /// El panel está plegado en una pestaña vertical.
    pub fn is_folded(&self, target: usize) -> bool {
        match self {
            Node::Leaf { id, folded } => *id == target && *folded,
            Node::Split { a, b, .. } => a.is_folded(target) || b.is_folded(target),
        }
    }

    /// Todas sus columnas están plegadas: mide lo justo y no se lleva el ancho que sobra.
    fn all_folded(&self) -> bool {
        match self {
            Node::Leaf { folded, .. } => *folded,
            Node::Split { a, b, .. } => a.all_folded() && b.all_folded(),
        }
    }

    /// Lo que ocupan a lo ancho sus columnas plegadas, con los divisores que las separan.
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

    /// Se puede dibujar así: queda alguna columna abierta que se lleve el ancho que sobra y cada
    /// columna partida en vertical o está plegada entera o no tiene nada plegado.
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

    /// Despliega lo necesario para que el árbol sea válido (al quitar o mover paneles).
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

    /// Pliega (o despliega) la columna más cercana a un borde que aún no lo esté: el derecho si
    /// `right`. En una columna partida en vertical, la de cada fila.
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

    /// Abre el panel plegado `target` y reparte su fila de columnas a partes iguales.
    pub fn unfold(&mut self, target: usize) -> bool {
        let mut before = Vec::new();
        self.folded_sides(&mut before);
        if !self.set_folded(target, false) {
            return false;
        }
        self.normalize();
        let mut after = Vec::new();
        self.folded_sides(&mut after);
        // Los splits con un lado que estaba plegado entero no repartían nada: se reparten ahora.
        for (i, _) in before.iter().zip(&after).enumerate().filter(|(_, (x, y))| x != y) {
            self.equalize_split(i);
        }
        self.equalize_row(target);
        true
    }

    /// Pliega las columnas que se han quedado sin sitio para leerse (la ventana ha encogido, se
    /// ha abierto otra al lado…), de la más estrecha a la más ancha y, a igual ancho, la de más a
    /// la derecha, hasta que las abiertas quepan. La de `keep` (el panel enfocado o el que se
    /// acaba de abrir), solo si no queda otra. Devuelve si ha plegado alguna.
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

    /// Pliega el panel y, si está en una columna partida en vertical, la columna entera (todos
    /// sus paneles miden lo mismo de ancho).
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

    /// El panel abierto más cercano a `from` (de centro a centro): el que se queda el foco
    /// cuando `from` se pliega.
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

    /// Si cada lado de cada split (en orden in-order) está plegado entero.
    fn folded_sides(&self, out: &mut Vec<(bool, bool)>) {
        if let Node::Split { a, b, .. } = self {
            a.folded_sides(out);
            out.push((a.all_folded(), b.all_folded()));
            b.folded_sides(out);
        }
    }

    /// Iguala los splits horizontales seguidos por encima del panel: su fila de columnas.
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

    /// El split número `idx` (mismo orden que `Divider::index`).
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

    /// Lo mínimo que puede medir el subárbol a lo largo de un eje sin que ningún panel abierto
    /// baje del mínimo. Uno plegado mide `fold` a lo ancho.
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

    /// Cuántos paneles abiertos hay en fila a lo largo de un eje.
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

    /// Lo que mide el lado a del split (este nodo) dentro de `area`.
    fn size_a(&self, area: Rect, s: &Sizes) -> f32 {
        match self {
            Node::Split { horizontal: true, ratio, a, b } => width_a(area.w - s.gap, *ratio, a, b, s),
            Node::Split { ratio, .. } => ((area.h - s.gap) * ratio).round(),
            Node::Leaf { .. } => 0.0,
        }
    }

    /// Cómo quedan los paneles del subárbol: para saber si un arrastre ha cambiado algo.
    fn snapshot(&self, r: Rect, s: &Sizes) -> Vec<(usize, Rect, bool)> {
        let mut rects = Vec::new();
        self.layout(r, s, &mut rects, &mut Vec::new());
        rects.into_iter().map(|(id, r)| (id, r, self.is_folded(id))).collect()
    }

    /// Coloca el divisor `idx` para que el lado a mida `size` píxeles, sin aplastar ningún panel:
    /// la columna que se queda sin sitio se pliega y la plegada de la que se tira se abre.
    /// `area` es el rectángulo del split. Devuelve true si ha cambiado algo.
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
            // `ratio` reparte lo que no está plegado.
            let (pa, pb) = (a.folded_width(s), b.folded_width(s));
            let flex = total - pa - pb;
            if flex > 0.0 {
                *ratio = ((size - pa) / flex).clamp(0.0, 1.0);
            }
        }
        true
    }

    /// Pliega y despliega columnas a los dos lados del divisor `idx` hasta que el lado a pueda
    /// medir `size` (o lo más parecido).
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

    /// Camino de la raíz al panel `target`, del split más profundo al más alto.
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

    /// Mueve `step` píxeles en la dirección `dir` el borde más cercano del panel `target`:
    /// el de ese lado si lo hay y, si no, el opuesto.
    pub fn resize_pane(&mut self, r: Rect, s: &Sizes, target: usize, dir: Dir, step: f32) -> bool {
        let mut path = Vec::new();
        if !self.path(target, r, s, 0, &mut path) {
            return false;
        }
        let horizontal = matches!(dir, Dir::Left | Dir::Right);
        let forward = matches!(dir, Dir::Right | Dir::Down);
        let axis = || path.iter().filter(|s| s.horizontal == horizontal);
        // Hacia delante se mueve el borde derecho/inferior (panel en el lado a); hacia atrás, el izquierdo/superior.
        let Some(st) = axis().find(|s| s.in_b != forward).or_else(|| axis().find(|s| s.in_b == forward)) else {
            return false;
        };
        let (index, area) = (st.index, st.area);
        let Some(current) = self.split_mut(index).map(|n| n.size_a(area, s)) else { return false };
        let delta = if forward { step } else { -step };
        self.drag(index, area, s, current + delta)
    }

    /// Reparte el espacio para que todos los paneles abiertos midan lo mismo.
    pub fn equalize(&mut self) {
        if let Node::Split { a, b, .. } = self {
            a.equalize();
            b.equalize();
        }
        self.equalize_node();
    }

    /// Iguala solo el split `idx` (doble clic en su divisor).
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

/// Elige el panel vecino en una dirección.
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
    /// Sin pliegue posible: los mínimos de antes.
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

        // Arrastrar el divisor vertical a 60 px.
        assert!(n.drag(0, divs[0].area, &S, 60.0));
        assert_eq!(sizes(&n, r)[0].1.w, 60.0);
        // No deja aplastar el lado derecho por debajo del mínimo (sin llegar a plegarlo).
        n.drag(0, divs[0].area, &S, 184.0);
        assert_eq!(sizes(&n, r)[1].1.w, 20.0);
        assert!(folded(&n).is_empty());

        // Teclado: el panel 1 crece a la derecha y el 2 (sin vecino a la derecha) mueve su borde izquierdo.
        n.drag(0, divs[0].area, &S, 100.0);
        assert!(n.resize_pane(r, &S, 1, Dir::Right, 10.0));
        assert_eq!(sizes(&n, r)[0].1.w, 110.0);
        assert!(n.resize_pane(r, &S, 2, Dir::Right, 10.0));
        assert_eq!(sizes(&n, r)[0].1.w, 120.0);
        assert!(n.resize_pane(r, &S, 3, Dir::Up, 10.0));
        assert_eq!(sizes(&n, r)[1].1.h, 40.0);
        // Sin split vertical por encima del panel 1, no hay nada que mover.
        assert!(!n.resize_pane(r, &S, 1, Dir::Down, 10.0));
    }

    #[test]
    fn split_shares_row() {
        let r = Rect::new(0.0, 0.0, 302.0, 100.0);
        // [1 | 2] y se divide el 2: tres columnas iguales, no 50 / 25 / 25.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, true);
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));

        // [1 | [2 / 3]]: al dividir el 1 la columna 2/3 cuenta como una más.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.split(1, 4, true);
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));

        // Un split de otro eje corta la fila: [1 | [2 / 3]] y se divide el 3 a lo ancho;
        // el 1 no cede espacio, el 3 y el 4 se reparten la mitad derecha.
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
        // Una pestaña [3 | 4] a la izquierda del panel 2 de [1 | 2]: cuatro columnas iguales.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        let mut tab = Node::leaf(3);
        tab.split(3, 4, true);
        assert!(n.insert(2, tab, true, true));
        assert_eq!(ids(&n), vec![1, 3, 4, 2]);
        let widths = widths(&n, Rect::new(0.0, 0.0, 403.0, 100.0));
        assert!(widths.iter().all(|w| (w - 100.0).abs() <= 1.0), "{widths:?}");
        // Encima de un panel: fila nueva, el resto no cambia de columna.
        assert!(n.insert(1, Node::leaf(5), false, true));
        assert_eq!(ids(&n), vec![5, 1, 3, 4, 2]);
        assert!(!n.insert(9, Node::leaf(6), true, false));
    }

    #[test]
    fn equalize() {
        // [1 | [2 | 3]] → tres columnas iguales.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, true);
        n.equalize();
        let rects = sizes(&n, Rect::new(0.0, 0.0, 302.0, 100.0));
        assert!(rects.iter().all(|(_, r)| (r.w - 100.0).abs() <= 1.0), "{rects:?}");
    }

    #[test]
    fn fold_by_dragging() {
        // [1 | 2]: al estrechar el 2 por debajo del mínimo se queda en 20 px; pasado el punto
        // medio entre 20 y 8 se pliega en una pestaña de 8 px y el 1 se lleva el resto.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 200.0 - 16.0);
        assert_eq!(widths(&n, r), vec![180.0, 20.0]);
        assert!(folded(&n).is_empty());
        n.drag(0, r, &S, 200.0 - 13.0);
        assert_eq!(folded(&n), vec![2]);
        assert_eq!(widths(&n, r), vec![192.0, 8.0]);
        // Tirando de vuelta se abre, como mínimo al ancho legible.
        assert!(n.drag(0, r, &S, 200.0 - 15.0));
        assert!(folded(&n).is_empty());
        assert_eq!(widths(&n, r), vec![180.0, 20.0]);
        // Con la ventana más ancha, la pestaña sigue midiendo lo mismo.
        n.drag(0, r, &S, 199.0);
        assert_eq!(widths(&n, Rect::new(0.0, 0.0, 401.0, 100.0)), vec![392.0, 8.0]);
        // Nunca quedan todas plegadas: al llevar el divisor al otro extremo se abre el 2 y se pliega el 1.
        n.drag(0, r, &S, 0.0);
        assert_eq!(folded(&n), vec![1]);
        assert_eq!(widths(&n, r), vec![8.0, 192.0]);
    }

    #[test]
    fn fold_nearest_column_and_unfold_row() {
        // [1 | [2 | 3]]: al empujar el divisor de la izquierda se pliega primero el 2 (el más
        // cercano) y luego el 3; el 1 se queda con todo.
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

        // Al abrir el 2 con un clic, la fila se reparte entre las columnas abiertas.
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
        // [1 | [2 / 3]]: la columna de la derecha se pliega entera, con sus dos paneles.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.split(2, 3, false);
        n.drag(0, r, &S, 195.0);
        assert_eq!(folded(&n), vec![2, 3]);
        let rects = sizes(&n, r);
        assert_eq!((rects[1].1.w, rects[2].1.w), (8.0, 8.0));
        // Abrir uno abre la columna entera.
        n.unfold(3);
        assert!(folded(&n).is_empty());
        assert!(widths(&n, r).iter().all(|w| (w - 100.0).abs() <= 1.0), "{:?}", widths(&n, r));
    }

    #[test]
    fn fit_folds_when_the_window_shrinks() {
        // [1 | [2 / 3]], la columna 2/3 a un tercio: al encoger la ventana baja del mínimo y se
        // pliega entera; el 1 se queda con todo.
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
        // Aunque el foco esté en la columna: es la única sin sitio.
        let mut m = Node::leaf(1);
        m.split(1, 2, true);
        m.split(2, 3, false);
        m.drag(0, wide, &S, 200.0);
        assert!(m.fit(r, &S, 3));
        assert_eq!(folded(&m), vec![2, 3]);
        assert_eq!(m.nearest_open(r, &S, 3), Some(1));

        // Al abrirla con un clic, si no caben las dos, se pliega la otra.
        assert!(n.unfold(2));
        assert!(n.fit(r, &S, 2));
        assert_eq!(folded(&n), vec![1]);
        assert_eq!(widths(&n, r), vec![8.0, 26.0, 26.0]);
        // Nunca se pliega todo, aunque no quepa ni una.
        let tiny = Rect::new(0.0, 0.0, 15.0, 100.0);
        n.fit(tiny, &S, 2);
        assert_eq!(folded(&n), vec![1]);
    }

    #[test]
    fn maximized_keeps_the_others_as_strips_in_order() {
        let s = S;
        let r = Rect::new(0.0, 0.0, 1000.0, 600.0);
        // 1 | (2 / 3) | 4: el 3 ampliado deja 1 y 2 a su izquierda y 4 a su derecha.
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
        // El árbol no cambia.
        assert_eq!(format!("{n:?}"), format!("{before:?}"));
        assert!(!n.layout_maximized(9, r, &s, &mut Vec::new(), &mut Vec::new()));
    }

    #[test]
    fn floats_stay_in_their_corner_and_count_as_panes() {
        let area = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let mut f = Float::new(9, (200.0, 100.0), 10.0);
        // Abajo a la derecha, a 10 puntos (escala 2: 20 px).
        assert_eq!(f.rect(area, 2.0, f.size), Rect::new(580.0, 380.0, 400.0, 200.0));
        // Soltado arriba a la izquierda: se pega a esa esquina y conserva la distancia.
        f.place(Rect::new(30.0, 40.0, 300.0, 200.0), area, 2.0, false);
        assert_eq!(f.anchor, (false, false));
        let small = Rect::new(0.0, 0.0, 500.0, 300.0);
        assert_eq!(f.rect(small, 2.0, f.size), Rect::new(30.0, 40.0, 300.0, 200.0));
        // Más grande que la zona: se encoge y no se sale.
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
        // Sin el último del árbol, el de más abajo pasa a ocuparlo.
        let root = root.remove(1).unwrap();
        assert!(root.tree.contains(10));
        assert_eq!(root.floats.len(), 1);
        assert!(root.remove(9).unwrap().remove(10).is_none());
    }

    #[test]
    fn removing_keeps_an_open_column() {
        // [1 | 2] con el 2 plegado: si se cierra el 1, el 2 se abre.
        let r = Rect::new(0.0, 0.0, 201.0, 100.0);
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 199.0);
        assert_eq!(folded(&n), vec![2]);
        let n = n.remove(1).unwrap();
        assert!(folded(&n).is_empty());
        // Debajo de un panel plegado no puede ir uno abierto: se abre la columna.
        let mut n = Node::leaf(1);
        n.split(1, 2, true);
        n.drag(0, r, &S, 199.0);
        assert!(n.insert(2, Node::leaf(3), false, false));
        assert!(folded(&n).is_empty());
    }
}
