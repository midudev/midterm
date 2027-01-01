//! Uso de los agentes: tokens de entrada y salida, modelos, tareas y tiempo de trabajo, sacados
//! de los registros que cada agente guarda en este Mac (Claude Code en `~/.claude/projects`, Codex
//! en `~/.codex/sessions`…). Nada sale del equipo.
//!
//! Cada fichero se lee una sola vez: lo que se saca de él se guarda en `stats.json` (en la carpeta
//! de datos) con su tamaño y su fecha, y solo se vuelve a leer si cambia. Los ficheros nuevos se
//! leen en paralelo. Este módulo junta los datos y los resume por periodo (`Summary`); la vista
//! está en `view`.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::agents::Agent;

mod claude;
mod codex;
mod others;
pub mod summary;
mod view;

pub use summary::WeekUsage;
pub use view::{draw_bar_button, Intent, StatsView};

/// Entre dos registros de una tarea separados por más de esto, el agente no estaba trabajando
/// (esperaba al usuario o la sesión estaba cerrada): ese hueco no cuenta como tiempo de agente.
pub const IDLE: u64 = 10 * 60;

/// Versión del formato de `stats.json`: si cambia lo que se saca de cada fichero, se vuelve a leer
/// todo.
const CACHE_VERSION: u32 = 5;

/// Tokens de un modelo en una hora de una tarea.
#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug, PartialEq)]
pub struct Use {
    /// Horas desde 1970 (UTC).
    #[serde(rename = "h")]
    pub hour: u32,
    /// Posición del modelo en `Task::models`.
    #[serde(rename = "m")]
    pub model: u16,
    /// Respuestas del modelo.
    #[serde(rename = "n")]
    pub calls: u32,
    /// Entrada que no venía de la caché (incluida la que se escribe en ella).
    #[serde(rename = "i")]
    pub input: u64,
    /// Entrada leída de la caché del proveedor.
    #[serde(rename = "r")]
    pub cached: u64,
    /// Salida, con el razonamiento.
    #[serde(rename = "o")]
    pub output: u64,
}

/// Una tarea: una conversación con un agente (una sesión de Claude Code, un hilo de Codex…).
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Task {
    #[serde(with = "agent_name")]
    pub agent: Agent,
    pub id: String,
    /// Carpeta donde se lanzó.
    #[serde(default)]
    pub cwd: String,
    /// Título que le puso el agente o, si no, el principio del primer mensaje.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub uses: Vec<Use>,
    /// Tramos de trabajo (segundos desde 1970): registros seguidos sin huecos de más de `IDLE`.
    #[serde(default)]
    pub spans: Vec<(u64, u64)>,
    /// Mensajes del usuario (turnos).
    #[serde(default)]
    pub turns: u32,
    /// Llamadas a herramientas, por nombre.
    #[serde(default)]
    pub tools: Vec<(String, u32)>,
    /// Llamadas a herramientas que fallaron.
    #[serde(default)]
    pub tool_errors: u32,
    /// Veces que se compactó el contexto.
    #[serde(default)]
    pub compactions: u32,
    /// Subagentes que lanzó.
    #[serde(default)]
    pub subagents: u32,
    /// Líneas añadidas y quitadas (si el agente lo apunta).
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub removed: u64,
    /// Coste que calcula el propio agente a precio de API, en dólares (si lo apunta).
    #[serde(default)]
    pub cost: f64,
}

impl Task {
    pub fn new(agent: Agent, id: impl Into<String>) -> Task {
        Task {
            agent,
            id: id.into(),
            cwd: String::new(),
            title: String::new(),
            models: Vec::new(),
            uses: Vec::new(),
            spans: Vec::new(),
            turns: 0,
            tools: Vec::new(),
            tool_errors: 0,
            compactions: 0,
            subagents: 0,
            added: 0,
            removed: 0,
            cost: 0.0,
        }
    }

    pub fn start(&self) -> u64 {
        self.spans.first().map_or(0, |s| s.0)
    }

