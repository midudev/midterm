//! Los ficheros del proyecto para la barra lateral (la vista está en `sidebar::tree`): qué hay en
//! cada carpeta, qué ha cambiado según git y qué ignora, y la lista entera para el buscador.
//!
//! Una carpeta que se despliega se lee al momento (`read_dir`: unos microsegundos); lo que pide
//! git, y releer todo lo desplegado, va en otro hilo (`spawn`), y el resultado vuelve como
//! `UserEvent::Files`. `git status` sin `--ignored` (que recorre lo ignorado: 25 veces más lento
//! en este mismo repo) y, para lo ignorado, `git check-ignore` solo con lo que se ve.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;

use winit::event_loop::EventLoopProxy;

use crate::diff::Status;
use crate::pane::UserEvent;

/// Como mucho tantas entradas por carpeta: más no se leen.
pub const MAX_ENTRIES: usize = 5000;
/// El buscador mira como mucho tantos ficheros (y, fuera de un repo, tantas carpetas).
const MAX_FILES: usize = 50_000;
const MAX_WALK_DIRS: usize = 5000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
}

/// Lo que dice git del proyecto.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Git {
    pub branch: String,
    /// Ficheros con cambios, relativos a la raíz.
    marks: HashMap<String, Status>,
    /// Carpetas sin seguimiento enteras (git no lista lo de dentro), con `/` al final.
    dir_marks: Vec<(String, Status)>,
    /// Carpetas con algún cambio dentro, relativas y sin `/` final.
    dirty: HashSet<String>,
    /// Lo ignorado de lo que se ha leído (relativo y sin `/` final).
    ignored: HashSet<String>,
}

impl Git {
    /// El cambio de `rel` (o de la carpeta sin seguimiento en la que está).
    pub fn mark(&self, rel: &str) -> Option<Status> {
        if let Some(m) = self.marks.get(rel) {
            return Some(*m);
        }
        self.dir_marks.iter().find(|(d, _)| rel.starts_with(d.as_str())).map(|(_, m)| *m)
    }

    /// Hay cambios dentro de la carpeta `rel`.
    pub fn dirty(&self, rel: &str) -> bool {
        self.dirty.contains(rel)
    }

    /// Git lo ignora (o ignora una carpeta en la que está).
    pub fn ignored(&self, rel: &str) -> bool {
        self.ignored.contains(rel) || ancestors(rel).any(|a| self.ignored.contains(a))
    }
}

/// Las carpetas que contienen `rel`, de dentro afuera (sin la raíz).
fn ancestors(rel: &str) -> impl Iterator<Item = &str> {
    let mut cur = rel;
    std::iter::from_fn(move || {
        let i = cur.rfind('/')?;
        cur = &cur[..i];
        Some(cur)
    })
}

/// La carpeta del proyecto de `cwd`: la del repositorio (la primera hacia arriba con `.git`, sin
/// pasar de la carpeta personal) o, si no hay, `cwd`.
pub fn project_root(cwd: &Path) -> PathBuf {
    let home = crate::config::home_dir();
    for dir in cwd.ancestors() {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        if dir == home {
            break;
        }
    }
    cwd.to_path_buf()
}

/// `path` es la raíz de un repositorio.
pub fn is_repo(path: &Path) -> bool {
    path.join(".git").exists()
}

/// Lo que se esconde siempre: basura del sistema.
fn hidden(name: &str) -> bool {
    name == ".DS_Store"
}

/// Primero las carpetas y luego los ficheros, cada grupo por nombre sin distinguir mayúsculas.
fn sort_entries(v: &mut [Entry]) {
    crate::sort::by_cached_key(v, |e| (!e.dir, e.name.to_lowercase(), e.name.clone()));
}

/// Lo que hay en `path`, ordenado.
pub fn read_dir(path: &Path) -> Result<Vec<Entry>, String> {
    let rd = std::fs::read_dir(path).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if hidden(&name) {
            continue;
        }
        let dir = match e.file_type() {
            // Un enlace a una carpeta se despliega como ella.
            Ok(t) if t.is_symlink() => std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()),
            Ok(t) => t.is_dir(),
            Err(_) => false,
        };
        out.push(Entry { name, dir });
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    sort_entries(&mut out);
    Ok(out)
}

