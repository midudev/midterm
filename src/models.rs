//! Modelos disponibles para cada agente en la pantalla de inicio (`crate::home`).
//!
//! Enfoque híbrido:
//! - Los agentes que no tienen subcomando de listado (Claude Code, Codex, Gemini) se
//!   resuelven al instante con sus alias/presets y ficheros de configuración o caché locales.
//! - Los agentes que listan sus modelos desde el CLI (`agy models`, `grok models`,
//!   `copilot help config`, `junie list-models`) leen primero una caché en disco (para abrir al
//!   instante) y se refrescan en segundo plano.

use std::path::{Path, PathBuf};
use std::process::Stdio;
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
        Agent::Copilot => "copilot",
        Agent::Junie => "junie",
        _ => return None,
    };
    Some(config::data_dir().join("models").join(name))
}

/// ¿Este agente obtiene su lista de modelos consultando un subcomando del CLI?
pub fn supports_cli_fetch(agent: Agent) -> bool {
    matches!(agent, Agent::Antigravity | Agent::Grok | Agent::Copilot | Agent::Junie)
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
        Agent::Grok | Agent::Junie => load_cache(agent),
        Agent::Antigravity => agy_menu(load_cache(agent)),
        Agent::Copilot => copilot_menu(load_cache(agent)),
        _ => Vec::new(),
    }
}

/// Consulta al CLI su lista de modelos en segundo plano y actualiza la caché en disco.
pub fn fetch_cli_models(agent: Agent) -> Option<Vec<ModelOption>> {
    let (bin, args): (&str, &[&str]) = match agent {
        Agent::Antigravity => ("agy", &["models"]),
        Agent::Grok => ("grok", &["models"]),
        // Copilot no tiene `models`, pero la ayuda de `config` enumera los valores de `model`.
        Agent::Copilot => ("copilot", &["help", "config"]),
        Agent::Junie => ("junie", &["list-models"]),
        _ => return None,
    };
    let exe = find_bin(bin)?;
    let out = crate::os::command(exe)
        .current_dir(crate::os::neutral_dir())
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
        Agent::Copilot => parse_copilot_config_help(&text),
        Agent::Junie => parse_junie(&text),
        _ => Vec::new(),
    };
    if models.is_empty() {
        return None;
    }
    // De Copilot y Antigravity se guarda el catálogo entero; el menú se recorta al leerlo
    // (`copilot_menu`, `agy_menu`).
    save_cache(agent, &models);
    Some(match agent {
        Agent::Copilot => copilot_menu(models),
        Agent::Antigravity => agy_menu(models),
        _ => models,
    })
}

fn find_bin(bin: &str) -> Option<PathBuf> {
    crate::home::find_bin(&crate::home::bin_dirs(), bin)
}

fn load_cache(agent: Agent) -> Vec<ModelOption> {
    let Some(path) = cache_path(agent) else { return Vec::new() };
    let Ok(s) = std::fs::read_to_string(path) else { return Vec::new() };
    parse_cache(&s)
}

fn save_cache(agent: Agent, models: &[ModelOption]) {
    let Some(path) = cache_path(agent) else { return };
    let mut body = String::new();
    for m in models {
        if !m.id.contains(['\t', '\n', '\r']) && !m.label.contains(['\t', '\n', '\r']) {
            body.push_str(&m.id);
            body.push('\t');
            body.push_str(&m.label);
            body.push('\n');
        }
    }
    let _ = crate::os::write_private_cache(&path, body.as_bytes());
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
/// (versiones antiguas, BYOK, locales…). Estos dos entran siempre; el resto, hasta `MENU_MAX`.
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
    let pinned: Vec<&str> = configured.into_iter().chain(recent).map(str::trim).collect();
    for id in &pinned {
        push_unique(&mut out, id, &copilot_label(id));
    }
    top(&out, &pinned)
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

/// Lo que enseña el menú de Antigravity: solo la familia Gemini 4, con todos sus esfuerzos. Fuera
/// Gemini 3.8 Flash, los Orchestrator y los modelos de otras marcas (Claude, GPT-OSS…). Cada
/// modelo queda en el orden del CLI y sus esfuerzos, de menos a más (`Low` → `XHigh`).
fn agy_menu(catalog: Vec<ModelOption>) -> Vec<ModelOption> {
    let gemini4: Vec<ModelOption> = catalog.into_iter().filter(|m| m.id.starts_with("gemini-4-")).collect();
    let lines: Vec<Line> = gemini4.iter().map(|m| model_line(&m.label)).collect();
    let key = |l: &Line| {
        let first = lines.iter().position(|o| o.words == l.words && o.version == l.version);
        let effort = match l.variant.as_str() {
            "minimal" => 0,
            "low" => 1,
            "medium" => 2,
            "high" => 3,
            "xhigh" => 4,
            "max" => 5,
            _ => 6,
        };
        (first, effort)
    };
    let mut keyed: Vec<_> = lines.iter().map(key).zip(gemini4).collect();
    crate::sort::by_key(&mut keyed, |(k, _)| *k);
    keyed.into_iter().map(|(_, m)| m).collect()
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
        // Grok Build pone primero `default`, que no es un modelo: el marcado con `*` ya lo es.
        if id.is_empty() || id == "default" {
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
        let Line { words, version, .. } = model_line(&m.label);
        (words, std::cmp::Reverse(version))
    });
    out
}

