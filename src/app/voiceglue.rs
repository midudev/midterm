//! Voice dictation for the home screen within the App (the session lives in
//! `crate::voice`; the button and text live in `crate::home`): starting and stopping with the
//! microphone, transferring recognized speech into the message, and cancelling when the user
//! edits manually or navigates elsewhere.

use super::*;
use crate::voice::{self, Event, Phase, Problem, Voice};

impl App {
    /// Microphone for home screen `id`: starts dictating or, if already dictating in it, stops
    /// (the last recognized speech still arrives).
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
        // Cancel if the screen is gone (agent launched, pane closed) or focus moved to another
        // pane, tab, or window. Switching to another app does not cancel: you can dictate while
        // looking at something else (and silence ends it). Neither does requesting permission:
        // the macOS dialog takes focus.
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

    /// Cancels dictation immediately, keeping what has been heard so far (already in the message).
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

    /// Before manually editing the message on home screen `id`: if dictating in it, cancel.
    pub(super) fn voice_commit(&mut self, id: usize) {
        if self.voice.as_ref().is_some_and(|v| v.pane == id) {
            self.voice_cancel();
        }
    }

    /// Key handling while dictating on home screen `id`. Esc stops listening (and consumes the
    /// key); any other key cancels dictation and continues normally (⏎ submits what was dictated).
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
