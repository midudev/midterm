//! Modelos disponibles para cada agente en la pantalla de inicio (`crate::home`).
//!
//! Enfoque híbrido:
//! - Los agentes que no tienen subcomando de listado (Claude Code, Codex, Gemini) se
//!   resuelven al instante con sus alias/presets y ficheros de configuración o caché locales.
//! - Los agentes que listan sus modelos desde el CLI (`agy models`, `grok models`,
//!   `cursor-agent models`, `copilot help config`, `junie list-models`) leen primero una caché en disco (para abrir al
//!   instante) y se refrescan en segundo plano.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::agents::Agent;
use crate::config;

/// Una opción del selector de modelos de la pantalla de inicio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelOption {
    /// Identificador exacto que se pasa al CLI (`--model`).
    pub id: String,
    /// Nombre legible que se enseña en el menú y en el chip.
    pub label: String,
}

impl ModelOption {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into() }
    }
}

/// Tiempo durante el que se reutiliza la caché de modelos en disco sin relanzar el CLI.
const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);

fn cache_path(agent: Agent) -> Option<PathBuf> {
    let name = match agent {
        Agent::Antigravity => "agy",
        Agent::Grok => "grok",
        Agent::Cursor => "cursor-agent",
        Agent::Copilot => "copilot",
        Agent::Junie => "junie",
        _ => return None,
    };
    Some(config::data_dir().join("models").join(name))
}

/// ¿Este agente obtiene su lista de modelos consultando un subcomando del CLI?
pub fn supports_cli_fetch(agent: Agent) -> bool {
    matches!(agent, Agent::Antigravity | Agent::Grok | Agent::Cursor | Agent::Copilot | Agent::Junie)
}

/// true si ya tenemos una caché en disco reciente para `agent`.
pub fn cache_is_fresh(agent: Agent) -> bool {
    let Some(path) = cache_path(agent) else { return true };
    let Ok(meta) = std::fs::metadata(path) else { return false };
    let Ok(mtime) = meta.modified() else { return false };
    SystemTime::now().duration_since(mtime).is_ok_and(|age| age < CACHE_TTL)
}

/// Modelos disponibles al instante (sin lanzar subprocesos): presets, ficheros locales o caché.
pub fn instant_models(agent: Agent) -> Vec<ModelOption> {
    match agent {
        Agent::Claude => claude_models(),
        Agent::Codex => codex_models(),
        Agent::Gemini => gemini_models(),
        Agent::Antigravity | Agent::Grok | Agent::Cursor | Agent::Junie => load_cache(agent),
        Agent::Copilot => copilot_menu(load_cache(agent)),
        _ => Vec::new(),
    }
}

/// Consulta al CLI su lista de modelos en segundo plano y actualiza la caché en disco.
pub fn fetch_cli_models(agent: Agent) -> Option<Vec<ModelOption>> {
    let (bin, args): (&str, &[&str]) = match agent {
        Agent::Antigravity => ("agy", &["models"]),
        Agent::Grok => ("grok", &["models"]),
        Agent::Cursor => ("cursor-agent", &["models"]),
        // Copilot no tiene `models`, pero la ayuda de `config` enumera los valores de `model`.
        Agent::Copilot => ("copilot", &["help", "config"]),
        Agent::Junie => ("junie", &["list-models"]),
        _ => return None,
    };
    let exe = find_bin(bin);
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let models = match agent {
        Agent::Antigravity => parse_agy(&text),
        Agent::Grok => parse_grok(&text),
        Agent::Cursor => parse_cursor(&text),
        Agent::Copilot => parse_copilot_config_help(&text),
        Agent::Junie => parse_junie(&text),
        _ => Vec::new(),
    };
    if models.is_empty() {
        return None;
    }
    // De Copilot se guarda el catálogo entero; el menú se recorta al leerlo (`copilot_menu`).
    save_cache(agent, &models);
    Some(if agent == Agent::Copilot { copilot_menu(models) } else { models })
}

fn find_bin(bin: &str) -> PathBuf {
    for dir in crate::home::bin_dirs() {
        let p = dir.join(bin);
        if crate::home::is_exec(&p) {
            return p;
        }
    }
    PathBuf::from(bin)
}

fn load_cache(agent: Agent) -> Vec<ModelOption> {
    let Some(path) = cache_path(agent) else { return Vec::new() };
    let Ok(s) = std::fs::read_to_string(path) else { return Vec::new() };
    parse_cache(&s)
}

