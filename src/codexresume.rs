//! Which Codex conversation a pane is running, so it can be resumed (`codex resume <id>`).
//!
//! Codex neither keeps it open nor records it per process (they all go through a shared daemon),
//! and a folder can have several at once. There are two ways to know:
//!
//! - **Codex reports it** (`OSC 7577`, Program Resume Protocol): it sends the command that resumes
//!   it, signed with the key midterm leaves in `OSC7577_TOKEN`. Only the id is taken from there: a
//!   command coming from the terminal is never executed. Codex does not send it with full disk
//!   access, with options on its command line or on Windows.
//! - **The title**: by default it is "name | project", and Codex records the name and folder of each
//!   conversation in `~/.codex/state_N.sqlite` before showing it. It only counts if there is a
//!   single conversation with that name in that folder: when in doubt, none is resumed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::goal::{db_stamp, DbStamp};
use crate::pane::clean_title;

/// The variable with the key for each pane's reports.
pub const TOKEN_ENV: &str = "OSC7577_TOKEN";

/// How far off a report's time may be, in seconds: an older one is a replay (a `cat` of something
/// recorded).
const MAX_SKEW: i64 = 60;

/// A Codex conversation id (a UUID). It goes into a shell command.
fn valid_thread(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

// ───────────────────────── What Codex reports (OSC 7577) ─────────────────────────

/// The `OSC 7577` reports of a pane.
pub struct Reports {
    token: String,
    /// Process and time of the last accepted report.
    last: Option<(i32, i64)>,
    thread: Option<(i32, String)>,
}

impl Reports {
    pub fn new(token: String) -> Reports {
        Reports { token, last: None, thread: None }
    }

    /// The reported conversation and the process running it: only valid while that process stays in
    /// the pane's foreground.
    pub fn thread(&self) -> Option<&(i32, String)> {
        self.thread.as_ref()
    }

    /// Reads a report (what follows `7577;`). Without the right signature nothing else is looked at:
    /// it could come from any output. A signed one that makes no sense, or belongs to another
    /// program, leaves the pane without a conversation.
    pub fn read(&mut self, body: &[u8], now: i64) {
        let Some(text) = self.signed(body) else { return };
        let number = |f: &HashMap<&str, &str>, k: &str| f.get(k).and_then(|v| v.parse::<i64>().ok());
        let fields = fields(text);
        let owner = fields.as_ref().and_then(|f| Some((i32::try_from(number(f, "pid")?).ok()?, number(f, "time")?)));
        let (Some(fields), Some((pid, time))) = (fields, owner) else {
            self.thread = None;
            return;
        };
        let known = self.last.filter(|(p, _)| *p == pid);
        if now.abs_diff(time) > MAX_SKEW as u64 || known.is_some_and(|(_, t)| time < t) {
            return;
        }
        let thread = thread_of(&fields);
        // Another program having nothing to resume does not change what Codex said.
        if thread.is_some() || known.is_some() {
            self.last = Some((pid, time));
            self.thread = thread.map(|id| (pid, id));
        }
    }

    /// The report without its signature (`:mac=…`, always last), if it is this pane's.
    fn signed<'a>(&self, body: &'a [u8]) -> Option<&'a str> {
        let (text, mac) = body.split_at_checked(body.len().checked_sub(":mac=".len() + 64)?)?;
        let sum = Sha256::new_with_prefix(text).chain_update(b":").chain_update(&self.token).finalize();
        let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        (mac.strip_prefix(b":mac=")? == hex.as_bytes()).then(|| std::str::from_utf8(text).unwrap_or_default())
    }
}

/// The `key=value` fields of a report. `None` if any of them is malformed or repeated.
fn fields(text: &str) -> Option<HashMap<&str, &str>> {
    let mut out = HashMap::new();
    for field in text.split(':') {
        let (k, v) = field.split_once('=')?;
        if out.insert(k, v).is_some() {
            return None;
        }
    }
    Some(out)
}