    /// Junta otra parte de la misma tarea (un subagente, una sesión reanudada en otro fichero).
    fn merge(&mut self, o: Task) {
        if self.cwd.is_empty() {
            self.cwd = o.cwd;
        }
        if self.title.is_empty() {
            self.title = o.title;
        }
        let map: Vec<u16> = o.models.iter().map(|m| model_index(&mut self.models, m)).collect();
        for mut u in o.uses {
            u.model = map.get(usize::from(u.model)).copied().unwrap_or(0);
            match self.uses.iter_mut().find(|x| x.hour == u.hour && x.model == u.model) {
                Some(x) => {
                    x.calls += u.calls;
                    x.input += u.input;
                    x.cached += u.cached;
                    x.output += u.output;
                },
                None => self.uses.push(u),
            }
        }
        crate::sort::by_key(&mut self.uses, |u| (u.hour, u.model));
        self.spans.extend(o.spans);
        self.spans = merge_spans(std::mem::take(&mut self.spans));
        self.turns += o.turns;
        for (name, n) in o.tools {
            match self.tools.iter_mut().find(|t| t.0 == name) {
                Some(t) => t.1 += n,
                None => self.tools.push((name, n)),
            }
        }
        self.tool_errors += o.tool_errors;
        self.compactions += o.compactions;
        self.subagents += o.subagents;
        self.added += o.added;
        self.removed += o.removed;
        self.cost += o.cost;
    }
}

fn model_index(models: &mut Vec<String>, name: &str) -> u16 {
    match models.iter().position(|m| m == name) {
        Some(i) => i as u16,
        None => {
            models.push(name.to_string());
            (models.len() - 1) as u16
        },
    }
}

/// Junta los tramos que se tocan o están a menos de `IDLE`.
pub fn merge_spans(mut spans: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    crate::sort::by_key(&mut spans, |s| s.0);
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 + IDLE => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Junta solo los tramos que se solapan: el tiempo con algún agente trabajando.
pub fn merge_spans_tight(mut spans: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    crate::sort::by_key(&mut spans, |s| s.0);
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Va juntando lo que se lee de un fichero.
pub(crate) struct Builder {
    task: Task,
    times: Vec<u64>,
    uses: HashMap<(u32, u16), Use>,
    tools: HashMap<String, u32>,
}

impl Builder {
    pub fn new(agent: Agent, id: impl Into<String>) -> Builder {
        Builder { task: Task::new(agent, id), times: Vec::new(), uses: HashMap::new(), tools: HashMap::new() }
    }

    pub fn task(&mut self) -> &mut Task {
        &mut self.task
    }

    /// Hubo actividad en `t` (segundos desde 1970).
    pub fn at(&mut self, t: u64) {
        if t > 0 {
            self.times.push(t);
        }
    }

    /// Una respuesta del modelo en `t`.
    pub fn add(&mut self, t: u64, model: &str, input: u64, cached: u64, output: u64) {
        self.add_calls(t, model, input, cached, output, 1);
    }

    /// `calls` respuestas del modelo que acabaron en `t` (los agentes que apuntan por turno).
    pub fn add_calls(&mut self, t: u64, model: &str, input: u64, cached: u64, output: u64, calls: u32) {
        if t == 0 || model.is_empty() || input + cached + output == 0 {
            return;
        }
        let m = model_index(&mut self.task.models, model);
        let hour = (t / 3600) as u32;
        let u = self.uses.entry((hour, m)).or_insert(Use { hour, model: m, ..Use::default() });
        u.calls += calls.max(1);
        u.input += input;
        u.cached += cached;
        u.output += output;
        self.at(t);
    }

    pub fn tool(&mut self, name: &str) {
        self.tools_n(name, 1);
    }

    pub fn tools_n(&mut self, name: &str, n: u32) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        match self.tools.get_mut(name) {
            Some(c) => *c += n,
            None => {
                self.tools.insert(name.to_string(), n);
            },
        }
    }

    pub fn finish(mut self) -> Task {
        let mut uses: Vec<Use> = self.uses.into_values().collect();
        crate::sort::by_key(&mut uses, |u| (u.hour, u.model));
        self.task.uses = uses;
        self.task.spans = merge_spans(self.times.into_iter().map(|t| (t, t)).collect());
        let mut tools: Vec<(String, u32)> = self.tools.into_iter().collect();
        crate::sort::by_key(&mut tools, |t| std::cmp::Reverse(t.1));
        self.task.tools = tools;
        self.task.title = clean_title(&self.task.title);
        self.task
    }
}

/// El título en una línea y sin pasar de 120 caracteres.
pub(crate) fn clean_title(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(120) {
        Some((i, _)) => format!("{}…", one[..i].trim_end()),
        None => one,
    }
}

/// Segundos desde 1970 de una fecha RFC 3339 («2026-11-20T23:11:30.152Z»).
pub fn rfc3339(s: &str) -> u64 {
    s.parse::<jiff::Timestamp>().map_or(0, |d| d.as_second().max(0) as u64)
}

/// El texto entre comillas que sigue a `key` (con sus comillas: `"cwd":"`), sin desescapar.
pub fn raw_str<'a>(line: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let at = memchr::memmem::find(line, key)? + key.len();
    let len = memchr::memchr(b'"', &line[at..])?;
    std::str::from_utf8(&line[at..at + len]).ok()
}

