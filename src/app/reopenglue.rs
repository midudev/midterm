//! Deshacer un cierre: vuelve la última pestaña o tarjeta cerrada a mano. Con ⌘Z solo con el ratón
//! sobre la franja de las pestañas (`undo_close`): en el resto de la ventana, ⌘Z es de lo que tiene
//! el foco (el programa del terminal, la pantalla de inicio…). Desde la paleta, siempre.
//!
//! Lo cerrado no muere en el acto: sus procesos siguen vivos `LIVE` (como en iTerm2), fuera de las
//! pestañas, y deshacer en ese margen lo devuelve tal cual, con el agente a medio turno o el
//! servidor en marcha. Pasado el margen se suelta (SIGHUP, ver `Drop for Pane`) y queda una foto
//! de lo que se veía en cada terminal: deshacer reabre entonces la distribución, las carpetas y la
//! salida, y reanuda la conversación de los agentes (como al recuperar la sesión). Los agentes en
//! marcha se archivan al soltarlos, no al cerrar (`archive_on_close` se los salta): si se deshace
//! a tiempo, no pasan por el archivo.

use super::sessionglue::kind_of;
use super::*;
use crate::home::Home;
use crate::layout::Float;
use crate::restore::{self, BlockState, NodeState, Restored, TabState};
use crate::smart::SmartPane;
use crate::webpane::WebPane;

/// Lo que siguen vivos los procesos de lo cerrado.
const LIVE: Duration = Duration::from_secs(5);
/// Cuántos cierres se pueden deshacer.
const KEEP: usize = 10;

/// Lo cerrado a mano, del más antiguo al último (de todas las ventanas).
#[derive(Default)]
pub(super) struct Closed {
    list: Vec<Gone>,
}

/// Una pestaña o una tarjeta cerrada.
struct Gone {
    spot: Spot,
    /// La pestaña tal como estaba al cerrar (con la tarjeta, si solo se cerró esa).
    root: Root,
    focused: usize,
    maximized: Option<usize>,
    /// Los paneles cerrados, en el orden de las hojas de `shape`.
    ids: Vec<usize>,
    /// Su forma: el árbol, la carpeta de cada terminal, la página de cada navegador…
    shape: TabState,
    /// Hasta cuándo siguen vivos sus procesos (`None`: ya solo queda la foto).
    until: Option<Instant>,
    /// Sus terminales y pantallas de inicio mientras siguen vivos.
    panes: HashMap<usize, Pane>,
    homes: HashMap<usize, Home>,
    /// La foto, por hoja: lo que se veía en el terminal y sus bloques.
    shots: HashMap<usize, (Vec<u8>, Vec<BlockState>)>,
    /// Por hoja, el agente que se archivó al soltarlo.
    archived: HashMap<usize, u64>,
    /// Cuándo se cerró (segundos desde 1970), para el aviso de la foto.
    at: u64,
}

/// Dónde estaba lo cerrado.
enum Spot {
    /// Una pestaña entera, en ese sitio de la barra, y su `uid`: vuelve con el mismo, así las
    /// tarjetas que se cerraron de ella antes vuelven a ella.
    Tab(usize, u64),
    /// Una tarjeta de la pestaña `tab` (su `uid`), que quedó como `after`; estaba junto a
    /// `beside` (panel, en fila, iba antes) o flotaba (`float`).
    Card { tab: u64, after: Root, beside: Option<(usize, bool, bool)>, float: Option<Float> },
}

impl Closed {
    /// El panel `id` está cerrado pero sigue vivo, por si se deshace.
    pub(super) fn holds(&self, id: usize) -> bool {
        self.list.iter().any(|g| g.until.is_some() && g.ids.contains(&id))
    }

