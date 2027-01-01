//! Cambios sin confirmar de un repositorio git, listos para el visor.
//!
//! Se piden al propio `git` (sin libgit2 ni gix): `status` para la rama y los ficheros sin
//! seguimiento, y `diff HEAD` para el resto. Todo se hace en un hilo aparte; aquí se parsea el
//! diff unificado, se calcula el estado de resaltado de cada línea (un byte) y qué palabras
//! cambian dentro de cada pareja de líneas quitada/añadida.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;

use crate::i18n::{t, tf, S};
use crate::source::Source;
use crate::syntax::{self, Lang};

/// Hash del árbol vacío: la base de un repositorio sin ningún commit.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// Más allá de esto no se lee un fichero (ni para contexto ni si está sin seguimiento).
const MAX_FILE: u64 = 4 << 20;
/// Ficheros sin seguimiento que se cargan como mucho.
const MAX_UNTRACKED: usize = 400;
/// Un fichero con más líneas de diff que esto empieza plegado.
const HEAVY_LINES: usize = 3000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ctx,
    Add,
    Del,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Modified,
    Added,
    Untracked,
    Deleted,
    Renamed,
}

impl Status {
    pub fn letter(self) -> &'static str {
        match self {
            Status::Modified => "M",
            Status::Added => "A",
            Status::Untracked => "U",
            Status::Deleted => "D",
            Status::Renamed => "R",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub kind: Kind,
    /// Número de línea antes y después (0 si no existe en ese lado).
    pub old: u32,
    pub new: u32,
    start: u32,
    end: u32,
    /// Estado del resaltado al empezar la línea.
    pub state: u8,
    /// La última del fichero, sin salto al final.
    no_eol: bool,
    /// Acaba en `\r\n`: no se enseña, pero en el parche tiene que ir.
    cr: bool,
    /// No estaba en UTF-8: `text` lleva el carácter de sustitución.
    lossy: bool,
    emph_start: u32,
    emph_len: u32,
}

#[derive(Clone, Debug)]
pub struct Hunk {
    pub old_start: u32,
    pub old_len: u32,
    pub new_start: u32,
    pub new_len: u32,
    /// Líneas `first..end` del fichero.
    pub first: usize,
    pub end: usize,
    /// Lo que git pone tras `@@ … @@` (la función o sección en la que cae).
    pub context: String,
}

impl Hunk {
    /// Primera línea nueva que cubre (si no añade ninguna, la siguiente a donde estaría).
    pub fn new_first(&self) -> u32 {
        if self.new_len == 0 {
            self.new_start + 1
        } else {
            self.new_start
        }
    }

    pub fn new_end(&self) -> u32 {
        self.new_first() + self.new_len
    }
}

#[derive(Clone)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: Status,
    pub binary: bool,
    /// Algo que contar cuando no hay líneas (permisos, binario, demasiado grande…).
    pub note: Option<String>,
    pub added: u32,
    pub removed: u32,
    text: String,
    pub lines: Vec<Line>,
    emph: Vec<(u32, u32)>,
    pub hunks: Vec<Hunk>,
    pub source: Option<Source>,
    pub lang: &'static Lang,
    /// Empieza plegado (lockfiles, diffs enormes).
    pub heavy: bool,
    /// Cifras del número de línea más alto.
    pub digits: u32,
    diff_masks: std::sync::OnceLock<Vec<Vec<std::ops::Range<usize>>>>,
    source_masks: std::sync::OnceLock<Vec<Vec<std::ops::Range<usize>>>>,
}

impl FileDiff {
    fn new(path: String, status: Status) -> FileDiff {
        FileDiff {
            lang: syntax::detect(&path),
            path,
            old_path: None,
            status,
            binary: false,
            note: None,
            added: 0,
            removed: 0,
            text: String::new(),
            lines: Vec::new(),
            emph: Vec::new(),
            hunks: Vec::new(),
            source: None,
            heavy: false,
            digits: 1,
            diff_masks: std::sync::OnceLock::new(),
            source_masks: std::sync::OnceLock::new(),
        }
    }

    pub fn line_mask(&self, li: usize) -> &[std::ops::Range<usize>] {
        let masks = self.diff_masks.get_or_init(|| {
            let owned: Vec<Vec<char>> = self.lines.iter().map(|l| self.text(l).chars().collect()).collect();
            let refs: Vec<&[char]> = owned.iter().map(Vec::as_slice).collect();
            crate::redact::find_file(&refs, &self.path)
        });
        masks.get(li).map_or(&[], Vec::as_slice)
    }

    pub fn source_mask(&self, line_1based: u32) -> &[std::ops::Range<usize>] {
        let Some(src) = &self.source else { return &[] };
        let masks = self.source_masks.get_or_init(|| {
            let owned: Vec<Vec<char>> = (1..=src.lines()).map(|n| src.line(n).chars().collect()).collect();
            let refs: Vec<&[char]> = owned.iter().map(Vec::as_slice).collect();
            crate::redact::find_file(&refs, &self.path)
        });
        line_1based.checked_sub(1).and_then(|i| masks.get(i as usize)).map_or(&[], Vec::as_slice)
    }

    pub fn text(&self, l: &Line) -> &str {
        &self.text[l.start as usize..l.end as usize]
    }

    /// Tramos (en bytes) que cambian dentro de la línea.
    pub fn emph(&self, l: &Line) -> &[(u32, u32)] {
        &self.emph[l.emph_start as usize..(l.emph_start + l.emph_len) as usize]
    }

    fn push_line(&mut self, kind: Kind, old: u32, new: u32, text: &str) {
        let cr = text.ends_with('\r');
        let text = text.strip_suffix('\r').unwrap_or(text);
        let start = self.text.len() as u32;
        self.text.push_str(text);
        let end = self.text.len() as u32;
        self.lines.push(Line {
            kind,
            old,
            new,
            start,
            end,
            state: 0,
            no_eol: false,
            cr,
            lossy: false,
            emph_start: 0,
            emph_len: 0,
        });
        match kind {
            Kind::Add => self.added += 1,
            Kind::Del => self.removed += 1,
            Kind::Ctx => {},
        }
    }
}

