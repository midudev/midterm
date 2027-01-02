//! Voice dictation for the home screen. On macOS, uses the microphone (`AVAudioEngine`) and
//! system speech recognition (`Speech`, in `macos.rs`): when the language supports it, recognition
//! runs on-device, offline, without sending audio anywhere and without the server's one-minute
//! limit. On Linux there is no system speech recognizer: dictation is disabled (`AVAILABLE`) and
//! the microphone button is hidden.
//!
//! The App holds at most one session (`Voice`). On start, any missing permissions are requested
//! (macOS prompts on the first run), the microphone is opened, and recognized text arrives in full
//! each time as `UserEvent::Voice` on the main thread (`Voice::event` decides what to do with it).
//! The audio thread writes the microphone level into an atomic read by the UI when drawing the
//! button.
//!
//! The recognizer splits dictation into phrases: after a pause, depending on the macOS version,
//! the next phrase arrives on its own or appended to the previous ones. Closed phrases are stored
//! separately (`Transcript`) and already-captured text is stripped from each result so nothing is
//! lost or duplicated. If the task ends on its own (server limit, long silence), a new one is
//! opened while keeping the microphone running.

// On Linux and Windows there is no dictation or built-in browser (`desktop.rs` stub): their types are unused.
#![cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]

/// Dictation traces in the test bench (`MIDTERM_VOICE_LOG`); disabled in the app.
macro_rules! vlog {
    ($($t:tt)*) => {
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_LOG").is_some() {
            elog!("voice: {}", format!($($t)*));
        }
    };
}
pub(crate) use vlog;

#[cfg(any(windows, target_os = "linux"))]
mod desktop;
#[cfg(any(windows, target_os = "linux"))]
pub use desktop::{open_url, Voice, AVAILABLE};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{open_url, Voice, AVAILABLE};

/// Events arriving from the recognizer, audio engine, and macOS on the main thread.
#[derive(Debug)]
pub enum Event {
    /// macOS answered a permission request (regardless of the outcome).
    Permission,
    /// Audio recognized by task `task`: the text returned by the recognizer, whether it is final,
    /// and whether it closes a phrase.
    Heard { task: u32, text: String, last: bool, closes: bool },
    /// Task `task` ended with an error (including cancellation).
    Failed { task: u32, code: isize, domain: String, message: String },
    /// Time to check deadlines.
    Tick,
}

/// Why dictation cannot start (or stopped working).
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// Standalone binary without Midterm.app's Info.plist: macOS would crash when requesting permission.
    NotBundled,
    SpeechDenied,
    MicDenied,
    NoMic,
    /// No speech recognition available for the language, or it is disabled.
    Unavailable,
    Failed(String),
}

impl Problem {
    /// Where to fix it in System Settings.
    pub fn settings_url(&self) -> Option<&'static str> {
        match self {
            Problem::SpeechDenied => {
                Some("x-apple.systempreferences:com.apple.preference.security?Privacy_SpeechRecognition")
            },
            Problem::MicDenied => Some("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone"),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Waiting for macOS to grant permissions.
    Asking,
    Listening,
    /// No longer listening; waiting for the recognizer's final result.
    Finishing,
}

/// What the App needs to do after an event.
#[derive(Debug, Default, PartialEq)]
pub struct Update {
    /// Everything dictated in the session so far (replaces the previous text).
    pub text: Option<String>,
    /// The phase changed (for redrawing the button).
    pub phase: Option<Phase>,
    /// The session ended, with the reason if it was a problem.
    pub end: Option<Option<Problem>>,
}

impl Update {
    fn ended(p: Option<Problem>) -> Update {
        Update { end: Some(p), ..Update::default() }
    }
}

/// Words the recognizer should expect: agent names, the project name, and programming terms that
/// would otherwise be misspelled when spoken in Spanish.
pub fn context_words(project: Option<&str>) -> Vec<String> {
    const WORDS: &[&str] = &[
        "Claude",
        "Claude Code",
        "Codex",
        "Gemini",
        "Grok",
        "Grok Build",
        "Copilot",
        "Cursor",
        "OpenCode",
        "Junie",
        "Antigravity",
        "commit",
        "pull request",
        "merge",
        "rebase",
        "branch",
        "README",
        "refactor",
        "endpoint",
        "API",
        "frontend",
        "backend",
        "deploy",
        "bug",
        "tests",
        "TypeScript",
        "JavaScript",
        "React",
        "Rust",
        "Python",
        "Node",
        "npm",
        "pnpm",
        "JSON",
        "CSS",
        "HTML",
        "CLI",
        "macOS",
        "Midterm",
    ];
    let mut out: Vec<String> = WORDS.iter().map(|w| w.to_string()).collect();
    if let Some(p) = project.map(str::trim).filter(|p| !p.is_empty()) {
        out.push(p.to_string());
        // `my-project` also as "my project", which is how it is spoken.
        let spoken = p.replace(['-', '_', '.'], " ");
        if spoken != p {
            out.push(spoken);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_has_the_project_as_spoken() {
        let w = context_words(Some("mi-proyecto"));
        assert!(w.contains(&"mi-proyecto".to_string()) && w.contains(&"mi proyecto".to_string()));
        assert!(w.contains(&"Claude Code".to_string()));
    }
}
