//! Claude Code: una sesión por fichero en `~/.claude/projects/<carpeta>/<sesión>.jsonl`, y sus
//! subagentes en `<sesión>/subagents/agent-*.jsonl`.
//!
//! Cada bloque de una respuesta (texto, razonamiento, herramienta) va en su propia línea con el
//! mismo `message.id` y el mismo `usage`: los tokens se cuentan una vez por mensaje. El coste y
//! las líneas cambiadas salen de `cost-state`, que acumula por proceso (`startTime`).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{has, raw_str, raw_str_last, rfc3339, walk, Builder, Lines, Task};
use crate::agents::Agent;

pub fn files(home: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let keep = |p: &Path| p.extension().is_some_and(|e| e == "jsonl");
    walk(&home.join(".claude/projects"), 3, &keep, &mut out);
    out
}

#[derive(Deserialize)]
struct Line<'a> {
    #[serde(borrow)]
    message: Option<Message<'a>>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
    #[serde(borrow)]
    model: Option<Cow<'a, str>>,
    usage: Option<Usage>,
    #[serde(borrow, default)]
    content: Vec<Block<'a>>,
}

#[derive(Deserialize, Default, Clone, Copy)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

#[derive(Deserialize)]
struct Block<'a> {
    #[serde(borrow, rename = "type")]
    kind: Cow<'a, str>,
    #[serde(borrow)]
    name: Option<Cow<'a, str>>,
    #[serde(borrow)]
    id: Option<Cow<'a, str>>,
}

#[derive(Deserialize)]
struct Title {
    #[serde(rename = "aiTitle")]
    ai_title: Option<String>,
    #[serde(rename = "customTitle")]
    custom_title: Option<String>,
}

#[derive(Deserialize)]
struct CostState {
    #[serde(rename = "startTime", default)]
    start: u64,
    #[serde(rename = "totalCostUSD", default)]
    cost: f64,
    #[serde(rename = "totalLinesAdded", default)]
    added: u64,
    #[serde(rename = "totalLinesRemoved", default)]
    removed: u64,
}

#[derive(Deserialize)]
struct Prompt {
    message: PromptMessage,
}

#[derive(Deserialize)]
struct PromptMessage {
    content: String,
}