pub struct DiffSet {
    pub gen: u64,
    pub root: PathBuf,
    /// Ruta del repositorio para mostrar (con ~).
    pub label: String,
    pub branch: String,
    pub files: Vec<FileDiff>,
    pub added: u32,
    pub removed: u32,
    pub error: Option<String>,
    /// Ficheros sin seguimiento que no se han cargado (por haber demasiados).
    pub omitted: usize,
}

pub(crate) fn tilde(p: &Path) -> String {
    let home = crate::config::home_dir();
    match p.strip_prefix(&home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Solo rutas absolutas. En Windows Git Bash también puede estar instalado
/// sin que el usuario haya incluido Git en el PATH de las aplicaciones.
#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn git_bin() -> Option<&'static str> {
    static BIN: OnceLock<Option<String>> = OnceLock::new();
    BIN.get_or_init(|| {
        #[cfg(windows)]
        let bin = platform::which("git.exe")
            .or_else(|| platform::git_bash()?.parent().map(|p| p.join("git.exe")).filter(|p| p.is_file()));
        #[cfg(target_os = "linux")]
        let bin = {
            let path = std::env::var_os("PATH").unwrap_or_default();
            std::env::split_paths(&path)
                .chain([PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")])
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("git"))
                .find(|p| crate::home::is_exec(p))
        };
        bin.and_then(|p| p.into_os_string().into_string().ok())
    })
    .as_deref()
}

/// Al abrir la app desde el Finder el PATH es el mínimo, así que se prueba
/// también Homebrew. `/usr/bin/git` sin las Command Line Tools abriría su instalador.
#[cfg(target_os = "macos")]
pub(crate) fn git_bin() -> Option<&'static str> {
    static BIN: OnceLock<Option<&'static str>> = OnceLock::new();
    *BIN.get_or_init(|| {
        for p in ["/opt/homebrew/bin/git", "/usr/local/bin/git"] {
            if Path::new(p).exists() {
                return Some(p);
            }
        }
        let clt = crate::os::command("/usr/bin/xcode-select")
            .arg("-p")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        clt.then_some("/usr/bin/git")
    })
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let bin = git_bin().ok_or_else(|| t(if cfg!(target_os = "macos") { S::GitMissingMac } else { S::GitMissing }))?;
    let out = crate::gitsafe::read(&mut crate::gitsafe::command(bin, dir, args)?, None)?;
    stdout(out)
}

fn stdout(out: std::process::Output) -> Result<Vec<u8>, String> {
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let msg = msg.lines().next().unwrap_or("").trim_start_matches("fatal: ").to_string();
        return Err(msg);
    }
    Ok(out.stdout)
}

/// Carga los cambios del repositorio que contiene `cwd`.
pub fn load(gen: u64, cwd: &Path) -> DiffSet {
    let mut set = DiffSet {
        gen,
        root: cwd.to_path_buf(),
        label: tilde(cwd),
        branch: String::new(),
        files: Vec::new(),
        added: 0,
        removed: 0,
        error: None,
        omitted: 0,
    };
    // Todo a la vez: la raíz, la rama, el diff y los ficheros sin seguimiento. `ls-files` en vez
    // de `status`, que volvería a leer y hashear cada fichero modificado.
    let diff_args = |base: &'static str| -> Vec<&'static str> {
        vec![
            "-c",
            "core.quotepath=off",
            "-c",
            "diff.noprefix=false",
            "-c",
            "diff.mnemonicPrefix=false",
            "-c",
            "diff.relative=false",
            "diff",
            base,
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "-U3",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--ignore-submodules=dirty",
            "--submodule=short",
            "--",
        ]
    };
    let (top, branch, diff, others) = std::thread::scope(|sc| {
        let top = sc.spawn(|| git(cwd, &["rev-parse", "--show-toplevel"]));
        let branch = sc.spawn(|| git(cwd, &["symbolic-ref", "-q", "--short", "HEAD"]));
        let others = sc.spawn(|| git(cwd, &["ls-files", "--others", "--exclude-standard", "-z", "--full-name", ":/"]));
        let diff = git(cwd, &diff_args("HEAD"));
        let join = |h: std::thread::ScopedJoinHandle<'_, Result<Vec<u8>, String>>| {
            h.join().unwrap_or_else(|_| Err("git".into()))
        };
        (join(top), join(branch), diff, join(others))
    });
    let root = match top {
        Ok(o) => PathBuf::from(String::from_utf8_lossy(&o).trim_end_matches('\n')),
        Err(e) => {
            set.error = Some(if e.contains("not a git repository") { t(S::NotARepo).into() } else { e });
            return set;
        },
    };
    set.root = root.clone();
    set.label = tilde(&root);
    set.branch = match branch {
        Ok(b) => String::from_utf8_lossy(&b).trim().to_string(),
        // HEAD suelto: el commit abreviado.
        Err(_) => git(&root, &["rev-parse", "--short", "HEAD"])
            .map(|o| String::from_utf8_lossy(&o).trim().to_string())
            .unwrap_or_default(),
    };
    let mut untracked: Vec<String> = others
        .unwrap_or_default()
        .split(|&b| b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect();
    crate::sort::ascending(&mut untracked);

    // Sin ningún commit todavía, la base es el árbol vacío.
    let diff = match diff {
        Err(e) if e.contains("HEAD") => git(&root, &diff_args(EMPTY_TREE)),
        other => other,
    };
    match diff {
        Ok(out) => parse_unified(&out, &mut set.files),
        Err(e) => set.error = Some(e),
    }

    if untracked.len() > MAX_UNTRACKED {
        set.omitted = untracked.len() - MAX_UNTRACKED;
        untracked.truncate(MAX_UNTRACKED);
    }
    for path in untracked {
        set.files.push(untracked_file(&root, path));
    }
    crate::sort::by(&mut set.files, |a, b| a.path.cmp(&b.path));

    // Cada fichero es independiente: se reparten entre los núcleos.
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8);
    let chunk = set.files.len().div_ceil(threads).max(4);
    std::thread::scope(|sc| {
        for part in set.files.chunks_mut(chunk) {
            let root = &root;
            sc.spawn(move || part.iter_mut().for_each(|f| finish(root, f)));
        }
    });
    for f in &set.files {
        set.added += f.added;
        set.removed += f.removed;
    }
    set
}

