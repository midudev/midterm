//! Paleta de comandos: acciones + historial de la shell, con búsqueda difusa.

use crate::i18n::{t, S};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab,
    NewSession,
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
    ToggleStream,
    ToggleStreamKeys,
    Preferences,
    OpenConfig,
    ReloadConfig,
    SelectAll,
    ToggleFullscreen,
    Changes,
    Agents,
    Ports,
    Procs,
    Stats,
    JumpAgent,
    Quit,
}

pub const ACTIONS: &[(Action, S, &str)] = &[
    (Action::NewSession, S::ActNewSession, "⇧⌘T"),
    (Action::NewTab, S::ActNewTab, "⌘T"),
    (Action::SplitRight, S::ActSplitRight, "⌘D"),
    (Action::SplitDown, S::ActSplitDown, "⇧⌘D"),
    (Action::Find, S::ActFind, "⌘F"),
    (Action::Changes, S::ActChanges, "⌘E"),
    (Action::Agents, S::ActAgents, "⇧⌘A"),
    (Action::Ports, S::ActPorts, "⇧⌘L"),
    (Action::Procs, S::ActProcs, "⇧⌘M"),
    (Action::Stats, S::ActStats, "⇧⌘U"),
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
    (Action::ToggleStream, S::ActToggleStream, ""),
    (Action::ToggleStreamKeys, S::ActToggleStreamKeys, ""),
    (Action::SelectAll, S::ActSelectAll, "⌘A"),
    (Action::ToggleFullscreen, S::ActToggleFullscreen, "⌃⌘F"),
    (Action::Preferences, S::ActPreferences, "⌘,"),
    (Action::OpenConfig, S::ActOpenConfig, "⌥⌘,"),
    (Action::ReloadConfig, S::ActReloadConfig, ""),
    (Action::Quit, S::ActQuit, "⌘Q"),
];

#[derive(Clone, Debug)]
pub enum Item {
    Action { action: Action, label: &'static str, hint: &'static str },
    History(String),
}

impl Item {
    pub fn label(&self) -> &str {
        match self {
            Self::Action { label, .. } => label,
            Self::History(cmd) => cmd,
        }
    }

    pub fn hint(&self) -> &'static str {
        match self {
            Self::Action { hint, .. } => hint,
            Self::History(_) => t(S::PaletteHistoryHint),
        }
    }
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
            .map(|(action, label, hint)| Item::Action { action: *action, label: t(*label), hint })
            .collect();
        items.extend(load_history(3000).into_iter().map(Item::History));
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
pub struct Fuzzy(Vec<char>);

impl Fuzzy {
    pub fn new(query: &str) -> Self {
        Self(query.chars().flat_map(char::to_lowercase).filter(|c| !c.is_whitespace()).collect())
    }

    pub fn score(&self, text: &str) -> Option<i32> {
        let mut query = self.0.iter();
        let Some(mut want) = query.next() else { return Some(0) };
        let mut score = 0;
        let mut last = None;
        let mut prev = ' ';
        let mut chars = text.chars().enumerate();
        while let Some((i, c)) = chars.next() {
            let lower = if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) };
            if lower == *want {
                score += 2;
                if last == Some(i.wrapping_sub(1)) {
                    score += 6;
                }
                if " /-_.:".contains(prev) {
                    score += 8;
                }
                if let Some(l) = last {
                    score -= ((i - l - 1) as i32).min(5);
                }
                let Some(next) = query.next() else {
                    let len = i + 1 + chars.count();
                    return Some(score - len as i32 / 16);
                };
                want = next;
                last = Some(i);
            }
            prev = c;
        }
        None
    }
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
    candidates.iter().find_map(|p| recent_file(p, limit).ok()).unwrap_or_default()
}

