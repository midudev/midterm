//! Undo close: restore the most recently manually closed tab or card. With ⌘Z only when the mouse
//! is over the tab strip (`undo_close`); elsewhere in the window ⌘Z belongs to whatever has focus
//! (the terminal program, the start screen…). Always available from the command palette.
//!
//! Closed items do not die immediately: their processes stay alive for `LIVE` (as in iTerm2),
//! outside the tab list, and undoing within that window brings them back intact—mid-turn agent or
//! running server included. Once the grace period expires, they are dropped (SIGHUP, see
//! `Drop for Pane`), leaving a snapshot of each terminal's screen: undoing then reopens the layout,
//! directories, and output, and resumes agent conversations (as on session restore). Running agents
//! are archived when dropped rather than on close (`archive_on_close` skips them), so undoing in
//! time avoids archiving them.

use super::sessionglue::kind_of;
use super::*;
use crate::home::Home;
use crate::layout::Float;
use crate::restore::{self, BlockState, NodeState, Restored, TabState};
use crate::smart::SmartPane;
use crate::webpane::WebPane;

/// How long processes of closed items stay alive.
const LIVE: Duration = Duration::from_secs(5);
/// Maximum number of closed items retained for undo.
const KEEP: usize = 10;

/// Manually closed items, oldest to newest (across all windows).
#[derive(Default)]
pub(super) struct Closed {
    list: Vec<Gone>,
}

/// A closed tab or card.
struct Gone {
    spot: Spot,
    /// The tab as it was on close (including the card if only that card was closed).
    root: Root,
    focused: usize,
    maximized: Option<usize>,
    /// Closed pane ids, in the leaf order of `shape`.
    ids: Vec<usize>,
    /// Layout shape: tree, each terminal's directory, each browser's URL…
    shape: TabState,
    /// Deadline until processes stay alive (`None`: only the snapshot remains).
    until: Option<Instant>,
    /// Terminals and start screens while still alive.
    panes: HashMap<usize, Pane>,
    homes: HashMap<usize, Home>,
    /// Per-leaf snapshot: visible terminal output and its blocks.
    shots: HashMap<usize, (Vec<u8>, Vec<BlockState>)>,
    /// Per-leaf archived agent id created on drop.
    archived: HashMap<usize, u64>,
    /// Close timestamp (Unix seconds), used for the restore banner.
    at: u64,
}

/// Where the closed item lived.
enum Spot {
    /// A full tab at this bar index, with its `uid` so cards closed from it earlier can return to it.
    Tab(usize, u64),
    /// A card from tab `tab` (`uid`), which was left with layout `after`; it sat next to `beside`
    /// (neighbor pane, horizontal split, was before) or floated (`float`).
    Card { tab: u64, after: Root, beside: Option<(usize, bool, bool)>, float: Option<Float> },
}

impl Closed {
    /// Whether pane `id` is closed yet still alive for undo.
    pub(super) fn holds(&self, id: usize) -> bool {
        self.list.iter().any(|g| g.until.is_some() && g.ids.contains(&id))
    }

    /// Take ownership of a terminal (and its start screen) being closed: keep it if it belongs to a
    /// still-live closed entry; otherwise drop it (sending SIGHUP to its shell).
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

/// Leaves of `t` in order: tree leaves first, then floating panes (matching `Root::panes`).
fn leaf_states(t: &TabState) -> Vec<&NodeState> {
    t.nodes.iter().filter(|n| n.kind != "split").chain(t.floats.iter().map(|f| &f.node)).collect()
}

/// Neighbor pane next to `id` in the tree: (pane, horizontal, `id` came before).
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

/// Return `r` with pane `old` renamed to `new`.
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
    /// ⌘W or card ×: close pane `id` in the current window (undoable).
    pub(super) fn close_pane_by_hand(&mut self, id: usize) {
        if !self.can_close_terminal(id) {
            return;
        }
        self.remember_pane(id);
        self.archive_on_close(&[id]);
        self.close_pane(id);
    }

    /// ⇧⌘W or tab ×: close the tab (undoable).
    pub(super) fn close_tab_by_hand(&mut self, ti: usize) {
        if ti >= self.tabs.len() || !self.can_close_last_tab() {
            return;
        }
        self.remember_tab(ti);
        self.close_tab(ti);
    }

