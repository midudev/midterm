//! Tema de un agente cuando no lo pone en el título de la pestaña:
//!
//! - **Claude Code** empezado con `/goal`: Claude Code solo resume el tema de los mensajes
//!   normales; con un comando se queda en «Claude Code». El objetivo está en su transcripción
//!   (`~/.claude/projects/<carpeta>/<sesión>.jsonl`), como salida del comando:
//!   `<local-command-stdout>Goal set: …</local-command-stdout>`.
//! - **Antigravity** (`agy`): genera un título resumido para cada conversación y lo guarda en
//!   `~/.gemini/antigravity*/conversation_summaries.db` (`title`). Cada proceso mantiene abierto
//!   `presence/<id>.lock`, que dice qué conversación lleva esa pestaña.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::restore;

/// Cada cuánto se mira, como mucho: se pregunta con cada salida del panel.
const EVERY: Duration = Duration::from_secs(2);
/// Lo que se lee de una vez como mucho. La transcripción de una sesión larga ocupa megas y se lee
/// en el hilo principal: el resto, en las siguientes veces.
const CHUNK: u64 = 4 << 20;

/// El aviso es el texto entero de un mensaje (`"content":"…"` o `"text":"…"`): las comillas
/// lo distinguen del mismo texto citado dentro de otro (en una herramienta, escapado: `\"`).
const START: &[u8] = b"\":\"<local-command-stdout>Goal set: ";
const END: &[u8] = b"</local-command-stdout>\"";

/// Largo máximo del tema, en caracteres (la pestaña lo recorta antes con «…»).
const MAX_CHARS: usize = 120;

/// Marca (tamaño y fecha) de `conversation_summaries.db` y su `-wal` para no consultar SQLite
/// cuando nada ha cambiado.
type DbStamp = [(u64, u128); 2];

/// Petición para leer en segundo plano el título de una conversación de Antigravity.
pub struct AgyQuery {
    pub id: String,
    pub db: PathBuf,
}

struct AgyState {
    id: String,
    stamp: DbStamp,
    pending: bool,
}

/// Lo que se sabe del tema del agente de un panel (Claude Code `/goal` o resumen de Antigravity).
#[derive(Default)]
pub struct GoalWatch {
    /// Sesión de Claude Code (su id) y transcripción que se lee, y hasta dónde se ha leído.
    session: Option<(String, PathBuf, u64)>,
    /// Conversación activa de Antigravity.
    agy: Option<AgyState>,
    goal: Option<String>,
    last: Option<Instant>,
}

impl GoalWatch {
    /// El último tema conocido, ya en una línea.
    pub fn goal(&self) -> Option<&str> {
        self.goal.as_deref()
    }

    /// ¿Toca volver a mirar? (ver `EVERY`).
    pub fn due(&self) -> bool {
        self.last.is_none_or(|t| t.elapsed() >= EVERY)
    }

    /// Ya no hay un agente seguido en el panel. Devuelve `true` si había tema.
    pub fn forget(&mut self) -> bool {
        let had = self.goal.is_some();
        *self = GoalWatch { last: self.last, ..Default::default() };
        had
    }

    /// Lee lo nuevo de la transcripción de la sesión de Claude Code de estos procesos (los del
    /// primer plano del panel). Devuelve `true` si cambia el objetivo.
    pub fn refresh(&mut self, pids: &[i32]) -> bool {
        self.last = Some(Instant::now());
        self.agy = None;
        let Some((id, cwd)) = session(pids) else { return self.forget() };
        // Otra sesión (`/clear`, `/resume`) o aún sin transcripción: se busca la suya.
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

    /// Comprueba qué conversación lleva el proceso `agy` del panel. Devuelve si ha cambiado el
    /// tema ya visible (al cambiar de conversación o cerrarla) y, si hace falta consultar SQLite,
    /// la petición para lanzarla en otro hilo (`read_antigravity`).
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

    /// Recibe el título leído en otro hilo para la conversación `id` de Antigravity.
    /// Devuelve `true` si cambia el tema del panel.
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

/// Lee el título de la conversación en `conversation_summaries.db` (en solo lectura, viendo el
/// `-wal`). Pensada para llamarse en segundo plano.
pub fn read_antigravity(q: &AgyQuery) -> Option<String> {
    if !restore::valid_id(&q.id) {
        return None;
    }
    let uri = format!("file:{}?mode=ro", q.db.display());
    let sql = format!("select title from conversation_summaries where conversation_id = '{}' limit 1", q.id);
    let out = crate::os::sqlite()
        .args([&uri, &sql])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let rows: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).ok()?;
    rows.first()?.get("title")?.as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string)
}

