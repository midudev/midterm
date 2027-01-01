//! Linux y Windows: aún no hay navegador integrado (WebKitGTK no se deja poner dentro de una ventana de
//! winit en Wayland). `WebView::new` no da ninguna vista y la App abre las páginas en el
//! navegador del sistema; las herramientas de navegador de los agentes dicen que no hay.
//!
//! El resto de la interfaz está para que la App sea la misma en todos los sistemas: sin vistas,
//! nunca se llama.

use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::time::Instant;

use super::{ConsoleLine, Event, Hole, NetLine, NetPending};

pub const AVAILABLE: bool = false;

/// Dónde se pondrían las páginas: no hay.
pub type Host = ();

pub fn host_view(_window: &winit::window::Window) -> Option<Host> {
    None
}

/// Sin App Nap que evitar.
pub struct Awake;

impl Awake {
    pub fn new(_reason: &str) -> Option<Awake> {
        None
    }
}

pub fn set_notify(_f: impl Fn(usize, Event) + 'static) {}

/// Una página: en Linux nunca se crea (`new` da `None`).
pub struct WebView {
    console: RefCell<VecDeque<ConsoleLine>>,
    network: RefCell<VecDeque<NetLine>>,
    inflight: RefCell<BTreeMap<u64, NetPending>>,
    refs: Rc<Cell<u64>>,
}

impl WebView {
    pub fn new(_pane: usize, _bg: [f32; 4]) -> Option<WebView> {
        None
    }

    pub fn fix_layout(&self, _size: Option<[f64; 2]>) -> bool {
        false
    }

    pub fn can_fix_layout(&self) -> bool {
        false
    }

    pub fn place(&self, _host: &Host, _frame: [f64; 4]) {}

    pub fn hide(&self) {}

    pub fn shown(&self) -> bool {
        false
    }

    pub fn park(&self, _host: &Host) {}

    pub fn parked(&self) -> bool {
        false
    }

    pub fn drive(&self, _until: Instant) {}

    pub fn driven(&self) -> Option<Instant> {
        None
    }

    pub fn release(&self) {}

    pub fn drawable(&self) -> bool {
        false
    }

    pub fn set_alpha(&self, _alpha: f32) {}

    pub fn set_holes(&self, _holes: &[Hole]) {}

    pub fn in_host(&self, _host: &Host) -> bool {
        false
    }

    pub fn focused(&self) -> bool {
        false
    }

    pub fn focus(&self) {}

    pub fn unfocus(&self) {}

    pub fn load(&self, _url: &str) {}

    pub fn load_html(&self, _html: &str, _base: &str) {}

    pub fn reload(&self, _url: &str) {}

    pub fn stop(&self) {}

    pub fn back(&self) {}

    pub fn forward(&self) {}

    pub fn title(&self) -> Option<String> {
        None
    }

    pub fn url(&self) -> Option<String> {
        None
    }

    pub fn loading(&self) -> bool {
        false
    }

    pub fn progress(&self) -> f64 {
        0.0
    }

    pub fn can_back(&self) -> bool {
        false
    }

    pub fn can_forward(&self) -> bool {
        false
    }

    pub fn page_color(&self) -> Option<[f32; 4]> {
        None
    }

    pub fn error(&self) -> Option<String> {
        None
    }

    pub fn ack(&self) {}

    pub fn zoom(&self) -> f64 {
        1.0
    }

    pub fn set_zoom(&self, _z: f64) {}

    pub fn inspect(&self) -> bool {
        false
    }

    pub fn clear_console(&self) {}

    pub fn console_lines(&self) -> Ref<'_, VecDeque<ConsoleLine>> {
        self.console.borrow()
    }

    pub fn network_lines(&self) -> Ref<'_, VecDeque<NetLine>> {
        self.network.borrow()
    }

    pub fn inflight(&self) -> usize {
        0
    }

    pub fn console_mark(&self) -> u64 {
        0
    }

    pub fn clear_network(&self) {}

    pub fn network_pending(&self) -> Ref<'_, BTreeMap<u64, NetPending>> {
        self.inflight.borrow()
    }

    pub fn network_mark(&self) -> u64 {
        0
    }

    pub fn refs(&self) -> Rc<Cell<u64>> {
        self.refs.clone()
    }

    pub fn snapshot(&self, done: impl FnOnce(Result<Vec<u8>, String>) + 'static) {
        done(Err(unavailable()));
    }

    pub fn snapshot_area(
        &self,
        _rect: Option<[f64; 4]>,
        _scale: f64,
        done: impl FnOnce(Result<Vec<u8>, String>) + 'static,
    ) {
        done(Err(unavailable()));
    }

    pub fn look(&self, bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        self.eval(bodies, done);
    }

    pub fn eval(&self, _bodies: Vec<String>, done: impl FnOnce(Result<String, String>) + 'static) {
        done(Err(unavailable()));
    }

    pub fn start_picker(&self) {}

    pub fn stop_picker(&self) {}

    #[cfg(feature = "bench")]
    pub fn ignore_occlusion(&self) {}
}

fn unavailable() -> String {
    "no integrated browser on Linux".to_string()
}
