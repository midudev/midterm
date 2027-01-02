//! Agent usage: input and output tokens, models, tasks, and working time, extracted from the
//! logs each agent stores on this Mac (Claude Code in `~/.claude/projects`, Codex in
//! `~/.codex/sessions`…). Nothing leaves the machine.
//!
//! Each file is read only once: what is extracted from it is saved in `stats.json` (in the data
//! directory) along with its size and modification date, and is only re-read if it changes. New
//! files are read in parallel. This module aggregates the data and summarizes it by period
//! (`Summary`); the view is in `view`.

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

/// Between two records of a task separated by more than this, the agent was not working (waiting
/// for the user or the session was closed): that gap does not count as agent time.
pub const IDLE: u64 = 10 * 60;

/// Format version of `stats.json`: if what is extracted from each file changes, everything is
/// re-read.
const CACHE_VERSION: u32 = 5;

/// Tokens for one model in one hour of a task.
#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug, PartialEq)]
pub struct Use {
    /// Hours since 1970 (UTC).
    #[serde(rename = "h")]
    pub hour: u32,
    /// Index of the model in `Task::models`.
    #[serde(rename = "m")]
    pub model: u16,
    /// Model responses.
    #[serde(rename = "n")]
    pub calls: u32,
    /// Input that did not come from cache (including cache writes).
    #[serde(rename = "i")]
    pub input: u64,
    /// Input read from the provider's cache.
    #[serde(rename = "r")]
    pub cached: u64,
    /// Output, including reasoning.
    #[serde(rename = "o")]
    pub output: u64,
}

/// A task: a conversation with an agent (a Claude Code session, a Codex thread…).
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Task {
    #[serde(with = "agent_name")]
    pub agent: Agent,
    pub id: String,
    /// Directory where it was launched.
    #[serde(default)]
    pub cwd: String,
    /// Title assigned by the agent or, otherwise, the start of the first message.
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub uses: Vec<Use>,
    /// Work spans (seconds since 1970): consecutive records with no gaps longer than `IDLE`.
    #[serde(default)]
    pub spans: Vec<(u64, u64)>,
    /// User messages (turns).
    #[serde(default)]
    pub turns: u32,
    /// Tool calls, by name.
    #[serde(default)]
    pub tools: Vec<(String, u32)>,
    /// Tool calls that failed.
    #[serde(default)]
    pub tool_errors: u32,
    /// Number of times the context was compacted.
    #[serde(default)]
    pub compactions: u32,
    /// Subagents spawned.
    #[serde(default)]
    pub subagents: u32,
    /// Lines added and removed (if recorded by the agent).
    #[serde(default)]
    pub added: u64,
    #[serde(default)]
    pub removed: u64,
    /// Cost calculated by the agent itself at API prices, in USD (if recorded).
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

    /// Merges another part of the same task (a subagent, a session resumed in another file).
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

/// Merges spans that touch or are less than `IDLE` apart.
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

/// Merges only overlapping spans: time with at least one agent working.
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

/// Accumulates data read from a file.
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

    /// Activity occurred at `t` (seconds since 1970).
    pub fn at(&mut self, t: u64) {
        if t > 0 {
            self.times.push(t);
        }
    }

    /// A model response at `t`.
    pub fn add(&mut self, t: u64, model: &str, input: u64, cached: u64, output: u64) {
        self.add_calls(t, model, input, cached, output, 1);
    }

    /// `calls` model responses that finished at `t` (for agents that log per turn).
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

/// The title on a single line, capped at 120 characters.
pub(crate) fn clean_title(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match one.char_indices().nth(120) {
        Some((i, _)) => format!("{}…", one[..i].trim_end()),
        None => one,
    }
}

/// Seconds since 1970 from an RFC 3339 timestamp ("2026-11-20T23:11:30.152Z").
pub fn rfc3339(s: &str) -> u64 {
    s.parse::<jiff::Timestamp>().map_or(0, |d| d.as_second().max(0) as u64)
}

/// The quoted text following `key` (including its quotes: `"cwd":"`), without unescaping.
pub fn raw_str<'a>(line: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let at = memchr::memmem::find(line, key)? + key.len();
    let len = memchr::memchr(b'"', &line[at..])?;
    std::str::from_utf8(&line[at..at + len]).ok()
}

