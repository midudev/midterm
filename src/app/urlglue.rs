//! Direcciones web de la salida de los terminales (ver `urls`): el ratón encima y los clics.

use super::*;
use crate::urls::{self, Button, Hover};

impl App {
    /// La dirección (o uno de sus botones) bajo `(x, y)` en el terminal `pid`. `prev`: la que
    /// estaba bajo el ratón, cuyos botones se ven aunque no tenga sitio fijo.
    pub(super) fn url_hit(&self, pid: usize, rect: Rect, x: f32, y: f32, prev: Option<&Hover>) -> Option<Hover> {
        let g = self.gfx.as_ref()?;
        let p = self.panes.get(&pid)?;
        let pad = self.pane_pad(pid, g.scale);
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
            Button::Outside => clipboard::open(&uri),
        }
        self.redraw();
    }
}
