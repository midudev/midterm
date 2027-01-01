//! Lo leído, resumido para un periodo (y, si se elige, un solo agente): lo que enseña la vista.

use std::collections::HashMap;
use std::path::PathBuf;

use super::{Task, Use};
use crate::agents::Agent;

const DAY: u64 = 86_400;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Period {
    Week,
    Month,
    Quarter,
    All,
}

impl Period {
    pub const ALL: [Period; 4] = [Period::Week, Period::Month, Period::Quarter, Period::All];

    /// Días que abarca (contando hoy).
    pub fn days(self) -> Option<u64> {
        match self {
            Period::Week => Some(7),
            Period::Month => Some(30),
            Period::Quarter => Some(90),
            Period::All => None,
        }
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub calls: u64,
}

impl Tokens {
    fn add(&mut self, u: &Use) {
        self.input += u.input;
        self.cached += u.cached;
        self.output += u.output;
        self.calls += u64::from(u.calls);
    }

    fn plus(&mut self, o: &Tokens) {
        self.input += o.input;
        self.cached += o.cached;
        self.output += o.output;
        self.calls += o.calls;
    }

    /// Toda la entrada: la nueva y la de la caché.
    pub fn input_total(&self) -> u64 {
        self.input + self.cached
    }

    pub fn total(&self) -> u64 {
        self.input_total() + self.output
    }

