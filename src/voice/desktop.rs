//! Linux and Windows: there is no system speech recognizer to request, so dictation is disabled.
//! The microphone button is hidden (`AVAILABLE`); if triggered anyway (via shortcut), it reports
//! unavailable.

use std::sync::atomic::AtomicU32;
use std::sync::Arc;

use winit::event_loop::EventLoopProxy;

use super::{Event, Phase, Problem, Update};
use crate::pane::UserEvent;

pub const AVAILABLE: bool = false;

/// Opens a URL (system settings for a missing permission: none on Linux/Windows).
pub fn open_url(url: &str) {
    platform::open(url);
}

/// Never actually created: `start` always reports dictation as unavailable.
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