fn save_cache(agent: Agent, models: &[ModelOption]) {
    let Some(path) = cache_path(agent) else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut body = String::new();
    for m in models {
        if !m.id.contains(['\t', '\n', '\r']) && !m.label.contains(['\t', '\n', '\r']) {
            body.push_str(&m.id);
            body.push('\t');
            body.push_str(&m.label);
            body.push('\n');
        }
    }
    let _ = std::fs::write(path, body);
}

fn parse_cache(s: &str) -> Vec<ModelOption> {
    s.lines()
        .filter_map(|line| {
            let (id, label) = line.split_once('\t')?;
            let (id, label) = (id.trim(), label.trim());
            (!id.is_empty() && !label.is_empty()).then(|| ModelOption::new(id, label))
        })
        .collect()
}

fn push_unique(out: &mut Vec<ModelOption>, id: &str, label: &str) {
    let id = id.trim();
    if id.is_empty() || out.iter().any(|m| m.id == id) {
        return;
    }
    let label = label.trim();
    out.push(ModelOption::new(id, if label.is_empty() { id } else { label }));
}

// ───────────────────────── Fuentes locales / presets ─────────────────────────

fn claude_models() -> Vec<ModelOption> {
    let mut out = vec![
        ModelOption::new("opus", "Opus"),
        ModelOption::new("sonnet", "Sonnet"),
        ModelOption::new("haiku", "Haiku"),
        ModelOption::new("opus[1m]", "Opus 1M"),
        ModelOption::new("sonnet[1m]", "Sonnet 1M"),
    ];
    let path = config::home_dir().join(".claude/settings.json");
    if let Some(m) = json_string_at(&path, &["model"]) {
        push_unique(&mut out, &m, &m);
    }
    out
}

fn codex_models() -> Vec<ModelOption> {
    let home = config::home_dir();
    let mut out = std::fs::read_to_string(home.join(".codex/models_cache.json"))
        .ok()
        .map(|s| parse_codex_cache(&s))
        .unwrap_or_default();
    if let Ok(s) = std::fs::read_to_string(home.join(".codex/config.toml")) {
        if let Ok(v) = s.parse::<toml::Value>() {
            if let Some(m) = v.get("model").and_then(toml::Value::as_str) {
                push_unique(&mut out, m, m);
            }
        }
    }
    if out.is_empty() {
        out.push(ModelOption::new("gpt-5.3-codex", "GPT-5.3 Codex"));
        out.push(ModelOption::new("o3", "o3"));
    }
    out
}

fn parse_codex_cache(s: &str) -> Vec<ModelOption> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return Vec::new() };
    let Some(arr) = v.get("models").and_then(serde_json::Value::as_array) else { return Vec::new() };
    let mut rows: Vec<(i64, ModelOption)> = Vec::new();
    for item in arr {
        let vis = item.get("visibility").and_then(serde_json::Value::as_str);
        if matches!(vis, Some(v) if v != "list") {
            continue;
        }
        let Some(slug) = item.get("slug").and_then(serde_json::Value::as_str) else { continue };
        let label = item.get("display_name").and_then(serde_json::Value::as_str).unwrap_or(slug);
        let prio = item.get("priority").and_then(serde_json::Value::as_i64).unwrap_or(i64::MAX);
        rows.push((prio, ModelOption::new(slug, label)));
    }
    crate::sort::by_key(&mut rows, |(p, _)| *p);
    let mut out = Vec::new();
    for (_, m) in rows {
        push_unique(&mut out, &m.id, &m.label);
    }
    out
}

fn gemini_models() -> Vec<ModelOption> {
    let mut out = Vec::new();
    let path = config::home_dir().join(".gemini/settings.json");
    if let Some(m) = json_string_at(&path, &["model", "name"]).or_else(|| json_string_at(&path, &["model"])) {
        push_unique(&mut out, &m, &m);
    }
    push_unique(&mut out, "gemini-2.5-pro", "Gemini 2.5 Pro");
    push_unique(&mut out, "gemini-2.5-flash", "Gemini 2.5 Flash");
    out
}

