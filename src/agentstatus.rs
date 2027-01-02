//! Status of coding agents in each pane, for the agents panel and its notifications.
//!
//! Claude Code and Codex report what they are doing (`OSC 7501`: working, waiting for permission,
//! turn finished…). Others (Gemini CLI, opencode…) are recognized by their process
//! (`agents::detect`) and their state is inferred from output: if their UI is updating (the
//! thinking indicator), they are working; if quiet for a while, they are waiting on you.

use std::time::{Duration, Instant};

use crate::agents::Agent;
use crate::i18n::{t, S};
use crate::pane::Shared;
use crate::scanner::ProgramState;

/// Without output for this duration, an agent that does not report status is considered idle.
pub const QUIET: Duration = Duration::from_millis(2500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Working,
    /// Needs the user: a permission, an answer…
    Waiting,
    /// Finished its turn: `true` if it succeeded.
    Done(bool),
    /// Running, waiting for your next message (or inactive, if it does not report status).
    Idle,
}

impl State {
    /// List sort order: items needing you come first.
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
    /// The agent recognized from its process (for its logo).
    pub agent: Option<Agent>,
    pub state: State,
    /// When it entered this state (if known).
    pub since: Option<Instant>,
    /// If its turn finished, how long it worked on it (if we saw it start).
    pub turn: Option<Duration>,
    /// What it says it is doing ("Reading files"…), if reported.
    pub msg: Option<String>,
    /// What it is waiting for, if waiting: `permission`, `question`…
    pub kind: Option<String>,
    /// Subagents working in the background.
    pub background: usize,
    /// Reports its own status (OSC 7501); otherwise the state is a guess.
    pub precise: bool,
}

/// The pane's agent, if one is running. `agent`: the one recognized from its process.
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

/// Agent display name from `OSC 7501`'s `app=` field.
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

/// Display name used for each agent.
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

/// Whether `msg` describes a user question (`AskUserQuestion`, MCP input…) rather than a permission.
pub fn is_question_msg(msg: Option<&str>) -> bool {
    let Some(m) = msg.map(str::trim) else { return false };
    let low = m.to_ascii_lowercase();
    low.starts_with("answer:") || low == "answer question" || low == "input needed" || low.starts_with("mcp input:")
}

/// Cleans the `msg` sent by a waiting agent: strips redundant prefixes (`approve `,
/// `answer: `) and discards generic placeholders (`permission prompt`, `input needed`…).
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

/// Human-readable status text for the panel and notifications.
pub fn state_text(st: &Status) -> &'static str {
    match st.state {
        State::Waiting => match st.kind.as_deref() {
            Some("permission") if !is_question_msg(st.msg.as_deref()) => t(S::AgentNeedsPermission),
            // Codex, Grok, and Antigravity on their sign-in screen.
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

/// Shortest possible duration format: `52s`, `3m`, `2h`, `4d`.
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
        // The `app=` values sent by Grok and the Antigravity CLI.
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
