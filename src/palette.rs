//! Command palette: project tasks + actions + shell history, with fuzzy search.

use std::path::Path;

use crate::i18n::{t, S};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTab,
    #[cfg(windows)]
    NewShell(&'static str),
    NewSpace,
    NewSession,
    NewWindow,
    MoveTabToWindow,
    CloseTab,
    ClosePane,
    ReopenClosed,
    SplitRight,
    SplitDown,
    NextTab,
    PrevTab,
    NextPane,
    EqualizePanes,
    MaximizePane,
    FloatPane,
    Find,
    SearchAgents,
    SearchInFiles,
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
    ToggleBroadcast,
    ToggleLigatures,
    ToggleQuake,
    RenameSpace,
    SaveLayout,
    NewWorktree,
    ExportOutput,
    Preferences,
    CheckUpdates,
    OpenConfig,
    ReloadConfig,
    SelectAll,
    ToggleFullscreen,
    Changes,
    Files,
    Agents,
    Ports,
    Procs,
    Stats,
    Remote,
    RevokeRemote,
    JumpAgent,
    QueuePrompt,
    Quit,
}

pub const ACTIONS: &[(Action, S, &str)] = &[
    (Action::NewSpace, S::ActNewSpace, "⌘T"),
    (Action::NewSession, S::ActNewSession, "⇧⌘T"),
    (Action::NewTab, S::ActNewTab, "⌘D"),
    (Action::SplitRight, S::ActSplitRight, "⌥⌘D"),
    (Action::SplitDown, S::ActSplitDown, "⇧⌘D"),
    (Action::Find, S::ActFind, "⌘F"),
    (Action::SearchAgents, S::ActSearchAgents, "⇧⌘F"),
    (Action::SearchInFiles, S::ActSearchInFiles, "⇧⌘G"),
    (Action::Changes, S::ActChanges, "⌘E"),
    (Action::Files, S::ActFiles, "⇧⌘E"),
    (Action::Agents, S::ActAgents, "⇧⌘A"),
    (Action::Ports, S::ActPorts, "⇧⌘L"),
    (Action::Procs, S::ActProcs, "⇧⌘M"),
    (Action::Stats, S::ActStats, "⇧⌘U"),
    (Action::Remote, S::ActRemote, ""),
    (Action::RevokeRemote, S::ActRevokeRemote, ""),
    (Action::JumpAgent, S::ActJumpAgent, "⌘J"),
    (Action::QueuePrompt, S::ActQueuePrompt, "⇧⌘Q"),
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
    (Action::MaximizePane, S::ActMaximizePane, "⇧⌘↩"),
    (Action::FloatPane, S::ActFloatPane, "⌥⌘F"),
    (Action::ClosePane, S::ActClosePane, "⌘W"),
    (Action::CloseTab, S::ActCloseTab, "⇧⌘W"),
    (Action::ReopenClosed, S::ActReopenClosed, "⌘Z"),
    (Action::NewWindow, S::ActNewWindow, "⌘N"),
    (Action::MoveTabToWindow, S::ActMoveTabToWindow, ""),
    (Action::ZoomIn, S::ActZoomIn, "⌘+"),
    (Action::ZoomOut, S::ActZoomOut, "⌘-"),
    (Action::ZoomReset, S::ActZoomReset, "⌘0"),
    (Action::ToggleTheme, S::ActToggleTheme, ""),
    (Action::ToggleStream, S::ActToggleStream, ""),
    (Action::ToggleStreamKeys, S::ActToggleStreamKeys, ""),
    (Action::ToggleBroadcast, S::ActToggleBroadcast, "⌥⇧⌘B"),
    #[cfg(target_os = "macos")]
    (Action::ToggleLigatures, S::ActToggleLigatures, ""),
    #[cfg(target_os = "macos")]
    (Action::ToggleQuake, S::ActToggleQuake, ""),
    (Action::RenameSpace, S::ActRenameSpace, ""),
    (Action::SaveLayout, S::ActSaveLayout, ""),
    (Action::NewWorktree, S::ActNewWorktree, ""),
    (Action::ExportOutput, S::ActExportOutput, ""),
    (Action::SelectAll, S::ActSelectAll, "⌘A"),
    (Action::ToggleFullscreen, S::ActToggleFullscreen, "⌃⌘F"),
    (Action::Preferences, S::ActPreferences, "⌘,"),
    (Action::CheckUpdates, S::ActCheckUpdates, ""),
    (Action::OpenConfig, S::ActOpenConfig, "⌥⌘,"),
    (Action::ReloadConfig, S::ActReloadConfig, ""),
    (Action::Quit, S::ActQuit, "⌘Q"),
];