/// Como `raw_str`, con la última aparición de `key`.
pub fn raw_str_last<'a>(line: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let at = memchr::memmem::rfind(line, key)? + key.len();
    let len = memchr::memchr(b'"', &line[at..])?;
    std::str::from_utf8(&line[at..at + len]).ok()
}

pub fn has(line: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(line, needle).is_some()
}

/// Las líneas de un fichero JSONL (sin las vacías), de una en una y en el mismo búfer: un
/// registro de 80 MB no se carga entero (con varios hilos leyendo a la vez, serían cientos de MB).
pub struct Lines<'a> {
    src: Box<dyn std::io::BufRead + Send + 'a>,
    buf: Vec<u8>,
}

impl<'a> Lines<'a> {
    pub fn open(path: &Path) -> std::io::Result<Lines<'static>> {
        let f = std::fs::File::open(path)?;
        Ok(Lines { src: Box::new(std::io::BufReader::with_capacity(256 * 1024, f)), buf: Vec::new() })
    }

    #[cfg(test)]
    pub fn from_bytes(data: &'a [u8]) -> Lines<'a> {
        Lines { src: Box::new(data), buf: Vec::new() }
    }

    pub fn next_line(&mut self) -> Option<&[u8]> {
        loop {
            self.buf.clear();
            match self.src.read_until(b'\n', &mut self.buf) {
                Ok(0) | Err(_) => return None,
                Ok(_) => {},
            }
            let end = self.buf.len() - usize::from(self.buf.ends_with(b"\n"));
            if end > 1 {
                return Some(&self.buf[..end]);
            }
        }
    }
}

mod agent_name {
    use super::Agent;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(a: &Agent, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{a:?}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Agent, D::Error> {
        let name = String::deserialize(d)?;
        Agent::ALL.into_iter().find(|a| format!("{a:?}") == name).ok_or_else(|| serde::de::Error::custom("agent"))
    }
}

// ───────────────────────── Ficheros y caché ─────────────────────────

type Parse = fn(&Path, &mut Lines) -> Vec<Task>;

/// Qué se lee de cada agente: los ficheros y cómo sacar las tareas de uno.
struct Source {
    files: Vec<PathBuf>,
    parse: Parse,
}

/// Lo leído de un fichero.
#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    len: u64,
    modified: (u64, u32),
    tasks: Vec<Task>,
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    version: u32,
    files: HashMap<PathBuf, Entry>,
}

fn cache_path() -> PathBuf {
    crate::config::data_dir().join("stats.json")
}

fn stamp(meta: &std::fs::Metadata) -> (u64, (u64, u32)) {
    let m = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
    (meta.len(), (m.as_secs(), m.subsec_nanos()))
}

/// Los ficheros de `dir` (y sus subcarpetas, hasta `depth` niveles) que cumplen `keep`.
pub fn walk(dir: &Path, depth: usize, keep: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let path = e.path();
        if ft.is_dir() {
            if depth > 0 {
                walk(&path, depth - 1, keep, out);
            }
        } else if ft.is_file() && keep(&path) {
            out.push(path);
        }
    }
}

fn sources(home: &Path) -> Vec<Source> {
    let mut out = vec![
        Source { files: claude::files(home), parse: claude::parse },
        Source { files: codex::files(home), parse: codex::parse },
    ];
    out.extend(others::sources(home).into_iter().map(|(files, parse)| Source { files, parse }));
    out
}

/// Cómo va la lectura: ficheros leídos de los que hay que leer.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

/// Todo lo leído, ya juntado por tarea.
pub struct Data {
    pub tasks: Vec<Task>,
    /// Cuándo se leyó (segundos desde 1970).
    pub at: u64,
}

/// Lee los registros de todos los agentes (lo que no ha cambiado sale de `stats.json`) y guarda la
/// caché al acabar. Tarda: va en otro hilo.
pub fn load(home: &Path, progress: &Progress) -> Data {
    load_inner(home, progress, true)
}