/// The conversation id if the command is `codex resume <id>`. `need` asks for things not done here
/// (such as opening in another folder).
fn thread_of(fields: &HashMap<&str, &str>) -> Option<String> {
    if fields.contains_key("clear") || fields.contains_key("need") {
        return None;
    }
    let text = |v: &str| {
        let text = String::from_utf8(STANDARD.decode(v).ok()?).ok()?;
        (!text.contains(char::is_control)).then_some(text)
    };
    if let Some(cwd) = fields.get("cwd") {
        text(cwd)?;
    }
    let argv = fields.get("argv")?.split(',').map(text).collect::<Option<Vec<_>>>()?;
    let id = match argv.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [exe, "resume", id] | [exe, "resume", id, "--no-daemon"] => {
            // Some installs append the platform to the binary name.
            Path::new(exe).file_name()?.to_str()?.starts_with("codex").then_some(id)?
        },
        _ => return None,
    };
    valid_thread(id).then(|| id.to_string())
}

// ───────────────────────── The title ─────────────────────────

/// The conversation a title shows in a folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    name: String,
    cwd: String,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    name: Option<String>,
    /// Started by the user and not archived.
    usable: i64,
}

impl Query {
    /// `title`, already through `clean_title`, of a Codex running in `cwd`. `None` if it is not
    /// "name | project": still unnamed, or with other items chosen in its configuration.
    pub fn new(title: &str, cwd: &Path) -> Option<Query> {
        let (name, project) = title.rsplit_once(" | ")?;
        // The project is the repository root or the folder itself.
        let ours = cwd.ancestors().filter_map(Path::file_name).any(|d| shown_as(&plain(&d.to_string_lossy()), project));
        (ours && !name.is_empty()).then(|| Some(Query { name: name.into(), cwd: cwd.to_str()?.into() }))?
    }

    /// Looks it up in the Codex database. Runs `sqlite3`: a few milliseconds.
    pub fn run(&self) -> Option<String> {
        self.run_in(&database()?)
    }

    fn run_in(&self, db: &Path) -> Option<String> {
        // Conversations in the old format keep their name in `title`, which holds the first
        // message when they have none.
        let sql = format!(
            "select id, coalesce(nullif(trim(name), ''), case when title <> first_user_message then title end) as name, \
             archived = 0 and coalesce(thread_source, 'user') = 'user' as usable from threads where cwd = '{}'",
            self.cwd.replace('\'', "''")
        );
        let rows: Vec<Row> = crate::os::sqlite_rows(db, &sql)?;
        let named = |r: &Row| r.name.as_deref().is_some_and(|n| shown_as(&clean_title(&plain(n)), &self.name));
        let mut found = rows.into_iter().filter(named);
        let one = found.next().filter(|r| r.usable != 0 && valid_thread(&r.id))?;
        found.next().is_none().then_some(one.id)
    }
}

/// `shown` is `full` or its beginning, which Codex cuts with "...".
fn shown_as(full: &str, shown: &str) -> bool {
    full == shown || shown.strip_suffix("...").is_some_and(|start| !start.is_empty() && full.starts_with(start))
}

/// The text as Codex leaves it in a title: on one line and without invisible characters.
fn plain(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{e0100}'..='\u{e01ef}')
    };
    let text: String = text.chars().filter(|&c| c.is_whitespace() || !hidden(c)).collect();
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The database with the Codex conversations: the `state_N.sqlite` with the highest number.
fn database() -> Option<PathBuf> {
    let dir = |key: &str| std::env::var_os(key).filter(|d| !d.is_empty()).map(PathBuf::from);
    let dir = dir("CODEX_SQLITE_HOME")
        .or_else(|| dir("CODEX_HOME"))
        .unwrap_or_else(|| crate::config::home_dir().join(".codex"));
    newest_database(&dir)
}

fn newest_database(dir: &Path) -> Option<PathBuf> {
    let version = |p: &Path| -> Option<u32> {
        p.file_name()?.to_str()?.strip_prefix("state_")?.strip_suffix(".sqlite")?.parse().ok()
    };
    let files = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    files.filter_map(|p| Some((version(&p)?, p))).max().map(|(_, p)| p)
}

/// What is known about a pane's conversation.
#[derive(Debug, PartialEq)]
pub enum Thread {
    Unknown,
    /// Codex reported it.
    Told(String),
    /// Deduced from the title.
    Titled(String),
    /// It has to be looked up (on another thread) and the result passed to `Watch::answer` with
    /// this number.
    Ask(u64, Query),
}