/// Prueba primero con el final. Un historial lleno de duplicados puede necesitar entradas mucho
/// más antiguas: en ese caso se lee entero y se conserva exactamente el mismo resultado.
fn recent_file(path: &std::path::Path, limit: usize) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    let len = file.metadata().map_or(0, |m| m.len());
    if len > TAIL && file.seek(SeekFrom::Start(len - TAIL)).is_ok() {
        file.read_to_end(&mut bytes)?;
        // Empieza tras una entrada completa. Los dos bytes anteriores al LF (o CRLF)
        // permiten saber que el último es literal, incluso si el corte cayó dentro de un
        // escape 0x83 de zsh. Un LF tras una barra continúa la misma entrada.
        let boundary = memchr::memchr_iter(b'\n', &bytes).find(|&i| {
            let prefix = &bytes[..i];
            let line = prefix.strip_suffix(b"\r").unwrap_or(prefix);
            matches!(line, [.., prev, last] if *prev != 0x83 && !matches!(*last, 0x83 | b'\\' | b'\r'))
        });
        if let Some(i) = boundary {
            bytes.drain(..=i);
            crate::history::demetafy(&mut bytes);
            let recent = recent_commands(&String::from_utf8_lossy(&bytes), limit);
            if recent.len() == limit {
                return Ok(recent);
            }
        }
        file.rewind()?;
        bytes.clear();
    }
    file.read_to_end(&mut bytes)?;
    crate::history::demetafy(&mut bytes);
    Ok(recent_commands(&String::from_utf8_lossy(&bytes), limit))
}

fn recent_commands(text: &str, limit: usize) -> Vec<String> {
    let mut lines = text.lines().rev().peekable();
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    while out.len() < limit {
        let Some(mut part) = lines.next() else { break };
        let incomplete = part.ends_with('\\');
        let mut cmd = None;
        let mut multiline = false;
        loop {
            let continued = lines.peek().is_some_and(|l| l.ends_with('\\'));
            if !continued {
                if let Some((_, body)) = part.strip_prefix(": ").and_then(|s| s.split_once(';')) {
                    part = body;
                }
            }
            // Tras recortar los extremos, solo se admite una línea con texto. Así se pueden
            // saltar las continuaciones sin reconstruir una entrada que acabaríamos descartando.
            let value = part.strip_suffix('\\').unwrap_or(part).trim();
            if !value.is_empty() && cmd.replace(value).is_some() {
                multiline = true;
            }
            if !continued {
                break;
            }
            part = lines.next().unwrap();
        }
        if let Some(cmd) = cmd.filter(|_| !incomplete && !multiline) {
            if !cmd.starts_with('#') && cmd.len() <= 500 && seen.insert(cmd) {
                out.push(cmd.to_owned());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_unique_complete_commands() {
        let text = concat!(
            ": 1:0;old\r\n# comment\nold\n",
            ": 2:0;two\\\nlines\n",
            "\\\n  single  \\\n\n",
            ": 3:0;old\nlast\\"
        );
        assert_eq!(recent_commands(text, 8), ["old", "single"]);
        assert_eq!(recent_commands(text, 1), ["old"]);
        assert!(recent_commands(text, 0).is_empty());
    }

    #[test]
    fn large_history_keeps_complete_entries_and_finds_older_duplicates() {
        let path = std::env::temp_dir().join(format!("midterm-palette-history-{}", std::process::id()));
        let mut bytes = b"oldest\r\nprevious\r\n".to_vec();
        bytes.extend(b"echo duplicate\r\n".repeat(20_000));
        // 0x83 seguido de "|" representa una barra. Ni esta línea ni su continuación
        // pueden convertirse en comandos independientes.
        bytes.extend_from_slice(b"continued\x83|\r\nbody\r\nrecent\r\n");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(recent_file(&path, 2).unwrap(), ["recent", "echo duplicate"]);
        assert_eq!(recent_file(&path, 4).unwrap(), ["recent", "echo duplicate", "previous", "oldest"]);
        // La ventana de 256 KiB arranca en mitad del primer comando. Su continuación
        // («fragmento») tampoco debe aparecer cuando toca buscar más atrás.
        let mut tail = b"abc\x83|\r\nfragmento\r\n".to_vec();
        tail.push(b'#');
        tail.resize(256 * 1024 - b"\nlast\n".len(), b'x');
        tail.extend_from_slice(b"\nlast\n");
        let mut bytes = b"old\nstart".to_vec();
        bytes.extend(tail);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(recent_file(&path, 2).unwrap(), ["last", "old"]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn fuzzy_ranks_word_starts() {
        assert!(Fuzzy::new("nt").score("New tab").unwrap() > Fuzzy::new("nt").score("Next pane").unwrap_or(-100));
        assert!(Fuzzy::new("xyz").score("New tab").is_none());
        assert!(Fuzzy::new("git st").score("git status").is_some());
    }
}
