//! Topic of an agent when it does not set one in the tab title:
//!
//! - **Claude Code** started with `/goal`: Claude Code only summarizes the topic of normal
//!   messages; with a slash command it stays on "Claude Code". The goal is in its transcript
//!   (`~/.claude/projects/<folder>/<session>.jsonl`), as command output:
//!   `<local-command-stdout>Goal set: …</local-command-stdout>`.
//! - **Antigravity** (`agy`): generates a short title for each conversation and stores it in
//!   `~/.gemini/antigravity*/conversation_summaries.db` (`title`). Each process holds open
//!   `presence/<id>.lock`, which identifies which conversation that tab is running.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::restore;

/// Maximum polling frequency: checked on each pane output.
const EVERY: Duration = Duration::from_secs(2);
/// Maximum bytes read at once. A long session transcript is megabytes and is read on the main
/// thread: the rest is read on subsequent ticks.
const CHUNK: u64 = 4 << 20;

/// The notice is the entire text of a message (`"content":"…"` or `"text":"…"`): the quotes
/// distinguish it from the same text quoted inside another message (in a tool, escaped as `\"`).
const START: &[u8] = b"\":\"<local-command-stdout>Goal set: ";
const END: &[u8] = b"</local-command-stdout>\"";

/// Maximum topic length in characters (the tab truncates it earlier with "…").
const MAX_CHARS: usize = 120;

/// Stamp (size and mtime) of `conversation_summaries.db` and its `-wal` to avoid querying SQLite
/// when nothing has changed.
pub(crate) type DbStamp = [(u64, u128); 2];

/// Request to read an Antigravity conversation title in the background.
pub struct AgyQuery {
    pub id: String,
    pub db: PathBuf,
}

struct AgyState {
    id: String,
    stamp: DbStamp,
    pending: bool,
}

/// Known topic of a pane's agent (Claude Code `/goal` or Antigravity summary).
#[derive(Default)]
pub struct GoalWatch {
    /// Claude Code session (id), its transcript path, and how far it has been read.
    session: Option<(String, PathBuf, u64)>,
    /// Active Antigravity conversation.
    agy: Option<AgyState>,
    goal: Option<String>,
    last: Option<Instant>,
}

impl GoalWatch {
    /// Latest known topic, formatted as a single line.
    pub fn goal(&self) -> Option<&str> {
        self.goal.as_deref()
    }

    /// Whether it is time to check again (see `EVERY`).
    pub fn due(&self) -> bool {
        self.last.is_none_or(|t| t.elapsed() >= EVERY)
    }

    /// No tracked agent remains in the pane. Returns `true` if there was a topic.
    pub fn forget(&mut self) -> bool {
        let had = self.goal.is_some();
        *self = GoalWatch { last: self.last, ..Default::default() };
        had
    }

    /// Reads new data from the Claude Code session transcript for these processes (the pane's
    /// foreground processes). Returns `true` if the goal changed.
    pub fn refresh(&mut self, pids: &[i32]) -> bool {
        self.last = Some(Instant::now());
        self.agy = None;
        let Some((id, cwd)) = session(pids) else { return self.forget() };
        // Different session (`/clear`, `/resume`) or no transcript yet: look up its transcript.
        if self.session.as_ref().is_none_or(|(s, _, _)| *s != id) {
            let before = self.goal.take();
            self.session = transcript(&id, cwd.as_deref()).map(|path| (id, path, 0));
            if self.session.is_none() {
                return before.is_some();
            }
        }
        let Some((_, path, offset)) = self.session.as_mut() else { return false };
        let Some((goal, read)) = scan(path, *offset) else { return false };
        *offset = read;
        match goal.as_deref().and_then(topic) {
            Some(g) if self.goal.as_deref() != Some(g.as_str()) => {
                self.goal = Some(g);
                true
            },
            _ => false,
        }
    }

