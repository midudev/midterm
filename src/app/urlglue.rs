//! Web URLs in terminal output (see `urls`): hover and clicks.

use super::*;
use crate::urls::{self, Button, Hover};

impl App {
    /// The URL (or one of its buttons) under `(x, y)` in terminal `pid`. `prev`: the one
    /// previously under the mouse, whose buttons remain visible even without a fixed slot.
    pub(super) fn url_hit(&self, pid: usize, rect: Rect, x: f32, y: f32, prev: Option<&Hover>) -> Option<Hover> {
        let g = self.gfx.as_ref()?;
        let p = self.panes.get(&pid)?;
        let pad = self.cfg.grid_pad(g.scale);
        let s = p.shared.lock();
        let origin = draw::grid_origin(&s.term, rect, pad, g.fonts.cell_h);
        let prev = prev.filter(|h| h.pane == pid).map(|h| &h.url);
        let (url, button) = urls::hit(&s, origin, (g.fonts.cell_w, g.fonts.cell_h), g.scale, (x, y), prev)?;
        Some(Hover { pane: pid, url, button })
    }

    pub(super) fn open_url(&mut self, uri: &str, b: Button) {
        self.url_hover = None;
        let uri = urls::target(uri);
        match b {
            Button::Inside => self.web_open(&uri),
            Button::Outside => platform::open(&uri),
        }
        self.redraw();
    }
}