/// The conversation deduced from a pane's title. Once found it holds until the title changes (see
/// `forget`), so another one that later gets the same name does not confuse it.
#[derive(Default)]
pub struct Watch {
    seen: Option<Seen>,
    asked: u64,
}

struct Seen {
    pgid: i32,
    query: Query,
    /// State of the database when it was looked up: if it was not there, wait until this changes.
    stamp: DbStamp,
    thread: Option<String>,
    asking: bool,
}

impl Watch {
    /// The title changed: it may be another conversation, even if it gets the same name again.
    pub fn forget(&mut self) {
        self.seen = None;
    }

    /// The conversation of `query`, from the Codex in process group `pgid`. With `wait` it is looked
    /// up right away if needed.
    pub fn thread(&mut self, pgid: i32, query: Query, wait: bool) -> Thread {
        let db = database();
        let stamp = db.as_deref().map(db_stamp).unwrap_or_default();
        self.thread_in(pgid, query, wait, stamp, |q| q.run_in(db.as_deref()?))
    }

    fn thread_in(
        &mut self,
        pgid: i32,
        query: Query,
        wait: bool,
        stamp: DbStamp,
        run: impl FnOnce(&Query) -> Option<String>,
    ) -> Thread {
        if let Some(seen) = self.seen.as_ref().filter(|s| s.pgid == pgid && s.query == query) {
            if let Some(id) = &seen.thread {
                return Thread::Titled(id.clone());
            }
            if seen.asking && !wait || !seen.asking && seen.stamp == stamp {
                return Thread::Unknown;
            }
        }
        let thread = if wait { run(&query) } else { None };
        self.asked += 1;
        self.seen = Some(Seen { pgid, query: query.clone(), stamp, thread: thread.clone(), asking: !wait });
        match thread {
            Some(id) => Thread::Titled(id),
            None if wait => Thread::Unknown,
            None => Thread::Ask(self.asked, query),
        }
    }

