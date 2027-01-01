//! El dictado por voz de la pantalla de inicio dentro de la App (la sesión está en
//! `crate::voice`; el botón y el texto, en `crate::home`): empezar y parar con el micrófono,
//! llevar lo oído al mensaje y cortar cuando el usuario sigue a mano o se va a otro sitio.

use super::*;
use crate::voice::{self, Event, Phase, Problem, Voice};

impl App {
    /// El micrófono de la pantalla `id`: empieza a dictar o, si ya se dicta en ella, para (lo
    /// último que se oiga aún llega).
    pub(super) fn home_dictate(&mut self, id: usize) {
        if let Some(v) = self.voice.as_mut().filter(|v| v.pane == id) {
            let u = v.stop();
            self.voice_apply(u);
            return;
        }
        self.voice_cancel();
        let project = self.homes.get(&id).and_then(|h| h.cwd().file_name()).map(|n| n.to_string_lossy().into_owned());
        let started = Voice::start(id, self.proxy.clone(), voice::context_words(project.as_deref()));
        voice::vlog!("empezar: {:?}", started.as_ref().map(Voice::phase));
        match started {
            Ok(v) => {
                if let Some(h) = self.homes.get_mut(&id) {
                    h.voice_begin(v.level());
                    h.voice_phase(v.phase());
                }
                self.voice = Some(v);
            },
            Err(p) => self.voice_problem(&p),
        }
        self.redraw();
    }

    pub(super) fn voice_event(&mut self, gen: u64, ev: Event) {
        let Some((pane, phase)) = self.voice.as_ref().filter(|v| v.gen() == gen).map(|v| (v.pane, v.phase())) else {
            return;
        };
        // Se corta si la pantalla ya no está (agente lanzado, panel cerrado) o si se ha pasado a
        // otro panel, pestaña o ventana. Ir a otra app no: se puede dictar mirando otra cosa (y
        // el silencio lo acaba). Pidiendo permiso, tampoco: el diálogo de macOS se lleva el foco.
        let gone = !self.homes.get(&pane).is_some_and(|h| h.dictating());
        let away = phase != Phase::Asking && self.home_focused() != Some(pane);
        if gone || (matches!(ev, Event::Tick) && away) {
            voice::vlog!("cortar: sin pantalla {gone}, en otro sitio {away} ({:?})", self.home_focused());
            self.voice_cancel();
            return;
        }
        let Some(v) = self.voice.as_mut() else { return };
        let u = v.event(ev);
        self.voice_apply(u);
    }

    fn voice_apply(&mut self, u: voice::Update) {
        let Some(id) = self.voice.as_ref().map(|v| v.pane) else { return };
        if u == voice::Update::default() {
            return;
        }
        if let Some(h) = self.homes.get_mut(&id) {
            if let Some(text) = &u.text {
                h.voice_text(text);
            }
            if let Some(p) = u.phase {
                h.voice_phase(p);
            }
            if u.end.is_some() {
                h.voice_end();
            }
        }
        if let Some(end) = u.end {
            voice::vlog!("fin: {end:?}");
            self.voice = None;
            if let Some(p) = end {
                self.voice_problem(&p);
            }
        }
        self.redraw();
    }

    /// Corta el dictado ya, con lo oído hasta ahora (ya está en el mensaje).
    pub(super) fn voice_cancel(&mut self) {
        {
            let Some(_voice) = self.voice.take() else { return };
            voice::vlog!("cortado en {:?}", _voice.phase());
        }
        for h in self.homes.values_mut() {
            h.voice_end();
        }
        self.redraw();
    }

    /// Antes de cambiar a mano el mensaje de la pantalla `id`: si se dicta en ella, se corta.
    pub(super) fn voice_commit(&mut self, id: usize) {
        if self.voice.as_ref().is_some_and(|v| v.pane == id) {
            self.voice_cancel();
        }
    }

    /// Teclas mientras se dicta en la pantalla `id`. Esc para de escuchar (y se queda la tecla);
    /// cualquier otra corta el dictado y sigue su camino (⏎ envía lo dictado).
    pub(super) fn voice_key(&mut self, id: usize, ev: &KeyEvent) -> bool {
        let Some(v) = self.voice.as_mut().filter(|v| v.pane == id) else { return false };
        if ev.logical_key == Key::Named(NamedKey::Escape) && v.phase() == Phase::Listening {
            let u = v.stop();
            self.voice_apply(u);
            return true;
        }
        let esc = ev.logical_key == Key::Named(NamedKey::Escape);
        self.voice_cancel();
        esc
    }

    fn voice_problem(&mut self, p: &Problem) {
        let msg = match p {
            Problem::NotBundled => i18n::t(S::VoiceNeedsApp).to_string(),
            Problem::SpeechDenied => i18n::t(S::VoiceSpeechDenied).to_string(),
            Problem::MicDenied => i18n::t(S::VoiceMicDenied).to_string(),
            Problem::NoMic => i18n::t(S::VoiceNoMic).to_string(),
            Problem::Unavailable => i18n::t(S::VoiceUnavailable).to_string(),
            Problem::Failed(why) => i18n::tf(S::VoiceFailed, &[why]),
        };
        if let Some(url) = p.settings_url() {
            voice::open_url(url);
        }
        self.toast(msg);
    }
}
