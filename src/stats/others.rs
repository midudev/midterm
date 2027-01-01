//! El resto de agentes que apuntan tokens en este Mac, cada uno con su formato:
//!
//! - **Grok** (hasta la 1.x): una carpeta por sesión en `~/.grok/sessions/<carpeta>/<id>/`. Los
//!   tokens de cada turno van en `updates.jsonl` (`turn_completed`, con el desglose por modelo);
//!   la actividad, las herramientas y los turnos en `events.jsonl`, y el título en `summary.json`.
//!   Su `inputTokens` ya incluye la caché.
//! - **Grok Build** (la 2.0, que absorbió a Cursor Agent): `~/.grok/agent-host/sessions/<id>/`,
//!   con los tokens de cada turno en `usage.json` (mismos campos que la 1.x), la carpeta y el
//!   título en `meta.json` y las compactaciones en `grok-session-tally`. De las herramientas solo
//!   apunta cuántas, sin nombre: no se cuentan.
//! - **Copilot CLI**: `~/.copilot/session-state/<id>/events.jsonl`. Los tokens solo salen al
//!   cerrar cada proceso (`session.shutdown`, por modelo): se suman todos. Su `inputTokens`
//!   incluye la caché leída y la escrita.
//! - **Antigravity** (`agy` y la app): `~/.gemini/antigravity*/brain/<id>/.system_generated/logs/
//!   transcript.jsonl`, una línea por paso; los tokens y el modelo van en los `PLANNER_RESPONSE`
//!   (si el registro es antiguo y no trae `model`, se busca en `conversations/<id>.db`), y la
//!   carpeta en `conversation_summaries.db`.
//! - **Junie**: `~/.junie/sessions/<id>/events.jsonl` (`LlmResponseMetadataEvent`, sin la caché),
//!   con la carpeta y el título en `summary.json`.
//! - **OpenCode**: una base SQLite (`~/.local/share/opencode/opencode.db`) que se lee con
//!   `sqlite3` en solo lectura.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::{has, raw_str, rfc3339, walk, Builder, Lines, Task};
use crate::agents::Agent;

pub type Parse = fn(&Path, &mut Lines) -> Vec<Task>;

pub fn sources(home: &Path) -> Vec<(Vec<PathBuf>, Parse)> {
    let named = |dir: PathBuf, depth: usize, name: &'static str| {
        let mut out = Vec::new();
        walk(&dir, depth, &|p: &Path| p.file_name().is_some_and(|n| n == name), &mut out);
        out
    };
    let mut agy = Vec::new();
    for app in ["antigravity-cli", "antigravity"] {
        let Ok(rd) = std::fs::read_dir(home.join(".gemini").join(app).join("brain")) else { continue };
        for e in rd.flatten() {
            let t = e.path().join(".system_generated/logs/transcript.jsonl");
            if t.is_file() {
                agy.push(t);
            }
        }
    }
    let oc_db: Vec<PathBuf> =
        Some(home.join(".local/share/opencode/opencode.db")).filter(|p| p.is_file()).into_iter().collect();
    vec![
        (named(home.join(".grok/sessions"), 2, "updates.jsonl"), grok as Parse),
        (named(home.join(".grok/agent-host/sessions"), 1, "usage.json"), grok_build as Parse),
        (named(home.join(".copilot/session-state"), 1, "events.jsonl"), copilot as Parse),
        (agy, antigravity as Parse),
        (named(home.join(".junie/sessions"), 1, "events.jsonl"), junie as Parse),
        (oc_db, opencode as Parse),
    ]
}

