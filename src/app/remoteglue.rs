//! Mobile remote control (see `crate::remote`) wired into `App`: which sessions the phone sees,
//! how each remote command is handled, panes resized to fit the phone screen, push notifications,
//! and the Mac pairing QR card.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::*;
use crate::agentstatus::{self, State};
use crate::config::Color;
use crate::font;
use crate::remote::{self, screen::Mirror, Event, LinkState, Remote};
use crate::renderer::{L_TOP, L_UI};

/// Idle threshold on the Mac after which agent alerts are also pushed to the phone.
const AWAY_SECS: f64 = 45.0;

#[derive(Default)]
pub(super) struct RemoteState {
    pub(super) link: Option<Remote>,
    /// Which pane each phone is viewing, and whether it is fitted to the phone screen.
    views: HashMap<String, (usize, bool)>,
    /// Panes fitted to a phone: the dimensions to restore afterward.
    fits: HashMap<usize, Dims>,
    /// Logos already sent to connected phones.
    logos: HashSet<String>,
    mac: String,
    pub(super) card: Option<Card>,
}

impl RemoteState {
    /// A pane fitted to a phone does not resize with the window: record the new dimensions for
    /// when the phone releases it. Returns `true` if held.
    pub(super) fn holds(&mut self, pane: usize, dims: Dims) -> bool {
        match self.fits.get_mut(&pane) {
            Some(d) => {
                *d = dims;
                true
            },
            None => false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Button {
    Close,
    ShowCode,
    Copy,
    NewCode,
    Off,
}

pub(super) struct Card {
    pub(super) opened: Instant,
    hover: Option<Button>,
    hits: Vec<(Button, Rect)>,
    panel: Rect,
    /// Only exists during pairing. Checking active connections does not reveal the link.
    qr: Option<qrcode::QrCode>,
}

impl Card {
    fn new(url: Option<&str>) -> Card {
        let qr = url.and_then(|url| qrcode::QrCode::with_error_correction_level(url, qrcode::EcLevel::M).ok());
        Card { opened: Instant::now(), hover: None, hits: Vec::new(), panel: Rect::default(), qr }
    }

    fn hide_qr(&mut self) {
        self.qr = None;
        self.hover = None;
        self.hits.clear();
    }

    fn hit(&self, x: f32, y: f32) -> Option<Button> {
        self.hits.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }
}

impl App {
    /// On startup: reconnect automatically if remote control was enabled.
    pub(super) fn remote_boot(&mut self) {
        if let Ok(saved) = remote::load() {
            if saved.on {
                self.remote_start(&saved);
            }
        }
    }

    fn remote_start(&mut self, saved: &remote::Saved) {
        let relay = remote::relay_url(saved);
        let Some(key) = saved.key.as_deref().and_then(remote::link::Key::from_b64) else { return };
        self.remote.link = Remote::start(self.proxy.clone(), key, relay);
        if self.remote.link.is_none() {
            return self.toast(i18n::t(S::RemoteStartError));
        }
        self.remote.logos.clear();
        if self.remote.mac.is_empty() {
            self.remote.mac = remote::computer_name();
        }
    }

    /// Only show a QR code if the key was saved and the connection started successfully.
    pub(super) fn open_remote_card(&mut self) {
        if self.remote.card.is_some() {
            self.remote.card = None;
            self.redraw_all();
            return;
        }
        let mut pairing = false;
        self.remote_retake();
        if self.remote.link.is_none() {
            if self.cfg.stream_mode {
                return self.toast(i18n::t(S::RemotePrivate));
            }
            let Ok(mut saved) = remote::load() else { return self.toast(i18n::t(S::RemoteFileError)) };
            if !remote::link::valid_relay(&remote::relay_url(&saved)) {
                return self.toast(i18n::t(S::RemoteStartError));
            }
            if !saved.on || saved.key.as_deref().and_then(remote::link::Key::from_b64).is_none() {
                let Some(key) = remote::link::Key::random() else { return self.toast(i18n::t(S::RemoteStartError)) };
                saved.on = true;
                saved.key = Some(key.b64());
                if remote::save(&saved).is_err() {
                    return self.toast(i18n::t(S::RemoteFileError));
                }
                pairing = true;
            }
            self.remote_start(&saved);
        }
        let Some(r) = &self.remote.link else { return };
        self.palette = None;
        self.remote.card = Some(Card::new(pairing.then(|| r.url()).as_deref()));
        self.set_cursor_icon(CursorIcon::Default);
        self.redraw_all();
    }

    /// Another machine took over the room: rejoin on user request using whatever is currently in
    /// `remote.json`.
    fn remote_retake(&mut self) {
        if self.remote.link.as_ref().is_some_and(|r| r.link == LinkState::Replaced) {
            self.remote.link = None;
            self.remote_boot();
        }
    }

    fn remote_disconnect(&mut self) {
        self.remote.link = None;
        self.remote.card = None;
        self.queue.revoke_remote();
        for phone in self.remote.views.keys().cloned().collect::<Vec<_>>() {
            self.remote_unview(&phone);
        }
        self.redraw_all();
    }

    /// Turning off also revokes the key. In both cases current access is cut immediately even if
    /// saving fails, without announcing a change that would not survive a restart.
    pub(super) fn remote_revoke(&mut self, renew: bool) {
        let Some(r) = &self.remote.link else { return };
        r.forget();
        let opened = self.remote.card.as_ref().map(|card| card.opened);
        self.remote_disconnect();
        let Ok(mut saved) = remote::load() else { return self.toast(i18n::t(S::RemoteFileError)) };
        saved.key = renew.then(remote::link::Key::random).flatten().map(|key| key.b64());
        saved.on = saved.key.is_some();
        if remote::save(&saved).is_err() {
            return self.toast(i18n::t(S::RemoteFileError));
        }
        if !saved.on {
            return self.toast(i18n::t(S::RemoteTurnedOff));
        }
        self.remote_start(&saved);
        if let Some(r) = &self.remote.link {
            let mut card = Card::new((!self.cfg.stream_mode).then(|| r.url()).as_deref());
            if let Some(opened) = opened {
                card.opened = opened;
            }
            self.remote.card = Some(card);
            self.toast(i18n::t(S::RemoteRekeyed));
        }
    }

    pub(super) fn remote_event(&mut self, ev: Event) {
        match ev {
            Event::Revoked | Event::BadFile => {
                self.remote_disconnect();
                let bad = matches!(ev, Event::BadFile);
                self.toast(i18n::t(if bad { S::RemoteFileError } else { S::RemoteRevokedToast }));
            },
            Event::Link(state) => {
                let replaced = state == LinkState::Replaced;
                if let Some(r) = self.remote.link.as_mut() {
                    r.link = state;
                    if replaced {
                        r.release_awake();
                    }
                }
                if self.remote.card.is_some() {
                    self.redraw_all();
                } else if replaced {
                    self.toast(i18n::t(S::RemoteReplacedToast));
                }
            },
            Event::Phones(list) => {
                let Some(r) = self.remote.link.as_mut() else { return };
                let joined = list.iter().find(|p| !r.phones.iter().any(|q| q.id == p.id)).map(|p| p.name.clone());
                // A phone that locks or switches apps releases its pane so it returns to its Mac
                // size. When it comes back, the phone requests the view again.
                let hidden: Vec<String> = self
                    .remote
                    .views
                    .keys()
                    .filter(|id| !list.iter().any(|p| p.visible && p.id == **id))
                    .cloned()
                    .collect();
                r.phones = list;
                for phone in hidden {
                    self.remote_unview(&phone);
                }
                let Some(r) = self.remote.link.as_mut() else { return };
                // Newcomer: send the full state even if nothing changed.
                if let Some(name) = joined {
                    r.sent_state.clear();
                    if let Some(card) = &mut self.remote.card {
                        // The card already shows the connection. A toast on top would cover its buttons.
                        card.hide_qr();
                    } else {
                        self.toast(i18n::tf(S::RemoteJoined, &[&phone_name(&name)]));
                    }
                }
                self.redraw_all();
            },
            Event::Msg { phone, msg } => self.remote_msg(&phone, &msg),
            Event::Tick => self.remote_tick(),
        }
    }

    fn remote_note(&self, phone: &str, text: &str) {
        if let Some(r) = &self.remote.link {
            r.send(Some(phone), json!({ "t": "note", "text": text }));
        }
    }

    /// A message that could not be sent: the reason plus the text itself, which the phone puts
    /// back into its input field (since it had already cleared it).
    fn remote_unsent(&self, phone: &str, pane: usize, why: &str, text: &str) {
        if let Some(r) = &self.remote.link {
            r.send(Some(phone), json!({ "t": "note", "text": why, "pane": pane, "unsent": text }));
        }
    }

    fn remote_msg(&mut self, phone: &str, msg: &Value) {
        let Some(r) = &self.remote.link else { return };
        let Some(client) = r.phones.iter().find(|p| p.id == phone) else { return };
        let pane = msg["pane"].as_u64().and_then(|p| usize::try_from(p).ok());
        let current = self.remote.views.get(phone).map(|(id, _)| *id);
        if !allowed(msg, client.visible, pane, current) || pane.is_some_and(|p| self.homes.contains_key(&p)) {
            return;
        }
        match msg["t"].as_str().unwrap_or_default() {
            "hi" => {
                let (state, _) = self.remote_state();
                let logos = self.remote_logos(true);
                if let Some(r) = &self.remote.link {
                    r.send(Some(phone), state);
                    r.send(Some(phone), logos);
                }
            },
            "view" => match pane {
                Some(p) if self.panes.contains_key(&p) && !self.homes.contains_key(&p) => {
                    let fit = msg["fit"].as_bool().unwrap_or(true);
                    let cols = msg["cols"].as_u64().unwrap_or(0).clamp(20, 400) as usize;
                    let rows = msg["rows"].as_u64().unwrap_or(0).clamp(5, 200) as usize;
                    self.remote_view(phone, p, fit, Dims { cols, rows });
                },
                Some(p) => {
                    if let Some(r) = &self.remote.link {
                        r.send(Some(phone), json!({ "t": "gone", "pane": p }));
                    }
                },
                None => self.remote_unview(phone),
            },
            "key" => {
                let Some(p) = pane.and_then(|p| self.panes.get(&p)) else { return };
                let app_cursor = p.shared.lock().term.mode().contains(TermMode::APP_CURSOR);
                if let Some(bytes) = key_bytes(msg["key"].as_str().unwrap_or_default(), app_cursor) {
                    p.write(bytes);
                }
            },
            "wheel" => {
                let Some(p) = pane.and_then(|p| self.panes.get(&p)) else { return };
                let n = msg["lines"].as_i64().unwrap_or(0).clamp(-20, 20);
                let (mode, cols, rows) = {
                    let s = p.shared.lock();
                    (*s.term.mode(), s.term.columns(), s.term.screen_lines())
                };
                let col = msg["col"].as_u64().unwrap_or(0) as usize;
                let row = msg["row"].as_u64().map_or(rows / 2, |r| r as usize);
                let at = (col.min(cols.saturating_sub(1)), row.min(rows.saturating_sub(1)));
                if let Some(bytes) = wheel_bytes(mode, n, at) {
                    p.write(bytes);
                }
            },
            "text" => {
                let Some(p) = pane.and_then(|p| self.panes.get(&p)) else { return };
                let data = msg["data"].as_str().unwrap_or_default();
                if !data.is_empty() && data.len() <= 64 * 1024 {
                    p.write(data.as_bytes().to_vec());
                }
            },
            "send" => {
                let text = msg["text"].as_str().unwrap_or_default().trim().to_string();
                let Some(id) = pane.filter(|p| self.panes.contains_key(p)) else {
                    return self.remote_note(phone, i18n::t(S::RemoteClosed));
                };
                if text.is_empty() || text.len() > 256 * 1024 {
                    return;
                }
                // Written for an agent that has exited since: the shell must not run it.
                if msg["agent"] == true {
                    self.refresh_agent(id);
                    if self.panes.get(&id).is_some_and(Pane::agent_left) {
                        self.remote_tick();
                        return self.remote_unsent(phone, id, i18n::t(S::RemoteAgentLeft), &text);
                    }
                }
                let working = self.panes.get(&id).is_some_and(|p| {
                    p.may_have_agent()
                        && agentstatus::status(&p.shared.lock(), p.agent, Instant::now())
                            // The queue advances when the agent reports completion: for one that
                            // does not report it, queued messages would never flush. Most do.
                            .is_some_and(|st| st.precise && st.state == State::Working)
                });
                if working {
                    // Same as on the Mac: prompts typed while the agent is busy go to the queue.
                    if self.queue.len(id) >= crate::queue::MAX_QUEUED {
                        self.remote_unsent(phone, id, i18n::t(S::RemoteQueueFull), &text);
                    } else if self.queue.push_remote(id, text) {
                        let n = self.queue.len(id);
                        self.remote_note(phone, &i18n::tf(S::RemoteQueued, &[&n]));
                        self.redraw_all();
                    }
                } else if let Err(why) = self.prompt_agent(id, &text) {
                    // Waiting for a permission or answer. Do not queue: the queue only advances
                    // when a turn finishes, and declining moves the agent to `idle` without one.
                    let asks = matches!(why, S::AgentAnswerFirst | S::AgentMayAsk);
                    self.remote_unsent(phone, id, i18n::t(if asks { why } else { S::RemoteClosed }), &text);
                }
            },
            "answer" => {
                if let Some(id) = pane {
                    let (Some(seen), Some(yes)) = (msg["seen"].as_str(), msg["yes"].as_bool()) else { return };
                    if seen.len() > 16 * 1024 {
                        return;
                    }
                    let sent = self.respond_permission(id, yes, Some(seen.to_owned()));
                    if let Some(r) = &self.remote.link {
                        r.send(Some(phone), json!({ "t": "answered", "pane": id, "yes": yes, "sent": sent }));
                    }
                    self.remote_tick();
                }
            },
            _ => {},
        }
    }

    fn remote_cell(&self) -> (f32, f32) {
        self.gfx.as_ref().map_or((8.0, 16.0), |g| (g.fonts.cell_w, g.fonts.cell_h))
    }

    fn remote_view(&mut self, phone: &str, pane: usize, fit: bool, dims: Dims) {
        if self.remote.views.get(phone).is_some_and(|(p, f)| *p != pane || *f != fit) {
            self.remote_unview(phone);
        }
        let cell = self.remote_cell();
        let Some(p) = self.panes.get_mut(&pane) else { return };
        if fit {
            self.remote.fits.entry(pane).or_insert(p.dims);
            p.resize(dims, cell);
            self.redraw_pane(pane);
        }
        let Some(p) = self.panes.get(&pane) else { return };
        let mirror = Mirror::new(pane, p.shared.clone(), self.theme.clone(), fit);
        self.remote.views.insert(phone.to_string(), (pane, fit));
        if let Some(r) = &self.remote.link {
            r.view(phone, mirror);
        }
    }

    fn remote_unview(&mut self, phone: &str) {
        let Some((pane, fit)) = self.remote.views.remove(phone) else { return };
        if let Some(r) = &self.remote.link {
            r.unview(phone);
        }
        // Restore the pane's original size once no phone is fitting it.
        if fit && !self.remote.views.values().any(|(p, f)| *p == pane && *f) {
            if let Some(orig) = self.remote.fits.remove(&pane) {
                let cell = self.remote_cell();
                if let Some(p) = self.panes.get_mut(&pane) {
                    p.resize(orig, cell);
                }
                self.relayout();
                self.redraw_all();
            }
        }
    }

    /// While phones are connected: push updated session state whenever it changes.
    pub(super) fn remote_tick(&mut self) {
        let Some(r) = &self.remote.link else { return };
        if r.phones.is_empty() {
            return;
        }
        // Panes that were being viewed and no longer exist.
        let gone: Vec<(String, usize)> = self
            .remote
            .views
            .iter()
            .filter(|(_, (p, _))| !self.panes.contains_key(p))
            .map(|(ph, (p, _))| (ph.clone(), *p))
            .collect();
        for (phone, pane) in gone {
            if let Some(r) = &self.remote.link {
                r.send(Some(&phone), json!({ "t": "gone", "pane": pane }));
            }
            self.remote.fits.remove(&pane);
            self.remote_unview(&phone);
        }
        let (state, key) = self.remote_state();
        let logos = self.remote_logos(false);
        let Some(r) = self.remote.link.as_mut() else { return };
        if logos["svg"].as_object().is_some_and(|m| !m.is_empty()) {
            r.send(None, logos);
        }
        if r.sent_state != key {
            r.send(None, state);
            r.sent_state = key;
        }
    }

    /// Logos of all currently open agents (`all`) or only those not yet sent.
    fn remote_logos(&mut self, all: bool) -> Value {
        let mut svg = serde_json::Map::new();
        let agents: Vec<crate::agents::Agent> = self.panes.values().filter_map(|p| p.agent).collect();
        for a in agents {
            let id = agent_id(a);
            if all || self.remote.logos.insert(id.clone()) {
                svg.insert(id, crate::logos::svg(crate::logos::of(a)).into());
            }
        }
        json!({ "t": "logos", "svg": svg })
    }

    /// What the phone sees in its session list: agents (as in the sidebar, including pending
    /// prompts) and shells, along with a change-detection key (see `timed_state`).
    fn remote_state(&self) -> (Value, String) {
        let mut sessions = Vec::new();
        let mut starts = Vec::new();
        let (rows, _) = self.agent_rows();
        let mut agent_panes = HashSet::new();
        for row in rows {
            agent_panes.insert(row.pane);
            let st = &row.status;
            let (state, turn) = match st.state {
                State::Working => ("working", None),
                State::Waiting => ("waiting", None),
                State::Done(true) => ("done", st.turn),
                State::Done(false) => ("failed", st.turn),
                State::Idle => ("idle", None),
            };
            let ask = (st.state == State::Waiting)
                .then(|| self.panes.get(&row.pane))
                .flatten()
                .map(|p| smartglue::waiting_notice_content(st, &p.shared.lock().term, p.agent))
                .map(|w| json!({ "text": w.text, "detail": w.detail, "mono": w.detail_mono, "permission": w.permission }));
            sessions.push(json!({
                "id": row.pane,
                "kind": "agent",
                "name": st.name,
                "agent": st.agent.map(agent_id),
                "topic": row.topic,
                "place": row.project,
                "state": state,
                "turn": turn.map(|d| d.as_secs()),
                "msg": st.msg.as_deref().and_then(agentstatus::clean_msg),
                "bg": st.background,
                "ask": ask,
                "queued": self.queue.len(row.pane),
            }));
            starts.push(st.since);
        }
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    if agent_panes.contains(&id) || self.homes.contains_key(&id) {
                        return;
                    }
                    let Some(p) = self.panes.get(&id) else { return };
                    let running = {
                        let s = p.shared.lock();
                        s.running().map(|b| (b.command.clone(), b.started))
                    };
                    let (state, cmd, since) = match running {
                        Some((cmd, started)) => ("running", cmd.map(|c| one_line(&c)), started),
                        None => ("shell", None, None),
                    };
                    sessions.push(json!({
                        "id": id,
                        "kind": "shell",
                        "name": p.shell_name,
                        "topic": pane_topic(p),
                        "place": p.cwd_label,
                        "state": state,
                        "cmd": cmd,
                    }));
                    starts.push(since);
                });
            }
        }
        let state = json!({ "t": "state", "mac": self.remote.mac, "theme": self.remote_theme(), "sessions": sessions });
        timed_state(state, &starts, Instant::now())
    }

    fn remote_theme(&self) -> Value {
        let t = &self.theme;
        let rgb = |c: crate::config::Color| -> u32 {
            let v = |x: f32| (x.clamp(0.0, 1.0) * 255.0).round() as u32;
            (v(c.0[0]) << 16) | (v(c.0[1]) << 8) | v(c.0[2])
        };
        let lum = |c: crate::config::Color| 0.2126 * c.0[0] + 0.7152 * c.0[1] + 0.0722 * c.0[2];
        let on_accent = if lum(t.accent) > 0.55 { 0x0b0b0c } else { 0xffffff };
        json!({
            "bg": rgb(t.bg),
            "fg": rgb(t.fg),
            "chrome": rgb(t.bg.mix(t.fg, if t.dark { 0.045 } else { 0.03 })),
            "raised": rgb(t.bg.mix(t.fg, if t.dark { 0.09 } else { 0.07 })),
            "border": rgb(t.border),
            "muted": rgb(t.muted),
            "accent": rgb(t.accent),
            "accentFg": on_accent,
            "success": rgb(t.success),
            "error": rgb(t.error),
            "dark": t.dark,
        })
    }

    /// An agent is waiting on you or finished: phones see it right away and, if the Mac has been
    /// idle for a while, also receive a push notification.
    pub(super) fn remote_agent_event(&mut self, pane: usize, done: Option<(bool, f32)>) {
        if self.remote.link.is_none() {
            return;
        }
        self.remote_tick();
        // In benchmark builds, allow simulating being away from the Mac.
        let away = crate::os::idle_seconds() >= AWAY_SECS
            || (cfg!(feature = "bench") && std::env::var_os("MIDTERM_REMOTE_AWAY").is_some());
        if !away {
            return;
        }
        let Some(p) = self.panes.get(&pane) else { return };
        let (st, ask) = {
            let sh = p.shared.lock();
            let st = agentstatus::status(&sh, p.agent, Instant::now());
            let ask = st
                .as_ref()
                .filter(|_| done.is_none())
                .map(|st| smartglue::waiting_notice_content(st, &sh.term, p.agent));
            (st, ask)
        };
        let Some(st) = st else { return };
        let place = p.cwd_label.clone();
        let title = if place.is_empty() { st.name.clone() } else { format!("{} · {}", st.name, place) };
        let body = match (done, ask) {
            (Some((ok, secs)), _) => {
                let d = agentstatus::duration(std::time::Duration::from_secs_f32(secs.max(0.0)));
                i18n::tf(if ok { S::SmartDoneIn } else { S::SmartFailedIn }, &[&d])
            },
            (None, Some(w)) => match w.detail {
                Some(d) => format!("{}\n{d}", w.text),
                None => w.text,
            },
            (None, None) => agentstatus::state_text(&st).to_string(),
        };
        if let Some(r) = self.remote.link.as_ref().filter(|_| crate::notify::allow_push(pane)) {
            let title = clip_push(&title, 120);
            let body = clip_push(&body, 500);
            let tag = format!("p{pane}");
            r.push(json!({ "title": title, "body": body, "pane": pane, "tag": tag }), tag.clone());
        }
    }

    pub(super) fn remote_card_key(&mut self, ev: &KeyEvent) {
        match &ev.logical_key {
            Key::Named(NamedKey::Escape | NamedKey::Enter) => {
                self.remote.card = None;
                self.redraw_all();
            },
            Key::Character(c) if c == "c" && self.mods.super_key() => self.remote_press(Button::Copy),
            _ => {},
        }
    }

    pub(super) fn remote_card_click(&mut self, x: f32, y: f32) {
        let Some(card) = &self.remote.card else { return };
        match card.hit(x, y) {
            Some(b) => self.remote_press(b),
            None if !card.panel.contains(x, y) => {
                self.remote.card = None;
                self.redraw_all();
            },
            None => {},
        }
    }

    pub(super) fn remote_card_hover(&mut self, x: f32, y: f32) {
        let Some(card) = self.remote.card.as_mut() else { return };
        let h = card.hit(x, y);
        if h != card.hover {
            card.hover = h;
            self.redraw();
        }
        self.set_cursor_icon(if h.is_some() { CursorIcon::Pointer } else { CursorIcon::Default });
    }

    fn remote_press(&mut self, b: Button) {
        match b {
            Button::Close => {
                self.remote.card = None;
                self.redraw_all();
            },
            Button::ShowCode | Button::Copy => {
                if self.cfg.stream_mode {
                    return self.toast(i18n::t(S::RemotePrivate));
                }
                self.remote_retake();
                let (Some(r), Some(card)) = (&self.remote.link, &mut self.remote.card) else { return };
                if b == Button::ShowCode {
                    let opened = card.opened;
                    *card = Card::new(Some(&r.url()));
                    card.opened = opened;
                    self.redraw_all();
                } else if card.qr.is_some() {
                    self.clipboard.set(&r.url());
                    self.toast(i18n::t(S::RemoteCopied));
                }
            },
            Button::NewCode => self.remote_revoke(true),
            Button::Off => self.remote_revoke(false),
        }
    }
}

