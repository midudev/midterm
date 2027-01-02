//! The browser within the App (see `crate::web` and `crate::webpane`): opening browser panes,
//! placing their page on top of the window after each frame, routing keyboard and mouse input to
//! them, and automatically opening web servers launched by terminals.
//!
//! Auto-opening: while any terminal has something running (an `npm run dev`, an agent…), every
//! `AUTO_EVERY` we inspect its processes' ports (only its own: it's cheap). A new web server
//! opens in a browser to the right of its tab, without stealing focus from the terminal. If the
//! tab already has a browser, it navigates there (or reloads if it is the same port: the server
//! restarted). If you close a server's browser, that port will not auto-open again from that
//! terminal.

use std::collections::HashSet;

use super::*;
use crate::ports::{Port, Watcher};
use crate::web::{self, host_view, WebView};
use crate::webpane::{Intent as WebIntent, WebPane};
use crate::webpip::{Intent as PipIntent, WebPip};

/// How often to check ports of terminals with something running.
const AUTO_EVERY: Duration = Duration::from_secs(2);
/// Time without active sessions before automatically closing the `agent-browser` PiP.
const PIP_IDLE_CLOSE: Duration = Duration::from_secs(5);
/// After an agent's last tool call, how long a page keeps rendering while hidden
/// (`App::web_drive`): roughly how long an agent takes between two checks.
const DRIVE_FOR: Duration = Duration::from_secs(120);
/// Page zoom: step size and bounds.
const ZOOM_STEP: f64 = 0.1;
const ZOOM_RANGE: (f64, f64) = (0.3, 3.0);

#[derive(Default)]
pub(super) struct AutoState {
    watcher: Option<Watcher>,
    in_flight: bool,
    last: Option<Instant>,
    /// On the last check there were terminals with something running.
    busy: bool,
    /// Terminal and port of `agent-browser` whose PiP was manually closed.
    pip_dismissed: HashSet<(usize, u16)>,
    /// Disables App Nap while an agent uses any browser (`App::web_drive`).
    awake: Option<web::Awake>,
}

/// Whether this is an HTTP(S) address on this machine (a local dev server).
fn is_local(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let name = if let Some(inner) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = inner.split_once(']') else { return false };
        if !tail.is_empty()
            && !tail.strip_prefix(':').is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return false;
        }
        return ipv6 == "::1";
    } else if let Some((h, port)) = authority.rsplit_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        h
    } else {
        authority
    };
    let lower = name.to_ascii_lowercase();
    matches!(lower.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0") || lower.ends_with(".localhost")
}

/// A server worth a browser: serves an HTML page (or is HTTPS, or redirects).
fn wanted(p: &Port) -> bool {
    p.is_web() && p.http.as_ref().is_some_and(|h| h.html || h.tls || (300..400).contains(&h.status))
}

impl App {
    /// The focused browser pane, if any.
    fn web_focused(&self) -> Option<usize> {
        self.focused_id().filter(|id| self.webs.contains_key(id) && !self.diff_focused())
    }

    fn web_in_tab(&self, ti: usize) -> Option<usize> {
        self.tabs.get(ti)?.root.find_pane(&|id| self.webs.contains_key(&id))
    }

    fn ensure_web_notify(&self) {
        let proxy = self.proxy.clone();
        web::set_notify(move |pane, ev| {
            let _ = proxy.send_event(UserEvent::Web(pane, ev));
        });
    }

    /// Opens `url` in the current tab's browser (or in a new one to the right) and focuses it:
    /// from the ports panel or bench. Without an embedded browser, opens in the system browser.
    pub(super) fn web_open(&mut self, url: &str) {
        // Without an embedded browser (Linux), open in the system browser.
        if !web::AVAILABLE {
            if crate::urls::safe_to_open(url) {
                platform::open(url);
            }
            return;
        }
        if self.tabs.get(self.active).is_none() {
            return;
        }
        let id = match self.web_in_tab(self.active) {
            Some(id) => {
                self.web_navigate(id, url);
                id
            },
            None => self.web_insert(self.active, url.to_string()),
        };
        self.focus_pane(id);
        self.redraw();
    }

    /// Inserts a new browser in tab `ti` as a rightmost column (half the width).
    pub(super) fn web_insert(&mut self, ti: usize, url: String) -> usize {
        self.ensure_web_notify();
        let id = self.next_id;
        self.next_id += 1;
        self.webs.insert(id, WebPane::new(url));
        // Create the view now (takes 30–60 ms): during the pane-open transition, the first frame
        // would be delayed by that much and the pane would appear halfway along the curve.
        if ti == self.active && !self.web_create(id) {
            self.toast(i18n::t(S::WebNoWebKit));
        }
        let tab = &mut self.tabs[ti];
        let old = std::mem::replace(&mut tab.root.tree, Node::leaf(usize::MAX));
        tab.root.tree = Node::Split { horizontal: true, ratio: 0.5, a: Box::new(old), b: Box::new(Node::leaf(id)) };
        self.structure_changed();
        id
    }

    /// Creates the view for page `id` and starts loading it, if it doesn't have one yet
    /// (`web_sync` creates it on display otherwise). Returns false if WebKit is unavailable.
    fn web_create(&mut self, id: usize) -> bool {
        match self.webs.get(&id) {
            None => return true,
            Some(w) if w.view.is_some() || w.failed => return !w.failed,
            Some(_) => self.ensure_web_notify(),
        }
        let Some(w) = self.webs.get_mut(&id) else { return true };
        w.view = WebView::new(id, web::DEFAULT_BG, self.cfg.isolated_browser);
        match &w.view {
            Some(v) => v.load(&w.url),
            None => w.failed = true,
        }
        !w.failed
    }

    /// `isolated_browser` changed: open pages start over at their current address, with or without
    /// the saved logins. WebKit cannot switch an existing view, and one left behind would keep
    /// offering agents the sessions the user has just hidden. Each view is recreated on display.
    pub(super) fn web_restart(&mut self) {
        for w in self.webs.values_mut().filter(|w| w.view.is_some()) {
            w.restart();
        }
        self.redraw_all();
    }

