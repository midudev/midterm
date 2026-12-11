//! El control remoto desde el móvil (ver `crate::remote`) dentro de la App: qué sesiones ve el
//! móvil, qué hace cada orden suya, los paneles que se ajustan a su pantalla, los avisos push y
//! la tarjeta del Mac con el QR para vincularlo.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};

use super::*;
use crate::agentstatus::{self, State};
use crate::config::Color;
use crate::font;
use crate::renderer::{L_TOP, L_UI};
use crate::remote::{self, screen::Mirror, Event, LinkState, Remote};

/// Sin tocar el Mac este rato, los avisos de los agentes van también al móvil.
const AWAY_SECS: f64 = 45.0;

#[derive(Default)]
pub(super) struct RemoteState {
    pub(super) link: Option<Remote>,
    /// Qué panel mira cada móvil, y si se ha ajustado a su pantalla.
    views: HashMap<String, (usize, bool)>,
    /// Paneles ajustados a un móvil: el tamaño al que vuelven.
    fits: HashMap<usize, Dims>,
    /// Logos que ya tienen los móviles.
    logos: HashSet<String>,
    mac: String,
    pub(super) card: Option<Card>,
}

impl RemoteState {
    /// Un panel ajustado al móvil no cambia de tamaño con la ventana: se apunta el nuevo para
    /// cuando el móvil lo suelte. true si es uno de esos.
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
    Copy,
    NewCode,
    Off,
}

pub(super) struct Card {
    opened: Instant,
    hover: Option<Button>,
    hits: Vec<(Button, Rect)>,
    panel: Rect,
    /// El QR del enlace (módulos oscuros) y su lado.
    qr: Vec<bool>,
    qr_side: usize,
}

impl Card {
    fn new(url: &str) -> Card {
        let (qr, qr_side) = match qrcode::QrCode::with_error_correction_level(url, qrcode::EcLevel::M) {
            Ok(code) => {
                let side = code.width();
                (code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect(), side)
            },
            Err(_) => (Vec::new(), 0),
        };
        Card { opened: Instant::now(), hover: None, hits: Vec::new(), panel: Rect::default(), qr, qr_side }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Button> {
        self.hits.iter().find(|(_, r)| r.contains(x, y)).map(|(b, _)| *b)
    }
}

impl App {
    /// Al abrir midterm: si el control remoto estaba activo, se vuelve a conectar.
    pub(super) fn remote_boot(&mut self) {
        let saved = remote::load();
        if saved.on {
            if let Some(key) = saved.key.as_deref().and_then(remote::link::Key::from_b64) {
                self.remote_start(key, &saved);
            }
        }
    }

    fn remote_start(&mut self, key: remote::link::Key, saved: &remote::Saved) {
        let relay = remote::relay_url(saved);
        self.remote.link = Remote::start(self.proxy.clone(), key, relay);
        self.remote.logos.clear();
        if self.remote.mac.is_empty() {
            self.remote.mac = remote::computer_name();
        }
    }

    /// Menú «Control remoto…»: lo activa (con su clave, la primera vez) y enseña el QR.
    pub(super) fn open_remote_card(&mut self) {
        if self.remote.card.is_some() {
            self.remote.card = None;
            self.redraw_all();
            return;
        }
        let mut saved = remote::load();
        let key = saved.key.as_deref().and_then(remote::link::Key::from_b64).or_else(remote::link::Key::random);
        let Some(key) = key else { return };
        if !saved.on || saved.key.as_deref() != Some(&key.b64()) {
            saved.on = true;
            saved.key = Some(key.b64());
            remote::save(&saved);
        }
        if self.remote.link.is_none() {
            self.remote_start(key, &saved);
        }
        let Some(r) = &self.remote.link else { return };
        self.palette = None;
        self.remote.card = Some(Card::new(&r.url()));
        self.set_cursor_icon(CursorIcon::Default);
        self.redraw_all();
    }