    /// Un terminal (y su pantalla de inicio) que se suelta al cerrarlo: si es de algo cerrado que
    /// sigue vivo, se queda ahí; si no, se suelta (y su shell recibe SIGHUP).
    pub(super) fn adopt(&mut self, id: usize, pane: Option<Pane>, home: Option<Home>) {
        let Some(g) = self.list.iter_mut().find(|g| g.until.is_some() && g.ids.contains(&id)) else { return };
        if let Some(p) = pane {
            g.panes.insert(id, p);
        }
        if let Some(h) = home {
            g.homes.insert(id, h);
        }
    }
}

/// Las hojas de `t` en orden: las del árbol y luego las que flotan (como `Root::panes`).
fn leaf_states(t: &TabState) -> Vec<&NodeState> {
    t.nodes.iter().filter(|n| n.kind != "split").chain(t.floats.iter().map(|f| &f.node)).collect()
}

/// El panel junto al que estaba `id` en el árbol: (panel, en fila, `id` iba antes).
fn beside(n: &Node, id: usize) -> Option<(usize, bool, bool)> {
    let Node::Split { horizontal, a, b, .. } = n else { return None };
    let is = |n: &Node| matches!(n, Node::Leaf { id: x, .. } if *x == id);
    let mut ids = Vec::new();
    if is(a) {
        b.panes(&mut ids);
        return ids.first().map(|&x| (x, *horizontal, true));
    }
    if is(b) {
        a.panes(&mut ids);
        return ids.last().map(|&x| (x, *horizontal, false));
    }
    beside(a, id).or_else(|| beside(b, id))
}

/// `r` con el panel `old` llamado `new`.
fn renamed(mut r: Root, old: usize, new: usize) -> Root {
    if old != new {
        r.tree.replace(old, new);
        for f in r.floats.iter_mut().filter(|f| f.id == old) {
            f.id = new;
        }
    }
    r
}

fn blank() -> Restored {
    Restored { screen: Vec::new(), blocks: Vec::new(), run: None, banner: None }
}

impl App {
    /// ⌘W, la × de una tarjeta: cierra el panel `id` de la ventana actual (se puede deshacer).
    pub(super) fn close_pane_by_hand(&mut self, id: usize) {
        if !self.can_close_terminal(id) {
            return;
        }
        self.remember_pane(id);
        self.archive_on_close(&[id]);
        self.close_pane(id);
    }

    /// ⇧⌘W, la × de una pestaña: la cierra (se puede deshacer).
    pub(super) fn close_tab_by_hand(&mut self, ti: usize) {
        if ti >= self.tabs.len() || !self.can_close_last_tab() {
            return;
        }
        self.remember_tab(ti);
        self.close_tab(ti);
    }

    /// Apunta la tarjeta `id` antes de cerrarla. Si con ella se va la pestaña (era lo único, o lo
    /// que queda no se queda solo: `close_orphan_tab`), apunta la pestaña entera.
    fn remember_pane(&mut self, id: usize) {
        // Una pantalla de inicio sin usar no tiene nada que recuperar.
        if self.homes.contains_key(&id) {
            return;
        }
        let Some(ti) = self.tabs.iter().position(|t| t.root.contains(id)) else { return };
        let t = &self.tabs[ti];
        let mut ids = Vec::new();
        t.root.panes(&mut ids);
        if ids.iter().all(|x| *x == id || self.smart.contains_key(x) || self.webs.contains_key(x)) {
            return self.remember_tab(ti);
        }
        let Some(after) = t.root.clone().remove(id) else { return };
        let spot = Spot::Card { tab: t.uid, after, beside: beside(&t.root.tree, id), float: t.root.float(id).cloned() };
        let (root, focused, maximized) = (t.root.clone(), t.focused, t.maximized);
        let shape = self.tab_shape(ti, Some(id));
        self.remember(spot, root, focused, maximized, vec![id], shape);
    }