/// `path` relativo a `root` («» para la raíz), con `/` aunque el sistema use otra cosa.
pub fn rel(root: &Path, path: &Path) -> Option<String> {
    let r = path.strip_prefix(root).ok()?;
    Some(r.to_string_lossy().replace('\\', "/"))
}

// ───────────────────────── git ─────────────────────────

fn git(root: &Path, args: &[&str], input: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut child = crate::os::command(crate::diff::git_bin()?)
        .arg("--no-optional-locks")
        .args(["-c", "core.fsmonitor=false", "-c", "core.untrackedCache=false", "-c", "protocol.ext.allow=never"])
        .arg("-C")
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        // En otro hilo: con muchas rutas, git puede llenar su salida antes de leerlas todas.
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let out = child.wait_with_output().ok()?;
    // `check-ignore` sale con 1 si nada está ignorado: también vale.
    (out.status.success() || out.status.code() == Some(1)).then_some(out.stdout)
}

/// Lee `git status --porcelain -z --branch`.
fn parse_status(out: &[u8]) -> Git {
    let mut g = Git::default();
    let mut it = out.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = it.next() {
        let rec = String::from_utf8_lossy(rec);
        if let Some(b) = rec.strip_prefix("## ") {
            g.branch = branch_of(b);
            continue;
        }
        if rec.len() < 4 {
            continue;
        }
        let (xy, path) = rec.split_at(3);
        let mut c = xy.chars();
        let (x, y) = (c.next().unwrap_or(' '), c.next().unwrap_or(' '));
        // Con un renombrado, detrás va la ruta de antes.
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            it.next();
        }
        let st = match (x, y) {
            ('!', '!') => continue,
            ('?', '?') => Status::Untracked,
            ('R', _) | (_, 'R') => Status::Renamed,
            ('A', _) => Status::Added,
            (_, 'D') | ('D', ' ') => Status::Deleted,
            _ => Status::Modified,
        };
        let path = path.to_string();
        for a in ancestors(path.trim_end_matches('/')) {
            g.dirty.insert(a.to_string());
        }
        g.dirty.insert(String::new());
        if path.ends_with('/') {
            g.dir_marks.push((path, st));
        } else {
            g.marks.insert(path, st);
        }
    }
    g
}

/// La rama de la cabecera de `git status --branch`: «main...origin/main [ahead 1]», «No commits
/// yet on main» o «HEAD (no branch)».
fn branch_of(s: &str) -> String {
    if let Some(b) = s.strip_prefix("No commits yet on ").or_else(|| s.strip_prefix("Initial commit on ")) {
        return b.trim().to_string();
    }
    let s = s.split(" [").next().unwrap_or(s);
    s.split("...").next().unwrap_or(s).split(' ').next().unwrap_or("").to_string()
}

// ───────────────────────── Trabajos en otro hilo ─────────────────────────

/// Lo que se pide leer en otro hilo.
#[derive(Debug, PartialEq)]
pub enum Job {
    /// Releer estas carpetas (la raíz la primera) y lo que dice git.
    Refresh { gen: u64, root: PathBuf, dirs: Vec<PathBuf> },
    /// Todos los ficheros del proyecto, para el buscador.
    List { gen: u64, root: PathBuf },
}

/// Lo leído.
#[derive(Debug)]
pub enum Loaded {
    Refresh(Box<Snapshot>),
    List { gen: u64, root: PathBuf, files: Vec<String> },
}

impl Loaded {
    pub fn gen(&self) -> u64 {
        match self {
            Loaded::Refresh(s) => s.gen,
            Loaded::List { gen, .. } => *gen,
        }
    }
}

#[derive(Debug)]
pub struct Snapshot {
    pub gen: u64,
    pub root: PathBuf,
    pub dirs: Vec<(PathBuf, Result<Vec<Entry>, String>)>,
    pub git: Option<Git>,
    /// Lo que ha tardado (para no repetirlo demasiado a menudo si es caro).
    pub took: std::time::Duration,
}