    /// Parte de la entrada que vino de la caché (0–1).
    pub fn cache_share(&self) -> f64 {
        match self.input_total() {
            0 => 0.0,
            n => self.cached as f64 / n as f64,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Day {
    /// Medianoche (hora local) en segundos desde 1970.
    pub start: u64,
    pub tokens: Tokens,
    /// Segundos de agente (dos agentes a la vez durante una hora cuentan dos horas).
    pub secs: u64,
    pub tasks: u32,
}

#[derive(Clone, Debug)]
pub struct ModelRow {
    pub name: String,
    pub family: Family,
    pub tokens: Tokens,
    pub tasks: u32,
}

#[derive(Clone, Debug)]
pub struct AgentRow {
    pub agent: Agent,
    pub tokens: Tokens,
    pub tasks: u32,
    pub turns: u64,
    pub secs: u64,
}

#[derive(Clone, Debug)]
pub struct ProjectRow {
    pub name: String,
    /// Carpeta del proyecto en disco (si existe), para poder abrirlo en una pestaña nueva.
    pub path: Option<PathBuf>,
    pub tokens: Tokens,
    pub tasks: u32,
    pub secs: u64,
}

#[derive(Clone, Debug)]
pub struct TaskRow {
    pub agent: Agent,
    pub title: String,
    pub project: String,
    pub model: String,
    pub model_family: Family,
    pub tokens: Tokens,
    pub secs: u64,
    pub turns: u32,
    pub start: u64,
    pub cost: f64,
}

/// De qué casa es un modelo: da su icono y el color de su barra.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Family {
    Anthropic,
    OpenAi,
    Google,
    Xai,
    DeepSeek,
    Qwen,
    Mistral,
    Moonshot,
    Meta,
    MiniMax,
    Other,
}

impl Family {
    #[cfg(test)]
    pub const ALL: [Family; 11] = [
        Family::Anthropic,
        Family::OpenAi,
        Family::Google,
        Family::Xai,
        Family::DeepSeek,
        Family::Qwen,
        Family::Mistral,
        Family::Moonshot,
        Family::Meta,
        Family::MiniMax,
        Family::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Family::Anthropic => "Anthropic",
            Family::OpenAi => "OpenAI",
            Family::Google => "Google",
            Family::Xai => "xAI",
            Family::DeepSeek => "DeepSeek",
            Family::Qwen => "Qwen",
            Family::Mistral => "Mistral",
            Family::Moonshot => "Moonshot",
            Family::Meta => "Meta",
            Family::MiniMax => "MiniMax",
            Family::Other => "",
        }
    }

    /// Clave para la caché de glifos (mismo esquema que `Agent::cache_key`).
    pub fn cache_key(self, size: u32) -> char {
        char::from_u32(0x10_0000 + self as u32 * 0x800 + size.min(0x7FF)).unwrap_or('\u{10_0000}')
    }
}

/// Totales del periodo inmediatamente anterior (para calcular la variación en las cifras).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Prev {
    pub input: u64,
    pub output: u64,
    pub tasks: u32,
    pub secs: u64,
}

impl Prev {
    pub fn any(&self) -> bool {
        self.input > 0 || self.output > 0 || self.tasks > 0 || self.secs > 0
    }
}

#[derive(Debug, Default)]
pub struct Summary {
    pub from: u64,
    pub tokens: Tokens,
    pub tasks: u32,
    pub turns: u64,
    /// Tiempo de agente, sumando los que trabajan a la vez.
    pub secs: u64,
    /// Tiempo con algún agente trabajando.
    pub wall: u64,
    pub days: Vec<Day>,
    /// Segundos de agente por día de la semana (lunes primero) y hora local.
    pub heat: [[u64; 24]; 7],
    pub models: Vec<ModelRow>,
    /// Tokens repartidos por empresa/proveedor, de mayor a menor.
    pub families: Vec<(Family, Tokens)>,
    pub agents: Vec<AgentRow>,
    pub projects: Vec<ProjectRow>,
    pub top: Vec<TaskRow>,
    pub tools: Vec<(String, u64)>,
    pub tool_calls: u64,
    pub tool_errors: u64,
    pub compactions: u64,
    pub subagents: u64,
    pub added: u64,
    pub removed: u64,
    pub cost: f64,
    /// Más tareas trabajando a la vez, y cuándo.
    pub peak: (u32, u64),
    /// Tokens por tarea: la mediana.
    pub median_task: u64,
    /// Racha actual de días seguidos con agentes (terminando hoy o ayer).
    pub streak: u32,
    /// Mejor racha de días seguidos en el periodo.
    pub best_streak: u32,
    /// Día con más tokens del periodo: `(medianoche, tokens totales)`.
    pub best_day: Option<(u64, u64)>,
    /// Periodo anterior equivalente (cuando el periodo tiene días fijos y hubo actividad).
    pub prev: Option<Prev>,
}

/// Medianoche local del día de `t`.
fn midnight(t: u64) -> u64 {
    crate::restore::local_date(t).and_then(|d| day_start(&d)).unwrap_or(t - t % DAY)
}

fn day_start(d: &jiff::ZonedDateTime) -> Option<u64> {
    Some(d.start_of_day().ok()?.timestamp().as_second().max(0) as u64)
}

/// No todas las zonas horarias tienen un desfase de horas enteras con UTC.
fn next_hour(t: u64, date: Option<&jiff::ZonedDateTime>) -> u64 {
    let elapsed = date.map_or(t % 3600, |d| d.minute() as u64 * 60 + d.second() as u64);
    t.saturating_add(3600 - elapsed)
}

/// Medianoches de los días de `from` a `to`.
fn day_starts(from: u64, to: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut d = midnight(from);
    while d < to {
        out.push(d);
        // Con el cambio de hora un día dura 23 o 25 horas.
        d = midnight(d + DAY + 3 * 3600);
    }
    out
}

fn day_index(starts: &[u64], t: u64) -> Option<usize> {
    match starts.binary_search(&t) {
        Ok(i) => Some(i),
        Err(0) => None,
        Err(i) => Some(i - 1),
    }
}

/// El nombre de un modelo para leerlo: «claude-opus-5-5» → «Opus 5.5»; los de OpenAI y Google,
/// tal cual.
pub fn model_label(raw: &str) -> String {
    let raw = raw.trim();
    let (base, extra) = match raw.split_once('[') {
        Some((b, e)) => (b, format!(" {}", e.trim_end_matches(']').to_uppercase())),
        None => (raw, String::new()),
    };
    let base = base.rsplit('/').next().unwrap_or(base);
    let Some(rest) = base.strip_prefix("claude-") else { return format!("{base}{extra}") };
    // Sin la fecha del final («-20250929»).
    let parts: Vec<&str> = rest.split('-').filter(|p| !(p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))).collect();
    let words: Vec<String> = parts
        .iter()
        .filter(|p| !p.bytes().all(|b| b.is_ascii_digit()))
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
        })
        .collect();
    let version: Vec<&str> = parts.iter().copied().filter(|p| p.bytes().all(|b| b.is_ascii_digit())).collect();
    let mut out = words.join(" ");
    if !version.is_empty() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&version.join("."));
    }
    format!("{out}{extra}")
}