    pub(super) fn web_navigate(&mut self, id: usize, url: &str) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        w.url = url.to_string();
        w.stop_editing();
        if let Some(v) = &w.view {
            v.load(url);
        }
        self.redraw_pane(id);
    }

    /// Pane `id` has been closed.
    pub(super) fn web_closed(&mut self, id: usize) {
        if let Some(w) = self.webs.remove(&id) {
            self.web_bury(id, w);
        }
        self.web_pip_close_owner(id);
    }

    /// The page of closing pane `id`: if it leaves with a transition (`bury`), it animates out
    /// with its card instead of vanishing abruptly; otherwise it is dropped (and removed from the window).
    pub(super) fn web_bury(&mut self, id: usize, w: WebPane) {
        if let Some(d) = self.dying.iter_mut().find(|d| d.id == id) {
            d.web = Some(w);
        }
    }

    /// Closes any PiP belonging to terminal pane `owner`.
    pub(super) fn web_pip_close_owner(&mut self, owner: usize) {
        self.web_pips.retain(|_, pip| pip.owner != owner);
    }

    /// The visible PiP in the active tab of the current window, if any.
    fn active_pip_id(&self) -> Option<usize> {
        let tab = self.tabs.get(self.active)?;
        self.web_pips.iter().find(|(_, p)| tab.root.contains(p.owner)).map(|(id, _)| *id)
    }

    /// Content area of the current window (excluding tab bar and sidebar).
    fn pip_area(&self) -> Option<Rect> {
        let g = self.gfx.as_ref()?;
        let size = g.window.inner_size();
        let bar_h = self.layout.bar.as_ref().map(|b| b.height).unwrap_or(0.0);
        let side_w = self.sidebar_width();
        Some(Rect::new(side_w, bar_h, (size.width as f32 - side_w).max(0.0), (size.height as f32 - bar_h).max(0.0)))
    }

    pub(super) fn web_pip_unfocus(&mut self) {
        let mut changed = false;
        for pip in self.web_pips.values_mut() {
            if pip.focused {
                pip.focused = false;
                if let Some(v) = &pip.view {
                    v.unfocus();
                }
                changed = true;
            }
        }
        if changed {
            self.redraw();
        }
    }

    // ───────────────────────── Page overlay on the window ─────────────────────────

    /// After painting the current window: places each pane's page in position (or hides it),
    /// creating it the first time it is shown, and sets keyboard focus to the focused pane's page.
    /// `above`: floating frames (in pixels), bottom-to-top, as painted (each page clips out the
    /// ones above it); `left_above`: those from the space being left, for its pages while leaving.
    pub(super) fn web_sync(&mut self, above: &[(usize, [f32; 4])], left_above: &[(usize, [f32; 4])]) {
        if self.webs.is_empty() && self.web_pips.is_empty() && !self.dying.iter().any(|d| d.web.is_some()) {
            return;
        }
        // Cannot paint on top of a native view: when something covers the window, hide them.
        let covered =
            self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers();
        let visible: Vec<usize> = self
            .layout
            .panes
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| self.webs.contains_key(id) && !self.layout.folded.contains(id))
            .collect();
        // While switching spaces, pages in the space being left stay in place as they fade out
        // (`SpaceAnim::shift`).
        let leaving: Vec<usize> = match self.space_anim.as_ref().filter(|_| !covered) {
            Some(sa) => self.webs.keys().filter(|id| sa.left(**id) && !visible.contains(id)).copied().collect(),
            None => Vec::new(),
        };
        let active_pip = if covered { None } else { self.active_pip_id() };
        let pip_focused = active_pip.and_then(|id| self.web_pips.get(&id)).is_some_and(|p| p.focused);
        let focus = self.web_focused().filter(|_| !covered && !pip_focused);
        let bg = web::DEFAULT_BG;
        let mut failed = false;
        // Pages from a restored session are created here, the first time they are shown.
        if self.webs.values().any(|w| w.view.is_none() && !w.failed) {
            self.ensure_web_notify();
        }
        let Some(g) = self.gfx.as_ref() else { return };
        let Some(host) = host_view(&g.window) else { return };
        let scale = g.scale as f64;
        // Pages are AppKit views: they cover everything Metal draws, including floats above them.
        // Each page clips out floats above it and the PiP (in points).
        let pt = |[x, y, w, h]: [f32; 4]| [x, y, w, h].map(|v| v as f64 / scale);
        let hole = |(id, f): &(usize, [f32; 4])| (*id, (pt(*f), floatglue::RADIUS_PT as f64));
        let floats: Vec<(usize, crate::web::Hole)> = above.iter().map(hole).collect();
        let left_floats: Vec<(usize, crate::web::Hole)> = left_above.iter().map(hole).collect();
        let pip_hole = active_pip
            .and_then(|id| self.web_pips.get(&id))
            .map(|p| p.rect)
            .filter(|r| r.w > 0.0 && r.h > 0.0)
            .map(|r| (pt([r.x, r.y, r.w, r.h]), crate::webpip::RADIUS_PT as f64));
        let holes_for = |id: usize, clip: Option<[f64; 4]>| -> Vec<crate::web::Hole> {
            let floats = if leaving.contains(&id) { &left_floats } else { &floats };
            let from = floats.iter().position(|(f, _)| *f == id).map_or(0, |i| i + 1);
            let outside = clip.map(outside_of).unwrap_or_default();
            floats[from..].iter().map(|(_, h)| *h).chain(pip_hole).chain(outside).collect()
        };
        let isolated = self.cfg.isolated_browser;
        // Also pages of closing panes (`Dying::web`), while animating out. Pages drawn without a
        // layout slot (turning into a pill, folding) are also shown.
        let live = self.webs.iter_mut().map(|(id, w)| (*id, false, w));
        let ghosts = self.dying.iter_mut().filter_map(|d| Some((d.id, true, d.web.as_mut()?)));
        for (id, ghost, w) in live.chain(ghosts) {
            let id = &id;
            let drawn = std::mem::take(&mut w.drawn);
            let going = leaving.contains(id) && w.view.as_ref().is_some_and(|v| v.shown());
            if covered || !(visible.contains(id) || going || drawn) {
                // Only those belonging to this window (a tab may have moved to another). If driven
                // by an agent, keep rendering off-screen (`WebView::park`).
                if let Some(v) = w.view.as_ref().filter(|v| v.in_host(&host)) {
                    match v.driven().is_some() && !ghost {
                        true => v.park(&host),
                        false => v.hide(),
                    }
                }
                continue;
            }
            if w.view.is_none() && !w.failed && !ghost {
                w.view = WebView::new(*id, bg, isolated);
                match &w.view {
                    Some(v) => v.load(&w.url),
                    None => {
                        w.failed = true;
                        failed = true;
                    },
                }
            }
            let Some(v) = &w.view else { continue };
            let b = w.body;
            if v.error().is_some() || b.w < 1.0 || b.h < 1.0 {
                v.hide();
            } else {
                v.place(&host, snap(b, scale));
                // While resizing, lay out at the final size immediately (`WebView::fix_layout`).
                let resized = |e: &Rect| (e.w - b.w).abs() >= 1.0 || (e.h - b.h).abs() >= 1.0;
                let target =
                    w.clip.and(w.layout_body).filter(resized).map(|e| [e.w, e.h].map(|v| (v as f64).round() / scale));
                v.fix_layout(target);
                // During a transition, the page is clipped to the visible part of the pane
                // (`motion::jobs`) and fades with it.
                let clip = w.clip.map(|c| pt([c.x, c.y, c.w, c.h]));
                v.set_holes(&holes_for(*id, clip));
                v.set_alpha(w.alpha);
            }
            if Some(*id) == focus && !w.editing() && !going {
                v.focus();
            } else {
                v.unfocus();
            }
        }
        // `agent-browser` PiP: placed above panes and any other `WebPane`.
        // What peeks around its viewer image matches the terminal background underneath.
        let pip_bg = {
            let [r, g, b, _] = self.theme.bg.0;
            [r, g, b, 1.0]
        };
        for (id, pip) in self.web_pips.iter_mut() {
            if Some(*id) != active_pip {
                if let Some(v) = pip.view.as_ref().filter(|v| v.in_host(&host)) {
                    v.hide();
                }
                continue;
            }
            if pip.view.is_none() && !pip.failed {
                // Midterm's own viewer, with no logins of its own; isolated, it would keep the
                // panes' data alive after the last of them closes.
                pip.view = WebView::new(*id, pip_bg, false);
                match &pip.view {
                    Some(_) => pip.load(),
                    None => {
                        pip.failed = true;
                        failed = true;
                    },
                }
            }
            let Some(v) = &pip.view else { continue };
            let b = pip.body;
            if v.error().is_some() || b.w < 1.0 || b.h < 1.0 {
                v.hide();
            } else {
                v.place(&host, snap(b, scale));
            }
            if pip.focused {
                v.focus();
            } else {
                v.unfocus();
            }
        }
        if failed {
            self.toast(i18n::t(S::WebNoWebKit));
        }
    }

    /// An agent is using browser `id` (MCP tools): creates its page if it doesn't exist yet and,
    /// for `DRIVE_FOR`, WebKit treats it as visible even when hidden (another tab, folded,
    /// covered by the diff panel, window behind another app…), so it paints, animates, plays
    /// video, and captures screenshots. If not visible, parks it off-screen. Meanwhile disables
    /// App Nap: with midterm behind another app, `requestAnimationFrame` would drop to ~4 fps.
    pub(super) fn web_drive(&mut self, id: usize) {
        if !self.web_create(id) {
            return;
        }
        let host = self.gfx.as_ref().and_then(|g| host_view(&g.window));
        let Some(v) = self.webs.get(&id).and_then(|w| w.view.as_ref()) else { return };
        // Its bar shows that an agent is using it (`webpane::Info::agent`).
        if v.driven().is_none() {
            self.redraw_pane(id);
        }
        v.drive(Instant::now() + DRIVE_FOR);
        if self.web_auto.awake.is_none() {
            self.web_auto.awake = web::Awake::new("An agent is using the browser");
        }
        if !v.shown() && !v.parked() {
            if let Some(host) = &host {
                v.park(host);
            }
        }
    }

    /// Releases pages that no agent has used for `DRIVE_FOR` (while hidden, they pause again,
    /// like a background tab). Returns when to check next.
    pub(super) fn web_drive_wake(&mut self) -> Option<Instant> {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        for (id, v) in self.webs.iter().filter_map(|(id, w)| Some((id, w.view.as_ref()?))) {
            match v.driven() {
                Some(t) if t <= now => {
                    v.release();
                    self.redraw_pane(*id);
                },
                Some(t) => next = Some(next.map_or(t, |n| n.min(t))),
                None => {},
            }
        }
        if next.is_none() {
            self.web_auto.awake = None;
        }
        next
    }

    /// Leftmost x-coordinate of the leftmost visible page (so notices and toasts can be placed
    /// next to it: underneath it they would be hidden). `None` if there are none or if it starts
    /// too far left to leave room.
    pub(super) fn web_free_right(&self) -> Option<f32> {
        let w = self.gfx.as_ref()?.window.inner_size().width as f32;
        let left = self
            .layout
            .panes
            .iter()
            .filter(|(id, _)| !self.layout.folded.contains(id))
            .filter(|(id, _)| self.webs.get(id).and_then(|p| p.view.as_ref()).is_some_and(|v| v.shown()))
            .map(|(_, r)| r.x)
            .fold(f32::INFINITY, f32::min);
        (left.is_finite() && left > w * 0.3).then_some(left)
    }

    // ───────────────────────── Page events ─────────────────────────

    pub(super) fn web_event(&mut self, pane: usize, ev: web::Event) {
        if self.web_pips.contains_key(&pane) {
            match ev {
                web::Event::Changed => {
                    if let Some(v) = self.web_pips.get(&pane).and_then(|p| p.view.as_ref()) {
                        v.ack();
                    }
                    self.redraw();
                },
                web::Event::Focused => {
                    for (id, p) in self.web_pips.iter_mut() {
                        p.focused = *id == pane;
                    }
                    self.redraw();
                },
                web::Event::Popup(url) => {
                    if is_local(&url) {
                        if let Some(p) = self.web_pips.get_mut(&pane) {
                            p.url = url.clone();
                            if let Some(v) = &p.view {
                                v.load(&url);
                            }
                        }
                        self.redraw();
                    } else if crate::urls::safe_to_open(&url) {
                        // Web only: `window.open('smb://…')` or `file:` would open other apps.
                        platform::open(&url);
                    }
                },
                web::Event::PickCancelled | web::Event::Picked(_) => {},
            }
            return;
        }
        match ev {
            web::Event::Changed => {
                if let Some(v) = self.webs.get(&pane).and_then(|w| w.view.as_ref()) {
                    v.ack();
                }
                self.redraw_pane(pane);
            },
            // A click inside the page: its pane becomes the focused one.
            web::Event::Focused => {
                if !self.switch_to_pane(pane) {
                    return;
                }
                if self.focused_id() == Some(pane) && !self.diff_focused() {
                    return;
                }
                if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
                    d.focused = false;
                }
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.stop_editing();
                }
                self.focus_pane(pane);
                self.redraw();
            },
            // `target="_blank"`: local URLs open in the same browser; external ones in yours.
            web::Event::Popup(url) => {
                if is_local(&url) {
                    self.switch_to_pane(pane);
                    self.web_navigate(pane, &url);
                } else if crate::urls::safe_to_open(&url) {
                    // Web only: the page controls the scheme (`smb:`, `vscode:`, `file:`…).
                    platform::open(&url);
                }
            },
            web::Event::PickCancelled => {
                if let Some(w) = self.webs.get_mut(&pane) {
                    w.picking = false;
                }
                self.redraw_pane(pane);
            },
            web::Event::Picked(payload) => {
                // Only if requested by the user (⌘-click on "Point & ask"): any page and its
                // frames can reach the message handler, and this ends up typed into the agent with Enter.
                let asked = self.webs.get_mut(&pane).is_some_and(|w| std::mem::take(&mut w.picking));
                self.redraw_pane(pane);
                if !asked {
                    return;
                }
                let proxy = self.proxy.clone();
                if let Some(v) = self.webs.get(&pane).and_then(|w| w.view.as_ref()) {
                    v.snapshot(move |res| {
                        std::thread::spawn(move || {
                            let shot = res.ok().and_then(|png| save_cropped_pick(&png, &payload));
                            let prompt = web::format_pick_prompt(&payload, shot.as_deref());
                            let _ = proxy.send_event(UserEvent::WebPickReady { pane, prompt });
                        });
                    });
                } else {
                    let prompt = web::format_pick_prompt(&payload, None);
                    self.web_pick_ready(pane, prompt);
                }
            },
        }
    }

    pub(super) fn web_pick_ready(&mut self, web_pane: usize, prompt: String) {
        self.switch_to_pane(web_pane);
        if let Some(target) = self.agent_in_active_tab() {
            // While waiting for a reply (a permission prompt), the trailing Enter would submit it
            // for you: queue the message and send it once the turn finishes.
            if self.pane_waiting(target) {
                let queued = self.queue.push(target, prompt);
                self.toast(i18n::t(if queued { S::WebPickQueued } else { S::QueueFull }));
                self.redraw();
                return;
            }
            match self.prompt_agent(target, &prompt) {
                Ok(()) => {
                    self.focus_pane(target);
                    self.toast(i18n::t(S::WebPickSent));
                    self.redraw();
                    return;
                },
                Err(S::DiffNoAgent) => {},
                Err(why) => return self.toast(i18n::t(why)),
            }
        }
        self.toast(i18n::t(S::WebPickNoAgent));
    }

    fn toggle_web_pick(&mut self, id: usize) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        w.picking = !w.picking;
        let picking = w.picking;
        if let Some(v) = &w.view {
            if picking {
                v.focus();
                v.start_picker();
            } else {
                v.stop_picker();
            }
        }
        if picking {
            self.toast(i18n::t(S::WebPickActive));
        }
        self.redraw_pane(id);
    }

    fn web_intent(&mut self, id: usize, i: WebIntent) {
        let Some(w) = self.webs.get_mut(&id) else { return };
        let url = w.url.clone();
        let view = w.view.as_ref();
        match i {
            WebIntent::None => return,
            WebIntent::Redraw => {},
            WebIntent::Close => {
                self.close_pane_by_hand(id);
                return;
            },
            WebIntent::Back => view.into_iter().for_each(|v| v.back()),
            WebIntent::Forward => view.into_iter().for_each(|v| v.forward()),
            WebIntent::Reload => view.into_iter().for_each(|v| v.reload(&url)),
            WebIntent::Stop => view.into_iter().for_each(|v| v.stop()),
            WebIntent::Navigate(u) => {
                self.web_navigate(id, &u);
                return;
            },
            WebIntent::External(u) => {
                if crate::urls::safe_to_open(&u) {
                    platform::open(&u);
                }
            },
            WebIntent::Pick => {
                self.toggle_web_pick(id);
                return;
            },
            WebIntent::Page => {},
        }
        self.redraw();
    }

    // ───────────────────────── Keyboard ─────────────────────────

    /// ⌘ shortcuts for the focused browser: ⌘R reloads, ⌘L focuses the address bar, ⌘. stops,
    /// ⌘+ ⌘- ⌘0 control page zoom, and ⌥⌘I opens the inspector. While editing the address bar,
    /// also ⌘A, ⌘C, ⌘X, and ⌘V. Returns true if consumed.
    pub(super) fn web_cmd_key(&mut self, ev: &KeyEvent) -> bool {
        if let Some(pip_id) = self.active_pip_id().filter(|id| self.web_pips.get(id).is_some_and(|p| p.focused)) {
            let (alt, ctrl) = (self.mods.alt_key(), self.mods.control_key());
            let key = match ev.key_without_modifiers().as_ref() {
                Key::Character(s) => s.to_lowercase(),
                _ => return false,
            };
            if !alt && !ctrl {
                match key.as_str() {
                    "r" => {
                        if let Some(p) = self.web_pips.get(&pip_id) {
                            p.load();
                        }
                        self.redraw();
                        return true;
                    },
                    "w" => {
                        self.web_pip_dismiss(pip_id);
                        return true;
                    },
                    "=" | "+" | "-" | "0" => {
                        if let Some(v) = self.web_pips.get(&pip_id).and_then(|p| p.view.as_ref()) {
                            let z = match key.as_str() {
                                "0" => 1.0,
                                "-" => v.zoom() - ZOOM_STEP,
                                _ => v.zoom() + ZOOM_STEP,
                            };
                            let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
                            v.set_zoom(z);
                            self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
                            self.redraw();
                            return true;
                        }
                    },
                    _ => {},
                }
            }
        }
        let Some(id) = self.web_focused() else { return false };
        let (shift, alt, ctrl) = (self.mods.shift_key(), self.mods.alt_key(), self.mods.control_key());
        let key = match ev.key_without_modifiers().as_ref() {
            Key::Character(s) => s.to_lowercase(),
            _ => return false,
        };
        let logical = match ev.logical_key.as_ref() {
            Key::Character(s) => s.to_string(),
            _ => String::new(),
        };
        let editing = self.webs.get(&id).is_some_and(|w| w.editing());
        if editing && !alt && !ctrl {
            let w = self.webs.get_mut(&id).unwrap();
            match key.as_str() {
                "a" => {
                    w.select_all();
                    self.redraw();
                    return true;
                },
                "c" | "x" => {
                    if let Some(t) = w.copy(key == "x") {
                        self.clipboard.set(&t);
                    }
                    self.redraw();
                    return true;
                },
                "v" => {
                    let text = self.clipboard.get();
                    if let Some(w) = self.webs.get_mut(&id) {
                        w.insert(text.trim());
                    }
                    self.redraw();
                    return true;
                },
                _ => {},
            }
        }
        let w = self.webs.get_mut(&id).unwrap();
        let view = w.view.as_ref();
        match key.as_str() {
            "r" if !alt && !ctrl => {
                let url = w.url.clone();
                if let Some(v) = view {
                    v.reload(&url);
                }
            },
            "l" if !shift && !alt && !ctrl => {
                w.edit_address();
                if let Some(v) = &w.view {
                    v.unfocus();
                }
            },
            "." if !alt && !ctrl => view.into_iter().for_each(|v| v.stop()),
            "i" if alt && !ctrl => {
                if !view.is_some_and(|v| v.inspect()) {
                    self.toast(i18n::t(S::WebNoInspector));
                }
            },
            "x" if shift && !alt && !ctrl => {
                self.toggle_web_pick(id);
                return true;
            },
            "=" | "+" | "-" | "0" if !alt && !ctrl => {
                let Some(v) = view else { return true };
                let z = match key.as_str() {
                    "0" => 1.0,
                    "-" => v.zoom() - ZOOM_STEP,
                    _ => v.zoom() + ZOOM_STEP,
                };
                let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
                v.set_zoom(z);
                self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
            },
            _ if logical == "+" && !alt && !ctrl => {
                if let Some(v) = view {
                    let z = ((v.zoom() + ZOOM_STEP).min(ZOOM_RANGE.1) * 10.0).round() / 10.0;
                    v.set_zoom(z);
                    self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
                }
            },
            _ => return false,
        }
        self.redraw();
        true
    }

    /// Zoom of the focused browser (`delta`: 1 zooms in, -1 zooms out, 0 resets). False if none.
    pub(super) fn web_zoom(&mut self, delta: i8) -> bool {
        let Some(id) = self.web_focused() else { return false };
        let Some(v) = self.webs.get(&id).and_then(|w| w.view.as_ref()) else { return true };
        let z = match delta {
            0 => 1.0,
            d if d < 0 => v.zoom() - ZOOM_STEP,
            _ => v.zoom() + ZOOM_STEP,
        };
        let z = (z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1) * 10.0).round() / 10.0;
        v.set_zoom(z);
        self.toast(i18n::tf(S::WebZoom, &[&((z * 100.0).round() as i32)]));
        self.redraw();
        true
    }

    /// Editing actions (`"a"`, `"c"`, `"x"`, `"v"`) when the address bar is being edited.
    pub(super) fn web_address_edit(&mut self, cmd: &str) -> bool {
        let Some(id) = self.web_focused() else { return false };
        if !self.webs.get(&id).is_some_and(|w| w.editing()) {
            return false;
        }
        let w = self.webs.get_mut(&id).unwrap();
        match cmd {
            "a" => {
                w.select_all();
            },
            "c" | "x" => {
                if let Some(t) = w.copy(cmd == "x") {
                    self.clipboard.set(&t);
                }
            },
            "v" => {
                let text = self.clipboard.get();
                if let Some(w) = self.webs.get_mut(&id) {
                    w.insert(text.trim());
                }
            },
            _ => return false,
        }
        self.redraw();
        true
    }

    /// Non-⌘ keys with a browser focused (arrive here when the page does not have focus:
    /// editing the address bar or showing an error). Returns true: belongs to it, even if ignored.
    pub(super) fn web_key(&mut self, ev: &KeyEvent) -> bool {
        if matches!(ev.logical_key, Key::Named(winit::keyboard::NamedKey::Escape)) {
            if let Some(pip_id) = self.active_pip_id() {
                if self.web_pips.get(&pip_id).is_some_and(|p| p.expanded) {
                    self.web_pip_toggle_expand(pip_id);
                    return true;
                }
            }
        }
        let Some(id) = self.web_focused() else { return false };
        let mods = self.mods;
        let i = self.webs.get_mut(&id).map_or(WebIntent::None, |w| w.key(ev, mods));
        self.web_intent(id, i);
        true
    }

    /// Typed text (IME) for the address bar. Returns true if consumed.
    pub(super) fn web_text(&mut self, text: &str) -> bool {
        let Some(id) = self.web_focused() else { return false };
        if self.webs.get_mut(&id).is_some_and(|w| w.insert(text)) {
            self.redraw();
        }
        true
    }

    // ───────────────────────── Mouse ─────────────────────────

    fn web_at(&self, x: f32, y: f32) -> Option<usize> {
        self.pane_at(x, y).map(|(id, _)| id).filter(|id| self.webs.contains_key(id))
    }

    /// Mouse over a browser (its bar; the page receives mouse events directly). Returns true if
    /// handled: over the page we don't touch the cursor, since WebKit sets it.
    pub(super) fn web_mouse_move(&mut self, x: f32, y: f32) -> bool {
        let over = self.web_at(x, y);
        if over != self.web_hover {
            if let Some(old) = self.web_hover.and_then(|o| self.webs.get_mut(&o)) {
                if old.leave() {
                    self.redraw();
                }
            }
            self.web_hover = over;
        }
        let Some(id) = over else { return false };
        let Some(w) = self.webs.get_mut(&id) else { return false };
        let on_page = w.view.as_ref().is_some_and(|v| v.shown()) && w.body.contains(x, y);
        let (changed, icon) = w.mouse_move(x, y);
        if changed {
            self.redraw();
        }
        if !on_page {
            self.set_cursor_icon(icon);
        }
        if self.hovered_block.take().is_some() | self.hovered_link.take().is_some() {
            self.redraw();
        }
        true
    }

    /// Mouse button over a browser bar. Returns true if handled.
    pub(super) fn web_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        let (x, y) = self.mouse.pos;
        let Some(id) = self.web_at(x, y) else { return false };
        if state != ElementState::Pressed || button != MouseButton::Left {
            return true;
        }
        if let Some(d) = self.active_reader_mut().filter(|d| d.focused) {
            d.focused = false;
        }
        if self.focused_id() != Some(id) {
            self.focus_pane(id);
        }
        let Some(w) = self.webs.get_mut(&id) else { return true };
        let info = w.info();
        let i = w.press(x, y, &info);
        self.web_intent(id, i);
        self.redraw();
        true
    }

    /// Scroll wheel over a browser bar: does nothing (does not reach the terminal either).
    pub(super) fn web_scroll(&self) -> bool {
        let (x, y) = self.mouse.pos;
        self.web_at(x, y).is_some()
    }

    // ───────────────────────── agent-browser PiP ─────────────────────────

    fn web_pip_dismiss(&mut self, id: usize) {
        if let Some(pip) = self.web_pips.remove(&id) {
            self.web_auto.pip_dismissed.insert((pip.owner, pip.port));
            self.redraw();
        }
    }

    /// Expands or collapses the PiP. When collapsing, if `agent-browser` is no longer in use
    /// (no active sessions or server stopped), closes it automatically.
    fn web_pip_toggle_expand(&mut self, id: usize) {
        let should_close = {
            let Some(pip) = self.web_pips.get_mut(&id) else { return };
            pip.toggle_expand();
            !pip.expanded && (pip.server_gone || pip.idle_since.is_some_and(|t| t.elapsed() >= PIP_IDLE_CLOSE))
        };
        if should_close {
            self.web_pips.remove(&id);
        }
        self.redraw();
    }

    fn web_pip_intent(&mut self, id: usize, intent: PipIntent) {
        let Some(pip) = self.web_pips.get_mut(&id) else { return };
        match intent {
            PipIntent::None => return,
            PipIntent::Redraw => {},
            PipIntent::Close => {
                self.web_pip_dismiss(id);
                return;
            },
            PipIntent::Reload => pip.load(),
            PipIntent::ToggleExpand => {
                self.web_pip_toggle_expand(id);
                return;
            },
            PipIntent::External(u) => {
                if crate::urls::safe_to_open(&u) {
                    platform::open(&u);
                }
            },
            PipIntent::FocusPage => {
                pip.focused = true;
            },
        }
        self.redraw();
    }

    pub(super) fn web_pip_interacting(&self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        self.web_pips.get(&id).is_some_and(|p| p.interacting())
    }

    pub(super) fn web_pip_contains(&self, x: f32, y: f32) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        self.web_pips.get(&id).is_some_and(|p| p.contains_hit(x, y, scale))
    }

    pub(super) fn web_pip_release(&mut self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        let released = self.web_pips.get_mut(&id).is_some_and(|p| p.release());
        if released {
            self.redraw();
        }
        released
    }

    pub(super) fn web_pip_leave(&mut self) -> bool {
        let Some(id) = self.active_pip_id() else { return false };
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        if pip.interacting() {
            return false;
        }
        pip.leave()
    }

    pub(super) fn web_pip_mouse_move(&mut self, x: f32, y: f32) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let Some(area) = self.pip_area() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        let inside = pip.contains_hit(x, y, scale);
        if !inside {
            if pip.leave() {
                self.redraw();
            }
            return false;
        }
        let (changed, icon) = pip.mouse_move(x, y, area, scale);
        let on_page = !pip.interacting()
            && !pip.on_resize_edge()
            && pip.view.as_ref().is_some_and(|v| v.shown())
            && pip.body.contains(x, y);
        if changed {
            self.redraw();
        }
        if !on_page {
            self.set_cursor_icon(icon);
        }
        if self.hovered_block.take().is_some()
            | self.hovered_link.take().is_some()
            | self.hovered_divider.take().is_some()
        {
            self.redraw();
        }
        true
    }

    pub(super) fn web_pip_mouse_button(&mut self, state: ElementState, button: MouseButton) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let (x, y) = self.mouse.pos;
        if state == ElementState::Released {
            let released = self.web_pips.get_mut(&id).is_some_and(|p| p.release());
            if released {
                self.redraw();
                return true;
            }
            return false;
        }
        let Some(area) = self.pip_area() else { return false };
        let scale = self.gfx.as_ref().map(|g| g.scale).unwrap_or(1.0);
        let Some(pip) = self.web_pips.get_mut(&id) else { return false };
        let inside = pip.contains_hit(x, y, scale);
        if !inside {
            return false;
        }
        if button != MouseButton::Left {
            return true;
        }
        let info = pip.info();
        let intent = pip.press(x, y, area, scale, &info);
        self.web_pip_intent(id, intent);
        true
    }

    /// The button on the visible PiP under the mouse (highlights like card buttons).
    pub(super) fn web_pip_hover(&self) -> Option<crate::webpip::Hit> {
        let id = self.active_pip_id()?;
        self.web_pips.get(&id)?.hovered()
    }

    pub(super) fn web_pip_scroll(&self) -> bool {
        if self.palette.is_some() || self.prefs.is_some() || self.remote.card.is_some() || self.diff_covers() {
            return false;
        }
        let Some(id) = self.active_pip_id() else { return false };
        let (x, y) = self.mouse.pos;
        self.web_pips.get(&id).is_some_and(|p| p.expanded || p.rect.contains(x, y))
    }

    fn web_open_pip(&mut self, owner: usize, pid: u32, port: u16, url: String) {
        self.ensure_web_notify();
        if let Some(pip) = self.web_pips.values_mut().find(|p| p.owner == owner && p.port == port) {
            pip.pid = pid;
            pip.idle_since = None;
            pip.server_gone = false;
            if pip.url != url {
                pip.url = url.clone();
                pip.load();
            }
            self.redraw();
            return;
        }
        let id = self.next_id;
        self.next_id += 1;
        self.web_pips.insert(id, WebPip::new(owner, pid, port, url));
        self.redraw();
    }

    // ───────────────────────── Auto-open `agent-browser` viewer ─────────────────────────
    // Regular web servers do not auto-open: their URLs are clicked in output (see `urls`).

    /// When to next inspect ports of terminals with something running (across all windows), in
    /// case one is `agent-browser`. If none are busy, nothing is checked.
    pub(super) fn web_auto_wake(&mut self) -> Option<Instant> {
        // If the terminal owning a PiP no longer exists, close it.
        let before = self.web_pips.len();
        self.web_pips.retain(|_, pip| self.panes.contains_key(&pip.owner));
        if self.web_pips.len() != before {
            self.redraw();
        }
        if self.web_auto.in_flight {
            return None;
        }
        // With no busy terminals there is no timer: whatever starts a server writes to its
        // terminal, and any event passes through here again. With a PiP open, keep checking so we
        // close it as soon as `agent-browser` stops being used.
        let now = Instant::now();
        if let Some(last) = self.web_auto.last {
            if now < last + AUTO_EVERY {
                return (self.web_auto.busy || !self.web_pips.is_empty()).then_some(last + AUTO_EVERY);
            }
        }
        self.web_auto.last = Some(now);
        let mut roots = Vec::new();
        for win in self.windows() {
            for tab in win.tabs {
                tab.root.visit_panes(&mut |id| {
                    if let Some(p) = self.panes.get(&id) {
                        if p.has_foreground_process() {
                            roots.push(p.pid());
                        }
                    }
                });
            }
        }
        // Include shells that have an open PiP even if there is no foreground process anymore, and
        // the server itself: `agent-browser` detaches it under launchd as soon as the command that
        // started it finishes, so it is no longer found under the shell.
        for pip in self.web_pips.values() {
            let shell = self.panes.get(&pip.owner).map(|p| p.pid());
            for pid in shell.into_iter().chain([pip.pid]) {
                if !roots.contains(&pid) {
                    roots.push(pid);
                }
            }
        }
        self.web_auto.busy = !roots.is_empty();
        if roots.is_empty() {
            return None;
        }
        if self.web_auto.watcher.is_none() {
            let proxy = self.proxy.clone();
            self.web_auto.watcher = Watcher::spawn(move |list| {
                let _ = proxy.send_event(UserEvent::WebPorts(list));
            });
        }
        let Some(w) = &self.web_auto.watcher else { return None };
        w.scan_under(roots);
        self.web_auto.in_flight = true;
        None
    }

    pub(super) fn web_ports_loaded(&mut self, list: Vec<Port>) {
        self.web_auto.in_flight = false;
        self.web_auto.last = Some(Instant::now());
        let shells = self.pane_shells();
        let mut agent_live: HashSet<(usize, u16)> = HashSet::new();
        let mut pips_changed = false;

        for port in list.iter().filter(|p| !p.system && wanted(p)) {
            let owner = port.ancestors.iter().find_map(|pid| shells.iter().find(|(s, _)| s == pid).map(|(_, id)| *id));
            // The server of an already-open PiP, even if no longer under its shell.
            let owner = owner.or_else(|| self.web_pips.values().find(|p| p.pid == port.pid).map(|p| p.owner));
            let Some(owner) = owner else {
                continue;
            };
            if port.is_agent_browser() {
                agent_live.insert((owner, port.port));
                match port.active_sessions {
                    Some(false) => {
                        // No active sessions: allow it to reopen when another starts, and close
                        // the open PiP after the idle grace period (only if not expanded; if
                        // expanded, it will close when collapsed).
                        self.web_auto.pip_dismissed.remove(&(owner, port.port));
                        if let Some(pip) = self.web_pips.values_mut().find(|p| p.owner == owner && p.port == port.port)
                        {
                            pip.server_gone = false;
                            let since = *pip.idle_since.get_or_insert_with(Instant::now);
                            if !pip.expanded && !pip.interacting() && since.elapsed() >= PIP_IDLE_CLOSE {
                                let port_num = pip.port;
                                self.web_pips.retain(|_, p| !(p.owner == owner && p.port == port_num));
                                pips_changed = true;
                            }
                        }
                    },
                    _ => {
                        // Active sessions (or server without `/api/sessions`): open or keep PiP.
                        if !self.web_auto.pip_dismissed.contains(&(owner, port.port)) {
                            self.web_open_pip(owner, port.pid, port.port, port.url());
                        }
                    },
                }
            }
        }

        // If a PiP's server stopped listening: close immediately if in PiP mode; if expanded,
        // keep it open and close it as soon as it is collapsed.
        let before = self.web_pips.len();
        self.web_pips.retain(|_, pip| {
            if agent_live.contains(&(pip.owner, pip.port)) {
                true
            } else if pip.expanded {
                pip.server_gone = true;
                true
            } else {
                false
            }
        });
        self.web_auto.pip_dismissed.retain(|k| agent_live.contains(k));
        if self.web_pips.len() != before {
            pips_changed = true;
        }
        if pips_changed {
            self.redraw();
        }
    }
}