pub fn spawn(job: Job, proxy: EventLoopProxy<UserEvent>) {
    let _ = std::thread::Builder::new().name("files".into()).spawn(move || {
        let loaded = match job {
            Job::Refresh { gen, root, dirs } => Loaded::Refresh(Box::new(refresh(gen, root, dirs))),
            Job::List { gen, root } => {
                let files = list(&root);
                Loaded::List { gen, root, files }
            },
        };
        let _ = proxy.send_event(UserEvent::Files(Box::new(loaded)));
    });
}

fn refresh(gen: u64, root: PathBuf, dirs: Vec<PathBuf>) -> Snapshot {
    let start = Instant::now();
    let read: Vec<(PathBuf, Result<Vec<Entry>, String>)> = dirs
        .into_iter()
        .map(|d| {
            let r = read_dir(&d);
            (d, r)
        })
        .collect();
    let git = is_repo(&root)
        .then(|| {
            let out = git(&root, &["-c", "core.quotepath=off", "status", "--porcelain=v1", "-z", "--branch"], None)?;
            let mut g = parse_status(&out);
            // Lo ignorado, de entre lo que se ve.
            let mut ask = Vec::new();
            for (d, r) in &read {
                let (Ok(list), Some(base)) = (r, rel(&root, d)) else { continue };
                for e in list {
                    if e.name == ".git" {
                        continue;
                    }
                    if !base.is_empty() {
                        ask.extend_from_slice(base.as_bytes());
                        ask.push(b'/');
                    }
                    ask.extend_from_slice(e.name.as_bytes());
                    ask.push(0);
                }
            }
            if !ask.is_empty() {
                if let Some(out) = git(&root, &["check-ignore", "-z", "--stdin"], Some(&ask)) {
                    g.ignored = out
                        .split(|&b| b == 0)
                        .filter(|p| !p.is_empty())
                        .map(|p| String::from_utf8_lossy(p).trim_end_matches('/').to_string())
                        .collect();
                }
            }
            Some(g)
        })
        .flatten();
    Snapshot { gen, root, dirs: read, git, took: start.elapsed() }
}

/// Todos los ficheros bajo `root`, relativos: en un repo, los que git sigue o no ignora; fuera,
/// recorriendo carpetas (sin las ocultas ni las de dependencias) hasta un límite.
fn list(root: &Path) -> Vec<String> {
    if is_repo(root) {
        if let Some(out) = git(root, &["-c", "core.quotepath=off", "ls-files", "-co", "--exclude-standard", "-z"], None)
        {
            let mut files: Vec<String> = out
                .split(|&b| b == 0)
                .filter(|p| !p.is_empty())
                .take(MAX_FILES)
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .collect();
            // Con un conflicto, `-c` repite la ruta (una vez por cada versión).
            files.dedup();
            return files;
        }
    }
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(dir) = stack.pop() {
        seen += 1;
        if seen > MAX_WALK_DIRS || files.len() >= MAX_FILES {
            break;
        }
        let Ok(entries) = read_dir(&dir) else { continue };
        for e in entries.into_iter().rev() {
            let path = dir.join(&e.name);
            if e.dir {
                if !e.name.starts_with('.') && !matches!(e.name.as_str(), "node_modules" | "target" | "Library") {
                    stack.push(path);
                }
            } else if let Some(r) = rel(root, &path) {
                files.push(r);
            }
        }
    }
    files
}