/// Menú de Copilot a partir de su catálogo (unos 30 modelos): `auto`, lo más reciente de cada
/// familia y, al final, el modelo configurado y los últimos usados si se han quedado fuera
/// (versiones antiguas, BYOK, locales…).
fn copilot_menu(catalog: Vec<ModelOption>) -> Vec<ModelOption> {
    let mut out = vec![ModelOption::new("auto", "Auto")];
    for m in latest_per_family(catalog) {
        push_unique(&mut out, &m.id, &m.label);
    }
    // El ajuste vive en settings.json; las versiones antiguas lo guardaban en config.json, que
    // empieza con comentarios `//` y guarda también los últimos modelos elegidos con /model.
    let dir = config::home_dir().join(".copilot");
    let read = |name: &str| -> Option<serde_json::Value> {
        let s = std::fs::read_to_string(dir.join(name)).ok()?;
        let body: String = s.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
        serde_json::from_str(&body).ok()
    };
    let (settings, cfg) = (read("settings.json"), read("config.json"));
    let configured = [&settings, &cfg].into_iter().flatten().find_map(|v| v.get("model")?.as_str());
    let recent = cfg
        .as_ref()
        .and_then(|v| v.get("recentModelIds")?.as_array())
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str);
    for id in configured.into_iter().chain(recent) {
        push_unique(&mut out, id, &copilot_label(id.trim()));
    }
    out
}

/// Deja solo la versión más alta de cada familia, conservando el orden del catálogo. La familia
/// es lo que va antes del primer trozo numérico: `gpt-6.2-sol` y `gpt-6.2-astra` (familia `gpt`,
/// 6.2) desplazan a `gpt-6.1-terra` y `gpt-5.3-codex`. Sin número, cada id es su propia familia.
fn latest_per_family(models: Vec<ModelOption>) -> Vec<ModelOption> {
    fn key(id: &str) -> (String, Vec<u32>) {
        let parts: Vec<&str> = id.split('-').collect();
        match parts.iter().position(|p| p.starts_with(|c: char| c.is_ascii_digit())) {
            Some(i) => (parts[..i].join("-"), parts[i].split('.').map(|n| n.parse().unwrap_or(0)).collect()),
            None => (id.to_string(), Vec::new()),
        }
    }
    let keys: Vec<_> = models.iter().map(|m| key(&m.id)).collect();
    models
        .into_iter()
        .zip(&keys)
        .filter(|(_, (fam, ver))| keys.iter().all(|(f, v)| f != fam || v <= ver))
        .map(|(m, _)| m)
        .collect()
}

/// Nombre legible a partir del id de Copilot: `gpt-6.2-sol` → `GPT-6.2 Sol`,
/// `claude-opus-4.8-fast` → `Claude Opus 4.8 Fast`.
fn copilot_label(id: &str) -> String {
    let mut out = String::new();
    let mut prev_gpt = false;
    for part in id.split('-').filter(|p| !p.is_empty()) {
        let word = match part {
            "gpt" | "mai" => part.to_ascii_uppercase(),
            _ => {
                let mut c = part.chars();
                c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
            },
        };
        if !out.is_empty() {
            out.push(if prev_gpt { '-' } else { ' ' });
        }
        prev_gpt = word == "GPT";
        out.push_str(&word);
    }
    out
}

fn json_string_at(path: &Path, keys: &[&str]) -> Option<String> {
    let s = std::fs::read_to_string(path).ok()?;
    let mut v: serde_json::Value = serde_json::from_str(&s).ok()?;
    for k in keys {
        v = v.get(*k)?.clone();
    }
    v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

// ───────────────────────── Parsers de CLI ─────────────────────────

/// `agy models`: líneas `id\tNombre legible`.
fn parse_agy(s: &str) -> Vec<ModelOption> {
    let mut out = Vec::new();
    for line in s.lines() {
        let Some((id, label)) = line.split_once('\t') else { continue };
        let (id, label) = (id.trim(), label.trim());
        if id.is_empty() || id.contains(char::is_whitespace) {
            continue;
        }
        push_unique(&mut out, id, label);
    }
    out
}

/// `grok models`:
/// ```text
/// Available models:
///   - grok-4.7
///   * grok-4.7-build-fast (default)
/// ```
fn parse_grok(s: &str) -> Vec<ModelOption> {
    let mut out = Vec::new();
    for line in s.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) else { continue };
        let id = rest.split_whitespace().next().unwrap_or("");
        if id.is_empty() {
            continue;
        }
        push_unique(&mut out, id, id);
    }
    out
}

