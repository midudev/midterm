//! Paleta de comandos: acciones + historial de la shell, con búsqueda difusa.

use crate::i18n::{t, S};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab,
    NewWindow,
    MoveTabToWindow,
    CloseTab,
    ClosePane,
    SplitRight,
    SplitDown,
    NextTab,
    PrevTab,
    NextPane,
    EqualizePanes,
    Find,
    Clear,
    CopyLastOutput,
    CopyLastCommand,
    RerunLast,
    PrevBlock,
    NextBlock,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleTheme,
    Preferences,
    OpenConfig,
    ReloadConfig,
    SelectAll,
    ToggleFullscreen,
    Changes,
    Agents,
    Ports,
    Procs,
    JumpAgent,
    Quit,
}

pub const ACTIONS: &[(Action, S, &str)] = &[
    (Action::NewTab, S::ActNewTab, "⌘T"),
    (Action::SplitRight, S::ActSplitRight, "⌘D"),
    (Action::SplitDown, S::ActSplitDown, "⇧⌘D"),
    (Action::Find, S::ActFind, "⌘F"),
    (Action::Changes, S::ActChanges, "⌘E"),
    (Action::Agents, S::ActAgents, "⇧⌘A"),
    (Action::Ports, S::ActPorts, "⇧⌘L"),
    (Action::Procs, S::ActProcs, "⇧⌘M"),
    (Action::JumpAgent, S::ActJumpAgent, "⌘J"),
    (Action::CopyLastOutput, S::ActCopyLastOutput, "⇧⌘O"),
    (Action::CopyLastCommand, S::ActCopyLastCommand, ""),
    (Action::RerunLast, S::ActRerunLast, ""),
    (Action::PrevBlock, S::ActPrevBlock, "⌘↑"),
    (Action::NextBlock, S::ActNextBlock, "⌘↓"),
    (Action::Clear, S::ActClear, "⌘K"),
    (Action::NextTab, S::ActNextTab, "⌃⇥"),
    (Action::PrevTab, S::ActPrevTab, "⌃⇧⇥"),
    (Action::NextPane, S::ActNextPane, "⌘]"),
    (Action::EqualizePanes, S::ActEqualizePanes, "⌃⌘0"),
    (Action::ClosePane, S::ActClosePane, "⌘W"),
    (Action::CloseTab, S::ActCloseTab, "⇧⌘W"),
    (Action::NewWindow, S::ActNewWindow, "⌘N"),
    (Action::MoveTabToWindow, S::ActMoveTabToWindow, ""),
    (Action::ZoomIn, S::ActZoomIn, "⌘+"),
    (Action::ZoomOut, S::ActZoomOut, "⌘-"),
    (Action::ZoomReset, S::ActZoomReset, "⌘0"),
    (Action::ToggleTheme, S::ActToggleTheme, ""),
    (Action::SelectAll, S::ActSelectAll, "⌘A"),
    (Action::ToggleFullscreen, S::ActToggleFullscreen, "⌃⌘F"),
    (Action::Preferences, S::ActPreferences, "⌘,"),
    (Action::OpenConfig, S::ActOpenConfig, "⌥⌘,"),
    (Action::ReloadConfig, S::ActReloadConfig, ""),
    (Action::Quit, S::ActQuit, "⌘Q"),
];

#[derive(Clone, Debug)]
pub enum ItemKind {
    Action(Action),
    History(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub kind: ItemKind,
    pub label: String,
    pub hint: String,
}

pub struct Palette {
    pub query: String,
    items: Vec<Item>,
    pub results: Vec<usize>,
    pub selected: usize,
}

impl Palette {
    pub fn new() -> Palette {
        let mut items: Vec<Item> = ACTIONS
            .iter()
            .map(|(a, label, hint)| Item {
                kind: ItemKind::Action(*a),
                label: t(*label).to_string(),
                hint: hint.to_string(),
            })
            .collect();
        for cmd in load_history(3000) {
            items.push(Item {
                kind: ItemKind::History(cmd.clone()),
                label: cmd,
                hint: t(S::PaletteHistoryHint).into(),
            });
        }
        let mut p = Palette { query: String::new(), items, results: Vec::new(), selected: 0 };
        p.refilter();
        p
    }

    pub fn item(&self, i: usize) -> Option<&Item> {
        self.results.get(i).and_then(|&ix| self.items.get(ix))
    }

    pub fn selected_item(&self) -> Option<&Item> {
        self.item(self.selected)
    }