/// Like `raw_str`, using the last occurrence of `key`.
pub fn raw_str_last<'a>(line: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let at = memchr::memmem::rfind(line, key)? + key.len();
    let len = memchr::memchr(b'"', &line[at..])?;
    std::str::from_utf8(&line[at..at + len]).ok()
}

pub fn has(line: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(line, needle).is_some()
}

/// Lines of a JSONL file (excluding blank ones), one at a time in the same buffer: an 80 MB log
/// is not loaded in full (with several threads reading at once, that would be hundreds of MB).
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

// ───────────────────────── Files and cache ─────────────────────────

type Parse = fn(&Path, &mut Lines) -> Vec<Task>;

/// What is read for each agent: the files and how to extract tasks from one.
struct Source {
    files: Vec<PathBuf>,
    parse: Parse,
}

/// Data read from a single file.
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

/// File size and modification time, to detect changes. `None` if missing.
///
/// For a SQLite database this also includes its `-wal`: while its app is open, the latest data
/// lives there and the main database file does not change until checkpointed. An empty one does
/// not count, as the query itself can create it.
fn stamp(path: &Path) -> Option<(u64, (u64, u32))> {
    let of = |path: &Path| {
        let meta = std::fs::metadata(path).ok()?;
        let m = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
        Some((meta.len(), (m.as_secs(), m.subsec_nanos())))
    };
    let (len, modified) = of(path)?;
    let wal = path.extension().filter(|e| *e == "db").and_then(|_| of(&path.with_extension("db-wal")));
    Some(match wal {
        Some((wal_len, wal_modified)) if wal_len > 0 => (len + wal_len, modified.max(wal_modified)),
        _ => (len, modified),
    })
}

/// Files in `dir` (and its subdirectories, up to `depth` levels) matching `keep`.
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

/// Reading progress: files read out of the total to read.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
}

/// All loaded data, already merged by task.
pub struct Data {
    pub tasks: Vec<Task>,
    /// When it was loaded (seconds since 1970).
    pub at: u64,
}