pub fn family(raw: &str) -> Family {
    let r = raw.to_ascii_lowercase();
    let has = |s: &str| r.contains(s);
    if has("claude") || has("opus") || has("sonnet") || has("haiku") || has("fable") {
        Family::Anthropic
    } else if has("gpt")
        || r.starts_with("o1")
        || r.starts_with("o3")
        || r.starts_with("o4")
        || has("codex")
        || has("openai")
        || has("chatgpt")
    {
        Family::OpenAi
    } else if has("gemini") || has("gemma") || has("google") {
        Family::Google
    } else if has("grok") || has("xai") {
        Family::Xai
    } else if has("deepseek") {
        Family::DeepSeek
    } else if has("qwen") {
        Family::Qwen
    } else if has("mistral") || has("codestral") || has("devstral") || has("pixtral") || has("ministral") {
        Family::Mistral
    } else if has("kimi") || has("moonshot") {
        Family::Moonshot
    } else if has("llama") || has("meta") {
        Family::Meta
    } else if has("minimax") {
        Family::MiniMax
    } else {
        Family::Other
    }
}

/// Nombre del proyecto: la última carpeta de la ruta.
pub fn project_name(cwd: &str) -> String {
    let p = cwd.trim_end_matches('/');
    let home = crate::config::home_dir();
    if p.is_empty() || std::path::Path::new(p) == home {
        return "~".into();
    }
    p.rsplit('/').next().unwrap_or(p).to_string()
}

/// Carpeta del proyecto (sin barra final; vacía → home).
fn project_path(cwd: &str) -> PathBuf {
    let p = cwd.trim_end_matches('/');
    if p.is_empty() {
        return crate::config::home_dir();
    }
    PathBuf::from(p)
}

/// Lo que cae de un tramo `(a, b)` en `[from, to)`.
fn clip(s: (u64, u64), from: u64, to: u64) -> Option<(u64, u64)> {
    let (a, b) = (s.0.max(from), s.1.min(to));
    (b > a).then_some((a, b))
}

