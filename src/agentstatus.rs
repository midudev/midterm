//! Estado de los agentes de programación de cada panel, para el panel de agentes y sus avisos.
//!
//! Claude Code y Codex cuentan lo que hacen (`OSC 7501`: trabajando, esperando un permiso, turno
//! terminado…). Los demás (Gemini CLI, opencode…) se reconocen
//! por su proceso (`agents::detect`) y su estado se deduce de la salida: si su interfaz se mueve
//! (el indicador de que piensa), trabaja; si lleva un rato quieta, te espera.

use std::time::{Duration, Instant};

use crate::agents::Agent;
use crate::i18n::{t, S};
use crate::pane::Shared;
use crate::scanner::ProgramState;

/// Sin salida durante este tiempo, un agente que no cuenta su estado se da por parado.
pub const QUIET: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// Necesita al usuario: un permiso, una respuesta…
    Waiting,
    /// Ha terminado su turno: `true` si fue bien.
    Done(bool),
    /// En marcha, esperando tu siguiente mensaje (o sin actividad, si no cuenta su estado).
    Idle,
}

impl State {
    /// Orden en la lista: lo que te necesita, arriba.
    pub fn rank(self) -> u8 {
        match self {
            State::Waiting => 0,
            State::Done(_) => 1,
            State::Working => 2,
            State::Idle => 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub name: String,
    /// El agente reconocido por su proceso (para su logo).
    pub agent: Option<Agent>,
    pub state: State,
    /// Desde cuándo está en ese estado (si se sabe).
    pub since: Option<Instant>,
    /// Si ha terminado su turno, cuánto trabajó en él (si se le vio empezar).
    pub turn: Option<Duration>,
    /// Lo que dice que hace («Leyendo ficheros»…), si lo cuenta.
    pub msg: Option<String>,
    /// Qué espera, si espera: `permission`, `question`…
    pub kind: Option<String>,
    /// Subagentes trabajando en segundo plano.
    pub background: usize,
    /// Cuenta su estado (OSC 7501); si no, el estado es una suposición.
    pub precise: bool,
}

/// El agente del panel, si hay uno en marcha. `agent`: el que se ha reconocido por su proceso.
pub fn status(s: &Shared, agent: Option<Agent>, now: Instant) -> Option<Status> {
    if !s.program.is_empty() {
        let main = s.program.iter().find(|(t, _)| t.is_empty()).map(|(_, st)| *st);
        let any = |st| s.program.iter().any(|(_, x)| *x == st);
        let background = s.program.iter().filter(|(t, st)| !t.is_empty() && *st == ProgramState::Working).count();
        let state = if any(ProgramState::Blocked) {
            State::Waiting
        } else {
            match main {
                Some(ProgramState::Working) => State::Working,
                Some(ProgramState::Done) => State::Done(true),
                Some(ProgramState::Error) => State::Done(false),
                _ if background > 0 => State::Working,
                _ => State::Idle,
            }
        };
        let name = match (s.program_app.as_deref(), agent) {
            (Some(app), _) => display_name(app),
            (None, Some(a)) => agent_name(a),
            (None, None) => "Claude Code".into(),
        };
        let since = if state == State::Working { s.program_since.or(s.program_changed) } else { s.program_changed };
        return Some(Status {
            name,
            agent: agent.or(match s.program_app.as_deref() {
                Some("claude-code") => Some(Agent::Claude),
                Some("codex") => Some(Agent::Codex),
                _ => None,
            }),
            state,
            since,
            turn: s.program_turn.filter(|_| matches!(state, State::Done(_))),
            msg: s.program_msg.clone().filter(|_| state != State::Idle),
            kind: s.program_kind.clone().filter(|_| state == State::Waiting),
            background,
            precise: true,
        });
    }
    let agent = agent?;
    let quiet = s.last_output.is_none_or(|at| now.saturating_duration_since(at) >= QUIET);
    let (state, since) = if quiet { (State::Idle, s.last_output) } else { (State::Working, None) };
    Some(Status {
        name: agent_name(agent),
        agent: Some(agent),
        state,
        since,
        turn: None,
        msg: None,
        kind: None,
        background: 0,
        precise: false,
    })
}

/// Nombre de un agente según el `app=` de `OSC 7501`.
pub fn display_name(app: &str) -> String {
    if app == "claude-code" || app == "claude" {
        return "Claude Code".into();
    }
    let mut out = String::new();
    for (i, w) in app.split(['-', '_']).filter(|w| !w.is_empty()).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut c = w.chars();
        if let Some(f) = c.next() {
            out.extend(f.to_uppercase());
            out.push_str(c.as_str());
        }
    }
    if out.is_empty() {
        "Agent".into()
    } else {
        out
    }
}

/// Nombre con que se presenta cada agente.
pub fn agent_name(a: Agent) -> String {
    match a {
        Agent::Claude => "Claude Code",
        Agent::Codex => "Codex",
        Agent::Antigravity => "Antigravity",
        Agent::Gemini => "Gemini CLI",
        Agent::Copilot => "Copilot CLI",
        Agent::OpenCode => "opencode",
        Agent::Amp => "Amp",
        Agent::Grok => "Grok Build",
        Agent::Qwen => "Qwen Code",
        Agent::Kiro => "Kiro",
        Agent::Vibe => "Mistral Vibe",
        Agent::Goose => "Goose",
        Agent::Cline => "Cline",
        Agent::Kimi => "Kimi CLI",
        Agent::Junie => "Junie",
        Agent::Kilo => "Kilo Code",
        Agent::MiniMax => "MiniMax CLI",
        Agent::Pi => "Pi",
        Agent::Hermes => "Hermes Agent",
        Agent::OpenClaw => "OpenClaw",
        #[allow(unreachable_patterns)]
        other => return format!("{other:?}"),
    }
    .into()
}

/// ¿`msg` describe una pregunta al usuario (`AskUserQuestion`, entrada MCP…) en vez de un permiso?
pub fn is_question_msg(msg: Option<&str>) -> bool {
    let Some(m) = msg.map(str::trim) else { return false };
    let low = m.to_ascii_lowercase();
    low.starts_with("answer:")
        || low == "answer question"
        || low == "input needed"
        || low.starts_with("mcp input:")
}

/// Limpia el `msg` que manda el agente en espera: quita prefijos redundantes (`approve `,
/// `answer: `) y descarta marcadores genéricos (`permission prompt`, `input needed`…).
pub fn clean_msg(msg: &str) -> Option<&str> {
    let m = msg.trim();
    if m.is_empty() {
        return None;
    }
    if matches!(
        m.to_ascii_lowercase().as_str(),
        "permission prompt" | "input needed" | "dialog open" | "answer question"
    ) {
        return None;
    }
    let m = m.strip_prefix("approve ").or_else(|| m.strip_prefix("answer: ")).unwrap_or(m).trim();
    (!m.is_empty()).then_some(m)
}

/// Lo que se cuenta del estado, para el panel y los avisos.
pub fn state_text(st: &Status) -> &'static str {
    match st.state {
        State::Waiting => match st.kind.as_deref() {
            Some("permission") if !is_question_msg(st.msg.as_deref()) => t(S::AgentNeedsPermission),
            // Codex, Grok y Antigravity, en su pantalla de inicio de sesión.
            Some("auth") => t(S::AgentNeedsLogin),
            _ => t(S::AgentNeedsAnswer),
        },
        State::Working if st.precise => t(S::AgentWorking),
        State::Working => t(S::AgentActive),
        State::Done(true) => t(S::AgentDone),
        State::Done(false) => t(S::AgentFailed),
        State::Idle if st.precise => t(S::AgentIdle),
        State::Idle => t(S::AgentQuiet),
    }
}