/// What lies outside `clip` (x, y, width, height in points), as unrounded holes: four bands
/// extending far away, so they mask any part of the page outside it.
/// Box (in pixels) converted to points at integer pixels: at half-pixels, WebKit leaves the last
/// column with its background color (a hairline next to the padding while moving). Width and height
/// are rounded separately from position so moving it does not change its size (avoiding relayout).
fn snap(b: Rect, scale: f64) -> [f64; 4] {
    [b.x, b.y, b.w, b.h].map(|v| (v as f64).round() / scale)
}

fn outside_of([x, y, w, h]: [f64; 4]) -> Vec<crate::web::Hole> {
    const FAR: f64 = 1.0e5;
    vec![
        ([x - FAR, y - FAR, 2.0 * FAR, FAR], 0.0),
        ([x - FAR, y + h, 2.0 * FAR, FAR], 0.0),
        ([x - FAR, y, FAR, h], 0.0),
        ([x + w, y, FAR, h], 0.0),
    ]
}

/// Saves the `WKWebView` PNG screenshot and crops it to the selected rectangle (+ padding)
/// using macOS's native `sips`. Returns the path to the temporary PNG.
fn save_cropped_pick(png: &[u8], p: &web::PickPayload) -> Option<PathBuf> {
    use std::io::Write;
    let dir = {
        #[cfg(unix)]
        {
            ffi::proc::user_temp_dir().unwrap_or_else(std::env::temp_dir)
        }
        #[cfg(not(unix))]
        {
            std::env::temp_dir()
        }
    };
    let mut tmp =
        tempfile::Builder::new().prefix("midterm-pick-").suffix(".png").rand_bytes(8).tempfile_in(&dir).ok()?;
    tmp.write_all(png).ok()?;
    tmp.flush().ok()?;
    let (_, path) = tmp.keep().ok()?;
    let pad = 16.0;
    let x = (p.x - pad).max(0.0).round() as u32;
    let y = (p.y - pad).max(0.0).round() as u32;
    let max_w = (p.viewport_w - x as f64).max(1.0);
    let max_h = (p.viewport_h - y as f64).max(1.0);
    let w = (p.w + 2.0 * pad).clamp(1.0, max_w).round() as u32;
    let h = (p.h + 2.0 * pad).clamp(1.0, max_h).round() as u32;
    if cfg!(target_os = "macos") && w >= 4 && h >= 4 {
        let _ = std::process::Command::new("/usr/bin/sips")
            .args([
                "--cropOffset",
                &y.to_string(),
                &x.to_string(),
                "--cropToHeightWidth",
                &h.to_string(),
                &w.to_string(),
            ])
            .arg(&path)
            .output();
    }
    Some(path)
}

