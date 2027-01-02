//! Codex: one thread per file in `~/.codex/sessions/YYYY/MM/DD/rollout-….jsonl` (and in
//! `archived_sessions`). Each line is `{"timestamp","type","payload"}`.
//!
//! Tokens come from `token_count`, which holds the running total for the thread up to that point:
//! we add the delta (the same repeated total is not a new response). `input_tokens` already
//! includes cached tokens. The model comes from the latest `turn_context`, and titles live
//! separately in `session_index.jsonl`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{raw_str, rfc3339, walk, Builder, Lines, Task};
use crate::agents::Agent;

pub fn files(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let keep = |p: &Path| p.extension().is_some_and(|e| e == "jsonl");
    walk(&home.join(".codex/sessions"), 4, &keep, &mut out);
    walk(&home.join(".codex/archived_sessions"), 4, &keep, &mut out);
    out
}

#[derive(Deserialize)]
struct Line<T> {
    payload: T,
}

#[derive(Deserialize)]
struct Meta {
    id: Option<String>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct TurnContext {
    model: Option<String>,
}

#[derive(Deserialize)]
struct TokenCount {
    info: Option<Info>,
}

#[derive(Deserialize)]
struct Info {
    total_token_usage: Option<Usage>,
    last_token_usage: Option<Usage>,
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

impl Usage {
    /// The delta from `prev` to `self`, if it only increased.
    fn since(self, prev: Usage) -> Option<Usage> {
        Some(Usage {
            input_tokens: self.input_tokens.checked_sub(prev.input_tokens)?,
            cached_input_tokens: self.cached_input_tokens.checked_sub(prev.cached_input_tokens)?,
            output_tokens: self.output_tokens.checked_sub(prev.output_tokens)?,
        })
    }
}

pub fn parse(path: &Path, rd: &mut Lines) -> Vec<Task> {
    // The id is at the end of the filename: rollout-2026-11-20T16-24-41-<uuid>.jsonl
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let fallback = stem.get(stem.len().saturating_sub(36)..).unwrap_or(&stem).to_string();
    let mut b = Builder::new(Agent::Codex, fallback);
    let mut model = String::new();
    let mut total: Option<Usage> = None;
    let mut started = 0u32;
    let mut asked = 0u32;
    while let Some(line) = rd.next_line() {
        let t = raw_str(line, b"\"timestamp\":\"").map_or(0, rfc3339);
        if t == 0 {
            continue;
        }
        b.at(t);
        let Some(kind) = raw_str(line, b"\"type\":\"") else { continue };
        let inner = raw_str(line, b"\"payload\":{\"type\":\"").unwrap_or("");
        match (kind, inner) {
            ("session_meta", _) => {
                if let Ok(m) = serde_json::from_slice::<Line<Meta>>(line) {
                    if let Some(id) = m.payload.id.filter(|i| !i.is_empty()) {
                        b.task().id = id;
                    }
                    if let Some(cwd) = m.payload.cwd {
                        b.task().cwd = cwd;
                    }
                }
            },
            ("turn_context", _) => {
                if let Ok(c) = serde_json::from_slice::<Line<TurnContext>>(line) {
                    if let Some(m) = c.payload.model.filter(|m| !m.is_empty()) {
                        model = m;
                    }
                }
            },
            ("event_msg", "token_count") => {
                let Ok(c) = serde_json::from_slice::<Line<TokenCount>>(line) else { continue };
                let Some(info) = c.payload.info else { continue };
                let now = info.total_token_usage;
                if now.is_some() && now == total {
                    continue;
                }
                let delta = match (now, total) {
                    (Some(now), Some(prev)) => now.since(prev).or(info.last_token_usage),
                    (Some(now), None) => Some(now),
                    (None, _) => info.last_token_usage,
                };
                total = now.or(total);
                if let Some(d) = delta {
                    let cached = d.cached_input_tokens.min(d.input_tokens);
                    let m = if model.is_empty() { "codex" } else { model.as_str() };
                    b.add(t, m, d.input_tokens - cached, cached, d.output_tokens);
                }
            },
            ("event_msg", "task_started") => started += 1,
            ("event_msg", "user_message") => asked += 1,
            ("response_item", "function_call" | "custom_tool_call") => {
                b.tool(raw_str(line, b"\"name\":\"").unwrap_or("tool"));
            },
            ("response_item", "local_shell_call") => b.tool("shell"),
            ("response_item", "web_search_call") => b.tool("web_search"),
            ("compacted", _) => b.task().compactions += 1,
            _ => {},
        }
    }
    b.task().turns = started.max(asked);
    vec![b.finish()]
}

#[derive(Deserialize)]
struct Named {
    id: String,
    #[serde(default)]
    thread_name: String,
}

/// Assigns Codex threads the name stored in `session_index.jsonl`.
pub fn titles(home: &Path, tasks: &mut [Task]) {
    let Ok(mut rd) = Lines::open(&home.join(".codex/session_index.jsonl")) else { return };
    let mut names: HashMap<String, String> = HashMap::new();
    while let Some(line) = rd.next_line() {
        if let Ok(n) = serde_json::from_slice::<Named>(line) {
            if !n.thread_name.trim().is_empty() {
                names.insert(n.id, n.thread_name);
            }
        }
    }
    for t in tasks.iter_mut().filter(|t| t.agent == Agent::Codex) {
        if let Some(n) = names.get(&t.id) {
            t.title = super::clean_title(n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_what_the_running_total_grows() {
        let log = [
            r#"{"timestamp":"2026-11-20T15:25:27.735Z","ordinal":0,"type":"session_meta","payload":{"id":"01a1","cwd":"/Users/x/web","base_instructions":{"text":"…"}}}"#,
            r#"{"timestamp":"2026-11-20T15:25:28.614Z","ordinal":12,"type":"turn_context","payload":{"turn_id":"t","model":"gpt-6.2-astra"}}"#,
            r#"{"timestamp":"2026-11-20T15:25:28.700Z","ordinal":13,"type":"event_msg","payload":{"type":"task_started"}}"#,
            r#"{"timestamp":"2026-11-20T15:25:35.652Z","ordinal":25,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":10},"last_token_usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":10}}}}"#,
            r#"{"timestamp":"2026-11-20T15:25:36.652Z","ordinal":26,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":10},"last_token_usage":{"input_tokens":100,"cached_input_tokens":0,"output_tokens":10}}}}"#,
            r#"{"timestamp":"2026-11-20T15:25:40.000Z","ordinal":30,"type":"response_item","payload":{"type":"custom_tool_call","status":"completed","name":"exec","input":"…"}}"#,
            r#"{"timestamp":"2026-11-20T15:25:42.944Z","ordinal":36,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":250,"cached_input_tokens":90,"output_tokens":15},"last_token_usage":{"input_tokens":150,"cached_input_tokens":90,"output_tokens":5}}}}"#,
            r#"{"timestamp":"2026-11-20T15:26:00.000Z","ordinal":40,"type":"compacted","payload":{"message":""}}"#,
        ]
        .join("\n");
        let tasks =
            parse(Path::new("/s/rollout-2026-11-20T16-24-41-01a1.jsonl"), &mut Lines::from_bytes(log.as_bytes()));
        let t = &tasks[0];
        assert_eq!((t.id.as_str(), t.cwd.as_str(), t.turns, t.compactions), ("01a1", "/Users/x/web", 1, 1));
        assert_eq!(t.models, ["gpt-6.2-astra"]);
        let (calls, input, cached, output) =
            t.uses.iter().fold((0, 0, 0, 0), |a, u| (a.0 + u.calls, a.1 + u.input, a.2 + u.cached, a.3 + u.output));
        assert_eq!((calls, input, cached, output), (2, 160, 90, 15));
        assert_eq!(t.tools, [("exec".to_string(), 1)]);
    }
}