    fn remember_tab(&mut self, ti: usize) {
        if ti >= self.tabs.len() || self.home_only_tab(ti) {
            return;
        }
        let t = &self.tabs[ti];
        let mut ids = Vec::new();
        t.root.panes(&mut ids);
        let (root, focused, maximized) = (t.root.clone(), t.focused, t.maximized);
        let shape = self.tab_shape(ti, None);
        let spot = Spot::Tab(ti, t.uid);
        self.remember(spot, root, focused, maximized, ids, shape);
    }

    fn remember(
        &mut self,
        spot: Spot,
        root: Root,
        focused: usize,
        maximized: Option<usize>,
        ids: Vec<usize>,
        shape: TabState,
    ) {
        for &id in &ids {
            crate::notify::clear(id);
        }
        self.closed.list.push(Gone {
            spot,
            root,
            focused,
            maximized,
            ids,
            shape,
            until: Some(Instant::now() + LIVE),
            panes: HashMap::new(),
            homes: HashMap::new(),
            shots: HashMap::new(),
            archived: HashMap::new(),
            at: restore::now_secs(),
        });
        while self.closed.list.len() > KEEP {
            let old = self.closed.list.remove(0);
            self.let_go(old);
        }
    }

    /// Suelta lo cerrado `g` (se le acabó el margen, su shell ha terminado o midterm se cierra):
    /// archiva sus agentes en marcha como al cerrar, toma la foto de sus terminales y los cierra.
    fn let_go(&mut self, mut g: Gone) -> Gone {
        if g.until.take().is_none() {
            return g;
        }
        let mut panes = std::mem::take(&mut g.panes);
        for &id in &g.ids {
            if let Some(p) = self.take_dying(id).0 {
                panes.insert(id, p);
            }
        }
        g.homes.clear();
        // Vuelven un momento a `panes` para archivarlos (ver `archive_snapshot`).
        let live: Vec<usize> = panes.keys().copied().collect();
        self.panes.extend(panes);
        for (pane, n) in self.archive_on_close(&live) {
            if let Some(k) = g.ids.iter().position(|x| *x == pane) {
                g.archived.insert(k, n);
            }
        }
        let leaves = leaf_states(&g.shape);
        for (k, id) in g.ids.iter().enumerate() {
            let Some(p) = self.panes.remove(id) else { continue };
            // Lo que se va a reanudar vuelve a contarse solo: su bloque no se guarda.
            let resume = leaves.get(k).is_some_and(|n| n.claude.is_some())
                || self.archived_command(g.archived.get(&k).copied()).is_some();
            let shot = restore::capture(&mut p.shared.lock(), resume);
            g.shots.insert(k, shot);
        }
        g
    }

    /// Un panel cerrado que aún se dibuja mientras se va: se queda fuera de la animación.
    fn take_dying(&mut self, id: usize) -> (Option<Pane>, Option<Home>) {
        let Some(i) = self.dying.iter().position(|d| d.id == id) else { return (None, None) };
        let d = self.dying.remove(i);
        (d.pane, d.home)
    }

    /// La orden para reanudar el agente archivado `id`, si sigue en el archivo.
    fn archived_command(&self, id: Option<u64>) -> Option<String> {
        let id = id?;
        self.archive.entries.iter().find(|e| e.id == id)?.command()
    }

    fn let_go_at(&mut self, i: usize) {
        let g = self.closed.list.remove(i);
        let g = self.let_go(g);
        self.closed.list.insert(i, g);
    }