#[cfg(feature = "bench")]
impl App {
    /// Bench: sends a key (`t`, `c`, `l`, `escape`…, with `cmd`, `shift`, `alt`, or `ctrl`
    /// separated by `+`) as an `NSEvent` to the current window, following the real path without
    /// leaving the process.
    pub(super) fn bench_webkey(&mut self, key: &str, mods: &str) {
        if let Some(g) = self.gfx.as_ref() {
            super::native::send_key(&g.window, key, mods);
        }
    }

    /// Bench: sends a click as an `NSEvent` at a point in the current window (received by the
    /// page if there is one there, with its user gesture).
    pub(super) fn bench_webclick(&mut self, x: f64, y: f64) {
        if let Some(g) = self.gfx.as_ref() {
            super::native::send_click(&g.window, x, y);
        }
    }

    /// Bench: lets pages paint even when the window is occluded.
    pub(super) fn bench_webvisible(&self) {
        for v in self.webs.values().filter_map(|w| w.view.as_ref()) {
            v.ignore_occlusion();
        }
    }

    /// Bench: prints browser state to stderr.
    pub(super) fn bench_webstate(&self) {
        let focused = self.focused_id();
        if let Some(visible) = self.gfx.as_ref().and_then(|g| super::native::window_visible(&g.window)) {
            elog!("webstate window_visible={visible}");
        }
        for (id, w) in &self.webs {
            let v = w.view.as_ref();
            elog!(
                "webstate pane={id} focused={} page_focus={} editing={} shown={} parked={} driven={} url={:?} tabs={} color={:?}",
                focused == Some(*id),
                v.is_some_and(|v| v.focused()),
                w.editing(),
                v.is_some_and(|v| v.shown()),
                v.is_some_and(|v| v.parked()),
                v.is_some_and(|v| v.driven().is_some()),
                v.and_then(|v| v.url()),
                self.tabs.len(),
                v.and_then(|v| v.page_color()),
            );
        }
        for (id, p) in &self.web_pips {
            elog!(
                "webstate pip={id} owner={} pid={} port={} expanded={} shown={} url={:?}",
                p.owner,
                p.pid,
                p.port,
                p.expanded,
                p.view.as_ref().is_some_and(|v| v.shown()),
                p.url,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert!(
            is_local("http://localhost:3000/x")
                && is_local("http://127.0.0.1:8000")
                && is_local("http://app.localhost")
                && is_local("http://[::1]/")
                && is_local("http://[::1]:3000/")
        );
        assert!(
            !is_local("https://midu.dev")
                && !is_local("about:blank")
                && !is_local("file://localhost/etc/passwd")
                && !is_local("smb://localhost/share")
                && !is_local("https://localhost:80@evil.example/")
                && !is_local("javascript://localhost/%0aalert(1)")
        );
    }
}