fn read_text(path: &Path) -> Result<String, String> {
    use std::io::Read;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).map_err(|e| e.to_string())?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(t(S::BinaryFile).into());
    }
    if meta.len() > MAX_FILE {
        return Err(tf(S::LargeFile, &[&format!("{:.1}", meta.len() as f64 / 1_048_576.0)]));
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(64 * 1024));
    file.take(MAX_FILE + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(tf(S::LargeFile, &[&format!("{:.1}", bytes.len() as f64 / 1_048_576.0)]));
    }
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return Err(t(S::BinaryFile).into());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn untracked_file(root: &Path, path: String) -> FileDiff {
    let mut f = FileDiff::new(path, Status::Untracked);
    match read_text(&root.join(&f.path)) {
        Ok(text) => {
            let src = Source::new(text, f.lang);
            let n = src.lines();
            for i in 1..=n {
                let l = src.line(i).to_string();
                f.push_line(Kind::Add, 0, i, &l);
            }
            f.hunks.push(Hunk {
                old_start: 0,
                old_len: 0,
                new_start: if n == 0 { 0 } else { 1 },
                new_len: n,
                first: 0,
                end: f.lines.len(),
                context: String::new(),
            });
            f.source = Some(src);
            if n == 0 {
                f.note = Some(t(S::EmptyFile).into());
            }
        },
        Err(e) => {
            f.binary = e == t(S::BinaryFile);
            f.note = Some(e);
        },
    }
    f
}

/// Contexto, estados de resaltado, palabras cambiadas y anchura del número de línea.
fn finish(root: &Path, f: &mut FileDiff) {
    if f.source.is_none() && !f.binary && !f.lines.is_empty() && f.status != Status::Deleted {
        if let Ok(text) = read_text(&root.join(&f.path)) {
            f.source = Some(Source::new(text, f.lang));
        }
    }
    if f.lines.is_empty() && f.note.is_none() {
        f.note = Some(match (f.binary, f.status) {
            (true, _) => t(S::BinaryFile).into(),
            (_, Status::Renamed) => t(S::RenamedUnchanged).into(),
            (_, Status::Added) => t(S::EmptyFile).into(),
            _ => t(S::NoContentChanges).into(),
        });
    }
    highlight_states(f);
    word_diff(f);
    let lock = matches!(
        f.path.rsplit('/').next().unwrap_or(""),
        "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "bun.lock"
            | "bun.lockb"
            | "Cargo.lock"
            | "Gemfile.lock"
            | "composer.lock"
            | "poetry.lock"
            | "uv.lock"
            | "go.sum"
            | "Package.resolved"
    );
    f.heavy = lock || f.lines.len() > HEAVY_LINES;
    set_digits(f);
}

fn set_digits(f: &mut FileDiff) {
    let max_line =
        f.lines.iter().map(|l| l.old.max(l.new)).chain(f.source.as_ref().map(|s| s.lines())).max().unwrap_or(1);
    f.digits = max_line.max(1).ilog10() + 1;
}

// ───────────────────────── Edición a mano ─────────────────────────

/// Una línea de un fragmento recalculado al editar: tipo, números antes y después, texto.
pub struct EditLine<'a> {
    pub kind: Kind,
    pub old: u32,
    pub new: u32,
    pub text: &'a str,
}

pub struct EditHunk<'a> {
    pub new_start: u32,
    pub new_len: u32,
    pub context: String,
    pub lines: Vec<EditLine<'a>>,
}

impl FileDiff {
    /// El mismo fichero con el contenido editado en el panel (`source`) y sus fragmentos ya
    /// calculados: conserva la ruta, el estado y el lenguaje.
    pub fn edited(&self, source: Source, hunks: Vec<EditHunk>) -> FileDiff {
        let mut f = FileDiff::new(self.path.clone(), self.status);
        f.old_path = self.old_path.clone();
        f.lang = self.lang;
        f.heavy = self.heavy;
        // El fichero que se edita está en UTF-8, pero lo que se le quitó puede que no.
        let lossy: std::collections::HashSet<u32> = self.lines.iter().filter(|l| l.lossy).map(|l| l.old).collect();
        for h in hunks {
            let first = f.lines.len();
            for l in &h.lines {
                f.push_line(l.kind, l.old, l.new, l.text);
                if let Some(last) = f.lines.last_mut().filter(|l| l.old > 0 && lossy.contains(&l.old)) {
                    last.lossy = true;
                }
            }
            let old_start = h.lines.iter().find(|l| l.old > 0).map_or(0, |l| l.old);
            let old_len = h.lines.iter().filter(|l| !matches!(l.kind, Kind::Add)).count() as u32;
            f.hunks.push(Hunk {
                old_start,
                old_len,
                new_start: h.new_start,
                new_len: h.new_len,
                first,
                end: f.lines.len(),
                context: h.context,
            });
        }
        if f.lines.is_empty() {
            f.note = Some(t(S::NoContentChanges).into());
        }
        f.source = Some(source);
        highlight_states(&mut f);
        word_diff(&mut f);
        set_digits(&mut f);
        f
    }
}

/// Estado del resaltado al principio de cada línea del diff. Las del lado nuevo lo toman del
/// fichero en disco (exacto); las quitadas lo arrastran dentro de su fragmento.
fn highlight_states(f: &mut FileDiff) {
    let lang = f.lang;
    let src = f.source.as_ref();
    for h in &f.hunks {
        let start = src.map(|s| s.state(h.new_first())).unwrap_or(syntax::NORMAL);
        let (mut os, mut ns) = (start, start);
        for i in h.first..h.end {
            let l = f.lines[i];
            let text = &f.text[l.start as usize..l.end as usize];
            let state = match (l.kind, src) {
                (Kind::Del, _) => {
                    let s = os;
                    os = syntax::advance(lang, text, os);
                    s
                },
                // Con el fichero en disco el lado nuevo es exacto y no hace falta recorrerlo.
                (Kind::Add, Some(src)) => src.state(l.new),
                (Kind::Ctx, Some(src)) => {
                    os = src.state(l.new + 1);
                    src.state(l.new)
                },
                (Kind::Add, None) => {
                    let s = ns;
                    ns = syntax::advance(lang, text, ns);
                    s
                },
                (Kind::Ctx, None) => {
                    let s = ns;
                    ns = syntax::advance(lang, text, ns);
                    os = ns;
                    s
                },
            };
            f.lines[i].state = state;
        }
    }
}