    fn remote_stop(&mut self) {
        for phone in self.remote.views.keys().cloned().collect::<Vec<_>>() {
            self.remote_unview(&phone);
        }
        self.remote.link = None;
        let mut saved = remote::load();
        saved.on = false;
        remote::save(&saved);
    }

    /// Clave nueva: los móviles vinculados dejan de tener acceso.
    fn remote_rekey(&mut self) {
        let Some(key) = remote::link::Key::random() else { return };
        if let Some(r) = &self.remote.link {
            r.forget();
        }
        for phone in self.remote.views.keys().cloned().collect::<Vec<_>>() {
            self.remote_unview(&phone);
        }
        self.remote.link = None;
        let mut saved = remote::load();
        saved.key = Some(key.b64());
        saved.on = true;
        remote::save(&saved);
        self.remote_start(key, &saved);
        if let (Some(r), Some(card)) = (&self.remote.link, self.remote.card.as_mut()) {
            let opened = card.opened;
            *card = Card::new(&r.url());
            card.opened = opened;
        }
        self.toast(i18n::t(S::RemoteRekeyed));
    }

    pub(super) fn remote_event(&mut self, ev: Event) {
        match ev {
            Event::Link(state) => {
                if let Some(r) = self.remote.link.as_mut() {
                    r.link = state;
                }
                if self.remote.card.is_some() {
                    self.redraw_all();
                }
            },
            Event::Phones(list) => {
                let Some(r) = self.remote.link.as_mut() else { return };
                let new: Vec<String> =
                    list.iter().filter(|p| !r.phones.iter().any(|q| q.id == p.id)).map(|p| p.name.clone()).collect();
                // Un móvil que se bloquea o cambia de app suelta su panel: vuelve a su tamaño
                // en el Mac. Al volver, el móvil lo pide otra vez.
                let hidden: Vec<String> = list.iter().filter(|p| !p.visible).map(|p| p.id.clone()).collect();
                r.phones = list;
                for phone in hidden {
                    self.remote_unview(&phone);
                }
                let Some(r) = self.remote.link.as_mut() else { return };
                // Alguien nuevo: que reciba el estado aunque no haya cambiado.
                if !new.is_empty() {
                    r.sent_state.clear();
                    let name = new.into_iter().find(|n| !n.is_empty()).unwrap_or_else(|| "📱".into());
                    self.toast(i18n::tf(S::RemoteJoined, &[&name]));
                }
                self.redraw_all();
            },
            Event::Gone(phone) => self.remote_unview(&phone),
            Event::Msg { phone, msg } => self.remote_msg(&phone, &msg),
            Event::Tick => self.remote_tick(),
        }
    }

    fn remote_note(&self, phone: &str, text: &str) {
        if let Some(r) = &self.remote.link {
            r.send(Some(phone), json!({ "t": "note", "text": text }));
        }
    }