/// Base `conversation_summaries.db` e id de la conversación que mantiene abierta alguno de estos
/// procesos de Antigravity (su fichero `presence/<id>.lock`).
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

/// Si `path` es `<root>/presence/<id>.lock`, devuelve `(<root>/conversation_summaries.db, id)`.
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
    // SQLite en Linux puede crear un WAL vacío al consultar en solo lectura.
    // El primer byte escrito sí debe provocar una nueva consulta.
    if m.len() == 0 {
        return (0, 0);
    }
    let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
    (m.len(), t)
}

fn db_stamp(db: &Path) -> DbStamp {
    let mut wal = db.as_os_str().to_os_string();
    wal.push("-wal");
    [file_stamp(db), file_stamp(Path::new(&wal))]
}

/// Id y carpeta de la sesión de Claude Code que lleva alguno de estos procesos.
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

/// Transcripción de la sesión `id`: `projects/<carpeta>/<id>.jsonl`, donde la carpeta es la ruta
/// donde arrancó con todo lo que no es letra o número cambiado por «-».
fn transcript(id: &str, cwd: Option<&str>) -> Option<PathBuf> {
    let name = format!("{id}.jsonl");
    restore::claude_dirs().into_iter().find_map(|d| {
        let projects = d.join("projects");
        if let Some(cwd) = cwd {
            let dir = projects.join(slug(cwd));
            if dir.is_dir() {
                // La transcripción aparece con el primer mensaje.
                return Some(dir.join(&name)).filter(|p| p.is_file());
            }
        }
        // Una ruta muy larga la acorta con un hash: se busca en todas.
        std::fs::read_dir(&projects).ok()?.flatten().map(|e| e.path().join(&name)).find(|p| p.is_file())
    })
}

fn slug(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// Lee `path` desde `from` (como mucho `CHUNK`): el último objetivo que aparece y hasta dónde se
/// da por leído. Si el fichero ha encogido, es otro: se lee desde el principio.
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

/// El último objetivo de `buf` y cuánto de `buf` se da por leído: un aviso cortado al final (se
/// está escribiendo o cae entre dos lecturas) se vuelve a leer entero la próxima vez.
fn last_goal(buf: &[u8]) -> (Option<String>, usize) {
    let mut goal = None;
    let mut done = 0;
    for start in memchr::memmem::find_iter(buf, START) {
        let text = start + START.len();
        let Some(n) = memchr::memmem::find(&buf[text..], END) else { return (goal, start) };
        // Va dentro de una cadena de JSON: con sus escapes (`\n`, `\"`…).
        let raw = String::from_utf8_lossy(&buf[text..text + n]);
        goal = Some(serde_json::from_str::<String>(&format!("\"{raw}\"")).unwrap_or_else(|_| raw.into_owned()));
        done = text + n;
    }
    (goal, buf.len().saturating_sub(START.len() - 1).max(done))
}

/// El objetivo en una línea, con mayúscula y no muy largo.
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
        // Lo mismo dentro de otro mensaje (lo que escribe o lee una herramienta).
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
        // Viene con macOS; en Linux, solo si está instalado (sin él, no hay título).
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
        // Mientras la lectura está pendiente, no se lanza otra.
        assert!(watch.refresh_antigravity(&[std::process::id() as i32]).1.is_none());

        let title = read_antigravity(&q);
        assert_eq!(title.as_deref(), Some("Resumen de prueba"));
        // Ignora respuestas de otra conversación.
        assert!(!watch.apply_antigravity("other-id", title.clone()));
        assert!(watch.apply_antigravity(id, title));
        assert_eq!(watch.goal(), Some("Resumen de prueba"));
        // Sin cambios en la base, no vuelve a consultar.
        assert!(watch.refresh_antigravity(&[std::process::id() as i32]).1.is_none());

        drop(_held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