/// Un nombre de modelo troceado: `GPT-6.2 Sol (High)` → línea `["gpt", "sol"]`, versión `[6, 2]`
/// y variante `high` (lo que va entre paréntesis al final: esfuerzo, sabor…).
struct Line {
    words: Vec<String>,
    version: Vec<u32>,
    variant: String,
}

fn model_line(label: &str) -> Line {
    let label = label.trim();
    let (base, variant) = match label.strip_suffix(')').and_then(|s| s.rsplit_once('(')) {
        Some((base, v)) => (base, v.trim().to_lowercase()),
        None => (label, String::new()),
    };
    let mut words = Vec::new();
    let mut version = Vec::new();
    for w in base.split([' ', '-']).filter(|w| !w.is_empty()) {
        // Solo dígitos y puntos: `120B` (GPT-OSS 120B) o `K3` (Kimi K3) son parte del nombre.
        if version.is_empty()
            && w.starts_with(|c: char| c.is_ascii_digit())
            && w.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            version = w.split('.').map(|n| n.parse().unwrap_or(0)).collect();
        } else {
            words.push(w.to_lowercase());
        }
    }
    Line { words, version, variant }
}

/// Cuántos modelos enseña como mucho el selector de la pantalla de inicio.
pub const MENU_MAX: usize = 10;

/// Palabras de las líneas ligeras o de prueba, que ceden el sitio a las principales.
const MINOR_WORDS: &[&str] = &["haiku", "flash", "lite", "mini", "nano", "preview"];

/// Modelos gratuitos, que entran siempre en el menú (ocupan uno de los `MENU_MAX` huecos).
const FREE: &[&str] = &["junie-lite"];

/// Los `MENU_MAX` modelos más importantes de `list`, en el orden en que llegan. Los de `keep` (el
/// elegido, los últimos usados…) y los gratuitos (`FREE`) entran siempre que estén en la lista,
/// aunque se pase del tope.
///
/// De más a menos importante:
/// 1. La versión más nueva de cada línea (`Claude Opus`, `GPT Sol`…), si es de la última
///    generación de su marca y no es ligera (`Haiku`, `Flash`, `Lite`…). Se reparten por turnos
///    entre marcas para que una sola no se quede con todo.
/// 2. Las demás líneas al día (ligeras o de una generación anterior), también por turnos.
/// 3. Versiones anteriores y el resto de variantes (`(Low)`, `(XHigh)`…), en el orden del CLI.
pub fn top(list: &[ModelOption], keep: &[&str]) -> Vec<ModelOption> {
    if list.len() <= MENU_MAX {
        return list.to_vec();
    }
    let mut chosen: Vec<bool> =
        list.iter().map(|m| keep.contains(&m.id.as_str()) || FREE.contains(&m.id.as_str())).collect();
    let mut room = MENU_MAX.saturating_sub(chosen.iter().filter(|&&c| c).count());
    for i in importance_order(list) {
        if room == 0 {
            break;
        }
        if !chosen[i] {
            chosen[i] = true;
            room -= 1;
        }
    }
    list.iter().zip(chosen).filter(|(_, c)| *c).map(|(m, _)| m.clone()).collect()
}

