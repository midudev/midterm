//! Objetivo de una sesión de Claude Code empezada con `/goal`. Claude Code solo resume el tema
//! (el título que pone a la pestaña) de los mensajes normales: con un comando se queda en
//! «Claude Code». El objetivo está en su transcripción (`~/.claude/projects/<carpeta>/<sesión>.jsonl`),
//! como salida del comando: `<local-command-stdout>Goal set: …</local-command-stdout>`.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// Lo que se sabe del objetivo de la sesión de Claude Code de un panel.
#[derive(Default)]
pub struct GoalWatch {
    /// Sesión (su id) y transcripción que se lee, y hasta dónde se ha leído.
    session: Option<(String, PathBuf, u64)>,
    goal: Option<String>,
    last: Option<Instant>,
}

impl GoalWatch {
    /// El último objetivo fijado, ya como tema de una línea.
    pub fn goal(&self) -> Option<&str> {
        self.goal.as_deref()
    }

    /// ¿Toca volver a mirar? (ver `EVERY`).
    pub fn due(&self) -> bool {
        self.last.is_none_or(|t| t.elapsed() >= EVERY)
    }

    /// Ya no hay Claude Code en el panel. Devuelve `true` si había objetivo.
    pub fn forget(&mut self) -> bool {
        let had = self.goal.is_some();
        *self = GoalWatch { last: self.last, ..Default::default() };
        had
    }

    /// Lee lo nuevo de la transcripción de la sesión de Claude Code de estos procesos (los del
    /// primer plano del panel). Devuelve `true` si cambia el objetivo.
    pub fn refresh(&mut self, pids: &[i32]) -> bool {
        self.last = Some(Instant::now());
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
        let (goal, at) = scan(&path, at).unwrap();
        assert!(goal.is_some_and(|g| g.starts_with("mejora")));
        assert_eq!(scan(&path, at).unwrap().0, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