/// El número que sigue a `key` (`"timestamp":`).
fn raw_num(line: &[u8], key: &[u8]) -> Option<u64> {
    let at = memchr::memmem::find(line, key)? + key.len();
    let digits = line[at..].iter().take_while(|b| b.is_ascii_digit()).count();
    std::str::from_utf8(&line[at..at + digits]).ok()?.parse().ok()
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn dir_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

// ───────────────────────── Grok ─────────────────────────

#[derive(Deserialize)]
struct GrokSummary {
    info: Option<GrokInfo>,
    generated_title: Option<String>,
    session_kind: Option<String>,
}

#[derive(Deserialize)]
struct GrokInfo {
    id: Option<String>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct GrokLine {
    timestamp: Option<u64>,
    params: GrokParams,
}

#[derive(Deserialize)]
struct GrokParams {
    update: GrokUpdate,
}

#[derive(Deserialize)]
struct GrokUpdate {
    usage: Option<GrokUsage>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct GrokUsage {
    input_tokens: u64,
    output_tokens: u64,
    cached_read_tokens: u64,
    model_calls: u32,
    model_usage: HashMap<String, GrokUsage>,
}

fn grok(path: &Path, rd: &mut Lines) -> Vec<Task> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let summary: Option<GrokSummary> = read_json(&dir.join("summary.json"));
    let info = summary.as_ref().and_then(|s| s.info.as_ref());
    let id = info.and_then(|i| i.id.clone()).unwrap_or_else(|| dir_name(dir));
    let mut b = Builder::new(Agent::Grok, id);
    if let Some(s) = &summary {
        b.task().cwd = info.and_then(|i| i.cwd.clone()).unwrap_or_default();
        b.task().title = s.generated_title.clone().unwrap_or_default();
        if s.session_kind.as_deref() == Some("subagent") {
            b.task().subagents = 1;
        }
    }
    while let Some(line) = rd.next_line() {
        if !has(line, b"\"turn_completed\"") {
            continue;
        }
        let Ok(l) = serde_json::from_slice::<GrokLine>(line) else { continue };
        let (Some(t), Some(u)) = (l.timestamp, l.params.update.usage) else { continue };
        add_grok(&mut b, t, &u);
    }
    let mut turns = 0;
    if let Ok(mut events) = Lines::open(&dir.join("events.jsonl")) {
        while let Some(line) = events.next_line() {
            b.at(raw_str(line, b"\"ts\":\"").map_or(0, rfc3339));
            match raw_str(line, b"\"type\":\"") {
                Some("tool_started") => b.tool(raw_str(line, b"\"tool_name\":\"").unwrap_or("tool")),
                Some("turn_started") => turns += 1,
                _ => {},
            }
        }
    }
    b.task().turns = turns;
    vec![b.finish()]
}

/// Los tokens de un turno que acabó en `t`, por modelo y sin la caché en la entrada.
fn add_grok(b: &mut Builder, t: u64, u: &GrokUsage) {
    let fresh = |u: &GrokUsage| u.input_tokens.saturating_sub(u.cached_read_tokens);
    if u.model_usage.is_empty() {
        b.add_calls(t, "grok", fresh(u), u.cached_read_tokens, u.output_tokens, u.model_calls);
    }
    for (model, m) in &u.model_usage {
        b.add_calls(t, model, fresh(m), m.cached_read_tokens, m.output_tokens, m.model_calls);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildUsage {
    session_id: Option<String>,
    #[serde(default)]
    turns: Vec<BuildTurn>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildTurn {
    ended_at: Option<String>,
    #[serde(flatten)]
    usage: GrokUsage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildMeta {
    title: Option<String>,
    #[serde(default)]
    workspace_paths: Vec<String>,
    created_at_ms: Option<u64>,
}

#[derive(Deserialize)]
struct BuildTally {
    #[serde(default)]
    compactions: u32,
}

/// `usage.json` de Grok Build: JSON con sangría (`Lines` se saltaría las llaves sueltas) y de
/// pocos KB, así que se lee entero.
fn grok_build(path: &Path, _: &mut Lines) -> Vec<Task> {
    match (path.parent(), std::fs::read(path)) {
        (Some(dir), Ok(raw)) => grok_build_usage(dir, &raw),
        _ => Vec::new(),
    }
}

fn grok_build_usage(dir: &Path, raw: &[u8]) -> Vec<Task> {
    let Ok(usage) = serde_json::from_slice::<BuildUsage>(raw) else { return Vec::new() };
    let mut b = Builder::new(Agent::Grok, usage.session_id.unwrap_or_else(|| dir_name(dir)));
    if let Some(m) = read_json::<BuildMeta>(&dir.join("meta.json")) {
        b.task().cwd = m.workspace_paths.into_iter().next().unwrap_or_default();
        b.task().title = m.title.unwrap_or_default();
        b.at(m.created_at_ms.unwrap_or(0) / 1000);
    }
    if let Some(t) = read_json::<BuildTally>(&dir.join("grok-session-tally")) {
        b.task().compactions = t.compactions;
    }
    for turn in &usage.turns {
        add_grok(&mut b, turn.ended_at.as_deref().map_or(0, rfc3339), &turn.usage);
    }
    b.task().turns = usage.turns.len() as u32;
    vec![b.finish()]
}

// ───────────────────────── Copilot CLI ─────────────────────────

#[derive(Deserialize)]
struct CopilotLine<T> {
    data: T,
}

#[derive(Deserialize)]
struct CopilotStart {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    context: Option<CopilotContext>,
}

#[derive(Deserialize)]
struct CopilotContext {
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct CopilotPrompt {
    content: Option<String>,
}

#[derive(Deserialize)]
struct CopilotShutdown {
    #[serde(rename = "modelMetrics", default)]
    models: HashMap<String, CopilotMetrics>,
    #[serde(rename = "codeChanges")]
    changes: Option<CopilotChanges>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CopilotMetrics {
    requests: CopilotRequests,
    usage: CopilotUsage,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CopilotRequests {
    count: u32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CopilotUsage {
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct CopilotChanges {
    lines_added: u64,
    lines_removed: u64,
}

/// Las copias de trabajo de Copilot (`~/.copilot/copilot-worktrees/<repo>/<rama>`) cuentan como
/// el repositorio.
fn copilot_cwd(cwd: &str) -> String {
    match cwd.split_once("/copilot-worktrees/") {
        Some((base, rest)) => format!("{base}/copilot-worktrees/{}", rest.split('/').next().unwrap_or(rest)),
        None => cwd.to_string(),
    }
}

fn copilot(path: &Path, rd: &mut Lines) -> Vec<Task> {
    let id = path.parent().map(dir_name).unwrap_or_default();
    let mut b = Builder::new(Agent::Copilot, id);
    let mut first_prompt = None;
    let mut named = None;
    while let Some(line) = rd.next_line() {
        let t = raw_str(line, b"\"timestamp\":\"").map_or(0, rfc3339);
        b.at(t);
        match raw_str(line, b"\"type\":\"") {
            Some("session.start") => {
                if let Ok(l) = serde_json::from_slice::<CopilotLine<CopilotStart>>(line) {
                    if let Some(id) = l.data.session_id.filter(|s| !s.is_empty()) {
                        b.task().id = id;
                    }
                    if let Some(cwd) = l.data.context.and_then(|c| c.cwd) {
                        b.task().cwd = copilot_cwd(&cwd);
                    }
                }
            },
            // Los que lleva `parentAgentTaskId` son encargos a un subagente.
            Some("user.message") if !has(line, b"\"parentAgentTaskId\"") => {
                b.task().turns += 1;
                if first_prompt.is_none() {
                    first_prompt =
                        serde_json::from_slice::<CopilotLine<CopilotPrompt>>(line).ok().and_then(|l| l.data.content);
                }
            },
            Some("tool.execution_start") => b.tool(raw_str(line, b"\"toolName\":\"").unwrap_or("tool")),
            Some("assistant.message") => {
                if let Some(title) = raw_str(line, b"\"name\":\"rename_session\",\"arguments\":{\"title\":\"") {
                    named = Some(title.to_string());
                }
            },
            Some("session.shutdown") => {
                let Ok(l) = serde_json::from_slice::<CopilotLine<CopilotShutdown>>(line) else { continue };
                for (model, m) in &l.data.models {
                    let u = &m.usage;
                    let fresh = u.input_tokens.saturating_sub(u.cache_read_tokens);
                    b.add_calls(t, model, fresh, u.cache_read_tokens, u.output_tokens, m.requests.count);
                }
                if let Some(c) = l.data.changes {
                    b.task().added += c.lines_added;
                    b.task().removed += c.lines_removed;
                }
            },
            _ => {},
        }
    }
    b.task().title = named.or(first_prompt).unwrap_or_default();
    vec![b.finish()]
}

// ───────────────────────── Antigravity ─────────────────────────

#[derive(Deserialize)]
struct AgyStep {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    source: String,
    created_at: Option<String>,
    model: Option<String>,
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cache_read_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    tool_calls: Option<Vec<AgyTool>>,
    content: Option<String>,
}

#[derive(Deserialize)]
struct AgyTool {
    name: Option<String>,
}

/// El primer `gemini-…` que aparece en la base de la conversación (el modelo). Se lee a trozos:
/// las bases pesan decenas de MB.
fn agy_model(db: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(db).ok()?;
    let mut buf = vec![0u8; 1 << 20];
    // Lo que queda del trozo anterior, por si el nombre cae partido entre dos.
    let mut keep = 0;
    loop {
        let n = f.read(&mut buf[keep..]).ok()?;
        if n == 0 {
            return None;
        }
        let data = &buf[..keep + n];
        if let Some(at) = memchr::memmem::find(data, b"gemini-") {
            let len = data[at..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'-' || **b == b'.').count();
            if at + len < data.len() {
                return Some(String::from_utf8_lossy(&data[at..at + len]).trim_end_matches(['-', '.']).to_string());
            }
        }
        keep = 64.min(data.len());
        let from = data.len() - keep;
        buf.copy_within(from..from + keep, 0);
    }
}

fn antigravity(path: &Path, rd: &mut Lines) -> Vec<Task> {
    // brain/<id>/.system_generated/logs/transcript.jsonl
    let conv = path.ancestors().nth(3);
    let id = conv.map(dir_name).unwrap_or_default();
    let root = conv.and_then(Path::parent).and_then(Path::parent);
    // Solo se abre `conversations/<id>.db` si algún paso no trae `model` (registros antiguos).
    let mut fallback: Option<String> = None;
    let mut b = Builder::new(Agent::Antigravity, id.clone());
    let mut first_prompt = None;
    while let Some(line) = rd.next_line() {
        let Ok(step) = serde_json::from_slice::<AgyStep>(line) else { continue };
        let t = step.created_at.as_deref().map_or(0, rfc3339);
        b.at(t);
        match step.kind.as_str() {
            "PLANNER_RESPONSE" => {
                let model = match step.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
                    Some(m) => m,
                    None => fallback.get_or_insert_with(|| {
                        root.and_then(|r| agy_model(&r.join("conversations").join(format!("{id}.db"))))
                            .unwrap_or_else(|| "gemini".into())
                    }),
                };
                b.add(t, model, step.input_tokens, step.cache_read_tokens, step.output_tokens);
                for tool in step.tool_calls.unwrap_or_default() {
                    b.tool(tool.name.as_deref().unwrap_or("tool"));
                }
            },
            "USER_INPUT" if step.source == "USER_EXPLICIT" => {
                b.task().turns += 1;
                if first_prompt.is_none() {
                    first_prompt = step.content.map(|c| c.replace("<USER_REQUEST>", "").replace("</USER_REQUEST>", ""));
                }
            },
            _ => {},
        }
    }
    b.task().title = first_prompt.unwrap_or_default();
    vec![b.finish()]
}

/// Las carpetas y títulos resumidos de las conversaciones de Antigravity, de su
/// `conversation_summaries.db`.
pub fn antigravity_cwds(home: &Path, tasks: &mut [Task]) {
    if !tasks.iter().any(|t| t.agent == Agent::Antigravity) {
        return;
    }
    let mut cwds: HashMap<String, String> = HashMap::new();
    let mut titles: HashMap<String, String> = HashMap::new();
    for app in ["antigravity-cli", "antigravity"] {
        let db = home.join(".gemini").join(app).join("conversation_summaries.db");
        if !db.is_file() {
            continue;
        }
        let uri = format!("file:{}?mode=ro", db.display());
        for row in sqlite(&uri, "select conversation_id as id, workspace_uris as w, title from conversation_summaries")
        {
            let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
            if let Some(w) = row.get("w").and_then(Value::as_str) {
                let first: Option<String> =
                    serde_json::from_str::<Vec<String>>(w).ok().and_then(|v| v.into_iter().next());
                if let Some(dir) = first.as_deref().and_then(|u| u.strip_prefix("file://")) {
                    cwds.insert(id.to_string(), percent_decode(dir));
                }
            }
            if let Some(t) = row.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                titles.insert(id.to_string(), t.to_string());
            }
        }
    }
    for t in tasks.iter_mut().filter(|t| t.agent == Agent::Antigravity) {
        if t.cwd.is_empty() {
            if let Some(c) = cwds.get(&t.id) {
                t.cwd = c.clone();
            }
        }
        if let Some(title) = titles.get(&t.id) {
            t.title = title.clone();
        }
    }
}

fn percent_decode(s: &str) -> String {
    // Byte a byte: tras un `%` suelto puede venir un carácter de varios.
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    while let [first, rest @ ..] = b {
        let escaped = match rest {
            [hi, lo, ..] if *first == b'%' => hex(*hi).zip(hex(*lo)),
            _ => None,
        };
        match escaped {
            Some((hi, lo)) => {
                out.push(hi << 4 | lo);
                b = &rest[2..];
            },
            None => {
                out.push(*first);
                b = rest;
            },
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ───────────────────────── Junie ─────────────────────────

#[derive(Deserialize)]
struct JunieSummary {
    #[serde(rename = "sessionId")]
    id: Option<String>,
    #[serde(rename = "projectDir")]
    dir: Option<String>,
    #[serde(rename = "taskName")]
    title: Option<String>,
}

#[derive(Deserialize)]
struct JunieLine {
    #[serde(rename = "timestampMs")]
    at: Option<u64>,
    event: Option<JunieEvent>,
}

#[derive(Deserialize)]
struct JunieEvent {
    #[serde(rename = "agentEvent")]
    agent: Option<JunieAgentEvent>,
}

#[derive(Deserialize)]
struct JunieAgentEvent {
    #[serde(rename = "modelUsage", default)]
    usage: Vec<JunieUsage>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct JunieUsage {
    model: String,
    cost: f64,
    input_tokens: u64,
    cache_input_tokens: u64,
    cache_create_tokens: u64,
    output_tokens: u64,
}

fn junie(path: &Path, rd: &mut Lines) -> Vec<Task> {
    let Some(dir) = path.parent() else { return Vec::new() };
    let summary: Option<JunieSummary> = read_json(&dir.join("summary.json"));
    let id = summary.as_ref().and_then(|s| s.id.clone()).unwrap_or_else(|| dir_name(dir));
    let mut b = Builder::new(Agent::Junie, id);
    if let Some(s) = summary {
        b.task().cwd = s.dir.unwrap_or_default();
        b.task().title = s.title.unwrap_or_default();
    }
    let mut steps: std::collections::HashSet<String> = std::collections::HashSet::new();
    while let Some(line) = rd.next_line() {
        let t = raw_num(line, b"\"timestampMs\":").map_or(0, |ms| ms / 1000);
        b.at(t);
        if has(line, b"\"LlmResponseMetadataEvent\"") {
            let Ok(l) = serde_json::from_slice::<JunieLine>(line) else { continue };
            let t = l.at.map_or(t, |ms| ms / 1000);
            for u in l.event.and_then(|e| e.agent).map(|a| a.usage).unwrap_or_default() {
                b.add(t, &u.model, u.input_tokens + u.cache_create_tokens, u.cache_input_tokens, u.output_tokens);
                b.task().cost += u.cost;
            }
        } else if has(line, b"\"UserPromptEvent\"") {
            b.task().turns += 1;
        } else if has(line, b"BlockUpdatedEvent\"") {
            // Cada paso se repite con cada cambio de estado: cuenta una vez.
            if let (Some(kind), Some(step)) = (raw_str(line, b"\"kind\":\""), raw_str(line, b"\"stepId\":\"")) {
                if steps.insert(step.to_string()) {
                    b.tool(kind.trim_end_matches("BlockUpdatedEvent"));
                }
            }
        }
    }
    vec![b.finish()]
}

// ───────────────────────── OpenCode ─────────────────────────

/// Lo que devuelve `sqlite3 -json` para la consulta, en solo lectura. Vacío si falla.
fn sqlite(uri: &str, query: &str) -> Vec<HashMap<String, Value>> {
    let out = crate::os::sqlite()
        .args([uri, query])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() && !o.stdout.is_empty() => serde_json::from_slice(&o.stdout).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn opencode(path: &Path, _rd: &mut Lines) -> Vec<Task> {
    let uri = format!("file:{}?mode=ro", path.display());
    let num = |r: &HashMap<String, Value>, k: &str| r.get(k).and_then(Value::as_u64).unwrap_or(0);
    let text = |r: &HashMap<String, Value>, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut tasks: HashMap<String, Builder> = HashMap::new();
    let sessions = sqlite(&uri, "select id, directory as dir, title, parent_id as parent from session_v2");
    for r in &sessions {
        let id = text(r, "id");
        let mut b = Builder::new(Agent::OpenCode, id.clone());
        b.task().cwd = text(r, "dir");
        b.task().title = text(r, "title");
        if !text(r, "parent").is_empty() {
            b.task().subagents = 1;
        }
        tasks.insert(id, b);
    }
    let q = "select session_id as sid, time_created as t, type, \
             json_extract(data,'$.model.id') as model, \
             json_extract(data,'$.tokens.input') as i, json_extract(data,'$.tokens.output') as o, \
             json_extract(data,'$.tokens.reasoning') as r, json_extract(data,'$.tokens.cache.read') as cr, \
             json_extract(data,'$.tokens.cache.write') as cw, json_extract(data,'$.cost') as cost \
             from session_message";
    for r in sqlite(&uri, q) {
        let Some(b) = tasks.get_mut(&text(&r, "sid")) else { continue };
        let t = num(&r, "t") / 1000;
        b.at(t);
        match text(&r, "type").as_str() {
            "user" => b.task().turns += 1,
            "assistant" => {
                let model = text(&r, "model");
                let input = num(&r, "i") + num(&r, "cw");
                b.add(
                    t,
                    if model.is_empty() { "opencode" } else { &model },
                    input,
                    num(&r, "cr"),
                    num(&r, "o") + num(&r, "r"),
                );
                b.task().cost += r.get("cost").and_then(Value::as_f64).unwrap_or(0.0);
            },
            _ => {},
        }
    }
    tasks.into_values().map(Builder::finish).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_turns_add_per_model_without_the_cache() {
        let log = r#"{"timestamp":1794228201,"method":"_x.ai/session/update","params":{"sessionId":"g1","update":{"sessionUpdate":"turn_completed","usage":{"inputTokens":1000,"outputTokens":30,"cachedReadTokens":800,"modelCalls":2,"modelUsage":{"grok-4.7-build":{"inputTokens":1000,"outputTokens":30,"cachedReadTokens":800,"modelCalls":2}}}}}}"#;
        let tasks = grok(Path::new("/nada/g1/updates.jsonl"), &mut Lines::from_bytes(log.as_bytes()));
        let u = tasks[0].uses[0];
        assert_eq!(
            (tasks[0].models[0].as_str(), u.calls, u.input, u.cached, u.output),
            ("grok-4.7-build", 2, 200, 800, 30)
        );
    }

    #[test]
    fn grok_build_reads_each_turn_of_its_usage_file() {
        let usage = r#"{
  "sessionId": "db8ae45d",
  "session": {"inputTokens": 1300, "outputTokens": 50, "cachedReadTokens": 1000, "modelCalls": 3},
  "turns": [
    {"turnNumber": 1, "endedAt": "2026-12-10T10:16:43.184975+00:00", "inputTokens": 300, "outputTokens": 20,
     "cachedReadTokens": 200, "modelCalls": 1, "primaryModelId": "grok-4.7",
     "modelUsage": {"grok-4.7": {"inputTokens": 300, "outputTokens": 20, "cachedReadTokens": 200, "modelCalls": 1}}},
    {"turnNumber": 2, "endedAt": "2026-12-10T10:17:06.451016+00:00", "inputTokens": 1000, "outputTokens": 30,
     "cachedReadTokens": 800, "modelCalls": 2, "primaryModelId": "grok-4.7",
     "modelUsage": {"grok-4.7": {"inputTokens": 1000, "outputTokens": 30, "cachedReadTokens": 800, "modelCalls": 2}}}
  ]
}"#;
        let tasks = grok_build_usage(Path::new("/nada/db8ae45d"), usage.as_bytes());
        let t = &tasks[0];
        assert_eq!(
            (t.agent, t.id.as_str(), t.turns, t.models.as_slice()),
            (Agent::Grok, "db8ae45d", 2, &["grok-4.7".to_string()][..])
        );
        let (calls, input, cached, output) =
            t.uses.iter().fold((0, 0, 0, 0), |a, u| (a.0 + u.calls, a.1 + u.input, a.2 + u.cached, a.3 + u.output));
        assert_eq!((calls, input, cached, output), (3, 300, 1000, 50));
    }

    #[test]
    fn copilot_sums_every_shutdown_and_skips_subagent_prompts() {
        let log = [
            r#"{"type":"session.start","data":{"sessionId":"c1","context":{"cwd":"/Users/x/.copilot/copilot-worktrees/web/rama"}},"timestamp":"2026-07-22T08:33:49.056Z"}"#,
            r#"{"type":"user.message","data":{"content":"hola"},"timestamp":"2026-07-22T08:33:50.000Z"}"#,
            r#"{"type":"user.message","data":{"content":"busca","parentAgentTaskId":"p"},"timestamp":"2026-07-22T08:33:51.000Z"}"#,
            r#"{"type":"tool.execution_start","data":{"toolName":"bash"},"timestamp":"2026-07-22T08:35:01.640Z"}"#,
            r#"{"type":"session.shutdown","data":{"modelMetrics":{"gpt-5.6-sol":{"requests":{"count":3},"usage":{"inputTokens":1000,"outputTokens":10,"cacheReadTokens":900,"cacheWriteTokens":50}}},"codeChanges":{"linesAdded":5,"linesRemoved":1}},"timestamp":"2026-07-22T09:00:00.000Z"}"#,
            r#"{"type":"session.shutdown","data":{"modelMetrics":{"gpt-5.6-sol":{"requests":{"count":1},"usage":{"inputTokens":100,"outputTokens":1,"cacheReadTokens":0}}}},"timestamp":"2026-07-22T09:05:00.000Z"}"#,
        ]
        .join("\n");
        let tasks = copilot(Path::new("/s/c1/events.jsonl"), &mut Lines::from_bytes(log.as_bytes()));
        let t = &tasks[0];
        assert_eq!(
            (t.id.as_str(), t.cwd.as_str(), t.turns, t.title.as_str()),
            ("c1", "/Users/x/.copilot/copilot-worktrees/web", 1, "hola")
        );
        let (calls, input, cached, output) =
            t.uses.iter().fold((0, 0, 0, 0), |a, u| (a.0 + u.calls, a.1 + u.input, a.2 + u.cached, a.3 + u.output));
        assert_eq!((calls, input, cached, output), (4, 200, 900, 11));
        assert_eq!((t.added, t.removed), (5, 1));
    }

    #[test]
    fn antigravity_reads_planner_steps() {
        let log = [
            r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-10-26T15:24:56Z","content":"<USER_REQUEST>\nhaz algo\n</USER_REQUEST>"}"#,
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-10-26T15:25:17Z","model":"gemini-4-neon-medium","input_tokens":2794,"output_tokens":176,"cache_read_tokens":17615,"tool_calls":[{"name":"run_command","args":{}}]}"#,
            r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-10-26T15:26:00Z","input_tokens":100,"output_tokens":20,"cache_read_tokens":0}"#,
        ]
        .join("\n");
        let tasks = antigravity(
            Path::new("/g/brain/a1/.system_generated/logs/transcript.jsonl"),
            &mut Lines::from_bytes(log.as_bytes()),
        );
        let t = &tasks[0];
        assert_eq!((t.id.as_str(), t.turns, t.title.as_str()), ("a1", 1, "haz algo"));
        assert_eq!(t.models, ["gemini-4-neon-medium", "gemini"]);
        assert_eq!((t.uses[0].model, t.uses[0].input, t.uses[0].cached, t.uses[0].output), (0, 2794, 17615, 176));
        assert_eq!((t.uses[1].model, t.uses[1].input, t.uses[1].cached, t.uses[1].output), (1, 100, 0, 20));
        assert_eq!(t.tools, [("run_command".to_string(), 1)]);
    }

    #[test]
    fn decodes_file_uris() {
        assert_eq!(percent_decode("/Users/x/M%C3%BAsica%20nueva"), "/Users/x/Música nueva");
        // Un `%` que no es de una URL, también pegado a un carácter de varios bytes.
        for odd in ["/tmp/%a日本", "/tmp/%日", "/tmp/100%", "/tmp/%4", "/tmp/%+1", "/tmp/%zz"] {
            assert_eq!(percent_decode(odd), odd);
        }
        assert_eq!(percent_decode("%41%"), "A%");
    }
}