    /// Checks which conversation the pane's `agy` process is running. Returns whether the visible
    /// topic changed (when switching or closing a conversation) and, if SQLite needs querying, the
    /// request to dispatch on a background thread (`read_antigravity`).
    pub fn refresh_antigravity(&mut self, pids: &[i32]) -> (bool, Option<AgyQuery>) {
        self.last = Some(Instant::now());
        self.session = None;
        let Some((db, id)) = antigravity_session(pids) else {
            return (self.forget(), None);
        };
        let stamp = db_stamp(&db);
        match self.agy.as_mut() {
            Some(st) if st.id == id => {
                if st.pending || st.stamp == stamp {
                    return (false, None);
                }
                st.stamp = stamp;
                st.pending = true;
                (false, Some(AgyQuery { id, db }))
            },
            _ => {
                let had = self.goal.take().is_some();
                self.agy = Some(AgyState { id: id.clone(), stamp, pending: true });
                (had, Some(AgyQuery { id, db }))
            },
        }
    }

    /// Receives the title read on another thread for Antigravity conversation `id`.
    /// Returns `true` if the pane topic changed.
    pub fn apply_antigravity(&mut self, id: &str, title: Option<String>) -> bool {
        let Some(st) = self.agy.as_mut().filter(|s| s.id == id) else {
            return false;
        };
        st.pending = false;
        let next = title.as_deref().and_then(topic);
        if next != self.goal {
            self.goal = next;
            true
        } else {
            false
        }
    }
}

/// Reads the conversation title from `conversation_summaries.db` (read-only, including the
/// `-wal`). Intended to be called in the background.
pub fn read_antigravity(q: &AgyQuery) -> Option<String> {
    if !restore::valid_id(&q.id) {
        return None;
    }
    let sql = format!("select title from conversation_summaries where conversation_id = '{}' limit 1", q.id);
    let rows: Vec<serde_json::Value> = crate::os::sqlite_rows(&q.db, &sql)?;
    rows.first()?.get("title")?.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
}

/// Antigravity conversation id held by any of these processes, for resuming it.
pub fn antigravity_conversation(pids: &[i32]) -> Option<String> {
    antigravity_session(pids).map(|(_, id)| id)
}

/// `conversation_summaries.db` path and conversation id held open by any of these Antigravity
/// processes (their `presence/<id>.lock` file).
#[cfg(windows)]
fn antigravity_session(pids: &[i32]) -> Option<(PathBuf, String)> {
    let root = crate::config::home_dir().join(".gemini");
    ["antigravity-cli", "antigravity"].into_iter().find_map(|app| {
        let presence = root.join(app).join("presence");
        std::fs::read_dir(presence).ok()?.flatten().find_map(|entry| {
            let path = entry.path();
            let (db, id) = antigravity_lock(&path)?;
            (db.is_file() && ffi::proc::file_in_use_by(&path, pids)).then_some((db, id))
        })
    })
}

#[cfg(unix)]
fn antigravity_session(pids: &[i32]) -> Option<(PathBuf, String)> {
    pids.iter().find_map(|&pid| {
        ffi::proc::open_files(pid).into_iter().find_map(|path| {
            let (db, id) = antigravity_lock(&path)?;
            db.is_file().then_some((db, id))
        })
    })
}

/// If `path` is `<root>/presence/<id>.lock`, returns `(<root>/conversation_summaries.db, id)`.
fn antigravity_lock(path: &Path) -> Option<(PathBuf, String)> {
    let name = path.file_name()?.to_str()?;
    let id = name.strip_suffix(".lock")?;
    if !restore::valid_id(id) {
        return None;
    }
    let presence = path.parent()?;
    if presence.file_name()?.to_str()? != "presence" {
        return None;
    }
    let root = presence.parent()?;
    Some((root.join("conversation_summaries.db"), id.to_string()))
}

fn file_stamp(path: &Path) -> (u64, u128) {
    let Ok(m) = std::fs::metadata(path) else { return (0, 0) };
    // SQLite on Linux may create an empty WAL on a read-only query.
    // The first written byte must still trigger a new query.
    if m.len() == 0 {
        return (0, 0);
    }
    let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    (m.len(), t)
}

pub(crate) fn db_stamp(db: &Path) -> DbStamp {
    let mut wal = db.as_os_str().to_os_string();
    wal.push("-wal");
    [file_stamp(db), file_stamp(Path::new(&wal))]
}

/// Claude Code session id and working directory for any of these processes.
fn session(pids: &[i32]) -> Option<(String, Option<String>)> {
    let dirs = restore::claude_dirs();
    pids.iter().find_map(|pid| {
        dirs.iter().find_map(|d| {
            let text = std::fs::read_to_string(d.join("sessions").join(format!("{pid}.json"))).ok()?;
            let id = restore::json_str(&text, "sessionId").filter(|id| restore::valid_id(id))?;
            Some((id.to_string(), restore::json_str(&text, "cwd").map(str::to_string)))
        })
    })
}