    /// Record card `id` before closing it. If closing it also closes the tab (it was the last pane,
    /// or the remaining panes cannot stay alone: `close_orphan_tab`), record the whole tab instead.
    fn remember_pane(&mut self, id: usize) {
        // An unused start screen has nothing to recover.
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

    /// Drop live closed entry `g` (grace period expired, its shell exited, or midterm is closing):
    /// archive running agents as on close, snapshot its terminals, and release them.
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
        // Temporarily put them back into `panes` to archive them (see `archive_snapshot`).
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
            // Resumed agents re-render themselves: skip saving their block.
            let resume = leaves.get(k).is_some_and(|n| n.resume().is_some())
                || self.archived_command(g.archived.get(&k).copied()).is_some();
            let shot = restore::capture(&mut p.shared.lock(), resume);
            g.shots.insert(k, shot);
        }
        g
    }

    /// Take a closing pane that is still animating out, removing it from the fade-out list.
    fn take_dying(&mut self, id: usize) -> (Option<Pane>, Option<Home>) {
        let Some(i) = self.dying.iter().position(|d| d.id == id) else { return (None, None) };
        let d = self.dying.remove(i);
        (d.pane, d.home)
    }

    /// Resume command for archived agent `id`, if it is still in the archive.
    fn archived_command(&self, id: Option<u64>) -> Option<String> {
        let id = id?;
        self.archive.entries.iter().find(|e| e.id == id)?.command()
    }

    fn let_go_at(&mut self, i: usize) {
        let g = self.closed.list.remove(i);
        let g = self.let_go(g);
        self.closed.list.insert(i, g);
    }

    /// Release any closed entries whose grace period has expired. Returns the next deadline.
    pub(super) fn closed_tick(&mut self) -> Option<Instant> {
        let now = Instant::now();
        for i in 0..self.closed.list.len() {
            if self.closed.list[i].until.is_some_and(|t| t <= now) {
                self.let_go_at(i);
            }
        }
        self.closed.list.iter().filter_map(|g| g.until).min()
    }

    /// The shell of a still-live closed pane `id` has exited: nothing live left to restore.
    pub(super) fn closed_exited(&mut self, id: usize) {
        if let Some(i) = self.closed.list.iter().position(|g| g.until.is_some() && g.ids.contains(&id)) {
            self.let_go_at(i);
        }
    }

    /// On midterm exit: immediately release all live closed entries (archiving their agents).
    pub(super) fn flush_closed(&mut self) {
        for i in 0..self.closed.list.len() {
            self.let_go_at(i);
        }
    }

    /// ⌘Z (Edit › Undo): reopen the last closed item when the mouse is over the tab strip (the same
    /// region that reveals top controls on the start screen, `show_top_tools`). Repeated presses
    /// keep reopening older entries.
    pub(super) fn undo_close(&mut self) -> bool {
        let Some(g) = &self.gfx else { return false };
        let over_tabs = !self.mouse.outside && self.mouse.pos.1 < draw::bar_height(&g.fonts, g.scale) * 1.4;
        over_tabs && self.reopen_closed()
    }

    /// Undo the last close in the current window. Returns false if there is nothing to reopen.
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

    /// Restore a still-live closed entry intact: its terminals and start screens; web and smart
    /// panes are recreated with the same ids.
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

    /// Restore a dropped closed entry from its snapshot: new terminals with the saved screen, a
    /// banner noting when it was closed, and resumed agent conversations.
    fn reopen_shot(&mut self, mut g: Gone) -> bool {
        let when = restore::local_time(g.at, i18n::t(S::SessionDate));
        let text = i18n::tf(S::ClosedRestored, &[&when]);
        let leaves = leaf_states(&g.shape);
        let mut gifts = Vec::new();
        for (k, n) in leaves.iter().enumerate() {
            let (mut screen, mut blocks) = g.shots.remove(&k).unwrap_or_default();
            let run = match g.archived.get(&k).copied() {
                // If already restored from the archive (or deleted), don't resume it again.
                Some(id) => {
                    let cmd = self.archived_command(Some(id));
                    if cmd.is_some() {
                        self.archive.forget(id);
                    }
                    cmd
                },
                None if n.continues().is_some_and(|a| self.agent_elsewhere(a, usize::MAX)) => None,
                None => n.resume(),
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
                // Web and smart panes need nothing else; terminals restore from their snapshot.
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

    /// Reinsert card `id` (formerly `old`) into tab `tab`: restore the original layout if the tab
    /// has not changed since close (`after`); otherwise place it next to its neighbor or floating
    /// where it used to float. If the tab is gone, open it in a new tab.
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

    /// Insert `tab` at `index` in the tab bar (or at the end) and make it active.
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

    /// Replace a blank start screen left behind after closing the last item with the restored one.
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