    fn remote_msg(&mut self, phone: &str, msg: &Value) {
        let pane = msg["pane"].as_u64().map(|p| p as usize);
        match msg["t"].as_str().unwrap_or_default() {
            "hi" => {
                let state = self.remote_state();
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
                let working = self.panes.get(&id).is_some_and(|p| {
                    p.may_have_agent()
                        && agentstatus::status(&p.shared.lock(), p.agent, Instant::now())
                            .is_some_and(|st| st.state == State::Working)
                });
                if working {
                    // Como en el Mac: lo que se escribe mientras el agente trabaja, a la cola.
                    if self.queue.push(id, text) {
                        let n = self.queue.len(id);
                        self.remote_note(phone, &i18n::tf(S::RemoteQueued, &[&n]));
                        self.redraw_all();
                    } else {
                        self.remote_note(phone, i18n::t(S::RemoteQueueFull));
                    }
                } else {
                    self.send_prompt_to_pane(id, &text);
                }
            },
            "answer" => {
                if let Some(id) = pane.filter(|p| self.panes.contains_key(p)) {
                    // `seen`: la pregunta que enseñaba el móvil (las versiones anteriores no la mandan).
                    let seen = msg["seen"].as_str().map(str::to_string);
                    self.respond_permission(id, msg["yes"].as_bool().unwrap_or(false), seen);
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
        // El panel vuelve a su tamaño cuando ningún móvil lo tiene ajustado.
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

    /// Mientras hay móviles: si las sesiones han cambiado, se les manda el estado nuevo.
    pub(super) fn remote_tick(&mut self) {
        let Some(r) = &self.remote.link else { return };
        if r.phones.is_empty() {
            return;
        }
        // Paneles que se miraban y ya no existen.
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
        let state = self.remote_state();
        let logos = self.remote_logos(false);
        let text = state.to_string();
        let Some(r) = self.remote.link.as_mut() else { return };
        if logos["svg"].as_object().is_some_and(|m| !m.is_empty()) {
            r.send(None, logos);
        }
        if r.sent_state != text {
            r.send(None, state);
            r.sent_state = text;
        }
    }

    /// Los logos de los agentes que hay abiertos (`all`) o solo los que aún no se han mandado.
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

    /// Lo que ve el móvil en la lista: los agentes (como en la barra lateral, con lo que te
    /// piden) y las terminales.
    fn remote_state(&self) -> Value {
        let now = Instant::now();
        let mut sessions = Vec::new();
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
                .map(|p| smartglue::waiting_notice_content(st, &p.shared.lock().term, p.agent.is_some()))
                .map(|w| json!({ "text": w.text, "detail": w.detail, "mono": w.detail_mono, "permission": w.permission }));
            sessions.push(json!({
                "id": row.pane,
                "kind": "agent",
                "name": st.name,
                "agent": st.agent.map(agent_id),
                "topic": row.topic,
                "place": row.project,
                "state": state,
                "since": st.since.map(|t| now.saturating_duration_since(t).as_secs()),
                "turn": turn.map(|d| d.as_secs()),
                "msg": st.msg.as_deref().and_then(agentstatus::clean_msg),
                "bg": st.background,
                "ask": ask,
                "queued": self.queue.len(row.pane),
            }));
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
                        Some((cmd, started)) => {
                            ("running", cmd.map(|c| one_line(&c)), started.map(|t| now.saturating_duration_since(t).as_secs()))
                        },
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
                        "since": since,
                    }));
                });
            }
        }
        json!({ "t": "state", "mac": self.remote.mac, "theme": self.remote_theme(), "sessions": sessions })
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

    /// Un agente te espera o ha terminado: los móviles lo ven al momento y, si llevas un rato
    /// sin tocar el Mac, les llega un aviso.
    pub(super) fn remote_agent_event(&mut self, pane: usize, done: Option<(bool, f32)>) {
        if self.remote.link.is_none() {
            return;
        }
        self.remote_tick();
        // En el banco de pruebas se puede fingir que no estás delante del Mac.
        let away = crate::os::idle_seconds() >= AWAY_SECS
            || (cfg!(feature = "bench") && std::env::var_os("MIDTERM_REMOTE_AWAY").is_some());
        if !away {
            return;
        }
        let Some(p) = self.panes.get(&pane) else { return };
        let (st, ask) = {
            let sh = p.shared.lock();
            let st = agentstatus::status(&sh, p.agent, Instant::now());
            let ask = st.as_ref().filter(|_| done.is_none()).map(|st| smartglue::waiting_notice_content(st, &sh.term, p.agent.is_some()));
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
        if let Some(r) = &self.remote.link {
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
            Button::Copy => {
                if let Some(r) = &self.remote.link {
                    self.clipboard.set(&r.url());
                    self.toast(i18n::t(S::RemoteCopied));
                }
            },
            Button::NewCode => self.remote_rekey(),
            Button::Off => {
                self.remote.card = None;
                self.remote_stop();
                self.toast(i18n::t(S::RemoteTurnedOff));
                self.redraw_all();
            },
        }
    }
}