impl Summary {
    pub fn new(tasks: &[Task], period: Period, only: Option<Agent>, now: u64) -> Summary {
        let to = now + 1;
        let from = match period.days() {
            // Al mediodía del primer día, por si en medio hay un cambio de hora.
            Some(n) => midnight(now).saturating_sub((n - 1) * DAY).saturating_add(12 * 3600),
            None => tasks.iter().map(Task::start).filter(|&t| t > 0).min().unwrap_or(now),
        };
        let from = midnight(from.max(1));
        let starts = day_starts(from, to);
        let mut s = Summary {
            from,
            days: starts.iter().map(|&start| Day { start, ..Day::default() }).collect(),
            ..Summary::default()
        };
        let (h_from, h_to) = ((from / 3600) as u32, (to / 3600 + 1) as u32);
        let mut models: HashMap<String, (ModelRow, Vec<usize>)> = HashMap::new();
        let mut agents: HashMap<String, AgentRow> = HashMap::new();
        let mut projects: HashMap<String, (ProjectRow, bool)> = HashMap::new();
        let mut tools: HashMap<&str, u64> = HashMap::new();
        let mut rows: Vec<TaskRow> = Vec::new();
        let mut edges: Vec<(u64, i32)> = Vec::new();
        let mut all_spans: Vec<(u64, u64)> = Vec::new();
        let mut per_task: Vec<u64> = Vec::new();
        for (ti, t) in tasks.iter().enumerate() {
            if only.is_some_and(|a| a != t.agent) {
                continue;
            }
            let uses: Vec<&Use> = t.uses.iter().filter(|u| u.hour >= h_from && u.hour < h_to).collect();
            let spans: Vec<(u64, u64)> = t.spans.iter().filter_map(|&sp| clip(sp, from, to)).collect();
            let touched = t.spans.iter().any(|&(a, b)| b >= from && a < to);
            if uses.is_empty() && !touched {
                continue;
            }
            let mut tok = Tokens::default();
            let mut by_model: HashMap<u16, Tokens> = HashMap::new();
            let mut task_days: Vec<usize> = Vec::new();
            for u in &uses {
                tok.add(u);
                by_model.entry(u.model).or_default().add(u);
                let at = u64::from(u.hour) * 3600;
                if let Some(d) = day_index(&starts, at.max(from)) {
                    s.days[d].tokens.add(u);
                    if !task_days.contains(&d) {
                        task_days.push(d);
                    }
                }
            }
            let mut secs = 0;
            for &(a, b) in &spans {
                secs += b - a;
                edges.push((a, 1));
                edges.push((b, -1));
                all_spans.push((a, b));
                // Hora a hora, al día y a la casilla de la semana que les toca.
                let mut x = a;
                while x < b {
                    let local = crate::restore::local_date(x);
                    let end = next_hour(x, local.as_ref()).min(b);
                    if let Some(d) = day_index(&starts, x) {
                        s.days[d].secs += end - x;
                        if !task_days.contains(&d) {
                            task_days.push(d);
                        }
                    }
                    if let Some(lt) = local {
                        s.heat[lt.weekday().to_monday_zero_offset() as usize][lt.hour() as usize] += end - x;
                    }
                    x = end;
                }
            }
            for d in task_days {
                s.days[d].tasks += 1;
            }
            // Los turnos, los fallos y lo demás no llevan fecha: cuentan si la tarea empezó en el periodo.
            let began = t.start() >= from;
            let turns = if began { t.turns } else { 0 };
            s.tasks += 1;
            s.turns += u64::from(turns);
            s.secs += secs;
            s.tokens.plus(&tok);
            per_task.push(tok.total());
            if began {
                for (name, n) in &t.tools {
                    *tools.entry(name.as_str()).or_default() += u64::from(*n);
                    s.tool_calls += u64::from(*n);
                }
                s.tool_errors += u64::from(t.tool_errors);
                s.compactions += u64::from(t.compactions);
                s.subagents += u64::from(t.subagents);
                s.added += t.added;
                s.removed += t.removed;
                s.cost += t.cost;
            }
            let mut main_model = (0u64, String::new(), Family::Other);
            for (m, mt) in &by_model {
                let raw = t.models.get(usize::from(*m)).map_or("", String::as_str);
                let name = model_label(raw);
                let fam = family(raw);
                if mt.total() > main_model.0 {
                    main_model = (mt.total(), name.clone(), fam);
                }
                let e = models.entry(name.clone()).or_insert_with(|| {
                    (ModelRow { name, family: fam, tokens: Tokens::default(), tasks: 0 }, Vec::new())
                });
                e.0.tokens.plus(mt);
                if !e.1.contains(&ti) {
                    e.1.push(ti);
                    e.0.tasks += 1;
                }
            }
            let a = agents.entry(format!("{:?}", t.agent)).or_insert(AgentRow {
                agent: t.agent,
                tokens: Tokens::default(),
                tasks: 0,
                turns: 0,
                secs: 0,
            });
            a.tokens.plus(&tok);
            a.tasks += 1;
            a.turns += u64::from(turns);
            a.secs += secs;
            let pname = project_name(&t.cwd);
            let ppath = project_path(&t.cwd);
            let entry = projects.entry(pname.clone()).or_insert_with(|| {
                let exists = ppath.is_dir();
                (
                    ProjectRow {
                        name: pname.clone(),
                        path: exists.then_some(ppath.clone()),
                        tokens: Tokens::default(),
                        tasks: 0,
                        secs: 0,
                    },
                    exists,
                )
            });
            if !entry.1 && ppath.is_dir() {
                entry.0.path = Some(ppath);
                entry.1 = true;
            }
            let p = &mut entry.0;
            p.tokens.plus(&tok);
            p.tasks += 1;
            p.secs += secs;
            rows.push(TaskRow {
                agent: t.agent,
                title: t.title.clone(),
                project: pname,
                model: main_model.1,
                model_family: main_model.2,
                tokens: tok,
                secs,
                turns: t.turns,
                start: t.start(),
                cost: t.cost,
            });
        }
        // Cuántas a la vez: se recorren los bordes de los tramos en orden (los finales primero).
        crate::sort::by_key(&mut edges, |e| (e.0, e.1));
        let mut cur = 0i32;
        for (at, d) in edges {
            cur += d;
            if cur > 0 && cur as u32 > s.peak.0 {
                s.peak = (cur as u32, at);
            }
        }
        s.wall = super::merge_spans_tight(all_spans).iter().map(|(a, b)| b - a).sum();
        crate::sort::ascending(&mut per_task);
        s.median_task = per_task.get(per_task.len() / 2).copied().unwrap_or(0);

        // Rachas de días activos y día más intenso del periodo.
        let mut run = 0u32;
        let mut best_run = 0u32;
        let mut best_day: Option<(u64, u64)> = None;
        for d in &s.days {
            let active = d.secs > 0 || d.tokens.total() > 0;
            if active {
                run += 1;
                best_run = best_run.max(run);
                let tot = d.tokens.total();
                if best_day.is_none_or(|b| tot > b.1) && tot > 0 {
                    best_day = Some((d.start, tot));
                }
            } else {
                run = 0;
            }
        }
        // Racha actual: cuenta hacia atrás desde hoy (o desde ayer si hoy aún no hubo actividad).
        let mut cur_streak = 0u32;
        let last_idx = s.days.len().checked_sub(1);
        if let Some(mut i) = last_idx {
            let is_active = |d: &Day| d.secs > 0 || d.tokens.total() > 0;
            if !is_active(&s.days[i]) && i > 0 {
                i -= 1;
            }
            while is_active(&s.days[i]) {
                cur_streak += 1;
                if i == 0 {
                    break;
                }
                i -= 1;
            }
        }
        s.streak = cur_streak;
        s.best_streak = best_run;
        s.best_day = best_day;

        // Periodo anterior equivalente, para comparar las cifras principales.
        if let Some(n) = period.days() {
            let prev_from = midnight(from.saturating_sub(n * DAY).saturating_add(12 * 3600).max(1));
            let prev_to = from;
            let (ph_from, ph_to) = ((prev_from / 3600) as u32, (prev_to / 3600 + 1) as u32);
            let mut prev = Prev::default();
            for t in tasks {
                if only.is_some_and(|a| a != t.agent) {
                    continue;
                }
                let mut had = false;
                for u in t.uses.iter().filter(|u| u.hour >= ph_from && u.hour < ph_to) {
                    prev.input += u.input + u.cached;
                    prev.output += u.output;
                    had = true;
                }
                for &sp in &t.spans {
                    if let Some((a, b)) = clip(sp, prev_from, prev_to) {
                        prev.secs += b - a;
                        had = true;
                    }
                }
                if had || t.spans.iter().any(|&(a, b)| b >= prev_from && a < prev_to) {
                    prev.tasks += 1;
                }
            }
            if prev.any() {
                s.prev = Some(prev);
            }
        }

        let mut models: Vec<ModelRow> = models.into_values().map(|m| m.0).collect();
        crate::sort::by_key(&mut models, |m| std::cmp::Reverse(m.tokens.total()));
        let mut by_fam: HashMap<Family, Tokens> = HashMap::new();
        for m in &models {
            by_fam.entry(m.family).or_default().plus(&m.tokens);
        }
        let mut families: Vec<(Family, Tokens)> = by_fam.into_iter().collect();
        crate::sort::by_key(&mut families, |f| std::cmp::Reverse(f.1.total()));
        s.families = families;
        s.models = models;
        let mut agents: Vec<AgentRow> = agents.into_values().collect();
        crate::sort::by_key(&mut agents, |a| (std::cmp::Reverse(a.tokens.total()), std::cmp::Reverse(a.secs)));
        s.agents = agents;
        let mut projects: Vec<ProjectRow> = projects.into_values().map(|(p, _)| p).collect();
        crate::sort::by_key(&mut projects, |p| (std::cmp::Reverse(p.tokens.total()), std::cmp::Reverse(p.secs)));
        s.projects = projects;
        let mut tools: Vec<(String, u64)> = tools.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        crate::sort::by_key(&mut tools, |t| std::cmp::Reverse(t.1));
        s.tools = tools;
        crate::sort::by_key(&mut rows, |r| std::cmp::Reverse(r.tokens.total()));
        rows.truncate(12);
        s.top = rows;
        s
    }

