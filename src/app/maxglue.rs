//! Maximizing a pane (⇧⌘↩): fills the tab while the others fold into side strips showing their
//! name, logo, and activity. Clicking a strip (or `⌘⌥` + arrows, `⌘]`) maximizes that pane
//! instead; ⇧⌘↩ again, splitting, or equalizing panes restores the layout. The tab's tree does
//! not change (see `Node::layout_maximized`).

use super::*;

impl App {
    /// The maximized pane in the active tab, if any.
    pub(super) fn maximized_here(&self) -> Option<usize> {
        self.tabs.get(self.active).and_then(|t| t.maximized)
    }

    /// Maximizes the focused pane or, if one is already maximized, restores the tab. With a
    /// single pane there is nothing to maximize.
    pub(super) fn toggle_maximize(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let id = tab.maximized.unwrap_or(tab.focused);
        self.toggle_maximize_pane(id);
    }

    /// Maximizes pane `id` or, if it is already maximized, restores the tab.
    pub(super) fn toggle_maximize_pane(&mut self, id: usize) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.maximized == Some(id) {
            tab.maximized = None;
        } else {
            // A floating pane cannot be maximized: it already floats on top of everything.
            let mut ids = Vec::new();
            tab.root.tree.panes(&mut ids);
            if ids.len() < 2 || !ids.contains(&id) {
                return;
            }
            tab.maximized = Some(id);
            tab.focused = id;
        }
        self.mouse.folded = None;
        self.structure_changed();
    }

    /// While a pane is maximized, selecting another (clicking its strip or navigating to it via
    /// keyboard) maximizes that one instead. Returns false if none is maximized or it is the same.
    pub(super) fn maximize_switch(&mut self, id: usize) -> bool {
        let Some(tab) = self.tabs.get_mut(self.active) else { return false };
        if tab.maximized.is_none_or(|m| m == id) || !tab.root.tree.contains(id) {
            return false;
        }
        tab.maximized = Some(id);
        tab.focused = id;
        self.mouse.folded = None;
        self.structure_changed();
        true
    }
}