/// An executable task discovered in the project directory (`package.json`, `Makefile`,
/// `justfile`, or Cargo aliases).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectTask {
    /// Short task name (`dev`, `build`, `test`…).
    pub name: String,
    /// Runner that executes it (`pnpm`, `npm`, `yarn`, `bun`, `make`, `just`, `cargo`).
    pub runner: &'static str,
    /// Full command to run in the shell (`pnpm dev`, `make build`…).
    pub command: String,
    /// Optional hint (script body or alias expansion).
    pub detail: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Item {
    Task(ProjectTask),
    Layout(crate::layouts::SavedLayout),
    Worktree(crate::worktree::Worktree),
    Snippet(crate::config::Snippet),
    Ssh(crate::ssh::SshHost),
    Action { action: Action, label: &'static str, hint: String },
    History(String),
}

impl Item {
    pub fn label(&self) -> &str {
        match self {
            Self::Task(task) => &task.name,
            Self::Layout(layout) => &layout.name,
            Self::Worktree(wt) => wt.branch.as_deref().unwrap_or(&wt.head),
            Self::Snippet(sn) => &sn.name,
            Self::Ssh(host) => &host.alias,
            Self::Action { label, .. } => label,
            Self::History(cmd) => cmd,
        }
    }

    pub fn hint(&self) -> &str {
        match self {
            Self::Task(task) => task.detail.as_deref().unwrap_or(&task.command),
            Self::Layout(_) => t(S::LayoutHint),
            Self::Worktree(_) => t(S::WorktreeHint),
            Self::Snippet(sn) => sn.description.as_deref().unwrap_or(t(S::SnippetHint)),
            Self::Ssh(_) => t(S::SshHint),
            Self::Action { hint, .. } => hint,
            Self::History(_) => t(S::PaletteHistoryHint),
        }
    }

    pub fn is_task(&self) -> bool {
        matches!(self, Self::Task(_))
    }
}

pub struct Palette {
    pub query: String,
    items: Vec<Item>,
    default_count: usize,
    pub results: Vec<usize>,
    pub selected: usize,
    /// When it was opened (enters with `anim::opening`).
    pub opened: std::time::Instant,
}

impl Palette {
    #[cfg(test)]
    pub fn new(cwd: Option<&Path>, remote_on: bool, shell: &str) -> Palette {
        Self::with_extras(cwd, remote_on, shell, &std::collections::BTreeMap::new(), &[])
    }

    pub fn with_extras(
        cwd: Option<&Path>,
        remote_on: bool,
        shell: &str,
        keybindings: &std::collections::BTreeMap<String, String>,
        snippets: &[crate::config::Snippet],
    ) -> Palette {
        let tasks = cwd.map(|c| load_project_tasks_for_shell(c, shell)).unwrap_or_default();
        let mut items: Vec<Item> = tasks.into_iter().map(Item::Task).collect();
        for sn in snippets {
            if !sn.name.is_empty() && !sn.command.is_empty() {
                items.push(Item::Snippet(sn.clone()));
            }
        }
        if cwd.is_some() {
            for layout in crate::layouts::load_all() {
                items.push(Item::Layout(layout));
            }
        }
        if let Some(dir) = cwd {
            if let Ok(wts) = crate::worktree::list(dir) {
                if wts.len() > 1 {
                    for wt in wts {
                        items.push(Item::Worktree(wt));
                    }
                }
            }
        }
        items.extend(ACTIONS.iter().filter(|(action, _, _)| remote_on || *action != Action::RevokeRemote).map(
            |(action, label, hint)| Item::Action {
                action: *action,
                label: t(*label),
                hint: crate::keybindings::hint_for(keybindings, *action).unwrap_or_else(|| (*hint).to_string()),
            },
        ));
        #[cfg(windows)]
        for (shell, label) in [
            ("pwsh", "PowerShell 7"),
            ("powershell", "Windows PowerShell"),
            ("cmd", "CMD"),
            ("git-bash", "Git Bash"),
            ("wsl", "WSL"),
        ] {
            if crate::pane::windows::resolve(shell).is_ok() {
                items.push(Item::Action { action: Action::NewShell(shell), label, hint: t(S::ActNewTab).to_string() });
            }
        }
        let default_count = items.len();
        for host in crate::ssh::load_hosts() {
            items.push(Item::Ssh(host));
        }
        items.extend(load_history(shell, 3000).into_iter().map(Item::History));
        let opened = std::time::Instant::now();
        let mut p = Palette { query: String::new(), items, default_count, results: Vec::new(), selected: 0, opened };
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
            self.results.extend(0..self.default_count);
            return;
        }
        let q = Fuzzy::new(&self.query);
        let mut task_scored: Vec<(i32, usize)> = Vec::new();
        let mut other_scored: Vec<(i32, usize)> = Vec::new();
        for (i, it) in self.items.iter().enumerate() {
            match it {
                Item::Task(task) => {
                    // Match by name, full command, or script body (prioritizing the name).
                    let name_s = q.score(&task.name).map(|s| s + 10);
                    let cmd_s = q.score(&task.command).map(|s| s + 4);
                    let det_s = task.detail.as_deref().and_then(|d| q.score(d));
                    if let Some(best) = [name_s, cmd_s, det_s].into_iter().flatten().max() {
                        task_scored.push((best, i));
                    }
                },
                Item::Layout(layout) => {
                    if let Some(s) = q.score(&layout.name) {
                        other_scored.push((s + 8, i));
                    }
                },
                Item::Worktree(wt) => {
                    let name = wt.branch.as_deref().unwrap_or(&wt.head);
                    if let Some(s) = q.score(name).or_else(|| q.score(&wt.path.to_string_lossy())) {
                        other_scored.push((s + 7, i));
                    }
                },
                Item::Snippet(sn) => {
                    if let Some(s) = q.score(&sn.name).or_else(|| q.score(&sn.command)) {
                        other_scored.push((s + 8, i));
                    }
                },
                Item::Ssh(host) => {
                    let detail = host.detail();
                    if let Some(s) = q.score(&host.alias).or_else(|| q.score(&detail)) {
                        other_scored.push((s + 5, i));
                    }
                },
                Item::Action { label, .. } => {
                    if let Some(s) = q.score(label) {
                        other_scored.push((s + 6, i));
                    }
                },
                Item::History(cmd) => {
                    if let Some(s) = q.score(cmd) {
                        other_scored.push((s, i));
                    }
                },
            }
        }
        // Breaking ties by index preserves the original order, even when dropping excess items
        // before sorting. Project tasks always come first and stay grouped separately.
        let cmp = |a: &(i32, usize), b: &(i32, usize)| b.0.cmp(&a.0).then(a.1.cmp(&b.1));
        crate::sort::by(&mut task_scored, cmp);
        if other_scored.len() > 200 {
            other_scored.select_nth_unstable_by(200, cmp);
            other_scored.truncate(200);
        }
        crate::sort::by(&mut other_scored, cmp);
        self.results.clear();
        self.results.extend(task_scored.into_iter().map(|(_, i)| i));
        self.results.extend(other_scored.into_iter().map(|(_, i)| i));
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.results.is_empty() {
            return;
        }
        let n = self.results.len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(n)) as usize;
    }
}

