//! Ampliar un panel (⇧⌘↩): llena la pestaña y los demás se quedan plegados en tiras a sus
//! lados, con su nombre, su logo y su actividad. Un clic en una tira (o `⌘⌥` + flechas, `⌘]`)
//! amplía esa en su lugar; ⇧⌘↩ otra vez, dividir o igualar los paneles lo restaura. El árbol de
//! la pestaña no cambia (ver `Node::layout_maximized`).

use super::*;

impl App {
    /// El panel ampliado de la pestaña activa, si hay uno.
    pub(super) fn maximized_here(&self) -> Option<usize> {
        self.tabs.get(self.active).and_then(|t| t.maximized)
    }

    /// Amplía el panel con el foco o, si ya hay uno ampliado, restaura la pestaña. Con un solo
    /// panel no hay nada que ampliar.
    pub(super) fn toggle_maximize(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let id = tab.maximized.unwrap_or(tab.focused);
        self.toggle_maximize_pane(id);
    }

    /// Amplía el panel `id` o, si ya estaba ampliado, restaura la pestaña.
    pub(super) fn toggle_maximize_pane(&mut self, id: usize) {
        let Some(tab) = self.tabs.get_mut(self.active) else { return };
        if tab.maximized == Some(id) {
            tab.maximized = None;
        } else {
            // Uno que flota no se amplía: ya va encima de todo.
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

    /// Con un panel ampliado, abrir otro (clic en su tira, ir a él con el teclado) lo amplía a él.
    /// false si no hay ninguno ampliado o es ese mismo.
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