/// Transcript for session `id`: `projects/<folder>/<id>.jsonl`, where the folder is the startup
/// path with every non-alphanumeric character replaced by `-`.
fn transcript(id: &str, cwd: Option<&str>) -> Option<PathBuf> {
    let name = format!("{id}.jsonl");
    restore::claude_dirs().into_iter().find_map(|d| {
        let projects = d.join("projects");
        if let Some(cwd) = cwd {
            let dir = projects.join(slug(cwd));
            if dir.is_dir() {
                // The transcript appears on the first message.
                return Some(dir.join(&name)).filter(|p| p.is_file());
            }
        }
        // Very long paths are shortened with a hash: search all project directories.
        std::fs::read_dir(&projects).ok()?.flatten().map(|e| e.path().join(&name)).find(|p| p.is_file())
    })
}

fn slug(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Reads `path` starting at `from` (at most `CHUNK`): returns the latest goal found and the new
/// read offset. If the file shrank, it is a different file: read from the beginning.
fn scan(path: &Path, from: u64) -> Option<(Option<String>, u64)> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let from = if len < from { 0 } else { from };
    if len == from {
        return Some((None, from));
    }
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut buf = Vec::new();
    file.take((len - from).min(CHUNK)).read_to_end(&mut buf).ok()?;
    let (goal, used) = last_goal(&buf);
    Some((goal, from + used as u64))
}

/// Latest goal in `buf` and how much of `buf` is considered consumed: a truncated notice at the
/// end (mid-write or split across reads) will be re-read in full next time.
fn last_goal(buf: &[u8]) -> (Option<String>, usize) {
    let mut goal = None;
    let mut done = 0;
    for start in memchr::memmem::find_iter(buf, START) {
        let text = start + START.len();
        let Some(n) = memchr::memmem::find(&buf[text..], END) else { return (goal, start) };
        // Embedded inside a JSON string, with its escapes (`\n`, `\"`…).
        let raw = String::from_utf8_lossy(&buf[text..text + n]);
        goal = Some(serde_json::from_str::<String>(&format!("\"{raw}\"")).unwrap_or_else(|_| raw.into_owned()));
        done = text + n;
    }
    (goal, buf.len().saturating_sub(START.len() - 1).max(done))
}

