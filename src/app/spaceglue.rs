//! Space tabs: each `Tab` is a workspace with its own set of cards (agents, terminals, browser,
//! and smart panes). Each tab displays the agent logos and/or terminal icon present in the space
//! along with the names of the projects used inside it.

use super::*;
use crate::agents::Agent;
use crate::draw::{SpaceIcon, TabInfo};
use crate::icons::Icon;

/// Build the icon list and project label for a space from its panes.
fn summarize_space(
    agents: Vec<Agent>,
    has_terminal: bool,
    projects: Vec<String>,
    fallback_icon: Option<Icon>,
    fallback_label: Option<String>,
    empty_label: &str,
) -> (Vec<SpaceIcon>, String) {
    let mut icons: Vec<SpaceIcon> = agents.into_iter().map(SpaceIcon::Agent).collect();
    if has_terminal {
        icons.push(SpaceIcon::Icon(Icon::Terminal));
    }
    if icons.is_empty() {
        icons.push(SpaceIcon::Icon(fallback_icon.unwrap_or(Icon::Bot)));
    }
    let label = if !projects.is_empty() {
        projects.join(" · ")
    } else if let Some(fb) = fallback_label {
        fb
    } else {
        empty_label.to_string()
    };
    (icons, label)
}

/// Align tabs with cards until they reach the fixed sidebar toggle button.
/// When dragging the border further, the tab strip stays at its collapsed-sidebar position.
fn tabs_start(side: f32, toggle: Rect, scale: f32) -> f32 {
    let cards = side + (floatglue::CARD_MARGIN_PT * scale).round();
    let controls = toggle.x + toggle.w + (6.0 * scale).round();
    cards.max(controls).round()
}

impl App {
    pub(super) fn space_bar_inset(&self) -> f32 {
        let inset = self.bar_inset();
        let side = self.sidebar_width();
        let Some(g) = &self.gfx else { return side.max(inset) };
        let t = crate::sidebar::toggle_rect(&g.fonts, g.scale, inset);
        tabs_start(side, t, g.scale)
    }

    /// Summary of all spaces in the current window for rendering in the top bar.
    pub(super) fn space_infos(&self) -> Vec<TabInfo> {
        (0..self.tabs.len()).filter_map(|i| self.space_info(i)).collect()
    }

    fn space_info(&self, i: usize) -> Option<TabInfo> {
        let t = self.tabs.get(i)?;
        // Visit order: the focused pane goes first so its agent and project lead.
        let mut ids = Vec::new();
        ids.push(t.focused);
        t.root.visit_panes(&mut |id| {
            if id != t.focused {
                ids.push(id);
            }
        });

        let mut agents: Vec<Agent> = Vec::new();
        let mut has_terminal = false;
        let mut projects: Vec<String> = Vec::new();
        let mut status = Activity::default();
        let mut fallback_icon: Option<Icon> = None;
        let mut fallback_label: Option<String> = None;

        for id in ids {
            if self.homes.contains_key(&id) {
                continue;
            }
            if let Some(p) = self.panes.get(&id) {
                status = status.max(p.activity());
                if let Some(a) = p.agent {
                    if !agents.contains(&a) {
                        agents.push(a);
                    }
                } else {
                    has_terminal = true;
                }
                let proj = if !p.cwd_label.is_empty() { p.cwd_label.as_str() } else { p.shell_name.as_str() };
                if !proj.is_empty() && !projects.iter().any(|existing| existing == proj) {
                    projects.push(proj.to_string());
                }
            } else if let Some(w) = self.webs.get(&id) {
                fallback_icon.get_or_insert(Icon::Globe);
                fallback_label.get_or_insert_with(|| w.label());
            } else if let Some(s) = self.smart.get(&id) {
                fallback_icon.get_or_insert_with(|| s.kind.icon());
                fallback_label.get_or_insert_with(|| s.kind.title().to_string());
            }
        }

        let empty = i18n::t(S::SpaceEmpty);
        let (icons, auto_label) = summarize_space(agents, has_terminal, projects, fallback_icon, fallback_label, empty);
        let base_label = t.custom_name.clone().unwrap_or(auto_label);
        let label = if t.broadcast { format!("⇄ {base_label}") } else { base_label };
        Some(TabInfo { key: t.uid, label, active: i == self.active, activity: t.activity, status, icons })
    }

