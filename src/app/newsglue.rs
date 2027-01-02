//! Notification when an agent has been updated (detected by `crate::updates`). When midterm is
//! in the foreground, displays an agent-style notice card with its first highlights; otherwise
//! sends a macOS notification and shows the card as soon as you return. Clicking either opens the
//! release notes in the browser.

use super::*;
use crate::agentstatus::{self, State};
use crate::smart::{self, Notice};
use crate::updates::Updated;

/// Number of changelog bullets that fit in a macOS notification body.
const SYSTEM_NOTES: usize = 3;

impl App {
    /// Handle agents that just updated to newer versions.
    pub(super) fn agents_updated(&mut self, list: Vec<Updated>) {
        let active = self.windows().any(|w| w.focused);
        for u in list {
            if !active && self.cfg.agent_notifications {
                let title = i18n::tf(S::NewsTitle, &[&agentstatus::agent_name(u.agent), &u.to]);
                crate::notify::send(smart::news_key(u.agent), &title, &system_body(&u));
            }
            self.news.retain(|n| n.agent != u.agent);
            self.news.push(u);
        }
        self.show_news();
    }

    /// Show unseen updates as notice cards if any window is focused.
    pub(super) fn show_news(&mut self) {
        if self.news.is_empty() || !self.windows().any(|w| w.focused) {
            return;
        }
        let now = Instant::now();
        for u in std::mem::take(&mut self.news) {
            let key = smart::news_key(u.agent);
            self.notices.retain(|n| n.pane != key);
            self.notices.insert(0, news_notice(u, now));
        }
        self.notices.truncate(3);
        self.redraw_all();
    }

    /// Open the release notes for the update card (or macOS notification) `key` in the browser.
    pub(super) fn open_news(&mut self, key: usize) {
        let shown = self.notices.iter().filter_map(|n| n.news.as_ref().filter(|_| n.pane == key));
        let pending = self.news.iter().filter(|u| smart::news_key(u.agent) == key);
        let url = shown.chain(pending).find_map(|u| u.url.clone());
        self.notices.retain(|n| n.pane != key);
        self.news.retain(|u| smart::news_key(u.agent) != key);
        crate::notify::clear(key);
        self.focus_window();
        match url {
            Some(url) => self.web_open(&url),
            None => self.redraw_all(),
        }
    }
}

fn news_notice(u: Updated, now: Instant) -> Notice {
    Notice {
        pane: smart::news_key(u.agent),
        agent: Some(u.agent),
        name: agentstatus::agent_name(u.agent),
        place: format!("{} → {}", u.from, u.to),
        text: i18n::tf(S::NewsUpdatedTo, &[&u.to]),
        permission: false,
        detail: None,
        detail_mono: false,
        state: State::Idle,
        until: now + smart::NOTICE_NEWS_FOR,
        born: now,
        synced: None,
        slot: None,
        news: Some(u),
        clipboard: None,
    }
}

/// Body of the macOS notification: first few changes, one per line, plus how many more remain.
fn system_body(u: &Updated) -> String {
    if u.notes.is_empty() {
        return i18n::tf(S::NewsUpdatedTo, &[&u.to]);
    }
    let mut lines: Vec<String> = u.notes.iter().take(SYSTEM_NOTES).map(|n| format!("• {n}")).collect();
    let more = u.notes.len().saturating_sub(SYSTEM_NOTES);
    if more > 0 {
        lines.push(i18n::plural(more, S::NewsMore1, S::NewsMoreN));
    }
    lines.join("\n")
}

/// Sample updates for the benchmark (`news`): Claude Code with real notes and Grok without any.
#[cfg(any(test, feature = "bench"))]
pub(super) fn bench_news() -> Vec<Updated> {
    use crate::agents::Agent;
    let notes = [
        "Added sign-in to organizations managed in Anthropic's Enterprise Admin Console: after claude auth login, Claude Code applies the organization's settings",
        "Added easel, a built-in mod that draws charts when asked and under MCP metrics results",
        "Fixed Claude Code freezing for up to several minutes right after compacting a very long conversation",
        "Fixed WebFetch freezing the session for minutes on some pages",
        "Fixed changes to user settings being lost when several Claude Code processes saved them at the same time",
    ];
    vec![
        Updated {
            agent: Agent::Claude,
            from: "2.1.329".into(),
            to: "2.1.330".into(),
            notes: notes.map(String::from).to_vec(),
            url: Some("https://github.com/anthropics/claude-code/releases/tag/v2.1.330".into()),
        },
        Updated { agent: Agent::Grok, from: "1.0.91".into(), to: "1.0.92".into(), notes: Vec::new(), url: None },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_body_lists_the_first_changes() {
        let mut u = bench_news().remove(0);
        let body = system_body(&u);
        assert_eq!(body.lines().count(), SYSTEM_NOTES + 1);
        assert!(body.starts_with("• Added sign-in"));
        u.notes.clear();
        assert!(system_body(&u).contains("2.1.330"));
    }
}