/// Populates each session's elapsed seconds (`since`) and returns a deduplication key so unchanged
/// state is not resent. The key includes the start timestamp rather than elapsed time (which ticks
/// every second and is counted locally on the phone); repeating a command still counts as a change.
fn timed_state(mut state: Value, starts: &[Option<Instant>], now: Instant) -> (Value, String) {
    let key = format!("{state} {starts:?}");
    let sessions = state["sessions"].as_array_mut().into_iter().flatten();
    for (session, start) in sessions.zip(starts) {
        session["since"] = start.map(|t| now.saturating_duration_since(t).as_secs()).into();
    }
    (state, key)
}

fn phone_name(name: &str) -> &str {
    match name {
        "" => i18n::t(S::RemoteDevice),
        "Navegador" => i18n::t(S::WebTab),
        other => other,
    }
}

fn connection_count(count: usize) -> Cow<'static, str> {
    match count {
        0 => i18n::t(S::RemoteIdle).into(),
        1 => i18n::t(S::RemoteOne).into(),
        _ => i18n::tf(S::RemoteMany, &[&count]).into(),
    }
}

/// The Mac pairing card: QR code to link a phone, connection status, and action buttons.
pub(super) fn draw_card(
    ctx: &mut Ctx,
    card: &mut Card,
    link: Option<&Remote>,
    win: (f32, f32),
    top: f32,
    now: Instant,
) {
    let theme = ctx.theme;
    let s = ctx.scale;
    let k = crate::anim::opening(card.opened, now);
    let drop = ((1.0 - k) * crate::anim::OPEN_DROP_PT * s).round();
    let mark = ctx.frame.mark();
    const UI: u8 = font::UI;
    const BOLD: u8 = font::UI | font::BOLD;
    const SMALL: u8 = font::UI | font::SMALL;
    let ui_h = ctx.fonts.cell(UI).h;
    let small_h = ctx.fonts.cell(SMALL).h;
    if ctx.redact && card.qr.is_some() {
        card.hide_qr();
    }
    let pairing = card.qr.is_some();
    // In short windows place the QR and explanation side by side, with buttons underneath.
    let beside = pairing && win.1 - top < 430.0 * s;
    let compact = beside || win.1 - top < 250.0 * s;
    let pad = (if compact { 10.0 } else { 24.0 } * s).round();
    let max_w = if beside { 560.0 } else { 420.0 };
    let w = (max_w * s).min(win.0 - if compact { 16.0 } else { 40.0 } * s).max(260.0 * s).round();
    let inner = w - 2.0 * pad;
    let btn_h = (if compact { 28.0 } else { 34.0 } * s).round();
    let section_gap = (if compact { 7.0 } else { 18.0 } * s).round();
    let chrome = 2.0 * pad + btn_h + section_gap;
    let room = win.1 - top - chrome - 20.0 * s;
    let side = if beside { room.min(inner * 0.39).max(70.0 * s).floor() } else { 0.0 };
    let text_w = if beside { inner - side - 12.0 * s } else { inner };
    let body_style = if beside { SMALL } else { UI };
    let body = if ctx.redact {
        S::RemotePrivate
    } else if beside {
        S::RemoteBodyShort
    } else if pairing {
        S::RemoteBody
    } else {
        S::RemoteManage
    };
    let body_lines = wrap(ctx, i18n::t(body), text_w, body_style);
    let note_lines = if compact { Vec::new() } else { wrap(ctx, i18n::t(S::RemoteAwake), inner, SMALL) };
    let line_gap = (ctx.fonts.cell(body_style).h * if compact { 1.15 } else { 1.35 }).round();
    let header = (ui_h * 1.4 + if compact { 4.0 } else { 12.0 } * s).round();
    let text_h = header
        + body_lines.len() as f32 * line_gap
        + section_gap
        + line_gap
        + note_lines.len() as f32 * (small_h * 1.35).round();
    let qr_space = if pairing && !beside {
        let wanted = (220.0 * s).min(inner).round() + section_gap;
        wanted.min((room - text_h).max(130.0 * s + section_gap))
    } else {
        0.0
    };
    let h = chrome + side.max(text_h + qr_space);
    let x = ((win.0 - w) / 2.0).round();
    let y = (top + ((win.1 - top - h) / 2.0).max(16.0 * s) * 0.6 - drop).round();
    let panel = Rect::new(x, y, w, h.round());
    card.panel = panel;
    card.hits.clear();

    ctx.frame.rect(L_TOP, 0.0, 0.0, win.0, win.1, Color([0.0, 0.0, 0.0, if theme.dark { 0.45 } else { 0.18 }]));
    let radius = (12.0 * s).round();
    ctx.rounded(L_TOP, Rect::new(x - s, y - s, w + 2.0 * s, panel.h + 2.0 * s), radius + s, theme.border);
    let card_bg = if theme.dark { theme.bg.mix(theme.fg, 0.04) } else { theme.bg };
    ctx.rounded(L_TOP, panel, radius, card_bg);

    // Title and escape shortcut to close.
    let tx = x + w - pad - text_w;
    let mut cy = y + pad + ((side - text_h).max(0.0) / 2.0).round();
    ctx.text(L_TOP, tx, cy, i18n::t(S::RemoteTitle), theme.fg, BOLD);
    let close_mid = cy + ui_h / 2.0;
    let close_w = ctx.keys_width_in("esc", SMALL);
    let key_fg = if card.hover == Some(Button::Close) { theme.fg } else { theme.muted };
    ctx.keys_in(L_TOP, "esc", x + w - pad, close_mid, card_bg, key_fg, SMALL);
    card.hits.push((
        Button::Close,
        Rect::new(x + w - pad - close_w - 6.0 * s, cy - 6.0 * s, close_w + 12.0 * s, ui_h + 12.0 * s),
    ));
    cy += header;
    for l in &body_lines {
        ctx.text(L_TOP, tx, cy, l, theme.muted, body_style);
        cy += line_gap;
    }
    cy += section_gap;

    // QR code: dark on light even in dark themes, since cameras scan it more reliably that way.
    if let Some(qr) = &card.qr {
        let qr_box = if beside { side } else { qr_space - section_gap };
        let qx = if beside { x + pad } else { (x + (w - qr_box) / 2.0).round() };
        let qy = if beside { y + pad } else { cy };
        ctx.rounded(L_TOP, Rect::new(qx, qy, qr_box, qr_box), (10.0 * s).round(), Color([1.0; 4]));
        let quiet = 4;
        let n = qr.width() + 2 * quiet;
        let m = (qr_box / n as f32).floor().max(1.0);
        let used = m * n as f32;
        let ox = (qx + (qr_box - used) / 2.0).round() + quiet as f32 * m;
        let oy = (qy + (qr_box - used) / 2.0).round() + quiet as f32 * m;
        let dark = Color([0.04, 0.04, 0.05, 1.0]);
        for r in 0..qr.width() {
            let mut c = 0;
            while c < qr.width() {
                if qr[(c, r)] != qrcode::Color::Dark {
                    c += 1;
                    continue;
                }
                let start = c;
                while c < qr.width() && qr[(c, r)] == qrcode::Color::Dark {
                    c += 1;
                }
                ctx.frame.rect(L_TOP, ox + start as f32 * m, oy + r as f32 * m, (c - start) as f32 * m, m, dark);
            }
        }
    }
    cy += qr_space;

    // Connection status: colored dot and label.
    let (dot, status) = match link.map(|r| (&r.link, &r.phones)) {
        Some((_, phones)) if !phones.is_empty() => {
            let names = phones.iter().map(|p| phone_name(&p.name)).collect::<Vec<_>>().join(", ");
            (theme.success, format!("{} · {names}", connection_count(phones.len())))
        },
        Some((LinkState::Online, _)) => (theme.accent, i18n::t(S::RemoteReady).to_string()),
        Some((LinkState::Failed(e), _)) => (theme.error, i18n::tf(S::RemoteFailed, &[&e])),
        Some((LinkState::Busy, _)) => (theme.muted, i18n::t(S::RemoteBusy).to_string()),
        Some((LinkState::Replaced, _)) => (theme.error, i18n::t(S::RemoteReplaced).to_string()),
        _ => (theme.muted, i18n::t(S::RemoteConnecting).to_string()),
    };
    let d = (8.0 * s).round();
    let dot_y = (cy + (ctx.fonts.cell(body_style).h - d) / 2.0).round();
    ctx.rounded(L_TOP, Rect::new(tx, dot_y, d, d), d / 2.0, dot);
    let status = ctx.fit(&status, text_w - d - 8.0 * s, body_style);
    ctx.text(L_TOP, tx + d + (8.0 * s).round(), cy, &status, theme.fg, body_style);
    cy += line_gap;
    for l in &note_lines {
        ctx.text(L_TOP, x + pad, cy, l, theme.muted, SMALL);
        cy += (small_h * 1.35).round();
    }
    // Buttons.
    let cy = y + h - pad - btn_h;
    let gap = (8.0 * s).round();
    let buttons = [
        if pairing {
            (Button::Copy, i18n::t(S::RemoteCopy), true)
        } else {
            (Button::ShowCode, i18n::t(S::RemoteShow), false)
        },
        (Button::NewCode, i18n::t(S::RemoteNewCode), false),
        (Button::Off, i18n::t(S::RemoteOff), false),
    ];
    let buttons = &buttons[usize::from(ctx.redact)..];
    let bw = ((inner + gap) / buttons.len() as f32 - gap).floor();
    let style = if bw < 100.0 * s { SMALL } else { UI };
    let text_y = (cy + (btn_h - ctx.fonts.cell(style).h) / 2.0).round();
    for (i, &(b, label, primary)) in buttons.iter().enumerate() {
        let r = Rect::new(x + pad + i as f32 * (bw + gap), cy, bw, btn_h);
        let hover = card.hover == Some(b);
        let (bg, fg) = if b == Button::Off {
            (theme.error.alpha(if hover { 0.22 } else { 0.12 }), revoke_color(theme))
        } else if primary {
            (
                if hover { theme.accent.mix(theme.fg, 0.12) } else { theme.accent },
                if theme.dark { theme.bg } else { Color([1.0; 4]) },
            )
        } else {
            (theme.fg.alpha(if hover { 0.13 } else { 0.07 }), theme.fg)
        };
        ctx.rounded(L_TOP, r, (8.0 * s).round(), bg);
        let label = if b == Button::Off { revoke_label(ctx, bw, style) } else { label };
        let label = ctx.fit(label, bw - 12.0 * s, style);
        let tw = ctx.text_width_in(&label, style);
        ctx.text(L_TOP, (r.x + (bw - tw) / 2.0).round(), text_y, &label, fg, style);
        card.hits.push((b, r));
    }
    if k < 1.0 {
        ctx.frame.fade_since(mark, k);
    }
}

