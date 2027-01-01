//! Dictado por voz de la pantalla de inicio. En macOS, el micrófono (`AVAudioEngine`) y el
//! reconocimiento de voz del sistema (`Speech`, en `macos.rs`): si el idioma lo permite, se
//! reconoce en el propio equipo, sin red, sin mandar el audio a nadie y sin el minuto de límite
//! del servidor. En Linux no hay un reconocimiento de voz del sistema: no se dicta
//! (`AVAILABLE`) y el botón del micrófono no sale.
//!
//! La App tiene como mucho una sesión (`Voice`). Al empezar se piden los permisos que falten (la
//! primera vez pregunta macOS), se abre el micrófono y lo reconocido llega, entero cada vez, como
//! `UserEvent::Voice` en el hilo principal (`Voice::event` dice qué hacer con ello). El nivel del
//! micrófono lo deja el hilo del audio en un atómico que la pantalla lee al dibujar el botón.
//!
//! El reconocedor parte el dictado en frases: tras una pausa, según la versión de macOS, la frase
//! siguiente llega sola o detrás de las anteriores. Las frases cerradas se guardan aparte
//! (`Transcript`) y de cada resultado se quita lo que ya estaba, así no se pierde ni se repite
//! nada. Si la tarea acaba sola (el límite del servidor, un silencio largo), se abre otra con el
//! micrófono en marcha.

// En Linux no hay dictado ni navegador integrado (`linux.rs`, de relleno): sus tipos sobran.
#![cfg_attr(any(windows, target_os = "linux"), allow(dead_code))]

/// Trazas del dictado en el banco de pruebas (`MIDTERM_VOICE_LOG`); en la app, nada.
macro_rules! vlog {
    ($($t:tt)*) => {
        #[cfg(feature = "bench")]
        if std::env::var_os("MIDTERM_VOICE_LOG").is_some() {
            eprintln!("voice: {}", format!($($t)*));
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

/// Lo que llega del reconocedor, del audio y de macOS, en el hilo principal.
#[derive(Debug)]
pub enum Event {
    /// macOS ha contestado a una petición de permiso (sea cual sea la respuesta).
    Permission,
    /// Lo oído por la tarea `task`: el texto que da el reconocedor, si es el definitivo y si
    /// cierra una frase.
    Heard { task: u32, text: String, last: bool, closes: bool },
    /// La tarea `task` ha acabado con un error (también si se ha cancelado).
    Failed { task: u32, code: isize, domain: String, message: String },
    /// Toca mirar los plazos.
    Tick,
}

/// Por qué no se puede dictar (o se ha dejado de poder).
#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// El binario suelto, sin el Info.plist de Midterm.app: macOS lo cerraría al pedir permiso.
    NotBundled,
    SpeechDenied,
    MicDenied,
    NoMic,
    /// No hay reconocimiento de voz para el idioma, o está desactivado.
    Unavailable,
    Failed(String),
}

impl Problem {
    /// Dónde se arregla, en Ajustes del Sistema.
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
    /// Esperando a que macOS dé los permisos.
    Asking,
    Listening,
    /// Ya no se oye; esperando a que el reconocedor dé lo último.
    Finishing,
}

/// Qué tiene que hacer la App tras un evento.
#[derive(Debug, Default, PartialEq)]
pub struct Update {
    /// Todo lo dictado en la sesión hasta ahora (sustituye a lo anterior).
    pub text: Option<String>,
    /// Ha cambiado la fase (para dibujar el botón).
    pub phase: Option<Phase>,
    /// Se ha acabado, con el motivo si ha sido un problema.
    pub end: Option<Option<Problem>>,
}

impl Update {
    fn ended(p: Option<Problem>) -> Update {
        Update { end: Some(p), ..Update::default() }
    }
}

/// Palabras que conviene que el reconocedor espere: los agentes, el proyecto y términos de
/// programación que dichos en español saldrían mal escritos.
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
        // `mi-proyecto` también como «mi proyecto», que es como se dice.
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