fn load_inner(home: &Path, progress: &Progress, full: bool) -> Data {
    let path = cache_path();
    let mut cache: Cache = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .filter(|c: &Cache| c.version == CACHE_VERSION)
        .unwrap_or_default();
    let (files, changed) = scan(home, &mut cache, progress);
    if changed {
        cache.version = CACHE_VERSION;
        cache.files.retain(|p, _| files.contains_key(p));
        if let Ok(json) = serde_json::to_vec(&cache) {
            write_file(&path, &json);
        }
    }
    let mut tasks: Vec<Task> = cache.files.into_values().flat_map(|e| e.tasks).collect();
    tasks = join(tasks);
    let now = crate::restore::now_secs();
    if full {
        codex::titles(home, &mut tasks);
        others::antigravity_cwds(home, &mut tasks);
    } else {
        // `WeekUsage` no usa los títulos de Codex; solo necesita `antigravity_cwds` si alguna
        // tarea reciente de Antigravity no tiene `cwd`.
        let week_ago = (now / 3600).saturating_sub(7 * 24) as u32;
        let needs_agy = tasks.iter().any(|t| {
            t.agent == crate::agents::Agent::Antigravity
                && t.cwd.is_empty()
                && t.uses.iter().any(|u| u.hour >= week_ago)
        });
        if needs_agy {
            others::antigravity_cwds(home, &mut tasks);
        }
    }
    Data { tasks, at: now }
}

/// Lee los ficheros nuevos o cambiados (en paralelo, los grandes primero) y los pone en la caché.
/// Devuelve los ficheros que hay y si ha cambiado algo.
fn scan(home: &Path, cache: &mut Cache, progress: &Progress) -> (HashMap<PathBuf, ()>, bool) {
    let mut present = HashMap::new();
    let mut jobs: Vec<(PathBuf, u64, (u64, u32), Parse)> = Vec::new();
    for src in sources(home) {
        for f in src.files {
            let Ok(meta) = std::fs::metadata(&f) else { continue };
            let (len, modified) = stamp(&meta);
            let fresh = cache.files.get(&f).is_some_and(|e| e.len == len && e.modified == modified);
            if !fresh {
                jobs.push((f.clone(), len, modified, src.parse));
            }
            present.insert(f, ());
        }
    }
    let removed = cache.files.keys().any(|p| !present.contains_key(p));
    if jobs.is_empty() {
        return (present, removed);
    }
    crate::sort::by_key(&mut jobs, |j| std::cmp::Reverse(j.1));
    progress.total.store(jobs.len(), Ordering::Relaxed);
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<(PathBuf, Entry)>> = Mutex::new(Vec::with_capacity(jobs.len()));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some((path, len, modified, parse)) = jobs.get(i) else { break };
                let tasks = Lines::open(path).map(|mut rd| parse(path, &mut rd)).unwrap_or_default();
                let entry = Entry { len: *len, modified: *modified, tasks };
                if let Ok(mut o) = out.lock() {
                    o.push((path.clone(), entry));
                }
                progress.done.fetch_add(1, Ordering::Relaxed);
            });
        }
    });
    for (p, e) in out.into_inner().unwrap_or_default() {
        cache.files.insert(p, e);
    }
    (present, true)
}

/// Junta las partes de una misma tarea (mismo agente e id).
fn join(tasks: Vec<Task>) -> Vec<Task> {
    let mut by: BTreeMap<(String, String), Task> = BTreeMap::new();
    for t in tasks {
        if t.uses.is_empty() && t.spans.is_empty() {
            continue;
        }
        let key = (format!("{:?}", t.agent), t.id.clone());
        match by.get_mut(&key) {
            Some(x) => x.merge(t),
            None => {
                by.insert(key, t);
            },
        }
    }
    by.into_values().collect()
}