    /// Días con algún agente trabajando.
    pub fn active_days(&self) -> usize {
        self.days.iter().filter(|d| d.secs > 0 || d.tokens.total() > 0).count()
    }
}

/// Uso de los últimos 7 días por carpeta y por `(carpeta, agente)`: `(tokens, tareas)`,
/// para ordenar la lista de terminales de la barra lateral, más los últimos proyectos usados
/// con algún agente (ordenados del más reciente al más antiguo).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WeekUsage {
    pub projects: HashMap<String, (u64, u32)>,
    pub agents: HashMap<String, HashMap<Agent, (u64, u32)>>,
    /// Carpetas de proyectos usadas con agentes y su última marca temporal (segundos desde 1970),
    /// de la más reciente a la más antigua.
    pub recent_projects: Vec<(PathBuf, u64)>,
}

impl WeekUsage {
    /// Resume el uso (tokens y tareas) de los últimos 7 días desde `tasks`, y recopila las
    /// carpetas usadas con agentes ordenadas por fecha de último uso.
    pub fn from_tasks(tasks: &[Task], now: u64) -> WeekUsage {
        let to = now + 1;
        let from = midnight(now).saturating_sub(6 * DAY).saturating_add(12 * 3600);
        let from = midnight(from.max(1));
        let (h_from, h_to) = ((from / 3600) as u32, (to / 3600 + 1) as u32);
        let home = crate::config::home_dir();
        let mut out = WeekUsage::default();
        let mut latest: HashMap<PathBuf, u64> = HashMap::new();
        for t in tasks {
            let last = t
                .spans
                .iter()
                .map(|s| s.1)
                .chain(t.uses.iter().map(|u| u64::from(u.hour) * 3600))
                .max()
                .unwrap_or(0);
            let raw = t.cwd.trim_end_matches('/');
            if last > 0 && raw.starts_with('/') {
                let path = PathBuf::from(raw);
                if path != home {
                    latest.entry(path).and_modify(|ts| *ts = (*ts).max(last)).or_insert(last);
                }
            }
            let tokens: u64 = t
                .uses
                .iter()
                .filter(|u| u.hour >= h_from && u.hour < h_to)
                .map(|u| u.input + u.cached + u.output)
                .sum();
            let touched = t.spans.iter().any(|&(a, b)| b >= from && a < to);
            if tokens == 0 && !touched {
                continue;
            }
            let project = project_name(&t.cwd);
            let p = out.projects.entry(project.clone()).or_default();
            p.0 += tokens;
            p.1 += 1;
            let a = out.agents.entry(project).or_default().entry(t.agent).or_default();
            a.0 += tokens;
            a.1 += 1;
        }
        let mut recent: Vec<(PathBuf, u64)> = latest.into_iter().collect();
        crate::sort::by_key(&mut recent, |(p, ts)| (std::cmp::Reverse(*ts), p.clone()));
        out.recent_projects = recent;
        out
    }