    /// Suelta lo cerrado cuyo margen ha pasado. Devuelve cuándo toca el siguiente.
    pub(super) fn closed_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        for i in 0..self.closed.list.len() {
            if self.closed.list[i].until.is_some_and(|t| t <= now) {
                self.let_go_at(i);
            }
        }
        self.closed.list.iter().filter_map(|g| g.until).min()
    }

    /// La shell del panel `id`, cerrado pero vivo, ha terminado: ya no hay nada vivo que devolver.
    pub(super) fn closed_exited(&mut self, id: usize) {
        if let Some(i) = self.closed.list.iter().position(|g| g.until.is_some() && g.ids.contains(&id)) {
            self.let_go_at(i);
        }
    }

    /// Al salir de midterm: lo cerrado que sigue vivo se suelta ya (sus agentes, al archivo).
    pub(super) fn flush_closed(&mut self) {
        for i in 0..self.closed.list.len() {
            self.let_go_at(i);
        }
    }

    /// ⌘Z (Edición › Deshacer): el último cierre, si el ratón está sobre la franja de las pestañas
    /// (la misma que enseña la barra en la pantalla inicial, `show_top_tools`). Seguidos, van
    /// reabriendo los anteriores.
    pub(super) fn undo_close(&mut self) -> bool {
        let Some(g) = &self.gfx else { return false };
        let over_tabs = !self.mouse.outside && self.mouse.pos.1 < draw::bar_height(&g.fonts, g.scale) * 1.4;
        over_tabs && self.reopen_closed()
    }

    /// Deshace el último cierre, en la ventana actual. false si no había nada que deshacer.
    pub(super) fn reopen_closed(&mut self) -> bool {
        if self.gfx.is_none() {
            return false;
        }
        let Some(g) = self.closed.list.pop() else { return false };
        let ok = if g.until.is_some() { self.reopen_live(g) } else { self.reopen_shot(g) };
        if ok {
            self.sidebar.blur();
        }
        self.redraw_all();
        ok
    }

    /// Lo cerrado aún vivo vuelve tal cual: sus terminales y pantallas de inicio; las páginas y los
    /// paneles inteligentes se vuelven a crear (con los mismos ids).
    fn reopen_live(&mut self, mut g: Gone) -> bool {
        let leaves = leaf_states(&g.shape);
        let mut back = Vec::new();
        for (k, &id) in g.ids.iter().enumerate() {
            let (dying_pane, dying_home) = self.take_dying(id);
            let n = leaves.get(k);
            if let Some(p) = g.panes.remove(&id).or(dying_pane) {
                self.panes.insert(id, p);
                if let Some(h) = g.homes.remove(&id).or(dying_home) {
                    self.homes.insert(id, h);
                }
            } else if let Some(n) = n.filter(|n| n.kind == "web") {
                self.webs.insert(id, WebPane::new(n.url.clone().unwrap_or_else(|| "about:blank".into())));
            } else if let Some(kind) = n.and_then(|n| kind_of(&n.kind)) {
                self.smart.insert(id, SmartPane::new(kind));
            } else {
                continue;
            }
            back.push(id);
        }
        match g.spot {
            Spot::Tab(index, uid) => {
                let mut root = g.root;
                for id in &g.ids {
                    if !back.contains(id) {
                        let Some(r) = root.remove(*id) else { return false };
                        root = r;
                    }
                }
                let mut ids = Vec::new();
                root.panes(&mut ids);
                let focused = if ids.contains(&g.focused) { g.focused } else { ids[0] };
                let maximized = g.maximized.filter(|m| ids.contains(m));
                self.clear_blank_start();
                let tab = Tab { uid, ..Tab::new(root, focused, maximized) };
                self.insert_tab(index, tab);
                true
            },
            Spot::Card { tab, after, beside, float } => {
                let id = g.ids[0];
                back.contains(&id) && self.put_card(tab, &after, g.root, g.maximized, beside, float, id, id)
            },
        }
    }

    /// Lo cerrado que ya se soltó vuelve de su foto: terminales nuevos con lo que se veía, un aviso
    /// de cuándo se cerró y la conversación de sus agentes reanudada.
    fn reopen_shot(&mut self, mut g: Gone) -> bool {
        let when = restore::local_time(g.at, i18n::t(S::SessionDate));
        let text = i18n::tf(S::ClosedRestored, &[&when]);
        let leaves = leaf_states(&g.shape);
        let mut gifts = Vec::new();
        for (k, n) in leaves.iter().enumerate() {
            let (mut screen, mut blocks) = g.shots.remove(&k).unwrap_or_default();
            let run = match g.archived.get(&k).copied() {
                // Si ya se recuperó del archivo (o se borró), no se reanuda otra vez.
                Some(id) => {
                    let cmd = self.archived_command(Some(id));
                    if cmd.is_some() {
                        self.archive.forget(id);
                    }
                    cmd
                },
                None => {
                    n.claude.as_deref().filter(|id| restore::valid_id(id)).map(|id| format!(" claude --resume {id}"))
                },
            };
            let banner = (!screen.is_empty()).then(|| restore::add_banner(&mut screen, &mut blocks, &text));
            gifts.push(Some(Restored { screen, blocks, run, banner }));
        }
        let mut gift = |n: &NodeState| {
            let k = leaves.iter().position(|l| std::ptr::eq(*l, n));
            k.and_then(|k| gifts.get_mut(k)?.take()).unwrap_or_else(blank)
        };
        match g.spot {
            Spot::Tab(index, uid) => {
                self.clear_blank_start();
                let Some(tab) = self.build_tab(&g.shape, &mut gift) else { return false };
                self.insert_tab(index, Tab { uid, ..tab });
                true
            },
            Spot::Card { tab, after, beside, float } => {
                let Some(n) = leaves.first() else { return false };
                let here = self.tabs.iter().any(|t| t.uid == tab);
                if !here {
                    self.clear_blank_start();
                }
                // Una página o un panel inteligente no necesitan nada más; un terminal, su foto.
                let id = if n.kind == "web" || kind_of(&n.kind).is_some() {
                    let id = self.next_id;
                    self.next_id += 1;
                    if let Some(kind) = kind_of(&n.kind) {
                        self.smart.insert(id, SmartPane::new(kind));
                    } else {
                        let url = n.url.clone().unwrap_or_else(|| "about:blank".into());
                        self.webs.insert(id, WebPane::new(url));
                    }
                    id
                } else {
                    let Some(t) = self.build_tab(&g.shape, &mut gift) else { return false };
                    t.focused
                };
                self.put_card(tab, &after, g.root, g.maximized, beside, float, g.ids[0], id)
            },
        }
    }

    /// Vuelve a poner la tarjeta `id` (antes `old`) en la pestaña `tab`: como estaba si la pestaña
    /// no ha cambiado desde que se cerró (`after`); si no, junto a su vecino o flotando donde
    /// flotaba. Sin la pestaña, en una nueva.
    #[allow(clippy::too_many_arguments)]
    fn put_card(
        &mut self,
        tab: u64,
        after: &Root,
        whole: Root,
        maximized: Option<usize>,
        beside: Option<(usize, bool, bool)>,
        float: Option<Float>,
        old: usize,
        id: usize,
    ) -> bool {
        let Some(ti) = self.tabs.iter().position(|t| t.uid == tab) else {
            self.clear_blank_start();
            self.insert_tab(self.tabs.len(), Tab::new(Node::leaf(id).into(), id, None));
            return true;
        };
        let t = &mut self.tabs[ti];
        if t.root == *after {
            t.root = renamed(whole, old, id);
            t.maximized = maximized.map(|m| if m == old { id } else { m }).filter(|m| t.root.contains(*m));
        } else {
            match (float, beside.filter(|(n, ..)| t.root.tree.contains(*n))) {
                (Some(mut f), _) => {
                    f.id = id;
                    t.root.floats.push(f);
                },
                (None, Some((n, horizontal, before))) => {
                    t.root.tree.insert(n, Node::leaf(id), horizontal, before);
                },
                (None, None) => {
                    let mut ids = Vec::new();
                    t.root.tree.panes(&mut ids);
                    let last = ids.last().copied().unwrap_or(t.focused);
                    t.root.tree.split(last, id, true);
                },
            }
            t.maximized = None;
        }
        t.focused = id;
        if ti == self.active {
            self.structure_changed();
        } else {
            self.select_tab(ti);
        }
        true
    }

    /// Pone `tab` en el sitio `index` de la barra (o al final) y la deja como activa.
    fn insert_tab(&mut self, index: usize, tab: Tab) {
        let i = index.min(self.tabs.len());
        self.tabs.insert(i, tab);
        if self.tabs.len() == 1 {
            self.active = 0;
            self.structure_changed();
            return;
        }
        if i <= self.active {
            self.active += 1;
        }
        self.select_tab(i);
    }

    /// Lo que dejó al cerrar lo último (una pantalla de inicio en blanco) deja su sitio a lo que
    /// vuelve.
    fn clear_blank_start(&mut self) {
        if self.tabs.len() != 1 || !self.home_only_tab(0) {
            return;
        }
        let mut ids = Vec::new();
        self.tabs[0].root.panes(&mut ids);
        if !ids.iter().all(|id| self.homes.get(id).is_some_and(|h| h.is_empty())) {
            return;
        }
        self.tabs.clear();
        self.active = 0;
        for id in ids {
            self.panes.remove(&id);
            self.homes.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(horizontal: bool, a: Node, b: Node) -> Node {
        Node::Split { horizontal, ratio: 0.5, a: Box::new(a), b: Box::new(b) }
    }

    #[test]
    fn finds_the_neighbour_a_card_goes_back_to() {
        // [1 | [2 / 3]]
        let tree = split(true, Node::leaf(1), split(false, Node::leaf(2), Node::leaf(3)));
        assert_eq!(beside(&tree, 1), Some((2, true, true)));
        assert_eq!(beside(&tree, 2), Some((3, false, true)));
        assert_eq!(beside(&tree, 3), Some((2, false, false)));
        assert_eq!(beside(&Node::leaf(1), 1), None);
    }

    #[test]
    fn going_back_next_to_the_neighbour_rebuilds_the_row() {
        let tree = split(true, Node::leaf(1), split(false, Node::leaf(2), Node::leaf(3)));
        let (n, horizontal, before) = beside(&tree, 2).unwrap();
        let mut left = tree.clone().remove(2).unwrap();
        left.insert(n, Node::leaf(9), horizontal, before);
        let mut ids = Vec::new();
        left.panes(&mut ids);
        assert_eq!(ids, vec![1, 9, 3]);
        assert_eq!(beside(&left, 9), Some((3, false, true)));
    }

    #[test]
    fn renames_tree_leaves_and_floats() {
        let mut root: Root = split(true, Node::leaf(1), Node::leaf(2)).into();
        root.floats.push(Float::new(3, (100.0, 100.0), 8.0));
        let mut ids = Vec::new();
        renamed(root.clone(), 2, 7).panes(&mut ids);
        assert_eq!(ids, vec![1, 7, 3]);
        ids.clear();
        renamed(root, 3, 8).panes(&mut ids);
        assert_eq!(ids, vec![1, 2, 8]);
    }

    #[test]
    fn leaf_states_follow_the_pane_order() {
        let shape = TabState {
            nodes: vec![
                NodeState { kind: "split".into(), ..Default::default() },
                NodeState { kind: "term".into(), cwd: Some("/a".into()), ..Default::default() },
                NodeState { kind: "web".into(), url: Some("http://x".into()), ..Default::default() },
            ],
            floats: vec![restore::FloatState {
                node: NodeState { kind: "term".into(), cwd: Some("/f".into()), ..Default::default() },
                ..Default::default()
            }],
            ..Default::default()
        };
        let kinds: Vec<_> = leaf_states(&shape).iter().map(|n| n.cwd.clone().or(n.url.clone())).collect();
        assert_eq!(kinds, vec![Some("/a".into()), Some("http://x".into()), Some("/f".into())]);
    }
}