/// Duración lo más corta posible: `52s`, `3m`, `2h`, `4d`.
pub fn duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_osc() {
        assert_eq!(display_name("claude-code"), "Claude Code");
        assert_eq!(display_name("codex"), "Codex");
        // Los `app=` que mandan Grok y el CLI de Antigravity.
        assert_eq!(display_name("grok"), "Grok");
        assert_eq!(display_name("antigravity"), "Antigravity");
        assert_eq!(display_name("my-agent"), "My Agent");
        assert_eq!(display_name(""), "Agent");
        assert_eq!(agent_name(Agent::Gemini), "Gemini CLI");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(Duration::from_secs(52)), "52s");
        assert_eq!(duration(Duration::from_secs(60)), "1m");
        assert_eq!(duration(Duration::from_secs(185)), "3m");
        assert_eq!(duration(Duration::from_secs(3900)), "1h");
        assert_eq!(duration(Duration::from_secs(3 * 86400)), "3d");
    }

    #[test]
    fn ranks_put_what_needs_you_first() {
        let mut v = [State::Idle, State::Working, State::Done(true), State::Waiting];
        crate::sort::by_key(&mut v, |s| s.rank());
        assert_eq!(v, [State::Waiting, State::Done(true), State::Working, State::Idle]);
    }
}