/// La tarjeta del Mac: el QR para vincular el móvil, cómo está la conexión y sus botones.
pub(super) fn draw_card(ctx: &mut Ctx, card: &mut Card, link: Option<&Remote>, win: (f32, f32), top: f32, now: Instant) {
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
    let pad = (24.0 * s).round();
    let w = (420.0 * s).min(win.0 - 40.0 * s).max(260.0 * s).round();
    let inner = w - 2.0 * pad;
    let body_lines = wrap(ctx, i18n::t(S::RemoteBody), inner, UI);
    let note_lines = wrap(ctx, i18n::t(S::RemoteAwake), inner, SMALL);
    let qr_box = (220.0 * s).min(inner).round();
    let line_gap = (ui_h * 1.35).round();
    let btn_h = (34.0 * s).round();
    let h = pad
        + ui_h * 1.4
        + (12.0 * s).round()
        + body_lines.len() as f32 * line_gap
        + (18.0 * s).round()
        + qr_box
        + (18.0 * s).round()
        + line_gap
        + note_lines.len() as f32 * (small_h * 1.35).round()
        + (18.0 * s).round()
        + btn_h
        + pad;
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

    // Título y la tecla para cerrar.
    let mut cy = y + pad;
    ctx.text(L_TOP, x + pad, cy, i18n::t(S::RemoteTitle), theme.fg, BOLD);
    let close_mid = cy + ui_h / 2.0;
    let close_w = ctx.keys_width_in("esc", SMALL);
    let key_fg = if card.hover == Some(Button::Close) { theme.fg } else { theme.muted };
    ctx.keys_in(L_TOP, "esc", x + w - pad, close_mid, card_bg, key_fg, SMALL);
    card.hits.push((Button::Close, Rect::new(x + w - pad - close_w - 6.0 * s, cy - 6.0 * s, close_w + 12.0 * s, ui_h + 12.0 * s)));
    cy += (ui_h * 1.4 + 12.0 * s).round();
    for l in &body_lines {
        ctx.text(L_TOP, x + pad, cy, l, theme.muted, UI);
        cy += line_gap;
    }
    cy += (18.0 * s).round();

    // El QR: oscuro sobre claro aunque el tema sea oscuro, que es como mejor lo leen las cámaras.
    let qx = (x + (w - qr_box) / 2.0).round();
    ctx.rounded(L_TOP, Rect::new(qx, cy, qr_box, qr_box), (10.0 * s).round(), Color([1.0, 1.0, 1.0, 1.0]));
    if card.qr_side > 0 {
        let quiet = 2;
        let n = card.qr_side + 2 * quiet;
        let m = (qr_box / n as f32).floor().max(1.0);
        let used = m * n as f32;
        let ox = (qx + (qr_box - used) / 2.0).round() + quiet as f32 * m;
        let oy = (cy + (qr_box - used) / 2.0).round() + quiet as f32 * m;
        let dark = Color([0.04, 0.04, 0.05, 1.0]);
        for r in 0..card.qr_side {
            let row = &card.qr[r * card.qr_side..(r + 1) * card.qr_side];
            let mut c = 0;
            while c < card.qr_side {
                if !row[c] {
                    c += 1;
                    continue;
                }
                let start = c;
                while c < card.qr_side && row[c] {
                    c += 1;
                }
                ctx.frame.rect(L_TOP, ox + start as f32 * m, oy + r as f32 * m, (c - start) as f32 * m, m, dark);
            }
        }
    }
    cy += qr_box + (18.0 * s).round();

    // Cómo está: el punto de color y su texto.
    let (dot, status) = match link.map(|r| (&r.link, &r.phones)) {
        Some((_, phones)) if !phones.is_empty() => {
            let names: Vec<&str> = phones.iter().map(|p| p.name.as_str()).filter(|n| !n.is_empty()).collect();
            let who = if names.is_empty() { phones.len().to_string() } else { names.join(", ") };
            (theme.success, i18n::tf(S::RemoteConnected, &[&who]))
        },
        Some((LinkState::Online, _)) => (theme.accent, i18n::t(S::RemoteReady).to_string()),
        Some((LinkState::Failed(e), _)) => (theme.error, i18n::tf(S::RemoteFailed, &[&e])),
        _ => (theme.muted, i18n::t(S::RemoteConnecting).to_string()),
    };
    let d = (8.0 * s).round();
    ctx.rounded(L_TOP, Rect::new(x + pad, (cy + (ui_h - d) / 2.0).round(), d, d), d / 2.0, dot);
    let status = ctx.fit(&status, inner - d - 8.0 * s, UI);
    ctx.text(L_TOP, x + pad + d + (8.0 * s).round(), cy, &status, theme.fg, UI);
    cy += line_gap;
    for l in &note_lines {
        ctx.text(L_TOP, x + pad, cy, l, theme.muted, SMALL);
        cy += (small_h * 1.35).round();
    }
    cy += (18.0 * s).round();

    // Botones.
    let gap = (8.0 * s).round();
    let bw = ((inner - 2.0 * gap) / 3.0).floor();
    let buttons = [
        (Button::Copy, i18n::t(S::RemoteCopy), true),
        (Button::NewCode, i18n::t(S::RemoteNewCode), false),
        (Button::Off, i18n::t(S::RemoteOff), false),
    ];
    for (i, (b, label, primary)) in buttons.into_iter().enumerate() {
        let r = Rect::new(x + pad + i as f32 * (bw + gap), cy, bw, btn_h);
        let hover = card.hover == Some(b);
        let (bg, fg) = if primary {
            (if hover { theme.accent.mix(theme.fg, 0.12) } else { theme.accent }, if theme.dark { theme.bg } else { Color([1.0; 4]) })
        } else {
            (theme.fg.alpha(if hover { 0.13 } else { 0.07 }), if b == Button::Off { theme.error } else { theme.fg })
        };
        ctx.rounded(L_TOP, r, (8.0 * s).round(), bg);
        let label = ctx.fit(label, bw - 12.0 * s, UI);
        let tw = ctx.text_width_in(&label, UI);
        ctx.text(L_TOP, (r.x + (bw - tw) / 2.0).round(), (r.y + (btn_h - ui_h) / 2.0).round(), &label, fg, UI);
        card.hits.push((b, r));
    }
    if k < 1.0 {
        ctx.frame.fade_since(mark, k);
    }
}