/// Índices de `list` de más a menos importante (ver `top`).
fn importance_order(list: &[ModelOption]) -> Vec<usize> {
    let lines: Vec<Line> = list.iter().map(|m| model_line(&m.label)).collect();
    let brand = |i: usize| lines[i].words.first().map_or("", String::as_str);
    // Variante preferida de cada línea y versión: sin variante o `high`, luego `medium`, luego la
    // primera que dé el CLI.
    let variant_rank = |l: &Line| match l.variant.as_str() {
        "" | "high" => 0,
        "medium" => 1,
        _ => 2,
    };
    let mut tiers: [Vec<usize>; 3] = Default::default();
    for (i, l) in lines.iter().enumerate() {
        let same_line = || lines.iter().enumerate().filter(|(_, o)| o.words == l.words);
        let newest = same_line().all(|(_, o)| o.version <= l.version);
        let preferred = same_line()
            .filter(|(_, o)| o.version == l.version)
            .min_by_key(|&(j, o)| (variant_rank(o), j))
            .is_some_and(|(j, _)| j == i);
        let brand_gen = lines
            .iter()
            .enumerate()
            .filter(|&(j, _)| brand(j) == brand(i))
            .filter_map(|(_, o)| o.version.first())
            .max();
        let current_gen = l.version.first().is_none_or(|g| Some(g) == brand_gen);
        let minor = l.words.iter().any(|w| MINOR_WORDS.contains(&w.as_str()));
        let tier = match (newest && preferred, current_gen && !minor) {
            (false, _) => 2,
            (true, false) => 1,
            (true, true) => 0,
        };
        tiers[tier].push(i);
    }
    let [main, rest, old] = tiers;
    let mut out = Vec::with_capacity(list.len());
    for tier in [main, rest] {
        // Por marcas, en el orden en que aparecen; dentro de cada una, de la versión más alta a
        // la más baja y, a igualdad, en el orden del CLI.
        let mut brands: Vec<Vec<usize>> = Vec::new();
        for i in tier {
            match brands.iter_mut().find(|b| brand(b[0]) == brand(i)) {
                Some(b) => b.push(i),
                None => brands.push(vec![i]),
            }
        }
        for b in &mut brands {
            crate::sort::by_key(b, |&i| (std::cmp::Reverse(lines[i].version.clone()), i));
        }
        let rounds = brands.iter().map(Vec::len).max().unwrap_or(0);
        for r in 0..rounds {
            out.extend(brands.iter().filter_map(|b| b.get(r)));
        }
    }
    out.extend(old);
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
        let out = "You are logged in with grok.com.\n\nAvailable models:\n  - default\n  - grok-4.7\n  * grok-4.7-build-fast (default)\n  - grok-4.6\n";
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

    fn labels(list: &[ModelOption]) -> Vec<&str> {
        list.iter().map(|m| m.label.as_str()).collect()
    }

    #[test]
    fn top_keeps_newest_main_lines_shared_between_brands() {
        let json = r#"{"models": [
            {"id": "gemini-3-flash-preview", "displayName": "Gemini 3 Flash Preview"},
            {"id": "grok-4.6", "displayName": "Grok 4.6"},
            {"id": "grok-4.7", "displayName": "Grok 4.7"},
            {"id": "claude-sonnet-5-5", "displayName": "Claude Sonnet 5.5"},
            {"id": "claude-haiku-5-5", "displayName": "Claude Haiku 5.5"},
            {"id": "claude-opus-4-8", "displayName": "Claude Opus 4.8"},
            {"id": "claude-opus-5-5", "displayName": "Claude Opus 5.5"},
            {"id": "claude-fable-5-2", "displayName": "Claude Fable 5.2"},
            {"id": "gpt-5.5", "displayName": "GPT-5.5"},
            {"id": "gpt-6.2-astra", "displayName": "GPT-6.2 Astra"},
            {"id": "gpt-6-luna", "displayName": "GPT-6 Luna"},
            {"id": "gpt-6.2-sol", "displayName": "GPT-6.2 Sol"},
            {"id": "gpt-6.1-terra", "displayName": "GPT-6.1 Terra"},
            {"id": "gemini-3.8-flash", "displayName": "Gemini 3.8 Flash"},
            {"id": "gemini-4-argon", "displayName": "Gemini 4 Argon"},
            {"id": "gemini-4-carbon", "displayName": "Gemini 4 Carbon"},
            {"id": "gemini-4-hydrogen", "displayName": "Gemini 4 Hydrogen"},
            {"id": "gemini-4-neon", "displayName": "Gemini 4 Neon"},
            {"id": "junie-lite", "displayName": "Junie Lite"}
        ]}"#;
        let all = parse_junie(json);
        // Junie Lite es gratis y entra siempre, aunque sea ligera.
        assert_eq!(
            labels(&top(&all, &[])),
            [
                "Claude Fable 5.2",
                "Claude Opus 5.5",
                "Claude Sonnet 5.5",
                "Gemini 4 Argon",
                "Gemini 4 Carbon",
                "Gemini 4 Hydrogen",
                "GPT-6.2 Astra",
                "GPT-6.2 Sol",
                "Grok 4.7",
                "Junie Lite",
            ]
        );
        // El modelo elegido entra aunque sea antiguo, y desplaza al último de los demás.
        let kept = top(&all, &["claude-opus-4-8"]);
        assert_eq!(kept.len(), MENU_MAX);
        assert!(labels(&kept).contains(&"Claude Opus 4.8"));
        assert!(labels(&kept).contains(&"Junie Lite"));
        assert!(!labels(&kept).contains(&"Gemini 4 Hydrogen"));
    }

    #[test]
    fn top_takes_one_effort_per_line_first() {
        let out = "gemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
            gemini-4-neon-low\tGemini 4 Neon (Low)\ngemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n\
            gemini-4-carbon-high\tGemini 4 Carbon (High)\ngemini-4-carbon-low\tGemini 4 Carbon (Low)\n\
            gemini-pro-orchestrator-neon\tOrchestrator (Neon)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\n\
            gemini-3.8-flash-high\tGemini 3.8 Flash (High)\ngemini-3.8-flash-low\tGemini 3.8 Flash (Low)\n\
            claude-opus-5-5-low\tClaude Opus 5.5 (Low)\nclaude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
            claude-opus-5-5-high\tClaude Opus 5.5 (High)\ngpt-oss-120b-medium\tGPT-OSS 120B (Medium)\n";
        // Primero una variante de cada línea (`High`, o la primera); luego el resto, en el orden del
        // CLI, hasta llenar: se quedan fuera la segunda Orchestrator, Flash (Low) y Opus (Low/Medium).
        assert_eq!(
            labels(&top(&parse_agy(out), &[])),
            [
                "Gemini 4 Neon (High)",
                "Gemini 4 Neon (XHigh)",
                "Gemini 4 Neon (Low)",
                "Gemini 4 Carbon (Medium)",
                "Gemini 4 Carbon (High)",
                "Gemini 4 Carbon (Low)",
                "Orchestrator (Neon)",
                "Gemini 3.8 Flash (High)",
                "Claude Opus 5.5 (High)",
                "GPT-OSS 120B (Medium)",
            ]
        );
    }

    #[test]
    fn agy_menu_keeps_only_gemini_4_with_every_effort() {
        let out = "gemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\n\
            gemini-4-neon-medium\tGemini 4 Neon (Medium)\ngemini-4-neon-low\tGemini 4 Neon (Low)\n\
            gemini-4-carbon-medium\tGemini 4 Carbon (Medium)\ngemini-4-carbon-high\tGemini 4 Carbon (High)\n\
            gemini-4-carbon-low\tGemini 4 Carbon (Low)\ngemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
            gemini-3.8-flash-high\tGemini 3.8 Flash (High)\nclaude-opus-5-5-high\tClaude Opus 5.5 (High)\n\
            gpt-oss-120b-medium\tGPT-OSS 120B (Medium)\n";
        assert_eq!(
            labels(&agy_menu(parse_agy(out))),
            [
                "Gemini 4 Neon (Low)",
                "Gemini 4 Neon (Medium)",
                "Gemini 4 Neon (High)",
                "Gemini 4 Neon (XHigh)",
                "Gemini 4 Carbon (Low)",
                "Gemini 4 Carbon (Medium)",
                "Gemini 4 Carbon (High)",
            ]
        );
    }

    #[test]
    fn top_leaves_short_lists_alone() {
        let list: Vec<_> = (1..=MENU_MAX).map(|i| ModelOption::new(format!("m-{i}"), format!("M {i}"))).collect();
        assert_eq!(top(&list, &[]), list);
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
            "claude-sonnet-5.5",
            "claude-sonnet-5",
            "claude-fable-5.2",
            "claude-fable-5",
            "claude-opus-5.5",
            "claude-opus-4.8-fast",
            "claude-sonnet-4.6",
            "gpt-6.2-sol",
            "gpt-6.2-astra",
            "gpt-6.1-terra",
            "gpt-6-luna",
            "gpt-5.3-codex",
            "mai-code-1.1-flash",
            "gemini-4-carbon",
            "gemini-3.8-flash",
            "grok-4.7",
            "grok-4.6",
            "kimi-k3",
        ];
        let catalog = ids.iter().map(|id| ModelOption::new(*id, *id)).collect();
        let kept: Vec<String> = latest_per_family(catalog).into_iter().map(|m| m.id).collect();
        assert_eq!(
            kept,
            [
                "claude-sonnet-5.5",
                "claude-fable-5.2",
                "claude-opus-5.5",
                "gpt-6.2-sol",
                "gpt-6.2-astra",
                "mai-code-1.1-flash",
                "gemini-4-carbon",
                "grok-4.7",
                "kimi-k3",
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
