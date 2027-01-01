//! Conversaciones archivadas: un agente que se archiva desde la barra lateral (o cuyo panel se
//! cierra a mano con él en marcha) deja de estar en marcha, pero se apunta qué agente era, en
//! qué carpeta, de qué iba, lo que se veía en su terminal y, si se sabe, el id de su
//! conversación. Desde el archivo se puede
//! recuperar (una pestaña nueva con lo que se veía y la conversación reanudada: `claude --resume`,
//! `codex resume`) o borrar del todo.
//!
//! Va a `~/Library/Application Support/midterm/archive/` (`archive.toml` y un fichero por
//! terminal), solo legible por el usuario. Cada cambio se hace sobre lo que hay en el disco en
//! ese momento y con un cerrojo, así que dos midterm abiertas no se pisan lo que archiva cada una.
//!
//! Borrar es borrarlo de aquí: las conversaciones siguen en la carpeta de cada agente
//! (`~/.claude/projects`, `~/.codex/sessions`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::Agent;
use crate::config;
use crate::restore::{self, BlockState};

const VERSION: u32 = 1;

/// Una conversación archivada.
#[derive(Serialize, Deserialize, Default, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Entry {
    /// Único en el archivo (los milisegundos en que se archivó).
    pub id: u64,
    /// Qué agente era (`Claude`, `Codex`…, ver `Agent`), si se reconoció.
    pub agent: Option<String>,
    /// Su nombre para enseñarlo («Claude Code»).
    pub name: String,
    /// De qué iba: el título que el agente puso a la pestaña.
    pub title: Option<String>,
    pub cwd: Option<String>,
    /// La carpeta, corta, como en la lista de agentes.
    pub project: String,
    /// Cuándo se archivó, en segundos desde 1970.
    pub archived: u64,
    /// Id de la conversación, para reanudarla.
    pub session: Option<String>,
    /// Fichero, dentro de la carpeta del archivo, con lo que se veía en el terminal.
    pub screen: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocks: Vec<BlockState>,
}

impl Entry {
    pub fn agent(&self) -> Option<Agent> {
        let name = self.agent.as_deref()?;
        Agent::ALL.into_iter().find(|a| format!("{a:?}") == name)
    }

    /// Lo que se enseña: de qué iba o, si no lo dijo, quién era.
    pub fn label(&self) -> &str {
        self.title.as_deref().filter(|t| !t.is_empty()).unwrap_or(&self.name)
    }

    /// La orden que reanuda la conversación (empieza por espacio: no va al historial de zsh).
    pub fn command(&self) -> Option<String> {
        let id = self.session.as_deref().filter(|id| restore::valid_id(id))?;
        match self.agent()? {
            Agent::Claude => Some(format!(" claude --resume {id}")),
            Agent::Codex => Some(format!(" codex resume {id}")),
            _ => None,
        }
    }