    /// `(tokens, tareas)` de una carpeta en los últimos 7 días.
    pub fn project(&self, name: &str) -> (u64, u32) {
        self.projects.get(name).copied().unwrap_or_default()
    }

    /// `(tokens, tareas)` de un agente dentro de una carpeta en los últimos 7 días.
    pub fn agent(&self, project: &str, agent: Option<Agent>) -> (u64, u32) {
        let Some(agent) = agent else { return (0, 0) };
        self.agents.get(project).and_then(|m| m.get(&agent)).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stats::Builder;

    #[test]
    fn days_and_hours_follow_the_local_clock() {
        let east = jiff::tz::TimeZone::posix("EST5EDT,M3.2.0,M11.1.0").unwrap();
        let start = |iso: &str| {
            let date = iso.parse::<jiff::Timestamp>().unwrap().to_zoned_datetime(east.clone());
            day_start(&date).unwrap()
        };
        assert_eq!(start("2024-03-11T12:00Z") - start("2024-03-10T12:00Z"), 23 * 3600);
        assert_eq!(start("2024-11-04T12:00Z") - start("2024-11-03T12:00Z"), 25 * 3600);

        let ktm = jiff::tz::TimeZone::posix("NPT-5:45").unwrap();
        let before = "2024-01-01T18:14:30Z".parse::<jiff::Timestamp>().unwrap();
        let local = before.to_zoned_datetime(ktm);
        assert_eq!(local.hour(), 23);
        let x = before.as_second() as u64;
        assert_eq!(next_hour(x, Some(&local)), x + 30);
    }

    #[test]
    fn model_names_read_well() {
        assert_eq!(model_label("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_label("claude-sonnet-4-5-20250929"), "Sonnet 4.5");
        assert_eq!(model_label("claude-haiku-5-5"), "Haiku 5.5");
        assert_eq!(model_label("claude-opus-4-6[1m]"), "Opus 4.6 1M");
        assert_eq!(model_label("gpt-6.2-astra"), "gpt-6.2-astra");
        assert_eq!(model_label("google/gemini-3-pro"), "gemini-3-pro");
        assert_eq!(family("claude-opus-5-5"), Family::Anthropic);
        assert_eq!(family("gpt-6.2-astra"), Family::OpenAi);
        assert_eq!(family("gemini-3-pro"), Family::Google);
        assert_eq!(family("grok-5"), Family::Xai);
        assert_eq!(family("deepseek-v4-flash"), Family::DeepSeek);
        assert_eq!(family("Qwen3.6-27B-FP8"), Family::Qwen);
        assert_eq!(family("mistral-large"), Family::Mistral);
        assert_eq!(family("kimi-k2"), Family::Moonshot);
        assert_eq!(family("MiniMax-M3.1-Flash"), Family::MiniMax);
        assert_eq!(family("llama-4-70b"), Family::Meta);
    }

    #[test]
    fn sums_tokens_time_and_overlap_in_the_period() {
        let now = 1_800_000_000;
        let mut a = Builder::new(Agent::Claude, "a");
        a.task().cwd = "/Users/x/web".into();
        a.task().turns = 3;
        a.add(now - 1200, "claude-opus-5-5", 10, 90, 5);
        a.at(now - 600);
        let mut b = Builder::new(Agent::Codex, "b");
        b.task().cwd = "/Users/x/api".into();
        b.add(now - 900, "gpt-6.2-astra", 20, 0, 7);
        b.at(now - 300);
        // Fuera del periodo de una semana.
        let mut old = Builder::new(Agent::Codex, "old");
        old.add(now - 40 * DAY, "gpt-6.2-astra", 1000, 0, 1000);
        let tasks = vec![a.finish(), b.finish(), old.finish()];
        let s = Summary::new(&tasks, Period::Week, None, now);
        assert_eq!(s.tasks, 2);
        assert_eq!((s.tokens.input, s.tokens.cached, s.tokens.output), (30, 90, 12));
        assert_eq!(s.turns, 3);
        assert_eq!(s.secs, 600 + 600);
        // Se solapan de now-900 a now-600.
        assert_eq!(s.wall, 900);
        assert_eq!(s.peak.0, 2);
        assert_eq!(s.models.len(), 2);
        assert_eq!(s.models[0].name, "Opus 5.5");
        assert_eq!(s.agents[0].agent, Agent::Claude);
        assert_eq!(s.days.len(), 7);
        assert_eq!(s.days.iter().map(|d| d.secs).sum::<u64>(), 1200);
        assert_eq!(s.heat.iter().flatten().sum::<u64>(), 1200);
        assert_eq!(s.streak, 1);
        assert_eq!(s.best_streak, 1);
        assert!(s.best_day.is_some());
        assert_eq!(s.families.len(), 2);
        assert_eq!(s.families[0].0, Family::Anthropic);
        assert!(s.prev.is_none());
        let only = Summary::new(&tasks, Period::All, Some(Agent::Codex), now);
        assert_eq!((only.tasks, only.tokens.output), (2, 1007));
    }

    #[test]
    fn compares_against_previous_period() {
        let now = 1_800_000_000;
        let mut cur = Builder::new(Agent::Claude, "cur");
        cur.add(now - 3600, "claude-opus-5-5", 100, 100, 50);
        cur.at(now - 3000);
        let mut prev = Builder::new(Agent::Claude, "prev");
        prev.add(now - 10 * DAY, "claude-opus-5-5", 50, 50, 25);
        prev.at(now - 10 * DAY + 300);
        let tasks = vec![cur.finish(), prev.finish()];
        let s = Summary::new(&tasks, Period::Week, None, now);
        let p = s.prev.expect("previous week has activity");
        assert_eq!((p.input, p.output, p.tasks, p.secs), (100, 25, 1, 300));
    }

    #[test]
    fn project_rows_keep_existing_dir() {
        let now = 1_800_000_000;
        let existing = std::env::temp_dir();
        let name = project_name(existing.to_str().unwrap());
        let missing = format!("/nonexistent-midterm-test-dir/{name}");

        let mut a = Builder::new(Agent::Claude, "a");
        a.task().cwd = missing;
        a.add(now - 600, "claude-opus-5-5", 10, 0, 5);

        let mut b = Builder::new(Agent::Claude, "b");
        b.task().cwd = existing.to_string_lossy().into_owned();
        b.add(now - 300, "claude-opus-5-5", 10, 0, 5);

        let mut c = Builder::new(Agent::Claude, "c");
        c.task().cwd = "/nonexistent-midterm-test-dir/ghost-proj".into();
        c.add(now - 200, "claude-opus-5-5", 10, 0, 5);

        let tasks = vec![a.finish(), b.finish(), c.finish()];
        let s = Summary::new(&tasks, Period::Week, None, now);

        let found = s.projects.iter().find(|p| p.name == name).expect("existing project");
        assert_eq!(found.path, Some(PathBuf::from(existing.to_string_lossy().trim_end_matches('/'))));

        let ghost = s.projects.iter().find(|p| p.name == "ghost-proj").expect("missing project");
        assert_eq!(ghost.path, None);
    }

    #[test]
    fn week_usage_counts_last_7_days_by_project_and_agent() {
        let now = 1_800_000_000;
        let mut recent_claude = Builder::new(Agent::Claude, "t1");
        recent_claude.task().cwd = "/Users/me/Dev/alpha".into();
        recent_claude.add(now - 3600, "claude-opus-5-5", 100, 200, 50);

        let mut recent_codex = Builder::new(Agent::Codex, "t2");
        recent_codex.task().cwd = "/Users/me/Dev/alpha".into();
        recent_codex.add(now - 2 * DAY, "gpt-5", 40, 0, 10);

        let mut span_only = Builder::new(Agent::Gemini, "t3");
        span_only.task().cwd = "/Users/me/Dev/beta".into();
        span_only.at(now - DAY);

        let mut old = Builder::new(Agent::Claude, "t4");
        old.task().cwd = "/Users/me/Dev/old".into();
        old.add(now - 10 * DAY, "claude-opus-5-5", 999, 999, 999);

        let tasks = vec![recent_claude.finish(), recent_codex.finish(), span_only.finish(), old.finish()];
        let u = WeekUsage::from_tasks(&tasks, now);
        assert_eq!(u.project("alpha"), (400, 2));
        assert_eq!(u.agent("alpha", Some(Agent::Claude)), (350, 1));
        assert_eq!(u.agent("alpha", Some(Agent::Codex)), (50, 1));
        assert_eq!(u.project("beta"), (0, 1));
        assert_eq!(u.agent("beta", Some(Agent::Gemini)), (0, 1));
        assert_eq!(u.project("old"), (0, 0));
        // `recent_projects` ordena todos los proyectos con agente del más reciente al más antiguo
        // (incluidos los de hace más de 7 días) y sin duplicados.
        let paths: Vec<PathBuf> = u.recent_projects.iter().map(|(p, _)| p.clone()).collect();
        assert_eq!(
            paths,
            [
                PathBuf::from("/Users/me/Dev/alpha"),
                PathBuf::from("/Users/me/Dev/beta"),
                PathBuf::from("/Users/me/Dev/old"),
            ]
        );
    }
}