/// `copilot help config`: los valores entre comillas que siguen a la clave `model`.
/// ```text
///   `model`: AI model to use for Copilot CLI, …
///     - "claude-sonnet-5.5"
///     - "gpt-6.2-sol"
///
///   `contextTier`: …
/// ```
fn parse_copilot_config_help(s: &str) -> Vec<ModelOption> {
    let mut out = Vec::new();
    let mut lines = s.lines().skip_while(|l| !l.trim_start().starts_with("`model`:"));
    lines.next();
    for line in lines {
        let t = line.trim();
        if t.is_empty() || t.starts_with('`') {
            break;
        }
        let Some(id) = t.strip_prefix("- \"").and_then(|r| r.strip_suffix('"')) else { continue };
        if !id.is_empty() && !id.contains(char::is_whitespace) {
            push_unique(&mut out, id, &copilot_label(id));
        }
    }
    out
}

/// `junie list-models`: `{"models": [{"id": "claude-opus-5-5", "displayName": "Claude Opus 5.5"}, …]}`.
/// El CLI los da revueltos; se agrupan por marca y línea (`Claude Opus`, `GPT Sol`…) y, dentro de
/// cada línea, del más nuevo al más viejo.
fn parse_junie(s: &str) -> Vec<ModelOption> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return Vec::new() };
    let Some(arr) = v.get("models").and_then(serde_json::Value::as_array) else { return Vec::new() };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item.get("id").and_then(serde_json::Value::as_str) else { continue };
        if id.contains(char::is_whitespace) {
            continue;
        }
        let label = item.get("displayName").and_then(serde_json::Value::as_str).unwrap_or(id);
        push_unique(&mut out, id, label);
    }
    crate::sort::by_cached_key(&mut out, |m| {
        let (line, version) = model_line(&m.label);
        (line, std::cmp::Reverse(version))
    });
    out
}

/// `GPT-6.2 Sol` → (`["gpt", "sol"]`, `[6, 2]`): las palabras sin la versión y la versión.
fn model_line(label: &str) -> (Vec<String>, Vec<u32>) {
    let mut words = Vec::new();
    let mut version = Vec::new();
    for w in label.split([' ', '-']).filter(|w| !w.is_empty()) {
        if version.is_empty() && w.starts_with(|c: char| c.is_ascii_digit()) {
            version = w.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        } else {
            words.push(w.to_lowercase());
        }
    }
    (words, version)
}