    /// Pasa la búsqueda de la barra lateral (sin distinguir mayúsculas).
    pub fn matches(&self, query: &str) -> bool {
        let q = query.trim().to_lowercase();
        q.is_empty()
            || [self.title.as_deref(), Some(self.project.as_str()), Some(self.name.as_str()), self.cwd.as_deref()]
                .into_iter()
                .flatten()
                .any(|s| s.to_lowercase().contains(&q))
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Stored {
    version: u32,
    /// La más reciente primero.
    entries: Vec<Entry>,
}

/// Las conversaciones archivadas, la más reciente primero.
#[derive(Default)]
pub struct Archive {
    pub entries: Vec<Entry>,
    dir: PathBuf,
}

impl Archive {
    pub fn load() -> Archive {
        Archive::at(config::data_dir().join("archive"))
    }

    fn at(dir: PathBuf) -> Archive {
        let entries = read(&dir);
        Archive { entries, dir }
    }

    /// Vuelve a leerlo del disco (otra midterm puede haber archivado algo).
    pub fn reload(&mut self) {
        self.entries = read(&self.dir);
    }

    /// Nadie más cambia el archivo mientras se tenga. Va al lado de la carpeta, que se puede borrar.
    fn lock(&self) -> Option<std::fs::File> {
        crate::os::wait_lock(&self.dir.with_extension("lock"))
    }

    /// Archiva `e` con lo que se veía en su terminal. Devuelve su id.
    pub fn add(&mut self, mut e: Entry, screen: &[u8]) -> std::io::Result<u64> {
        let _lock = self.lock();
        crate::os::private_dir().create(&self.dir)?;
        let mut list = match read_checked(&self.dir) {
            Some(list) => list,
            // De otra versión (o roto): se aparta en vez de pisarlo con solo esta entrada.
            None => {
                std::fs::rename(self.dir.join("archive.toml"), free_backup(&self.dir))?;
                Vec::new()
            },
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        e.id = now.max(list.iter().map(|x| x.id + 1).max().unwrap_or(0));
        e.screen = None;
        if !screen.is_empty() {
            let name = format!("{}.ans", e.id);
            let mut f = crate::os::private_file().create(true).truncate(true).open(self.dir.join(&name))?;
            f.write_all(screen)?;
            e.screen = Some(name);
        }
        let id = e.id;
        list.insert(0, e);
        write(&self.dir, &list)?;
        self.entries = list;
        Ok(id)
    }

    /// Una entrada y lo que se veía en su terminal (para recuperarla; luego se quita con
    /// `forget`).
    pub fn open(&self, id: u64) -> Option<(Entry, Vec<u8>)> {
        let e = self.entries.iter().find(|e| e.id == id)?.clone();
        let screen = e.screen.as_deref().map(|n| self.read_screen(n)).unwrap_or_default();
        Some((e, screen))
    }

    /// Lo borra del archivo, sin recuperarlo.
    pub fn forget(&mut self, id: u64) {
        let _lock = self.lock();
        // Si no se entiende el fichero, mejor no tocarlo (se reescribiría vacío).
        let Some(stored) = read_checked(&self.dir) else { return };
        let (gone, list): (Vec<Entry>, Vec<Entry>) = stored.into_iter().partition(|e| e.id == id);
        if let Err(e) = write(&self.dir, &list) {
            eprintln!("midterm: archive: {e}");
            return;
        }
        for e in &gone {
            self.remove_screen(e);
        }
        self.entries = list;
    }

    /// Borra todo el archivo.
    pub fn clear(&mut self) {
        let _lock = self.lock();
        let _ = std::fs::remove_dir_all(&self.dir);
        self.entries.clear();
    }

    fn read_screen(&self, name: &str) -> Vec<u8> {
        if !safe_name(name) {
            return Vec::new();
        }
        std::fs::read(self.dir.join(name)).unwrap_or_default()
    }

    fn remove_screen(&self, e: &Entry) {
        if let Some(name) = e.screen.as_deref().filter(|n| safe_name(n)) {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }
}

/// Un fichero de dentro de la carpeta (nada de rutas).
fn safe_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && !name.starts_with('.')
}

fn read(dir: &Path) -> Vec<Entry> {
    read_checked(dir).unwrap_or_default()
}

/// Lo archivado; vacío si aún no hay nada. `None` si el fichero existe pero no se entiende (de
/// otra versión de midterm, roto): quien escribe no debe pisarlo.
fn read_checked(dir: &Path) -> Option<Vec<Entry>> {
    let text = match std::fs::read_to_string(dir.join("archive.toml")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(Vec::new()),
        Err(_) => return None,
    };
    toml::from_str::<Stored>(&text).ok().filter(|s| s.version == VERSION).map(|s| s.entries)
}

/// Dónde apartar un `archive.toml` que no se entiende, sin pisar los que ya se apartaron.
fn free_backup(dir: &Path) -> PathBuf {
    let name = |n: u32| dir.join(if n == 0 { "archive.toml.bak".into() } else { format!("archive.toml.bak{n}") });
    (0..).map(name).find(|p| p.symlink_metadata().is_err()).expect("hay infinitos nombres")
}

/// Se escribe aparte y se cambia de una vez por el anterior.
fn write(dir: &Path, entries: &[Entry]) -> std::io::Result<()> {
    let text =
        toml::to_string(&Stored { version: VERSION, entries: entries.to_vec() }).map_err(std::io::Error::other)?;
    crate::os::write_private_cache(&dir.join("archive.toml"), text.as_bytes())
}

// ───────────────────────── Conversación de Codex ─────────────────────────

/// La conversación de Codex que corre en estos procesos (el grupo en primer plano del panel).
/// Codex no la deja abierta ni la apunta por proceso: es la de su carpeta que más tarde se ha
/// escrito desde que arrancó (`~/.codex/sessions/AAAA/MM/DD/rollout-…-<id>.jsonl`).
pub fn codex_session(pids: &[i32]) -> Option<String> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| config::home_dir().join(".codex"));
    let base = home.join("sessions");
    pids.iter().find_map(|&pid| {
        let start = start_time(pid)?;
        let cwd = crate::pane::process_cwd(pid as u32)?;
        newest_rollout(&base, start, &cwd.to_string_lossy())
    })
}

/// Cuándo arrancó el proceso.
fn start_time(pid: i32) -> Option<SystemTime> {
    let info = ffi::proc::info(pid)?;
    Some(UNIX_EPOCH + Duration::from_secs(info.start_us / 1_000_000))
}

/// De las conversaciones de `base` escritas desde `start` en la carpeta `cwd`, el id de la última
/// (antes las del usuario que las de los subagentes).
fn newest_rollout(base: &Path, start: SystemTime, cwd: &str) -> Option<String> {
    let since = start.checked_sub(Duration::from_secs(2)).unwrap_or(start);
    let mut best: Option<((bool, SystemTime), String)> = None;
    let dirs = |p: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(p).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
    };
    for year in dirs(base) {
        for month in dirs(&year) {
            for day in dirs(&month) {
                let Ok(files) = std::fs::read_dir(&day) else { continue };
                for f in files.flatten() {
                    let name = f.file_name();
                    let name = name.to_string_lossy();
                    if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                        continue;
                    }
                    let Some(modified) = f.metadata().ok().and_then(|m| m.modified().ok()) else { continue };
                    if modified < since {
                        continue;
                    }
                    let Some((id, user)) = rollout_meta(&f.path(), cwd) else { continue };
                    let key = (user, modified);
                    if best.as_ref().is_none_or(|(k, _)| key > *k) {
                        best = Some((key, id));
                    }
                }
            }
        }
    }
    best.map(|(_, id)| id)
}