    pub fn refilter(&mut self) {
        self.selected = 0;
        if self.query.trim().is_empty() {
            self.results.clear();
            self.results.extend(0..ACTIONS.len());
            return;
        }
        let q = Fuzzy::new(&self.query);
        let mut scored: Vec<(i32, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                let s = q.score(it.label())?;
                let bonus = if matches!(it, Item::Action { .. }) { 6 } else { 0 };
                Some((s + bonus, i))
            })
            .collect();
        // El desempate por índice conserva el orden original, incluso al descartar los que
        // no caben antes de ordenar.
        let cmp = |a: &(i32, usize), b: &(i32, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
        if scored.len() > 200 {
            scored.select_nth_unstable_by(200, cmp);
            scored.truncate(200);
        }
        crate::sort::by(&mut scored, cmp);
        self.results.clear();
        self.results.extend(scored.into_iter().map(|(_, i)| i));
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.results.is_empty() {
            return;
        }
        let n = self.results.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }
}

/// Coincidencia difusa por subsecuencia. Premia letras consecutivas y comienzos de palabra.
pub fn fuzzy(query: &str, text: &str) -> Option<i32> {
    let q: Vec<char> = query.chars().flat_map(|c| c.to_lowercase()).filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let t: Vec<char> = text.chars().collect();
    let mut qi = 0;
    let mut score = 0;
    let mut last: Option<usize> = None;
    for (i, c) in t.iter().enumerate() {
        if qi == q.len() {
            break;
        }
        let lc = c.to_lowercase().next().unwrap_or(*c);
        if lc == q[qi] {
            score += 2;
            if last == Some(i.wrapping_sub(1)) {
                score += 6;
            }
            let prev = if i == 0 { ' ' } else { t[i - 1] };
            if i == 0 || " /-_.:".contains(prev) {
                score += 8;
            }
            if let Some(l) = last {
                score -= ((i - l - 1) as i32).min(5);
            }
            last = Some(i);
            qi += 1;
        }
    }
    if qi < q.len() {
        return None;
    }
    Some(score - (t.len() as i32 / 16))
}

/// Lee el historial de zsh/bash (lo más reciente primero, sin duplicados).
pub fn load_history(limit: usize) -> Vec<String> {
    let home = crate::config::home_dir();
    let mut candidates = Vec::new();
    if let Some(z) = std::env::var_os("ZDOTDIR") {
        candidates.push(std::path::PathBuf::from(z).join(".zsh_history"));
    }
    candidates.push(home.join(".zsh_history"));
    candidates.push(home.join(".zhistory"));
    candidates.push(home.join(".bash_history"));
    let Some(bytes) = candidates.iter().find_map(|p| std::fs::read(p).ok()) else {
        return Vec::new();
    };
    // zsh "metafica" algunos bytes: 0x83 seguido del byte ^ 0x20.
    let mut raw = Vec::with_capacity(bytes.len());
    let mut it = bytes.into_iter();
    while let Some(b) = it.next() {
        if b == 0x83 {
            if let Some(n) = it.next() {
                raw.push(n ^ 0x20);
            }
        } else {
            raw.push(b);
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let mut entries: Vec<String> = Vec::new();
    let mut pending = String::new();
    for line in text.lines() {
        let line = if pending.is_empty() {
            // Formato extendido: ": 1700000000:0;comando"
            if let Some(rest) = line.strip_prefix(": ") {
                rest.split_once(';').map(|(_, c)| c).unwrap_or(line)
            } else {
                line
            }
        } else {
            line
        };
        if let Some(cont) = line.strip_suffix('\\') {
            pending.push_str(cont);
            pending.push('\n');
            continue;
        }
        pending.push_str(line);
        let cmd = std::mem::take(&mut pending);
        let cmd = cmd.trim();
        if !cmd.is_empty() && !cmd.starts_with('#') {
            entries.push(cmd.to_string());
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for e in entries.into_iter().rev() {
        if out.len() >= limit {
            break;
        }
        if e.contains('\n') || e.len() > 500 {
            continue;
        }
        if seen.insert(e.clone()) {
            out.push(e);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_ranks_word_starts() {
        assert!(fuzzy("nt", "New tab").unwrap() > fuzzy("nt", "Next pane").unwrap_or(-100));
        assert!(fuzzy("xyz", "New tab").is_none());
        assert!(fuzzy("git st", "git status").is_some());
    }
}