/// Formats the goal as a single capitalized line within the max length.
fn topic(goal: &str) -> Option<String> {
    let line = goal.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = line.chars();
    let first = chars.next()?;
    let mut out: String = first.to_uppercase().chain(chars).collect();
    if let Some((cut, _)) = out.char_indices().nth(MAX_CHARS) {
        out.truncate(out[..cut].rfind(' ').filter(|&i| i > cut / 2).unwrap_or(cut));
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"type":"user","message":{"role":"user","content":"<local-command-stdout>Goal set: mejora el \"rendimiento\"\nde la app</local-command-stdout>"}}"#;

    #[test]
    fn reads_the_last_goal() {
        let other = LINE.replace("mejora", "revisa");
        let buf = format!("{{\"type\":\"ai\"}}\n{LINE}\n{other}\n");
        let (goal, used) = last_goal(buf.as_bytes());
        assert_eq!(goal.as_deref(), Some("revisa el \"rendimiento\"\nde la app"));
        assert!(buf.len() - used < START.len());
        assert_eq!(topic(&goal.unwrap()).as_deref(), Some("Revisa el \"rendimiento\" de la app"));
    }

    #[test]
    fn a_cut_goal_is_read_again() {
        let cut = &LINE[..LINE.find("de la app").unwrap()];
        let (goal, used) = last_goal(cut.as_bytes());
        assert_eq!(goal, None);
        assert_eq!(&cut[used..used + START.len()], std::str::from_utf8(START).unwrap());
        assert_eq!(last_goal(b"nada").0, None);
    }

    #[test]
    fn a_quoted_goal_is_not_a_goal() {
        // Same string nested inside another message (written or read by a tool).
        let quoted = serde_json::to_string(LINE).unwrap();
        assert_eq!(last_goal(quoted.as_bytes()).0, None);
    }

    #[test]
    fn long_goals_are_cut_at_a_word() {
        let long = "palabra ".repeat(40);
        let t = topic(&long).unwrap();
        assert!(t.starts_with("Palabra palabra") && t.ends_with("palabra…"), "{t}");
        assert!(t.chars().count() <= MAX_CHARS + 1);
        assert_eq!(topic("  \n "), None);
    }

    #[test]
    fn project_folder_of_a_path() {
        assert_eq!(slug("/Users/midu/Dev/mid.term"), "-Users-midu-Dev-mid-term");
    }

    #[test]
    fn follows_the_transcript_as_it_grows() {
        let dir = std::env::temp_dir().join(format!("midterm-goal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        std::fs::write(&path, "{\"type\":\"user\"}\n").unwrap();
        let (goal, at) = scan(&path, 0).unwrap();
        assert_eq!(goal, None);
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut f, format!("{LINE}\n").as_bytes()).unwrap();
        drop(f);
        let (goal, at) = scan(&path, at).unwrap();
        assert!(goal.is_some_and(|g| g.starts_with("mejora")));
        assert_eq!(scan(&path, at).unwrap().0, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn extracts_antigravity_lock_path() {
        let p = Path::new("/Users/x/.gemini/antigravity-cli/presence/bb0bf267-f112-4214-b1fd-ab7709f594ea.lock");
        let (db, id) = antigravity_lock(p).unwrap();
        assert_eq!(db, PathBuf::from("/Users/x/.gemini/antigravity-cli/conversation_summaries.db"));
        assert_eq!(id, "bb0bf267-f112-4214-b1fd-ab7709f594ea");
        assert!(antigravity_lock(Path::new("/tmp/other/abc.lock")).is_none());
        assert!(antigravity_lock(Path::new("/tmp/presence/bad'id.lock")).is_none());
    }

    #[test]
    fn empty_wal_is_not_a_new_revision() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("summary.db");
        let wal = dir.path().join("summary.db-wal");
        std::fs::write(&db, "base").unwrap();
        let before = db_stamp(&db);
        std::fs::write(&wal, "").unwrap();
        assert_eq!(db_stamp(&db), before);
        std::fs::write(&wal, "first change").unwrap();
        let after = db_stamp(&db);
        assert_ne!(after, before);
        std::fs::write(&wal, "").unwrap();
        assert_ne!(db_stamp(&db), after);
    }

    #[test]
    fn reads_antigravity_summary_from_wal_db_and_applies_to_watch() {
        // Bundled with macOS; on Linux, only if installed (without it, no title is available).
        if !std::path::Path::new("/usr/bin/sqlite3").exists() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("midterm-agy-goal-{}", std::process::id()));
        let presence = dir.join("presence");
        std::fs::create_dir_all(&presence).unwrap();
        let db = dir.join("conversation_summaries.db");
        let id = "conv-1234-abcd";
        let output = std::process::Command::new("/usr/bin/sqlite3")
            .args([
                "-init",
                "/dev/null",
                db.to_str().unwrap(),
                "pragma journal_mode=wal; \
                 create table conversation_summaries (conversation_id text primary key, title text); \
                 insert into conversation_summaries values ('conv-1234-abcd', 'Resumen de prueba');",
            ])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "wal");

        let lock = presence.join(format!("{id}.lock"));
        let _held = std::fs::File::create(&lock).unwrap();
        let mut watch = GoalWatch::default();
        let (changed, q) = watch.refresh_antigravity(&[std::process::id() as i32]);
        assert!(!changed);
        let q = q.expect("should detect active lock and request sqlite read");
        assert_eq!(q.id, id);
        assert_eq!(antigravity_conversation(&[std::process::id() as i32]).as_deref(), Some(id));
        // While a read is in flight, do not launch another.
        assert!(watch.refresh_antigravity(&[std::process::id() as i32]).1.is_none());

        let title = read_antigravity(&q);
        assert_eq!(title.as_deref(), Some("Resumen de prueba"));
        // Ignores responses for another conversation.
        assert!(!watch.apply_antigravity("other-id", title.clone()));
        assert!(watch.apply_antigravity(id, title));
        assert_eq!(watch.goal(), Some("Resumen de prueba"));
        // Without changes in the database, do not query again.
        assert!(watch.refresh_antigravity(&[std::process::id() as i32]).1.is_none());

        drop(_held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