/// Reads logs from all agents (unchanged files come from `stats.json`) and saves the cache when
/// done. Slow: runs on another thread.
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
            let _ = crate::os::write_private_cache(&path, &json);
        }
    }
    let mut tasks: Vec<Task> = cache.files.into_values().flat_map(|e| e.tasks).collect();
    tasks = join(tasks);
    let now = crate::restore::now_secs();
    if full {
        codex::titles(home, &mut tasks);
        others::antigravity_cwds(home, &mut tasks);
    } else {
        // `WeekUsage` does not use Codex titles; it only needs `antigravity_cwds` if some recent
        // Antigravity task is missing its `cwd`.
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

/// Reads new or changed files (in parallel, largest first) and inserts them into the cache.
/// Returns the present files and whether anything changed.
fn scan(home: &Path, cache: &mut Cache, progress: &Progress) -> (HashMap<PathBuf, ()>, bool) {
    let mut present = HashMap::new();
    let mut jobs: Vec<(PathBuf, u64, (u64, u32), Parse)> = Vec::new();
    for src in sources(home) {
        for f in src.files {
            let Some((len, modified)) = stamp(&f) else { continue };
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

/// Merges parts of the same task (same agent and id).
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

/// Loads in the background: the result arrives as `UserEvent::Stats`.
pub fn spawn_load(proxy: winit::event_loop::EventLoopProxy<crate::pane::UserEvent>, progress: Arc<Progress>) {
    let home = crate::config::home_dir();
    let _ = std::thread::Builder::new().name("stats".into()).spawn(move || {
        let data = load(&home, &progress);
        let _ = proxy.send_event(crate::pane::UserEvent::Stats(Box::new(data)));
    });
}

/// Loads usage for the last 7 days in the background (to sort the sidebar):
/// the result arrives as `UserEvent::SidebarUsage` and the full tasks are discarded on the thread.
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
        // Between 10:01:10 and 11:00 there is more than `IDLE` with no activity.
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

    /// While OpenCode is open, the latest data lives in `-wal` and its database does not change
    /// until checkpointed.
    #[cfg(unix)]
    #[test]
    fn opencode_is_read_again_when_only_its_wal_changes() {
        // Ships with macOS; on Linux, only if installed.
        if !Path::new("/usr/bin/sqlite3").exists() {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let db = home.path().join(".local/share/opencode/opencode.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        // Without checkpointing `-wal` on close, as if OpenCode were still open.
        let run = |sql: &str| {
            let out = crate::os::command("/usr/bin/sqlite3")
                .args(["-init", "/dev/null"])
                .arg(&db)
                .args([".dbconfig no_ckpt_on_close on", sql])
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        let message =
            |id: &str, t: u64| format!("insert into session_message values ('{id}', 's1', 'user', {t}, '{{}}');");
        run(&format!(
            "pragma journal_mode=wal; \
             create table session_v2 (id text, directory text, title text, parent_id text); \
             create table session_message (id text, session_id text, type text, time_created integer, data text); \
             insert into session_v2 values ('s1', '/x', 'hola', null); {} pragma wal_checkpoint(truncate);",
            message("m1", 1_796_000_000_000)
        ));
        let mut cache = Cache::default();
        let mut turns = || {
            let (_, changed) = scan(home.path(), &mut cache, &Progress::default());
            (changed, cache.files[&db].tasks[0].turns)
        };
        assert_eq!(turns(), (true, 1));
        assert_eq!(turns(), (false, 1), "sin cambios no se vuelve a leer");

        let before = std::fs::metadata(&db).unwrap();
        run(&message("m2", 1_796_000_060_000));
        let after = std::fs::metadata(&db).unwrap();
        assert_eq!((before.len(), before.modified().unwrap()), (after.len(), after.modified().unwrap()));
        assert_eq!(turns(), (true, 2));
        assert_eq!(turns(), (false, 2));
    }

    /// Against real logs on this Mac: `cargo test stats::tests::real -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real() {
        let t0 = std::time::Instant::now();
        let p = Progress::default();
        let data = load(&crate::config::home_dir(), &p);
        elog!("{} tareas en {:?} ({} ficheros leídos)", data.tasks.len(), t0.elapsed(), p.done.load(Ordering::Relaxed));
        let s = Summary::new(&data.tasks, Period::All, None, data.at);
        let m = |n: u64| n as f64 / 1e6;
        elog!(
            "tareas {} turnos {} entrada {:.1}M (caché {:.1}M) salida {:.1}M · {} h de agente, {} h con alguno · pico {:?}",
            s.tasks, s.turns, m(s.tokens.input), m(s.tokens.cached), m(s.tokens.output), s.secs / 3600, s.wall / 3600, s.peak
        );
        for r in &s.models {
            elog!(
                "  modelo {:24} {:>9.1}M {:>7.1}M {:>5} tareas",
                r.name,
                m(r.tokens.input_total()),
                m(r.tokens.output),
                r.tasks
            );
        }
        for r in &s.agents {
            elog!("  agente {:?} {:.1}M {} tareas {} h", r.agent, m(r.tokens.total()), r.tasks, r.secs / 3600);
        }
        for r in s.projects.iter().take(8) {
            elog!("  proyecto {} {:.1}M {} tareas", r.name, m(r.tokens.total()), r.tasks);
        }
        for r in s.top.iter().take(8) {
            elog!(
                "  tarea {:?} {:50} {} {:.1}M/{:.2}M {}min",
                r.agent,
                r.title,
                r.project,
                m(r.tokens.input_total()),
                m(r.tokens.output),
                r.secs / 60
            );
        }
        elog!("  herramientas {} ({} fallos) {:?}", s.tool_calls, s.tool_errors, &s.tools[..s.tools.len().min(6)]);
        elog!(
            "  compactaciones {} subagentes {} +{} -{} ${:.0} mediana {}",
            s.compactions,
            s.subagents,
            s.added,
            s.removed,
            s.cost,
            s.median_task
        );
        elog!("  días activos {} de {}", s.active_days(), s.days.len());
    }
}