fn revoke_label(ctx: &Ctx, width: f32, style: u8) -> &'static str {
    let full = i18n::t(S::RemoteOff);
    if ctx.text_width_in(full, style) + 12.0 * ctx.scale <= width {
        full
    } else {
        i18n::t(S::RemoteOffShort)
    }
}

fn revoke_color(theme: &crate::config::Theme) -> Color {
    theme.error.mix(theme.fg, if theme.dark { 0.12 } else { 0.25 })
}

/// Drawn above the card and command palette. Clicking also invalidates the saved link.
pub(super) fn draw_revoke(ctx: &mut Ctx, r: Rect, over: f32) {
    let style = font::UI | font::SMALL | font::BOLD;
    let label = revoke_label(ctx, r.w, style);
    let x = r.x + (r.w - ctx.text_width_in(label, style)) / 2.0;
    let y = r.y + (r.h - ctx.fonts.cell(style).h) / 2.0;
    let color = ctx.theme.error;
    ctx.rounded(L_TOP, r, (6.0 * ctx.scale).round(), color.alpha(0.12 + 0.1 * over));
    ctx.text(L_TOP, x.round(), y.round(), label, revoke_color(ctx.theme), style);
}

/// The icon opens the card. The counter includes phones in the background.
pub(super) fn draw_bar_button(ctx: &mut Ctx, r: Rect, remote: &RemoteState, over: f32) {
    if r.w <= 0.0 {
        return;
    }
    let theme = ctx.theme;
    let radius = (6.0 * ctx.scale).round();
    let open = remote.card.is_some();
    let count = remote.link.as_ref().map_or(0, |l| l.phones.len());
    if count > 0 {
        ctx.rounded(L_UI, r, radius, theme.success.alpha(0.12 + 0.08 * over));
    } else if open {
        ctx.rounded(L_UI, r, radius, theme.accent.alpha(0.18));
    } else if over > 0.0 {
        ctx.rounded(L_UI, r, radius, theme.chrome.mix(theme.fg, 0.08).alpha(over));
    }
    let px = (r.h * 0.52).round();
    let color = if count > 0 {
        theme.success
    } else if open {
        theme.accent
    } else if remote.link.is_some() {
        theme.fg
    } else {
        theme.muted.mix(theme.fg, over)
    };
    if let Some(g) = ctx.renderer.icon(crate::icons::Icon::Smartphone, px as u32) {
        ctx.frame.glyph(L_UI, &g, (r.x + (r.h - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round(), color);
    }
    if r.w > r.h {
        let style = font::UI | font::SMALL | font::BOLD;
        let y = r.y + (r.h - ctx.fonts.cell(style).h) / 2.0;
        let text = connection_count(count);
        ctx.text(L_UI, r.x + r.h, y.round(), &text, if count == 0 { theme.muted } else { color }, style);
    } else if count > 0 {
        let d = (6.0 * ctx.scale).round();
        ctx.rounded(L_UI, Rect::new(r.x + r.w - d, r.y, d, d), d / 2.0, color);
    }
}

/// Clips push notification text by character count (RFC 8291 caps payloads at 4 KiB).
fn clip_push(s: &str, max_chars: usize) -> String {
    let mut iter = s.chars();
    let head: String = iter.by_ref().take(max_chars).collect();
    if iter.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// Agent identifier for the web client (`claude`, `codex`…).
fn agent_id(a: crate::agents::Agent) -> String {
    format!("{a:?}").to_lowercase()
}

/// Only the session list allows answering without opening the pane. Keystrokes and text always
/// target the pane this phone is currently viewing.
fn allowed(msg: &Value, visible: bool, pane: Option<usize>, current: Option<usize>) -> bool {
    match msg["t"].as_str() {
        Some("hi") => true,
        Some("view") => visible && (pane.is_some() || msg.get("pane") == Some(&Value::Null)),
        Some("answer") => visible && pane.is_some() && msg["yes"].is_boolean() && msg["seen"].is_string(),
        Some("key" | "wheel" | "text" | "send") => visible && pane.is_some() && pane == current,
        _ => false,
    }
}

/// Named keys from the mobile shortcut row.
fn key_bytes(key: &str, app_cursor: bool) -> Option<Vec<u8>> {
    let arrow = |c: u8| if app_cursor { vec![0x1b, b'O', c] } else { vec![0x1b, b'[', c] };
    Some(match key {
        "esc" => vec![0x1b],
        "enter" => vec![b'\r'],
        "tab" => vec![b'\t'],
        "btab" => b"\x1b[Z".to_vec(),
        "bs" => vec![0x7f],
        "up" => arrow(b'A'),
        "down" => arrow(b'B'),
        "right" => arrow(b'C'),
        "left" => arrow(b'D'),
        "pgup" => b"\x1b[5~".to_vec(),
        "pgdn" => b"\x1b[6~".to_vec(),
        "ctrl-c" => vec![0x03],
        "ctrl-d" => vec![0x04],
        "ctrl-l" => vec![0x0c],
        "ctrl-r" => vec![0x12],
        "ctrl-z" => vec![0x1a],
        _ => return None,
    })
}

/// Finger drag on mobile, matching the scroll wheel on Mac (see `App::on_scroll`): `n` lines
/// (positive = up) at cell `at` (col, row). Emits mouse reports if the program requested them
/// (full-screen Claude Code); otherwise arrow keys on the alternate screen. Nothing on the normal
/// screen: the phone already has scrollback and scrolls locally.
fn wheel_bytes(mode: TermMode, n: i64, at: (usize, usize)) -> Option<Vec<u8>> {
    if n == 0 {
        return None;
    }
    let times = n.unsigned_abs() as usize;
    if mode.intersects(TermMode::MOUSE_MODE) {
        let (col, row) = at;
        let b: u8 = if n > 0 { 64 } else { 65 };
        let one = if mode.contains(TermMode::SGR_MOUSE) {
            format!("\x1b[<{b};{};{}M", col + 1, row + 1).into_bytes()
        } else if col + 33 > 255 || row + 33 > 255 {
            return None;
        } else {
            vec![0x1b, b'[', b'M', 32 + b, 33 + col as u8, 33 + row as u8]
        };
        Some(one.repeat(times))
    } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
        Some(if n > 0 { b"\x1bOA" } else { b"\x1bOB" }.repeat(times))
    } else {
        None
    }
}

/// Wraps text into lines at most `max` pixels wide.
fn wrap(ctx: &Ctx, text: &str, max: f32, style: u8) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let candidate = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
        if !line.is_empty() && ctx.text_width_in(&candidate, style) > max {
            out.push(std::mem::take(&mut line));
            line = word.to_string();
        } else {
            line = candidate;
        }
    }
    if !line.is_empty() {
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hiding_the_qr_drops_the_code_and_old_copy_target() {
        let mut card = Card::new(Some("https://relay.example/#test"));
        let copy = Rect::new(12.0, 24.0, 80.0, 30.0);
        card.hits.push((Button::Copy, copy));
        card.hover = Some(Button::Copy);
        assert!(card.qr.is_some());
        assert_eq!(card.hit(16.0, 30.0), Some(Button::Copy));
        card.hide_qr();
        assert!(card.qr.is_none() && card.hover.is_none());
        assert_eq!(card.hit(16.0, 30.0), None);
        assert!(Card::new(None).qr.is_none());
    }

    #[test]
    fn arrows_follow_the_cursor_mode() {
        assert_eq!(key_bytes("up", false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes("up", true).unwrap(), b"\x1bOA");
        assert_eq!(key_bytes("enter", false).unwrap(), b"\r");
        assert_eq!(key_bytes("ctrl-c", false).unwrap(), vec![3]);
        assert_eq!(key_bytes("rm -rf", false), None);
    }

    #[test]
    fn wheel_follows_the_mouse_mode() {
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE | TermMode::ALT_SCREEN;
        assert_eq!(wheel_bytes(sgr, 2, (4, 9)).unwrap(), b"\x1b[<64;5;10M\x1b[<64;5;10M");
        assert_eq!(wheel_bytes(sgr, -1, (0, 0)).unwrap(), b"\x1b[<65;1;1M");
        let x10 = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(wheel_bytes(x10, 1, (0, 0)).unwrap(), vec![0x1b, b'[', b'M', 96, 33, 33]);
        let alt = TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL;
        assert_eq!(wheel_bytes(alt, -2, (0, 0)).unwrap(), b"\x1bOB\x1bOB");
        assert_eq!(wheel_bytes(TermMode::empty(), 3, (0, 0)), None);
        assert_eq!(wheel_bytes(sgr, 0, (0, 0)), None);
    }

    #[test]
    fn the_state_is_only_sent_again_when_something_changes() {
        let state = || json!({"sessions":[{"id":1,"state":"working"},{"id":2,"state":"shell"}]});
        let start = Instant::now();
        let at = |started, secs| timed_state(state(), &[Some(started), None], start + Duration::from_secs(secs));
        let (first, key) = at(start, 5);
        assert_eq!(first["sessions"][0]["since"], 5);
        assert!(first["sessions"][1]["since"].is_null());
        // Time passing alone is not a change…
        let (later, same) = at(start, 65);
        assert_eq!(later["sessions"][0]["since"], 65);
        assert_eq!(key, same);
        // …but restarting the same command is, and so is a state change.
        assert_ne!(at(start + Duration::from_secs(60), 65).1, key);
        let mut done = state();
        done["sessions"][0]["state"] = "done".into();
        assert_ne!(timed_state(done, &[Some(start), None], start).1, key);
    }

    #[test]
    fn remote_writes_require_the_visible_current_view() {
        for kind in ["key", "text", "wheel", "send"] {
            let msg = json!({"t":kind});
            assert!(allowed(&msg, true, Some(12), Some(12)));
            assert!(!allowed(&msg, true, Some(12), Some(13)));
            assert!(!allowed(&msg, true, Some(12), None));
            assert!(!allowed(&msg, false, Some(12), Some(12)));
            assert!(!allowed(&msg, true, None, None));
        }
    }

    #[test]
    fn permission_requires_an_explicit_answer_and_the_question_shown() {
        let msg = json!({"t":"answer","yes":false,"seen":"question\ncommand"});
        assert!(allowed(&msg, true, Some(1), None));
        assert!(!allowed(&msg, false, Some(1), None));
        assert!(!allowed(&json!({"t":"answer","yes":true}), true, Some(1), None));
        assert!(!allowed(&json!({"t":"answer","seen":"question"}), true, Some(1), None));
        assert!(!allowed(&json!({"t":"answer","yes":"true","seen":"question"}), true, Some(1), None));
    }

    #[test]
    fn push_text_is_clipped_cleanly_on_unicode_boundaries() {
        assert_eq!(clip_push("hola", 10), "hola");
        assert_eq!(clip_push("ñandú🚀extra", 6), "ñandú🚀…");
    }
}