// ───────────────────────── Palabras cambiadas ─────────────────────────

/// Trocea en palabras, espacios y signos sueltos (rangos de bytes).
fn tokens(s: &str, out: &mut Vec<(u32, u32)>) {
    out.clear();
    let b = s.as_bytes();
    let class = |c: u8| {
        if c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80 {
            0
        } else if c == b' ' || c == b'\t' {
            1
        } else {
            2
        }
    };
    let mut i = 0;
    while i < b.len() {
        let st = i;
        let k = class(b[i]);
        i += 1;
        // Los bytes ≥ 0x80 van siempre con las palabras: nunca se parte un carácter UTF-8.
        if k != 2 {
            while i < b.len() && class(b[i]) == k {
                i += 1;
            }
        }
        out.push((st as u32, i as u32));
    }
}

/// Búferes reutilizados entre parejas de líneas (sin asignar memoria por línea).
#[derive(Default)]
struct WordDiff {
    dt: Vec<(u32, u32)>,
    at: Vec<(u32, u32)>,
    dp: Vec<u16>,
    dc: Vec<bool>,
    ac: Vec<bool>,
}

impl WordDiff {
    /// Marca en `dc`/`ac` los tokens que no están en la subsecuencia común más larga. Antes
    /// recorta el principio y el final comunes, así que lo normal (un cambio pequeño en una
    /// línea larga) no llega a la tabla.
    fn run(&mut self, d: &str, a: &str) -> bool {
        tokens(d, &mut self.dt);
        tokens(a, &mut self.at);
        let (dt, at) = (std::mem::take(&mut self.dt), std::mem::take(&mut self.at));
        let ok = self.mark(d, a, &dt, &at);
        self.dt = dt;
        self.at = at;
        ok
    }