/// Los ficheros de `files` que casan con `query`, los mejores primero (como mucho `limit`). Cuenta
/// más casar con el nombre que con la carpeta.
pub fn search(files: &[String], query: &str, limit: usize) -> Vec<usize> {
    if limit == 0 {
        return Vec::new();
    }
    let q = crate::palette::Fuzzy::new(query);
    // El peor de los visibles está arriba. El índice conserva el orden original en los empates.
    let mut best = BinaryHeap::with_capacity(limit.min(files.len()));
    for (i, path) in files.iter().enumerate() {
        let score = match path.rsplit_once('/') {
            Some((_, name)) => q.score(name).map(|s| s + 20).or_else(|| q.score(path)),
            None => q.score(path).map(|s| s + 20),
        };
        let Some(score) = score else { continue };
        let key = (Reverse(score), path.len(), i);
        if best.len() < limit {
            best.push(key);
        } else if let Some(mut worst) = best.peek_mut() {
            if key < *worst {
                *worst = key;
            }
        }
    }
    best.into_sorted_vec().into_iter().map(|(_, _, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_marks_files_and_their_folders() {
        let out = b"## main...origin/main [ahead 1]\0 M src/app.rs\0?? notes/\0R  new.rs\0old.rs\0 D gone/x.txt\0";
        let g = parse_status(out);
        assert_eq!(g.branch, "main");
        assert_eq!(g.mark("src/app.rs"), Some(Status::Modified));
        assert_eq!(g.mark("notes/a/b.md"), Some(Status::Untracked));
        assert_eq!(g.mark("new.rs"), Some(Status::Renamed));
        assert_eq!(g.mark("old.rs"), None);
        assert_eq!(g.mark("src/main.rs"), None);
        assert!(g.dirty("src") && g.dirty("gone") && g.dirty(""));
        assert!(!g.dirty("notes/a"));
    }

    #[test]
    fn branch_header_variants() {
        assert_eq!(branch_of("main"), "main");
        assert_eq!(branch_of("feat/x...origin/feat/x [behind 2]"), "feat/x");
        assert_eq!(branch_of("No commits yet on trunk"), "trunk");
        assert_eq!(branch_of("HEAD (no branch)"), "HEAD");
    }

    #[test]
    fn ignored_covers_what_is_inside() {
        let g = Git { ignored: ["target".to_string()].into_iter().collect(), ..Default::default() };
        assert!(g.ignored("target"));
        assert!(g.ignored("target/debug/x"));
        assert!(!g.ignored("src/target.rs"));
    }

    #[test]
    fn folders_first_then_names_ignoring_case() {
        let mut v = vec![
            Entry { name: "b.rs".into(), dir: false },
            Entry { name: "Zeta".into(), dir: true },
            Entry { name: "A.md".into(), dir: false },
            Entry { name: ".git".into(), dir: true },
            Entry { name: "alpha".into(), dir: true },
        ];
        sort_entries(&mut v);
        let names: Vec<&str> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, [".git", "alpha", "Zeta", "A.md", "b.rs"]);
    }

    #[test]
    fn search_prefers_the_file_name() {
        let files: Vec<String> = ["src/app/sideglue.rs", "src/sidebar.rs", "docs/side.md"].map(String::from).to_vec();
        let found = search(&files, "sidebar", 10);
        assert_eq!(files[found[0]], "src/sidebar.rs");
        assert!(search(&files, "zzz", 10).is_empty());
    }

    #[test]
    fn limited_search_matches_stable_sort() {
        let files: Vec<_> = (0..1200)
            .map(|i| format!("dir{:03}/{}", i % 137, ["app.ts", "A.ts", "lib/a.ts", "índice.md"][i % 4]))
            .collect();
        for query in ["a", "ts", "dir", "í", "dt", " ", "zzz"] {
            let q = crate::palette::Fuzzy::new(query);
            let mut all: Vec<_> = files
                .iter()
                .enumerate()
                .filter_map(|(i, path)| {
                    let name = path.rsplit('/').next().unwrap();
                    let score = q.score(name).map(|s| s + 20).or_else(|| q.score(path))?;
                    Some((Reverse(score), path.len(), i))
                })
                .collect();
            crate::sort::by_key(&mut all, |&(score, len, _)| (score, len));
            for limit in [0, 1, 299, 300, 301, usize::MAX] {
                let expected: Vec<_> = all.iter().take(limit).map(|&(_, _, i)| i).collect();
                assert_eq!(search(&files, query, limit), expected, "{query:?} {limit}");
            }
        }
    }

    #[test]
    fn project_root_is_the_repo() {
        let tmp = std::env::temp_dir().join(format!("midterm-filetree-{}", std::process::id()));
        let deep = tmp.join("a/b");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(tmp.join(".git")).unwrap();
        assert_eq!(project_root(&deep), tmp);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