/// Id de la conversación (y si la empezó el usuario) si su primera línea dice que es de `cwd`.
fn rollout_meta(path: &Path, cwd: &str) -> Option<(String, bool)> {
    let mut head = Vec::with_capacity(16 * 1024);
    std::fs::File::open(path).ok()?.take(64 * 1024).read_to_end(&mut head).ok()?;
    let line = head.split(|&b| b == b'\n').next()?;
    let line = String::from_utf8_lossy(line);
    if !line.contains("\"session_meta\"") || restore::json_str(&line, "cwd")? != cwd {
        return None;
    }
    let id = restore::json_str(&line, "session_id").or_else(|| restore::json_str(&line, "id"))?;
    let user = restore::json_str(&line, "thread_source").is_none_or(|s| s == "user");
    restore::valid_id(id).then(|| (id.to_string(), user))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("midterm-archive-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn entry(title: &str) -> Entry {
        Entry {
            agent: Some("Claude".into()),
            name: "Claude Code".into(),
            title: Some(title.into()),
            cwd: Some("/x/app".into()),
            project: "app".into(),
            session: Some("d8fa8fa6-c2aa".into()),
            ..Default::default()
        }
    }

    #[test]
    fn add_open_forget_and_clear() {
        let dir = scratch("store");
        let mut a = Archive::at(dir.clone());
        assert!(a.entries.is_empty());
        let one = a.add(entry("uno"), b"hola\r\n").unwrap();
        let two = a.add(entry("dos"), b"").unwrap();
        assert_ne!(one, two);
        // La más reciente primero, y sigue ahí al volver a leerlo.
        let back = Archive::at(dir.clone());
        assert_eq!(back.entries.iter().map(|e| e.label()).collect::<Vec<_>>(), ["dos", "uno"]);
        let (e, screen) = a.open(one).unwrap();
        assert_eq!((e.label(), screen.as_slice()), ("uno", &b"hola\r\n"[..]));
        a.forget(one);
        assert!(!dir.join(format!("{one}.ans")).exists());
        assert_eq!(a.entries.len(), 1);
        a.forget(two);
        assert!(a.entries.is_empty() && Archive::at(dir.clone()).entries.is_empty());
        a.add(entry("tres"), b"x").unwrap();
        a.clear();
        assert!(!dir.exists() && a.entries.is_empty());
        let _ = std::fs::remove_file(dir.with_extension("lock"));
    }

    #[test]
    fn keeps_an_archive_it_cannot_read() {
        // De una versión más nueva de midterm: ni `forget` ni `add` lo pisan.
        let dir = scratch("other-version");
        std::fs::create_dir_all(&dir).unwrap();
        let newer = "version = 999\n[[entries]]\nid = 1\n";
        std::fs::write(dir.join("archive.toml"), newer).unwrap();
        let mut a = Archive::at(dir.clone());
        a.forget(1);
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml")).unwrap(), newer);
        a.add(entry("uno"), b"").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak")).unwrap(), newer);
        assert_eq!(Archive::at(dir.clone()).entries.len(), 1);
        // Otro que tampoco se entiende no se lleva por delante el que ya se apartó.
        std::fs::write(dir.join("archive.toml"), "roto =").unwrap();
        a.add(entry("dos"), b"").unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak")).unwrap(), newer);
        assert_eq!(std::fs::read_to_string(dir.join("archive.toml.bak1")).unwrap(), "roto =");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_file(dir.with_extension("lock"));
    }

    #[test]
    fn several_midterms_archive_at_once_without_losing_any() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("archive");
        let gone = Archive::at(dir.clone()).add(entry("fuera"), b"x").unwrap();
        std::thread::scope(|s| {
            for n in 0..4 {
                let dir = dir.clone();
                s.spawn(move || {
                    let mut a = Archive::at(dir);
                    for i in 0..8 {
                        a.add(entry(&format!("{n}-{i}")), format!("{n}-{i}").as_bytes()).unwrap();
                        a.forget(gone);
                    }
                });
            }
        });
        let a = Archive::at(dir.clone());
        let ids: std::collections::HashSet<u64> = a.entries.iter().map(|e| e.id).collect();
        assert_eq!((a.entries.len(), ids.len()), (32, 32));
        for e in &a.entries {
            let (_, screen) = a.open(e.id).unwrap();
            assert_eq!(e.label().as_bytes(), screen);
        }
    }

    #[test]
    fn resume_commands() {
        let mut e = entry("x");
        assert_eq!(e.command().as_deref(), Some(" claude --resume d8fa8fa6-c2aa"));
        e.agent = Some("Codex".into());
        assert_eq!(e.command().as_deref(), Some(" codex resume d8fa8fa6-c2aa"));
        e.session = Some("$(rm -rf)".into());
        assert_eq!(e.command(), None);
        e.session = Some("abc".into());
        e.agent = Some("Gemini".into());
        assert_eq!(e.command(), None);
        assert_eq!(e.agent(), Some(Agent::Gemini));
        e.title = None;
        assert_eq!(e.label(), "Claude Code");
        assert!(e.matches("APP") && e.matches("claude") && !e.matches("nada"));
    }

    #[test]
    fn finds_the_latest_codex_rollout_of_the_folder() {
        let base = scratch("codex");
        let day = base.join("2026/11/19");
        std::fs::create_dir_all(&day).unwrap();
        let now = SystemTime::now();
        let put = |name: &str, cwd: &str, id: &str, source: &str, age: u64| {
            let line = format!(
                "{{\"timestamp\":\"x\",\"type\":\"session_meta\",\"payload\":{{\"session_id\":\"{id}\",\"id\":\"{id}\",\"cwd\":\"{cwd}\",\"thread_source\":\"{source}\"}}}}\n{{\"type\":\"other\"}}\n"
            );
            let path = day.join(name);
            std::fs::write(&path, line).unwrap();
            let f = std::fs::File::options().write(true).open(&path).unwrap();
            f.set_modified(now - Duration::from_secs(age)).unwrap();
        };
        put("rollout-a-old.jsonl", "/x/app", "old", "user", 3600);
        put("rollout-b-mine.jsonl", "/x/app", "mine", "user", 30);
        put("rollout-c-sub.jsonl", "/x/app", "sub", "subagent", 5);
        put("rollout-d-other.jsonl", "/x/other", "other", "user", 1);
        put("notes.jsonl", "/x/app", "nope", "user", 1);
        let start = now - Duration::from_secs(600);
        assert_eq!(newest_rollout(&base, start, "/x/app").as_deref(), Some("mine"));
        assert_eq!(newest_rollout(&base, start, "/x/none"), None);
        // Arrancó hace una hora: la vieja también vale, pero la última es la suya.
        assert_eq!(newest_rollout(&base, now - Duration::from_secs(7200), "/x/app").as_deref(), Some("mine"));
        let _ = std::fs::remove_dir_all(&base);
    }
}