    /// The result of looking up question number `asked`.
    pub fn answer(&mut self, asked: u64, thread: Option<String>) {
        if let Some(seen) = self.seen.as_mut().filter(|s| s.asking && self.asked == asked) {
            seen.asking = false;
            seen.thread = thread;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01a2d5d0-5fdf-75c2-912f-f351e62a7fb0";
    const OTHER: &str = "01a2d5d0-ae87-71e3-b1c0-70f44214b185";
    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn sign(text: &str, token: &str) -> Vec<u8> {
        let sum = Sha256::digest(format!("{text}:{token}"));
        let hex: String = sum.iter().map(|b| format!("{b:02x}")).collect();
        format!("{text}:mac={hex}").into_bytes()
    }

    fn argv(args: &[&str]) -> String {
        args.iter().map(|a| STANDARD.encode(a)).collect::<Vec<_>>().join(",")
    }

    fn resume(pid: i32, time: i64, id: &str) -> String {
        format!("pid={pid}:time={time}:argv={}", argv(&["/opt/codex/bin/codex", "resume", id]))
    }

    fn reports() -> Reports {
        let mut r = Reports::new(TOKEN.into());
        r.read(&sign(&resume(7, 1000, ID), TOKEN), 1000);
        assert_eq!(r.thread(), Some(&(7, ID.to_string())));
        r
    }

    #[test]
    fn codex_tells_its_thread_and_clears_it() {
        let mut r = reports();
        // Another conversation of the same Codex, with the folder and without the shared daemon.
        let args = argv(&["/opt/codex-aarch64-apple-darwin", "resume", OTHER, "--no-daemon"]);
        r.read(&sign(&format!("pid=7:time=1002:argv={args}:cwd={}", STANDARD.encode("/x/año")), TOKEN), 1002);
        assert_eq!(r.thread(), Some(&(7, OTHER.to_string())));
        r.read(&sign("pid=7:time=1002:clear=1", TOKEN), 1003);
        assert_eq!(r.thread(), None);
    }

    #[test]
    fn unsigned_repeated_and_foreign_reports_change_nothing() {
        let mut r = reports();
        let other = resume(7, 1001, OTHER);
        let mut keep = |body: &[u8], now: i64| {
            r.read(body, now);
            assert_eq!(r.thread(), Some(&(7, ID.to_string())), "{}", String::from_utf8_lossy(body));
        };
        keep(other.as_bytes(), 1001);
        keep(&sign(&other, "otra-clave-de-otro-panel"), 1001);
        keep(&sign("pid=7:time=1001:clear=1", ""), 1001);
        keep(b"?", 1001);
        keep(b"", 1001);
        // With something after the signature, or with the signature in uppercase.
        let mut tail = sign(&other, TOKEN);
        tail.extend_from_slice(b":x=1");
        keep(&tail, 1001);
        keep(&sign(&other, TOKEN).to_ascii_uppercase(), 1001);
        // Properly signed, but older than the last one, from long ago or from the future.
        keep(&sign(&resume(7, 999, OTHER), TOKEN), 1001);
        keep(&sign(&other, TOKEN), 1001 + MAX_SKEW + 1);
        keep(&sign(&resume(7, 1100, OTHER), TOKEN), 1001);
        keep(&sign(&resume(7, i64::MIN, OTHER), TOKEN), 1001);
        // Another program in the pane with nothing to resume.
        keep(&sign("pid=8:time=1001:clear=1", TOKEN), 1001);
        keep(&sign(&format!("pid=8:time=1001:argv={}", argv(&["pi", "--session", "1"])), TOKEN), 1001);
    }

    #[test]
    fn only_codex_resume_with_a_thread_id_is_accepted() {
        let codex = "/opt/codex";
        let bad = [
            format!("argv={}", argv(&[codex, "resume", "--last"])),
            format!("argv={}", argv(&[codex, "resume", "$(rm -rf ~)"])),
            format!("argv={}", argv(&[codex, "resume", ID, "--yolo"])),
            format!("argv={}", argv(&[codex, "exec", ID])),
            format!("argv={}", argv(&["/bin/rm", "resume", ID])),
            format!("argv={}", argv(&[codex, "resume", &format!("{ID}\n")])),
            format!("argv={}:need=cwd", argv(&[codex, "resume", ID])),
            format!("argv={}:cwd=%%%", argv(&[codex, "resume", ID])),
            format!("argv={0}:argv={0}", argv(&[codex, "resume", ID])),
            format!("argv=*{}", argv(&[codex, "resume", ID])),
            "argv".into(),
            "argv=".into(),
            String::new(),
        ];
        for body in bad {
            let mut r = reports();
            r.read(&sign(&format!("pid=7:time=1001:{body}"), TOKEN), 1001);
            assert_eq!(r.thread(), None, "{body}");
        }
    }

    #[test]
    fn the_title_says_the_thread_and_the_project() {
        let cwd = Path::new("/Users/yo/Dev/midterm/src");
        let name = |title: &str| Query::new(title, cwd).map(|q| q.name);
        assert_eq!(name("Arreglar tests | midterm").as_deref(), Some("Arreglar tests"));
        assert_eq!(name("Arreglar tests | src").as_deref(), Some("Arreglar tests"));
        assert_eq!(name("a | b | midterm").as_deref(), Some("a | b"));
        // Unnamed, from another project or with other items.
        assert_eq!(name("midterm"), None);
        assert_eq!(name("Arreglar tests"), None);
        assert_eq!(name("Arreglar tests | otro"), None);
        assert_eq!(name("midterm | main"), None);
        assert_eq!(name(" | midterm"), None);
        // Codex cuts long names.
        let long = Path::new("/x/un-proyecto-de-nombre-muy-largo");
        assert!(Query::new("hola | un-proyecto-de-nombre...", long).is_some());
        assert_eq!(plain(" a\n\tb\u{200b}c  d\u{7} "), "a bc d");
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_only_thread_with_that_name_in_the_folder() {
        // Ships with macOS; on Linux, only if installed.
        if !Path::new("/usr/bin/sqlite3").exists() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        for other in ["state_4.sqlite", "state_x.sqlite", "logs_20.sqlite"] {
            std::fs::write(dir.path().join(other), "").unwrap();
        }
        let db = dir.path().join("state_10.sqlite");
        let run = |sql: &str| {
            let out =
                crate::os::command("/usr/bin/sqlite3").args(["-init", "/dev/null"]).arg(&db).arg(sql).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        run("create table threads (id text, cwd text, name text, title text, first_user_message text, \
             thread_source text, archived integer)");
        assert_eq!(newest_database(dir.path()).as_deref(), Some(db.as_path()));
        let uuid = |n: u32| format!("01a2d5d0-5fdf-75c2-912f-{n:012}");
        let long = "Un nombre tan largo que no cabe entero en el título de la terminal";
        let rows = [
            (1, "/x/app", "'hola'", "hola", "user", 0),
            (2, "/x/otra", "'hola'", "hola", "user", 0),
            (3, "/x/app", "'dos veces'", "", "user", 0),
            (4, "/x/app", "'dos  veces'", "", "user", 0),
            (5, "/x/app", "null", "Nombre antiguo", "user", 0),
            (6, "/x/app", "null", "primer mensaje", "user", 0),
            (7, "/x/app", "'archivada'", "", "user", 1),
            (8, "/x/app", "'de un subagente'", "", "subagent", 0),
            (9, "/x/app", &format!("'{long}'"), "", "user", 0),
            (10, "/x/app", "'✨ ¿Cómo va?'", "", "user", 0),
            (11, "/x/l''app", "'hola'", "", "user", 0),
        ];
        for (n, cwd, name, title, source, archived) in rows {
            run(&format!(
                "insert into threads values ('{}', '{cwd}', {name}, '{title}', 'primer mensaje', '{source}', {archived})",
                uuid(n)
            ));
        }
        let find = |name: &str, cwd: &str| {
            let project = cwd.rsplit('/').next().unwrap();
            let title = clean_title(&format!("⠋ {name} | {project}"));
            Query::new(&title, Path::new(cwd)).unwrap().run_in(&db)
        };
        assert_eq!(find("hola", "/x/app"), Some(uuid(1)));
        assert_eq!(find("hola", "/x/otra"), Some(uuid(2)));
        assert_eq!(find("hola", "/x/l'app"), Some(uuid(11)));
        assert_eq!(find("Nombre antiguo", "/x/app"), Some(uuid(5)));
        assert_eq!(find("✨ ¿Cómo va?", "/x/app"), Some(uuid(10)));
        let cut: String = long.chars().take(45).collect();
        assert_eq!(find(&format!("{cut}..."), "/x/app"), Some(uuid(9)));
        // When in doubt, none.
        for name in ["dos veces", "primer mensaje", "archivada", "de un subagente", "no está"] {
            assert_eq!(find(name, "/x/app"), None, "{name}");
        }
    }

    #[test]
    fn a_found_thread_lasts_until_the_title_changes() {
        let query = |name: &str| Query { name: name.into(), cwd: "/x".into() };
        let (one, two): (DbStamp, DbStamp) = ([(1, 1), (0, 0)], [(2, 2), (0, 0)]);
        let never = |_: &Query| -> Option<String> { panic!("no hacía falta buscar") };
        let mut w = Watch::default();
        // In the background: asked once, then wait for the answer.
        assert_eq!(w.thread_in(1, query("a"), false, one, never), Thread::Ask(1, query("a")));
        assert_eq!(w.thread_in(1, query("a"), false, two, never), Thread::Unknown);
        w.answer(1, None);
        // It was not there: only looked up again if the database changes.
        assert_eq!(w.thread_in(1, query("a"), true, one, never), Thread::Unknown);
        assert_eq!(w.thread_in(1, query("a"), false, two, never), Thread::Ask(2, query("a")));
        w.answer(1, Some("vieja".into()));
        assert_eq!(w.thread_in(1, query("a"), false, two, never), Thread::Unknown);
        w.answer(2, Some("x".into()));
        assert_eq!(w.thread_in(1, query("a"), true, one, never), Thread::Titled("x".into()));
        // Another Codex, another title or the same one set again: looked up again.
        assert_eq!(w.thread_in(2, query("a"), true, one, |_| None), Thread::Unknown);
        assert_eq!(w.thread_in(2, query("b"), true, one, |_| Some("y".into())), Thread::Titled("y".into()));
        w.forget();
        w.answer(2, Some("z".into()));
        assert_eq!(w.thread_in(2, query("b"), false, one, never), Thread::Ask(5, query("b")));
        // On exit, do not wait for a lookup in progress.
        assert_eq!(w.thread_in(2, query("b"), true, one, |_| Some("y".into())), Thread::Titled("y".into()));
    }
}