/// Subsequence fuzzy matching. Rewards consecutive letters and word starts.
pub struct Fuzzy(Vec<char>);

impl Fuzzy {
    pub fn new(query: &str) -> Self {
        Self(query.chars().flat_map(char::to_lowercase).filter(|c| !c.is_whitespace()).collect())
    }

    pub fn score(&self, text: &str) -> Option<i32> {
        if text.is_ascii() {
            self.score_chars(text.bytes().map(char::from))
        } else {
            self.score_chars(text.chars())
        }
    }

    fn score_chars(&self, text: impl Iterator<Item = char>) -> Option<i32> {
        let mut query = self.0.iter();
        let Some(mut want) = query.next() else { return Some(0) };
        let mut score = 0;
        let mut last = None;
        let mut prev = ' ';
        let mut chars = text.enumerate();
        while let Some((i, c)) = chars.next() {
            let lower = if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) };
            if lower == *want {
                score += 2;
                if last == Some(i.wrapping_sub(1)) {
                    score += 6;
                }
                if matches!(prev, ' ' | '/' | '-' | '_' | '.' | ':') {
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

/// Reads zsh/bash history (most recent first, deduplicated).
#[cfg(unix)]
fn load_history(_shell: &str, limit: usize) -> Vec<String> {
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

/// Do not mix PowerShell commands with Bash, CMD, or a WSL distribution.
#[cfg(windows)]
fn load_history(shell: &str, limit: usize) -> Vec<String> {
    match shell {
        "bash" => recent_file(&crate::config::home_dir().join(".bash_history"), limit).unwrap_or_default(),
        "pwsh" | "powershell" => std::env::var_os("APPDATA")
            .map(std::path::PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .and_then(|dir| {
                let file = dir.join(r"Microsoft\Windows\PowerShell\PSReadLine\ConsoleHost_history.txt");
                powershell_history(&file, limit).ok()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

#[cfg(any(windows, test))]
fn powershell_history(path: &Path, limit: usize) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 512 * 1024;
    let mut file = std::fs::File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(TAIL);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(TAIL).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    // PSReadLine ends each line continued onto the next with a backtick.
    // Discard the entire entry if the cutoff falls in the middle.
    let mut skip = offset != 0;
    let mut complete = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let continued = line.ends_with('`');
        if !skip && !continued && !line.starts_with([' ', '#']) && !line.contains(char::is_control) {
            let cmd = line.trim();
            if !cmd.is_empty() && cmd.len() <= 500 {
                complete.push(cmd);
            }
        }
        skip = continued;
    }
    let mut seen = std::collections::HashSet::new();
    Ok(complete.into_iter().rev().filter(|cmd| seen.insert(*cmd)).take(limit).map(str::to_owned).collect())
}

/// Try reading just the tail first. A history full of duplicates may need much older entries:
/// in that case read the entire file and preserve the exact same result.
fn recent_file(path: &std::path::Path, limit: usize) -> std::io::Result<Vec<String>> {
    use std::io::{Read, Seek, SeekFrom};
    const TAIL: u64 = 256 * 1024;
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    let len = file.metadata().map_or(0, |m| m.len());
    if len > TAIL && file.seek(SeekFrom::Start(len - TAIL)).is_ok() {
        file.read_to_end(&mut bytes)?;
        // Start after a complete entry. The two bytes before LF (or CRLF) tell us the last
        // byte is literal, even if the cutoff landed inside a zsh 0x83 escape. An LF after
        // a backslash continues the same entry.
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
            // After trimming the ends, only a single non-empty line is allowed. This lets us
            // skip continuations without rebuilding an entry we would discard anyway.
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

// ───────────────────────── Project tasks ─────────────────────────

const MAX_TASKS: usize = 100;
const MAX_TASK_FILE: u64 = 512 * 1024;

/// Reads tasks from the active directory without spawning processes:
/// `package.json` (scripts), `Makefile`, `justfile`, and Cargo `[alias]` entries.
#[cfg(test)]
fn load_project_tasks(cwd: &Path) -> Vec<ProjectTask> {
    load_project_tasks_for_shell(cwd, "")
}

fn load_project_tasks_for_shell(cwd: &Path, shell: &str) -> Vec<ProjectTask> {
    let mut out = Vec::new();
    load_package_json(cwd, shell, &mut out);
    load_makefile(cwd, shell, &mut out);
    load_justfile(cwd, shell, &mut out);
    load_cargo_aliases(cwd, shell, &mut out);
    out.truncate(MAX_TASKS);
    out
}

fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_TASK_FILE {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn detect_js_runner(cwd: &Path, pkg: &serde_json::Value) -> (&'static str, &'static str) {
    if let Some(pm) = pkg.get("packageManager").and_then(|v| v.as_str()) {
        if pm.starts_with("bun@") || pm == "bun" {
            return ("bun", "bun run");
        }
        if pm.starts_with("pnpm@") || pm == "pnpm" {
            return ("pnpm", "pnpm");
        }
        if pm.starts_with("yarn@") || pm == "yarn" {
            return ("yarn", "yarn");
        }
    }
    // Look for a lockfile in cwd and up to 2 parent directories (monorepos).
    for dir in cwd.ancestors().take(3) {
        if dir.join("bun.lock").exists() || dir.join("bun.lockb").exists() {
            return ("bun", "bun run");
        }
        if dir.join("pnpm-lock.yaml").exists() {
            return ("pnpm", "pnpm");
        }
        if dir.join("yarn.lock").exists() {
            return ("yarn", "yarn");
        }
        if dir.join("package-lock.json").exists() {
            return ("npm", "npm run");
        }
    }
    ("npm", "npm run")
}

fn load_package_json(cwd: &Path, shell: &str, out: &mut Vec<ProjectTask>) {
    let Some(text) = read_small(&cwd.join("package.json")) else { return };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let Some(scripts) = val.get("scripts").and_then(|v| v.as_object()) else { return };
    let (runner, prefix) = detect_js_runner(cwd, &val);
    for (name, body) in scripts {
        let Some(body) = body.as_str() else { continue };
        let Some(arg) = shell_arg(name, shell) else { continue };
        let body = body.trim();
        let command = if name.starts_with('-') { format!("{prefix} -- {arg}") } else { format!("{prefix} {arg}") };
        out.push(ProjectTask {
            name: name.clone(),
            runner,
            command,
            detail: (!body.is_empty()).then(|| body.to_owned()),
        });
    }
}

fn load_makefile(cwd: &Path, shell: &str, out: &mut Vec<ProjectTask>) {
    let text = ["Makefile", "makefile", "GNUmakefile"].iter().find_map(|f| read_small(&cwd.join(f)));
    let Some(text) = text else { return };
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with([' ', '\t', '#', '.']) {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once(':') else { continue };
        if rhs.starts_with('=') {
            continue;
        }
        let target = lhs.trim();
        if target.is_empty()
            || target.starts_with('-')
            || target.contains([' ', '\t', '$', '%', '/', '='])
            || !target.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        {
            continue;
        }
        let Some(arg) = shell_arg(target, shell) else { continue };
        if seen.insert(target.to_owned()) {
            out.push(ProjectTask {
                name: target.to_owned(),
                runner: "make",
                command: format!("make {arg}"),
                detail: None,
            });
        }
    }
}

fn load_justfile(cwd: &Path, shell: &str, out: &mut Vec<ProjectTask>) {
    let text = ["justfile", "Justfile", ".justfile"].iter().find_map(|f| read_small(&cwd.join(f)));
    let Some(text) = text else { return };
    let mut seen = std::collections::HashSet::new();
    for line in text.lines() {
        if line.is_empty() || line.starts_with([' ', '\t', '#', '@', '[']) {
            continue;
        }
        if line.starts_with("set ")
            || line.starts_with("export ")
            || line.starts_with("alias ")
            || line.starts_with("import ")
            || line.starts_with("mod ")
        {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once(':') else { continue };
        if rhs.starts_with('=') {
            continue;
        }
        let name = lhs.split_whitespace().next().unwrap_or("");
        if name.is_empty()
            || name.starts_with(['_', '-'])
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
        {
            continue;
        }
        let Some(arg) = shell_arg(name, shell) else { continue };
        if seen.insert(name.to_owned()) {
            out.push(ProjectTask {
                name: name.to_owned(),
                runner: "just",
                command: format!("just {arg}"),
                detail: None,
            });
        }
    }
}

fn load_cargo_aliases(cwd: &Path, shell: &str, out: &mut Vec<ProjectTask>) {
    let mut seen = std::collections::HashSet::new();
    let candidates = [cwd.join(".cargo/config.toml"), cwd.join(".cargo/config"), cwd.join("Cargo.toml")];
    for path in &candidates {
        let Some(text) = read_small(path) else { continue };
        let Ok(val) = toml::from_str::<toml::Table>(&text) else { continue };
        let Some(aliases) = val.get("alias").and_then(|v| v.as_table()) else { continue };
        for (name, expansion) in aliases {
            if name.starts_with('-') {
                continue;
            }
            let Some(arg) = shell_arg(name, shell) else { continue };
            if !seen.insert(name.clone()) {
                continue;
            }
            let detail = match expansion {
                toml::Value::String(s) => Some(s.clone()),
                toml::Value::Array(arr) => {
                    let parts: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                    (!parts.is_empty()).then(|| parts.join(" "))
                },
                _ => None,
            };
            out.push(ProjectTask { name: name.clone(), runner: "cargo", command: format!("cargo {arg}"), detail });
        }
    }
}

fn shell_arg(s: &str, _shell: &str) -> Option<String> {
    if s.is_empty() || s.contains(char::is_control) {
        return None;
    }
    #[cfg(windows)]
    if matches!(_shell, "pwsh" | "powershell" | "cmd") {
        return crate::pane::windows::argument(_shell, s);
    }
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "._-:/@+=".contains(c)) {
        Some(s.to_owned())
    } else {
        Some(format!("'{}'", s.replace('\'', "'\\''")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powershell_palette_excludes_multiline_private_and_control_entries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ConsoleHost_history.txt");
        let text = concat!(
            "\u{feff}Get-ChildItem C:\\\r\n",
            "git status\r\nif ($true) {`\r\n  echo one`\r\n}\r\n",
            " hidden\r\n# comment\r\nClear-Host\x1b[A\r\ngit status\r\necho unfinished`"
        );
        std::fs::write(&path, text).unwrap();
        assert_eq!(powershell_history(&path, 8).unwrap(), ["git status", r"Get-ChildItem C:\"]);
        assert_eq!(powershell_history(&path, 1).unwrap(), ["git status"]);
        let text = "a".repeat(530_000) + "`\r\ncontinuation\r\nGet-Date\r\n";
        std::fs::write(&path, text).unwrap();
        assert_eq!(powershell_history(&path, 8).unwrap(), ["Get-Date"]);
    }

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
        // 0x83 followed by "|" represents a backslash. Neither this line nor its continuation
        // should turn into standalone commands.
        bytes.extend_from_slice(b"continued\x83|\r\nbody\r\nrecent\r\n");
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(recent_file(&path, 2).unwrap(), ["recent", "echo duplicate"]);
        assert_eq!(recent_file(&path, 4).unwrap(), ["recent", "echo duplicate", "previous", "oldest"]);
        // The 256 KiB window starts in the middle of the first command. Its continuation
        // ("fragmento") must not appear either when we fall back to reading further back.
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

    #[test]
    #[cfg(windows)]
    fn installed_windows_shells_are_searchable() {
        for (query, shell) in [("cmd", "cmd"), ("Windows PowerShell", "powershell")] {
            let mut palette = Palette::new(None, false, "");
            palette.query = query.to_string();
            palette.refilter();
            assert!(palette.results.iter().any(|&i| matches!(
                palette.items[i], Item::Action { action: Action::NewShell(s), .. } if s == shell
            )));
        }
    }

    #[test]
    fn revoke_is_searchable_only_while_remote_control_is_on() {
        for on in [false, true] {
            let mut palette = Palette::new(None, on, "");
            assert!(palette.results.iter().all(|&i| matches!(palette.items[i], Item::Action { .. })));
            palette.query = t(S::ActRevokeRemote).to_string();
            palette.refilter();
            let revoke = |item: &Item| matches!(item, Item::Action { action: Action::RevokeRemote, .. });
            assert_eq!(palette.selected_item().is_some_and(revoke), on);
            assert_eq!(palette.items.iter().any(revoke), on);
        }
    }

    #[test]
    fn loads_project_tasks_from_all_sources() {
        let dir = std::env::temp_dir().join(format!("midterm-tasks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::write(dir.join("package.json"), r#"{"scripts":{"dev":"vite --port 3000","build:web":"vite build"}}"#)
            .unwrap();
        std::fs::write(dir.join("Makefile"), ".PHONY: all\nbuild:\n\techo hi\nVAR := 1\n").unwrap();
        std::fs::write(dir.join("justfile"), "set shell := [\"zsh\"]\n_priv:\n\techo x\ndeploy env:\n\techo y\n")
            .unwrap();
        std::fs::write(dir.join(".cargo/config.toml"), "[alias]\nfast = \"run --profile dev-fast\"\n").unwrap();

        let tasks = load_project_tasks(&dir);
        assert!(tasks.iter().any(|t| t.name == "dev" && t.runner == "pnpm" && t.command == "pnpm dev"));
        assert!(tasks.iter().any(|t| t.name == "build:web" && t.command == "pnpm build:web"));
        assert!(tasks.iter().any(|t| t.name == "build" && t.runner == "make" && t.command == "make build"));
        assert!(tasks.iter().any(|t| t.name == "deploy" && t.runner == "just" && t.command == "just deploy"));
        assert!(!tasks.iter().any(|t| t.name == "_priv"));
        assert!(tasks.iter().any(|t| t.name == "fast" && t.runner == "cargo" && t.command == "cargo fast"));

        let mut pal = Palette::new(Some(&dir), false, "");
        // Without a filter, tasks appear first.
        assert!(pal.item(0).unwrap().is_task());
        // When filtering, matching tasks remain grouped at the top.
        pal.query = "build".into();
        pal.refilter();
        assert!(pal.item(0).unwrap().is_task());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_control_characters_and_guards_flag_tasks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            r#"{"scripts":{"ok":"echo hi","bad\r\nid":"echo no","-flag":"echo flag"}}"#,
        )
        .unwrap();
        let tasks = load_project_tasks(dir.path());
        assert!(tasks.iter().any(|t| t.name == "ok"));
        assert!(!tasks.iter().any(|t| t.name.contains('\r')));
        assert!(tasks.iter().any(|t| t.name == "-flag" && t.command == "npm run -- -flag"));
    }
}