/// Sustituye `path` entero (a través de un temporal), para que nadie lo lea a medias.
fn write_file(path: &Path, data: &[u8]) {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let saved = (|| {
        crate::os::private_dir().create(path.parent()?).ok()?;
        let mut f = crate::os::private_file().create(true).truncate(true).open(&tmp).ok()?;
        f.write_all(data).ok()?;
        std::fs::rename(&tmp, path).ok()
    })();
    if saved.is_none() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Carga en segundo plano: el resultado llega como `UserEvent::Stats`.
pub fn spawn_load(proxy: winit::event_loop::EventLoopProxy<crate::pane::UserEvent>, progress: Arc<Progress>) {
    let home = crate::config::home_dir();
    let _ = std::thread::Builder::new().name("stats".into()).spawn(move || {
        let data = load(&home, &progress);
        let _ = proxy.send_event(crate::pane::UserEvent::Stats(Box::new(data)));
    });
}

/// Carga el uso de los últimos 7 días en segundo plano (para ordenar la barra lateral):
/// el resultado llega como `UserEvent::SidebarUsage` y las tareas completas se descartan en el hilo.
pub fn spawn_load_week(proxy: winit::event_loop::EventLoopProxy<crate::pane::UserEvent>) {
    let home = crate::config::home_dir();
    let _ = std::thread::Builder::new().name("stats-week".into()).spawn(move || {
        let data = load_inner(&home, &Progress::default(), false);
        let usage = WeekUsage::from_tasks(&data.tasks, data.at);
        let _ = proxy.send_event(crate::pane::UserEvent::SidebarUsage(usage));
    });
}

#[cfg(test)]
mod tests {
    use super::summary::{Period, Summary};
    use super::*;

    #[test]
    fn spans_join_when_closer_than_idle() {
        let s = merge_spans(vec![(100, 100), (100 + IDLE, 100 + IDLE), (5000, 5000), (30, 60)]);
        assert_eq!(s, [(30, 100 + IDLE), (5000, 5000)]);
    }

    #[test]
    fn parts_of_a_task_merge_models_and_hours() {
        let mut a = Builder::new(Agent::Claude, "s");
        a.add(3600 * 10 + 5, "opus", 10, 100, 5);
        a.add(3600 * 10 + 50, "haiku", 1, 0, 1);
        let mut b = Builder::new(Agent::Claude, "s");
        b.add(3600 * 10 + 70, "haiku", 2, 0, 2);
        b.add(3600 * 11, "opus", 3, 0, 3);
        b.tool("Bash");
        let tasks = join(vec![a.finish(), b.finish()]);
        assert_eq!(tasks.len(), 1);
        let t = &tasks[0];
        assert_eq!(t.models, ["opus", "haiku"]);
        let haiku: Vec<_> = t.uses.iter().filter(|u| u.model == 1).collect();
        assert_eq!((haiku.len(), haiku[0].calls, haiku[0].output), (1, 2, 3));
        assert_eq!(t.uses.iter().map(|u| u.input).sum::<u64>(), 16);
        assert_eq!(t.tools, [("Bash".to_string(), 1)]);
        // De 10:01:10 a 11:00 hay más de `IDLE` sin nada.
        assert_eq!(t.spans.len(), 2);
    }

    #[test]
    fn lines_skip_blank_ones_and_keep_the_last_without_newline() {
        let mut rd = Lines::from_bytes(b"{\"a\":1}\n\n\r\n{\"b\":2}");
        assert_eq!(rd.next_line(), Some(&b"{\"a\":1}"[..]));
        assert_eq!(rd.next_line(), Some(&b"{\"b\":2}"[..]));
        assert_eq!(rd.next_line(), None);
    }

    #[test]
    fn titles_are_one_short_line() {
        assert_eq!(clean_title("  hola\n  mundo "), "hola mundo");
        let long = "a".repeat(200);
        assert_eq!(clean_title(&long).chars().count(), 121);
    }

    /// Con los registros de verdad de este Mac: `cargo test stats::tests::real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real() {
        let t0 = std::time::Instant::now();
        let p = Progress::default();
        let data = load(&crate::config::home_dir(), &p);
        eprintln!("{} tareas en {:?} ({} ficheros leídos)", data.tasks.len(), t0.elapsed(), p.done.load(Ordering::Relaxed));
        let s = Summary::new(&data.tasks, Period::All, None, data.at);
        let m = |n: u64| n as f64 / 1e6;
        eprintln!(
            "tareas {} turnos {} entrada {:.1}M (caché {:.1}M) salida {:.1}M · {} h de agente, {} h con alguno · pico {:?}",
            s.tasks, s.turns, m(s.tokens.input), m(s.tokens.cached), m(s.tokens.output), s.secs / 3600, s.wall / 3600, s.peak
        );
        for r in &s.models {
            eprintln!("  modelo {:24} {:>9.1}M {:>7.1}M {:>5} tareas", r.name, m(r.tokens.input_total()), m(r.tokens.output), r.tasks);
        }
        for r in &s.agents {
            eprintln!("  agente {:?} {:.1}M {} tareas {} h", r.agent, m(r.tokens.total()), r.tasks, r.secs / 3600);
        }
        for r in s.projects.iter().take(8) {
            eprintln!("  proyecto {} {:.1}M {} tareas", r.name, m(r.tokens.total()), r.tasks);
        }
        for r in s.top.iter().take(8) {
            eprintln!("  tarea {:?} {:50} {} {:.1}M/{:.2}M {}min", r.agent, r.title, r.project, m(r.tokens.input_total()), m(r.tokens.output), r.secs / 60);
        }
        eprintln!("  herramientas {} ({} fallos) {:?}", s.tool_calls, s.tool_errors, &s.tools[..s.tools.len().min(6)]);
        eprintln!("  compactaciones {} subagentes {} +{} -{} ${:.0} mediana {}", s.compactions, s.subagents, s.added, s.removed, s.cost, s.median_task);
        eprintln!("  días activos {} de {}", s.active_days(), s.days.len());
    }
}