    /// Open a new space (on the start screen if configured, or with a terminal) and switch to it.
    pub(super) fn new_space(&mut self, cwd: Option<PathBuf>) {
        let cwd = cwd.or_else(|| self.term_pane().and_then(|p| p.cwd()));
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let Some(id) = self.spawn_pane(cwd, dims) else { return };
        if homeglue::at_start(self.cfg.start_screen) {
            self.attach_home(id);
        }
        self.animate_space(self.tabs.len());
        self.tabs.push(Tab::new(Node::leaf(id).into(), id, None));
        self.active = self.tabs.len() - 1;
        self.stats = None;
        self.structure_changed();
    }

    /// Switch to space `i` and clear any unseen completion activity indicator.
    pub(super) fn select_tab(&mut self, i: usize) {
        if i < self.tabs.len() && (i != self.active || self.stats.is_some()) {
            self.animate_space(i);
            self.active = i;
            if let Some(t) = self.tabs.get_mut(i) {
                t.activity = None;
            }
            self.stats = None;
            self.structure_changed();
        }
    }

    /// The tab was already activated on press. Moving it preserves all of its panes and focus.
    pub(super) fn finish_tab_drag(&mut self, commit: bool) -> bool {
        if !self.space_motion.pressed() {
            return false;
        }
        let target = match (&self.layout.bar, self.tabs.get(self.active)) {
            (Some(bar), Some(tab)) if commit => self.space_motion.release(bar, self.active, tab.uid),
            _ => {
                self.space_motion.cancel();
                None
            },
        };
        if let Some(to) = target.filter(|&i| i != self.active && i < self.tabs.len()) {
            let tab = self.tabs.remove(self.active);
            self.tabs.insert(to, tab);
            self.active = to;
            self.space_marquees.clear();
            self.relayout();
        }
        if self.mouse.outside {
            self.set_cursor_icon(CursorIcon::Default);
        } else {
            let (x, y) = self.mouse.pos;
            self.on_mouse_move(x, y);
        }
        self.redraw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_sidebar_keeps_tabs_clear_of_window_controls() {
        for scale in [1.0, 1.5, 2.0] {
            let toggle = Rect::new(78.0 * scale, 4.0 * scale, 30.0 * scale, 30.0 * scale);
            let closed = tabs_start(0.0, toggle, scale);
            assert_eq!(closed, 114.0 * scale);
            assert_eq!(tabs_start(55.0 * scale, toggle, scale), closed);
            let mut last = closed;
            for px in 1..=(288.0 * scale) as u32 {
                let start = tabs_start(px as f32, toggle, scale);
                assert!((last..=last + 1.0).contains(&start));
                last = start;
            }
            assert_eq!(last, 300.0 * scale);
        }
    }

    #[test]
    fn summarizes_agents_terminal_and_projects() {
        let (icons, label) = summarize_space(
            vec![Agent::Claude, Agent::Antigravity],
            false,
            vec!["midterm".into()],
            None,
            None,
            "Nuevo espacio",
        );
        assert_eq!(icons, vec![SpaceIcon::Agent(Agent::Claude), SpaceIcon::Agent(Agent::Antigravity)]);
        assert_eq!(label, "midterm");

        // Mix of agent and terminal + multiple projects.
        let (icons, label) = summarize_space(
            vec![Agent::Codex],
            true,
            vec!["midterm".into(), "web".into()],
            None,
            None,
            "Nuevo espacio",
        );
        assert_eq!(icons, vec![SpaceIcon::Agent(Agent::Codex), SpaceIcon::Icon(Icon::Terminal)]);
        assert_eq!(label, "midterm · web");

        // Terminal only, no agents.
        let (icons, label) = summarize_space(vec![], true, vec!["dotfiles".into()], None, None, "Nuevo espacio");
        assert_eq!(icons, vec![SpaceIcon::Icon(Icon::Terminal)]);
        assert_eq!(label, "dotfiles");

        // Empty space on the start screen.
        let (icons, label) = summarize_space(vec![], false, vec![], None, None, "Nuevo espacio");
        assert_eq!(icons, vec![SpaceIcon::Icon(Icon::Bot)]);
        assert_eq!(label, "Nuevo espacio");
    }
}