    fn mark(&mut self, d: &str, a: &str, dt: &[(u32, u32)], at: &[(u32, u32)]) -> bool {
        let (db, ab) = (d.as_bytes(), a.as_bytes());
        let eq = |i: usize, j: usize| {
            let (x, y) = (dt[i], at[j]);
            db[x.0 as usize..x.1 as usize] == ab[y.0 as usize..y.1 as usize]
        };
        let (n, m) = (dt.len(), at.len());
        let mut pre = 0;
        while pre < n && pre < m && eq(pre, pre) {
            pre += 1;
        }
        let mut suf = 0;
        while suf < n - pre && suf < m - pre && eq(n - 1 - suf, m - 1 - suf) {
            suf += 1;
        }
        self.dc.clear();
        self.dc.resize(n, false);
        self.ac.clear();
        self.ac.resize(m, false);
        let (dn, am) = (n - pre - suf, m - pre - suf);
        if dn == 0 || am == 0 {
            self.dc[pre..pre + dn].fill(true);
            self.ac[pre..pre + am].fill(true);
            return true;
        }
        if dn * am > 200_000 {
            return false;
        }
        let w = am + 1;
        self.dp.clear();
        self.dp.resize((dn + 1) * w, 0);
        for i in (0..dn).rev() {
            for j in (0..am).rev() {
                self.dp[i * w + j] = if eq(pre + i, pre + j) {
                    self.dp[(i + 1) * w + j + 1] + 1
                } else {
                    self.dp[(i + 1) * w + j].max(self.dp[i * w + j + 1])
                };
            }
        }
        self.dc[pre..pre + dn].fill(true);
        self.ac[pre..pre + am].fill(true);
        let (mut i, mut j) = (0, 0);
        while i < dn && j < am {
            if eq(pre + i, pre + j) {
                self.dc[pre + i] = false;
                self.ac[pre + j] = false;
                i += 1;
                j += 1;
            } else if self.dp[(i + 1) * w + j] >= self.dp[i * w + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
        true
    }
}

/// Une los tokens cambiados en tramos (los espacios entre dos cambios también cuentan).
fn ranges(s: &str, toks: &[(u32, u32)], changed: &[bool], out: &mut Vec<(u32, u32)>) -> usize {
    let start = out.len();
    for (k, &(st, en)) in toks.iter().enumerate() {
        if !changed[k] {
            continue;
        }
        let joined = out.len() > start;
        match out.last_mut() {
            Some(last) if joined && s[last.1 as usize..st as usize].trim().is_empty() => last.1 = en,
            _ => out.push((st, en)),
        }
    }
    // Sin espacios en los bordes: se resalta lo que cambia, no el hueco de alrededor.
    let mut k = start;
    while k < out.len() {
        let r = out[k];
        let t = &s[r.0 as usize..r.1 as usize];
        let lead = t.len() - t.trim_start().len();
        let trail = t.len() - t.trim_end().len();
        if lead + trail >= t.len() {
            out.remove(k);
        } else {
            out[k] = (r.0 + lead as u32, r.1 - trail as u32);
            k += 1;
        }
    }
    out.len() - start
}

fn word_diff(f: &mut FileDiff) {
    let mut wd = WordDiff::default();
    let mut i = 0;
    let n = f.lines.len();
    while i < n {
        if f.lines[i].kind != Kind::Del {
            i += 1;
            continue;
        }
        let d0 = i;
        while i < n && f.lines[i].kind == Kind::Del {
            i += 1;
        }
        let a0 = i;
        while i < n && f.lines[i].kind == Kind::Add {
            i += 1;
        }
        let pairs = (a0 - d0).min(i - a0);
        for k in 0..pairs {
            let (di, ai) = (d0 + k, a0 + k);
            let (dl, al) = (f.lines[di], f.lines[ai]);
            let ds = &f.text[dl.start as usize..dl.end as usize];
            let as_ = &f.text[al.start as usize..al.end as usize];
            if ds.len() > 4000 || as_.len() > 4000 || ds.trim() == as_.trim() || !wd.run(ds, as_) {
                continue;
            }
            // Si casi nada coincide, la línea se ha reescrito: resaltar palabras solo mete ruido.
            let same: usize = wd
                .dt
                .iter()
                .zip(&wd.dc)
                .filter(|(_, c)| !**c)
                .map(|(&(s, e), _)| ds[s as usize..e as usize].trim().len())
                .sum();
            let total = ds.trim().len().max(as_.trim().len()).max(1);
            if same * 10 < total * 4 {
                continue;
            }
            for (li, s, toks, ch) in [(di, ds, &wd.dt, &wd.dc), (ai, as_, &wd.at, &wd.ac)] {
                let start = f.emph.len() as u32;
                let count = ranges(s, toks, ch, &mut f.emph);
                if count > 0 {
                    f.lines[li].emph_start = start;
                    f.lines[li].emph_len = count as u32;
                }
            }
        }
    }
}

// ───────────────────────── Diff unificado ─────────────────────────

/// Quita las comillas de C con las que git escribe rutas con caracteres raros.
fn unquote(s: &str) -> String {
    let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else { return s.to_string() };
    let b = inner.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += 1;
            match b[i] {
                b'n' => out.push(b'\n'),
                b't' => out.push(b'\t'),
                b'r' => out.push(b'\r'),
                b'"' => out.push(b'"'),
                b'\\' => out.push(b'\\'),
                b'a' => out.push(7),
                b'b' => out.push(8),
                b'f' => out.push(12),
                b'v' => out.push(11),
                d @ b'0'..=b'7' => {
                    let mut v = (d - b'0') as u32;
                    for _ in 0..2 {
                        if i + 1 < b.len() && (b'0'..=b'7').contains(&b[i + 1]) {
                            i += 1;
                            v = v * 8 + (b[i] - b'0') as u32;
                        }
                    }
                    out.push(v as u8);
                },
                c => out.push(c),
            }
            i += 1;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Ruta de una línea `--- a/x` / `+++ b/x` (None si es /dev/null).
fn header_path(rest: &str) -> Option<String> {
    let rest = rest.strip_suffix('\t').unwrap_or(rest);
    if rest == "/dev/null" {
        return None;
    }
    let p = unquote(rest);
    Some(p.strip_prefix("a/").or_else(|| p.strip_prefix("b/")).unwrap_or(&p).to_string())
}

/// Ruta de `diff --git a/x b/x` (la cabecera es ambigua con espacios; se afina después).
fn git_header_path(rest: &str) -> String {
    if let Some(quoted) = rest.strip_prefix('"') {
        if let Some(end) = quoted.find("\" ").map(|p| p + 2) {
            return header_path(rest[end..].trim()).unwrap_or_default();
        }
    }
    // `a/x b/x`: las dos mitades iguales (con `get`, que no parte un carácter UTF-8).
    let n = rest.len();
    if n % 2 == 1 {
        let a = rest.get(..n / 2).and_then(|a| a.strip_prefix("a/"));
        let b = rest.get(n / 2 + 1..).and_then(|b| b.strip_prefix("b/"));
        if let (Some(a), Some(b)) = (a, b) {
            if a == b {
                return b.to_string();
            }
        }
    }
    rest.rfind(" b/").map(|p| rest[p + 3..].to_string()).unwrap_or_else(|| rest.to_string())
}

fn parse_range(s: &str) -> (u32, u32) {
    let mut it = s.splitn(2, ',');
    let start = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let len = it.next().map(|v| v.parse().unwrap_or(0)).unwrap_or(1);
    (start, len)
}

fn parse_unified(out: &[u8], files: &mut Vec<FileDiff>) {
    let mut cur: Option<FileDiff> = None;
    let (mut old_no, mut new_no) = (0u32, 0u32);
    let (mut old_left, mut new_left) = (0u32, 0u32);
    for raw in out.split(|&b| b == b'\n') {
        let raw = String::from_utf8_lossy(raw);
        // Solo copia la línea si ha tenido que cambiar algo.
        let lossy = matches!(raw, std::borrow::Cow::Owned(_));
        let raw = raw.as_ref();
        if old_left > 0 || new_left > 0 {
            let tag = raw.as_bytes().first().copied().unwrap_or(b' ');
            if let (Some(f), true) = (cur.as_mut(), matches!(tag, b' ' | b'-' | b'+' | b'\\')) {
                let text = raw.get(1..).unwrap_or("");
                match tag {
                    b' ' => {
                        f.push_line(Kind::Ctx, old_no, new_no, text);
                        old_no += 1;
                        new_no += 1;
                        old_left = old_left.saturating_sub(1);
                        new_left = new_left.saturating_sub(1);
                    },
                    b'-' => {
                        f.push_line(Kind::Del, old_no, 0, text);
                        old_no += 1;
                        old_left = old_left.saturating_sub(1);
                    },
                    b'+' => {
                        f.push_line(Kind::Add, 0, new_no, text);
                        new_no += 1;
                        new_left = new_left.saturating_sub(1);
                    },
                    _ => {
                        if let Some(l) = f.lines.last_mut() {
                            l.no_eol = true;
                        }
                    },
                }
                if let Some(l) = f.lines.last_mut().filter(|_| lossy) {
                    l.lossy = true;
                }
                if let Some(h) = f.hunks.last_mut() {
                    h.end = f.lines.len();
                }
                continue;
            }
            // Algo inesperado: se da el fragmento por terminado y la línea se trata como cabecera.
            old_left = 0;
            new_left = 0;
        }
        // «\ No newline at end of file», de la línea de antes.
        if raw.starts_with('\\') {
            if let Some(l) = cur.as_mut().and_then(|f| f.lines.last_mut()) {
                l.no_eol = true;
            }
            continue;
        }
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            if let Some(f) = cur.take() {
                files.push(f);
            }
            cur = Some(FileDiff::new(git_header_path(rest), Status::Modified));
            continue;
        }
        let Some(f) = cur.as_mut() else { continue };
        if raw.starts_with("new file mode") {
            f.status = Status::Added;
        } else if raw.starts_with("deleted file mode") {
            f.status = Status::Deleted;
        } else if let Some(p) = raw.strip_prefix("rename from ") {
            f.old_path = Some(unquote(p));
            f.status = Status::Renamed;
        } else if let Some(p) = raw.strip_prefix("rename to ") {
            f.path = unquote(p);
        } else if let Some(m) = raw.strip_prefix("old mode ") {
            f.note = Some(format!("{} {m}", t(S::ModeChange)));
        } else if let Some(m) = raw.strip_prefix("new mode ") {
            if let Some(n) = f.note.as_mut() {
                n.push_str(&format!(" → {m}"));
            }
        } else if raw.starts_with("Binary files ") || raw.starts_with("GIT binary patch") {
            f.binary = true;
        } else if let Some(p) = raw.strip_prefix("--- ") {
            if let Some(p) = header_path(p) {
                if f.status == Status::Deleted || f.path.is_empty() {
                    f.path = p;
                }
            }
        } else if let Some(p) = raw.strip_prefix("+++ ") {
            if let Some(p) = header_path(p) {
                f.path = p;
            }
        } else if let Some(rest) = raw.strip_prefix("@@ -") {
            let (ranges, context) = rest.split_once(" @@").unwrap_or((rest, ""));
            let (old, new) = ranges.split_once(" +").unwrap_or((ranges, "0,0"));
            let (os, ol) = parse_range(old);
            let (ns, nl) = parse_range(new);
            old_no = os.max(1);
            new_no = ns.max(1);
            old_left = ol;
            new_left = nl;
            f.hunks.push(Hunk {
                old_start: os,
                old_len: ol,
                new_start: ns,
                new_len: nl,
                first: f.lines.len(),
                end: f.lines.len(),
                context: context.trim().to_string(),
            });
        }
    }
    if let Some(f) = cur.take() {
        files.push(f);
    }
    // Las notas de permisos solo valen si no hay nada más que enseñar.
    for f in files.iter_mut() {
        f.lang = syntax::detect(&f.path);
        if !f.lines.is_empty() && f.note.as_deref().is_some_and(|n| n.starts_with(t(S::ModeChange))) {
            f.note = None;
        }
    }
}

/// Un `DiffSet` a partir de un diff unificado y el contenido actual de cada fichero (tests).
#[cfg(test)]
pub fn from_unified(text: &str, sources: &[(&str, &str)]) -> DiffSet {
    let mut files = Vec::new();
    parse_unified(text.as_bytes(), &mut files);
    for f in &mut files {
        if let Some((_, src)) = sources.iter().find(|(p, _)| *p == f.path) {
            f.source = Some(Source::new(src.to_string(), f.lang));
        }
        finish(Path::new("/nonexistent"), f);
    }
    DiffSet {
        gen: 1,
        root: PathBuf::from("/repo"),
        label: "~/repo".into(),
        branch: "main".into(),
        added: files.iter().map(|f| f.added).sum(),
        removed: files.iter().map(|f| f.removed).sum(),
        files,
        error: None,
        omitted: 0,
    }
}

/// Construye un patch unificado válido para un único hunk de `file`.
pub fn hunk_patch(file: &FileDiff, hi: usize) -> Option<String> {
    let h = file.hunks.get(hi)?;
    if h.first >= h.end || file.binary {
        return None;
    }
    let old_path = file.old_path.as_deref().unwrap_or(&file.path);
    if old_path.contains(['\n', '\r', '\0']) || file.path.contains(['\n', '\r', '\0']) {
        return None;
    }
    let mut out = String::new();
    out.push_str(&format!("diff --git a/{old_path} b/{}\n", file.path));
    match file.status {
        Status::Added | Status::Untracked => {
            out.push_str("--- /dev/null\n");
            out.push_str(&format!("+++ b/{}\n", file.path));
        },
        Status::Deleted => {
            out.push_str(&format!("--- a/{old_path}\n"));
            out.push_str("+++ /dev/null\n");
        },
        _ => {
            out.push_str(&format!("--- a/{old_path}\n"));
            out.push_str(&format!("+++ b/{}\n", file.path));
        },
    }
    out.push_str(&format!("@@ -{},{} +{},{} @@\n", h.old_start, h.old_len, h.new_start, h.new_len));
    for line in &file.lines[h.first..h.end] {
        let prefix = match line.kind {
            Kind::Ctx => ' ',
            Kind::Add => '+',
            Kind::Del => '-',
        };
        out.push(prefix);
        out.push_str(file.text(line));
        out.push_str(if line.cr { "\r\n" } else { "\n" });
        if line.no_eol {
            out.push_str("\\ No newline at end of file\n");
        }
    }
    Some(out)
}

/// Git no guarda nada de un fichero sin seguimiento: descartarlo es perderlo. Por eso va a la
/// papelera (`trash`), y solo si sigue siendo el que se está viendo.
fn discard_untracked(
    root: &Path,
    file: &FileDiff,
    trash: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let target = root.join(&file.path);
    let meta = std::fs::symlink_metadata(&target).map_err(|e| e.to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("refusing to remove non-regular file".into());
    }
    let canon_root = root.canonicalize().map_err(|e| e.to_string())?;
    let canon_parent =
        target.parent().ok_or_else(|| "invalid path".to_string())?.canonicalize().map_err(|e| e.to_string())?;
    if !canon_parent.starts_with(&canon_root) {
        return Err("path escapes repository root".into());
    }
    let shown = file.source.as_ref().map(Source::text);
    if shown.is_none() || read_text(&target).ok().as_deref() != shown {
        return Err(tf(S::DiffStale, &[&file.path]));
    }
    trash(&target).map_err(|e| tf(S::DiffTrashFailed, &[&file.path, &e]))
}

/// Acepta (`stage = true`, `git apply --cached`) o descarta (`stage = false`, `git apply --reverse`)
/// un único hunk del diff.
pub fn apply_hunk(root: &Path, file: &FileDiff, hi: usize, stage: bool) -> Result<(), String> {
    use std::io::Write;
    let bin = git_bin().ok_or_else(|| t(if cfg!(target_os = "macos") { S::GitMissingMac } else { S::GitMissing }))?;
    // Con un filtro del repo (anulado en `gitsafe`), lo que se ve aquí no es lo que git guarda.
    if (stage || file.status != Status::Untracked) && crate::gitsafe::filtered(bin, root, &file.path, !stage)? {
        return Err(t(S::DiffRepoFilter).into());
    }
    // Se ha leído como UTF-8: lo que no lo era ya no está, y se escribiría el sustituto.
    let lossy = |h: &Hunk| file.lines[h.first..h.end].iter().any(|l| l.lossy);
    if file.status != Status::Untracked && file.hunks.get(hi).is_some_and(lossy) {
        return Err(t(S::DiffNotUtf8).into());
    }
    if file.status == Status::Untracked {
        if stage {
            let mut add = crate::gitsafe::command(bin, root, &["add", "--", &file.path])?;
            // Un fichero que se llame `*` es ese, no todos.
            add.env("GIT_LITERAL_PATHSPECS", "1");
            return stdout(add.output().map_err(|e| format!("git: {e}"))?).map(|_| ());
        }
        return discard_untracked(root, file, crate::os::trash);
    }
    let patch = hunk_patch(file, hi).ok_or_else(|| "invalid hunk".to_string())?;
    let args = ["apply", "--unidiff-zero", if stage { "--cached" } else { "--reverse" }, "-"];
    let mut cmd = crate::gitsafe::command(bin, root, &args)?;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(patch.as_bytes()).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        Err(if err.is_empty() { "git apply failed".into() } else { err })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_git_reads_a_new_project_in_a_path_with_spaces() {
        if git_bin().is_none() {
            #[cfg(target_os = "linux")]
            assert!(!Path::new("/usr/bin/git").is_file(), "system Git was not detected");
            #[cfg(windows)]
            assert!(platform::which("git.exe").is_none(), "Git for Windows was not detected");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("mi proyecto");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q"]).unwrap();
        let name = "midterm prueba.rs";
        std::fs::write(dir.join(name), "fn main() {}\n").unwrap();
        let changes = load(1, &dir);
        assert!(changes.error.is_none(), "{:?}", changes.error);
        assert!(changes.files.iter().any(|f| f.path == name && f.status == Status::Untracked && f.added == 1));
    }

    #[test]
    fn untracked_files_go_to_the_trash_only_if_they_are_the_ones_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nota.txt");
        std::fs::write(&path, "uno\n").unwrap();
        let file = untracked_file(tmp.path(), "nota.txt".into());
        let bin = tempfile::tempdir().unwrap();
        let trash = |p: &Path| std::fs::rename(p, bin.path().join("nota.txt")).map_err(|e| e.to_string());
        // Ha cambiado desde que se leyó: lo que se ve no es lo que se perdería.
        std::fs::write(&path, "uno\ndos\n").unwrap();
        assert!(discard_untracked(tmp.path(), &file, trash).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "uno\ndos\n");
        std::fs::write(&path, "uno\n").unwrap();
        // Sin papelera no se borra.
        assert!(discard_untracked(tmp.path(), &file, |_| Err("no".into())).unwrap_err().contains("nota.txt"));
        assert!(path.exists());
        discard_untracked(tmp.path(), &file, trash).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(bin.path().join("nota.txt")).unwrap(), "uno\n");
    }

    const SAMPLE: &str = "diff --git a/src/a.ts b/src/a.ts
index 1111111..2222222 100644
--- a/src/a.ts
+++ b/src/a.ts
@@ -1,4 +1,5 @@ export function x() {
 import { z } from 'astro:schema'
-import { foo } from './foo'
+import { foo, bar } from './foo'
+import { baz } from './baz'

 const a = 1
@@ -10,2 +11,0 @@
-const gone = 1
-const gone2 = 2
diff --git a/old name.txt b/new name.txt
similarity index 100%
rename from old name.txt
rename to new name.txt
diff --git a/bin.png b/bin.png
Binary files a/bin.png and b/bin.png differ
diff --git a/run.sh b/run.sh
old mode 100644
new mode 100755
diff --git a/gone.rs b/gone.rs
deleted file mode 100644
--- a/gone.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn main() {
-}
\\ No newline at end of file
";

    /// Aceptar o descartar un cambio deja los mismos bytes que había, o no deja nada.
    #[test]
    fn hunks_keep_every_byte() {
        use crate::gitsafe::tests::run;
        let Some(bin) = git_bin() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        run(bin, dir, &["init", "-q"]);
        run(bin, dir, &["config", "core.autocrlf", "false"]);
        let commit = |files: &[(&str, &[u8])]| {
            for (name, bytes) in files {
                std::fs::write(dir.join(name), bytes).unwrap();
            }
            run(bin, dir, &["add", "."]);
            run(bin, dir, &["-c", "user.name=a", "-c", "user.email=a@example.invalid", "commit", "-q", "-m", "i"]);
        };
        commit(&[
            ("crlf", b"uno\r\ndos\r\n"),
            ("end", b"uno\ndos"),
            ("latin", b"uno\ndos\n"),
            ("gone", b"uno\nni\xf1o\n"),
            ("mark", "uno\n\u{fffd}\n".as_bytes()),
        ]);
        let new: [(&str, &[u8]); 5] = [
            ("crlf", b"uno\r\ntres\r\n"),
            ("end", b"uno\ntres"),
            ("latin", b"uno\nni\xf1o\n"),
            ("gone", b"uno\n"),
            ("mark", "dos\n\u{fffd}\n".as_bytes()),
        ];
        for (name, bytes) in new {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let set = load(1, dir);
        let file = |name: &str| set.files.iter().find(|f| f.path == name).unwrap();
        let index = |name: &str| git(dir, &["show", &format!(":{name}")]).unwrap();
        // El carácter de sustitución escrito en el fichero es UTF-8 como otro cualquiera.
        let mark = "uno\n\u{fffd}\n".as_bytes();
        for (name, was, now) in
            [("crlf", &b"uno\r\ndos\r\n"[..], new[0].1), ("end", b"uno\ndos", new[1].1), ("mark", mark, new[4].1)]
        {
            apply_hunk(dir, file(name), 0, true).unwrap();
            assert_eq!(index(name), now, "{name}");
            apply_hunk(dir, file(name), 0, false).unwrap();
            assert_eq!(std::fs::read(dir.join(name)).unwrap(), was, "{name}");
        }
        for (name, was) in [("latin", &b"uno\ndos\n"[..]), ("gone", b"uno\nni\xf1o\n")] {
            for stage in [true, false] {
                assert_eq!(apply_hunk(dir, file(name), 0, stage), Err(t(S::DiffNotUtf8).into()));
            }
            assert_eq!(index(name), was);
        }
        // Un fichero nuevo entero, y uno que se llama como un patrón.
        #[cfg(unix)]
        {
            std::fs::write(dir.join("*"), "x\n").unwrap();
            let set = load(2, dir);
            apply_hunk(dir, set.files.iter().find(|f| f.path == "*").unwrap(), 0, true).unwrap();
            assert_eq!(index("latin"), b"uno\ndos\n");
        }
    }

    #[test]
    fn parses_unified_diff() {
        let mut files = Vec::new();
        parse_unified(SAMPLE.as_bytes(), &mut files);
        assert_eq!(files.len(), 5);
        let a = &files[0];
        assert_eq!(a.path, "src/a.ts");
        assert_eq!(a.hunks.len(), 2);
        assert_eq!((a.added, a.removed), (2, 3));
        assert_eq!(a.hunks[0].context, "export function x() {");
        assert_eq!(a.lines[0].kind, Kind::Ctx);
        assert_eq!((a.lines[0].old, a.lines[0].new), (1, 1));
        assert_eq!(a.text(&a.lines[1]), "import { foo } from './foo'");
        assert_eq!(a.lines[3].new, 3);
        // Línea de contexto vacía (git escribe un espacio).
        assert_eq!(a.text(&a.lines[4]), "");
        assert_eq!(a.hunks[1].new_first(), 12);
        assert_eq!(a.hunks[1].end - a.hunks[1].first, 2);
        // Un nombre de fichero con salto de línea no genera parche inyectable.
        let mut crafted = FileDiff::new("a\n+++ b/other.txt".into(), Status::Modified);
        crafted.push_line(Kind::Add, 0, 1, "x");
        crafted.hunks.push(Hunk {
            old_start: 0,
            old_len: 0,
            new_start: 1,
            new_len: 1,
            first: 0,
            end: 1,
            context: String::new(),
        });
        assert!(hunk_patch(&crafted, 0).is_none());
        // Las claves PEM multilínea se redactan enteras en la vista de diff aunque el fichero no sea .pem.
        let mut pem = FileDiff::new("secrets.yaml".into(), Status::Modified);
        pem.push_line(Kind::Add, 0, 1, "-----BEGIN RSA PRIVATE KEY-----");
        pem.push_line(Kind::Add, 0, 2, "MIIEpAIBAAKCAQEA1234567890abcdef");
        pem.push_line(Kind::Add, 0, 3, "-----END RSA PRIVATE KEY-----");
        assert!(!pem.line_mask(1).is_empty());
        let r = &files[1];
        assert_eq!(
            (r.status, r.path.as_str(), r.old_path.as_deref()),
            (Status::Renamed, "new name.txt", Some("old name.txt"))
        );
        assert!(files[2].binary);
        assert_eq!(files[3].note.as_deref(), Some("Permissions 100644 → 100755"));
        let d = &files[4];
        assert_eq!((d.status, d.path.as_str(), d.removed), (Status::Deleted, "gone.rs", 2));
    }

    #[test]
    fn word_level_changes() {
        let mut files = Vec::new();
        parse_unified(SAMPLE.as_bytes(), &mut files);
        let f = &mut files[0];
        word_diff(f);
        let del = f.lines[1];
        let add = f.lines[2];
        let e: Vec<&str> = f.emph(&add).iter().map(|&(s, e)| &f.text(&add)[s as usize..e as usize]).collect();
        assert_eq!(e, vec![", bar"]);
        assert!(f.emph(&del).is_empty());
    }

    #[test]
    fn header_paths() {
        assert_eq!(git_header_path("a/src/x.rs b/src/x.rs"), "src/x.rs");
        assert_eq!(git_header_path("a/a b c b/a b c"), "a b c");
        assert_eq!(git_header_path("\"a/t\\303\\251\" \"b/t\\303\\251\""), "té");
        assert_eq!(unquote("\"a\\tb\""), "a\tb");
        // Rutas no ASCII de distinta longitud (renombrados): sin partir caracteres.
        assert_eq!(git_header_path("a/añb.rs b/x.rs"), "x.rs");
        assert_eq!(git_header_path("a/ñ b/ñ"), "ñ");
    }

    /// MT_BENCH_REPO=<ruta> cargo test --release -- --ignored --nocapture bench_load
    #[test]
    #[ignore]
    fn bench_load() {
        let Some(repo) = std::env::var_os("MT_BENCH_REPO") else { return };
        for _ in 0..3 {
            let t = std::time::Instant::now();
            let set = load(1, Path::new(&repo));
            let lines: usize = set.files.iter().map(|f| f.lines.len()).sum();
            elog!("load: {:?} — {} files, {} lines", t.elapsed(), set.files.len(), lines);
        }
    }

    #[test]
    fn source_lines() {
        let s = Source::new("uno\r\ndos\n\ntres".into(), &syntax::PLAIN);
        assert_eq!(s.lines(), 4);
        assert_eq!(s.line(1), "uno");
        assert_eq!(s.line(3), "");
        assert_eq!(s.line(4), "tres");
        assert_eq!(Source::new("a\n".into(), &syntax::PLAIN).lines(), 1);
        assert_eq!(Source::new(String::new(), &syntax::PLAIN).lines(), 0);
    }
}
