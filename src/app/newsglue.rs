//! El aviso de que un agente se ha puesto al día (lo nota `crate::updates`). Con midterm delante,
//! una tarjeta como la de los agentes con sus primeras novedades; si no, un aviso de macOS y la
//! tarjeta en cuanto vuelvas. Pulsar cualquiera de los dos abre las notas en el navegador.

use super::*;
use crate::agentstatus::{self, State};
use crate::smart::{self, Notice};
use crate::updates::Updated;

/// Cambios que caben en el cuerpo de un aviso de macOS.
const SYSTEM_NOTES: usize = 3;

impl App {
    /// Han subido de versión estos agentes.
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

    /// Saca como tarjetas las versiones nuevas que aún no se han visto, si hay una ventana delante.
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

    /// Abre en el navegador las notas de la versión nueva de la tarjeta (o del aviso de macOS) `key`.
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

/// El cuerpo del aviso de macOS: los primeros cambios, uno por línea, y cuántos más hay.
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

/// Versiones nuevas de muestra para el banco (`news`): Claude Code con notas de verdad y Grok sin ellas.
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