/// El botón de arriba a la derecha que abre la tarjeta. `open`: la tarjeta se ve; `on`: el
/// control remoto está activo (el icono no va apagado); `over`: el fundido bajo el ratón.
pub(super) fn draw_bar_button(ctx: &mut Ctx, r: Rect, open: bool, on: bool, over: f32) {
    if r.w <= 0.0 {
        return;
    }
    let theme = ctx.theme;
    let radius = (6.0 * ctx.scale).round();
    if open {
        ctx.rounded(L_UI, r, radius, theme.accent.alpha(0.18));
    } else if over > 0.0 {
        ctx.rounded(L_UI, r, radius, theme.chrome.mix(theme.fg, 0.08).alpha(over));
    }
    let px = (r.h * 0.52).round();
    let color = if open {
        theme.accent
    } else if on {
        theme.fg
    } else {
        theme.muted.mix(theme.fg, over)
    };
    if let Some(g) = ctx.renderer.icon(crate::icons::Icon::Smartphone, px as u32) {
        ctx.frame.glyph(L_UI, &g, (r.x + (r.w - px) / 2.0).round(), (r.y + (r.h - px) / 2.0).round(), color);
    }
}

/// El nombre de un agente para la web (`claude`, `codex`…).
fn agent_id(a: crate::agents::Agent) -> String {
    format!("{a:?}").to_lowercase()
}

/// Las teclas con nombre de la fila del móvil.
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

/// El dedo arrastrando en el móvil, como la rueda en el Mac (ver `App::on_scroll`): `n` filas
/// (positivo, hacia arriba) en la celda `at` (columna, fila). Informes de ratón si el programa los
/// ha pedido (Claude Code a pantalla completa); si no, en la pantalla alternativa, flechas. En la
/// normal, nada: el historial ya lo tiene el móvil y se desplaza solo.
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

/// Parte un texto en líneas de como mucho `max` de ancho.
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
}