/// `cursor-agent models`: líneas `id - Nombre legible (default)` o `id`.
fn parse_cursor(s: &str) -> Vec<ModelOption> {
    let mut out = Vec::new();
    for line in s.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with("Available")
            || t.starts_with("Error:")
            || t.starts_with("Loading")
            || t.starts_with("Tip:")
        {
            continue;
        }
        let t = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).unwrap_or(t).trim();
        if let Some((id, label)) = t.split_once(" - ") {
            let id = id.trim();
            if !id.is_empty() && !id.contains(char::is_whitespace) {
                let label = label.trim().trim_end_matches("(default)").trim_end_matches("(current)").trim();
                push_unique(&mut out, id, label);
            }
        } else if !t.contains(char::is_whitespace) {
            push_unique(&mut out, t, t);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_agy_models_output() {
        let out = "Fetching available models...\ngemini-4-neon-medium\tGemini 4 Neon (Medium)\nclaude-opus-5-5-high\tClaude Opus 5.5 (High)\n";
        assert_eq!(
            parse_agy(out),
            vec![
                ModelOption::new("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
                ModelOption::new("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
            ]
        );
    }

    #[test]
    fn parses_grok_models_output() {
        let out = "You are logged in with grok.com.\n\nAvailable models:\n  - grok-4.7\n  * grok-4.7-build-fast (default)\n  - grok-4.6\n";
        assert_eq!(
            parse_grok(out),
            vec![
                ModelOption::new("grok-4.7", "grok-4.7"),
                ModelOption::new("grok-4.7-build-fast", "grok-4.7-build-fast"),
                ModelOption::new("grok-4.6", "grok-4.6"),
            ]
        );
    }

    #[test]
    fn parses_junie_list_models_grouped_newest_first() {
        let json = r#"{"models": [
            {"id": "gpt-5.6-sol", "displayName": "GPT-5.6 Sol"},
            {"id": "claude-opus-4-8", "displayName": "Claude Opus 4.8"},
            {"id": "gpt-6.2-sol", "displayName": "GPT-6.2 Sol"},
            {"id": "claude-opus-5-5", "displayName": "Claude Opus 5.5"},
            {"id": "claude-fable-5-2", "displayName": "Claude Fable 5.2"},
            {"id": "gpt-5.5", "displayName": "GPT-5.5"},
            {"id": "gpt-5.2-2025-12-11", "displayName": "GPT-5.2"}
        ], "default": "gpt-6.1-terra"}"#;
        let ids: Vec<_> = parse_junie(json).into_iter().map(|m| m.id).collect();
        assert_eq!(
            ids,
            [
                "claude-fable-5-2",
                "claude-opus-5-5",
                "claude-opus-4-8",
                "gpt-5.5",
                "gpt-5.2-2025-12-11",
                "gpt-6.2-sol",
                "gpt-5.6-sol",
            ]
        );
    }

    #[test]
    fn parses_cursor_models_output() {
        let out = "Available models:\nsonnet-4-thinking - Claude 4 Sonnet Thinking (default)\ngpt-5 - GPT-5\n";
        assert_eq!(
            parse_cursor(out),
            vec![
                ModelOption::new("sonnet-4-thinking", "Claude 4 Sonnet Thinking"),
                ModelOption::new("gpt-5", "GPT-5"),
            ]
        );
    }

    #[test]
    fn parses_copilot_config_help() {
        let out = "  `logLevel`: …\n    - Change it in the /settings dialog\n\n  `model`: AI model to use.\n    - \"claude-sonnet-5.5\"\n    - \"gpt-6.2-sol\"\n    - \"mai-code-1.1-flash\"\n\n  `contextTier`: tier\n    - \"default\"\n";
        assert_eq!(
            parse_copilot_config_help(out),
            vec![
                ModelOption::new("claude-sonnet-5.5", "Claude Sonnet 5.5"),
                ModelOption::new("gpt-6.2-sol", "GPT-6.2 Sol"),
                ModelOption::new("mai-code-1.1-flash", "MAI Code 1.1 Flash"),
            ]
        );
    }

    #[test]
    fn keeps_latest_copilot_model_per_family() {
        let ids = [
            "claude-sonnet-5.5", "claude-sonnet-5", "claude-fable-5.2", "claude-fable-5", "claude-opus-5.5",
            "claude-opus-4.8-fast", "claude-sonnet-4.6", "gpt-6.2-sol", "gpt-6.2-astra", "gpt-6.1-terra",
            "gpt-6-luna", "gpt-5.3-codex", "mai-code-1.1-flash", "gemini-4-carbon", "gemini-3.8-flash",
            "grok-4.7", "grok-4.6", "kimi-k3",
        ];
        let catalog = ids.iter().map(|id| ModelOption::new(*id, *id)).collect();
        let kept: Vec<String> = latest_per_family(catalog).into_iter().map(|m| m.id).collect();
        assert_eq!(
            kept,
            [
                "claude-sonnet-5.5", "claude-fable-5.2", "claude-opus-5.5", "gpt-6.2-sol", "gpt-6.2-astra",
                "mai-code-1.1-flash", "gemini-4-carbon", "grok-4.7", "kimi-k3",
            ]
        );
    }

    #[test]
    fn labels_copilot_ids() {
        assert_eq!(copilot_label("claude-opus-4.8-fast"), "Claude Opus 4.8 Fast");
        assert_eq!(copilot_label("gpt-5.3-codex"), "GPT-5.3 Codex");
        assert_eq!(copilot_label("kimi-k3"), "Kimi K3");
    }

    #[test]
    fn parses_codex_models_cache_sorted_and_visible() {
        let json = r#"{
            "models": [
                {"slug": "gpt-hidden", "display_name": "Hidden", "visibility": "hide", "priority": 0},
                {"slug": "gpt-b", "display_name": "GPT B", "visibility": "list", "priority": 5},
                {"slug": "gpt-a", "display_name": "GPT A", "visibility": "list", "priority": 1}
            ]
        }"#;
        assert_eq!(
            parse_codex_cache(json),
            vec![ModelOption::new("gpt-a", "GPT A"), ModelOption::new("gpt-b", "GPT B")]
        );
    }

    #[test]
    fn parses_disk_cache() {
        assert_eq!(
            parse_cache("a\tAlpha\n\nb\tBeta\n"),
            vec![ModelOption::new("a", "Alpha"), ModelOption::new("b", "Beta")]
        );
    }
}
