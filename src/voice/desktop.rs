//! Linux y Windows: no hay un reconocimiento de voz del sistema al que pedírselo, así que no se dicta. El
//! botón del micrófono no sale (`AVAILABLE`); si se pide igual (un atajo), se dice que no hay.

use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use winit::event_loop::EventLoopProxy;

use super::{Event, Phase, Problem, Update};
use crate::pane::UserEvent;

pub const AVAILABLE: bool = false;

/// Abre una URL (la de los ajustes del permiso que falta: en Linux no hay ninguna).
pub fn open_url(url: &str) {
    platform::open(url);
}

/// Nunca llega a existir: `start` siempre dice que no hay dictado.
pub struct Voice {
    pub pane: usize,
}

impl Voice {
    pub fn start(_pane: usize, _proxy: EventLoopProxy<UserEvent>, _context: Vec<String>) -> Result<Voice, Problem> {
        Err(Problem::Unavailable)
    }

    pub fn gen(&self) -> u64 {
        0
    }

    pub fn phase(&self) -> Phase {
        Phase::Finishing
    }

    pub fn level(&self) -> Arc<AtomicU32> {
        Arc::new(AtomicU32::new(0))
    }

    pub fn event(&mut self, _ev: Event) -> Update {
        Update::default()
    }

    pub fn stop(&mut self) -> Update {
        Update::default()
    }
}