pub fn parse(path: &Path, rd: &mut Lines) -> Vec<Task> {
    // Un subagente cuenta para la sesión que lo lanzó (la carpeta de encima de `subagents`).
    let parent = path.parent().filter(|p| p.file_name().is_some_and(|n| n == "subagents"));
    let sub = parent.is_some();
    let id = match parent.and_then(Path::parent).and_then(|p| p.file_name()) {
        Some(session) => session.to_string_lossy().into_owned(),
        None => path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    let mut b = Builder::new(Agent::Claude, id);
    if sub {
        b.task().subagents = 1;
    }
    // Por mensaje, lo último que se apuntó: (momento, modelo, uso).
    let mut messages: HashMap<String, (u64, String, Usage)> = HashMap::new();
    let mut tool_ids: HashSet<String> = HashSet::new();
    let mut prompts: HashSet<String> = HashSet::new();
    let mut loose_prompts = 0u32;
    let mut costs: HashMap<u64, CostState> = HashMap::new();
    let mut ai_title: Option<String> = None;
    let mut first_prompt: Option<String> = None;

    while let Some(line) = rd.next_line() {
        if line.starts_with(b"{\"type\":\"ai-title\"") || line.starts_with(b"{\"type\":\"custom-title\"") {
            if let Ok(t) = serde_json::from_slice::<Title>(line) {
                if let Some(t) = t.custom_title.or(t.ai_title).filter(|t| !t.trim().is_empty()) {
                    ai_title = Some(t);
                }
            }
            continue;
        }
        if line.starts_with(b"{\"type\":\"cost-state\"") {
            if let Ok(c) = serde_json::from_slice::<CostState>(line) {
                costs.insert(c.start, c);
            }
            continue;
        }
        // La fecha de la línea va al final; las que haya dentro del contenido van escapadas.
        let t = raw_str_last(line, b"\"timestamp\":\"").map_or(0, rfc3339);
        if t == 0 {
            continue;
        }
        b.at(t);
        if b.task().cwd.is_empty() {
            if let Some(cwd) = raw_str(line, b"\"cwd\":\"") {
                b.task().cwd = cwd.to_string();
            }
        }
        if has(line, b"\"subtype\":\"compact_boundary\"") {
            b.task().compactions += 1;
            continue;
        }
        if has(line, b"\"type\":\"assistant\"") && has(line, b"\"usage\":{") {
            let Ok(l) = serde_json::from_slice::<Line>(line) else { continue };
            let Some(m) = l.message else { continue };
            for block in &m.content {
                if block.kind == "tool_use" {
                    let fresh = block.id.as_deref().is_none_or(|id| tool_ids.insert(id.to_string()));
                    if fresh {
                        if let Some(name) = &block.name {
                            b.tool(name);
                        }
                    }
                }
            }
            let model = m.model.as_deref().unwrap_or("");
            // Las respuestas que se inventa el propio Claude Code (errores, cortes) no son de ningún modelo.
            if let (Some(id), Some(u), false) = (m.id, m.usage, model.starts_with('<')) {
                messages.insert(id.into_owned(), (t, model.to_string(), u));
            }
            continue;
        }
        if has(line, b"\"type\":\"user\"") {
            let errors = memchr::memmem::find_iter(line, b"\"is_error\":true").count() as u32;
            b.task().tool_errors += errors;
            // Los subagentes reciben su encargo como un mensaje del usuario: no es un turno tuyo.
            if sub {
                continue;
            }
            let typed = has(line, b"\"message\":{\"role\":\"user\",\"content\":\"");
            match raw_str(line, b"\"promptId\":\"") {
                Some(p) => {
                    prompts.insert(p.to_string());
                },
                None if typed && !has(line, b"\"isMeta\":true") => loose_prompts += 1,
                None => {},
            }
            if typed && first_prompt.is_none() && !has(line, b"\"isMeta\":true") {
                if let Ok(p) = serde_json::from_slice::<Prompt>(line) {
                    first_prompt = prompt_title(&p.message.content);
                }
            }
        }
    }
    for (_, (t, model, u)) in messages {
        b.add(t, &model, u.input_tokens + u.cache_creation_input_tokens, u.cache_read_input_tokens, u.output_tokens);
    }
    let task = b.task();
    task.turns = prompts.len() as u32 + loose_prompts;
    task.title = ai_title.or(first_prompt).unwrap_or_default();
    for c in costs.values() {
        task.cost += c.cost;
        task.added += c.added;
        task.removed += c.removed;
    }
    vec![b.finish()]
}

/// Lo que sirve de título de un mensaje: el texto escrito o, en una orden (`/goal …`), lo que
/// lleva detrás. Los resúmenes de una conversación que sigue no valen.
fn prompt_title(text: &str) -> Option<String> {
    let text = text.trim();
    let between = |open: &str, close: &str| {
        let a = text.find(open)? + open.len();
        let b = text[a..].find(close)? + a;
        Some(text[a..b].trim())
    };
    let title = if text.starts_with('<') {
        let args = between("<command-args>", "</command-args>").filter(|a| !a.is_empty());
        let name = between("<command-name>", "</command-name>");
        match (name, args) {
            (Some(n), Some(a)) => format!("{n} {a}"),
            (Some(n), None) => n.to_string(),
            _ => return None,
        }
    } else {
        text.to_string()
    };
    let continued = title.starts_with("This session is being continued") || title.starts_with("Caveat:");
    (!title.is_empty() && !continued).then_some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_message_once_and_reads_titles_turns_and_costs() {
        let log = [
            r#"{"type":"ai-title","aiTitle":"Arreglar el login","sessionId":"s1"}"#,
            r#"{"parentUuid":null,"promptId":"p1","type":"user","message":{"role":"user","content":"hola"},"timestamp":"2026-11-20T10:00:00.000Z","cwd":"/Users/x/app","sessionId":"s1"}"#,
            r#"{"message":{"model":"claude-opus-5-5","id":"m1","content":[{"type":"thinking","thinking":"…"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":50}},"type":"assistant","timestamp":"2026-11-20T10:00:05.000Z"}"#,
            r#"{"message":{"model":"claude-opus-5-5","id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"timestamp":"2020-01-01T00:00:00Z"}}],"usage":{"input_tokens":2,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":50}},"type":"assistant","timestamp":"2026-11-20T10:00:06.000Z"}"#,
            r#"{"promptId":"p1","type":"user","message":{"role":"user","content":[{"type":"tool_result","is_error":true,"content":"x"}]},"timestamp":"2026-11-20T10:00:09.000Z"}"#,
            r#"{"message":{"model":"<synthetic>","id":"m2","content":[],"usage":{"input_tokens":0,"output_tokens":0}},"type":"assistant","timestamp":"2026-11-20T10:00:10.000Z"}"#,
            r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-11-20T10:01:00.000Z"}"#,
            r#"{"type":"cost-state","startTime":1,"totalCostUSD":0.5,"totalLinesAdded":3,"totalLinesRemoved":1}"#,
            r#"{"type":"cost-state","startTime":1,"totalCostUSD":1.5,"totalLinesAdded":10,"totalLinesRemoved":2}"#,
            r#"{"type":"cost-state","startTime":2,"totalCostUSD":0.25,"totalLinesAdded":1,"totalLinesRemoved":0}"#,
        ]
        .join("\n");
        let tasks = parse(Path::new("/p/-Users-x-app/s1.jsonl"), &mut Lines::from_bytes(log.as_bytes()));
        let t = &tasks[0];
        assert_eq!((t.id.as_str(), t.title.as_str(), t.cwd.as_str()), ("s1", "Arreglar el login", "/Users/x/app"));
        assert_eq!(t.models, ["claude-opus-5-5"]);
        let u = t.uses[0];
        assert_eq!((u.calls, u.input, u.cached, u.output), (1, 102, 1000, 50));
        assert_eq!((t.turns, t.tool_errors, t.compactions), (1, 1, 1));
        assert_eq!(t.tools, [("Bash".to_string(), 1)]);
        assert_eq!((t.added, t.removed, t.cost), (11, 2, 1.75));
        assert_eq!(t.spans, [(rfc3339("2026-11-20T10:00:00Z"), rfc3339("2026-11-20T10:01:00Z"))]);
    }

    #[test]
    fn titles_come_from_what_was_typed() {
        assert_eq!(prompt_title(" arregla el login ").as_deref(), Some("arregla el login"));
        let cmd = "<command-message>goal</command-message>\n<command-name>/goal</command-name>\n<command-args>mejora el uso</command-args>";
        assert_eq!(prompt_title(cmd).as_deref(), Some("/goal mejora el uso"));
        assert_eq!(prompt_title("<local-command-stdout>x</local-command-stdout>"), None);
        assert_eq!(prompt_title("This session is being continued from a previous conversation"), None);
    }

    #[test]
    fn subagents_count_for_their_session_without_turns() {
        let log = r#"{"promptId":"p9","type":"user","message":{"role":"user","content":"busca"},"timestamp":"2026-11-20T10:00:00.000Z"}"#;
        let tasks = parse(Path::new("/p/proj/s1/subagents/agent-a.jsonl"), &mut Lines::from_bytes(log.as_bytes()));
        assert_eq!((tasks[0].id.as_str(), tasks[0].turns, tasks[0].subagents), ("s1", 0, 1));
    }
}
