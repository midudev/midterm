//! Archiving agents and restoring them inside the App (data lives in `crate::archive`; the
//! list is in the sidebar). Archiving records the conversation and closes its pane (manually
//! closing a pane with a running agent also archives it); restoring opens a tab with what was
//! on screen and resumes it.

use super::*;
use crate::agents::Agent;
use crate::archive::Entry;
use crate::restore;

impl App {
    /// Archives the agent in pane `pane` (from any window) and closes the pane. If it was the
    /// last one in its window, a new session is opened in the same folder: archiving does not
    /// close windows (or midterm).
    pub(super) fn archive_agent(&mut self, pane: usize) {
        let back = self.cur_id();
        if !self.switch_to_pane(pane) || !self.can_close_terminal(pane) {
            return;
        }
        let codex = self.codex_threads(true).remove(&pane);
        if let Some((entry, screen)) = self.archive_snapshot(pane, codex, false) {
            let cwd = entry.cwd.as_ref().map(PathBuf::from);
            match self.archive.add(entry, &screen) {
                Ok(_) => {
                    self.close_pane(pane);
                    crate::notify::clear(pane);
                    if self.tabs.is_empty() {
                        self.new_home_tab(cwd);
                    }
                },
                Err(e) => self.toast(i18n::tf(S::ArchiveFailed, &[&e])),
            }
        }
        if let Some(id) = back {
            self.switch_to(id);
        }
        self.redraw_all();
    }

    /// Before manually closing panes in the current window (⌘W, the tab, the window): those with
    /// a running agent are archived so their conversation can be restored later. If archiving
    /// fails, a warning is shown, but they close anyway. Panes kept alive in case the close is
    /// undone are archived when they exit (see `reopenglue`). Returns archived pairs: pane and id.
    pub(super) fn archive_on_close(&mut self, ids: &[usize]) -> Vec<(usize, u64)> {
        let mut done = Vec::new();
        let mut codex = self.codex_threads(true);
        for &id in ids {
            if self.closed.holds(id) {
                continue;
            }
            let Some((entry, screen)) = self.archive_snapshot(id, codex.remove(&id), true) else { continue };
            match self.archive.add(entry, &screen) {
                Ok(n) => {
                    crate::notify::clear(id);
                    done.push((id, n));
                },
                Err(e) => self.toast(i18n::tf(S::ArchiveFailed, &[&e])),
            }
        }
        // The count of archived conversations is shown in the sidebar of all windows.
        if !done.is_empty() {
            self.redraw_all();
        }
        done
    }

    /// What gets recorded in the archive for `pane` (in the current window): which agent it was,
    /// its conversation, and what was on screen. With `running`, only if an agent is running.
    /// `codex` is its conversation if it is a Codex one.
    fn archive_snapshot(&mut self, pane: usize, codex: Option<String>, running: bool) -> Option<(Entry, Vec<u8>)> {
        let p = self.panes.get_mut(&pane)?;
        let status = crate::agentstatus::status(&p.shared.lock(), p.agent, Instant::now());
        let pids = p.foreground_pids();
        let mut agent = p.agent.or(status.as_ref().and_then(|s| s.agent));
        let mut session = None;
        if let Some(id) = restore::claude_session(&pids) {
            (agent, session) = (Some(Agent::Claude), Some(id));
        } else if agent == Some(Agent::Codex) {
            session = codex;
        } else if agent == Some(Agent::Antigravity) {
            session = crate::goal::antigravity_conversation(&pids);
        }
        if running && (pids.is_empty() || agent.is_none() && status.is_none()) {
            return None;
        }
        // The pane's directory only updates on each prompt: the agent may have started after a
        // `cd`.
        p.refresh_cwd_label();
        let cwd = p.cwd();
        let entry = Entry {
            agent: agent.map(|a| format!("{a:?}")),
            name: status.map(|s| s.name).or_else(|| agent.map(|a| format!("{a:?}"))).unwrap_or_default(),
            title: super::pane_topic(p),
            cwd: cwd.as_ref().map(|c| c.to_string_lossy().into_owned()),
            project: p.cwd_label.clone(),
            archived: restore::now_secs(),
            session,
            ..Default::default()
        };
        // A resumed conversation reprints itself: its block is not saved (see `capture`).
        let (screen, blocks) = restore::capture(&mut p.shared.lock(), entry.command().is_some());
        Some((Entry { blocks, ..entry }, screen))
    }

    /// Restores the archived conversation `id` in a new tab of the current window: what was on
    /// screen, with a notice of when it was archived, and the resumed conversation (if known).
    pub(super) fn restore_archived(&mut self, id: u64) {
        let Some((e, mut screen)) = self.archive.open(id) else {
            self.redraw();
            return;
        };
        let mut blocks = e.blocks.clone();
        let mut banner = None;
        if !screen.is_empty() {
            let when = restore::local_time(e.archived, i18n::t(S::SessionDate));
            let text = i18n::tf(S::ArchiveRestored, &[&when]);
            banner = Some(restore::add_banner(&mut screen, &mut blocks, &text));
        }
        let restored = restore::Restored { screen, blocks, run: e.command(), banner };
        // If the folder no longer exists, the shell opens wherever it can (home).
        let cwd = e.cwd.as_ref().map(PathBuf::from).filter(|p| p.is_dir());
        let dims = self.content_rect().map(|r| self.dims_for(r)).unwrap_or(Dims { cols: 80, rows: 24 });
        let pid = self.next_id;
        self.next_id += 1;
        if self.spawn_pane_as(pid, cwd, dims, Some(restored)) {
            self.archive.forget(id);
            self.tabs.push(Tab::new(Node::leaf(pid).into(), pid, None));
            self.active = self.tabs.len() - 1;
            self.sidebar.blur();
            self.structure_changed();
        }
        self.archive_changed();
    }

    /// Removes conversation `id` from the archive (without restoring it).
    pub(super) fn forget_archived(&mut self, id: u64) {
        self.archive.forget(id);
        self.archive_changed();
    }

    /// Clears the entire archive.
    pub(super) fn empty_archive(&mut self) {
        self.archive.clear();
        self.archive_changed();
    }

    /// With nothing archived there is nothing left to view there: the sidebar returns to agents.
    fn archive_changed(&mut self) {
        if self.archive.entries.is_empty() {
            self.sidebar.show_agents();
        }
        self.redraw_all();
    }
}
